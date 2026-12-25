use super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn compile_os_units_batch(target: TargetName) -> super::Compilation {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/os_units_batch.gg"),
        target,
    ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| { diagnostic.severity() != crate::Severity::Warning }),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    compiled
}

fn check_os_unit_boundaries(target: TargetName) {
    let compiled = compile_os_units_batch(target);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    assert_eq!(
        harness.invoke("main.gg", "unit_boundaries", &[], &mut memory),
        [1],
        "{target}"
    );
}

#[test]
fn os_units_batch_boundaries_windows() {
    check_os_unit_boundaries(TargetName::X86_64Windows);
}

#[test]
fn os_units_batch_boundaries_linux() {
    check_os_unit_boundaries(TargetName::X86_64Linux);
}

#[test]
fn os_units_batch_boundaries_macos() {
    check_os_unit_boundaries(TargetName::Aarch64Macos);
}

#[test]
fn os_units_batch_windows_reduces_heap_growth() {
    let compiled = compile_os_units_batch(TargetName::X86_64Windows);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    let text = format!("{}É中😀", "a".repeat(29)).repeat(8);
    let mut measured = Vec::new();
    for entry in ["actual_units", "sequential_units"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.text(super::named(&compiled, entry), &text, &[], &mut memory),
            [1],
            "{entry}"
        );
        measured.push(harness.heap - 4096);
    }
    let [actual, sequential] = measured.as_slice() else {
        unreachable!()
    };
    eprintln!("264 个混合 UTF-16 码元：实际堆增长 {actual} 字节，逐个 push {sequential} 字节");
    assert!(
        actual * 2 < *sequential,
        "264 个混合 UTF-16 码元：实际堆增长 {actual} 字节，逐个 push {sequential} 字节"
    );
}

fn check_path_value_trait(ty: &str, interface: &str, expression: &str) {
    let source = format!(
        "use std.path.{{Path, OsString}}\nfn require[T: {interface}](value: &T) {{}}\n\
         fn main() {{ let value: {ty} = {expression}; require(&value) }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{ty}: {interface}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn path_value_traits_path_default() {
    check_path_value_trait("Path", "Default", "Path::from_string(\"x\")");
}

#[test]
fn path_value_traits_path_clone() {
    check_path_value_trait("Path", "Clone", "Path::from_string(\"x\")");
}

#[test]
fn path_value_traits_os_string_default() {
    check_path_value_trait("OsString", "Default", "Path::from_string(\"x\").as_os()");
}

#[test]
fn path_value_traits_os_string_clone() {
    check_path_value_trait("OsString", "Clone", "Path::from_string(\"x\").as_os()");
}

fn check_path_value_traits(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/path_value_traits.gg"),
        target,
    ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| { diagnostic.severity() != crate::Severity::Warning }),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in ["default_values", "clone_values", "native_encoding"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn path_value_traits_linux_x64() {
    check_path_value_traits(TargetName::X86_64Linux);
}

#[test]
fn path_value_traits_linux_a64() {
    check_path_value_traits(TargetName::Aarch64Linux);
}

#[test]
fn path_value_traits_macos() {
    check_path_value_traits(TargetName::Aarch64Macos);
}

#[test]
fn path_value_traits_windows() {
    check_path_value_traits(TargetName::X86_64Windows);
}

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
