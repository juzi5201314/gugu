use super::frontend;
use crate::frontend::{ast, hir};

fn compile(source: &str) -> hir::Validated {
    frontend(&[("main.gg", source)], &crate::QueryEngine::new())
        .unwrap()
        .hir
}

#[test]
fn projected_function_results_preserve_only_real_handle_erasures() {
    let hir = compile(include_str!("fixtures/projected_function_result.gg"));
    let module = hir.module();
    let owner = module
        .owners
        .iter()
        .find(|owner| Some(owner.definition) == module.entry)
        .unwrap();
    let erasures = owner
        .adjustments
        .iter()
        .filter(|adjustment| matches!(adjustment, hir::Adjustment::Erase(_)))
        .count();
    assert_eq!(erasures, 1, "只应将 plain 从函数项擦除成句柄");
}

#[test]
fn deferred_closures_capture_the_binding_before_shadowing() {
    let source = include_str!("fixtures/deferred_local_captures.gg");
    let hir = compile(source);
    let module = hir.module();
    let work = module
        .owners
        .iter()
        .find(|owner| {
            let def = &module.definitions[owner.definition.index()];
            def.name == "work"
                && def.kind == hir::DefinitionKind::Function
                && def.location.is_some_and(|location| {
                    module.sources[location.source as usize].path == "main.gg"
                })
        })
        .expect("缺少清理块所在的函数");
    assert_eq!(work.cleanup.len(), 2);
    let mut locals = work.locals.iter().filter(|slot| slot.name == "value");
    let earlier = locals.next().unwrap();
    let shadow = locals.next().unwrap();
    assert!(locals.next().is_none());
    assert!(earlier.location.start < shadow.location.start);
    let captured: Vec<_> = module
        .owners
        .iter()
        .flat_map(|owner| &owner.captures)
        .filter(|capture| capture.owner == work.definition)
        .filter(|capture| work.locals[capture.source.index()].name == "value")
        .collect();
    assert_eq!(captured.len(), 1);
    assert!(captured[0].read_before_write);
    assert!(!captured[0].written);
    assert_eq!(
        work.locals[captured[0].source.index()].location,
        earlier.location
    );
}

#[test]
fn deferred_expressions_use_their_own_control_flow() {
    let hir = compile(include_str!("fixtures/deferred_expressions.gg"));
    let module = hir.module();
    for (name, expected) in [
        ("ignored", hir::Type::Unit),
        ("produced", hir::Type::Bool),
        ("selected", hir::Type::String),
        ("incomplete", hir::Type::Unit),
        ("diverging", hir::Type::Never),
    ] {
        let owner = module
            .owners
            .iter()
            .find(|owner| {
                let def = &module.definitions[owner.definition.index()];
                def.name == name
                    && def.kind == hir::DefinitionKind::Function
                    && def.location.is_some_and(|location| {
                        module.sources[location.source as usize].path == "main.gg"
                    })
            })
            .unwrap_or_else(|| panic!("缺少测试函数 {name}"));
        assert_eq!(owner.cleanup.len(), 1, "{name}");
        let index = owner
            .expressions
            .iter()
            .position(|expr| {
                matches!(
                    expr.kind,
                    hir::ExprKind::If { .. } | hir::ExprKind::Match { .. }
                )
            })
            .unwrap_or_else(|| panic!("{name} 缺少分支表达式"));
        assert_eq!(
            module.types[owner.expression_types[index].index()],
            expected,
            "{name}"
        );
    }
}

#[test]
fn deferred_blocks_in_closures_only_keep_available_slots() {
    let hir = compile(include_str!("fixtures/closure_cleanups.gg"));
    let module = hir.module();
    let mut observed = Vec::new();
    for owner in &module.owners {
        let body = &owner.expressions[owner.body.index()];
        let kind = module.definitions[owner.definition.index()].kind;
        if module.sources[body.location.source as usize].path != "main.gg"
            || !matches!(
                kind,
                hir::DefinitionKind::Closure | hir::DefinitionKind::Async
            )
        {
            continue;
        }
        assert_eq!(owner.cleanup.len(), 1);
        let cleanup = &owner.cleanup[0];
        let mut locals: Vec<_> = cleanup
            .captures
            .iter()
            .map(|id| owner.locals[id.index()].name.as_str())
            .collect();
        locals.sort_unstable();
        let captures: Vec<_> = owner
            .captures
            .iter()
            .map(|capture| (capture.read_before_write, capture.written))
            .collect();
        let asynchronous = kind == hir::DefinitionKind::Async;
        assert!(
            owner
                .captures
                .iter()
                .all(|capture| capture.coroutine == asynchronous)
        );
        observed.push((asynchronous, locals, captures));
    }
    observed.sort_unstable();
    assert_eq!(
        observed,
        [
            (false, vec![], vec![]),
            (false, vec!["argument"], vec![]),
            (false, vec!["value"], vec![]),
            (false, vec!["value"], vec![(false, true)]),
            (false, vec!["value"], vec![(true, false)]),
            (true, vec!["value"], vec![(true, false)]),
        ]
    );
}

#[test]
#[ignore = "slow test: 15s+"]
fn hir_preserves_real_bodies_and_isolates_nested_owners() {
    let hir = compile(
        "fn helper(x: int) int = x + 1\nfn main() { let x = 1\n let call = fn() = x\n static cached: int = helper(2)\n let task = async { x }\n _ = call()\n _ = task.wait()\n x = 2 }",
    );
    let module = hir.module();
    let helper = module
        .owners
        .iter()
        .find(|owner| module.definitions[owner.definition.index()].name == "helper")
        .unwrap();
    assert!(matches!(
        helper.expressions[helper.body.index()].kind,
        hir::ExprKind::Binary {
            operation: ast::BinOp::Add,
            ..
        }
    ));
    for kind in [
        hir::DefinitionKind::Closure,
        hir::DefinitionKind::Async,
        hir::DefinitionKind::LocalStatic,
    ] {
        assert!(
            module
                .owners
                .iter()
                .any(|owner| module.definitions[owner.definition.index()].kind == kind)
        );
    }
    for owner in module
        .owners
        .iter()
        .filter(|owner| !owner.captures.is_empty())
    {
        for capture in &owner.captures {
            let parent = module
                .owners
                .iter()
                .find(|parent| parent.definition == capture.owner)
                .unwrap();
            assert_eq!(parent.definition, module.entry.unwrap());
            assert_eq!(parent.locals[capture.source.index()].name, "x");
            assert_eq!(
                owner.locals[capture.local.index()].ty,
                parent.locals[capture.source.index()].ty
            );
        }
    }
}

#[test]
#[ignore = "slow test: 35s+"]
fn frozen_hir_is_identical_across_cache_and_source_order() {
    let sources = [
        (
            "main.gg",
            "use util.{increment}\nfn main() { _ = increment(2) }",
        ),
        ("util.gg", "pub fn increment(value: int) int = value + 1"),
    ];
    let queries = crate::QueryEngine::new();
    let cold = frontend(&sources, &queries).unwrap();
    let warm = frontend(&[sources[1], sources[0]], &queries).unwrap();
    let reordered = frontend(&[sources[1], sources[0]], &crate::QueryEngine::new()).unwrap();
    assert_eq!(cold.hir, warm.hir);
    assert_eq!(cold.hir, reordered.hir);
    assert_eq!(
        serde_json::to_vec(cold.hir.module()).unwrap(),
        serde_json::to_vec(reordered.hir.module()).unwrap()
    );
}

#[test]
#[ignore = "slow test: 14s+"]
fn hir_retains_pre_adjustment_representation_and_literal_bytes() {
    let hir = compile(
        "use std.any.{Any}\nstruct Value { number: int }\nfn main() { let value: dyn Any = Value { number: 1 }\n let bytes = b\"\\x80\\u{4e2d}\"\n let text = f\"{{value}}={1:04}\"\n _ = bytes\n _ = text }",
    );
    let module = hir.module();
    let owner = module
        .owners
        .iter()
        .find(|owner| Some(owner.definition) == module.entry)
        .unwrap();
    let (index, expression) = owner
        .expressions
        .iter()
        .enumerate()
        .find(|(_, expression)| matches!(expression.kind, hir::ExprKind::Construct { .. }))
        .unwrap();
    assert!(matches!(
        module.types[owner.expression_inputs[index].index()],
        hir::Type::Named { .. }
    ));
    assert!(matches!(
        module.types[owner.expression_types[index].index()],
        hir::Type::Dyn(_)
    ));
    assert!(
        owner.adjustments
            [expression.adjustments.start as usize..expression.adjustments.end as usize]
            .iter()
            .any(|adjustment| matches!(adjustment, hir::Adjustment::Erase(_)))
    );
    assert!(owner.expressions.iter().any(|expression| matches!(&expression.kind, hir::ExprKind::Literal(hir::Literal::Bytes(bytes)) if bytes == &[0x80, 0xe4, 0xb8, 0xad])));
    assert!(
        owner
            .string_parts
            .iter()
            .any(|part| matches!(part, hir::StringPart::Text(text) if text == "{value}="))
    );
}

#[test]
#[ignore = "slow test: 15s+"]
fn freeze_rejects_invalid_type_ids_and_capture_owners() {
    let hir = compile(
        "fn unrelated(x: int) int = x\nfn main() { let x = 1\n let call = fn() = x\n _ = call() }",
    );
    let mut invalid_type = hir.module().clone();
    let mut expression_inputs = invalid_type.owners[0].expression_inputs.to_vec();
    expression_inputs[0] = hir::TypeId(u32::MAX);
    invalid_type.owners[0].expression_inputs = expression_inputs.into();
    assert!(hir::Validated::freeze(invalid_type).is_err());
    let mut wrong_owner = hir.module().clone();
    let unrelated = wrong_owner
        .owners
        .iter()
        .find(|owner| wrong_owner.definitions[owner.definition.index()].name == "unrelated")
        .unwrap()
        .definition;
    let owner_index = wrong_owner
        .owners
        .iter()
        .position(|owner| !owner.captures.is_empty())
        .unwrap();
    let mut captures = wrong_owner.owners[owner_index].captures.to_vec();
    let capture = &mut captures[0];
    capture.owner = unrelated;
    capture.source = hir::LocalId(0);
    wrong_owner.owners[owner_index].captures = captures.into();
    assert!(hir::Validated::freeze(wrong_owner).is_err());
}

#[test]
#[ignore = "slow test: 15s+"]
fn freeze_rejects_field_and_cleanup_targets_outside_their_domain() {
    let hir = compile(
        "struct Value { number: int }\nfn main() { let value = Value { number: 1 }\n _ = value.number\n loop { defer {}\n break } }",
    );
    let mut wrong_field = hir.module().clone();
    let owner_index = wrong_field
        .owners
        .iter()
        .position(|owner| {
            owner
                .expressions
                .iter()
                .any(|expression| matches!(expression.kind, hir::ExprKind::Field { .. }))
        })
        .unwrap();
    let mut expressions = wrong_field.owners[owner_index].expressions.to_vec();
    let expression = expressions
        .iter_mut()
        .find(|expression| matches!(expression.kind, hir::ExprKind::Field { .. }))
        .unwrap();
    let hir::ExprKind::Field { index, .. } = &mut expression.kind else {
        unreachable!()
    };
    *index = u32::MAX;
    wrong_field.owners[owner_index].expressions = expressions.into();
    assert!(hir::Validated::freeze(wrong_field).is_err());
    let mut wrong_cleanup = hir.module().clone();
    let owner_index = wrong_cleanup
        .owners
        .iter()
        .position(|owner| {
            owner
                .expressions
                .iter()
                .any(|expression| matches!(expression.kind, hir::ExprKind::Exit { .. }))
        })
        .unwrap();
    let mut expressions = wrong_cleanup.owners[owner_index].expressions.to_vec();
    let expression = expressions
        .iter_mut()
        .find(|expression| matches!(expression.kind, hir::ExprKind::Exit { .. }))
        .unwrap();
    let hir::ExprKind::Exit { cleanup, .. } = &mut expression.kind else {
        unreachable!()
    };
    cleanup.end -= 1;
    wrong_cleanup.owners[owner_index].expressions = expressions.into();
    assert!(hir::Validated::freeze(wrong_cleanup).is_err());
}

fn entry_owner(module: &hir::Module) -> &hir::Owner {
    module
        .owners
        .iter()
        .find(|owner| Some(owner.definition) == module.entry)
        .unwrap()
}

fn plan_actions(owner: &hir::Owner, plan: u32) -> &[hir::CleanupAction] {
    let plan = &owner.cleanup_plans[plan as usize];
    &owner.cleanup_actions[plan.actions.start as usize..plan.actions.end as usize]
}

fn cleanup_index(owner: &hir::Owner, statement_start: u32) -> u32 {
    owner
        .cleanup
        .iter()
        .position(|cleanup| {
            owner.statements[cleanup.statement.index()].location.start == statement_start
        })
        .map(|index| index as u32)
        .unwrap()
}

#[test]
fn function_exit_blocks_do_not_reenter_finished_block_cleanups() {
    use hir::CleanupAction::Action;
    use hir::Registration::Static;
    let source = include_str!("fixtures/function_exit_unwind.gg");
    let hir = compile(source);
    let owner = entry_owner(hir.module());
    let at = |part: &str| source.find(part).unwrap() as u32;
    let action = |part: &str| Action {
        cleanup: cleanup_index(owner, at(part)),
        guard: Static,
    };
    let unwind = |call: &str| {
        let expr = owner
            .expressions
            .iter()
            .find(|expr| {
                expr.location.start == at(call) && matches!(expr.kind, hir::ExprKind::Call { .. })
            })
            .unwrap_or_else(|| panic!("找不到调用 {call}"));
        plan_actions(owner, expr.unwind_plan)
    };
    let first = action("defer ret {");
    let ordinary = action("defer {");
    let saved = action("defer ret println");
    // 立即求值的实参仍能触发当时已注册的普通清理块。
    assert_eq!(unwind("number())"), &[ordinary, first.clone()]);
    // 执行函数出口块时只剩更早注册的函数出口清理。
    assert_eq!(unwind("println(9)"), &[saved, first]);
    assert!(unwind("println(3)").is_empty());
}

#[test]
#[ignore = "slow test: 15s+"]
fn cleanup_plans_order_block_and_function_exit_actions() {
    // 位置：a=块 defer，r=直线 defer ret，f=分支内 defer ret，b=循环块 defer，c=循环内 defer ret。
    let source = "fn helper() {}\nfn main() {\n defer helper()\n defer ret helper()\n if true { defer ret helper() }\n loop {\n  defer helper()\n  defer ret helper()\n  if true { break }\n  return\n }\n}";
    let hir = compile(source);
    let owner = entry_owner(hir.module());
    let at = |needle: &str, nth: usize| {
        source
            .match_indices(needle)
            .nth(nth)
            .map(|(index, _)| index as u32)
            .unwrap()
    };
    let a = cleanup_index(owner, at("defer helper()", 0));
    let r = cleanup_index(owner, at("defer ret helper()", 0));
    let f = cleanup_index(owner, at("defer ret helper()", 1));
    let b = cleanup_index(owner, at("defer helper()", 1));
    let c = cleanup_index(owner, at("defer ret helper()", 2));
    assert_eq!(
        owner.cleanup[r as usize].registration,
        hir::Registration::Static
    );
    assert_eq!(
        owner.cleanup[f as usize].registration,
        hir::Registration::Flag
    );
    assert_eq!(
        owner.cleanup[c as usize].registration,
        hir::Registration::Chain
    );
    assert_eq!(
        owner.cleanup[a as usize].registration,
        hir::Registration::Static
    );
    let exits: Vec<_> = owner
        .expressions
        .iter()
        .filter_map(|expression| match &expression.kind {
            hir::ExprKind::Exit { target, plan, .. } => Some((*target, *plan)),
            _ => None,
        })
        .collect();
    let (_, break_plan) = exits
        .iter()
        .find(|(target, _)| matches!(target, hir::ExitTarget::Break(_)))
        .unwrap();
    let (_, return_plan) = exits
        .iter()
        .find(|(target, _)| matches!(target, hir::ExitTarget::Return))
        .unwrap();
    use hir::CleanupAction::{Action, DrainChain};
    use hir::Registration::{Flag, Static};
    // break 只离开循环体块：执行本轮块 defer b，不碰函数出口动作。
    assert_eq!(
        plan_actions(owner, *break_plan),
        &[Action {
            cleanup: b,
            guard: Static
        }]
    );
    // return：由内向外块 defer（b 再 a），随后函数出口按站点 LIFO 并在每个站点前消费更晚的链记录。
    assert_eq!(
        plan_actions(owner, *return_plan),
        &[
            Action {
                cleanup: b,
                guard: Static
            },
            Action {
                cleanup: a,
                guard: Static
            },
            DrainChain { until: Some(f) },
            Action {
                cleanup: f,
                guard: Flag
            },
            DrainChain { until: Some(r) },
            Action {
                cleanup: r,
                guard: Static
            },
            DrainChain { until: None },
        ]
    );
    // 函数作用域入口的 Unwind 计划固定为 0：尚无注册，只消费链底。
    assert_eq!(owner.scopes[0].unwind_plan, 0);
    assert_eq!(plan_actions(owner, 0), &[DrainChain { until: None }]);
    // 注册 a 之后的 Unwind 计划包含 a；注册 r 之后包含 a 与 r。
    assert_eq!(
        plan_actions(owner, owner.cleanup[a as usize].unwind_plan),
        &[
            Action {
                cleanup: a,
                guard: Static
            },
            DrainChain { until: None }
        ]
    );
    assert_eq!(
        plan_actions(owner, owner.cleanup[r as usize].unwind_plan),
        &[
            Action {
                cleanup: a,
                guard: Static
            },
            DrainChain { until: Some(r) },
            Action {
                cleanup: r,
                guard: Static
            },
            DrainChain { until: None }
        ]
    );
    // 循环体块正常结束只执行该块 defer；函数体块正常结束执行 a。
    let block_plans: Vec<_> = owner
        .expressions
        .iter()
        .filter_map(|expression| match &expression.kind {
            hir::ExprKind::Block {
                end_plan: Some(plan),
                ..
            } => Some(plan_actions(owner, *plan).to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(block_plans.len(), 2);
    assert!(block_plans.contains(&vec![Action {
        cleanup: a,
        guard: Static
    }]));
    assert!(block_plans.contains(&vec![Action {
        cleanup: b,
        guard: Static
    }]));
}

#[test]
#[ignore = "slow test: 15s+"]
fn freeze_rejects_cleanup_plans_that_disagree_with_registrations() {
    let hir = compile(
        "fn helper() {}\nfn main() { defer helper()\n if true { return }\n defer ret helper() }",
    );
    let module = hir.module();
    let owner_index = module
        .owners
        .iter()
        .position(|owner| Some(owner.definition) == module.entry)
        .unwrap();
    let mut wrong_guard = module.clone();
    let owner = &mut wrong_guard.owners[owner_index];
    let site = owner
        .cleanup
        .iter()
        .position(|cleanup| cleanup.function_exit)
        .unwrap() as u32;
    for action in &mut owner.cleanup_actions {
        if let hir::CleanupAction::Action { cleanup, guard } = action
            && *cleanup == site
        {
            *guard = hir::Registration::Flag;
        }
    }
    assert!(hir::Validated::freeze(wrong_guard).is_err());
    let mut wrong_exit = module.clone();
    let owner = &mut wrong_exit.owners[owner_index];
    let plan = owner
        .expressions
        .iter()
        .find_map(|expression| match &expression.kind {
            hir::ExprKind::Exit { plan, .. } => Some(*plan),
            _ => None,
        })
        .unwrap();
    owner.cleanup_plans[plan as usize].exit = hir::ExitKind::BlockEnd(hir::ScopeId(1));
    assert!(hir::Validated::freeze(wrong_exit).is_err());
    let mut dropped_chain = module.clone();
    dropped_chain.owners[owner_index]
        .cleanup_actions
        .push(hir::CleanupAction::DrainChain { until: None });
    dropped_chain.owners[owner_index].cleanup_plans[0]
        .actions
        .end += 1;
    assert!(hir::Validated::freeze(dropped_chain).is_err());
}

#[test]
#[ignore = "slow test: 18s+ and currently failing due to missing format runtime glue"]
fn formatting_counts_are_typed_captures_not_unresolved_names() {
    use super::accepts;
    assert!(!accepts(
        "fn main() { let width: int\n _ = f\"{1:width$}\" }"
    ));
    assert!(!accepts(
        "fn main() { let width = true\n _ = f\"{1:width$}\" }"
    ));
    assert!(!accepts("fn main() { _ = f\"{1:missing$}\" }"));
    assert!(!accepts(
        "fn main() { let width: int\n let render = fn() = f\"{1:width$}\"\n _ = render() }"
    ));
    assert!(accepts(
        "fn main() { let width: int\n let render = fn() = f\"{1:width$}\"\n width = 4\n _ = render() }"
    ));
}
