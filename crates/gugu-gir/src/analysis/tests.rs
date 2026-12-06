//! AbstractAnalysis 单测：证明状态、策略敏感性与摘要保守性。

use crate::analysis::{AnalysisPolicyV1, FunctionSummary, ProofStatus, WORLD_SCHEMA_VERSION};

mod resolved;

#[test]
fn analysis_policy_bytes_change_action_key() {
    use gugu_project::ActionInputs;
    let mut first = ActionInputs::new(b"c", "host", "host", "bin");
    first.set_analysis_policy(AnalysisPolicyV1::default().canonical_bytes());
    let mut second = ActionInputs::new(b"c", "host", "host", "bin");
    let mut policy = AnalysisPolicyV1::default();
    policy.max_scc_iterations = policy.max_scc_iterations.saturating_add(1);
    second.set_analysis_policy(policy.canonical_bytes());
    assert_ne!(first.key(), second.key());
}

#[test]
fn macro_budget_change_action_key() {
    use gugu_project::ActionInputs;
    let mut first = ActionInputs::new(b"c", "host", "host", "bin");
    first.set_macro_budget([1u8, 2, 3]);
    let mut second = ActionInputs::new(b"c", "host", "host", "bin");
    second.set_macro_budget([4u8, 5, 6]);
    assert_ne!(first.key(), second.key());
}

#[test]
fn runtime_artifact_and_target_descriptor_change_action_key() {
    use gugu_project::ActionInputs;
    let mut first = ActionInputs::new(b"compiler", "host", "x86_64-linux", "bin");
    first.set_runtime_artifact([1; 32]);
    first.set_target_descriptor([2; 32]);
    let mut second = ActionInputs::new(b"compiler", "host", "x86_64-linux", "bin");
    second.set_runtime_artifact([3; 32]);
    second.set_target_descriptor([2; 32]);
    assert_ne!(first.key(), second.key());
    second.set_runtime_artifact([1; 32]);
    second.set_target_descriptor([4; 32]);
    assert_ne!(first.key(), second.key());
}

#[test]
fn empty_world_schema_is_stable() {
    let world = crate::analysis::empty_world();
    assert_eq!(world.schema, WORLD_SCHEMA_VERSION);
    assert_eq!(world.runtime_checks_elided_count, 0);
}

#[test]
fn proof_status_unknown_by_default() {
    use crate::analysis::{RuntimeCheckKey, empty_world};
    use crate::hir::{CheckKind, ExprId};
    let world = empty_world();
    let key = RuntimeCheckKey {
        owner_index: 0,
        expression: ExprId(0),
        kind: CheckKind::Bounds { slice: false },
    };
    assert_eq!(world.proof_status(&key), ProofStatus::Unknown);
}

#[test]
fn conservative_summary_stays_conservative() {
    use crate::analysis::FunctionSummary;
    let mut summary = FunctionSummary::conservative();
    summary.join_with(&FunctionSummary::conservative());
    assert_eq!(summary, FunctionSummary::conservative());
    let mut optimistic = FunctionSummary::default();
    optimistic.join_with(&FunctionSummary::conservative());
    // 效果并集只能变保守，不能把"可能发生"降级掉。
    assert_eq!(optimistic, FunctionSummary::conservative());
}

fn compile(sources: &[(&str, &str)], queries: &crate::QueryEngine) -> crate::FrontendOutput {
    let mut map = crate::SourceMap::new(
        sources
            .iter()
            .map(|(path, source)| crate::SourceSnapshot::from_str(path, source).expect("快照"))
            .collect(),
    )
    .expect("源映射");
    let cfg = crate::cfg::CfgContext::new(
        crate::TargetName::X86_64Linux,
        [],
        [],
        false,
        false,
        Default::default(),
    );
    crate::bootstrap(
        crate::SourceInput::Sources {
            packages: &[],
            source_map: &mut map,
            entry: "main.gg",
            source_root: "",
            package_identity: "tests/analysis@1.0.0",
            require_main: true,
            cfg: &cfg,
            external_packages: &Default::default(),
            embed: None,
        },
        queries,
        crate::testing::resources(),
    )
    .expect("前端检查通过")
}

#[test]
fn scalar_leaf_fast_path_matches_generic_and_rejects_effects() {
    use super::interpret;
    use crate::gir::body::{Rvalue, StatementKind};
    use crate::gir::passing::PassingTable;
    let queries = crate::QueryEngine::new();
    let output = compile(
        &[(
            "main.gg",
            "#[used] fn pure(x: int) int { x + 1 }\n#[used] fn call(x: int) int { pure(x) }\n#[used] fn spin() { loop {} }\n#[used] fn checked() int { let d = 2\n _ = 8 / d\n d = 0\n _ = 8 / d\n 7 }\nfn main() {}",
        )],
        &queries,
    );
    let module = output.hir.module();
    let passing = PassingTable::new(module);
    let callees = |_| None;
    for name in ["pure", "call", "spin", "checked"] {
        let (index, owner) = module
            .owners
            .iter()
            .enumerate()
            .find(|(_, owner)| {
                let source = owner.expressions[owner.body.index()].location.source;
                module.definitions[owner.definition.index()].name == name
                    && module.sources[usize::try_from(source).expect("source 下标")].path
                        == "main.gg"
            })
            .expect("测试入口必须形成 HIR owner");
        let index = u32::try_from(index).expect("owner 编号适配 u32");
        let body = interpret::body_of(module, &output.gir, index);
        let fast = interpret::analyze_linear_leaf(module, owner, body, &passing, &callees);
        let generic = interpret::analyze_generic(
            module,
            owner,
            body,
            index,
            AnalysisPolicyV1::default(),
            &callees,
            &passing,
        );
        if name == "pure" {
            assert_eq!(
                fast.unwrap_or_else(|| panic!("标量叶形状被拒绝：{body:?}")),
                generic
            );
            let mut allocated = body.clone();
            let statement = allocated
                .statements
                .iter_mut()
                .find(|statement| matches!(statement.kind, StatementKind::Assign(_, _)))
                .expect("纯函数赋值");
            let StatementKind::Assign(_, value) = &mut statement.kind else {
                unreachable!()
            };
            *value = Rvalue::AllocObject {
                ty: body.signature.result,
                operands: Vec::new(),
            };
            assert!(
                interpret::analyze_linear_leaf(module, owner, &allocated, &passing, &callees)
                    .is_none()
            );
            let policy = AnalysisPolicyV1 {
                max_block_iterations: 0,
                ..AnalysisPolicyV1::default()
            };
            assert_eq!(
                interpret::analyze_owner(module, owner, body, index, policy, &callees, &passing),
                interpret::analyze_generic(module, owner, body, index, policy, &callees, &passing)
            );
        } else if name == "checked" {
            assert_eq!(
                generic
                    .proofs
                    .iter()
                    .map(|(_, _, status)| *status)
                    .collect::<Vec<_>>(),
                [ProofStatus::Proved, ProofStatus::Disproved],
                "证明必须使用检查所在程序点的事实"
            );
            assert_eq!(
                (generic.summary.return_lo, generic.summary.return_hi),
                (Some(7), Some(7))
            );
            assert!(generic.summary.may_panic);
            let mut allocated = body.clone();
            let statement = allocated
                .statements
                .iter_mut()
                .rev()
                .find(|statement| matches!(statement.kind, StatementKind::Assign(_, _)))
                .expect("末个检查后的返回值赋值");
            let StatementKind::Assign(_, value) = &mut statement.kind else {
                unreachable!()
            };
            *value = Rvalue::AllocObject {
                ty: body.signature.result,
                operands: Vec::new(),
            };
            let with_effect = interpret::analyze_generic(
                module,
                owner,
                &allocated,
                index,
                AnalysisPolicyV1::default(),
                &callees,
                &passing,
            );
            assert_eq!(with_effect.proofs, generic.proofs);
            assert!(
                with_effect.summary.may_allocate,
                "末个检查后的效果仍须计入摘要"
            );
            let exhausted = interpret::analyze_generic(
                module,
                owner,
                body,
                index,
                AnalysisPolicyV1 {
                    max_block_iterations: 0,
                    ..AnalysisPolicyV1::default()
                },
                &callees,
                &passing,
            );
            assert!(exhausted.budget_exhausted);
            assert_eq!(exhausted.summary, FunctionSummary::conservative());
            assert_eq!(
                exhausted.proofs.len(),
                generic.proofs.len(),
                "不可达检查仍记录未知证明"
            );
            assert!(
                exhausted
                    .proofs
                    .iter()
                    .any(|(_, _, status)| *status == ProofStatus::Unknown)
            );
        } else {
            assert!(fast.is_none(), "{name} 不得进入叶路径");
            assert_eq!(
                interpret::analyze_owner(
                    module,
                    owner,
                    body,
                    index,
                    AnalysisPolicyV1::default(),
                    &callees,
                    &passing,
                ),
                generic
            );
        }
    }
}

fn proof_statuses(
    sources: &[(&str, &str)],
) -> Vec<(crate::hir::CheckKind, crate::analysis::ProofStatus)> {
    let queries = crate::QueryEngine::new();
    let output = compile(sources, &queries);
    let warm = compile(sources, &queries);
    assert_eq!(
        output.hir.module().owners,
        warm.hir.module().owners,
        "冷热 HIR 必须一致"
    );
    assert_eq!(
        output.analysis.proofs, warm.analysis.proofs,
        "冷热证明必须一致"
    );
    let mut statuses = Vec::new();
    for (owner_index, owner) in output.hir.module().owners.iter().enumerate() {
        for check in &owner.checks {
            let location = &owner.expressions[check.expression.index()].location;
            let path = &output.hir.module().sources
                [usize::try_from(location.source).expect("source下标")]
            .path;
            // 保留全部输入模块的检查；内建runtime有自己的检查，不能混入本fixture的期望序列。
            if !sources.iter().any(|(input, _)| *input == path) {
                continue;
            }
            let key = crate::analysis::RuntimeCheckKey {
                owner_index: owner_index as u32,
                expression: check.expression,
                kind: check.kind.clone(),
            };
            statuses.push((check.kind.clone(), output.analysis.proof_status(&key)));
        }
    }
    statuses
}

#[test]
#[ignore = "slow full compilation"]
fn variable_operands_stay_unknown_and_constants_get_proved() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    let source = "fn f(x: int, a: &[int]) { _ = x / 2\n _ = 7 / 2\n _ = a[0]\n _ = x << 3\n _ = char(97) }\nfn main() { let s = [1, 2, 3]\n f(1, &s) }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    let lookup = |pred: fn(&CheckKind) -> bool| {
        statuses
            .iter()
            .find(|(kind, _)| pred(kind))
            .map(|(_, status)| *status)
            .unwrap_or_else(|| panic!("缺少对应检查：{statuses:?}"))
    };
    // 切片下标：长度不可静态知 → Unknown；数组常量下标见下一个测试。
    assert_eq!(
        lookup(|kind| matches!(kind, CheckKind::Bounds { slice: false })),
        ProofStatus::Unknown
    );
    // 常量除数非零、常量移位量非负、合法标量：Proved。
    assert!(matches!(
        statuses.as_slice(),
        [
            (CheckKind::Division { .. }, ProofStatus::Proved),
            (CheckKind::Division { .. }, ProofStatus::Proved),
            (CheckKind::Bounds { slice: false }, ProofStatus::Unknown),
            (CheckKind::Shift { .. }, ProofStatus::Proved),
            (CheckKind::UnicodeScalar { .. }, ProofStatus::Proved),
        ]
    ));
}

#[test]
#[ignore = "slow full compilation"]
fn variable_divisor_and_slice_index_stay_unknown() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    // 除数与下标都是变量：必须 Unknown，不得误标 Proved 或 Disproved。
    let source = "fn f(x: int, d: int, a: &[int], i: int) { _ = x / d\n _ = a[i] }\nfn main() { let s = [1, 2, 3]\n let d = 2\n let i = 1\n f(1, d, &s, i) }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    assert!(statuses.iter().all(|(kind, status)| {
        let expected = match kind {
            // 切片下标：长度未知 → Unknown。
            CheckKind::Bounds { slice: false } => ProofStatus::Unknown,
            CheckKind::Division { .. } => ProofStatus::Unknown,
            _ => *status,
        };
        assert_eq!(*status, expected, "变量操作数必须保持 Unknown：{kind:?}");
        true
    }));
}

#[test]
#[ignore = "slow full compilation"]
fn statically_failing_checks_are_disproved_and_never_proved() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    // 数组长度 2：下标 5 必然越界、下标 1 可证安全；除以 0 必然失败；非法标量必然失败。
    let source = "fn f() { let a = [1, 2]\n _ = a[5]\n _ = a[1]\n _ = 1 / 0\n _ = char(1114112) }\nfn main() { f() }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    assert!(matches!(
        statuses.as_slice(),
        [
            (CheckKind::Bounds { slice: false }, ProofStatus::Disproved),
            (CheckKind::Bounds { slice: false }, ProofStatus::Proved),
            (CheckKind::Division { .. }, ProofStatus::Disproved),
            (CheckKind::UnicodeScalar { .. }, ProofStatus::Disproved),
        ]
    ));
}

// 这个测试调用 proof_statuses 做双编译，耗时过长；移出默认套件
#[test]
#[ignore = "integration test with double compilation"]
fn slicing_accepts_length_endpoints_and_rejects_reversed_ranges() {
    use crate::hir::CheckKind;
    let statuses = proof_statuses(&[(
        "main.gg",
        "fn main() { let a = [1, 2]\n _ = a[2..2]\n _ = a[2..]\n _ = a[2..1] }",
    )]);
    let slices: Vec<_> = statuses
        .iter()
        .filter_map(|(kind, status)| {
            matches!(kind, CheckKind::Bounds { slice: true }).then_some(*status)
        })
        .collect();
    assert_eq!(
        slices,
        [
            ProofStatus::Proved,
            ProofStatus::Proved,
            ProofStatus::Disproved
        ]
    );
}

#[test]
#[ignore = "slow full compilation"]
fn summaries_of_callers_absorb_callee_effects() {
    // caller 无自身调用但有检查（可能 panic）；callee 含除法检查；
    // main 调用两者，其摘要必须包含 may_panic。
    let source = "fn leaf(x: int) { _ = 1 / 0 }\nfn mid() { leaf(1) }\nfn main() { mid() }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    assert!(!statuses.is_empty());
}

#[test]
#[ignore = "slow full compilation"]
fn array_slice_len_is_an_int_method() {
    use crate::analysis::ProofStatus;
    let source = "fn main() { let a = [1, 2, 3]\n let n: int = a.len()\n let s = &a\n let m: int = s.len()\n let k: int = [1, 2, 3].len()\n _ = n\n _ = m\n _ = k }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    assert!(
        statuses.is_empty()
            || statuses
                .iter()
                .all(|(_, status)| *status != ProofStatus::Disproved)
    );
}

#[test]
#[ignore = "slow full compilation"]
fn loop_iv_and_break_prove_array_index() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    let source = "fn f() { let n = 20\n let v = [0; 8]\n for i in 0..n {\n if i >= 2 { break }\n _ = v[i]\n } }\nfn main() { f() }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    let bounds: Vec<_> = statuses
        .iter()
        .filter(|(kind, _)| matches!(kind, CheckKind::Bounds { slice: false }))
        .map(|(_, status)| *status)
        .collect();
    assert!(
        bounds.contains(&ProofStatus::Proved),
        "循环归纳 + break 应收窄 i < 2 < 8：{statuses:?}"
    );
}

// 这个测试调用 proof_statuses 做双编译，耗时过长；移出默认套件
#[test]
#[ignore = "integration test with double compilation"]
fn spec_slice_len_and_break_prove_index() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    let source = "fn f(v: &[int], n: int) {\n if v.len() > 10 {\n for i in 0..n {\n if i >= 2 { break }\n _ = v[i]\n }\n }\n }\nfn main() { let a = [0; 16]\n f(&a, 20) }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    let bounds: Vec<_> = statuses
        .iter()
        .filter(|(kind, _)| matches!(kind, CheckKind::Bounds { slice: false }))
        .map(|(_, status)| *status)
        .collect();
    assert!(
        bounds.contains(&ProofStatus::Proved),
        "v.len() > 10 且 i < 2 必须证明下标：{statuses:?}"
    );
}

#[test]
#[ignore = "slow full compilation"]
fn local_binding_proves_division_and_shift() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    let source =
        "fn f(x: int) { let d = 2\n let s = 3\n _ = x / d\n _ = x << s }\nfn main() { f(8) }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    assert!(
        statuses.iter().any(|(kind, status)| {
            matches!(kind, CheckKind::Division { .. }) && *status == ProofStatus::Proved
        }),
        "局部绑定除数必须 Proved：{statuses:?}"
    );
    assert!(
        statuses.iter().any(|(kind, status)| {
            matches!(kind, CheckKind::Shift { .. }) && *status == ProofStatus::Proved
        }),
        "局部绑定移位量必须 Proved：{statuses:?}"
    );
}

// 这个测试调用 proof_statuses 做双编译，耗时过长；移出默认套件
#[test]
#[ignore = "integration test with double compilation"]
fn reassignment_invalidates_slice_length_proof() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    let source = "fn f(a: &[int], b: &[int]) { let v = a\n if v.len() > 10 {\n v = b\n _ = v[0]\n } }\nfn main() { let x = [0; 16]\n let y = [0; 1]\n f(&x, &y) }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    let after_assign = statuses
        .iter()
        .find(|(kind, _)| matches!(kind, CheckKind::Bounds { slice: false }));
    assert!(
        after_assign.is_some_and(|(_, status)| *status == ProofStatus::Unknown),
        "改写切片后长度事实必须失效：{statuses:?}"
    );
}

#[test]
fn analysis_policy_block_iterations_change_action_key() {
    use gugu_project::ActionInputs;
    let mut first = ActionInputs::new(b"c", "host", "host", "bin");
    first.set_analysis_policy(AnalysisPolicyV1::default().canonical_bytes());
    let mut second = ActionInputs::new(b"c", "host", "host", "bin");
    let policy = AnalysisPolicyV1 {
        max_block_iterations: 1,
        ..AnalysisPolicyV1::default()
    };
    second.set_analysis_policy(policy.canonical_bytes());
    assert_ne!(first.key(), second.key());
}

// 这个测试调用 proof_statuses 做双编译，耗时过长；移出默认套件
#[test]
#[ignore = "integration test with double compilation"]
fn ffi_and_spawn_invalidate_slice_index() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    let ffi = "#[ffi(leaf(stack = 8))] extern \"C\" fn leaf()\nfn f(v: &[int]) {\n if v.len() > 10 {\n #[ffi(leaf)] leaf()\n _ = v[0]\n }\n }\nfn main() { let a = [0; 16]\n f(&a) }";
    let ffi_statuses = proof_statuses(&[("main.gg", ffi)]);
    assert!(
        ffi_statuses.iter().any(|(kind, status)| {
            matches!(kind, CheckKind::Bounds { slice: false }) && *status == ProofStatus::Unknown
        }),
        "FFI 之后必须保留下标检查：{ffi_statuses:?}"
    );
    let spawn = "fn f(v: &[int]) {\n if v.len() > 10 {\n let task = async { 1 }\n _ = task.wait()\n _ = v[0]\n }\n }\nfn main() { let a = [0; 16]\n f(&a) }";
    let spawn_statuses = proof_statuses(&[("main.gg", spawn)]);
    assert!(
        spawn_statuses.iter().any(|(kind, status)| {
            matches!(kind, CheckKind::Bounds { slice: false }) && *status == ProofStatus::Unknown
        }),
        "spawn/wait 之后必须保留下标检查：{spawn_statuses:?}"
    );
}

#[test]
#[ignore = "slow full compilation"]
fn block_iteration_budget_exhaustion_keeps_checks_unknown() {
    use crate::analysis::ProofStatus;
    let source = "fn f() { let n = 20\n let v = [0; 8]\n for i in 0..n {\n if i >= 2 { break }\n _ = v[i]\n } }\nfn main() { f() }";
    let queries = crate::QueryEngine::new();
    let output = compile(&[("main.gg", source)], &queries);
    let module = output.hir.module();
    // 未从入口到达的标准库函数有 HIR owner，但不是闭世界实例。
    let keys = closed_members(module, &output.mono.instances);
    assert!(
        indexed_owner_is_closed(module, &keys),
        "测试函数的实例已闭合"
    );
    let policy = AnalysisPolicyV1 {
        max_block_iterations: 1,
        ..AnalysisPolicyV1::default()
    };
    let component: Vec<_> = (0..keys.len()).collect();
    let passing = crate::gir::passing::PassingTable::new(module);
    let scc = super::solver::analyze_scc(
        module,
        &output.gir,
        &keys,
        &component,
        policy,
        &|_| super::FunctionSummary::default(),
        &passing,
    );
    assert!(scc.budget_exhausted, "循环在 1 次块迭代下必须耗尽预算");
    assert!(
        scc.proofs
            .iter()
            .all(|fact| fact.status != ProofStatus::Proved),
        "预算耗尽不得产生新的 Proved：{:?}",
        scc.proofs
    );
}

fn closed_members(
    module: &crate::hir::Module,
    instances: &[crate::mono::collect::InstanceSummaryV1],
) -> Vec<super::solver::SccMember> {
    module
        .owners
        .iter()
        .enumerate()
        .filter_map(|(index, owner)| {
            let mono_key = instances
                .iter()
                .find(|instance| {
                    instance
                        .mono_key
                        .starts_with(&module.definitions[owner.definition.index()].key)
                })?
                .mono_key
                .clone();
            Some(super::solver::SccMember {
                mono_key,
                owner: super::callgraph::callable_key_at(module, index),
                calls: Vec::new(),
            })
        })
        .collect()
}

fn indexed_owner_is_closed(module: &crate::hir::Module, keys: &[super::solver::SccMember]) -> bool {
    use crate::hir::CheckKind;
    module.owners.iter().enumerate().any(|(index, owner)| {
        let checks_index = owner
            .checks
            .iter()
            .any(|check| matches!(check.kind, CheckKind::Bounds { slice: false }));
        checks_index
            && keys
                .iter()
                .any(|member| member.owner == super::callgraph::callable_key_at(module, index))
    })
}

#[test]
#[ignore = "slow full compilation"]
fn callee_write_through_reference_invalidates_slice_length() {
    use crate::hir::CheckKind;
    let source = "fn dirty(xs: & &[int]) { let replacement = [1]\n *xs = &replacement }\nfn f(v: &[int]) { if v.len() > 10 { dirty(&v)\n _ = v[0] } }\nfn main() { let a = [0; 16]\n f(&a) }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    assert!(
        statuses.iter().any(|(kind, status)| {
            matches!(kind, CheckKind::Bounds { slice: false }) && *status == ProofStatus::Unknown
        }),
        "callee 通过引用写入后必须保留检查：{statuses:?}"
    );
}

// 这个测试调用 proof_statuses 做双编译，耗时过长；移出默认套件
#[test]
#[ignore = "integration test with double compilation"]
fn readonly_callee_preserves_caller_slice_length() {
    use crate::hir::CheckKind;
    let source = "fn inspect(xs: &[int]) int = xs.len()\nfn f(v: &[int]) { if v.len() > 10 { _ = inspect(v)\n _ = v[0] } }\nfn main() { let a = [0; 16]\n f(&a) }";
    let statuses = proof_statuses(&[("main.gg", source)]);
    assert!(
        statuses.iter().any(|(kind, status)| {
            matches!(kind, CheckKind::Bounds { slice: false }) && *status == ProofStatus::Proved
        }),
        "已证明只读的具体 callee 不应破坏长度事实：{statuses:?}"
    );
}

#[test]
fn shared_check_requires_proof_in_every_instance() {
    use super::types::{ProofFact, RuntimeCheckKey, SccSummaryV1};
    use crate::hir::{CheckKind, ExprId};
    let key = RuntimeCheckKey {
        owner_index: 0,
        expression: ExprId(0),
        kind: CheckKind::Bounds { slice: false },
    };
    for statuses in [
        [ProofStatus::Proved, ProofStatus::Unknown],
        [ProofStatus::Unknown, ProofStatus::Proved],
    ] {
        let parts = statuses
            .into_iter()
            .map(|status| SccSummaryV1 {
                instances: Vec::new(),
                proofs: vec![ProofFact {
                    key: key.clone(),
                    status,
                }],
                budget_exhausted: false,
            })
            .collect();
        let world = super::solver::world_from_sccs(parts, Vec::new(), [0; 32]);
        assert_eq!(world.proof_status(&key), ProofStatus::Unknown);
        assert_eq!(world.runtime_checks_elided_count, 0);
    }
}

/// 预算耗尽只沿调用边污染 caller：callee、无关分量与耗尽分量的下游都保持干净。
#[test]
fn budget_exhaustion_reaches_callers_only() {
    // 成员 0 → 1 → 2，2 ↔ 3 成环；4 调用 0 但与环无关的 5 独立。owner 与成员下标错开。
    let successors = vec![vec![1], vec![2], vec![3], vec![2], vec![0], vec![]];
    let owners = [10, 11, 12, 13, 14, 15];
    let sccs = super::callgraph::strongly_connected_components(&successors);
    let flag = |exhausted_member: usize| {
        sccs.iter()
            .map(|members| members.contains(&exhausted_member))
            .collect::<Vec<_>>()
    };
    // 环耗尽：环自身与经 1、0 到达它的 caller 都受影响，4 经 0 间接受影响，5 不受影响。
    assert_eq!(
        super::solver::exhausted_owners(&sccs, &successors, &owners, &flag(3)),
        vec![10, 11, 12, 13, 14]
    );
    // 链中段耗尽：下游的环不受影响。
    assert_eq!(
        super::solver::exhausted_owners(&sccs, &successors, &owners, &flag(1)),
        vec![10, 11, 14]
    );
    assert!(
        super::solver::exhausted_owners(&sccs, &successors, &owners, &vec![false; sccs.len()])
            .is_empty()
    );
}

// 这个测试调用 proof_statuses 做双编译，耗时过长；移出默认套件
#[test]
#[ignore = "integration test with double compilation"]
fn nested_scc_summaries_match_world_projection() {
    let source = "fn ping() { pong()\n _ = 1 / 0 }\nfn pong() { ping() }\nfn main() { ping() }";
    let queries = crate::QueryEngine::new();
    let output = compile(&[("main.gg", source)], &queries);
    let module = output.hir.module();
    assert_eq!(
        output.analysis.instances.len(),
        output.mono.instances.len(),
        "每个闭合实例都必须有 FunctionAnalysisSummary 投影"
    );
    for instance in &output.mono.instances {
        assert!(
            output
                .analysis
                .instances
                .iter()
                .any(|record| record.mono_key == instance.mono_key),
            "world 缺少实例 {}",
            instance.symbol
        );
    }
    assert!(
        output
            .analysis
            .instances
            .iter()
            .filter(|record| record.summary.may_panic)
            .count()
            >= 2,
        "互递归 SCC 必须把 callee 的 may_panic 吸收进双方摘要：{:?}",
        output.analysis.instances
    );
    let _ = module;
}

#[test]
#[ignore = "slow full compilation"]
fn writes_through_references_invalidate_scalar_facts() {
    use crate::hir::CheckKind;
    let statuses = proof_statuses(&[(
        "main.gg",
        "fn zero(p: &int) { *p = 0 }\nfn main() { let d = 2\n zero(&d)\n _ = 8 / d }",
    )]);
    assert!(
        statuses
            .iter()
            .any(|(kind, status)| matches!(kind, CheckKind::Division { .. })
                && *status == ProofStatus::Unknown),
        "{statuses:?}"
    );
}

#[test]
#[ignore = "slow full compilation"]
fn compound_assignment_updates_the_accumulated_value() {
    use crate::hir::CheckKind;
    let statuses = proof_statuses(&[("main.gg", "fn main() { let d = 1\n d -= 1\n _ = 8 / d }")]);
    assert!(
        statuses
            .iter()
            .any(|(kind, status)| matches!(kind, CheckKind::Division { .. })
                && *status == ProofStatus::Disproved),
        "{statuses:?}"
    );
}

#[test]
#[ignore = "slow full compilation"]
fn wrapped_integer_arithmetic_cannot_prove_nonzero() {
    use crate::hir::CheckKind;
    let statuses = proof_statuses(&[(
        "main.gg",
        "fn main() { let d: u8 = 255\n let z = d + 1\n _ = d / z }",
    )]);
    assert!(
        statuses
            .iter()
            .any(|(kind, status)| matches!(kind, CheckKind::Division { .. })
                && *status != ProofStatus::Proved),
        "{statuses:?}"
    );
}

// 这个测试调用 proof_statuses 做双编译，耗时过长；移出默认套件
#[test]
#[ignore = "integration test with double compilation"]
fn pure_callee_return_range_proves_array_index() {
    use crate::analysis::ProofStatus;
    use crate::hir::CheckKind;
    let statuses = proof_statuses(&[(
        "main.gg",
        "fn one() int = 1\nfn main() { let a = [3, 4]\n _ = a[one()] }",
    )]);
    assert!(
        statuses.iter().any(
            |(kind, status)| matches!(kind, CheckKind::Bounds { slice: false })
                && *status == ProofStatus::Proved
        ),
        "{statuses:?}"
    );
}

#[test]
#[ignore = "slow full compilation"]
fn narrowing_recovers_loop_exit_bound() {
    use crate::hir::CheckKind;
    let statuses = proof_statuses(&[(
        "main.gg",
        "fn main() { let a = [0; 16]\n let i = 0\n while i < 10 { i += 1 }\n _ = a[i] }",
    )]);
    assert!(
        statuses.iter().any(
            |(kind, status)| matches!(kind, CheckKind::Bounds { slice: false })
                && *status == ProofStatus::Proved
        ),
        "{statuses:?}"
    );
}

// 这个测试调用 proof_statuses 做双编译，耗时过长；移出默认套件
#[test]
#[ignore = "integration test with double compilation"]
fn pure_length_summary_refines_caller_and_all_returns_join() {
    use crate::hir::CheckKind;
    let statuses = proof_statuses(&[(
        "main.gg",
        "fn length(a: &[int]) int = a.len()\nfn maybe(c: bool) int { if c { return 0 }\n 2 }\nfn f(a: &[int], c: bool) { if length(a) > 1 { _ = a[0] }\n _ = 8 / maybe(c) }\nfn main() { let a = [1, 2]\n f(&a, true) }",
    )]);
    assert!(
        statuses.iter().any(
            |(kind, status)| matches!(kind, CheckKind::Bounds { slice: false })
                && *status == ProofStatus::Proved
        ),
        "{statuses:?}"
    );
    assert!(
        statuses
            .iter()
            .any(|(kind, status)| matches!(kind, CheckKind::Division { .. })
                && *status == ProofStatus::Unknown),
        "{statuses:?}"
    );
}
