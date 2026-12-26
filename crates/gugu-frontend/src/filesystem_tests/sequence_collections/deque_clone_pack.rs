//! 已知长度的 Deque 克隆按最终页构造，保留快照与元素 Clone 的语义。
use super::{CompileRequest, Compiler, Harness, TargetName};

fn compile_clone(target: TargetName) -> super::super::Compilation {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../../ci/e2e/fixtures/deque_clone_pack.gg"),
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

fn check_clone_values(target: TargetName) {
    let compiled = compile_clone(target);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    for entry in ["snapshot_clone", "optional_pages"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
    harness.reset_for_next_call(&mut memory);
    let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "callback_panic", &[], &mut memory);
    }))
    .expect_err("元素 clone 的 panic 必须传播");
    let message = error.downcast_ref::<String>().expect("运行时 panic 诊断");
    assert!(
        message.contains("Runtime(Panic): clone stopped at 64"),
        "{target}: {message}"
    );
}

#[test]
fn deque_clone_pack_values_x64() {
    check_clone_values(TargetName::X86_64Linux);
}

#[test]
fn deque_clone_pack_values_a64() {
    check_clone_values(TargetName::Aarch64Linux);
}

fn check_clone_heap(target: TargetName) {
    let compiled = compile_clone(target);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    let mut measurements = Vec::new();
    for length in [137, 257] {
        let mut measured = Vec::new();
        for mode in [0, 1, 2] {
            harness.reset_for_next_call(&mut memory);
            assert_eq!(
                harness.invoke("main.gg", "allocation_case", &[mode, length], &mut memory),
                [1],
                "{target}: length={length} mode={mode}"
            );
            measured.push(harness.heap - 4096);
        }
        let [actual, direct, setup] = measured.as_slice() else {
            unreachable!()
        };
        let actual = actual - setup;
        let direct = direct - setup;
        assert!(direct > 0 && actual > 0);
        eprintln!(
            "{target}: {length} 项 clone 新增堆 {actual} 字节，已知长度直接构造 {direct} 字节，准备阶段 {setup} 字节"
        );
        measurements.push((length, actual, direct));
    }
    // 允许少量固定游标/闭包开销，不允许随页数增长的中间末端路径。
    for (length, actual, direct) in measurements {
        assert!(
            actual <= direct + 256,
            "{target}: {length} 项 clone 新增堆 {actual} 字节，已知长度直接构造 {direct} 字节"
        );
    }
}

#[test]
fn deque_clone_pack_heap_x64() {
    check_clone_heap(TargetName::X86_64Linux);
}

#[test]
fn deque_clone_pack_heap_a64() {
    check_clone_heap(TargetName::Aarch64Linux);
}
