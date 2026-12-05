use crate::analysis::domain::{AbstractState, Interval, Relation, ValueKey};
use crate::analysis::interpret::body_of;
use crate::analysis::transfer;
use crate::analysis::transfer_gir::{IndexedBody, sync_resolved};
use crate::gir::body::GirBody;
use crate::hir::{ExprId, ExprKind, LocalId, Module, Owner, Res, Type};

fn probe() -> crate::FrontendOutput {
    super::compile(
        &[(
            "main.gg",
            "use std.any.{Any}\n#[used] fn probe(x: i8, y: u8, wide: i128, text: string) i8 {\n _ = x\n _ = y\n _ = wide\n _ = text\n let erased: dyn Any = x\n _ = erased\n let spare = 9\n _ = 42\n x\n }\nfn main() {}",
        )],
        &crate::QueryEngine::new(),
    )
}

fn owner_body<'a>(output: &'a crate::FrontendOutput, name: &str) -> (&'a Owner, &'a GirBody) {
    let module = output.hir.module();
    let (index, owner) = module
        .owners
        .iter()
        .enumerate()
        .find(|(_, owner)| module.definitions[owner.definition.index()].name == name)
        .expect("形成测试 owner");
    let body = body_of(
        module,
        &output.gir,
        u32::try_from(index).expect("owner 编号"),
    );
    (owner, body)
}

fn resolved(owner: &Owner) -> impl Iterator<Item = (ExprId, LocalId)> + '_ {
    owner
        .expressions
        .iter()
        .enumerate()
        .filter_map(|(index, expression)| match expression.kind {
            ExprKind::Resolved(Res::Local(local)) => {
                Some((ExprId(u32::try_from(index).expect("表达式编号")), local))
            }
            _ => None,
        })
}

fn entry(owner: &Owner) -> AbstractState {
    AbstractState::entry(
        owner.locals.len(),
        owner.expressions.len(),
        owner.parameters.len(),
    )
}

/// 每次从 HIR 全扫描、重算类型边界，不依赖待测索引或缓存失效标记。
fn full_scan(module: &Module, owner: &Owner, state: &mut AbstractState) {
    if !state.reachable {
        return;
    }
    for (expr, local) in resolved(owner) {
        state.expr_range[expr.index()] =
            transfer::integer_range(module, owner, expr, state.local_range[local.index()]);
        state.expr_len[expr.index()] = state.local_len[local.index()];
        for (left, right) in [
            (ValueKey::Expr(expr), ValueKey::Local(local)),
            (ValueKey::ExprLen(expr), ValueKey::LocalLen(local)),
        ] {
            state.relate(Relation::new(left, right, 0));
            state.relate(Relation::new(right, left, 0));
        }
    }
    state.relations_synced = true;
    state.mark_derived();
}

fn assert_sync(module: &Module, owner: &Owner, body: &IndexedBody<'_>, state: &mut AbstractState) {
    let mut expected = state.clone();
    full_scan(module, owner, &mut expected);
    sync_resolved(body, state);
    assert!(
        state.semantic_eq(&expected),
        "增量派生与全扫描不同：实际={state:?}，预期={expected:?}"
    );
}

#[test]
fn unknown_resolved_range_is_independent_of_previous_states() {
    let output = probe();
    let module = output.hir.module();
    let (owner, body) = owner_body(&output, "probe");
    let indexed = IndexedBody::new(module, body, owner);
    let (expr, local) = resolved(owner)
        .find(|(expr, local)| {
            owner.locals[local.index()].name == "x"
                && owner.expression_types[expr.index()] == owner.locals[local.index()].ty
        })
        .expect("读取参数的 resolved 表达式");
    let mut first = entry(owner);
    sync_resolved(&indexed, &mut first);

    let mut narrow = entry(owner);
    narrow.set_range(ValueKey::Local(local), Interval::point(7));
    sync_resolved(&indexed, &mut narrow);
    let mut later = entry(owner);
    sync_resolved(&indexed, &mut later);

    assert_eq!(
        first.range(ValueKey::Expr(expr)),
        later.range(ValueKey::Expr(expr)),
        "相同 UNKNOWN 输入的结果不能取决于之前是否同步过窄状态"
    );
    assert_eq!(
        first.range(ValueKey::Expr(expr)),
        Interval { lo: -128, hi: 127 }
    );
}

#[test]
fn resolved_writes_match_full_scan_for_each_value_kind() {
    let output = probe();
    let module = output.hir.module();
    let (owner, body) = owner_body(&output, "probe");
    let indexed = IndexedBody::new(module, body, owner);
    let pairs: Vec<_> = resolved(owner).collect();
    assert!(
        pairs
            .iter()
            .any(|(_, local)| owner.locals[local.index()].name == "text")
    );
    assert!(
        pairs
            .iter()
            .filter(|(_, local)| owner.locals[local.index()].name == "x")
            .count()
            > 1
    );
    assert!(pairs.iter().any(|(expr, local)| {
        owner.locals[local.index()].name == "wide"
            && matches!(
                module.types[owner.expression_types[expr.index()].index()],
                Type::Int {
                    signed: true,
                    bits: 128
                }
            )
    }));
    assert!(
        pairs.iter().any(|(expr, local)| {
            owner.locals[local.index()].name == "x"
                && owner.expression_types[expr.index()] != owner.locals[local.index()].ty
                && matches!(
                    module.types[owner.expression_types[expr.index()].index()],
                    Type::Dyn(_)
                )
        }),
        "真实擦除必须保留 resolved local 身份并改变表达式类型"
    );
    let mut state = entry(owner);
    assert_sync(module, owner, &indexed, &mut state);
    for interval in [
        Interval::EMPTY,
        Interval::point(7),
        Interval::point(-129),
        Interval::point(256),
        Interval::point(i128::MIN),
        Interval::point(i128::MAX),
        Interval::UNKNOWN,
    ] {
        for &(expr, local) in &pairs {
            for key in [
                ValueKey::Local(local),
                ValueKey::LocalLen(local),
                ValueKey::Expr(expr),
                ValueKey::ExprLen(expr),
            ] {
                state.set_range(key, interval);
                assert_sync(module, owner, &indexed, &mut state);
            }
        }
    }
    // 批量写入超过内联脏键容量，同时覆盖没有 resolved 依赖的 local 与普通表达式。
    for index in 0..owner.locals.len() {
        state.set_range(ValueKey::Local(LocalId(index as u32)), Interval::point(3));
    }
    for index in 0..owner.expressions.len() {
        let expr = ExprId(index as u32);
        state.set_range(ValueKey::Expr(expr), Interval::point(19));
        state.set_range(ValueKey::ExprLen(expr), Interval::point(23));
    }
    assert_sync(module, owner, &indexed, &mut state);
    assert_sync(module, owner, &indexed, &mut state);

    let (owner, body) = owner_body(&output, "main");
    assert_eq!(resolved(owner).count(), 0);
    let indexed = IndexedBody::new(module, body, owner);
    assert_sync(module, owner, &indexed, &mut entry(owner));
}

#[test]
fn resolved_state_transitions_match_full_scan() {
    let output = probe();
    let module = output.hir.module();
    let (owner, body) = owner_body(&output, "probe");
    let indexed = IndexedBody::new(module, body, owner);
    let (expr, local) = resolved(owner).next().expect("参数引用");
    let mut left = entry(owner);
    assert_sync(module, owner, &indexed, &mut left);
    left.set_range(ValueKey::Local(local), Interval::point(1));
    left.set_range(ValueKey::LocalLen(local), Interval::point(4));
    let mut right = left.clone();
    right.set_range(ValueKey::Expr(expr), Interval::point(99));
    let mut copied = AbstractState::bottom(0, 0);
    copied.copy_from(&left);
    for state in [&mut right, &mut copied, &mut left] {
        assert_sync(module, owner, &indexed, state);
    }

    right.set_range(ValueKey::Local(local), Interval::point(2));
    right.set_range(ValueKey::LocalLen(local), Interval::point(8));
    right.bump_local(local);
    let mut widened = left.clone();
    assert!(left.join(&right));
    assert_sync(module, owner, &indexed, &mut left);
    assert!(widened.widen(&right));
    assert_sync(module, owner, &indexed, &mut widened);
    assert_sync(module, owner, &indexed, &mut right);

    copied.bump_heap();
    assert_sync(module, owner, &indexed, &mut copied);
    left.bump_foreign();
    assert_sync(module, owner, &indexed, &mut left);
    right.bump_local(local);
    assert_sync(module, owner, &indexed, &mut right);
    copied.reset_unreachable();
    assert_sync(module, owner, &indexed, &mut copied);
    assert!(!left.join(&copied));
    assert_sync(module, owner, &indexed, &mut left);
    assert!(copied.join(&right));
    assert_sync(module, owner, &indexed, &mut copied);
    copied.copy_from(&widened);
    assert_sync(module, owner, &indexed, &mut copied);
}
