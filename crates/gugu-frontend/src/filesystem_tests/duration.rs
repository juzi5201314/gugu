use super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn check_duration_values(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/duration.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    for entry in ["units", "ordered", "arithmetic", "scaling"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{entry}"
        );
    }
}

#[test]
fn duration_is_a_normalized_value_on_x64() {
    check_duration_values(TargetName::X86_64Linux);
}

#[test]
fn duration_is_a_normalized_value_on_a64() {
    check_duration_values(TargetName::Aarch64Linux);
}
