//! 分配后删除全宽自拷贝与刚写回同一寄存器的 spill 重载，并重映射标签/ABI 边界。
use super::*;

pub(super) fn full_move(form: &table::Form) -> bool {
    form.mnemonic == "mov"
        && matches!(
            form.operands,
            [OperandKind::R64, OperandKind::Rm64] | [OperandKind::Rm64, OperandKind::R64]
        )
        || matches!(form.mnemonic, "movups" | "movaps")
}

pub(super) fn run(sequence: &mut Sequence, emit: &Emit<'_>, region: &mut Option<Range<u32>>) {
    let removed = eliminate(sequence, &emit.frame.spill_offsets, region);
    let mut traffic = emit.traffic.get();
    traffic.reloads = traffic.reloads.saturating_sub(removed);
    emit.traffic.set(traffic);
}

fn eliminate(
    sequence: &mut Sequence,
    spill_offsets: &[u32],
    region: &mut Option<Range<u32>>,
) -> u32 {
    if spill_offsets.is_empty() || sequence.instructions.len() < 2 {
        return 0;
    }
    let old = std::mem::take(&mut sequence.instructions);
    let mut boundaries = vec![0; old.len() + 1];
    let mut targets = vec![false; old.len() + 1];
    for label in &sequence.labels {
        targets[label.at as usize] = true;
    }
    let mut removed = 0;
    for (index, inst) in old.into_iter().enumerate() {
        boundaries[index] = sequence.instructions.len() as u32;
        let redundant = !targets[index]
            && sequence.instructions.last().is_some_and(|previous| {
                let form = table::form(inst.form);
                let prior = table::form(previous.form);
                if !full_move(form)
                    || !full_move(prior)
                    || form.mnemonic != prior.mnemonic
                    || form.operands.len() != 2
                    || prior.operands.len() != 2
                {
                    return false;
                }
                // 指令表按编码字段排列操作数，读写方向必须由 access 判定。
                let source = usize::from(form.access[0] == Access::Write);
                let destination = 1 - source;
                let (Operand::Mem(mem), Operand::Reg(reg)) =
                    (&inst.operands[source], &inst.operands[destination])
                else {
                    return false;
                };
                if mem.base != Some(Reg::Gpr(Gpr::Rsp))
                    || mem.index.is_some()
                    || mem.disp < 0
                    || !spill_offsets.contains(&(mem.disp as u32))
                {
                    return false;
                }
                let prior_source = usize::from(prior.access[0] == Access::Write);
                previous.operands[prior_source] == Operand::Reg(*reg)
                    && previous.operands[1 - prior_source] == Operand::Mem(*mem)
            });
        if redundant {
            removed += 1;
        } else {
            sequence.instructions.push(inst);
        }
    }
    *boundaries.last_mut().expect("含末尾边界") = sequence.instructions.len() as u32;
    for label in &mut sequence.labels {
        label.at = boundaries[label.at as usize];
    }
    if let Some(region) = region {
        region.start = boundaries[region.start as usize];
        region.end = boundaries[region.end as usize];
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_moves_preserve_narrow_write_semantics() {
        for (kinds, removable) in [
            (&[OperandKind::Rm64, OperandKind::R64][..], true),
            (&[OperandKind::Rm32, OperandKind::R32][..], false),
        ] {
            let mut builder = Builder::new();
            let reg = Operand::Reg(Reg::Gpr(Gpr::Rax));
            builder.emit("mov", kinds, Access::Write, vec![reg.clone(), reg]);
            let sequence = builder.finish().sequence;
            let inst = &sequence.instructions[0];
            assert_eq!(
                is_self_move(table::form(inst.form), &inst.operands),
                removable
            );
        }
    }

    #[test]
    fn spill_reload_elimination_preserves_labels_and_abi_boundaries() {
        for label_at in [1, 2] {
            let mut builder = Builder::new();
            let mem = Operand::Mem(Mem {
                base: Some(Reg::Gpr(Gpr::Rsp)),
                index: None,
                scale: Scale::One,
                disp: 8,
            });
            let reg = Operand::Reg(Reg::Gpr(Gpr::Rax));
            builder.emit(
                "mov",
                &[OperandKind::Rm64, OperandKind::R64],
                Access::Write,
                vec![mem.clone(), reg.clone()],
            );
            builder.emit(
                "mov",
                &[OperandKind::Rm64, OperandKind::R64],
                Access::Read,
                vec![mem, reg],
            );
            let mut sequence = builder.finish().sequence;
            sequence.labels.push(LabelDefinition {
                label: LabelId(0),
                at: label_at,
            });
            let mut region = Some(0..2);
            let removed = eliminate(&mut sequence, &[8], &mut region);
            let expected = u32::from(label_at == 2);
            assert_eq!(removed, expected);
            assert_eq!(sequence.instructions.len(), (2 - expected) as usize);
            assert_eq!(sequence.labels[0].at, label_at - expected);
            assert_eq!(region, Some(0..2 - expected));
        }
    }
}
