//! GIR 内联：无 cleanup、单出口的纯标量直接调用展开到调用点。
//!
//! 候选限定为「入口直接跳转到一个以 `Return` 结束的块、出口记录只有 Normal 且
//! `entry == destination == 返回块`、语句只含 storage 标记与纯标量赋值」的 callee。
//! 参数、投影、跨体作用域与 cleanup 区域的复制属于后端阶段的内联器；这里保持调用。
use super::super::body::{
    BlockId, CallKind, Callee, CleanupChain, GirBody, LocalId, Operand, Place, Rvalue, Statement,
    StatementKind, Terminator, ValueActionKind,
};
use super::{Editor, Outcome};
use crate::Diagnostic;
use crate::gir::concrete::ConcreteCall;
use crate::hir;
use std::collections::{BTreeMap, HashMap};

/// 普通候选的成本上界。
const INLINE_MAX_COST: u32 = 32;

/// 预筛选通过的可内联 callee 及其展开语句计划。
pub(super) struct InlineCandidate<'a> {
    concrete: &'a crate::gir::concrete::ConcreteBody,
    plan: Vec<StatementKind>,
}

/// 结合内建前缀缓存筛选可内联 callee：已命中缓存的安装体直接沿用其优化前内联快照（若不可内联则跳过）。
pub(super) fn collect_candidates_with_cache<'a>(
    bodies: &'a [crate::gir::concrete::ConcreteBody],
    cached_hits: &'a [Option<std::sync::Arc<super::CachedConcreteEntry>>],
    module: &hir::Module,
    owner_by_def: &[u32],
    goal: gugu_base::OptimizationGoal,
) -> HashMap<[u8; 32], InlineCandidate<'a>> {
    let budget = match goal {
        gugu_base::OptimizationGoal::Speed => INLINE_MAX_COST,
        gugu_base::OptimizationGoal::Size => 5,
    };
    let mut candidates = HashMap::new();
    for (index, concrete) in bodies.iter().enumerate() {
        let source = match cached_hits.get(index).and_then(Option::as_ref) {
            Some(hit) => match hit.pre_inline.as_deref() {
                Some(pre) => pre,
                None => continue,
            },
            None => concrete,
        };
        if let Some(plan) = inline_plan(source, module, owner_by_def, budget) {
            candidates.insert(
                source.instance,
                InlineCandidate {
                    concrete: source,
                    plan,
                },
            );
        }
    }
    candidates
}

fn inline_plan(
    concrete: &crate::gir::concrete::ConcreteBody,
    module: &hir::Module,
    owner_by_def: &[u32],
    budget: u32,
) -> Option<Vec<StatementKind>> {
    let owner_idx = owner_by_def
        .get(concrete.body.owner.index())
        .copied()
        .unwrap_or(u32::MAX);
    if owner_idx != u32::MAX && !module.owners[owner_idx as usize].captures.is_empty() {
        return None;
    }
    if cost(&concrete.body) > budget {
        return None;
    }
    plan(&concrete.body)
}

/// 只读预判：在不构造 `Editor` 的前提下检测 caller 是否包含可内联调用点。
pub(super) fn has_candidate(
    body: &GirBody,
    calls: &[ConcreteCall],
    candidates: &HashMap<[u8; 32], InlineCandidate<'_>>,
) -> bool {
    if candidates.is_empty() {
        return false;
    }
    for block in &body.blocks {
        let Terminator::Call {
            callee,
            args,
            call_kind,
            site,
            ..
        } = &block.terminator
        else {
            continue;
        };
        if *call_kind != CallKind::Managed
            || !args.is_empty()
            || matches!(callee, Callee::StaticInit(_))
        {
            continue;
        }
        if let Some(target) = calls
            .iter()
            .find(|call| call.site == *site)
            .and_then(|call| call.target)
            && candidates.contains_key(&target)
        {
            return true;
        }
    }
    false
}

pub(super) fn run_with_candidates(
    editor: &mut Editor,
    candidates: &HashMap<[u8; 32], InlineCandidate<'_>>,
    calls: &[ConcreteCall],
    types: &[crate::gir::concrete::TypeLayout],
) -> Result<Outcome, Diagnostic> {
    let mut inlined = 0;
    for block in editor.live_blocks() {
        let (destination, normal, site) = {
            let Terminator::Call {
                callee,
                args,
                destination,
                normal,
                call_kind,
                site,
                ..
            } = editor.terminator(block)
            else {
                continue;
            };
            if *call_kind != CallKind::Managed
                || !args.is_empty()
                || matches!(callee, Callee::StaticInit(_))
            {
                continue;
            }
            (*destination, *normal, *site)
        };
        let Some(target) = calls
            .iter()
            .find(|call| call.site == site)
            .and_then(|call| call.target)
        else {
            continue;
        };
        let Some(candidate) = candidates.get(&target) else {
            continue;
        };
        if inline_call(
            editor,
            block,
            destination,
            normal,
            candidate.concrete,
            &candidate.plan,
            types,
        )? {
            inlined += 1;
        }
    }
    Ok(Outcome {
        changed: inlined > 0,
        inlined,
        checks_elided: 0,
    })
}

fn inline_call(
    editor: &mut Editor,
    block: BlockId,
    destination: Place,
    normal: BlockId,
    callee: &crate::gir::concrete::ConcreteBody,
    plan: &[StatementKind],
    types: &[crate::gir::concrete::TypeLayout],
) -> Result<bool, Diagnostic> {
    let type_map: Vec<_> = callee
        .types
        .iter()
        .map(|ty| {
            types
                .iter()
                .position(|candidate| candidate.key == ty.key)
                .map(|index| hir::TypeId(index as u32))
        })
        .collect();
    if callee
        .body
        .locals
        .iter()
        .any(|local| type_map[local.ty.index()].is_none())
        || callee
            .body
            .constants
            .iter()
            .any(|value| type_map[value.ty.index()].is_none())
    {
        return Ok(false);
    }
    let mut body = callee.body.clone();
    for local in &mut body.locals {
        local.ty = type_map[local.ty.index()].expect("已检查类型映射");
    }
    for value in &mut body.constants {
        value.ty = type_map[value.ty.index()].expect("已检查类型映射");
    }
    let mut remapped_plan = plan.to_vec();
    for kind in &mut remapped_plan {
        if let StatementKind::ValueAction { descriptor, .. } = kind {
            *descriptor = type_map[descriptor.index()]
                .ok_or_else(|| crate::gir::gir_error("内联 descriptor 缺少类型映射"))?;
        }
    }
    let callee = &body;
    let source = editor.block(block).expect("活跃 block").source.clone();
    let mut map: Vec<Option<LocalId>> = Vec::with_capacity(callee.locals.len());
    map.push(Some(destination.local));
    for local in callee.locals.iter().skip(1) {
        let mut fresh = local.clone();
        fresh.source_scope = source.scope;
        fresh.hir_local = None;
        fresh.address_taken = false;
        map.push(Some(editor.add_local(fresh)));
    }
    for kind in remapped_plan {
        let kind = remap(&kind, &map, editor, callee)?;
        editor.push_statement(
            block,
            Statement {
                kind,
                source: source.clone(),
            },
        );
    }
    editor.set_terminator(block, Terminator::Goto { target: normal });
    Ok(true)
}

pub fn run(
    editor: &mut Editor,
    module: &hir::Module,
    callees: &BTreeMap<[u8; 32], &crate::gir::concrete::ConcreteBody>,
    calls: &[ConcreteCall],
    types: &[crate::gir::concrete::TypeLayout],
    goal: gugu_base::OptimizationGoal,
) -> Result<Outcome, Diagnostic> {
    let mut inlined = 0;
    let budget = match goal {
        gugu_base::OptimizationGoal::Speed => INLINE_MAX_COST,
        gugu_base::OptimizationGoal::Size => 5,
    };
    for block in editor.live_blocks() {
        let (destination, normal, site) = {
            let Terminator::Call {
                callee,
                args,
                destination,
                normal,
                call_kind,
                site,
                ..
            } = editor.terminator(block)
            else {
                continue;
            };
            if *call_kind != CallKind::Managed
                || !args.is_empty()
                || matches!(callee, Callee::StaticInit(_))
            {
                continue;
            }
            (*destination, *normal, *site)
        };
        let Some(target) = calls
            .iter()
            .find(|call| call.site == site)
            .and_then(|call| call.target)
        else {
            continue;
        };
        let Some(callee) = callees.get(&target) else {
            continue;
        };
        if module
            .owners
            .binary_search_by_key(&callee.body.owner, |owner| owner.definition)
            .ok()
            .is_some_and(|index| !module.owners[index].captures.is_empty())
        {
            continue;
        }
        if cost(&callee.body) > budget {
            continue;
        }
        let Some(plan) = plan(&callee.body) else {
            continue;
        };
        if inline_call(editor, block, destination, normal, callee, &plan, types)? {
            inlined += 1;
        }
    }
    Ok(Outcome {
        changed: inlined > 0,
        inlined,
        checks_elided: 0,
    })
}

/// 成本上界：普通语句 1、分支 2、直接调用 5、分配 8、可能 suspend 32。
fn cost(callee: &GirBody) -> u32 {
    let mut total = 0u32;
    for statement in &callee.statements {
        total = total.saturating_add(match &statement.kind {
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_) | StatementKind::Nop => 0,
            StatementKind::Assign(_, Rvalue::CheckedOp { .. }) => 2,
            StatementKind::ValueAction { .. }
            | StatementKind::ResourceAction { .. }
            | StatementKind::GcWrite { .. } => 8,
            _ => 1,
        });
    }
    for block in &callee.blocks {
        total = total.saturating_add(match &block.terminator {
            Terminator::Call { .. } => 5,
            Terminator::Suspend { .. } | Terminator::SelectCommit { .. } => 32,
            Terminator::SwitchInt { .. } => 2,
            _ => 1,
        });
    }
    total
}

/// 返回可展开语句序列；形态不符返回 `None`。
fn plan(callee: &GirBody) -> Option<Vec<StatementKind>> {
    if !callee.cleanup_regions.is_empty()
        || !callee.no_safepoint_regions.is_empty()
        || !callee.safepoints.is_empty()
        || callee.locals.is_empty()
        || callee.blocks.len() != 2
    {
        return None;
    }
    let Terminator::Goto { target } = callee.blocks[0].terminator else {
        return None;
    };
    if target.index() != 1 || !matches!(callee.blocks[1].terminator, Terminator::Return) {
        return None;
    }
    if callee.exit_records.iter().any(|record| {
        record.chain != CleanupChain::Normal
            || record.entry.index() != 1
            || record.destination.map(BlockId::index) != Some(1)
    }) {
        return None;
    }
    let mut kinds = Vec::new();
    for statement in callee.block_statements(BlockId(0)) {
        match &statement.kind {
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_) | StatementKind::Nop => {}
            StatementKind::Assign(place, rvalue) => {
                if !place.is_local() || !pure_rvalue(rvalue) {
                    return None;
                }
            }
            StatementKind::ValueAction {
                action: ValueActionKind::Copy,
                place,
                ..
            } => {
                if !place.is_local() {
                    return None;
                }
            }
            _ => return None,
        }
        kinds.push(statement.kind.clone());
    }
    Some(kinds)
}

fn pure_rvalue(rvalue: &Rvalue) -> bool {
    match rvalue {
        Rvalue::Use(operand) => pure_operand(operand),
        Rvalue::UnaryOp { operand, .. } => pure_operand(operand),
        Rvalue::BinaryOp { left, right, .. } => pure_operand(left) && pure_operand(right),
        Rvalue::ValueCopy(place) => place.is_local(),
        _ => false,
    }
}

fn pure_operand(operand: &Operand) -> bool {
    match operand {
        Operand::Copy(place) | Operand::MoveInternal(place) => place.is_local(),
        Operand::Constant(_) => true,
        _ => false,
    }
}

fn remap(
    kind: &StatementKind,
    map: &[Option<LocalId>],
    editor: &mut Editor,
    callee: &GirBody,
) -> Result<StatementKind, Diagnostic> {
    Ok(match kind {
        // 返回槽的存储由调用方管理，内联体不再重复标记。
        StatementKind::StorageLive(local) if local.index() == 0 => StatementKind::Nop,
        StatementKind::StorageDead(local) if local.index() == 0 => StatementKind::Nop,
        StatementKind::StorageLive(local) => StatementKind::StorageLive(remap_local(*local, map)?),
        StatementKind::StorageDead(local) => StatementKind::StorageDead(remap_local(*local, map)?),
        StatementKind::Nop => StatementKind::Nop,
        StatementKind::Assign(place, rvalue) => StatementKind::Assign(
            remap_place(*place, map)?,
            remap_rvalue(rvalue, map, editor, callee)?,
        ),
        StatementKind::ValueAction {
            action: ValueActionKind::Copy,
            place,
            descriptor,
        } => StatementKind::ValueAction {
            action: ValueActionKind::Copy,
            place: remap_place(*place, map)?,
            descriptor: *descriptor,
        },
        _ => {
            return Err(crate::gir::gir_error("内联候选包含未登记语句"));
        }
    })
}

fn remap_local(local: LocalId, map: &[Option<LocalId>]) -> Result<LocalId, Diagnostic> {
    map.get(local.index())
        .copied()
        .flatten()
        .ok_or_else(|| crate::gir::gir_error("内联局部未映射"))
}

fn remap_place(place: Place, map: &[Option<LocalId>]) -> Result<Place, Diagnostic> {
    if !place.is_local() {
        return Err(crate::gir::gir_error("内联候选包含投影"));
    }
    Ok(Place::local(remap_local(place.local, map)?))
}

fn remap_rvalue(
    rvalue: &Rvalue,
    map: &[Option<LocalId>],
    editor: &mut Editor,
    callee: &GirBody,
) -> Result<Rvalue, Diagnostic> {
    let operand = |operand: &Operand, editor: &mut Editor| -> Result<Operand, Diagnostic> {
        Ok(match operand {
            Operand::Copy(place) => Operand::Copy(remap_place(*place, map)?),
            Operand::MoveInternal(place) => Operand::MoveInternal(remap_place(*place, map)?),
            Operand::Constant(id) => {
                Operand::Constant(editor.add_constant(callee.constants[id.index()].clone()))
            }
            _ => {
                return Err(crate::gir::gir_error("内联候选包含非常量操作数"));
            }
        })
    };
    Ok(match rvalue {
        Rvalue::Use(value) => Rvalue::Use(operand(value, editor)?),
        Rvalue::UnaryOp { op, operand: value } => Rvalue::UnaryOp {
            op: *op,
            operand: operand(value, editor)?,
        },
        Rvalue::BinaryOp { op, left, right } => Rvalue::BinaryOp {
            op: *op,
            left: operand(left, editor)?,
            right: operand(right, editor)?,
        },
        Rvalue::ValueCopy(place) => Rvalue::ValueCopy(remap_place(*place, map)?),
        _ => {
            return Err(crate::gir::gir_error("内联候选包含未登记 rvalue"));
        }
    })
}
