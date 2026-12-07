//! GIR 边界检查消除：消费全程序分析证明，删除可证安全的检查分支。
use super::super::body::{
    BlockId, GirBody, LocalId, Operand, Place, Rvalue, StatementKind, Terminator,
};
use super::{Editor, Outcome};
use crate::Diagnostic;
use crate::analysis::{AnalysisWorldV1, ProofStatus, RuntimeCheckKey};
use crate::hir;

/// 只读预判：在不构造 `Editor` 的前提下检测该 body 是否存在可证安全的边界检查分支。
pub(super) fn has_candidate(
    body: &GirBody,
    module: &hir::Module,
    owner_by_def: &[u32],
    analysis: &AnalysisWorldV1,
    bodies: &gugu_base::SharedTable<GirBody>,
    generic_body: u32,
) -> bool {
    let Some(owner_definition) = bodies.get(generic_body as usize).map(|body| body.owner) else {
        return false;
    };
    let owner_index = owner_by_def
        .get(owner_definition.index())
        .copied()
        .unwrap_or(u32::MAX);
    if owner_index == u32::MAX {
        return false;
    }
    let owner = &module.owners[owner_index as usize];
    if owner.checks.is_empty() {
        return false;
    }
    for (block_idx, block) in body.blocks.iter().enumerate() {
        let Terminator::SwitchInt {
            value: Operand::Copy(Place { local, .. }),
            targets,
            ..
        } = &block.terminator
        else {
            continue;
        };
        if !matches!(targets.first(), Some((1, _))) {
            continue;
        }
        let Some(check) = last_check_in_body(body, BlockId(block_idx as u32), *local) else {
            continue;
        };
        let Some(runtime) = owner.checks.get(check as usize) else {
            continue;
        };
        let key = RuntimeCheckKey {
            owner_index,
            expression: runtime.expression,
            kind: runtime.kind.clone(),
        };
        if analysis.proof_status(&key) == ProofStatus::Proved {
            return true;
        }
    }
    false
}

pub fn run(
    editor: &mut Editor,
    module: &hir::Module,
    analysis: &AnalysisWorldV1,
    bodies: &gugu_base::SharedTable<GirBody>,
    generic_body: u32,
) -> Result<Outcome, Diagnostic> {
    let Some(owner_definition) = bodies.get(generic_body as usize).map(|body| body.owner) else {
        return Ok(Outcome::default());
    };
    let Ok(owner_index) = module
        .owners
        .binary_search_by_key(&owner_definition, |owner| owner.definition)
    else {
        return Ok(Outcome::default());
    };
    let owner = &module.owners[owner_index];
    run_for_owner(
        editor,
        owner,
        u32::try_from(owner_index).expect("owner 下标适配 u32"),
        analysis,
    )
}

pub(super) fn run_indexed(
    editor: &mut Editor,
    module: &hir::Module,
    owner_by_def: &[u32],
    analysis: &AnalysisWorldV1,
    bodies: &gugu_base::SharedTable<GirBody>,
    generic_body: u32,
) -> Result<Outcome, Diagnostic> {
    let Some(owner_definition) = bodies.get(generic_body as usize).map(|body| body.owner) else {
        return Ok(Outcome::default());
    };
    let owner_index = owner_by_def
        .get(owner_definition.index())
        .copied()
        .unwrap_or(u32::MAX);
    if owner_index == u32::MAX {
        return Ok(Outcome::default());
    }
    run_for_owner(
        editor,
        &module.owners[owner_index as usize],
        owner_index,
        analysis,
    )
}

fn run_for_owner(
    editor: &mut Editor,
    owner: &hir::Owner,
    owner_index: u32,
    analysis: &AnalysisWorldV1,
) -> Result<Outcome, Diagnostic> {
    if owner.checks.is_empty() {
        return Ok(Outcome::default());
    }
    let mut elided = 0;
    for block in editor.live_blocks() {
        let (local, ok) = {
            let Terminator::SwitchInt {
                value: Operand::Copy(Place { local, .. }),
                targets,
                ..
            } = editor.terminator(block)
            else {
                continue;
            };
            let Some(&(1, ok)) = targets.first() else {
                continue;
            };
            (*local, ok)
        };
        let Some(check) = last_check(editor, block, local) else {
            continue;
        };
        let Some(runtime) = owner.checks.get(check as usize) else {
            continue;
        };
        let key = RuntimeCheckKey {
            owner_index,
            expression: runtime.expression,
            kind: runtime.kind.clone(),
        };
        if analysis.proof_status(&key) == ProofStatus::Proved {
            editor.set_terminator(block, Terminator::Goto { target: ok });
            elided += 1;
        }
    }
    Ok(Outcome {
        changed: elided > 0,
        checks_elided: elided,
        ..Outcome::default()
    })
}

fn last_check_in_body(body: &GirBody, block: BlockId, local: LocalId) -> Option<u32> {
    for statement in body.block_statements(block).iter().rev() {
        match &statement.kind {
            StatementKind::Assign(place, Rvalue::CheckedOp { check, .. })
                if place.is_local() && place.local == local =>
            {
                return Some(*check);
            }
            _ => {
                if super::statement_defined(statement) == Some(local) {
                    return None;
                }
            }
        }
    }
    None
}

/// 该 block 内对 `local` 的最后一次 `CheckedOp` 检查编号；被重定义则返回 `None`。
fn last_check(editor: &Editor, block: BlockId, local: LocalId) -> Option<u32> {
    let statements = &editor.block(block).expect("活跃 block").statements;
    for &index in statements.iter().rev() {
        let statement = editor.statement(index);
        match &statement.kind {
            StatementKind::Assign(place, Rvalue::CheckedOp { check, .. })
                if place.is_local() && place.local == local =>
            {
                return Some(*check);
            }
            _ => {
                if super::statement_defined(statement) == Some(local) {
                    return None;
                }
            }
        }
    }
    None
}
