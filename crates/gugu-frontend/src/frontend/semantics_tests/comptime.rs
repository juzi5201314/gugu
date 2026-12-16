//! EarlyConst 域、capability registry 与受限脚本解释器的验收测试。
use super::{accept_cases, accepts, frontend};
use crate::frontend::ast::ItemKind;
use crate::frontend::semantics::comptime::{self, EarlyConstTable};
use crate::frontend::semantics::model::{Model, Ty};
use crate::{CompileRequest, Compiler, DiagnosticCode, QueryEngine, TargetName};

fn diagnostics_of(source: &str) -> Vec<DiagnosticCode> {
    let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    compilation
        .diagnostics()
        .items()
        .iter()
        .map(|diagnostic| diagnostic.code())
        .collect()
}

#[test]
fn removed_statements_keep_source_expansion_and_length_requests_early() {
    let queries = QueryEngine::new();
    let source = r#"fn size() int {
    #[cfg(false)] let _count = type_id_count()
    #[cfg(false)] return 9
    SEED
}
comptime source {
    let n = SEED
    #[cfg(false)] n = 9
    std.syntax.parse_items(f"const GENERATED: int = {n}")
}
const WORLD: int = type_id_count()
fn via_param(#[cfg(false)] WORLD: int) int = WORLD
fn via_local() int { #[cfg(false)] let WORLD = 9
    WORLD }
const P = via_param()
const L = via_local()
const N = size()
fn main() {
    let a: [int; SEED] = [1; N]
    let b: [int; SEED] = [1; GENERATED]
    _ = (a, b, P, L)
}"#;
    for seed in ["3", "5", "3"] {
        let input = source.replace("SEED", seed);
        for _ in 0..2 {
            let output = frontend(&[("main.gg", &input)], &queries)
                .expect("被删除的语句和形参不能改变长度或求值阶段");
            let table = &output.semantics.early_constants;
            assert!(
                table
                    .constants
                    .iter()
                    .all(|c| output.modules[c.key.module as usize].builtin
                        || c.value != comptime::eval::ConstantValue::Int(9))
            );
        }
    }
}

#[test]
fn configured_match_uses_the_same_arms_for_array_lengths_and_source_scripts() {
    let source = r#"fn size() int = match 1 {
    0 => 2,
    #[cfg(false)] 1 => type_id_count(),
    _ => 3,
}
comptime source {
    let n = match 1 { 0 => 2, #[cfg(false)] 1 => 9, _ => 3 }
    std.syntax.parse_items(f"const GENERATED: int = {n}")
}
const N = size()
fn main() {
    let a: [int; 3] = [1; N]
    let b: [int; 3] = [1; GENERATED]
    _ = (a, b)
}"#;
    let queries = QueryEngine::new();
    for _ in 0..2 {
        frontend(&[("main.gg", source)], &queries).expect("编译期匹配必须先删除未启用的分支");
    }
}

#[test]
fn configured_lists_keep_array_lengths_and_source_calls_early() {
    let source = r#"fn plus(a: int, b: int) int = a + b
const N = [1, #[cfg(false)] type_id_count(), 3][1]
const M = (1, #[cfg(false)] type_id_count(), 3).1
const K = plus(1, #[cfg(false)] type_id_count(), 2)
comptime source {
    let n = plus(1, #[cfg(false)] 9, 2)
    std.syntax.parse_items(f"const GENERATED: int = {n}")
}
fn main() {
    let a: [int; 3] = [1; N]
    let b: [int; 3] = [1; M]
    let c: [int; 3] = [1; K]
    let d: [int; 3] = [1; GENERATED]
    _ = (a, b, c, d)
}"#;
    let queries = QueryEngine::new();
    for _ in 0..2 {
        frontend(&[("main.gg", source)], &queries)
            .expect("禁用的表达式不得占据列表位置或引入晚期依赖");
    }
}

#[test]
fn configured_fields_keep_length_and_source_evaluation_early() {
    let source = r#"struct Pair { x: int, y: int }
const N = Pair { x: 1, #[cfg(false)] old: type_id_count(), y: 3 }.y
comptime source {
    let n = Pair { x: 1, y: 3, #[cfg(false)] y: 9 }.y
    std.syntax.parse_items(f"const GENERATED: int = {n}")
}
fn main() {
    let a: [int; 3] = [1; N]
    let b: [int; 3] = [1; GENERATED]
    _ = (a, b)
}"#;
    let queries = QueryEngine::new();
    for _ in 0..2 {
        frontend(&[("main.gg", source)], &queries).expect("禁用的初始化字段不得影响长度或源码生成");
    }
}

#[test]
fn imported_constant_calls_survive_length_requests_and_query_reuse() {
    use comptime::eval::ConstantValue;
    let queries = QueryEngine::new();
    let main =
        "use table.{SIZE, VALUES}\nfn main() { let values: [int; SIZE] = VALUES; _ = values }";
    for n in [2, 4, 2] {
        let source = format!(
            "fn id[T](x: T) T = x\n\
             fn fill[comptime n: int]() [int; n] = [7; n]\n\
             pub const SIZE = id({n})\n\
             pub const VALUES = fill::[SIZE]()"
        );
        let input = [("main.gg", main), ("table.gg", source.as_str())];
        let expected = ConstantValue::Array(vec![ConstantValue::Int(7); n]);
        for _ in 0..2 {
            let output = frontend(&input, &queries).expect("保留调用点的具体类型");
            let table = &output.semantics.early_constants;
            assert!(
                table
                    .constants
                    .iter()
                    .any(|c| !output.modules[c.key.module as usize].builtin && c.value == expected)
            );
        }
    }
}

#[test]
fn inferred_local_widths_survive_early_query_reuse_and_changed_constraints() {
    use comptime::eval::ConstantValue;
    let queries = QueryEngine::new();
    for (ty, expected) in [("byte", 1), ("int", 256), ("byte", 1)] {
        let source = format!(
            "fn get() {ty} {{ let n = 1 << 8; let copy = n; copy }}\n\
             const N: int = int(get())\n\
             fn main() {{ let a: [int; N] = [0; N]; _ = a }}"
        );
        for _ in 0..2 {
            let output =
                frontend(&[("main.gg", &source)], &queries).expect("类型形成与值级求值一致");
            let table = &output.semantics.early_constants;
            let module = output
                .modules
                .iter()
                .position(|module| !module.builtin)
                .unwrap();
            let values: Vec<_> = table
                .constants
                .iter()
                .filter(|c| c.key.module as usize == module)
                .map(|c| &c.value)
                .collect();
            assert_eq!(values, [&ConstantValue::Int(expected); 3], "{source}");
            assert!(table.verify().is_ok());
        }
    }
}

#[test]
fn restored_checked_semantics_validate_the_embedded_early_table() {
    let queries = QueryEngine::new();
    let input = [("main.gg", "const N: int = 1\nfn main() { _ = [0; N] }")];
    let cold = frontend(&input, &queries).expect("首次求值");
    let (warm, sources) = super::frontend_with_sources(&input, &queries).expect("恢复语义表");
    assert_eq!(
        cold.semantics.early_constants,
        warm.semantics.early_constants
    );
    let model = super::verified_model(&warm, &sources);
    let mut duplicate = warm.semantics.clone();
    let entries = &mut duplicate.early_constants.constants;
    let last = entries[entries.len() - 1].clone();
    entries.push(last);
    assert!(duplicate.verify(&model, &sources).is_err());
}

#[test]
fn checked_integers_reject_overflow_after_a_later_constraint() {
    for source in [
        "fn small() byte { let n = 255 + 1; n }\nconst OUT: byte = small()\nfn main() { _ = OUT }",
        "fn main() { let value: byte = comptime { let n = 255 + 1; n }; _ = value }",
    ] {
        assert_eq!(
            diagnostics_of(source),
            [DiagnosticCode::ComptimePanic],
            "{source}"
        );
    }
}

#[test]
fn early_const_query_evaluates_items_and_repeat_counts() {
    let queries = QueryEngine::new();
    let source = "const N: int = 4 * 2\nconst LABEL: string = \"gu\" + \"gu\"\n\
        fn main() { let a = [0; N]\n _ = a\n _ = LABEL }";
    let output = frontend(&[("main.gg", source)], &queries).expect("示例通过早期 comptime");
    let table: &EarlyConstTable = &output.semantics.early_constants;
    let item_values: Vec<_> = table
        .constants
        .iter()
        .filter(|entry| entry.key.expr == u32::MAX)
        .map(|entry| entry.value.clone())
        .collect();
    use comptime::eval::ConstantValue;
    assert!(item_values.contains(&ConstantValue::Int(8)));
    assert!(item_values.contains(&ConstantValue::String("gugu".to_owned())));
    // 冷/热 query 产出相同的规范表。
    let second = frontend(&[("main.gg", source)], &queries).expect("第二次命中 query 缓存");
    assert_eq!(&second.semantics.early_constants, table);
    assert!(table.verify().is_ok());
}

#[test]
fn comptime_fstrings_apply_static_format_codes() {
    let source = "const HEX: string = f\"{255:#06x}\"\nconst BIN: string = f\"{5:b}\"\n\
        const FLT: string = f\"{1.5:+.2}\"\nconst EXP: string = f\"{1234.5:.1e}\"\n\
        const AB: string = \"ab\"\nconst PAD: string = f\"{AB:>4}\"\n\
        const ARR: [int; 2] = [1, 2]\nconst DBG: string = f\"{ARR:?}\"\n\
        const TUP: (int, bool) = (1, true)\nconst PRETTY: string = f\"{TUP:#?}\"\n\
        const CUT: string = f\"{AB:.1}\"\n\
        fn width(n: int) string = f\"{7:n$}\"\nconst DYN: string = width(3)\nfn main() {}";
    let output = frontend(&[("main.gg", source)], &QueryEngine::new()).expect("格式码在编译期求值");
    let values: Vec<_> = output
        .semantics
        .early_constants
        .constants
        .iter()
        .filter(|entry| entry.key.expr == u32::MAX)
        .map(|entry| entry.value.clone())
        .collect();
    use comptime::eval::ConstantValue;
    for expected in [
        "0x00ff",
        "101",
        "+1.50",
        "1.2e3",
        "  ab",
        "[1, 2]",
        "(\n    1,\n    true,\n)",
        "a",
        "  7",
    ] {
        assert!(
            values.contains(&ConstantValue::String(expected.to_owned())),
            "缺少 {expected:?}：{values:?}"
        );
    }
}

#[test]
fn comptime_fstrings_decode_text_escapes() {
    let source =
        "const LINE: string = f\"x\\ny\"\nconst ESCAPED: string = f\"a\\t\\\\b\"\nfn main() {}";
    let output = frontend(&[("main.gg", source)], &QueryEngine::new()).expect("f-string 转义求值");
    let values: Vec<_> = output
        .semantics
        .early_constants
        .constants
        .iter()
        .filter(|entry| entry.key.expr == u32::MAX)
        .map(|entry| entry.value.clone())
        .collect();
    use comptime::eval::ConstantValue;
    assert!(values.contains(&ConstantValue::String("x\ny".to_owned())));
    assert!(values.contains(&ConstantValue::String("a\t\\b".to_owned())));
}

#[test]
fn comptime_format_faults_are_diagnostics() {
    // 负的动态计数是 comptime panic。
    let codes = diagnostics_of(
        "fn width(n: int) string = f\"{7:n$}\"\nconst S: string = width(-1)\nfn main() {}",
    );
    assert!(codes.contains(&DiagnosticCode::ComptimePanic));
    // 标志与值不兼容在求值时就失败，不等待类型检查。
    let codes = diagnostics_of("const S: string = f\"{true:+}\"\nfn main() {}");
    assert!(
        codes.contains(&DiagnosticCode::InvalidExpression)
            || codes.contains(&DiagnosticCode::InvalidType)
    );
    // 类型检查器对运行时 f-string 应用同一套兼容规则。
    assert!(!accepts("fn main() { let s = f\"{true:+}\"\n _ = s }"));
    assert!(!accepts("fn main() { let s = f\"{1:.2}\"\n _ = s }"));
    assert!(!accepts(
        "fn main() { let t = \"x\"\n let s = f\"{t:#}\"\n _ = s }"
    ));
    assert!(!accepts("fn main() { let s = f\"{1.5:#}\"\n _ = s }"));
    assert!(accepts("fn main() { let s = f\"{1.5:+08.2}\"\n _ = s }"));
    assert!(accepts(
        "fn main() { let t = \"abc\"\n let s = f\"{t:.2}\"\n _ = s }"
    ));
    assert!(accepts("fn main() { let s = f\"{255:#x}\"\n _ = s }"));
}

#[test]
fn unregistered_std_call_fails_before_evaluation() {
    let codes = diagnostics_of("const X: int = std.io.println(\"x\")\nfn main() {}");
    assert!(codes.contains(&DiagnosticCode::ComptimeCapability));
}

#[test]
fn registered_capability_rejects_wrong_domain() {
    let codes = diagnostics_of("const X: int = std.syntax.parse_source(\"1\")\nfn main() {}");
    assert!(codes.contains(&DiagnosticCode::ComptimeCapability));
}

#[test]
fn module_initializers_report_evaluation_failures_before_gir_materialization() {
    for (source, target) in [
        (
            "static INPUT: int = 7\nconst OUTPUT: int = INPUT\nfn main() { _ = OUTPUT }",
            "INPUT",
        ),
        (
            "fn bump(x: int) int = x + 1\nconst CALLBACK: fn(int) int = bump\nconst ALSO: fn(int) int = CALLBACK\nfn main() { _ = ALSO(2) }",
            "bump",
        ),
    ] {
        let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        let [error] = compilation.diagnostics().items() else {
            panic!("{source}: {:?}", compilation.diagnostics().items());
        };
        assert_eq!(error.code(), DiagnosticCode::InvalidExpression);
        let span = error.span().expect("编译期错误定位到初始值");
        let start = source.rfind(target).unwrap();
        assert_eq!(span.start() as usize, start);
        assert_eq!(span.end() as usize, start + target.len());
    }
    assert!(accepts(
        "static INPUT: int = 7\nstatic OUTPUT: int = INPUT\nfn main() { _ = OUTPUT }"
    ));
}

#[test]
fn comptime_panic_is_compile_error() {
    let codes = diagnostics_of("const X: int = panic(\"boom\")\nfn main() {}");
    assert!(codes.contains(&DiagnosticCode::ComptimePanic));
}

#[test]
fn integer_panic_in_evaluated_constants_keeps_user_diagnostics() {
    for expression in [
        "7 / 0",
        "7 % 0",
        "1 << -1",
        "-8 >> -1",
        "{ let n = 7; n %= 0; n }",
    ] {
        let source = format!("const OUTPUT: int = {expression}\nfn main() {{ _ = OUTPUT }}");
        assert_eq!(
            diagnostics_of(&source),
            [DiagnosticCode::ComptimePanic],
            "{expression}"
        );
    }
    for expression in ["7 / '\\0'", "{ let a: int = 7; let b: byte = 0; a / b }"] {
        let source = format!("const OUTPUT: int = {expression}\nfn main() {{ _ = OUTPUT }}");
        let codes = diagnostics_of(&source);
        assert!(
            codes.contains(&DiagnosticCode::InvalidExpression),
            "{expression}: {codes:?}"
        );
        assert!(!codes.contains(&DiagnosticCode::ComptimePanic));
    }
}

#[test]
fn late_integer_panic_is_not_a_phase_mismatch() {
    for expression in ["7 / 0", "{ let n = 7; n >>= -1; n }"] {
        let source = format!(
            "const OUTPUT: int = {expression} + type_id_count() - type_id_count()\nfn main() {{ _ = OUTPUT }}"
        );
        assert_eq!(
            diagnostics_of(&source),
            [DiagnosticCode::ComptimePanic],
            "{expression}"
        );
    }
}

#[test]
fn wide_integer_overflow_is_checked_in_both_constant_phases() {
    for (ty, expression) in [
        ("u128", "340282366920938463463374607431768211455 + 1"),
        ("u128", "{ let x: u128 = 0; x -= 1; x }"),
        (
            "u128",
            "{ let x: u128 = 170141183460469231731687303715884105728; x *= 2; x }",
        ),
        ("i128", "170141183460469231731687303715884105727 + 1"),
        (
            "i128",
            "{ let x: i128 = -170141183460469231731687303715884105728; -x }",
        ),
    ] {
        for suffix in ["", " + type_id_count() - type_id_count()"] {
            let source = format!(
                "fn compute() {ty} = {expression}\nfn score() int {{ if compute() == 0 {{ 1 }} else {{ 2 }} }}\nconst OUTPUT: int = score(){suffix}\nfn main() {{ _ = OUTPUT }}"
            );
            assert_eq!(
                diagnostics_of(&source),
                [DiagnosticCode::ComptimePanic],
                "{source}"
            );
        }
    }
}

#[test]
fn invalid_wide_operands_keep_type_errors_instead_of_overflow() {
    for (ty, expression) in [
        ("i128", "-(170141183460469231731687303715884105728)"),
        ("i128", "-{ 170141183460469231731687303715884105728 }"),
        (
            "i128",
            "{ let n: i128 = 170141183460469231731687303715884105728; n - 1 }",
        ),
        ("u128", "-(u128(1) << 127)"),
    ] {
        let source = format!("const OUTPUT: {ty} = {expression}\nfn main() {{ _ = OUTPUT }}");
        let codes = diagnostics_of(&source);
        assert!(
            codes.contains(&DiagnosticCode::InvalidExpression),
            "{source}: {codes:?}"
        );
        assert!(
            !codes.contains(&DiagnosticCode::ComptimePanic),
            "{source}: {codes:?}"
        );
    }
}

#[test]
fn constant_array_panics_point_to_the_first_failed_index() {
    for (body, index) in [
        ("[10, 20][-1]", "-1"),
        ("let a = [10, 20]; a[1 + 1]", "1 + 1"),
        ("let a = [10, 20]; a[2] = 1 / 0; a[0]", "2"),
        ("let a = [10, 20]; a[-1] += 1; a[0]", "-1"),
        ("let a = [[10, 20]]; a[1][1 / 0]", "1"),
        ("let a = [[10, 20]]; for n in a[1] { _ = n }; 0", "1"),
    ] {
        for late in ["", " + type_id_count() - type_id_count()"] {
            let source = format!(
                "fn calc() int {{ {body} }}\nconst OUTPUT: int = calc(){late}\nfn main() {{ _ = OUTPUT }}"
            );
            let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
                "main.gg",
                &source,
                TargetName::X86_64Linux,
            ));
            let [error] = compilation.diagnostics().items() else {
                panic!("{source}: {:?}", compilation.diagnostics().items());
            };
            assert_eq!(error.code(), DiagnosticCode::ComptimePanic, "{source}");
            assert!(
                error.message().contains("数组下标越界"),
                "{source}: {error:?}"
            );
            let span = error.span().expect("保留下标位置");
            let start = source.find(&format!("[{index}]")).unwrap() + 1;
            assert_eq!(span.start() as usize, start, "{source}");
            assert_eq!(span.end() as usize, start + index.len(), "{source}");
        }
    }
}

#[test]
fn late_panics_keep_the_innermost_executed_source_range() {
    for (operation, target) in [
        ("n + (n + 1)", "1"),
        ("n += 2; n", "2"),
        ("n %= 0; n", "0"),
        ("n / 0", "0"),
        ("n << -1", "-1"),
        ("n >>= -1; n", "-1"),
        ("let t: i8 = -128; -t", "-t"),
        ("if n > 0 { panic(\"晚期\") }; n", "panic(\"晚期\")"),
    ] {
        let source = format!(
            "fn calc() i8 {{ let n: i8 = 127; {operation} }}\n\
             fn probe() int {{ if calc() == 0 {{ 1 }} else {{ 2 }} }}\n\
             const OUTPUT: int = probe() + type_id_count() - type_id_count()\n\
             fn main() {{ _ = OUTPUT }}"
        );
        let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            &source,
            TargetName::X86_64Linux,
        ));
        let [error] = compilation.diagnostics().items() else {
            panic!("{source}: {:?}", compilation.diagnostics().items());
        };
        assert_eq!(error.code(), DiagnosticCode::ComptimePanic, "{source}");
        let span = error.span().expect("late panic 保留实际执行位置");
        let start = source.find(operation).unwrap() + operation.rfind(target).unwrap();
        assert_eq!(span.start() as usize, start, "{source}");
        assert_eq!(span.end() as usize, start + target.len(), "{source}");
    }
}

#[test]
fn narrow_integer_overflow_does_not_wrap_in_either_constant_phase() {
    for (ty, expression) in [
        ("i8", "127 + 1"),
        ("byte", "{ let n: byte = 0; n -= 1; n }"),
        ("i16", "{ let n: i16 = -32768; -n }"),
        ("u32", "{ let n: u32 = 2147483648; n *= 2; n }"),
        ("int", "9223372036854775807 + 1"),
        ("uint", "18446744073709551615 + 1"),
    ] {
        for suffix in ["", " + type_id_count() - type_id_count()"] {
            let source = format!(
                "fn compute() {ty} = {expression}\nfn score() int {{ if compute() == 0 {{ 1 }} else {{ 2 }} }}\nconst OUTPUT: int = score(){suffix}\nfn main() {{ _ = OUTPUT }}"
            );
            assert_eq!(
                diagnostics_of(&source),
                [DiagnosticCode::ComptimePanic],
                "{source}"
            );
        }
    }
}

#[test]
fn out_of_range_literal_is_not_an_arithmetic_overflow() {
    for (ty, expression) in [
        ("i8", "i8(-128) + 128"),
        ("byte", "byte(255) + 257"),
        ("uint", "uint(-1) + 18446744073709551617"),
        ("i8", "i8(-128) + (-257)"),
    ] {
        let source = format!("const OUTPUT: {ty} = {expression}\nfn main() {{ _ = OUTPUT }}");
        let codes = diagnostics_of(&source);
        assert!(
            codes.contains(&DiagnosticCode::InvalidExpression),
            "{source}: {codes:?}"
        );
        assert!(
            !codes.contains(&DiagnosticCode::ComptimePanic),
            "{source}: {codes:?}"
        );
    }
}

#[test]
fn budget_exhaustion_is_deterministic() {
    let output = frontend(
        &[(
            "main.gg",
            "const N: int = 2 * 10 + 1\nconst S: string = \"s\"\nfn main() {}",
        )],
        &QueryEngine::new(),
    )
    .expect("基线编译成功");
    let mut model = Model::new(
        &output.modules,
        &output.names,
        &std::collections::BTreeSet::new(),
    )
    .unwrap();
    model.set_eval_profile(comptime::eval::EvalProfile {
        fuel: 1,
        heap_bytes: 1 << 20,
        depth: 128,
    });
    // fuel 耗尽：任何一个子表达式都无法完成求值。
    let module = super::module_index(&output, "main");
    let item = output.modules[module]
        .arena
        .items
        .iter()
        .find(|item| matches!(item.kind, ItemKind::Const { .. }))
        .unwrap();
    let ItemKind::Const {
        value: Some(value), ..
    } = item.kind
    else {
        unreachable!("已过滤 const 项")
    };
    let error = model
        .eval_early_const(module, value, &Ty::int())
        .expect_err("fuel 上限必须拒绝求值");
    assert_eq!(error.code(), DiagnosticCode::ComptimeBudget);
    // heap 耗尽：零字节配额下任何 string 构造都失败。
    model.set_eval_profile(comptime::eval::EvalProfile {
        fuel: 1_000_000,
        heap_bytes: 0,
        depth: 128,
    });
    let ItemKind::Const {
        value: Some(value), ..
    } = output.modules[module].arena.items[1].kind
    else {
        unreachable!("第二项是 string 常量")
    };
    let error = model
        .eval_early_const(module, value, &Ty::String)
        .expect_err("heap 上限必须拒绝分配");
    assert_eq!(error.code(), DiagnosticCode::ComptimeBudget);
}

accept_cases! {
    comptime_blocks_force_early_evaluation_00: true,
        "fn main() { let x = comptime { let a = 2\n a * 3 }\n _ = x }";
    // 运行时实参无法在编译期求值，`comptime` 强制立即失败。
    comptime_blocks_force_early_evaluation_01: false,
        "fn f(x: int) int { comptime x }\nfn main() { _ = f(1) }";
    comptime_blocks_force_early_evaluation_02: true,
        "fn main() { let x = comptime 1 + 2\n _ = x }";
}

#[test]
fn comptime_value_parameters_require_early_constants() {
    assert!(accepts(
        "fn repeat(comptime n: int) int = n * 2\nfn main() { _ = repeat(3) }"
    ));
    let codes = diagnostics_of(
        "fn repeat(comptime n: int) int = n * 2\nfn main() { let x = 1\n _ = repeat(x) }",
    );
    assert!(codes.contains(&DiagnosticCode::ComptimeCapability));
}

#[test]
fn user_functions_are_interpreted_with_capability_propagation() {
    assert!(accepts(
        "fn add(a: int, b: int) int = a + b\nconst N: int = add(2, 3)\nfn main() { let a = [0; N]\n _ = a }"
    ));
    // 用户函数内的未登记 std 调用沿调用链在求值前拒绝。
    let codes =
        diagnostics_of("fn bad() int = std.io.println(\"x\")\nconst N: int = bad()\nfn main() {}");
    assert!(codes.contains(&DiagnosticCode::ComptimeCapability));
    // 循环与局部绑定是解释器语言核心。
    assert!(accepts(
        "fn sum(n: int) int { let total = 0\n for i in 0..n { total += i }\n total }\nconst N: int = sum(4)\nfn main() { let a = [0; N]\n _ = a }"
    ));
}

#[test]
fn comptime_calls_use_lexical_scope() {
    let output = frontend(
        &[("main.gg", "const X: int = 7\nfn read() int = X\nfn outer() int { let X = 2\n read() }\nconst N: int = outer()\nfn main() { _ = N }")],
        &QueryEngine::new(),
    ).expect("常量函数使用定义处名称");
    let module = super::module_index(&output, "main") as u32;
    let value = output
        .semantics
        .early_constants
        .constants
        .iter()
        .find(|entry| {
            entry.key.module == module && entry.key.item == 3 && entry.key.expr == u32::MAX
        })
        .unwrap();
    assert_eq!(value.value, comptime::eval::ConstantValue::Int(7));
}

#[test]
fn comptime_match_compares_numeric_literals() {
    let output = frontend(
        &[("main.gg", "fn choose(n: int) int { match n { 2 => 9, _ => 4 } }\nconst N: int = choose(2)\nfn main() { _ = N }")],
        &QueryEngine::new(),
    ).expect("整数模式可以在编译期匹配");
    let module = super::module_index(&output, "main") as u32;
    let value = output
        .semantics
        .early_constants
        .constants
        .iter()
        .find(|entry| {
            entry.key.module == module && entry.key.item == 1 && entry.key.expr == u32::MAX
        })
        .unwrap();
    assert_eq!(value.value, comptime::eval::ConstantValue::Int(9));
}

#[test]
fn comptime_heap_accounts_for_aggregate_payloads() {
    let output = frontend(
        &[("main.gg", "const A: [string; 4] = [\"abcdefgh\"; 4]\nconst B: string = (\"abcd\" + \"efgh\") + \"ijkl\"\nfn main() {}")],
        &QueryEngine::new(),
    ).expect("普通预算下聚合可求值");
    let mut model = Model::new(
        &output.modules,
        &output.names,
        &std::collections::BTreeSet::new(),
    )
    .unwrap();
    model.set_eval_profile(comptime::eval::EvalProfile {
        fuel: 1000,
        heap_bytes: 16,
        depth: 128,
    });
    let module = super::module_index(&output, "main");
    for item in &output.modules[module].arena.items[..2] {
        let ItemKind::Const {
            value: Some(value), ..
        } = item.kind
        else {
            unreachable!()
        };
        let error = model
            .eval_early_const(module, value, &Ty::int())
            .expect_err("复制的嵌套负载和拼接结果必须计入堆预算");
        assert_eq!(error.code(), DiagnosticCode::ComptimeBudget);
    }
}

#[test]
fn cyclic_and_unevaluable_initializers_still_fail_at_use_sites() {
    assert!(!accepts(
        "const A: int = B\nconst B: int = A\nfn main() { let a = [0; A]\n _ = a }"
    ));
    // 未被使用的不可求值构造留给惰性路径，不影响其它常量进入表。
    assert!(accepts("const X: int = 1\nfn main() {}"));
}

#[test]
fn action_key_is_deterministic_and_input_sensitive() {
    let compiler = Compiler::new();
    let source = "const N: int = 4\nfn main() { let a = [0; N]\n _ = a }";
    let first = compiler.compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    let second = compiler.compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    let changed = compiler.compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        "const N: int = 5\nfn main() { let a = [0; N]\n _ = a }",
        TargetName::X86_64Linux,
    ));
    let first_key = first.action_key().expect("成功编译产生 action key");
    assert_eq!(
        first_key,
        second.action_key().expect("相同输入得到相同 key")
    );
    assert_ne!(first_key, changed.action_key().expect("输入变化改变 key"));
}

#[test]
fn comptime_loop_preserves_break_value() {
    let output = frontend(
        &[("main.gg", "fn answer() int { let x = loop { break 7 }\n x }\nconst N: int = answer()\nfn main() { _ = N }")],
        &QueryEngine::new(),
    ).expect("有值 break 形成循环结果");
    let module = super::module_index(&output, "main") as u32;
    let value = output
        .semantics
        .early_constants
        .constants
        .iter()
        .find(|entry| {
            entry.key.module == module && entry.key.item == 1 && entry.key.expr == u32::MAX
        })
        .unwrap();
    assert_eq!(value.value, comptime::eval::ConstantValue::Int(7));
}
