//! 执行实际 Buffered 适配器；底层 Reader 是确定性的内存脚本。
use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, put},
};

const READER: &str = include_str!("fixtures/buffered_reader.gg");

fn check(target: TargetName, cases: &str, entries: &[&str], panics: &[&str]) -> super::Compilation {
    let source = format!("{READER}\n{cases}");
    let compiled =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", source, target));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    const PROCESSOR: u64 = 131072;
    const CONTROL_POOL: u64 = 196608;
    let reset = |harness: &mut Harness<'_>, memory: &mut [u8]| {
        harness.reset_for_next_call(memory);
        // 用真实同步控制块逻辑，独立于解释器的受管堆。
        put(memory, harness.current + 16, PROCESSOR);
        put(memory, PROCESSOR + 4048, CONTROL_POOL);
    };
    for entry in entries {
        reset(&mut harness, &mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
        assert!(harness.heap < PROCESSOR as usize);
    }
    for entry in panics {
        reset(&mut harness, &mut memory);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke("main.gg", entry, &[], &mut memory);
        }))
        .expect_err("negative read limit must panic");
        let message = error.downcast_ref::<String>().expect("runtime panic");
        assert!(
            message.contains("Runtime(Panic): negative read limit"),
            "{target}: {entry}: {message}"
        );
    }
    compiled
}

#[test]
fn buffered_inherent_api_preserves_snapshots_and_zero_capacity() {
    check(
        TargetName::X86_64Linux,
        include_str!("fixtures/buffered_inherent.gg"),
        &["inherent", "zero_capacity"],
        &[],
    );
}

fn check_traits(target: TargetName) {
    check(
        target,
        include_str!("fixtures/buffered_traits.gg"),
        &[
            "compose",
            "append",
            "cancelled",
            "completed_before_cancel",
            "nested",
        ],
        &["negative_limit", "negative_cancel_limit"],
    );
}

#[test]
fn buffered_traits_compose_and_preserve_cached_reads_on_x64() {
    check_traits(TargetName::X86_64Linux);
}

#[test]
fn buffered_traits_compose_and_preserve_cached_reads_on_a64() {
    check_traits(TargetName::Aarch64Linux);
}

fn check_writer(target: TargetName) {
    let compiled = check(
        target,
        include_str!("fixtures/byte_buffer_writer.gg"),
        &["compose_writer", "copy_writer", "cancel_writer"],
        &[],
    );
    assert!(
        compiled
            .diagnostics()
            .items()
            .iter()
            .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn byte_buffer_writer_composes_on_x64() {
    check_writer(TargetName::X86_64Linux);
}

#[test]
fn byte_buffer_writer_composes_on_a64() {
    check_writer(TargetName::Aarch64Linux);
}
