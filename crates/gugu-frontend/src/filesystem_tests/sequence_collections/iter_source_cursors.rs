//! 空源和单项源的剩余长度、查询和双向消费。
use super::{CompileRequest, Compiler, Harness, TargetName};

fn require_method(expression: &str, method: &str, ty: &str) {
    let source = format!(
        "use std.iter.{{empty, once}}\nfn main() {{ let cursor = {expression}; let result: {ty} = cursor.{method}; _ = result }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{expression}.{method}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn iter_empty_len() {
    require_method("empty::[int]()", "len()", "int");
}

#[test]
fn iter_empty_is_empty() {
    require_method("empty::[int]()", "is_empty()", "bool");
}

#[test]
fn iter_empty_get() {
    require_method("empty::[int]()", "get(0)", "Option[int]");
}

#[test]
fn iter_empty_next_back() {
    require_method("empty::[int]()", "next_back()", "Option[int]");
}

#[test]
fn iter_once_len() {
    require_method("once(1)", "len()", "int");
}

#[test]
fn iter_once_is_empty() {
    require_method("once(1)", "is_empty()", "bool");
}

#[test]
fn iter_once_get() {
    require_method("once(1)", "get(0)", "Option[int]");
}

#[test]
fn iter_once_next_back() {
    require_method("once(1)", "next_back()", "Option[int]");
}

fn check_cursors(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../../ci/e2e/fixtures/iter_source_cursors.gg"),
        target,
    ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in [
        "empty_cursor",
        "one_cursor",
        "payloads",
        "option_result_cursors",
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn iter_source_cursors_x64() {
    check_cursors(TargetName::X86_64Linux);
}

#[test]
fn iter_source_cursors_a64() {
    check_cursors(TargetName::Aarch64Linux);
}
