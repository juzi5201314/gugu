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

fn check_iteration_output(target: TargetName, source: &str, expected: &[u8]) -> crate::Compilation {
    let compiled =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", source, target));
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
    assert_eq!(actual, expected, "{target}");
    compiled
}

fn check_sequence_order(target: TargetName) {
    let compiled = check_iteration_output(
        target,
        include_str!("fixtures/sequence_order.gg"),
        b"1:4:3\n3:20:3\nbcd:3\nab:wxyz\nxy:abcd\n101:50\n10:21:50\n102:50\n2:2\n",
    );
    // 终点将起点改成合法的 3；检查仍须拒绝原有的越界或 UTF-8 非边界起点。
    for (start, is_text) in [(5, 0), (1, 1)] {
        let mut harness = Harness::new(&compiled);
        let mut memory = vec![0; 65536];
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke("main.gg", "checked_slice", &[start, is_text], &mut memory)
        }))
        .expect_err("不得用求值终点之后的新值绕过边界检查");
        let message = error.downcast_ref::<String>().expect("运行时 panic 诊断");
        assert!(
            message.contains("Runtime(Panic): runtime check failed"),
            "{message}"
        );
    }
}

#[test]
fn array_iteration_saves_the_row_indices_but_reads_each_element_in_turn() {
    for target in [TargetName::X86_64Linux, TargetName::Aarch64Linux] {
        check_iteration_output(
            target,
            include_str!("fixtures/for_selected_row.gg"),
            b"129:119:59:42:11\n",
        );
    }
}

#[test]
fn control_headers_keep_indices_and_slices_before_the_body() {
    check_iteration_output(
        TargetName::X86_64Linux,
        include_str!("fixtures/control_header_index.gg"),
        "prefix\nsuffix\n1:50\n4\nrecord\nnested\n茶\n".as_bytes(),
    );
}

#[test]
fn nested_record_construction_does_not_consume_the_control_body() {
    use crate::lir::body::{CallTarget, RuntimeCall};

    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/control_header_records.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    harness.machine_hook = Some(super::printing::capture);
    // 只有默认臂，按 select_commit 的约定立即选中它，不需要调度器。
    harness.call_hook = Some(|_, target, args, _| match target {
        CallTarget::Runtime(RuntimeCall::SelectCommit {
            cases: 0,
            has_default: true,
        }) => {
            assert_eq!(&args[1..], &[0, 1]);
            Some(vec![1_000_000, 0])
        }
        _ => None,
    });
    harness.invoke("main.gg", "main", &[], &mut vec![0; 262144]);
    let actual: Vec<_> = harness
        .calls
        .into_iter()
        .flat_map(|(fd, bytes)| {
            assert_eq!(fd, 1);
            bytes.into_iter().map(|b| b as u8)
        })
        .collect();
    assert_eq!(actual, b"4\nmatch\nguard\nselect\nformat\nend\n");
}

#[test]
fn attributes_preserve_continuations_inside_parentheses_and_brackets() {
    check_iteration_output(
        TargetName::X86_64Linux,
        include_str!("fixtures/attribute_continuations.gg"),
        b"42:43:44:45:46:47:48\n",
    );
}

#[test]
fn index_and_slice_bounds_accept_control_expressions_and_generated_source() {
    check_iteration_output(
        TargetName::X86_64Linux,
        include_str!("fixtures/index_expressions.gg"),
        "33:27\n2:27:33\nok\nA茶:🍵\n44\n".as_bytes(),
    );
}

#[test]
fn ranges_slices_and_iteration_capture_inputs_on_x64() {
    check_sequence_order(TargetName::X86_64Linux);
}

#[test]
fn ranges_slices_and_iteration_capture_inputs_on_a64() {
    check_sequence_order(TargetName::Aarch64Macos);
}

fn check_loop_string_assignments(target: TargetName) {
    check_iteration_output(
        target,
        include_str!("fixtures/loop_string_assignment.gg"),
        b"-a-b\na-b\nx-x\na,b\nab\n",
    );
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
