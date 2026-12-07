//! GIR 稀疏条件常量传播：block 内常量副本与不可达边折叠。
use super::super::body::{
    BlockId, ConstId, GirBody, Operand, Place, Rvalue, StatementKind, Terminator,
};
use super::{Editor, Outcome};
use crate::Diagnostic;

/// 只读预判：在不构造 `Editor` 的前提下检测是否存在可传播的常量副本或可折叠分支。
pub(super) fn has_candidate(body: &GirBody) -> bool {
    if body.constants.is_empty() {
        return false;
    }
    let mut known = vec![(0u32, ConstId(0)); body.locals.len()];
    let mut generation = 0u32;
    for (block_idx, block) in body.blocks.iter().enumerate() {
        generation += 1;
        let mut any_const = false;
        for statement in body.block_statements(BlockId(block_idx as u32)) {
            match &statement.kind {
                StatementKind::Assign(place, Rvalue::Use(Operand::Constant(id)))
                    if place.is_local() =>
                {
                    known[place.local.index()] = (generation, *id);
                    any_const = true;
                }
                StatementKind::Assign(place, Rvalue::Use(Operand::Copy(source)))
                    if place.is_local() && source.is_local() =>
                {
                    if any_const && known[source.local.index()].0 == generation {
                        return true;
                    }
                    known[place.local.index()].0 = 0;
                }
                _ => {
                    if any_const && let Some(defined) = super::statement_defined(statement) {
                        known[defined.index()].0 = 0;
                    }
                }
            }
        }
        if any_const
            && let Terminator::SwitchInt {
                value: Operand::Copy(Place { local, .. }),
                ..
            } = &block.terminator
        {
            let (entry_gen, id) = known[local.index()];
            if entry_gen == generation
                && super::cfg::const_to_u128(&body.constants[id.index()].value).is_some()
            {
                return true;
            }
        }
    }
    false
}

pub fn propagate(editor: &mut Editor) -> Result<Outcome, Diagnostic> {
    let mut changed = false;
    // LocalId 稠密；用代数戳数组替代每块分配一棵 BTreeMap。
    let mut known = vec![(0u32, ConstId(0)); editor.body().locals.len()];
    let mut generation = 0u32;
    for block in editor.live_blocks() {
        generation += 1;
        let stmt_len = editor.block(block).expect("活跃 block").statements.len();
        for pos in 0..stmt_len {
            let index = editor.block(block).expect("活跃 block").statements[pos];
            let rewrite = match &editor.statement(index).kind {
                StatementKind::Assign(place, Rvalue::Use(Operand::Constant(id)))
                    if place.is_local() =>
                {
                    known[place.local.index()] = (generation, *id);
                    None
                }
                StatementKind::Assign(place, Rvalue::Use(Operand::Copy(source)))
                    if place.is_local() && source.is_local() =>
                {
                    let (entry_gen, id) = known[source.local.index()];
                    if entry_gen == generation {
                        let dest = *place;
                        known[dest.local.index()] = (generation, id);
                        Some((dest, id))
                    } else {
                        known[place.local.index()].0 = 0;
                        None
                    }
                }
                _ => {
                    if let Some(defined) = super::statement_defined(editor.statement(index)) {
                        known[defined.index()].0 = 0;
                    }
                    None
                }
            };
            if let Some((place, id)) = rewrite {
                editor.set_statement(
                    index,
                    StatementKind::Assign(place, Rvalue::Use(Operand::Constant(id))),
                );
                changed = true;
            }
        }
        let target = {
            let Terminator::SwitchInt {
                value: Operand::Copy(Place { local, .. }),
                targets,
                otherwise,
            } = editor.terminator(block)
            else {
                continue;
            };
            let (entry_gen, id) = known[local.index()];
            if entry_gen != generation {
                continue;
            }
            let Some(value) = super::cfg::const_to_u128(&editor.body().constants[id.index()].value)
            else {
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
    Ok(Outcome {
        changed,
        ..Outcome::default()
    })
}
