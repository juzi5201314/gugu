use super::{CompileRequest, Compiler, TargetName, run_stdout};

#[test]
fn const_generic_unary_complement_preserves_default_width_mask() {
    assert_const_generic_value_cases(&[("(~n) & 7", "7\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_double_complement() {
    assert_const_generic_value_cases(&[("~~n", "0\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_negated_complement() {
    assert_const_generic_value_cases(&[("-(~n)", "1\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_byte_lane_width() {
    assert_const_generic_value_cases(&[("~(byte(0) >> n)", "255\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_byte_unsigned_shift() {
    assert_const_generic_value_cases(&[("(~(byte(0) >> n)) >> 1", "127\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_signed_i8_lane() {
    assert_const_generic_value_cases(&[("(~(i8(0) >> n)) + i8(2)", "1\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_u128_mask() {
    assert_const_generic_value_cases(&[("(~(u128(0) >> n)) & u128(7)", "7\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_u128_high_shift() {
    assert_const_generic_value_cases(&[("(~(u128(0) >> n)) >> 127", "1\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_u64_high_shift() {
    assert_const_generic_value_cases(&[("(~(u64(0) >> n)) >> 1", "9223372036854775807\n")]);
}

#[test]
fn const_generic_unary_complement_preserves_mixed_integer_widths() {
    assert_const_generic_value_cases(&[("(byte(0) >> n) | ~(0 << n)", "255\n")]);
}

#[test]
fn const_generic_unary_negation_rejects_unsigned_operands() {
    for expression in [
        "-(byte(0) >> n)",
        "-(u128(0) >> n)",
        "-(byte(1) >> n)",
        "-(u128(1) >> n)",
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success(), "{expression}");
        assert!(
            compiled.diagnostics().items().iter().any(|diagnostic| {
                diagnostic.code() == crate::DiagnosticCode::InvalidExpression
                    && diagnostic.message().contains("负号要求有符号整数或浮点数")
            }),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
    }
}

#[test]
fn const_generic_unary_negation_rejects_unsigned_constant_children() {
    for expression in [
        "(byte(0) >> n) + (-(byte(0)))",
        "(byte(0) >> n) + (-(byte(0)) + byte(1))",
        "(u128(0) >> n) + (-(u128(0)))",
        "(byte(0) >> n) + (-(byte(1)))",
        "(byte(0) >> n) + (-(1 - 1))",
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success(), "{expression}");
        assert!(
            compiled.diagnostics().items().iter().any(|diagnostic| {
                diagnostic.code() == crate::DiagnosticCode::InvalidExpression
                    && diagnostic.message().contains("负号要求有符号整数或浮点数")
            }),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
    }
}

#[test]
fn const_generic_unary_complement_constant_child_preserves_width_before_conversion() {
    for (expression, expected) in [
        ("n + int(~byte(0))", "255\n"),
        ("n + int(~byte(255))", "0\n"),
        ("n + int(~i8(-2))", "1\n"),
        ("(byte(0) >> n) + ~0", "255\n"),
        ("n + int(-float(1)) + 2", "1\n"),
        ("n + int('a')", "97\n"),
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_value.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compiled.is_success(),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
        assert_eq!(
            run_stdout(&compiled, "main"),
            expected.as_bytes(),
            "{expression}"
        );
    }
}

#[test]
fn const_generic_unary_rejects_out_of_range_final_values() {
    for expression in ["~(u64(0) >> n)", "u64(1) << (n + 63)"] {
        let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success(), "{expression}");
        assert!(
            compiled.diagnostics().items().iter().any(|diagnostic| {
                diagnostic.code() == crate::DiagnosticCode::InvalidType
                    && diagnostic.message().contains("必须是非负整数")
                    && diagnostic.message().contains("int")
                    && diagnostic
                        .span()
                        .is_some_and(|span| span.path().ends_with("main.gg"))
            }),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
    }
}

#[test]
fn const_generic_unary_final_negative_diagnostic_uses_call_source() {
    let source =
        include_str!("../fixtures/const_generic_arithmetic_invalid.gg").replace("EXPRESSION", "~n");
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidType
                && diagnostic.message().contains("必须是非负整数")
                && diagnostic
                    .span()
                    .is_some_and(|span| span.path().ends_with("main.gg"))
        }),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn const_generic_unary_complement_rejects_character_constant_child() {
    let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
        .replace("EXPRESSION", "n + int(~'a') + 99");
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidExpression
                && diagnostic
                    .message()
                    .contains("一元运算符与操作数类型不兼容")
        }),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn const_generic_unary_negation_rejects_character_constant_child() {
    let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
        .replace("EXPRESSION", "n + int(-'a') + 98");
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidExpression
                && diagnostic.message().contains("负号要求有符号整数或浮点数")
        }),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn const_generic_unary_operators_preserve_checked_failures() {
    use crate::DiagnosticCode::{ComptimePanic, InvalidType};
    for (expression, message, code) in [
        ("~n", "必须是非负整数", InvalidType),
        ("~(n / 0)", "整数除零", ComptimePanic),
        ("(~(byte(0) >> n)) + 1", "整数运算溢出", ComptimePanic),
        ("-(i8(-128) >> n)", "整数运算溢出", ComptimePanic),
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success(), "{expression}");
        assert!(
            compiled.diagnostics().items().iter().any(|diagnostic| {
                diagnostic.code() == code && diagnostic.message().contains(message)
            }),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
    }
}

#[test]
fn const_generic_arithmetic_rejects_literals_outside_operand_context() {
    for expression in [
        "(byte(0) >> n) + 256",
        "(byte(0) >> n) + (256 - 256)",
        "(byte(0) >> n) + { 256 }",
        "(byte(0) >> n) + (-1)",
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            !compiled.is_success(),
            "字面量不能先窄化再参与符号运算：{expression}"
        );
        assert!(
            compiled.diagnostics().items().iter().any(|diagnostic| {
                diagnostic.code() == crate::DiagnosticCode::InvalidExpression
                    && diagnostic.message().contains("整数字面量超出目标类型范围")
            }),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
    }
}

#[test]
fn const_generic_arithmetic_preserves_literal_boundaries_and_explicit_narrowing() {
    for (expression, expected) in [
        ("(byte(0) >> n) + byte(256)", "0\n"),
        ("(byte(0) >> n) + byte(-1)", "255\n"),
        (
            "((i128(0) >> n) + -170141183460469231731687303715884105728) + i128(170141183460469231731687303715884105727) + i128(1)",
            "0\n",
        ),
        (
            "((u128(0) >> n) + 340282366920938463463374607431768211455) - u128(340282366920938463463374607431768211455)",
            "0\n",
        ),
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_value.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compiled.is_success(),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
        assert_eq!(
            run_stdout(&compiled, "main"),
            expected.as_bytes(),
            "{expression}"
        );
    }
}

#[test]
fn typed_const_generic_arithmetic_preserves_unsigned_producing_operations() {
    for expression in [
        "(u128(170141183460469231731687303715884105728) >> (n + 1)) + u128(85070591730234615865843651857942052864) - u128(170141183460469231731687303715884105728) + u128(1)",
        "(u128(170141183460469231731687303715884105728) / (u128(2) >> n)) + u128(85070591730234615865843651857942052864) - u128(170141183460469231731687303715884105728) + u128(1)",
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_value.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compiled.is_success(),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
        assert_eq!(run_stdout(&compiled, "main"), b"1\n", "{expression}");
    }
}

#[test]
fn const_generic_arithmetic_rejects_intermediate_overflow() {
    for expression in [
        "(n + 9223372036854775807 + 1) - 9223372036854775807",
        "(n - 9223372036854775807 - 2) + 9223372036854775807 + 3",
        "(n + 4611686018427387904) * 2 - 9223372036854775807",
        "-(n - 9223372036854775807 - 1) - 9223372036854775807",
        "(byte(255) >> n) + byte(1) - byte(255)",
        "(u128(340282366920938463463374607431768211455) + (u128(1) >> n)) - u128(340282366920938463463374607431768211455)",
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            !compiled.is_success(),
            "中间溢出不能被后续运算抵消：{expression}"
        );
        assert!(
            compiled
                .diagnostics()
                .items()
                .iter()
                .any(
                    |diagnostic| diagnostic.code() == crate::DiagnosticCode::ComptimePanic
                        && diagnostic.message().contains("整数运算溢出")
                ),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
    }
}

#[test]
fn const_generic_arithmetic_preserves_typed_and_boundary_values() {
    for (expression, expected) in [
        ("(n + 9223372036854775807) - 9223372036854775807", "0\n"),
        (
            "(n + (-9223372036854775808)) + 9223372036854775807 + 1",
            "0\n",
        ),
        ("(n + 4611686018427387903) * 2 - 9223372036854775806", "0\n"),
        ("-(n - 1)", "1\n"),
        (
            "(u64(9223372036854775807) >> n) + u64(1) - u64(9223372036854775807)",
            "1\n",
        ),
        ("(byte(254) >> n) + byte(1)", "255\n"),
        (
            "((9223372036854775807 << n) + 1) - u64(9223372036854775807)",
            "1\n",
        ),
        (
            "(i128(9223372036854775807) + (i128(1) >> n)) - i128(9223372036854775807)",
            "1\n",
        ),
        (
            "(u128(18446744073709551616) + (u128(1) >> n)) - u128(18446744073709551616)",
            "1\n",
        ),
        (
            "(u128(170141183460469231731687303715884105727) + (u128(1) >> n)) - u128(170141183460469231731687303715884105727)",
            "1\n",
        ),
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_value.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compiled.is_success(),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
        assert_eq!(
            run_stdout(&compiled, "main"),
            expected.as_bytes(),
            "{expression}"
        );
    }
}

#[test]
fn const_generic_arithmetic_checks_constant_children_in_operand_context() {
    let source = include_str!("../fixtures/const_generic_arithmetic_invalid.gg")
        .replace("EXPRESSION", "(byte(0) >> n) + (255 + 1) - byte(255)");
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        !compiled.is_success(),
        "byte 上下文中的常量加法不能按 int 提前折叠"
    );
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::ComptimePanic
                && diagnostic.message().contains("整数运算溢出")
        }),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn typed_const_generic_arithmetic_matches_across_cold_and_warm_queries() {
    let compiler = Compiler::new();
    for expression in [
        "(u128(170141183460469231731687303715884105727) + (u128(1) >> n)) - u128(170141183460469231731687303715884105727)",
        "(~(u128(0) >> n)) >> 127",
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_value.gg")
            .replace("EXPRESSION", expression);
        let mut fingerprints = Vec::new();
        for _ in 0..2 {
            let compiled = compiler.compile_to_lir(CompileRequest::single_file(
                "main.gg",
                source.clone(),
                TargetName::X86_64Linux,
            ));
            assert!(
                compiled.is_success(),
                "{expression}: {:?}",
                compiled.diagnostics().items()
            );
            assert_eq!(run_stdout(&compiled, "main"), b"1\n", "{expression}");
            fingerprints.push(compiled.mono_graph_fingerprint().unwrap());
        }
        assert_eq!(fingerprints[0], fingerprints[1], "{expression}");
    }
}

#[test]
fn const_generic_arithmetic_retains_lexical_parameter_and_unsafe_context() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../fixtures/const_generic_arithmetic_scope.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(run_stdout(&compiled, "main"), b"255:1\n");
}

#[test]
fn const_generic_shifts_reduce_64_bit_counts_modulo_operand_width() {
    assert_const_generic_value_cases(&[
        ("(n + 1) << 64", "1\n"),
        ("(n + 1) << 65", "2\n"),
        ("(n + 8) >> 65", "4\n"),
    ]);
}

#[test]
fn const_generic_shifts_preserve_signed_right_shift_and_wrap() {
    assert_const_generic_value_cases(&[
        ("((n - 8) >> 65) + 5", "1\n"),
        ("(((n + 1) << 63) >> 63) + 2", "1\n"),
        ("((n + 2) << 63) + 1", "1\n"),
    ]);
}

#[test]
fn const_generic_shifts_preserve_narrow_and_wide_operand_widths() {
    assert_const_generic_value_cases(&[
        ("(byte(1) << n) << byte(9)", "2\n"),
        ("(i8(-8) >> (n + 9)) + i8(5)", "1\n"),
        ("u128(1) << (n + 128)", "1\n"),
        (
            "byte(1) << (u128(340282366920938463463374607431768211455) >> n)",
            "128\n",
        ),
    ]);
}

fn assert_const_generic_value_cases(cases: &[(&str, &str)]) {
    // 每个表达式仍由独立的单文件编译和完整 stdout 断言验证。
    for &(expression, expected) in cases {
        let source = include_str!("../fixtures/const_generic_arithmetic_value.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compiled.is_success(),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
        assert_eq!(
            run_stdout(&compiled, "main"),
            expected.as_bytes(),
            "{expression}"
        );
    }
}

#[test]
fn const_generic_division_preserves_signed_minimum_and_unsigned_remainder() {
    for (expression, expected) in [
        (
            "((n - 9223372036854775807 - 1) / -1) + 9223372036854775807 + 1",
            "0\n",
        ),
        ("(n - 9223372036854775807 - 1) % -1", "0\n"),
        (
            "u128(340282366920938463463374607431768211455) % (u128(2) >> n)",
            "1\n",
        ),
    ] {
        let source = include_str!("../fixtures/const_generic_arithmetic_value.gg")
            .replace("EXPRESSION", expression);
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compiled.is_success(),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
        assert_eq!(
            run_stdout(&compiled, "main"),
            expected.as_bytes(),
            "{expression}"
        );
    }
}
