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
    for entry in ["components", "native_units", "names", "native_names"] {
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

fn assert_unix_path_keys(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/unix_path_keys.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in ["os_keys", "path_keys", "lexical_keys"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn unix_path_keys_compare_native_snapshots_on_linux() {
    assert_unix_path_keys(TargetName::X86_64Linux);
}

#[test]
fn unix_path_keys_compare_native_snapshots_on_macos() {
    assert_unix_path_keys(TargetName::Aarch64Macos);
}

#[test]
fn windows_path_keys_follow_folded_utf16_and_preserve_snapshots() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/windows_path_keys.gg"),
        TargetName::X86_64Windows,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in [
        "folding",
        "distinct",
        "ordering",
        "os_snapshot",
        "path_snapshot",
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{entry}"
        );
    }
}

#[test]
fn windows_generated_paths_normalize_separators_at_native_boundary() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/windows_generated_path.gg"),
        TargetName::X86_64Windows,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    harness.invoke("main.gg", "main", &[], &mut memory);
    harness.reset_for_next_call(&mut memory);
    for (base, separator) in [
        (r"C:\工程\target\out", '/'),
        (r"\\?\C:\工程\target\out", '\\'),
        (r"\\?\UNC\server\share\out", '\\'),
    ] {
        let result = harness.text(
            super::named(&compiled, "generated_path"),
            base,
            &[],
            &mut memory,
        );
        let expected: Vec<u8> = format!("{base}{separator}generated猫😀.gg\0")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let start = result[0] as usize;
        assert_eq!(
            &memory[start..start + result[1] as usize],
            expected,
            "{base}"
        );
    }
}
