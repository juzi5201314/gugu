//! GIR CFG 规范化：不可达 block 删除、单前驱合并与常量 `SwitchInt` 折叠。
use super::super::body::{
    BlockId, ConstValue, GirBody, Operand, Place, Rvalue, StatementKind, Terminator,
};
use super::{Editor, Outcome};
use crate::Diagnostic;

/// 只读预判：在不构造 `Editor` 的前提下检测是否存在可删不可达块、可折叠常量分支或可合并块。
pub(super) fn has_candidate(body: &GirBody) -> bool {
    let block_count = body.blocks.len();
    let mut protected = vec![false; block_count];
    let mut mark = |block: BlockId| {
        if let Some(slot) = protected.get_mut(block.index()) {
            *slot = true;
        }
    };
    for region in &body.cleanup_regions {
        mark(region.entry);
        mark(region.exit);
    }
    for record in &body.exit_records {
        mark(record.entry);
        if let Some(destination) = record.destination {
            mark(destination);
        }
    }
    for (block, _) in &body.match_leaves {
        mark(*block);
    }
    let mut reachable = vec![false; block_count];
    let mut stack = Vec::with_capacity(block_count.min(16));
    stack.push(body.entry);
    for (index, &is_protected) in protected.iter().enumerate() {
        if is_protected {
            stack.push(BlockId(index as u32));
        }
    }
    let mut reached = 0usize;
    while let Some(block) = stack.pop() {
        if std::mem::replace(&mut reachable[block.index()], true) {
            continue;
        }
        reached += 1;
        stack.extend(body.blocks[block.index()].terminator.successors());
    }
    if reached < block_count {
        return true;
    }
    for (index, block) in body.blocks.iter().enumerate() {
        match &block.terminator {
            Terminator::SwitchInt {
                value:
                    Operand::Copy(Place {
                        local,
                        projections: (0, 0),
                    }),
                ..
            } => {
                if let Some(constant) = constant_local_in_body(body, BlockId(index as u32), *local)
                    && const_to_u128(constant).is_some()
                {
                    return true;
                }
            }
            Terminator::Goto { target } => {
                let target_idx = target.index();
                if target_idx != index
                    && *target != body.entry
                    && !protected[index]
                    && !protected[target_idx]
                    && body.predecessors_of(*target).len() == 1
                    && block.cleanup == body.blocks[target_idx].cleanup
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn constant_local_in_body(
    body: &GirBody,
    block: BlockId,
    local: super::super::body::LocalId,
) -> Option<&ConstValue> {
    for statement in body.block_statements(block).iter().rev() {
        if let StatementKind::Assign(place, Rvalue::Use(Operand::Constant(id))) = &statement.kind
            && place.is_local()
            && place.local == local
        {
            return Some(&body.constants[id.index()].value);
        }
        if super::statement_defined(statement) == Some(local) {
            return None;
        }
    }
    None
}

pub fn simplify(editor: &mut Editor) -> Result<Outcome, Diagnostic> {
    let mut changed = editor.remove_unreachable();
    changed |= fold_switches(editor)?;
    changed |= merge_blocks(editor)?;
    changed |= editor.remove_unreachable();
    Ok(Outcome {
        changed,
        ..Outcome::default()
    })
}

/// 把常量条件的 `SwitchInt` 折叠成 `Goto`。
fn fold_switches(editor: &mut Editor) -> Result<bool, Diagnostic> {
    let mut changed = false;
    for block in editor.live_blocks() {
        let target = {
            let Terminator::SwitchInt {
                value,
                targets,
                otherwise,
            } = editor.terminator(block)
            else {
                continue;
            };
            let Some(constant) = constant_local_ref(editor, block, value) else {
                continue;
            };
            let Some(value) = const_to_u128(constant) else {
                continue;
            };
            targets
                .iter()
                .find(|(case, _)| *case == value)
                .map(|(_, block)| *block)
                .unwrap_or(*otherwise)
        };
        editor.set_terminator(block, Terminator::Goto { target });
        changed = true;
    }
    Ok(changed)
}

fn constant_local_ref<'a>(
    editor: &'a Editor<'_>,
    block: BlockId,
    operand: &Operand,
) -> Option<&'a ConstValue> {
    let Operand::Copy(Place {
        local,
        projections: (0, 0),
    }) = operand
    else {
        return None;
    };
    let statements = &editor.block(block).expect("活跃 block").statements;
    for &index in statements.iter().rev() {
        let statement = editor.statement(index);
        if let StatementKind::Assign(place, Rvalue::Use(Operand::Constant(id))) = &statement.kind
            && place.is_local()
            && place.local == *local
        {
            return Some(&editor.body().constants[id.index()].value);
        }
        if super::statement_defined(statement) == Some(*local) {
            return None;
        }
    }
    None
}

/// 若 `operand` 读取的 local 在本 block 内被赋值为常量且此后未重定义，返回该常量。
pub fn constant_local(editor: &Editor, block: BlockId, operand: &Operand) -> Option<ConstValue> {
    constant_local_ref(editor, block, operand).cloned()
}

pub fn const_to_u128(value: &ConstValue) -> Option<u128> {
    match value {
        ConstValue::Bool(value) => Some(u128::from(*value)),
        ConstValue::Integer(value) => Some(*value),
        ConstValue::Char(value) => Some(u128::from(*value as u32)),
        _ => None,
    }
}

/// 合并「唯一前驱 + 唯一后继」的 block；预先统计入度，总复杂度 O(B + E)。
fn merge_blocks(editor: &mut Editor) -> Result<bool, Diagnostic> {
    let protected = editor.protected_mask();
    let block_count = protected.len();
    let mut pred_count = vec![0u32; block_count];
    for index in 0..block_count {
        let block = BlockId(index as u32);
        if let Some(data) = editor.block(block) {
            for successor in data.terminator.successors() {
                pred_count[successor.index()] += 1;
            }
        }
    }
    let entry = editor.body().entry;
    let mut changed = false;
    for index in 0..block_count {
        let block = BlockId(index as u32);
        if protected[index] {
            continue;
        }
        while let Some(target) = editor.block(block).and_then(|data| match data.terminator {
            Terminator::Goto { target } => Some(target),
            _ => None,
        }) {
            let target_idx = target.index();
            if target == block || target == entry || protected[target_idx] {
                break;
            }
            if pred_count[target_idx] != 1 {
                break;
            }
            let Some(target_data) = editor.block(target) else {
                break;
            };
            if editor.block(block).expect("活跃 block").cleanup != target_data.cleanup {
                break;
            }
            merge(editor, block, target);
            pred_count[target_idx] = 0;
            changed = true;
        }
    }
    Ok(changed)
}

fn merge(editor: &mut Editor, from: BlockId, into: BlockId) {
    let terminator = editor.terminator(into).clone();
    let indices: Vec<usize> = editor.block(into).expect("活跃 block").statements.clone();
    editor.append_statements(from, &indices);
    editor.set_terminator(from, terminator);
    editor.remove_block(into);
}
