//! GIR 结构、初始化、cleanup 序列、ScopedView 与 NoSafepoint 不变量。
use super::body::*;
use super::gir_error;
use crate::Diagnostic;
use crate::hir::{self, CleanupAction};

pub fn verify(module: &hir::Module, body: &GirBody) -> Result<(), Diagnostic> {
    verify_inner(module, None, body)
}

pub(crate) fn verify_for_owner(
    module: &hir::Module,
    owner: &hir::Owner,
    body: &GirBody,
) -> Result<(), Diagnostic> {
    debug_assert_eq!(owner.definition, body.owner);
    verify_inner(module, Some(owner), body)
}

fn verify_inner(
    module: &hir::Module,
    owner: Option<&hir::Owner>,
    body: &GirBody,
) -> Result<(), Diagnostic> {
    let owner = owner.or_else(|| find_owner(module, body.owner));
    structure(owner, body)?;
    let (has_views, has_no_safepoint) = statements(body)?;
    predecessors(body)?;
    storage(body)?;
    cleanup_sequences(owner, body)?;
    suspend_cancelled(body)?;
    if has_views {
        scoped_views(body)?;
    }
    if has_no_safepoint {
        no_safepoint(body)?;
    }
    Ok(())
}

fn find_owner(module: &hir::Module, definition: hir::DefId) -> Option<&hir::Owner> {
    // HIR verifier 保证 `module.owners` 按 `definition` 严格升序。
    module
        .owners
        .binary_search_by_key(&definition, |candidate| candidate.definition)
        .ok()
        .map(|index| &module.owners[index])
}

fn structure(owner: Option<&hir::Owner>, body: &GirBody) -> Result<(), Diagnostic> {
    if body.revision != GIR_REVISION {
        return Err(gir_error("GIR revision 与规范不一致"));
    }
    if body.entry.index() >= body.blocks.len() {
        return Err(gir_error("GIR 入口 block 越界"));
    }
    if body.locals.is_empty() || body.locals[0].kind != LocalKind::Return {
        return Err(gir_error("LocalId(0) 必须是返回槽"));
    }
    let expected_expressions = owner
        .map(|owner| owner.expressions.len())
        .unwrap_or(body.expression_locals.len());
    if body.expression_locals.len() != expected_expressions {
        return Err(gir_error("GIR 表达式 local 表与 HIR owner 不对齐"));
    }
    for (index, block) in body.blocks.iter().enumerate() {
        if (block.statements.end as usize) > body.statements.len()
            || (block.predecessors.end as usize) > body.predecessors.len()
        {
            return Err(gir_error(&format!("block {index} 的范围越界")));
        }
        for successor in block.terminator.successors() {
            if successor.index() >= body.blocks.len() {
                return Err(gir_error("终结符后继越界"));
            }
        }
        check_terminator(body, &block.terminator)?;
    }
    Ok(())
}

fn check_terminator(body: &GirBody, terminator: &Terminator) -> Result<(), Diagnostic> {
    match terminator {
        Terminator::Call { destination, .. } => place_in_body(body, *destination),
        Terminator::SwitchInt { value, .. } => operand_in_body(body, value),
        Terminator::Panic { payload, .. } => operand_in_body(body, payload),
        Terminator::Suspend {
            reason,
            safepoint,
            cancelled,
            ..
        } => {
            if safepoint.index() >= body.safepoints.len() {
                return Err(gir_error("Suspend 缺少 safepoint"));
            }
            match reason {
                SuspendReason::ChanSend { .. } if cancelled.is_none() => {
                    Err(gir_error("ChanSend 必须有 cancelled 后继"))
                }
                SuspendReason::ChanRecv { .. }
                | SuspendReason::JoinWait { .. }
                | SuspendReason::Yield
                    if cancelled.is_some() =>
                {
                    Err(gir_error("非 send 的 Suspend 不能有 cancelled"))
                }
                _ => Ok(()),
            }
        }
        Terminator::SelectCommit {
            cases, safepoint, ..
        } => {
            if safepoint.index() >= body.safepoints.len()
                || (cases.end as usize) > body.select_cases.len()
            {
                return Err(gir_error("SelectCommit 范围越界"));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn place_in_body(body: &GirBody, place: Place) -> Result<(), Diagnostic> {
    if place.local.index() >= body.locals.len()
        || place.projections.1 as usize > body.projections.len()
    {
        return Err(gir_error("place 引用越界"));
    }
    Ok(())
}

fn operand_in_body(body: &GirBody, operand: &Operand) -> Result<(), Diagnostic> {
    match operand {
        Operand::Copy(place) | Operand::MoveInternal(place) => place_in_body(body, *place),
        Operand::Constant(id) if id.index() >= body.constants.len() => {
            Err(gir_error("常量引用越界"))
        }
        _ => Ok(()),
    }
}

fn statements(body: &GirBody) -> Result<(bool, bool), Diagnostic> {
    let mut has_views = false;
    let mut has_no_safepoint = false;
    for statement in &body.statements {
        match &statement.kind {
            StatementKind::Assign(place, rvalue) => {
                place_in_body(body, *place)?;
                rvalue_in_body(body, rvalue)?;
            }
            StatementKind::ValueAction { place, .. }
            | StatementKind::ResourceAction { place, .. }
            | StatementKind::SetDiscriminant { place, .. } => place_in_body(body, *place)?,
            StatementKind::GcWrite {
                owner,
                destination,
                value,
            } => {
                place_in_body(body, *owner)?;
                place_in_body(body, *destination)?;
                operand_in_body(body, value)?;
            }
            StatementKind::ScopedViewBegin { .. } | StatementKind::ScopedViewEnd { .. } => {
                has_views = true;
            }
            StatementKind::NoSafepointBegin(_) | StatementKind::NoSafepointEnd(_) => {
                has_no_safepoint = true;
            }
            _ => {}
        }
    }
    Ok((has_views, has_no_safepoint))
}

fn rvalue_in_body(body: &GirBody, rvalue: &Rvalue) -> Result<(), Diagnostic> {
    match rvalue {
        Rvalue::Use(operand)
        | Rvalue::UnaryOp { operand, .. }
        | Rvalue::Cast { operand, .. }
        | Rvalue::Repeat { operand, .. }
        | Rvalue::DynErase { operand, .. } => operand_in_body(body, operand),
        Rvalue::BinaryOp { left, right, .. } | Rvalue::Compare { left, right, .. } => {
            operand_in_body(body, left)?;
            operand_in_body(body, right)
        }
        Rvalue::CheckedOp { operands, .. }
        | Rvalue::Aggregate { operands, .. }
        | Rvalue::AllocObject { operands, .. }
        | Rvalue::Intrinsic { operands, .. } => {
            for operand in operands {
                operand_in_body(body, operand)?;
            }
            Ok(())
        }
        Rvalue::Discriminant(place)
        | Rvalue::Len(place)
        | Rvalue::Ref(place)
        | Rvalue::RawAddress(place)
        | Rvalue::ValueCopy(place)
        | Rvalue::CowSnapshot(place) => place_in_body(body, *place),
        Rvalue::AllocArray { length, .. } => operand_in_body(body, length),
        Rvalue::StackSlotAddress(local) if local.index() >= body.locals.len() => {
            Err(gir_error("StackSlotAddress 越界"))
        }
        _ => Ok(()),
    }
}

fn predecessors(body: &GirBody) -> Result<(), Diagnostic> {
    // 块编号按升序扫描，用单个游标数组原地核对每个块的前驱切片，避免分配 B 个 Vec。
    let mut cursors = vec![0usize; body.blocks.len()];
    for (index, block) in body.blocks.iter().enumerate() {
        let pred = BlockId(index as u32);
        for successor in block.terminator.successors() {
            let succ_index = successor.index();
            let actual = body.predecessors_of(successor);
            let cursor = cursors[succ_index];
            if actual.get(cursor) != Some(&pred) {
                return Err(gir_error("前驱表与终结符后继不一致"));
            }
            cursors[succ_index] = cursor + 1;
        }
    }
    for (index, &count) in cursors.iter().enumerate() {
        if body.predecessors_of(BlockId(index as u32)).len() != count {
            return Err(gir_error("前驱表与终结符后继不一致"));
        }
    }
    Ok(())
}

fn storage(body: &GirBody) -> Result<(), Diagnostic> {
    let mut live = vec![false; body.locals.len()];
    let mut seen = vec![false; body.blocks.len()];
    // 回滚栈记录每次 StorageLive/StorageDead 变更，替代每块克隆整个 live 向量。
    let mut undo = Vec::new();
    walk_storage(body, body.entry, &mut live, &mut seen, &mut undo)
}

fn walk_storage(
    body: &GirBody,
    block: BlockId,
    live: &mut [bool],
    seen: &mut [bool],
    undo: &mut Vec<(u32, bool)>,
) -> Result<(), Diagnostic> {
    if seen[block.index()] {
        return Ok(());
    }
    seen[block.index()] = true;
    for statement in body.block_statements(block) {
        match &statement.kind {
            StatementKind::StorageLive(local) => {
                if live[local.index()] {
                    return Err(gir_error("重复 StorageLive"));
                }
                undo.push((local.0, false));
                live[local.index()] = true;
            }
            StatementKind::StorageDead(local) => {
                if !live[local.index()] {
                    return Err(gir_error("未配对的 StorageDead"));
                }
                undo.push((local.0, true));
                live[local.index()] = false;
            }
            StatementKind::Assign(place, _) if !live[place.local.index()] => {
                return Err(gir_error(&format!("写入未激活 local {}", place.local.0)));
            }
            _ => {}
        }
    }
    let exit_mark = undo.len();
    for successor in body.blocks[block.index()].terminator.successors() {
        if !seen[successor.index()] {
            walk_storage(body, successor, live, seen, undo)?;
            while undo.len() > exit_mark {
                let (local, previous) = undo.pop().expect("undo mark 有效");
                live[local as usize] = previous;
            }
        }
    }
    Ok(())
}

fn cleanup_sequences(owner: Option<&hir::Owner>, body: &GirBody) -> Result<(), Diagnostic> {
    let Some(owner) = owner else {
        return Err(gir_error("GIR body 没有对应 HIR owner"));
    };
    for record in &body.exit_records {
        let Some(plan) = owner.cleanup_plans.get(record.plan as usize) else {
            return Err(gir_error("ExitRecord 引用未知 CleanupPlan"));
        };
        let expected =
            &owner.cleanup_actions[plan.actions.start as usize..plan.actions.end as usize];
        let actual = reconstruct(body, record);
        if actual != expected {
            return Err(gir_error("GIR cleanup 动作序列与 HIR CleanupPlan 不一致"));
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "slow-tests"))]
pub(super) fn reconstruct_for_test(body: &GirBody, record: &ExitRecord) -> Vec<CleanupAction> {
    reconstruct(body, record)
}

fn reconstruct(body: &GirBody, record: &ExitRecord) -> Vec<CleanupAction> {
    let mut regions: Vec<_> = body
        .cleanup_regions
        .iter()
        .filter(|region| region.chain == record.chain)
        .collect();
    regions.sort_by_key(|region| region.order);
    let mut actions = Vec::new();
    let mut current = Some(record.entry);
    while let Some(block) = current {
        if record.destination == Some(block) {
            break;
        }
        if matches!(
            body.blocks[block.index()].terminator,
            Terminator::Return | Terminator::ResumePanic
        ) {
            break;
        }
        if let Some(region) = regions.iter().find(|region| region.entry == block) {
            actions.push(region.action.clone());
            current = Some(region.exit);
            continue;
        }
        break;
    }
    actions
}

fn suspend_cancelled(body: &GirBody) -> Result<(), Diagnostic> {
    for block in &body.blocks {
        if let Terminator::SelectCommit {
            cases, cancelled, ..
        } = &block.terminator
        {
            let has_send = body.select_cases[cases.start as usize..cases.end as usize]
                .iter()
                .any(|case| matches!(case.operation, SelectOperation::Send { .. }));
            if has_send != cancelled.is_some() {
                return Err(gir_error("SelectCommit 的 cancelled 必须与 send case 一致"));
            }
        }
    }
    Ok(())
}

fn scoped_views(body: &GirBody) -> Result<(), Diagnostic> {
    let mut open: Vec<LocalId> = Vec::new();
    let mut seen = vec![false; body.blocks.len()];
    walk_views(body, body.entry, &mut open, &mut seen, false)
}

fn walk_views(
    body: &GirBody,
    block: BlockId,
    open: &mut Vec<LocalId>,
    seen: &mut [bool],
    in_cleanup: bool,
) -> Result<(), Diagnostic> {
    if seen[block.index()] {
        return Ok(());
    }
    seen[block.index()] = true;
    let start_len = open.len();
    for statement in body.block_statements(block) {
        match &statement.kind {
            StatementKind::ScopedViewBegin { token, source, .. } => {
                if body.projections_of(*source).iter().any(|projection| {
                    matches!(
                        projection,
                        Projection::Field {
                            access: Access::ScopedRead,
                            ..
                        }
                    ) && matches!(
                        statement.kind,
                        StatementKind::Assign(place, _) if place.local == source.local
                    )
                }) {
                    return Err(gir_error("ScopedRead 投影不能写入"));
                }
                open.push(*token);
            }
            StatementKind::ScopedViewEnd { token } if open.pop() != Some(*token) => {
                return Err(gir_error("ScopedViewEnd 与 Begin 不成对"));
            }
            _ => {}
        }
    }
    match &body.blocks[block.index()].terminator {
        Terminator::Suspend { .. } if !open.is_empty() => {
            return Err(gir_error("ScopedView 内不能 suspend"));
        }
        Terminator::Return | Terminator::ResumePanic | Terminator::Abort
            if !open.is_empty() && !in_cleanup =>
        {
            return Err(gir_error("ScopedView 在出口未闭合"));
        }
        _ => {}
    }
    let snapshot = open.clone();
    for successor in body.blocks[block.index()].terminator.successors() {
        *open = snapshot.clone();
        walk_views(
            body,
            successor,
            open,
            seen,
            in_cleanup || body.blocks[successor.index()].cleanup,
        )?;
    }
    let _ = start_len;
    Ok(())
}

fn no_safepoint(body: &GirBody) -> Result<(), Diagnostic> {
    let mut open: Vec<NoSafepointRegionId> = Vec::new();
    let mut seen = vec![false; body.blocks.len()];
    walk_regions(body, body.entry, &mut open, &mut seen)
}

fn walk_regions(
    body: &GirBody,
    block: BlockId,
    open: &mut Vec<NoSafepointRegionId>,
    seen: &mut [bool],
) -> Result<(), Diagnostic> {
    if seen[block.index()] {
        return Ok(());
    }
    seen[block.index()] = true;
    for statement in body.block_statements(block) {
        match &statement.kind {
            StatementKind::PlatformCall { .. } if !open.is_empty() => {
                return Err(gir_error("NoSafepointRegion 内不能调用平台范围原语"));
            }
            StatementKind::RuntimeMachineCall { .. } if !open.is_empty() => {
                return Err(gir_error("NoSafepointRegion 内不能调用 runtime 机器原语"));
            }
            StatementKind::NoSafepointBegin(id) => {
                if id.index() >= body.no_safepoint_regions.len() {
                    return Err(gir_error("NoSafepointRegion 越界"));
                }
                open.push(*id);
            }
            StatementKind::NoSafepointEnd(id) => {
                if open.pop() != Some(*id) {
                    return Err(gir_error("NoSafepointEnd 与 Begin 不成对"));
                }
            }
            StatementKind::SafepointPoll(_) if !open.is_empty() => {
                return Err(gir_error("NoSafepointRegion 内不能 poll"));
            }
            _ => {}
        }
    }
    match &body.blocks[block.index()].terminator {
        Terminator::Call { call_kind, .. }
            if !open.is_empty() && !matches!(call_kind, CallKind::Managed) =>
        {
            return Err(gir_error("NoSafepointRegion 内不能外调"));
        }
        Terminator::Suspend { .. } | Terminator::SelectCommit { .. } | Terminator::Panic { .. }
            if !open.is_empty() =>
        {
            return Err(gir_error("NoSafepointRegion 内不能 suspend/panic"));
        }
        _ => {}
    }
    let snapshot = open.clone();
    for successor in body.blocks[block.index()].terminator.successors() {
        *open = snapshot.clone();
        walk_regions(body, successor, open, seen)?;
    }
    Ok(())
}
