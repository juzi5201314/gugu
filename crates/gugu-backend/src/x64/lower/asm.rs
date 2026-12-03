//! 消费已校验的 AT&T 模板，映射到封闭 form 表；表外 opcode 为 `E0060`。

use crate::hir::Assembly;
use crate::lir::body::{Conversion, Op, Type, ValueType};
use crate::semantics::assembly::{AssemblyContext, Direction, Register, RegisterClass};
use crate::x64::inst::{Inst, Operand};
use crate::x64::reg::{Gpr, Reg, Xmm};
use crate::x64::table::{self, Access, FormId, OperandKind};

use super::{Builder, Copy, LowerCtx, LoweringError, SiteValue, gpr, reg, value_move};

pub(super) fn lower(
    op: &Op,
    operands: &[SiteValue],
    results: &[SiteValue],
    ctx: LowerCtx<'_>,
    builder: &mut Builder,
) -> Result<(), LoweringError> {
    let Op::InlineAsm(index) = *op else {
        return Err(LoweringError::InvalidOperands);
    };
    let Some(body) = ctx.body else {
        // legalize/探针：空序列，站点仍存在。
        return Ok(());
    };
    let template = body
        .assembly
        .get(usize::try_from(index).expect("汇编下标适配 usize"))
        .ok_or(LoweringError::InvalidOperands)?;
    lower_template(template, operands, results, builder)
}

fn lower_template(
    template: &Assembly,
    operands: &[SiteValue],
    results: &[SiteValue],
    builder: &mut Builder,
) -> Result<(), LoweringError> {
    let mut inputs = operands.iter();
    let mut outputs = results.iter();
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut clobbers = template.clobbers;
    for constraint in &template.operands {
        let fixed = register(constraint.register).ok_or(LoweringError::InvalidOperands)?;
        let (values, copies) = if constraint.direction == Direction::In {
            (&mut inputs, &mut before)
        } else {
            (&mut outputs, &mut after)
        };
        let value = values.next().ok_or(LoweringError::InvalidOperands)?;
        let (src, dest) = if constraint.direction == Direction::In {
            (value.reg, fixed)
        } else {
            (fixed, value.reg)
        };
        copies.push(Copy {
            src,
            dest,
            ty: value.ty.ty,
        });
        clobbers |= constraint.register.mask();
    }
    if inputs.next().is_some() {
        return Err(LoweringError::InvalidOperands);
    }
    if template.context == AssemblyContext::Naked {
        let mut fixed = [Gpr::Rax, Gpr::Rbx].into_iter();
        for value in outputs.by_ref() {
            after.push(Copy {
                src: gpr(fixed.next().ok_or(LoweringError::InvalidOperands)?),
                dest: value.reg,
                ty: value.ty.ty,
            });
        }
    }
    if outputs.next().is_some() {
        return Err(LoweringError::InvalidOperands);
    }
    builder.clobbers_union(clobbers);
    emit_copies(&before, builder)?;
    for line in template.template.split([';', '\n']) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        emit_line(line, builder)?;
    }
    emit_copies(&after, builder)?;
    for result in results {
        if matches!(result.ty.ty, Type::I8 | Type::I16 | Type::I32) {
            super::numeric::lower(
                &Op::Convert(Conversion::Truncate),
                &[SiteValue {
                    ty: ValueType::scalar(Type::I64),
                    reg: result.reg,
                }],
                std::slice::from_ref(result),
                builder,
            )?;
        }
    }
    Ok(())
}

fn emit_copies(copies: &[Copy], builder: &mut Builder) -> Result<(), LoweringError> {
    if copies.iter().all(|copy| copy.src == copy.dest) {
        return Ok(());
    }
    builder.record_group(copies, |builder| {
        for copy in copies {
            value_move(builder, copy.src, copy.dest, copy.ty)?;
        }
        Ok(())
    })
}

impl Builder {
    fn clobbers_union(&mut self, mask: u64) {
        for index in 0..16_u8 {
            if mask & (1_u64 << index) != 0
                && let Some(gpr) = gpr_from_index(index)
            {
                self.clobber_gpr(gpr);
            }
            if mask & (1_u64 << (16 + index)) != 0
                && let Some(xmm) = xmm_from_index(index)
            {
                self.clobber_xmm(xmm);
            }
        }
    }
}

fn emit_line(line: &str, builder: &mut Builder) -> Result<(), LoweringError> {
    let mut line = line.trim();
    if line.starts_with('.') {
        return Ok(());
    }
    if let Some((label, rest)) = line.split_once(':') {
        let label = label.trim();
        if let Some(id) = numeric_label(label) {
            for prior in 0..=id {
                if !builder.has_label(crate::x64::inst::LabelId(prior)) {
                    builder.define(crate::x64::inst::LabelId(prior));
                }
            }
        }
        line = rest.trim();
        if line.is_empty() {
            return Ok(());
        }
    }
    if line.is_empty() {
        return Ok(());
    }
    let lock = line.starts_with("lock ");
    let (mnemonic, rest) = split_mnemonic(line);
    let operands = parse_operands(rest)?;
    let Some((form, operands)) = find_form(mnemonic, operands) else {
        return Err(LoweringError::Unsupported {
            op: "InlineAsm",
            detail: "模板助记符不在封闭指令表内",
        });
    };
    builder.push_inst(Inst {
        form,
        operands,
        lock,
    });
    Ok(())
}

fn split_mnemonic(line: &str) -> (&str, &str) {
    let line = line.trim_start_matches("lock ").trim();
    match line.split_once(char::is_whitespace) {
        Some((mnemonic, rest)) => (mnemonic, rest),
        None => (line, ""),
    }
}

struct ParsedOperand {
    value: Operand,
    bits: Option<u16>,
}

fn parse_operands(rest: &str) -> Result<Vec<ParsedOperand>, LoweringError> {
    if rest.trim().is_empty() {
        return Ok(Vec::new());
    }
    rest.split(',')
        .map(|part| {
            let text = part.trim();
            Ok(ParsedOperand {
                value: parse_operand(text)?,
                bits: Register::parse(text.trim_start_matches('%')).map(|r| r.bits),
            })
        })
        .collect()
}

fn parse_operand(text: &str) -> Result<Operand, LoweringError> {
    let text = text.trim();
    if text.ends_with(':') {
        return Err(LoweringError::Unsupported {
            op: "InlineAsm",
            detail: "模板操作数无法映射到封闭 form",
        });
    }
    let stripped = text.trim_start_matches('%');
    if let Some(reg) = parse_register(stripped) {
        return Ok(reg);
    }
    if let Some(imm) = text.strip_prefix('$') {
        let value = parse_imm(imm)?;
        return Ok(Operand::Imm(value));
    }
    // AT&T 局部标签：`1f` / `1b` / 裸标识。
    if is_local_label(text) {
        let id = numeric_label(text.trim_end_matches(['f', 'b'])).unwrap_or(0);
        return Ok(Operand::Label(crate::x64::inst::LabelId(id)));
    }
    Err(LoweringError::Unsupported {
        op: "InlineAsm",
        detail: "模板操作数无法映射到封闭 form",
    })
}

fn is_local_label(text: &str) -> bool {
    let core = text.trim_end_matches(['f', 'b']);
    !core.is_empty()
        && core
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn numeric_label(text: &str) -> Option<u32> {
    text.parse::<u32>().ok()
}

fn parse_register(name: &str) -> Option<Operand> {
    Some(reg(register(Register::parse(name)?)?))
}

fn register(parsed: Register) -> Option<Reg> {
    match parsed.class {
        RegisterClass::Gpr => Some(gpr(gpr_from_index(parsed.index)?)),
        RegisterClass::Xmm => Some(Reg::Xmm(xmm_from_index(parsed.index)?)),
        RegisterClass::HighByte => None,
    }
}

fn parse_imm(text: &str) -> Result<u64, LoweringError> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).map_err(|_| LoweringError::InvalidOperands);
    }
    text.parse::<i64>()
        .map(|value| value as u64)
        .or_else(|_| text.parse::<u64>())
        .map_err(|_| LoweringError::InvalidOperands)
}

fn find_form(mnemonic: &str, operands: Vec<ParsedOperand>) -> Option<(FormId, Vec<Operand>)> {
    let base = mnemonic
        .strip_suffix(['b', 'w', 'l', 'q'])
        .unwrap_or(mnemonic);
    for (index, form) in table::FORMS.iter().enumerate() {
        if (form.mnemonic != mnemonic && form.mnemonic != base)
            || form.operands.len() != operands.len()
        {
            continue;
        }
        // AT&T 的目的操作数在末尾；form 表按编码字段排列，其余源按逆序填入。
        let destination = form
            .access
            .iter()
            .position(|access| matches!(access, Access::Write | Access::ReadWrite));
        let mut source = operands
            .len()
            .saturating_sub(usize::from(destination.is_some()));
        let mut ordered = Vec::with_capacity(operands.len());
        for (at, kind) in form.operands.iter().enumerate() {
            let operand = if destination == Some(at) {
                operands.last()?
            } else {
                source = source.checked_sub(1)?;
                &operands[source]
            };
            if !matches_kind(operand, *kind, form) {
                break;
            }
            ordered.push(operand.value.clone());
        }
        if ordered.len() == operands.len() {
            return Some((FormId(u16::try_from(index).ok()?), ordered));
        }
    }
    None
}

fn matches_kind(operand: &ParsedOperand, kind: OperandKind, form: &table::Form) -> bool {
    use OperandKind::*;
    match (&operand.value, kind) {
        (Operand::Reg(Reg::Gpr(_)), R8 | Rm8) => operand.bits == Some(8),
        (Operand::Reg(Reg::Gpr(_)), R16 | Rm16) => operand.bits == Some(16),
        (Operand::Reg(Reg::Gpr(_)), R32 | Rm32) => operand.bits == Some(32),
        (Operand::Reg(Reg::Gpr(_)), R64 | Rm64) => operand.bits == Some(64),
        (Operand::Reg(Reg::Gpr(Gpr::Rcx)), Cl) => operand.bits == Some(8),
        (Operand::Reg(Reg::Xmm(_)), Xmm | XmmRm) => true,
        (Operand::Imm(_), Imm64) => true,
        (Operand::Imm(value), Imm8 | Imm16 | Imm32) => {
            let bits = match kind {
                Imm8 => 8,
                Imm16 => 16,
                _ => 32,
            };
            let signed = (form.rex_w == table::RexW::Force && kind == Imm32)
                || (kind == Imm8
                    && form
                        .operands
                        .iter()
                        .any(|k| matches!(k, Rm16 | Rm32 | Rm64))
                    && !matches!(form.mnemonic, "shl" | "shr" | "sar" | "rol" | "ror"));
            let limit = 1_u64 << (bits - u32::from(signed));
            *value < limit || (*value as i64) >= -(limit as i64) && (*value as i64) < 0
        }
        (Operand::Label(_), Rel32) => true,
        _ => false,
    }
}

fn gpr_from_index(index: u8) -> Option<Gpr> {
    match index {
        0 => Some(Gpr::Rax),
        1 => Some(Gpr::Rcx),
        2 => Some(Gpr::Rdx),
        3 => Some(Gpr::Rbx),
        4 => Some(Gpr::Rsp),
        5 => Some(Gpr::Rbp),
        6 => Some(Gpr::Rsi),
        7 => Some(Gpr::Rdi),
        8 => Some(Gpr::R8),
        9 => Some(Gpr::R9),
        10 => Some(Gpr::R10),
        11 => Some(Gpr::R11),
        12 => Some(Gpr::R12),
        13 => Some(Gpr::R13),
        14 => Some(Gpr::R14),
        15 => Some(Gpr::R15),
        _ => None,
    }
}

fn xmm_from_index(index: u8) -> Option<Xmm> {
    match index {
        0 => Some(Xmm::Xmm0),
        1 => Some(Xmm::Xmm1),
        2 => Some(Xmm::Xmm2),
        3 => Some(Xmm::Xmm3),
        4 => Some(Xmm::Xmm4),
        5 => Some(Xmm::Xmm5),
        6 => Some(Xmm::Xmm6),
        7 => Some(Xmm::Xmm7),
        8 => Some(Xmm::Xmm8),
        9 => Some(Xmm::Xmm9),
        10 => Some(Xmm::Xmm10),
        11 => Some(Xmm::Xmm11),
        12 => Some(Xmm::Xmm12),
        13 => Some(Xmm::Xmm13),
        14 => Some(Xmm::Xmm14),
        15 => Some(Xmm::Xmm15),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hir::{AssemblyOperand, ExprId};
    use crate::x64::fs_native::protocol_tests::{Machine, Stop};

    fn run(template: &str, constraints: &[(&str, Direction)], values: &[u64]) -> u64 {
        run_typed(template, constraints, values, Type::I64)
    }

    fn run_typed(
        template: &str,
        constraints: &[(&str, Direction)],
        values: &[u64],
        output_type: Type,
    ) -> u64 {
        let assembly = Assembly {
            template: template.into(),
            context: AssemblyContext::Managed,
            operands: constraints
                .iter()
                .map(|(name, direction)| AssemblyOperand {
                    register: Register::parse(name).unwrap(),
                    direction: *direction,
                    value: ExprId(0),
                })
                .collect(),
            clobbers: 0,
            stack_reserve: None,
        };
        let operands: Vec<_> = [Gpr::R8, Gpr::R9]
            .into_iter()
            .take(values.len())
            .map(|r| SiteValue {
                ty: ValueType::scalar(Type::I64),
                reg: gpr(r),
            })
            .collect();
        let results = [SiteValue {
            ty: ValueType::scalar(output_type),
            reg: gpr(Gpr::R10),
        }];
        let mut builder = Builder::new();
        lower_template(&assembly, &operands, &results, &mut builder).unwrap();
        builder.emit("ret", &[], Access::Read, Vec::new());
        let lowered = builder.finish();
        crate::x64::encode::assemble(&lowered.sequence).unwrap();
        let mut machine = Machine::new(&[]);
        for (operand, value) in operands.iter().zip(values) {
            let Reg::Gpr(register) = operand.reg else {
                unreachable!()
            };
            machine.set_reg(register, *value);
        }
        assert_eq!(machine.run(&lowered.sequence), Stop::Return);
        machine.get(Gpr::R10)
    }

    #[test]
    fn asm_bindings_transfer_inputs_outputs_and_att_direction() {
        assert_eq!(
            run(
                "mov %rdi, %rax; add %rsi, %rax",
                &[
                    ("rdi", Direction::In),
                    ("rsi", Direction::In),
                    ("rax", Direction::Lateout)
                ],
                &[30, 12]
            ),
            42
        );
        assert_eq!(
            run(
                "mov %rdi, %rax",
                &[("rdi", Direction::In), ("rax", Direction::Out)],
                &[73]
            ),
            73
        );
        assert_eq!(
            run(
                "sub %rsi, %rdi",
                &[
                    ("rdi", Direction::In),
                    ("rsi", Direction::In),
                    ("rdi", Direction::Lateout)
                ],
                &[30, 12]
            ),
            18
        );
    }

    #[test]
    fn asm_immediate_forms_keep_values_and_register_width() {
        for (template, expected) in [
            ("mov $42, %rax", 42),
            ("movq $-100, %rax", (-100_i64) as u64),
            ("mov $0xffffffffffffffff, %rax", u64::MAX),
            ("mov $42, %eax", 42),
            ("mov $1, %rax; add $255, %rax", 256),
        ] {
            assert_eq!(run(template, &[("rax", Direction::Out)], &[]), expected);
        }
        for (output_type, expected) in
            [(Type::I8, 255), (Type::I16, 65535), (Type::I32, 4294967295)]
        {
            assert_eq!(
                run_typed(
                    "mov $-1, %rax",
                    &[("rax", Direction::Out)],
                    &[],
                    output_type
                ),
                expected
            );
        }
    }
}
