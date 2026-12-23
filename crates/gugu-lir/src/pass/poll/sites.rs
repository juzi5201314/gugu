//! 编译器 poll 的合法边界：不得拆开下游 verifier 要求的不可分割操作。
use super::{BlockId, Editor, Op, Term, Type};
use crate::gir::placement::PlacementKind;

/// 结构 verifier 已证明 region 在合流处状态一致；这里只需传播深度。
fn incoming_region_depth(editor: &Editor, target: BlockId) -> usize {
    if editor.no_safepoint_regions.is_empty() {
        return 0;
    }
    let mut seen = vec![false; editor.blocks.len()];
    let mut work = vec![(editor.entry(), 0usize)];
    while let Some((block, mut depth)) = work.pop() {
        if seen[block.index()] {
            continue;
        }
        if block == target {
            return depth;
        }
        seen[block.index()] = true;
        for instruction in &editor.block(block).expect("活跃 block").insts {
            if instruction.removed {
                continue;
            }
            match instruction.op {
                Op::NoSafepointBegin(_) => depth += 1,
                Op::NoSafepointEnd(_) => depth -= 1,
                _ => {}
            }
        }
        work.extend(editor.successors(block).map(|successor| (successor, depth)));
    }
    unreachable!("预算插点只处理可达 block");
}

pub(super) fn legal_boundaries(editor: &Editor, block: BlockId) -> Vec<bool> {
    let insts = &editor.block(block).expect("活跃 block").insts;
    let mut legal = vec![true; insts.len() + 1];
    let mut region = incoming_region_depth(editor, block);
    let mut shared = 0usize;
    for (index, inst) in insts.iter().enumerate() {
        legal[index] &= region == 0 && shared == 0 && !inst.removed;
        if inst.removed {
            continue;
        }
        match inst.op {
            Op::NoSafepointBegin(_) => region += 1,
            Op::NoSafepointEnd(_) => region -= 1,
            Op::SharedAccessBegin { .. } => shared += 1,
            Op::SharedAccessEnd { .. } => shared -= 1,
            Op::StackCheck if block == editor.entry() => legal[..=index].fill(false),
            Op::GcAlloc {
                placement: PlacementKind::SharedHeap,
                ..
            } => {
                if let Some(next) = insts[index + 1..].iter().position(|inst| !inst.removed) {
                    legal[index + 1..=index + 1 + next].fill(false);
                }
            }
            Op::GcWriteBarrier { .. } | Op::GcWriteBarrierReserved { .. } => {
                // 旧引用 Load、覆盖 Store 与写屏障必须继续使用相邻的 Mem。
                if let Some((owner, old)) = editor.defining_instruction(inst.arguments[1]) {
                    debug_assert_eq!(owner, block);
                    legal[old + 1..=index].fill(false);
                }
            }
            _ => {}
        }
    }
    legal[insts.len()] &= region == 0 && shared == 0;
    if let Term::Branch { condition, .. } = editor.terminator(block)
        && editor.kind(*condition).ty == Type::Flags
    {
        legal[insts.len()] = false;
    }
    legal
}
