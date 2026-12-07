use super::*;
use crate::x64::fs_native::protocol_tests::{Machine, Stop};
use crate::x64::inst::Scale;
use crate::x64::lower::Lowered;

fn allocated(sequence: Lowered) -> Sequence {
    allocated_with_end(sequence, 100)
}

fn allocated_with_end(sequence: Lowered, value_end: u32) -> Sequence {
    let body = live::foreign_root_tests::body(&[]);
    let frame = FrameLayout {
        frame_size: 32,
        payload_bytes: 16,
        outgoing_bytes: 0,
        required_frame: 32,
        entry_required_frame: 40,
        max_leaf_reserve: 0,
        locals: vec![],
        init_bases: vec![],
        scratch: None,
        saved: vec![],
        save_offsets: vec![],
        spill_offsets: vec![0, 8],
        spill_slots: vec![(0, 8, 8, 0), (8, 8, 8, 0)],
        checked: false,
    };
    let values: Vec<_> = (0..2)
        .map(|value| ValueAllocation {
            value,
            class: RegClass::Gpr,
            root: super::super::RootClass::NonPointer,
            range: (0, value_end),
            segments: vec![(0, value_end)],
            placement: Placement::Location(Location::Slot(value)),
            registers: vec![],
        })
        .collect();
    let plan = live::site_plan(&sequence).unwrap();
    let points: Vec<_> = plan
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let index = u32::try_from(index).unwrap();
            live::Point {
                site: 0,
                kind: live::PointKind::Normal,
                block: 0,
                use_slot: index * 2,
                def_slot: index * 2 + 1,
                instructions: entry.instructions.clone(),
                mask: Clobbers::NONE,
                clobber: Clobbers::NONE,
                pointer_spill: false,
                fixed_physical: false,
                outgoing_roots: vec![],
            }
        })
        .collect();
    let emit = Emit {
        body: &body,
        frame: &frame,
        values: &values,
        points: &points,
        target: TargetName::X86_64Linux,
        scratch_gpr: Clobbers::gpr(Gpr::R11),
        has_r11_value: false,
        traffic: Cell::new(SpillTraffic::default()),
        transfers: vec![],
    };
    let mut pending = pending_stores(
        &emit,
        &sequence,
        &plan,
        &(0..u32::try_from(plan.len()).unwrap()),
    )
    .unwrap();
    let mut builder = Builder::new();
    for (index, instruction) in sequence.sequence.instructions.iter().enumerate() {
        rewrite_instruction(
            &emit,
            &mut builder,
            instruction,
            u32::try_from(index).unwrap(),
            &mut pending,
        )
        .unwrap();
    }
    builder.emit("ret", &[], Access::Read, vec![]);
    builder.finish().sequence
}

#[test]
fn register_only_readwrite_spills_write_the_selected_full_result() {
    for (mnemonic, equal, expected) in
        [("imul", false, 35), ("cmove", true, 7), ("cmove", false, 5)]
    {
        let mut b = Builder::new();
        if mnemonic == "cmove" {
            b.emit(
                "cmp",
                &[OperandKind::Rm64, OperandKind::Imm32],
                Access::Read,
                vec![
                    Operand::Reg(Reg::Gpr(Gpr::Rax)),
                    Operand::Imm(u64::from(equal)),
                ],
            );
        }
        b.emit(
            mnemonic,
            &[OperandKind::Rm64, OperandKind::R64],
            Access::Read,
            vec![
                Operand::Reg(Reg::Gpr(Gpr::Rbx)),
                Operand::Reg(Reg::Virtual(0)),
            ],
        );
        let sequence = allocated(b.finish());
        let mut machine = Machine::new(&[]);
        let stack = machine.get(Gpr::Rsp);
        machine.put(stack, 5);
        machine.set_reg(Gpr::Rax, 1);
        machine.set_reg(Gpr::Rbx, 7);
        assert_eq!(machine.run(&sequence), Stop::Return);
        assert_eq!(machine.word(stack), expected);
    }
}

#[test]
fn lea_pure_output_reuses_its_spilled_address_scratch() {
    let mut b = Builder::new();
    b.emit(
        "lea",
        &[OperandKind::Mem, OperandKind::R64],
        Access::Address,
        vec![
            Operand::Mem(Mem {
                base: Some(Reg::Virtual(0)),
                index: Some(Reg::Gpr(Gpr::Rax)),
                scale: Scale::Eight,
                disp: 16,
            }),
            Operand::Reg(Reg::Virtual(1)),
        ],
    );
    let sequence = allocated(b.finish());
    let mut machine = Machine::new(&[]);
    let stack = machine.get(Gpr::Rsp);
    machine.put(stack, 128);
    machine.set_reg(Gpr::Rax, 3);
    assert_eq!(machine.run(&sequence), Stop::Return);
    assert_eq!(machine.word(stack + 8), 168);
}

#[test]
fn spilled_two_address_result_stays_in_scratch_until_last_write() {
    let mut b = Builder::new();
    b.emit(
        "mov",
        &[OperandKind::Rm64, OperandKind::R64],
        Access::Read,
        vec![Operand::Reg(Reg::Virtual(1)), Operand::Reg(Reg::Virtual(0))],
    );
    b.emit(
        "imul",
        &[OperandKind::Rm64, OperandKind::R64],
        Access::Read,
        vec![
            Operand::Reg(Reg::Gpr(Gpr::Rbx)),
            Operand::Reg(Reg::Virtual(0)),
        ],
    );
    let sequence = allocated(b.finish());
    let mut machine = Machine::new(&[]);
    let stack = machine.get(Gpr::Rsp);
    machine.put(stack + 8, 5);
    machine.set_reg(Gpr::Rbx, 7);
    assert_eq!(machine.run(&sequence), Stop::Return);
    assert_eq!(machine.word(stack), 35);
}

#[test]
fn spilled_intermediate_write_is_visible_when_the_final_result_is_dead() {
    let mut b = Builder::new();
    for (mnemonic, source, destination) in [
        ("mov", Reg::Virtual(1), Reg::Virtual(0)),
        ("mov", Reg::Virtual(0), Reg::Gpr(Gpr::Rax)),
        ("imul", Reg::Gpr(Gpr::Rbx), Reg::Virtual(0)),
    ] {
        b.emit(
            mnemonic,
            &[OperandKind::Rm64, OperandKind::R64],
            Access::Read,
            vec![Operand::Reg(source), Operand::Reg(destination)],
        );
    }
    // 第三个机器点的 def_slot 为 5；最终结果已死，中间结果仍被 rax 读取。
    let sequence = allocated_with_end(b.finish(), 5);
    let mut machine = Machine::new(&[]);
    let stack = machine.get(Gpr::Rsp);
    machine.put(stack, 0);
    machine.put(stack + 8, 5);
    machine.set_reg(Gpr::Rbx, 7);
    assert_eq!(machine.run(&sequence), Stop::Return);
    assert_eq!(machine.get(Gpr::Rax), 5);
    assert_eq!(machine.word(stack), 5);
}

#[test]
fn wide_negation_borrow_survives_spilled_outputs() {
    use crate::lir::body::{IntOp, ValueType};
    let value = |reg| SiteValue {
        ty: ValueType::scalar(Type::I64),
        reg,
    };
    for op in [IntOp::SubBorrow, IntOp::AddCarry] {
        let lowered = lower::lower(
            &Op::Integer(op),
            &[
                value(Reg::Gpr(Gpr::Rax)),
                value(Reg::Gpr(Gpr::Rbx)),
                value(Reg::Gpr(Gpr::Rcx)),
            ],
            &[value(Reg::Virtual(0)), value(Reg::Virtual(1))],
            &lower::probe_source(),
        )
        .unwrap();
        let sequence = allocated(lowered);
        crate::x64::encode::assemble(&sequence).unwrap();
        for (left, right, carry) in [
            (0_u64, 100, 0),
            (0, 0, 1),
            (u64::MAX, 1, 1),
            (u64::MAX, 0, 1),
        ] {
            let (partial, first) = if op == IntOp::SubBorrow {
                left.overflowing_sub(right)
            } else {
                left.overflowing_add(right)
            };
            let (expected, second) = if op == IntOp::SubBorrow {
                partial.overflowing_sub(carry)
            } else {
                partial.overflowing_add(carry)
            };
            let mut machine = Machine::new(&[]);
            machine.set_reg(Gpr::Rax, left);
            machine.set_reg(Gpr::Rbx, right);
            machine.set_reg(Gpr::Rcx, carry);
            let stack = machine.get(Gpr::Rsp);
            machine.put(stack + 8, 0);
            assert_eq!(machine.run(&sequence), Stop::Return);
            assert_eq!(machine.word(stack), expected);
            assert_eq!(machine.word(stack + 8), u64::from(first || second));
        }
    }
}
