use super::{CompileRequest, Compiler, TargetName, harness::Harness};

#[test]
fn slice_patterns_check_length_and_project_prefix_suffix_and_rest_linux() {
    check_patterns(TargetName::X86_64Linux);
}

#[test]
fn slice_patterns_check_length_and_project_prefix_suffix_and_rest_windows() {
    check_patterns(TargetName::X86_64Windows);
}

fn check_patterns(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/slice_patterns.gg"),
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
        ("case_ends", vec![0], -1i64),
        ("case_ends", vec![1], -1),
        ("case_ends", vec![2], 12),
        ("case_ends", vec![4], 14),
        ("case_exact", vec![0], 0),
        ("case_exact", vec![1], 2),
        ("case_exact", vec![3], 1),
        ("case_exact", vec![4], 2),
        ("case_suffix", vec![], 3),
        ("case_middle", vec![1], -1),
        ("case_middle", vec![4], 205),
        ("case_empty_middle", vec![], 0),
        ("case_array_rest", vec![], 223),
        ("case_suffix_bindings", vec![], 52345),
    ] {
        assert_eq!(
            harness.invoke("main.gg", entry, &arguments, &mut memory),
            [expected as u64],
            "{target}: {entry}({arguments:?})"
        );
    }
}
