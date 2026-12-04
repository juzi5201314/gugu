use super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn assert_path_collections(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/path_collections.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in ["components", "native_units"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn path_collections_preserve_native_units_and_empty_components_linux() {
    assert_path_collections(TargetName::X86_64Linux);
}

#[test]
fn path_collections_preserve_native_units_and_empty_components_windows() {
    assert_path_collections(TargetName::X86_64Windows);
}

#[test]
fn path_collections_preserve_native_units_and_empty_components_macos() {
    assert_path_collections(TargetName::Aarch64Macos);
}
