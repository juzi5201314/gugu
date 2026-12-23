use super::{CompileRequest, Compiler, TargetName, run_stdout};

fn direct_source(expression: &str) -> String {
    include_str!("../fixtures/const_generic_direct_range.gg").replace("EXPRESSION", expression)
}

fn shape_source(declaration: &str) -> String {
    include_str!("../fixtures/const_generic_direct_shape.gg").replace("DECLARATION", declaration)
}

fn assert_invalid_range(source: String) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source.clone(),
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success(), "意外通过编译：{source}");
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidType
                && diagnostic.message().contains("非负")
                && diagnostic.message().contains("int")
                && diagnostic
                    .span()
                    .is_some_and(|span| span.path().ends_with("main.gg"))
        }),
        "{source}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn const_generic_direct_range_rejects_implicit_wide_truncation() {
    for expression in [
        "u128(18446744073709551616)",
        "i128(-18446744073709551616)",
        "u128(18446744073709551617)",
        "u64(9223372036854775808)",
        "u128(1) << 64",
        "WIDE",
        "NEGATIVE",
        "wide()",
        "negative()",
    ] {
        assert_invalid_range(direct_source(expression));
    }
}

#[test]
fn const_generic_direct_range_rejects_wide_array_length_without_allocating() {
    // 2^64 的低 64 位为零，错误实现也不会分配大型数组。
    assert_invalid_range(shape_source(
        "let data: [byte; u128(18446744073709551616)] = []",
    ));
}

#[test]
fn const_generic_direct_range_rejects_wide_repeat_count_without_allocating() {
    assert_invalid_range(shape_source(
        "let data = [byte(0); u128(18446744073709551616)]",
    ));
}

#[test]
fn const_generic_direct_range_preserves_explicit_narrowing_and_wide_intermediates() {
    for (expression, expected) in [
        ("u128(1)", "1\n"),
        ("u128(9223372036854775807)", "9223372036854775807\n"),
        ("int(WIDE)", "0\n"),
        ("int(NEGATIVE)", "0\n"),
        ("WIDE + u128(1) - WIDE", "1\n"),
        ("wide() - WIDE", "0\n"),
    ] {
        let compiler = Compiler::new();
        let source = direct_source(expression);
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
            assert_eq!(
                run_stdout(&compiled, "main"),
                expected.as_bytes(),
                "{expression}"
            );
            fingerprints.push(compiled.mono_graph_fingerprint().unwrap());
        }
        assert_eq!(fingerprints[0], fingerprints[1], "{expression}");
    }
}

#[test]
fn const_generic_direct_range_shapes_accept_explicit_narrowing_on_cold_and_warm_queries() {
    let compiler = Compiler::new();
    for declaration in [
        "let data: [byte; int(u128(1) << 64)] = []",
        "let data = [byte(0); int(u128(1) << 64)]",
    ] {
        let source = shape_source(declaration);
        let mut fingerprints = Vec::new();
        for _ in 0..2 {
            let compiled = compiler.compile_to_lir(CompileRequest::single_file(
                "main.gg",
                source.clone(),
                TargetName::X86_64Linux,
            ));
            assert!(
                compiled.is_success(),
                "{declaration}: {:?}",
                compiled.diagnostics().items()
            );
            assert_eq!(run_stdout(&compiled, "main"), b"0\n", "{declaration}");
            fingerprints.push(compiled.mono_graph_fingerprint().unwrap());
        }
        assert_eq!(fingerprints[0], fingerprints[1], "{declaration}");
    }
}

#[test]
fn const_generic_direct_range_matches_early_explicit_arguments() {
    for (expression, expected) in [
        ("u128(1) << 64", None),
        ("-(i128(1) << 64)", None),
        ("int(u128(1) << 64)", Some("0\n")),
        ("u128(9223372036854775807)", Some("9223372036854775807\n")),
    ] {
        let source = direct_source(expression).replace(
            &format!("fn main() {{ println(number::[{expression}]()) }}"),
            &format!(
                "const RESULT: int = number::[{expression}]()\nfn main() {{ println(RESULT) }}"
            ),
        );
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        if let Some(expected) = expected {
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
        } else {
            assert!(!compiled.is_success(), "{expression}");
            assert!(
                compiled.diagnostics().items().iter().any(|diagnostic| {
                    diagnostic.message().contains("非负") && diagnostic.message().contains("int")
                }),
                "{expression}: {:?}",
                compiled.diagnostics().items()
            );
        }
    }
}

#[test]
fn native_constant_safety_uses_actual_wide_values() {
    for (expression, accepted) in [
        ("1 << i128(0)", true),
        ("int(u128(1) / (u128(1) << 64))", true),
        ("1 << -(i128(1) << 64)", false),
    ] {
        let source = format!(
            "#[ffi(dirty_cpu)] unsafe extern \"C\" fn work() int = {expression}\nfn main() {{}}"
        );
        // 只检查 native 体的 panic 证明，不执行任何 native 代码。
        let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert_eq!(
            compiled.is_success(),
            accepted,
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
        if !accepted {
            assert!(
                compiled.diagnostics().items().iter().any(|diagnostic| {
                    diagnostic.code() == crate::DiagnosticCode::InvalidExpression
                        && diagnostic
                            .message()
                            .contains("opaque native definition 不能包含无法消除的 panic 检查")
                }),
                "{expression}: {:?}",
                compiled.diagnostics().items()
            );
        }
    }
}
