//! 已知溢出长度的小向量直接构造最终堆页，保持内联和回调契约。
use super::{CompileRequest, Compiler, Harness, TargetName};

fn compile_pack(target: TargetName) -> super::super::Compilation {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../../ci/e2e/fixtures/smallvec_pack.gg"),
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
    for entry in ["boundaries", "handles"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
    for (entry, expected) in [
        ("negative", "negative from_fn length"),
        ("inline_panic", "smallvec generator stopped"),
        ("overflow_panic", "smallvec generator stopped"),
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
fn smallvec_pack_values_x64() {
    check_pack_values(TargetName::X86_64Linux);
}

#[test]
fn smallvec_pack_values_a64() {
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
            "{target}: packed={packed}",
        );
        measured.push(harness.heap - 4096);
    }
    let [actual, sequential] = measured.as_slice() else {
        unreachable!()
    };
    eprintln!("{target}: 137 项 SmallVec 实际堆增长 {actual} 字节，逐项 push {sequential} 字节");
    assert!(
        actual * 2 < *sequential,
        "{target}: 137 项 SmallVec 实际堆增长 {actual} 字节，逐项 push {sequential} 字节"
    );
}

#[test]
fn smallvec_pack_heap_x64() {
    check_pack_heap(TargetName::X86_64Linux);
}

#[test]
fn smallvec_pack_heap_a64() {
    check_pack_heap(TargetName::Aarch64Linux);
}
