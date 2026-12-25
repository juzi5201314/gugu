//! 已知长度的生成器构造按页保存元素，而不是反复重建末端路径。
use super::{CompileRequest, Compiler, Harness, TargetName};

fn compile_pack(target: TargetName) -> super::super::Compilation {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../../ci/e2e/fixtures/vec_pack.gg"),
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
    compiled
}

fn check_pack_values(target: TargetName) {
    let compiled = compile_pack(target);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    for entry in ["boundaries", "handles", "deque_values"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
    for (entry, expected) in [
        ("negative", "negative from_fn length"),
        ("callback_panic", "generator stopped at 64"),
    ] {
        harness.reset_for_next_call(&mut memory);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke("main.gg", entry, &[], &mut memory)
        }))
        .expect_err("生成器非法操作必须 panic");
        let message = error.downcast_ref::<String>().expect("运行时 panic 诊断");
        assert!(
            message.contains("Runtime(Panic)"),
            "{target}: {entry}: {message}"
        );
        assert!(message.contains(expected), "{target}: {entry}: {message}");
    }
}

#[test]
fn vec_pack_values_x64() {
    check_pack_values(TargetName::X86_64Linux);
}

#[test]
fn vec_pack_values_a64() {
    check_pack_values(TargetName::Aarch64Linux);
}

fn check_pack_heap(target: TargetName) {
    let compiled = compile_pack(target);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    let mut measured = Vec::new();
    for packed in [1, 0] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", "allocation_case", &[packed], &mut memory),
            [1],
            "{target}: packed={packed}"
        );
        measured.push(harness.heap - 4096);
    }
    let [actual, sequential] = measured.as_slice() else {
        unreachable!()
    };
    eprintln!("{target}: 137 项实际堆增长 {actual} 字节，逐项 push {sequential} 字节");
    assert!(
        actual * 2 < *sequential,
        "{target}: 137 项实际堆增长 {actual} 字节，逐项 push {sequential} 字节"
    );
}

#[test]
fn vec_pack_heap_x64() {
    check_pack_heap(TargetName::X86_64Linux);
}

#[test]
fn vec_pack_heap_a64() {
    check_pack_heap(TargetName::Aarch64Linux);
}
