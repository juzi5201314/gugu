//! 空批量写入仍经过实际集合的动态 view 写入保护。
use super::super::{Compilation, CompileRequest, Compiler, TargetName, harness::Harness};

const SOURCE: &str = include_str!("../fixtures/scoped_batch_writes.gg");
const MAP_PANIC: &str = "map write during scoped view";
const LIST_PANIC: &str = "LinkedList 不能在 scoped view 内修改";

fn compile(target: TargetName) -> Compilation {
    let output =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", SOURCE, target));
    assert!(
        output.is_success()
            && output
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        output.diagnostics().items()
    );
    output
}

fn check_guard(entry: &str, message: &str) {
    for target in [TargetName::X86_64Linux, TargetName::Aarch64Linux] {
        let output = compile(target);
        let mut h = Harness::new(&output);
        let mut memory = vec![0; 262144];
        // 既有非空写入保护仍有效；空批量必须同样在访问实际集合时拒绝。
        for empty in [false, true] {
            h.reset_for_next_call(&mut memory);
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                h.invoke("main.gg", entry, &[u64::from(empty)], &mut memory)
            }))
            .expect_err(&format!("{target}: {entry} empty={empty}: 写入必须被拒绝"));
            let actual = panic.downcast_ref::<String>().expect("runtime panic");
            assert!(
                actual.contains(&format!("Runtime(Panic): {message}")),
                "{target}: {entry} empty={empty}: {actual}"
            );
        }
    }
}

#[test]
fn btree_map_empty_batch_is_a_scoped_write() {
    check_guard("map_write", MAP_PANIC);
}

#[test]
fn btree_set_empty_batch_is_a_scoped_write() {
    check_guard("set_write", MAP_PANIC);
}

#[test]
fn linked_list_empty_batch_is_a_scoped_write() {
    check_guard("list_write", LIST_PANIC);
}

#[test]
fn empty_batch_outside_view_and_different_collection_are_allowed() {
    for target in [TargetName::X86_64Linux, TargetName::Aarch64Linux] {
        let output = compile(target);
        let mut h = Harness::new(&output);
        assert_eq!(
            h.invoke("main.gg", "controls", &[], &mut vec![0; 262144]),
            [1],
            "{target}"
        );
    }
}
