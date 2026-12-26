//! 逻辑空位集的显式克隆不复制历史空字，保留集合身份与快照。
use super::{CompileRequest, Compiler, Harness, TargetName};

fn compile_clone(target: TargetName) -> super::super::Compilation {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../../ci/e2e/fixtures/bitset_clone_empty_pack.gg"),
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

fn check_values(target: TargetName) {
    let compiled = compile_clone(target);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    assert_eq!(
        harness.invoke("main.gg", "snapshot_clone", &[], &mut memory),
        [1],
        "{target}"
    );
}

#[test]
fn bitset_clone_empty_values_x64() {
    check_values(TargetName::X86_64Linux);
}

#[test]
fn bitset_clone_empty_values_a64() {
    check_values(TargetName::Aarch64Linux);
}

fn check_heap(target: TargetName) {
    let compiled = compile_clone(target);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 2 * 1024 * 1024];
    let mut measurements = Vec::new();
    for key in [4096, 16384] {
        let mut measured = Vec::new();
        for mode in [0, 1, 2] {
            harness.reset_for_next_call(&mut memory);
            assert_eq!(
                harness.invoke("main.gg", "allocation_case", &[mode, key], &mut memory),
                [1],
                "{target}: key={key} mode={mode}"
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
            "{target}: 曾有键 {key}，clone 新增堆 {actual} 字节，直接构造空位集 {direct} 字节，准备阶段 {setup} 字节"
        );
        measurements.push((key, actual, direct));
    }
    // 允许固定调用开销，但不允许复制历史高键留下的空页。
    for (key, actual, direct) in measurements {
        assert!(
            actual <= direct + 256,
            "{target}: 曾有键 {key}，clone 新增堆 {actual} 字节，直接构造空位集 {direct} 字节"
        );
    }
}

#[test]
fn bitset_clone_empty_heap_x64() {
    check_heap(TargetName::X86_64Linux);
}

#[test]
fn bitset_clone_empty_heap_a64() {
    check_heap(TargetName::Aarch64Linux);
}
