//! 将 x64 站内标签、分支和拷贝组划成可安全提升的直线区域。
use crate::regalloc::promote::Access;
use crate::x64::{
    alloc::{AllocError, live},
    inst::Operand,
    reg::{FRAME_SLOT_BASE, Reg},
    select::SelectedFunction,
    table::{self, Access as Mode, OperandKind},
};

pub(super) fn regions(selected: &SelectedFunction) -> Result<Vec<Vec<Access>>, AllocError> {
    let mut regions = Vec::new();
    let mut current = Vec::new();
    let mut point = 0;
    for block in &selected.blocks {
        for lowered in block
            .sites
            .iter()
            .map(|site| &site.lowered)
            .chain(std::iter::once(&block.terminator))
        {
            for entry in live::site_plan(lowered)? {
                let at = entry.instructions.start;
                if lowered.sequence.labels.iter().any(|label| label.at == at) {
                    flush(&mut regions, &mut current);
                }
                if entry.pairs.is_some() {
                    flush(&mut regions, &mut current);
                } else {
                    let inst = &lowered.sequence.instructions[at as usize];
                    let form = table::form(inst.form);
                    let fence = form.mnemonic.starts_with('j')
                        || matches!(
                            form.mnemonic,
                            "call" | "ret" | "syscall" | "ud2" | "int3" | "push" | "pop"
                        );
                    if fence {
                        flush(&mut regions, &mut current);
                    } else {
                        for (index, operand) in inst.operands.iter().enumerate() {
                            let mode = form.access[index];
                            let kind = form.operands[index];
                            match operand {
                                Operand::Reg(Reg::Virtual(value)) if *value < FRAME_SLOT_BASE => {
                                    let read = mode != Mode::Write;
                                    let write = mode != Mode::Read;
                                    let memory_read = matches!(
                                        kind,
                                        OperandKind::Rm8
                                            | OperandKind::Rm16
                                            | OperandKind::Rm32
                                            | OperandKind::Rm64
                                            | OperandKind::XmmRm
                                    );
                                    let memory_write =
                                        matches!(kind, OperandKind::Rm64 | OperandKind::XmmRm);
                                    current.push(Access {
                                        value: *value,
                                        point,
                                        read,
                                        write,
                                        cost: u32::from(read && !memory_read)
                                            + u32::from(write && !memory_write),
                                    });
                                }
                                Operand::Mem(mem) => {
                                    for reg in [mem.base, mem.index].into_iter().flatten() {
                                        if let Reg::Virtual(value) = reg
                                            && value < FRAME_SLOT_BASE
                                        {
                                            current.push(Access {
                                                value,
                                                point,
                                                read: true,
                                                write: false,
                                                cost: 1,
                                            });
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                point += 1;
            }
            if lowered
                .sequence
                .labels
                .iter()
                .any(|label| label.at as usize == lowered.sequence.instructions.len())
            {
                flush(&mut regions, &mut current);
            }
        }
        flush(&mut regions, &mut current);
    }
    Ok(regions)
}

fn flush(regions: &mut Vec<Vec<Access>>, current: &mut Vec<Access>) {
    if !current.is_empty() {
        regions.push(std::mem::take(current));
    }
}
