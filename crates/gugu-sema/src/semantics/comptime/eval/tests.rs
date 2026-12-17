use super::*;
use crate::{ParsedModule, cfg::CfgContext, source::SourceSnapshot, target::TargetName};

fn evaluate_last_constant(source: &str) -> Result<ConstantValue, Diagnostic> {
    let sources = SourceMap::new(vec![
        SourceSnapshot::from_str("main.gg", source).expect("合法源码快照"),
    ])
    .expect("合法源码表");
    let file = sources.file_id("main.gg").expect("源码文件存在");
    let snapshot = sources.snapshot(file).expect("源码快照存在");
    let mut lexed = crate::lex(snapshot, &sources, file);
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    let mut parsed = crate::parse(source, &sources, file, &mut lexed.buffer);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let configured = crate::cfg::configure(
        snapshot,
        &sources,
        &parsed.file,
        &mut parsed.arena,
        &lexed.buffer,
        &CfgContext::target_only(TargetName::X86_64Linux),
    )
    .expect("cfg 配置成功");
    let modules = [ParsedModule {
        path: "main.gg".to_owned(),
        package: None,
        file: parsed.file,
        arena: parsed.arena,
        tokens: lexed.buffer,
        configured,
        derived_impls: Vec::new(),
        builtin: false,
    }];
    let names = crate::names::analyze_with_prefix(
        "tests/comptime@1.0.0",
        &Default::default(),
        &modules,
        None,
    )
    .expect("名称解析成功");
    let model = Model::new(&modules, &names, &Default::default())
        .map_err(|errors| errors.into_iter().next().expect("模型形成失败必须带诊断"))?;
    let value = modules[0]
        .arena
        .items
        .iter()
        .rev()
        .find_map(|item| match item.kind {
            ItemKind::Const { value, .. } => value,
            _ => None,
        })
        .expect("存在待求值常量");
    let ty = model.constant_type(0, value)?;
    model.eval_early_const(0, value, &ty)
}

#[test]
fn removed_statements_do_not_execute_in_constant_blocks() {
    for (body, expected) in [
        ("{ #[cfg(false)] unavailable() }\n 42", 42),
        ("let n = 3\n #[cfg(false)] n = 9\n n", 3),
        ("let n = 3\n #[cfg(true)] n = 9\n n", 9),
        ("#[cfg(false)] return 9\n 3", 3),
        ("let n = 3\n if true { #[cfg(false)] n = 9 }\n n", 3),
        ("#[cfg(false)] let removed = missing()\n 3", 3),
    ] {
        let source = format!("fn choose() int {{ {body} }}\nconst OUTPUT = choose()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{body}"
        );
    }
}

#[test]
fn early_string_ranges_use_byte_offsets_and_save_the_receiver() {
    for (expr, expected) in [
        (r#""a茶🍊Z"[1..4]"#, "茶"),
        (r#""a茶🍊Z"[4..][..4]"#, "🍊"),
        (r#""a茶🍊Z"[..]"#, "a茶🍊Z"),
        (r#""a茶🍊Z"[9..]"#, ""),
        (r#""a茶🍊Z"[4..4]"#, ""),
        (r#"if true { "a茶🍊Z"[8..] } else { "茶"[..1] }"#, "Z"),
    ] {
        assert_eq!(
            evaluate_last_constant(&format!("const VALUE = {expr}")).unwrap(),
            ConstantValue::String(expected.to_owned()),
            "{expr}"
        );
    }
    let source = r#"fn change() string {
        let text = "a茶🍊"
        let i = 0
        let saved = text[{text = "new"; i = 1; i}..{i += 3; i}]
        saved + text
    }
    const VALUE = change()"#;
    assert_eq!(
        evaluate_last_constant(source).unwrap(),
        ConstantValue::String("茶new".to_owned())
    );
}

#[test]
fn invalid_early_string_ranges_report_the_range_expression() {
    for (range, reason) in [
        ("-1..4", "越界"),
        ("4..1", "越界"),
        ("..5", "越界"),
        ("..2", "UTF-8"),
        ("2..2", "UTF-8"),
        ("3..", "UTF-8"),
    ] {
        let expr = format!(r#""a茶"[{range}]"#);
        let source = format!("const VALUE = {expr}");
        let error = evaluate_last_constant(&source).unwrap_err();
        assert_eq!(error.code(), DiagnosticCode::ComptimePanic, "{range}");
        assert!(error.message().contains(reason), "{error:?}");
        let span = error.span().unwrap();
        assert_eq!(&source[span.start() as usize..span.end() as usize], expr);
    }
}

#[test]
fn constant_branches_and_array_elements_retain_width_and_signedness() {
    for (body, expected) in [
        (
            "let n = if true { u128(-1) } else { 1 / 0 }; n / 2",
            i128::MAX,
        ),
        ("let n = match 0 { 0 => u128(-1), _ => 0 }; n >> 127", 1),
        ("let n = [0, u128(-1), 1]; n[1] % 2", 1),
        (
            "let n = [(u128(-1), 0), (1, u128(-1))]; n[1].1 / 2",
            i128::MAX,
        ),
        (
            "let n = if true { [u128(-1), 0] } else { [0; 2] }; n[0] / 2",
            i128::MAX,
        ),
        (
            "let n = match (1, u128(-1)) { (1, x @ _) => x, _ => 0 }; n / 2",
            i128::MAX,
        ),
        (
            "let n = match (1, u128(-1)) { (1, x) | (2, x) => x, _ => 0 }; n / 2",
            i128::MAX,
        ),
        (
            "let n = if true { let x = u128(-1); x } else { 0 }; n / 2",
            i128::MAX,
        ),
    ] {
        let source = format!("fn compute() u128 {{ {body} }}\nconst OUTPUT = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{source}"
        );
    }
}

#[test]
fn constant_shifts_use_sibling_types_before_evaluating_the_selected_branch() {
    for (body, expected) in [
        ("let n = if true { 1 << 70 } else { u128(0) }; n", 1 << 70),
        ("let n = match 1 { 1 => 1 << 70, _ => u128(0) }; n", 1 << 70),
        ("let n = [1 << 70, u128(0)]; n[0]", 1 << 70),
        ("let n: u128 = if true { 1 << 70 } else { 0 }; n", 1 << 70),
        (
            "let n = if true { (1 << 70, 0) } else { (u128(0), 1) }; n.0",
            1 << 70,
        ),
        ("let n = (1 << 70) + u128(0); n", 1 << 70),
        (
            "if (if true { 1 << 70 } else { u128(0) }) > 70 { 1 } else { 0 }",
            1,
        ),
    ] {
        let source = format!("fn compute() u128 {{ {body} }}\nconst OUTPUT = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{source}"
        );
    }
}

#[test]
fn configured_expression_lists_compact_positions_and_drop_inactive_types() {
    for (expr, expected) in [
        ("[1, #[cfg(false)] 9, 3][1]", 3),
        ("[1, #[cfg(true)] 9, 3][1]", 9),
        ("(1, #[cfg(false)] missing(), 3).1", 3),
        (
            "(if true { (1, #[cfg(false)] false, 3) } else { (2, 4) }).1",
            3,
        ),
        (
            "(if true { [1, #[cfg(false)] false, 3] } else { [2, 4] })[1]",
            3,
        ),
        ("plus(1, #[cfg(false)] 9, 2)", 3),
        ("int(#[cfg(false)] missing(), 3)", 3),
    ] {
        let source = format!("fn plus(a: int, b: int) int = a + b\nconst OUTPUT = {expr}");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{expr}"
        );
    }
    assert_eq!(
        evaluate_last_constant("const OUTPUT = (#[cfg(false)] 9,)").unwrap(),
        ConstantValue::Unit
    );
}

#[test]
fn constant_group_hints_distinguish_missing_and_explicit_integer_widths() {
    for body in [
        "let x = if true { $ } else { 0 }; x",
        "let x = match 1 { 1 => $, _ => 0 }; x",
        "let x = [$, 0]; x[0]",
        "let x = [($, true), (1, false)]; x[0].0",
        "let x = $ + 0; x",
    ] {
        let body = body.replace('$', &u128::MAX.to_string());
        let source = format!("fn compute() u128 {{ {body} }}\nconst OUTPUT = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(-1),
            "{source}"
        );
    }
    for body in [
        "let x = ((1 << 70) + u128(0), 0); x.0",
        "if [1 << 70, u128(0)] > [70, 0] { 1 << 70 } else { 0 }",
    ] {
        let source = format!("fn compute() u128 {{ {body} }}\nconst OUTPUT = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(1 << 70),
            "{source}"
        );
    }
}

#[test]
fn fixed_array_bindings_keep_middle_values_and_element_types() {
    for (body, expected) in [
        ("{ let [x, y] = [3, 4]; x + y }", 7),
        (
            "match [2, 4, 6, 8] { [x, middle @ .., y] => x + middle[0] + y }",
            14,
        ),
        ("match [1, 2] { [_, middle @ .., _] => middle.len() }", 0),
        ("match ([5, 9], [3, 4]) { ([x, _], [_, y]) => x + y }", 9),
        ("{ let x = 8; match [2, 3] { [x, 7] => x, _ => x } }", 8),
        (
            "{ let x = 3; match [u128(-1), u128(0)] { [x, ..] if x / 2 > 0 => 17, _ => x } }",
            17,
        ),
    ] {
        let source = format!("const OUTPUT = {body}");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{body}"
        );
    }
}

#[test]
fn let_else_rolls_back_partial_bindings_and_propagates_exits() {
    for (body, expected) in [
        ("let x = 41; let (x, 2) = (6, 4) else { return x }; x", 41),
        ("let x = 41; let (x, 2) = (6, 2) else { return x }; x", 6),
        ("let (x, 1) | (1, x) = (1, 7) else { return 5 }; x", 7),
        (
            "let attempt = 0; let [x, 3] = { attempt += 1; [7, 2] } else { return attempt }; x",
            1,
        ),
        (
            "let sum = 0; for i in 0..5 { let x @ 0..3 = i else { break }; sum += x }; sum",
            3,
        ),
        (
            "let sum = 0; for i in 0..5 { let x @ 2..4 = i else { continue }; sum += x }; sum",
            5,
        ),
        ("let (x, 1) = (7, 1) else { panic(\"unreachable\") }; x", 7),
    ] {
        let source = format!("fn choose() int {{ {body} }}\nconst OUT: int = choose()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{body}"
        );
    }
}

#[test]
fn let_conditions_short_circuit_and_keep_only_successful_bindings() {
    for (body, expected) in [
        (
            "if let (x, 1) = (7, 1) && let (y, 2) = (x + 1, 2) { x * 10 + y } else { 0 }",
            78,
        ),
        ("if let (x, 1) = (7, 2) && 1 / 0 == 0 { x } else { 4 }", 4),
        (
            "let x = 41; if let (x, 1) = (7, 1) && x == 8 { x } else { x }",
            41,
        ),
        (
            "let n = 0; if let (x, 1) = { n += 1; (7, 2) } && { n += x; true } { 0 } else { n }",
            1,
        ),
        (
            "let i = 0; let sum = 0; while let n @ 0..4 = i { i += 1; sum += n }; sum",
            6,
        ),
        (
            "if let (x, 1) = (u128(-1), 1) && x / 2 > 0 { x / 2 } else { 0 }",
            i128::MAX,
        ),
    ] {
        let source = format!("const OUT = {{ {body} }}");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{body}"
        );
    }
}

#[test]
fn configured_match_preserves_order_and_ignores_inactive_guards_and_types() {
    for (arms, expected) in [
        ("#[cfg(false)] 1 => 9, _ => 3", 3),
        ("#[cfg(true)] 1 => 9, _ => 3", 9),
        ("0 => 8, #[cfg(false)] 1 if 1 / 0 > 0 => 9, _ => 3", 3),
        (
            "#[cfg(false)] 1 => missing(), v if v == 1 => v + 2, _ => 0",
            3,
        ),
        ("#[cfg(false)] 0 => false, _ => 3", 3),
    ] {
        let source = format!("const OUTPUT = match 1 {{ {arms} }}");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{arms}"
        );
    }
}

#[test]
fn match_guards_run_in_pattern_scope_and_only_after_a_match() {
    for (body, expected) in [
        (
            "match 7 { 0 if 1 / 0 > 0 => -1, n if n > 0 => n, _ => 0 }",
            7,
        ),
        ("match 7 { n if n < 0 => 1 / 0, _ => 4 }", 4),
        (
            "match 7 { n if n > 0 => 2, _ if 1 / 0 > 0 => -1, _ => 0 }",
            2,
        ),
        (
            "{ let x: int = 3; match (u128(-1), 5) { (x, n) if x >> 127 == 1 => n, _ => x } }",
            5,
        ),
        ("{ let x = 3; match 7 { x if x == 0 => -1, _ => x } }", 3),
        (
            "{ let hits = 0; let v = match 7 { n if { hits += 1; n < 0 } => 0, n => n }; hits + v }",
            8,
        ),
    ] {
        let source = format!("fn compute() int = {body}\nconst OUTPUT = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{body}"
        );
    }
}

#[test]
fn a_panic_in_a_reached_match_guard_is_not_a_mismatch() {
    let source =
        "fn compute() int = match 1 { x if x / 0 > 0 => x, _ => 2 }\nconst OUTPUT = compute()";
    let error = evaluate_last_constant(source).unwrap_err();
    assert_eq!(error.code(), DiagnosticCode::ComptimePanic);
}

#[test]
fn binary32_literals_round_before_operations_even_without_a_checked_body() {
    for source in [
        "fn f() f32 = 16777216.0 + 1.0 - 16777216.0\nconst VALUE = f()",
        "fn f(v: f32) f32 = v - 16777216.0\nconst VALUE = f(16777217.0)",
        "fn f() f32 { let v: [f32; 2] = [16777217.0, 16777216.0]; v[0] - v[1] }\nconst VALUE = f()",
    ] {
        assert_eq!(
            evaluate_last_constant(source).unwrap(),
            ConstantValue::Float32(0),
            "{source}"
        );
    }
    let wide = "fn f() f64 = 16777216.0 + 1.0 - 16777216.0\nconst VALUE = f()";
    assert_eq!(
        evaluate_last_constant(wide).unwrap(),
        ConstantValue::Float(1f64.to_bits())
    );
}

#[test]
fn floating_groups_distinguish_untyped_literals_from_explicit_binary64() {
    for expression in [
        "f32(1.0) + -1.0",
        "1.0 - f32(1.0)",
        "if true { 16777217.0 - 16777216.0 } else { f32(0.0) }",
        "[0.0, f32(1.0)][0]",
        "match 1 { 1 => 0.0, _ => f32(1.0) }",
    ] {
        assert_eq!(
            evaluate_last_constant(&format!("const VALUE = {expression}")).unwrap(),
            ConstantValue::Float32(0),
            "{expression}"
        );
    }
    for expression in [
        "f32(1.0) + f64(1.0)",
        "[f32(0.0), f64(0.0)]",
        "1 == f32(1.0)",
    ] {
        assert!(
            evaluate_last_constant(&format!("const VALUE = {expression}")).is_err(),
            "{expression}"
        );
    }
}

#[test]
fn early_static_reads_report_the_use_instead_of_the_declaration() {
    for source in [
        "static INPUT: int = 7\nconst OUTPUT: int = INPUT",
        "static INPUT: int = 7\nfn read() int = INPUT\nconst OUTPUT: int = read()",
    ] {
        let error = evaluate_last_constant(source).unwrap_err();
        assert_eq!(error.code(), DiagnosticCode::InvalidExpression);
        let span = error.span().expect("编译期诊断保留读取位置");
        let start = source.rfind("INPUT").unwrap();
        assert_eq!(span.start() as usize, start);
        assert_eq!(span.end() as usize, start + "INPUT".len());
    }
}

#[test]
fn inferred_constant_types_combine_arms_and_keep_comparison_results_boolean() {
    for (expression, expected) in [
        ("if true { u128(-1) } else { 0 }", ConstantValue::Int(-1)),
        ("match 1 { 1 => 7, _ => 1 / 0 }", ConstantValue::Int(7)),
        (
            "match (u128(-1), 0) { (x, _) => x / 2 }",
            ConstantValue::Int(i128::MAX),
        ),
        ("[1 << 70, u128(0)][0]", ConstantValue::Int(1 << 70)),
        (
            "[[1 << 70; 1 + 1], [u128(4); 2]][0][1]",
            ConstantValue::Int(1 << 70),
        ),
        ("u128(-1) / 2", ConstantValue::Int(i128::MAX)),
        ("u128(-1) > 1", ConstantValue::Bool(true)),
        ("1 == u128(1)", ConstantValue::Bool(true)),
        ("[1, u128(0)] == [1, 0]", ConstantValue::Bool(true)),
        ("(0, byte(2)) == (u128(0), 2)", ConstantValue::Bool(true)),
        ("[] == [byte(0); 0]", ConstantValue::Bool(true)),
        (
            "if true { [] } else { [byte(1); 0] }",
            ConstantValue::Array(Vec::new()),
        ),
        (
            "match false { true => [int(1); 0], false => [] }",
            ConstantValue::Array(Vec::new()),
        ),
        ("[[], [byte(1); 0]][0]", ConstantValue::Array(Vec::new())),
    ] {
        assert_eq!(
            evaluate_last_constant(&format!("const OUTPUT = {expression}")).unwrap(),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn inferred_constant_types_do_not_coerce_declared_integers_or_unlike_shapes() {
    for expression in [
        "if true { int(0) } else { u128(1) }",
        "match 1 { 1 => byte(1), _ => int(0) }",
        "[int(0), byte(1)]",
        "if true { [1, 2] } else { [1, 2, 3] }",
        "byte(1) == int(1)",
        "[byte(1)] == [int(1)]",
        "[] == []",
        "if true { [] } else { [] }",
        "[[], []]",
        "[[], [byte(1)]]",
    ] {
        assert!(
            evaluate_last_constant(&format!("const OUTPUT = {expression}")).is_err(),
            "{expression}"
        );
    }
}

#[test]
fn constant_range_patterns_exclude_the_upper_endpoint() {
    for (value, pattern, expected) in [
        ("2", "2..5", 1),
        ("5", "2..5", 2),
        ("-1", "-4..-1", 2),
        ("0", "-1..1", 1),
        ("'茶'", "'兰'..'钟'", 1),
        ("'钟'", "'兰'..'钟'", 2),
        ("(5, 1)", "(2..5, 1)", 2),
        ("7", "1..3 | 4..7", 2),
    ] {
        let source = format!(
            "fn compute() int = match {value} {{ {pattern} => 1, _ => 2 }}\nconst OUTPUT = compute()"
        );
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{source}"
        );
    }
}

#[test]
fn constant_integer_literals_keep_the_full_unsigned_magnitude() {
    for (ty, expression, expected) in [
        ("u128", "340282366920938463463374607431768211455", -1),
        ("u128", "0xffff_ffff_ffff_ffff_ffff_ffff_ffff_ffff", -1),
        (
            "u128",
            "170141183460469231731687303715884105727 + 1",
            i128::MIN,
        ),
        (
            "u128",
            "170141183460469231731687303715884105728 - 1",
            i128::MAX,
        ),
        (
            "u128",
            "85070591730234615865843651857942052864 * 2",
            i128::MIN,
        ),
        (
            "u128",
            "340282366920938463463374607431768211455 / 2",
            i128::MAX,
        ),
        ("u128", "340282366920938463463374607431768211455 % 2", 1),
        (
            "u128",
            "{ let n = (u128(1) << 127) + 1; n / 2 }",
            1_i128 << 126,
        ),
        (
            "u128",
            "{ let n = 1 + (u128(1) << 127); n / 2 }",
            1_i128 << 126,
        ),
        (
            "i128",
            "-170141183460469231731687303715884105728",
            i128::MIN,
        ),
    ] {
        let source = format!("fn compute() {ty} = {expression}\nconst OUTPUT: {ty} = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{expression}"
        );
    }
}

#[test]
fn constant_wide_arithmetic_reports_overflow_in_the_declared_domain() {
    for (ty, expression) in [
        ("u128", "u128(-1) + 1"),
        ("u128", "u128(0) - 1"),
        ("u128", "u128(-1) * 2"),
        ("u128", "{ let x = u128(-1); x += 1; x }"),
        ("i128", "170141183460469231731687303715884105727 + 1"),
        ("i128", "-170141183460469231731687303715884105728 - 1"),
        (
            "i128",
            "{ let x: i128 = -170141183460469231731687303715884105728; -x }",
        ),
    ] {
        let source = format!("fn compute() {ty} = {expression}\nconst OUTPUT: {ty} = compute()");
        let error = evaluate_last_constant(&source).unwrap_err();
        assert_eq!(error.code(), DiagnosticCode::ComptimePanic, "{expression}");
        assert!(error.span().is_some(), "{expression}");
    }
}

#[test]
fn integer_overflow_is_checked_before_conversion_or_reuse() {
    for (ty, body) in [
        ("i8", "127 + 1"),
        ("byte", "1 - 2"),
        ("i8", "-(-128)"),
        ("int", "int(i8(127) + 1)"),
        ("int", "{ let n = byte(255); let k = n + 1; int(k) }"),
        ("byte", "{ let a: [byte; 1] = [255]; a[0] += 1; a[0] }"),
        ("i16", "i16(-32768) - 1"),
        ("u16", "u16(32768) * 2"),
        ("i32", "i32(2147483647) + 1"),
        ("u32", "u32(0) - 1"),
        ("int", "9223372036854775807 + 1"),
        ("uint", "uint(-1) * 2"),
    ] {
        let source = format!("fn compute() {ty} = {body}\nconst OUTPUT: {ty} = compute()");
        let error = evaluate_last_constant(&source).unwrap_err();
        assert_eq!(error.code(), DiagnosticCode::ComptimePanic, "{source}");
        assert!(error.span().is_some(), "{source}");
    }
}

#[test]
fn representable_integer_operations_keep_their_source_width() {
    for (ty, body, expected) in [
        ("i8", "-128", -128),
        ("byte", "byte(256)", 0),
        ("byte", "~byte(0) - 255", 0),
        ("i8", "{ let n: i8 = -128; n / -1 }", -128),
        ("int", "if false && (i8(127) + 1 == 0) { 0 } else { 7 }", 7),
        ("int", "{ let n = 0; for i in 0..256 { n += i }; n }", 32640),
    ] {
        let source = format!("fn compute() {ty} = {body}\nconst OUTPUT: {ty} = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{source}"
        );
    }
}

#[test]
fn implicit_local_integer_width_is_not_an_explicit_int_declaration() {
    for body in [
        "let n = 9223372036854775807 + 1; n",
        "let n = 9223372036854775807; let x = n + 1; x",
        "let n = 1; let x = n + 9223372036854775807; x",
        "let n = [9223372036854775807 + 1, 0]; n[0]",
    ] {
        let source = format!("fn compute() u128 {{ {body} }}\nconst OUTPUT = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(1 << 63),
            "{source}"
        );
    }
}

#[test]
fn shifts_use_the_left_integer_width_and_check_only_negative_counts() {
    for (ty, expression, expected) in [
        ("int", "1 << 64", 1),
        ("int", "-8 >> 65", -4),
        ("byte", "1 << 9", 2),
        ("byte", "{ let a: byte = 255; a <<= 1; a }", 254),
        ("i8", "i8(64) << 1", -128),
        ("i16", "i16(-8) >> byte(17)", -4),
        ("int", "int(u128(-1) >> 127)", 1),
        ("u128", "1 << 127", i128::MIN),
        ("int", "int(byte(255) >> u128(-1))", 1),
        ("int", "{ let n: i8 = 64; n <<= 1; int(n / -1) }", -128),
    ] {
        let source = format!("fn compute() {ty} = {expression}\nconst OUTPUT: {ty} = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{expression}"
        );
    }
    for expression in ["1 << -1", "-1 >> i8(-1)", "{ let n = 1; n <<= -4; n }"] {
        let source = format!("fn compute() int = {expression}\nconst OUTPUT = compute()");
        let error = evaluate_last_constant(&source).unwrap_err();
        assert_eq!(error.code(), DiagnosticCode::ComptimePanic, "{expression}");
        assert!(error.span().is_some(), "{expression}");
    }
}

#[test]
fn integer_division_uses_operand_types_before_the_next_expression() {
    for (ty, expression, expected) in [
        ("u128", "u128(-1) / 2", i128::MAX),
        ("u128", "u128(-1) % 2", 1),
        ("u128", "3 / u128(-1)", 0),
        ("u128", "3 % u128(-1)", 3),
        ("u128", "{ let n = u128(-1) / 1; n / 2 }", i128::MAX),
        ("u128", "{ let n = [u128(-1)]; n[0] /= 2; n[0] }", i128::MAX),
        ("u128", "{ let n = (3, u128(-1)); n.1 %= 2; n.1 }", 1),
        ("int", "{ let n: i8 = -128; n /= -1; int(n) }", -128),
        ("i128", "{ let n = i128(1) << 127; n / -1 }", i128::MIN),
        ("i128", "{ let n = i128(1) << 127; n % -1 }", 0),
        ("int", "-13 / 5", -2),
        ("int", "-13 % 5", -3),
    ] {
        let source = format!("fn compute() {ty} = {expression}\nconst OUTPUT: {ty} = compute()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{expression}"
        );
    }
    for expression in ["u128(-1) / 0", "u128(-1) % 0", "-5 / 0", "1 % 0"] {
        let source = format!("fn compute() int = int({expression})\nconst OUTPUT = compute()");
        let error = evaluate_last_constant(&source).unwrap_err();
        assert_eq!(error.code(), DiagnosticCode::ComptimePanic, "{expression}");
        assert!(error.span().is_some(), "{expression}");
    }
}

fn assert_index_panic(source: &str, index: &str) {
    let error = evaluate_last_constant(source).unwrap_err();
    assert_eq!(error.code(), DiagnosticCode::ComptimePanic, "{source}");
    assert_eq!(
        error.message(),
        "编译期求值 panic：数组下标越界",
        "{source}"
    );
    let span = error.span().expect("检查失败的下标要有位置");
    let start = source.rfind(&format!("[{index}]")).unwrap() + 1;
    assert_eq!(span.start() as usize, start, "{source}");
    assert_eq!(span.end() as usize, start + index.len(), "{source}");
}

#[test]
fn empty_arrays_only_panic_when_the_index_is_evaluated() {
    assert_index_panic("const OUTPUT: int = [7; 0][0]", "0");
    assert_index_panic("const OUTPUT: int = [7; 0][1 + 1]", "1 + 1");
    assert_eq!(
        evaluate_last_constant("const OUTPUT: int = if false { [7; 0][0] } else { 42 }").unwrap(),
        ConstantValue::Int(42)
    );
}

#[test]
fn assignment_checks_the_original_index_before_running_the_rhs() {
    for op in ["=", "+="] {
        for index in [-1, 2] {
            let source = format!(
                "fn update(i: int) int {{ let a = [1, 2]; a[i] {op} 1 / 0; a[0] }}\nconst OUTPUT: int = update({index})"
            );
            assert_index_panic(&source, "i");
        }
    }
}

#[test]
fn assignment_checks_each_projection_before_the_next_index() {
    for place in ["a[2][1 / 0]", "a[0][2]"] {
        let source = format!(
            "fn update() int {{ let a = [[1, 2], [3, 4]]; {place} += 1 / 0; a[0][0] }}\nconst OUTPUT: int = update()"
        );
        assert_index_panic(&source, "2");
    }
}

#[test]
fn array_reads_check_the_outer_projection_before_evaluating_the_next_index() {
    for index in [-1, 2] {
        let source = format!(
            "fn read(i: int) int {{ let a = [[1], [2]]; a[i][1 / 0] }}\nconst OUTPUT: int = read({index})"
        );
        assert_index_panic(&source, "i");
    }
}

#[test]
fn array_loop_checks_each_projection_before_the_next_index_or_body() {
    for (place, index) in [
        ("a[-1][1 / 0]", "-1"),
        ("a[2][1 / 0]", "2"),
        ("a[0][2]", "2"),
    ] {
        let source = format!(
            "fn walk() int {{ let a = [[[1], [2]], [[3], [4]]]; for n in {place} {{ return n / 0 }}; 0 }}\nconst OUTPUT: int = walk()"
        );
        assert_index_panic(&source, index);
    }
}

#[test]
fn constant_comparison_preserves_signedness_from_either_operand() {
    for expr in [
        "u128(-1) > 0",
        "0 < u128(-1)",
        "[0] < [u128(-1)]",
        "(-1, 0) < (0, 0)",
        "[f32(16777217.0)] == [f32(16777216.0)]",
        "[0.0 / 0.0] != [0.0 / 0.0]",
    ] {
        let source = format!("fn check() bool = {expr}\nconst OUTPUT: bool = check()");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Bool(true),
            "{expr}"
        );
    }
}

#[test]
fn repeat_array_len_infers_int() {
    for source in [
        "const N = [1; 3].len()\nconst OUTPUT: int = N",
        "const N: int = [1; 3].len()\nconst OUTPUT: int = N",
        "const N = [[1; 2]; 3].len()\nconst OUTPUT: int = N",
    ] {
        assert_eq!(
            evaluate_last_constant(source).unwrap(),
            ConstantValue::Int(3)
        );
    }
}

#[test]
fn repeat_array_len_preserves_constant_length_dependencies() {
    let source = "const COUNT: int = 1 + 2\nconst N = [0; COUNT + 1].len()\nconst OUTPUT: int = N";
    assert_eq!(
        evaluate_last_constant(source).unwrap(),
        ConstantValue::Int(4)
    );
}

#[test]
fn repeat_array_len_rejects_invalid_length_dependencies() {
    for source in [
        "const N = [0; N].len()\nconst OUTPUT: int = N",
        "const N = [0; -1].len()\nconst OUTPUT: int = N",
    ] {
        assert!(evaluate_last_constant(source).is_err());
    }
}

#[test]
fn repeat_array_len_rejects_indirect_constant_cycles() {
    for source in [
        "const COUNT: int = N\nconst N = [0; COUNT].len()\nconst OUTPUT: int = N",
        "fn count() int = N\nconst N = [0; count()].len()\nconst OUTPUT: int = N",
        "const COUNT: int = M\nconst M = N\nconst N = [0; COUNT].len()\nconst OUTPUT: int = N",
        "const COUNT: int = if N < 2 { 3 } else { 4 }\nconst N = [0; COUNT].len()\nconst OUTPUT: int = N",
        "const ARRAY: [int; N] = [0; 1]\nconst N = ARRAY.len()\nconst OUTPUT: int = N",
        "type Items = [int; N]\nconst ARRAY: Items = [0; 1]\nconst N = ARRAY.len()\nconst OUTPUT: int = N",
    ] {
        let error = evaluate_last_constant(source).unwrap_err();
        assert!(error.message().contains("循环"), "{error:?}");
    }
}

#[test]
fn array_len_preserves_acyclic_alias_length_dependencies() {
    let source = "const SIZE: int = 3\ntype Items[T] = [T; SIZE]\nconst ARRAY: Items[int] = [0; SIZE]\nconst OUTPUT: int = ARRAY.len()";
    assert_eq!(
        evaluate_last_constant(source).unwrap(),
        ConstantValue::Int(3)
    );
}

#[test]
fn configured_struct_literals_ignore_removed_fields_in_source_order() {
    for (fields, expected) in [
        ("x: 1, y: 3, #[cfg(false)] y: 9", 3),
        ("x: 1, #[cfg(true)] y: 9", 9),
        ("#[cfg(false)] x: missing(), y: 3, x: 1", 3),
        ("x: 1, #[cfg(false)] obsolete, y: 3", 3),
        ("x: 1, #[cfg(false)] obsolete: 1 / 0, y: 3", 3),
    ] {
        let source =
            format!("struct Pair {{ x: int, y: int }}\nconst OUTPUT = Pair {{ {fields} }}.y");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            ConstantValue::Int(expected),
            "{fields}"
        );
    }
}

#[test]
fn scalar_constructors_preserve_width_rounding_and_inferred_types() {
    for (expression, expected) in [
        ("uint(7)", ConstantValue::Int(7)),
        ("byte(257)", ConstantValue::Int(1)),
        ("i8(255)", ConstantValue::Int(-1)),
        ("uint(-1)", ConstantValue::Int(i128::from(u64::MAX))),
        ("f32(-1.25)", ConstantValue::Float32((-1.25_f32).to_bits())),
        (
            "f64(f32(16777217))",
            ConstantValue::Float(16777216_f64.to_bits()),
        ),
        (
            "f64(9007199254740993)",
            ConstantValue::Float(9007199254740992_f64.to_bits()),
        ),
        ("f32(-0.0)", ConstantValue::Float32((-0.0_f32).to_bits())),
        ("int(-1.75)", ConstantValue::Int(-1)),
        ("u8(255.99)", ConstantValue::Int(255)),
        ("u8(-0.99)", ConstantValue::Int(0)),
        ("int(char(0x1f431))", ConstantValue::Int(0x1f431)),
        ("(byte)(257)", ConstantValue::Int(1)),
    ] {
        let source = format!("const VALUE = {expression}\nconst OUTPUT = VALUE");
        assert_eq!(
            evaluate_last_constant(&source).unwrap(),
            expected,
            "{expression}"
        );
    }
    assert_eq!(
        evaluate_last_constant("type Narrow = i8\nconst VALUE = Narrow(255)\nconst OUTPUT = VALUE")
            .unwrap(),
        ConstantValue::Int(-1)
    );
}

#[test]
fn scalar_constructors_reject_invalid_values_and_arities() {
    for expression in [
        "uint()",
        "uint(1, 2)",
        "uint(true)",
        "bool(1)",
        "i8(128.0)",
        "u8(-1.0)",
        "int(0.0 / 0.0)",
        "int(1.0 / 0.0)",
        "char(0xd800)",
        "char(0x110000)",
    ] {
        let source = format!("const OUTPUT: int = {expression}");
        assert!(evaluate_last_constant(&source).is_err(), "{expression}");
    }
    assert!(
        evaluate_last_constant("type Narrow = i8\nconst OUTPUT = { let Narrow = 7; Narrow(255) }")
            .is_err()
    );
}

#[test]
fn scalar_constructors_preserve_unsigned_128_source_types() {
    for (source, expected) in [
        ("const OUTPUT = f64(u128(-1))", (u128::MAX as f64).to_bits()),
        ("const OUTPUT = f64(f32(u128(-1)))", f64::INFINITY.to_bits()),
        ("const OUTPUT = f64(u128(2.0e38))", 2.0e38_f64.to_bits()),
        (
            "const OUTPUT = f64(u128(f32(2.0e38)))",
            f64::from(2.0e38_f32).to_bits(),
        ),
        (
            "const VALUE = u128(-1)\nconst OUTPUT = f64(VALUE)",
            (u128::MAX as f64).to_bits(),
        ),
        (
            "const OUTPUT = { let value = u128(-1); f64(value) }",
            (u128::MAX as f64).to_bits(),
        ),
        (
            "const OUTPUT = { let value: u128 = u128(-1); let copy = value; f64(copy) }",
            (u128::MAX as f64).to_bits(),
        ),
        (
            "const OUTPUT = { let (value, other) = (u128(-1), 1); f64(value) }",
            (u128::MAX as f64).to_bits(),
        ),
        (
            "const OUTPUT = { let values = [u128(-1)]; f64(values[0]) }",
            (u128::MAX as f64).to_bits(),
        ),
        (
            "const OUTPUT = f64((u128(-1), 1).0)",
            (u128::MAX as f64).to_bits(),
        ),
        (
            "const OUTPUT = { let value = u128(-1); { let value = -1; f64(value) } }",
            (-1.0_f64).to_bits(),
        ),
        (
            "const OUTPUT = { let value = -1; { let value = u128(-1); f64(value) } }",
            (u128::MAX as f64).to_bits(),
        ),
        (
            "fn convert(value: u128) f64 = f64(value)\nconst OUTPUT = convert(u128(-1))",
            (u128::MAX as f64).to_bits(),
        ),
        (
            "fn convert(value: int) f64 = f64(value)\nconst OUTPUT = convert(-1)",
            (-1.0_f64).to_bits(),
        ),
        (
            "const OUTPUT = { let value = 0.0; for item in 0..2 { value += f64(item) }; value }",
            1.0_f64.to_bits(),
        ),
        (
            "const OUTPUT = { let result = 0.0; match u128(-1) { value => { result = f64(value) } }; result }",
            (u128::MAX as f64).to_bits(),
        ),
    ] {
        assert_eq!(
            evaluate_last_constant(source).unwrap(),
            ConstantValue::Float(expected),
            "{source}"
        );
    }
}
