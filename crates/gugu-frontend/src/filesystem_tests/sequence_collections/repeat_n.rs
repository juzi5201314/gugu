//! 有限重复源的普通传值、剩余区间与惰性消费。
use super::{CompileRequest, Compiler, Harness, TargetName};

fn require_body(body: &str) {
    let source = format!(
        "use std.iter.{{RepeatN, repeat_n}}\nstruct Plain {{ value: int }}\nfn main() {{ {body} }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{body}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn repeat_n_infers_plain_payload() {
    require_body("let cursor: RepeatN[Plain] = repeat_n(Plain { value: 7 }, 3); _ = cursor");
}

#[test]
fn repeat_n_len() {
    require_body("let result: int = repeat_n(7, 3).len(); _ = result");
}

#[test]
fn repeat_n_is_empty() {
    require_body("let result: bool = repeat_n(7, 3).is_empty(); _ = result");
}

#[test]
fn repeat_n_get() {
    require_body("let result: Option[int] = repeat_n(7, 3).get(1); _ = result");
}

#[test]
fn repeat_n_next() {
    require_body(
        "let cursor = repeat_n(7, 3); let result: Option[int] = cursor.next(); _ = result",
    );
}

#[test]
fn repeat_n_next_back() {
    require_body(
        "let cursor = repeat_n(7, 3); let result: Option[int] = cursor.next_back(); _ = result",
    );
}

#[test]
fn repeat_n_into_iter() {
    require_body(
        "let cursor: RepeatN[Plain] = repeat_n(Plain { value: 7 }, 3).into_iter(); for item in cursor { _ = item.value }",
    );
}

#[test]
fn repeat_n_adapters() {
    require_body(
        "let values: Vec[int] = repeat_n(7, 3).map(fn(value: int) int = value + 1).take(2).collect(); _ = values",
    );
}

fn check_repeat_n(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../../ci/e2e/fixtures/repeat_n.gg"),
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
    for entry in ["cursor", "payloads", "adapters", "boundaries"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
    for entry in ["negative", "minimum"] {
        harness.reset_for_next_call(&mut memory);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke("main.gg", entry, &[], &mut memory);
        }))
        .expect_err("negative count must panic during construction");
        let message = error.downcast_ref::<String>().expect("运行时 panic 诊断");
        assert!(
            message.contains("Runtime(Panic)"),
            "{target}: {entry}: {message}"
        );
        assert!(
            message.contains("negative repeat count"),
            "{target}: {entry}: {message}"
        );
    }
}

#[test]
fn repeat_n_x64() {
    check_repeat_n(TargetName::X86_64Linux);
}

#[test]
fn repeat_n_a64() {
    check_repeat_n(TargetName::Aarch64Linux);
}
