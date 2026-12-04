use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing};

#[test]
fn float_literals_preserve_inferred_width_after_local_assignment() {
    check_float_arithmetic(TargetName::X86_64Linux);
}

#[test]
fn float_literals_preserve_inferred_width_after_local_assignment_windows() {
    check_float_arithmetic(TargetName::X86_64Windows);
}

fn check_float_arithmetic(target: TargetName) {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/float_arithmetic.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 8192];
    let x = 1.1_f32;
    for (name, expected) in [
        ("stored", x + 1.0),
        ("annotated", x + 1.0),
        ("reversed", 1.0 + x),
        ("subtract", x - 0.1),
        ("multiply", x * 2.0),
        ("divide", x / 2.0),
    ] {
        assert_eq!(
            harness.invoke("main.gg", name, &[u64::from(x.to_bits())], &mut memory),
            [u64::from(expected.to_bits())],
            "{target}: {name}"
        );
    }
    let output: Vec<_> = printing::invoke_compiled(&compiled, "main", &[], 262144)
        .into_iter()
        .flat_map(|(_, bytes)| bytes)
        .collect();
    assert_eq!(
        output, b"2.1\n2.1\n2.1\n2.1\n2.1\n1\n2.2\n0.55\n2.1\ntrue\n",
        "{target}"
    );
}

#[test]
fn concrete_float_widths_require_explicit_conversion() {
    for expression in ["x + y", "y + x", "x + 1.0"] {
        let source = format!(
            "fn main() {{ let x: f32 = 1.1\nlet y: f64 = 1.0\nlet z: f64 = {expression}\n_ = z }}"
        );
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            &source,
            TargetName::X86_64Windows,
        ));
        assert!(!compiled.is_success(), "{expression}");
        assert!(
            compiled.diagnostics().items().iter().any(|diagnostic| {
                diagnostic.message().contains("类型不一致")
                    && diagnostic.message().contains("f32")
                    && diagnostic.message().contains("float")
            }),
            "{:?}",
            compiled.diagnostics().items()
        );
    }
}
