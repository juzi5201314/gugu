use super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn check_for_continue(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/for_continue.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    for (entry, argument, expected) in [
        ("range_count", 5, 5),
        ("range_count", 0, 0),
        ("range_skip", 5, 4),
        ("array_skip", 2, 8),
        ("slice_case", 2, 8),
        ("nested", 3, 44),
        ("range_cleanup", 5, 55),
        ("array_cleanup", 2, 40),
        ("while_continue", 5, 4),
        ("range_break", 5, 2),
    ] {
        assert_eq!(
            harness.invoke("main.gg", entry, &[argument], &mut memory),
            [expected],
            "{target:?}: {entry}({argument})"
        );
    }
}

#[test]
fn for_continue_advances_and_cleans_up_on_x64() {
    check_for_continue(TargetName::X86_64Linux);
}

#[test]
fn for_continue_advances_and_cleans_up_on_a64() {
    check_for_continue(TargetName::Aarch64Macos);
}

fn check_range_values(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/range_values.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    for (entry, arguments, expected) in [
        ("bound_range", &[7][..], 18),
        ("bound_range", &[3][..], 0),
        ("bound_range", &[0][..], 0),
        ("returned_range", &[7][..], 105),
        ("borrowed_range", &[4][..], 4),
        ("literal_range_snapshot", &[4][..], 4),
        ("literal_endpoint_order", &[][..], 6),
        ("boundary_ranges", &[][..], 3),
    ] {
        assert_eq!(
            harness.invoke("main.gg", entry, arguments, &mut memory),
            [expected],
            "{target:?}: {entry}"
        );
    }
}

#[test]
fn range_values_preserve_bounds_and_evaluate_once_on_x64() {
    check_range_values(TargetName::X86_64Linux);
}

#[test]
fn range_values_preserve_bounds_and_evaluate_once_on_a64() {
    check_range_values(TargetName::Aarch64Macos);
}

fn check_loop_string_assignments(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/loop_string_assignment.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let actual: Vec<_> = super::printing::invoke_compiled(&compiled, "main", &[], 262144)
        .into_iter()
        .flat_map(|(fd, bytes)| {
            assert_eq!(fd, 1);
            bytes
        })
        .collect();
    assert_eq!(actual, b"-a-b\na-b\nx-x\na,b\nab\n", "{target}");
}

#[test]
fn loop_branches_preserve_string_assignments_on_linux() {
    check_loop_string_assignments(TargetName::X86_64Linux);
}

#[test]
fn loop_branches_preserve_string_assignments_on_windows() {
    check_loop_string_assignments(TargetName::X86_64Windows);
}

#[test]
fn loop_branches_preserve_string_assignments_on_a64() {
    check_loop_string_assignments(TargetName::Aarch64Macos);
}
