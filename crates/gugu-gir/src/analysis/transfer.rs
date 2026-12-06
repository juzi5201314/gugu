//! 指令与终结符的抽象状态转移、assume 与长度/别名失效。

use super::domain::{AbstractState, BranchUndo, Interval, Relation, ValueKey};
use super::types::FunctionSummary;
use crate::ast::{BinOp, UnOp};
use crate::hir::{self, CallTarget, ExprId, ExprKind, LocalId, Module, Owner, Res, Type};
use crate::mono::instantiate::CallSite;

pub fn copy_local(
    module: &Module,
    owner: &Owner,
    state: &mut AbstractState,
    id: ExprId,
    local: LocalId,
) {
    state.set_range(ValueKey::Expr(id), state.range(ValueKey::Local(local)));
    state.relate(Relation::new(ValueKey::Expr(id), ValueKey::Local(local), 0));
    state.relate(Relation::new(ValueKey::Local(local), ValueKey::Expr(id), 0));
    seed_array_len(module, owner, state, id);
    let len = state.range(ValueKey::LocalLen(local));
    state.set_range(ValueKey::ExprLen(id), len);
}

pub fn compare_interval(op: BinOp, lhs: Interval, rhs: Interval) -> Interval {
    if lhs.is_empty() || rhs.is_empty() {
        return Interval::EMPTY;
    }
    match op {
        BinOp::Lt if lhs.hi < rhs.lo => Interval::point(1),
        BinOp::Lt if lhs.lo >= rhs.hi => Interval::point(0),
        BinOp::Le if lhs.hi <= rhs.lo => Interval::point(1),
        BinOp::Le if lhs.lo > rhs.hi => Interval::point(0),
        BinOp::Gt if lhs.lo > rhs.hi => Interval::point(1),
        BinOp::Gt if lhs.hi <= rhs.lo => Interval::point(0),
        BinOp::Ge if lhs.lo >= rhs.hi => Interval::point(1),
        BinOp::Ge if lhs.hi < rhs.lo => Interval::point(0),
        BinOp::Eq if lhs.singleton().is_some() && lhs.singleton() == rhs.singleton() => {
            Interval::point(1)
        }
        BinOp::Eq if lhs.hi < rhs.lo || rhs.hi < lhs.lo => Interval::point(0),
        BinOp::Ne if lhs.singleton().is_some() && lhs.singleton() == rhs.singleton() => {
            Interval::point(0)
        }
        BinOp::Ne if lhs.hi < rhs.lo || rhs.hi < lhs.lo => Interval::point(1),
        _ => Interval { lo: 0, hi: 1 },
    }
}

pub fn assume(
    state: &mut AbstractState,
    undo: &mut BranchUndo,
    cond: ExprId,
    value: bool,
    owner: &Owner,
) {
    if !state.reachable {
        return;
    }
    let interval = state.range(ValueKey::Expr(cond));
    if value && interval.hi < 1 {
        state.reachable = false;
        return;
    }
    if !value && interval.lo > 0 {
        state.reachable = false;
        return;
    }
    if let ExprKind::Binary {
        operation,
        left,
        right,
        ..
    } = &owner.expressions[cond.index()].kind
    {
        assume_compare(state, undo, *operation, *left, *right, value);
    }
}

fn assume_compare(
    state: &mut AbstractState,
    undo: &mut BranchUndo,
    op: BinOp,
    left: ExprId,
    right: ExprId,
    truth: bool,
) {
    let op = if truth { op } else { negate(op) };
    let mut lhs = state.range(ValueKey::Expr(left));
    let mut rhs = state.range(ValueKey::Expr(right));
    match op {
        BinOp::Lt => {
            lhs.hi = lhs.hi.min(rhs.hi.saturating_sub(1));
            rhs.lo = rhs.lo.max(lhs.lo.saturating_add(1));
            undo.relate(
                state,
                Relation::new(ValueKey::Expr(left), ValueKey::Expr(right), -1),
            );
        }
        BinOp::Le => {
            lhs.hi = lhs.hi.min(rhs.hi);
            rhs.lo = rhs.lo.max(lhs.lo);
            undo.relate(
                state,
                Relation::new(ValueKey::Expr(left), ValueKey::Expr(right), 0),
            );
        }
        BinOp::Gt => assume_compare(state, undo, BinOp::Lt, right, left, true),
        BinOp::Ge => assume_compare(state, undo, BinOp::Le, right, left, true),
        BinOp::Eq => {
            let meet = lhs.meet(rhs);
            lhs = meet;
            rhs = meet;
        }
        _ => return,
    }
    undo.set_range(state, ValueKey::Expr(left), lhs);
    undo.set_range(state, ValueKey::Expr(right), rhs);
    meet_related(state, undo, ValueKey::Expr(left), lhs);
    meet_related(state, undo, ValueKey::Expr(right), rhs);
}

fn negate(op: BinOp) -> BinOp {
    match op {
        BinOp::Lt => BinOp::Ge,
        BinOp::Le => BinOp::Gt,
        BinOp::Gt => BinOp::Le,
        BinOp::Ge => BinOp::Lt,
        BinOp::Eq => BinOp::Ne,
        BinOp::Ne => BinOp::Eq,
        other => other,
    }
}

fn apply_len(
    module: &Module,
    owner: &Owner,
    state: &mut AbstractState,
    id: ExprId,
    arguments: std::ops::Range<u32>,
) {
    let receiver = owner.expression_ids[arguments.start as usize];
    let key = len_key(owner, receiver);
    seed_array_len(module, owner, state, receiver);
    state.set_range(ValueKey::Expr(id), state.range(key));
    state.relate(Relation::new(ValueKey::Expr(id), key, 0));
    state.relate(Relation::new(key, ValueKey::Expr(id), 0));
}

pub fn apply_site(
    module: &Module,
    owner: &Owner,
    state: &mut AbstractState,
    site: CallSite,
    callees: &dyn Fn(CallSite) -> Option<FunctionSummary>,
) {
    match site {
        CallSite::Expression(id) => {
            let expr = ExprId(id);
            match &owner.expressions[expr.index()].kind {
                ExprKind::Call { target, .. } | ExprKind::SpawnCall { target, .. } => {
                    apply_call(module, owner, state, expr, target, callees);
                    if matches!(
                        owner.expressions[expr.index()].kind,
                        ExprKind::SpawnCall { .. }
                    ) {
                        state.effects.suspend = true;
                        state.effects.allocate = true;
                        state.bump_heap();
                    }
                }
                ExprKind::Intrinsic {
                    operation: hir::Builtin::Len,
                    arguments,
                    ..
                } => apply_len(module, owner, state, expr, arguments.clone()),
                _ => apply_effects(owner, state, expr),
            }
        }
        CallSite::Dispatch(dispatch) => apply_dispatch(owner, state, dispatch, callees),
        CallSite::Initializer(statement) => apply_initializer(state, statement, callees),
        CallSite::StaticInit(definition) => apply_summary(
            state,
            &callees(CallSite::StaticInit(definition))
                .unwrap_or_else(FunctionSummary::conservative),
        ),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "分支收窄需要状态、撤销日志、比较操作以及两侧的键和区间"
)]
pub fn refine_compare(
    state: &mut AbstractState,
    undo: &mut BranchUndo,
    op: BinOp,
    left: Option<ValueKey>,
    left_range: Interval,
    right: Option<ValueKey>,
    right_range: Interval,
    truth: bool,
) {
    let op = if truth { op } else { negate(op) };
    let mut lhs = left_range;
    let mut rhs = right_range;
    match op {
        BinOp::Lt => {
            lhs.hi = lhs.hi.min(rhs.hi.saturating_sub(1));
            rhs.lo = rhs.lo.max(lhs.lo.saturating_add(1));
        }
        BinOp::Le => {
            lhs.hi = lhs.hi.min(rhs.hi);
            rhs.lo = rhs.lo.max(lhs.lo);
        }
        BinOp::Gt => {
            refine_compare(
                state,
                undo,
                BinOp::Lt,
                right,
                right_range,
                left,
                left_range,
                true,
            );
            return;
        }
        BinOp::Ge => {
            refine_compare(
                state,
                undo,
                BinOp::Le,
                right,
                right_range,
                left,
                left_range,
                true,
            );
            return;
        }
        BinOp::Eq => {
            let meet = lhs.meet(rhs);
            lhs = meet;
            rhs = meet;
        }
        _ => return,
    }
    if let Some(key) = left {
        undo.set_range(state, key, lhs);
        meet_related(state, undo, key, lhs);
    }
    if let Some(key) = right {
        undo.set_range(state, key, rhs);
        meet_related(state, undo, key, rhs);
    }
}

fn meet_related(
    state: &mut AbstractState,
    undo: &mut BranchUndo,
    key: ValueKey,
    interval: Interval,
) {
    // 循环只写区间字段；临时取出关系集合，在不复制事实的情况下保持有序遍历。
    let relations = std::mem::take(&mut state.relations);
    for relation in relations.iter() {
        if relation.offset() != 0 {
            continue;
        }
        if relation.left() == key.packed() {
            let other = ValueKey::unpack(relation.right());
            let current = state.range(other);
            undo.set_range(state, other, current.meet(interval));
        }
        if relation.right() == key.packed() {
            let other = ValueKey::unpack(relation.left());
            let current = state.range(other);
            undo.set_range(state, other, current.meet(interval));
        }
    }
    state.relations = relations;
}

fn apply_call(
    module: &Module,
    owner: &Owner,
    state: &mut AbstractState,
    id: ExprId,
    target: &CallTarget,
    callees: &dyn Fn(CallSite) -> Option<FunctionSummary>,
) {
    if let Some(summary) = callees(CallSite::Expression(id.0)) {
        apply_summary(state, &summary);
        // HIR 的调用效果是类型检查期上界；闭合后由选中实例取代，不再重复并入旧上界。
        apply_local_effects(module, owner, state, id);
        if matches!(owner.expressions[id.index()].kind, ExprKind::Call { .. }) {
            state.set_range(
                ValueKey::Expr(id),
                Interval {
                    lo: summary.return_lo.map(i128::from).unwrap_or(i128::MIN),
                    hi: summary.return_hi.map(i128::from).unwrap_or(i128::MAX),
                },
            );
            apply_return_relations(module, owner, state, id, &summary);
        }
    } else {
        if !matches!(
            target,
            CallTarget::Builtin(_) | CallTarget::Constructor { .. }
        ) {
            apply_summary(state, &FunctionSummary::conservative());
        }
        apply_effects(owner, state, id);
    }
}

fn apply_return_relations(
    module: &Module,
    owner: &Owner,
    state: &mut AbstractState,
    id: ExprId,
    summary: &FunctionSummary,
) {
    if summary.may_call_unknown
        || summary.may_suspend
        || summary.may_mutate_len
        || summary.writes_hidden_state
        || summary.unknown_param_access
        || !summary.write_params.is_empty()
    {
        return;
    }
    let ExprKind::Call {
        receiver,
        ref arguments,
        ..
    } = owner.expressions[id.index()].kind
    else {
        return;
    };
    for relation in &summary.return_relations {
        let super::types::ReturnRelation::EqLen { parameter } = *relation;
        let argument = receiver
            .into_iter()
            .chain(
                owner.expression_ids[usize::try_from(arguments.start).expect("参数列表起点可表示")
                    ..usize::try_from(arguments.end).expect("参数列表终点可表示")]
                    .iter()
                    .copied(),
            )
            .nth(usize::try_from(parameter).expect("参数编号可表示"));
        let Some(argument) = argument else { continue };
        seed_array_len(module, owner, state, argument);
        let key = len_key(owner, argument);
        state.set_range(ValueKey::Expr(id), state.range(key));
        state.relate(Relation::new(ValueKey::Expr(id), key, 0));
        state.relate(Relation::new(key, ValueKey::Expr(id), 0));
    }
}

fn apply_local_effects(module: &Module, owner: &Owner, state: &mut AbstractState, id: ExprId) {
    let adjustments = &owner.expressions[id.index()].adjustments;
    for adjustment in &owner.adjustments[usize::try_from(adjustments.start)
        .expect("HIR range 适配宿主")
        ..usize::try_from(adjustments.end).expect("HIR range 适配宿主")]
    {
        if let hir::Adjustment::Erase(ty) = adjustment
            && matches!(module.types[ty.index()], Type::Dyn(_))
        {
            state.effects.allocate = true;
        }
    }
    if owner.foreign_calls.iter().any(|call| call.expression == id) {
        state.bump_foreign();
    }
    state.effects.panic |= owner.checks.iter().any(|check| check.expression == id);
}

pub fn apply_dispatch(
    owner: &Owner,
    state: &mut AbstractState,
    dispatch: u32,
    callees: &dyn Fn(CallSite) -> Option<FunctionSummary>,
) {
    let summary = callees(CallSite::Dispatch(dispatch)).unwrap_or_else(|| {
        let dispatch = &owner.dispatches[usize::try_from(dispatch).expect("dispatch 编号适配宿主")];
        if dispatch.function.is_none() && !dispatch.dynamic {
            FunctionSummary::default()
        } else {
            FunctionSummary::conservative()
        }
    });
    apply_summary(state, &summary);
}

pub fn apply_initializer(
    state: &mut AbstractState,
    statement: u32,
    callees: &dyn Fn(CallSite) -> Option<FunctionSummary>,
) {
    apply_summary(
        state,
        &callees(CallSite::Initializer(statement)).unwrap_or_else(FunctionSummary::conservative),
    );
}

pub fn apply_summary(state: &mut AbstractState, summary: &FunctionSummary) {
    state.effects.panic |= summary.may_panic;
    state.effects.allocate |= summary.may_allocate;
    state.effects.suspend |= summary.may_suspend;
    state.effects.foreign |= summary.alias_foreign;
    state.effects.alias_heap |= summary.alias_heap;
    state.effects.call_unknown |= summary.may_call_unknown;
    state.effects.reads_hidden |= summary.reads_hidden_state;
    state.effects.writes_hidden |= summary.writes_hidden_state;
    if summary.may_call_unknown
        || summary.alias_foreign
        || summary.alias_heap
        || summary.may_mutate_len
        || summary.may_suspend
        || summary.writes_hidden_state
        || summary.unknown_param_access
        || !summary.write_params.is_empty()
    {
        state.bump_heap();
    }
    state.effects.resource_publish |= summary.may_mutate_len;
}

pub fn apply_effects(owner: &Owner, state: &mut AbstractState, id: ExprId) {
    let bits = owner.expressions[id.index()].effects.0;
    if bits & hir::Effects::PANIC != 0 {
        state.effects.panic = true;
    }
    if bits & hir::Effects::ALLOCATE != 0 {
        state.effects.allocate = true;
    }
    if bits & hir::Effects::SUSPEND != 0 {
        state.effects.suspend = true;
        state.bump_heap();
    }
    if bits & hir::Effects::FOREIGN != 0 {
        state.bump_foreign();
    }
    if bits & hir::Effects::WRITE != 0 {
        state.bump_heap();
    }
}

pub fn seed_array_len(module: &Module, owner: &Owner, state: &mut AbstractState, id: ExprId) {
    if let Some(length) = array_len(module, owner, id) {
        let interval = Interval::point(i128::from(length));
        state.set_range(len_key(owner, id), interval);
        state.set_range(ValueKey::ExprLen(id), interval);
        if let Some(local) = place_local(owner, id) {
            state.set_range(ValueKey::LocalLen(local), interval);
        }
    }
}

pub fn array_len(module: &Module, owner: &Owner, id: ExprId) -> Option<u64> {
    let mut ty = &module.types[owner.expression_types[id.index()].index()];
    if let Type::Ref(inner) = ty {
        ty = &module.types[inner.index()];
    }
    match ty {
        Type::Array(_, length) => length.known(),
        _ => None,
    }
}

pub fn len_key(owner: &Owner, id: ExprId) -> ValueKey {
    match place_local(owner, id) {
        Some(local) => ValueKey::LocalLen(local),
        None => ValueKey::ExprLen(id),
    }
}

pub fn place_local(owner: &Owner, id: ExprId) -> Option<LocalId> {
    match &owner.expressions[id.index()].kind {
        ExprKind::Resolved(Res::Local(local)) => Some(*local),
        ExprKind::Unary {
            operation: UnOp::Deref,
            value: base,
        } => place_local(owner, *base),
        _ => None,
    }
}

pub fn integer_range(module: &Module, owner: &Owner, id: ExprId, range: Interval) -> Interval {
    clamp_integer(module, owner.expression_types[id.index()], range)
}

pub fn clamp_integer(module: &Module, ty: hir::TypeId, range: Interval) -> Interval {
    let Some(bounds) = integer_bounds(module, ty) else {
        return range;
    };
    if range.lo < bounds.lo || range.hi > bounds.hi {
        bounds
    } else {
        range
    }
}

pub fn integer_bounds(module: &Module, ty: hir::TypeId) -> Option<Interval> {
    let Type::Int { signed, bits } = module.types[ty.index()] else {
        return None;
    };
    debug_assert!(bits > 0 && bits <= 128, "整数位宽由类型形成保证");
    if bits == 128 {
        return None;
    }
    Some(if signed {
        let magnitude = 1i128 << (bits - 1);
        Interval {
            lo: -magnitude,
            hi: magnitude - 1,
        }
    } else {
        Interval {
            lo: 0,
            hi: (1i128 << bits) - 1,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_refinement_restores_siblings_and_preserves_equalities() {
        let left = ValueKey::Local(LocalId(0));
        let right = ValueKey::Local(LocalId(1));
        let related = ValueKey::Expr(ExprId(0));
        let mut state = AbstractState::entry(2, 1, 2);
        state.set_range(left, Interval { lo: 0, hi: 10 });
        state.set_range(right, Interval { lo: 4, hi: 6 });
        state.set_range(related, Interval { lo: 0, hi: 10 });
        state.relate(Relation::new(left, related, 0));
        state.mark_derived();
        let before = state.clone();
        let mut undo = BranchUndo::default();
        for (op, truth, expected) in [
            (BinOp::Lt, true, Interval { lo: 0, hi: 5 }),
            (BinOp::Le, true, Interval { lo: 0, hi: 6 }),
            (BinOp::Gt, true, Interval { lo: 5, hi: 10 }),
            (BinOp::Ge, true, Interval { lo: 4, hi: 10 }),
            (BinOp::Eq, true, Interval { lo: 4, hi: 6 }),
            (BinOp::Ne, false, Interval { lo: 4, hi: 6 }),
            (BinOp::Eq, false, Interval { lo: 0, hi: 10 }),
        ] {
            undo.with(&mut state, |undo, state| {
                refine_compare(
                    state,
                    undo,
                    op,
                    Some(left),
                    state.range(left),
                    Some(right),
                    state.range(right),
                    truth,
                );
                assert_eq!(state.range(left), expected, "{op:?} 分支收窄");
                assert_eq!(state.range(related), expected, "等式传递必须保留");
            });
            assert_eq!(state, before, "{op:?} 分支不能污染下一个分支");
        }
    }
}
