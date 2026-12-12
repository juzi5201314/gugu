use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing};

#[test]
fn assignment_preserves_place_and_old_value_across_rhs_mutations() {
    let output: Vec<_> = printing::output(include_str!("fixtures/assignment_places.gg"), &[])
        .into_iter()
        .flat_map(|(_, bytes)| bytes)
        .collect();
    assert_eq!(
        output,
        b"4\n23:30:1\n3:30:1\n24:15:15\n33:60:60\n19:18:18\n10:8:1\n14:12\n55:12\n12:4\n"
    );
}

#[test]
fn builtin_operator_methods_preserve_places_and_runtime_checks() {
    check_operators(
        include_str!("fixtures/operator_methods.gg"),
        b"19:18\n11\n7:3:12\n20:21\n0.75\ngugu\n4\n",
    );
}

#[test]
fn compound_assignments_check_evaluated_rhs_after_indexing() {
    let compiled = check_operators(
        include_str!("fixtures/compound_checks.gg"),
        b"4\n1\n272\n1\n4\n1\n272\n1\n4\n",
    );
    // 下标越界必须先于带有不同 panic 消息的右操作数。
    assert_runtime_check(&compiled, 8, 1);
    assert_runtime_check(&compiled, 9, 0);
}

fn check_operators(source: &str, expected_output: &[u8]) -> crate::Compilation {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let output: Vec<_> = printing::invoke_compiled(&compiled, "main", &[], 262144)
        .into_iter()
        .flat_map(|(_, bytes)| bytes)
        .collect();
    assert_eq!(output, expected_output);

    for kind in 0..8 {
        let expected = [4, 1, 272, 1][kind % 4];
        let mut harness = Harness::new(&compiled);
        let mut memory = vec![0; 8192];
        assert_eq!(
            harness.invoke("main.gg", "checked", &[17, 4, kind as u64], &mut memory),
            [expected]
        );
        let invalid = if kind % 4 < 2 { 0 } else { u64::MAX };
        assert_runtime_check(&compiled, kind as u64, invalid);
    }
    compiled
}

fn assert_runtime_check(compiled: &crate::Compilation, kind: u64, amount: u64) {
    let mut harness = Harness::new(compiled);
    let mut memory = vec![0; 65536];
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "checked", &[17, amount, kind], &mut memory)
    }))
    .expect_err("除零、负移位或越界必须走语言 panic");
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(
        message.contains("Runtime(Panic): runtime check failed"),
        "{kind}: {message}"
    );
}
