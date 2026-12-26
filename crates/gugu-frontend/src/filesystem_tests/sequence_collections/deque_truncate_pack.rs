//! 逆序队首截断时保留前缀、别名及旧快照，并按确定长度装页。
use super::{CompileRequest, Compiler, Harness, TargetName};

fn compile_truncate(target: TargetName) -> super::super::Compilation {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../../ci/e2e/fixtures/deque_truncate_pack.gg"),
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

fn check_truncate_values(target: TargetName) {
    let compiled = compile_truncate(target);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    for entry in ["boundary_cases", "optional_and_resize", "no_clone_alias"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn deque_truncate_pack_values_x64() {
    check_truncate_values(TargetName::X86_64Linux);
}

#[test]
fn deque_truncate_pack_values_a64() {
    check_truncate_values(TargetName::Aarch64Linux);
}

fn check_truncate_heap(target: TargetName) {
    let compiled = compile_truncate(target);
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
            "{target}: {length} 项 truncate 新增堆 {actual} 字节，已知长度直接构造 {direct} 字节，准备阶段 {setup} 字节"
        );
        measurements.push((length, actual, direct));
    }
    // 直接构造还包含新 Deque 的状态；允许少量固定游标/清理开销，
    // 但不允许随页数增长的逐批追加中间末端路径。
    for (length, actual, direct) in measurements {
        assert!(
            actual <= direct + 256,
            "{target}: {length} 项 truncate 新增堆 {actual} 字节，已知长度直接构造 {direct} 字节"
        );
    }
}

#[test]
fn deque_truncate_pack_heap_x64() {
    check_truncate_heap(TargetName::X86_64Linux);
}

#[test]
fn deque_truncate_pack_heap_a64() {
    check_truncate_heap(TargetName::Aarch64Linux);
}
