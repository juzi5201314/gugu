//! 构造式和同名值调用的区分要从类型检查一直保留到执行。
use super::{CompileRequest, Compiler, TargetName, printing};

fn stdout(source: &str) -> Vec<u8> {
    printing::output(source, &[])
        .into_iter()
        .flat_map(|(fd, bytes)| {
            assert_eq!(fd, 1);
            bytes
        })
        .collect()
}

fn errors(source: &str) -> Vec<String> {
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    let mut messages: Vec<_> = compiled
        .diagnostics()
        .items()
        .iter()
        .map(|diagnostic| diagnostic.message().to_owned())
        .collect();
    messages.sort_unstable();
    messages
}

#[test]
fn local_callable_and_indexed_value_override_a_same_named_constructor() {
    let source = include_str!("fixtures/local_constructor_call.gg");
    assert_eq!(stdout(source), b"47:84\n42:45:43:42\n");
}

#[test]
fn non_callable_local_does_not_fall_back_to_a_constructor() {
    let source = include_str!("fixtures/local_constructor_error.gg");
    assert_eq!(errors(source), ["调用目标不是函数：bool"]);
}
