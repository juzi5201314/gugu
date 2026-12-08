//! GIR COW 与资源动作消除：基于局部活跃性删除无读取的复制与相邻租约对。
use super::super::body::{BlockId, GirBody, LocalId, ResourceActionKind, Rvalue, StatementKind};
use super::{Editor, LocalSet, Outcome};
use crate::Diagnostic;

/// 只读预判：在不构造 `Editor` 的前提下检测非 cleanup 块中是否存在租约对或 `CowSnapshot`。
pub(super) fn has_candidate(body: &GirBody) -> bool {
    for (block_idx, block) in body.blocks.iter().enumerate() {
        if block.cleanup {
            continue;
        }
        let statements = body.block_statements(BlockId(block_idx as u32));
        for (pos, statement) in statements.iter().enumerate() {
            match &statement.kind {
                StatementKind::Assign(place, Rvalue::CowSnapshot(source))
                    if place.is_local() && place.local != source.local =>
                {
                    return true;
                }
                StatementKind::ResourceAction {
                    action: ResourceActionKind::AcquireLease,
                    place: acquire,
                    ..
                } if acquire.is_local() => {
                    if let Some(next) = statements.get(pos + 1)
                        && matches!(
                            &next.kind,
                            StatementKind::ResourceAction {
                                action: ResourceActionKind::ReleaseLease,
                                place: release,
                                ..
                            } if release.local == acquire.local
                        )
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
    }
    false
}

pub fn run(editor: &mut Editor) -> Result<Outcome, Diagnostic> {
    let mut changed = remove_lease_pairs(editor);
    changed |= remove_dead_copies(editor)?;
    Ok(Outcome {
        changed,
        ..Outcome::default()
    })
}

/// 相邻的 `AcquireLease` + `ReleaseLease`（同一 slot、中间无读取）成对删除。
fn remove_lease_pairs(editor: &mut Editor) -> bool {
    let mut changed = false;
    for block in editor.live_blocks() {
        if editor.block(block).expect("活跃 block").cleanup {
            continue;
        }
        let indices: Vec<usize> = editor.block(block).expect("活跃 block").statements.clone();
        let mut position = 0;
        while position + 1 < indices.len() {
            let acquire = indices[position];
            let release = indices[position + 1];
            let paired = match (
                &editor.statement(acquire).kind,
                &editor.statement(release).kind,
            ) {
                (
                    StatementKind::ResourceAction {
                        action: ResourceActionKind::AcquireLease,
                        place: acquire,
                        ..
                    },
                    StatementKind::ResourceAction {
                        action: ResourceActionKind::ReleaseLease,
                        place: release,
                        ..
                    },
                ) => acquire.local == release.local && acquire.is_local(),
                _ => false,
            };
            if paired {
                editor.remove_statement(block, acquire);
                editor.remove_statement(block, release);
                changed = true;
                position += 2;
            } else {
                position += 1;
            }
        }
    }
    changed
}

fn remove_dead_copies(editor: &mut Editor) -> Result<bool, Diagnostic> {
    let blocks = editor.live_blocks();
    let has_cow = blocks.iter().any(|&block| {
        let block_data = editor.block(block).expect("活跃 block");
        !block_data.cleanup
            && block_data.statements.iter().any(|&index| {
                matches!(
                    &editor.statement(index).kind,
                    StatementKind::Assign(place, Rvalue::CowSnapshot(source))
                        if place.is_local() && place.local != source.local
                )
            })
    });
    if !has_cow {
        return Ok(false);
    }
    let block_slots = blocks
        .iter()
        .map(|block| block.index() + 1)
        .max()
        .unwrap_or(0);
    let (generated_by_block, kill) = block_transfer(editor, &blocks, block_slots);
    let live_in = liveness(editor, &blocks, block_slots, &generated_by_block, &kill);
    let mut changed = false;
    let mut reads = LocalSet::new();
    for block in blocks {
        if editor.block(block).expect("活跃 block").cleanup {
            // cleanup 序列由 `cleanup_sequences` verifier 逐条重建，不能删除动作。
            continue;
        }
        let indices: Vec<usize> = editor.block(block).expect("活跃 block").statements.clone();
        let mut live = live_out(editor, block, &live_in);
        for index in indices.into_iter().rev() {
            let dead = {
                let statement = editor.statement(index);
                let is_dead = match &statement.kind {
                    // 被捕获或取址的槽可经别名读取，局部活跃性不足以证明复制无用。
                    // `ValueAction::Copy` 同时承担初始化语义，删除会破坏初始化数据流。
                    StatementKind::Assign(place, Rvalue::CowSnapshot(source))
                        if place.is_local() && place.local != source.local =>
                    {
                        let local = &editor.body().locals[place.local.index()];
                        !local.pinned_storage && !local.address_taken && !live.contains(place.local)
                    }
                    _ => false,
                };
                if !is_dead {
                    if let Some(defined) = super::statement_defined(statement) {
                        live.remove(defined);
                    }
                    reads.clear();
                    super::statement_reads(statement, &mut reads);
                    live.union_with(&reads);
                }
                is_dead
            };
            if dead {
                editor.remove_statement(block, index);
                changed = true;
            }
        }
    }
    Ok(changed)
}

fn block_transfer(
    editor: &Editor,
    blocks: &[BlockId],
    block_slots: usize,
) -> (Vec<LocalSet>, Vec<LocalSet>) {
    // BlockId 是稠密连续下标，按 Vec 索引替代 BTreeMap 避免逐块树查。
    let mut generated_by_block = vec![LocalSet::new(); block_slots];
    let mut kill = vec![LocalSet::new(); block_slots];
    for &block in blocks {
        let mut generated = LocalSet::new();
        let mut killed = LocalSet::new();
        let mut reads = LocalSet::new();
        for (_, statement) in editor.statements(block) {
            reads.clear();
            super::statement_reads(statement, &mut reads);
            for read in reads.iter() {
                if !killed.contains(read) {
                    generated.insert(read);
                }
            }
            if let Some(defined) = super::statement_defined(statement) {
                killed.insert(defined);
            }
        }
        generated_by_block[block.index()] = generated;
        kill[block.index()] = killed;
    }
    (generated_by_block, kill)
}

fn liveness(
    editor: &Editor,
    blocks: &[BlockId],
    block_slots: usize,
    generated_by_block: &[LocalSet],
    kill: &[LocalSet],
) -> Vec<LocalSet> {
    let mut live_in = vec![LocalSet::new(); block_slots];
    let mut out = LocalSet::new();
    let mut terminator_reads = LocalSet::new();
    loop {
        let mut changed = false;
        for &block in blocks {
            out.clear();
            for successor in editor.terminator(block).successors() {
                if let Some(successor_live) = live_in.get(successor.index()) {
                    out.union_with(successor_live);
                }
            }
            // 终结符位于语句之后，其读取与后继活跃值一起经过块内定义消去。
            terminator_reads.clear();
            terminator_locals(editor, block, &mut terminator_reads);
            out.union_with(&terminator_reads);
            out.subtract(&kill[block.index()]);
            // 先读后写的槽仍依赖入口值，不能让后续定义消去向上暴露的读取。
            out.union_with(&generated_by_block[block.index()]);
            if live_in[block.index()] != out {
                live_in[block.index()] = out.clone();
                changed = true;
            }
        }
        if !changed {
            return live_in;
        }
    }
}

fn live_out(editor: &Editor, block: BlockId, live_in: &[LocalSet]) -> LocalSet {
    let mut out = LocalSet::new();
    for successor in editor.terminator(block).successors() {
        if let Some(successor_live) = live_in.get(successor.index()) {
            out.union_with(successor_live);
        }
    }
    terminator_locals(editor, block, &mut out);
    out
}

fn terminator_locals(editor: &Editor, block: BlockId, out: &mut LocalSet) {
    use super::super::body::{Callee, SuspendReason, Terminator};
    let operand = |operand: &super::super::body::Operand, out: &mut LocalSet| {
        if let super::super::body::Operand::Copy(place)
        | super::super::body::Operand::MoveInternal(place) = operand
        {
            out.insert(place.local);
        }
    };
    match editor.terminator(block) {
        Terminator::SwitchInt { value, .. } => operand(value, out),
        Terminator::Call { callee, args, .. } => {
            if let Callee::Value(value) = callee {
                operand(value, out);
            }
            for argument in args {
                operand(argument, out);
            }
        }
        Terminator::Panic { payload, .. } => operand(payload, out),
        // `Return` 隐式读取返回槽 LocalId(0)。
        Terminator::Return => {
            out.insert(LocalId(0));
        }
        Terminator::Suspend { reason, .. } => match reason {
            SuspendReason::ChanSend { channel, value } => {
                operand(channel, out);
                operand(value, out);
            }
            SuspendReason::ChanRecv { channel } | SuspendReason::JoinWait { join: channel } => {
                operand(channel, out)
            }
            SuspendReason::Yield => {}
        },
        _ => {}
    }
}
