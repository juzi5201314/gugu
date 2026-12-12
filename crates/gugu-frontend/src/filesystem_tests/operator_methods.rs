use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing};

#[test]
fn builtin_operator_methods_preserve_places_and_runtime_checks() {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/operator_methods.gg"),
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
    assert_eq!(output, b"19:18\n11\n7:3:12\n20:21\n0.75\ngugu\n4\n");

    for kind in 0..8 {
        let expected = [4, 1, 272, 1][kind % 4];
        let mut harness = Harness::new(&compiled);
        let mut memory = vec![0; 8192];
        assert_eq!(
            harness.invoke("main.gg", "checked", &[17, 4, kind as u64], &mut memory),
            [expected]
        );
        let invalid = if kind % 4 < 2 { 0 } else { u64::MAX };
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke(
                "main.gg",
                "checked",
                &[17, invalid, kind as u64],
                &mut memory,
            )
        }))
        .expect_err("除零或负移位必须走语言 panic");
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("");
        assert!(message.contains("Runtime(Panic)"), "{kind}: {message}");
    }
}
