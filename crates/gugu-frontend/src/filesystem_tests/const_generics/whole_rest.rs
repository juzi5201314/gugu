//! 整个符号长度数组的 rest 绑定保留值类型；切片与已知长度的行为不变。
use super::super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn check(target: TargetName, source: &str, entries: &[&str]) {
    let compiled =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", source, target));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in entries {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

fn check_symbolic(target: TargetName) {
    check(
        target,
        include_str!("../fixtures/symbolic_array_rest.gg"),
        &[
            "runtime_values",
            "borrowed_values",
            "constant_values",
            "arithmetic_values",
        ],
    );
}

#[test]
fn symbolic_array_whole_rest_preserves_value_type_on_x64() {
    check_symbolic(TargetName::X86_64Linux);
}

#[test]
fn symbolic_array_whole_rest_preserves_value_type_on_a64() {
    check_symbolic(TargetName::Aarch64Linux);
}

#[test]
fn array_whole_rest_known_and_slice_controls() {
    check(
        TargetName::X86_64Linux,
        include_str!("../fixtures/symbolic_array_rest_controls.gg"),
        &["known_array", "slice_view", "unnamed_symbolic"],
    );
}

#[test]
fn partial_rest_of_array_with_symbolic_call_length_is_rejected() {
    super::check_frontend_error(
        include_str!("../fixtures/symbolic_array_rest_arithmetic_invalid.gg"),
        "符号长度数组模式只支持无前后缀的 rest",
    );
}
