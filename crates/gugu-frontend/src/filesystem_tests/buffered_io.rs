//! 执行实际 Buffered 适配器；底层 Reader 是确定性的内存脚本。
use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, put},
};

const READER: &str = include_str!("fixtures/buffered_reader.gg");

fn check(target: TargetName, cases: &str, entries: &[&str], panics: &[&str]) -> super::Compilation {
    let source = format!("{READER}\n{cases}");
    let panics: Vec<_> = panics
        .iter()
        .map(|&entry| (entry, "negative read limit"))
        .collect();
    check_source(target, &source, entries, &panics)
}

fn check_source(
    target: TargetName,
    source: &str,
    entries: &[&str],
    panics: &[(&str, &str)],
) -> super::Compilation {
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
    for &(entry, expected) in panics {
        reset(&mut harness, &mut memory);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke("main.gg", entry, &[], &mut memory);
        }))
        .expect_err("operation must panic");
        let message = error.downcast_ref::<String>().expect("runtime panic");
        assert!(
            message.contains(&format!("Runtime(Panic): {expected}")),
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

fn check_bytes_reader_api(body: &str) {
    let source = format!("use std.io.{{BytesReader, BufRead}}\nuse std.text.{{Bytes}}\n{body}");
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn bytes_reader_constructor_and_position_are_public() {
    check_bytes_reader_api(
        "fn main() { let reader = BytesReader::new(Bytes::new()); _ = reader.position() }",
    );
}

#[test]
fn bytes_reader_implements_read() {
    check_bytes_reader_api(
        "fn accept[R: Read](reader: &R) { let output: [byte; 2] = [0; 2]; _ = reader.read(&output) }\nfn main() { let reader = BytesReader::new(Bytes::new()); accept(&reader) }",
    );
}

#[test]
fn bytes_reader_implements_buf_read() {
    check_bytes_reader_api(
        "fn accept[R: BufRead](reader: &R) { _ = reader.fill(); reader.consume(0) }\nfn main() { let reader = BytesReader::new(Bytes::new()); accept(&reader) }",
    );
}

fn check_bytes_reader(target: TargetName) {
    let compiled = check_source(
        target,
        include_str!("../../../../ci/e2e/fixtures/bytes_reader.gg"),
        &["raw_and_snapshots", "combinations", "cancellation"],
        &[
            ("negative_limit", "negative read limit"),
            ("negative_cancel_limit", "negative read limit"),
            ("negative_consume", "consume out of range"),
            ("excess_consume", "consume out of range"),
        ],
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
fn bytes_reader_values_x64() {
    check_bytes_reader(TargetName::X86_64Linux);
}

#[test]
fn bytes_reader_values_a64() {
    check_bytes_reader(TargetName::Aarch64Linux);
}

#[test]
fn bytes_reader_default_is_public() {
    check_bytes_reader_api(
        "fn main() { let reader: BytesReader = BytesReader::default(); _ = reader.position() }",
    );
}

#[test]
fn bytes_reader_implements_default() {
    check_bytes_reader_api(
        "use std.mem.{take}\nfn fresh[T: Default]() T = T::default()\nfn main() { let reader = fresh::[BytesReader](); let slots: [BytesReader; 2] = Default::default(); _ = take(&reader); _ = slots }",
    );
}

#[test]
fn bytes_reader_clone_is_public() {
    check_bytes_reader_api(
        "fn main() { let reader = BytesReader::new(Bytes::new()); let copied: BytesReader = reader.clone(); _ = copied.position() }",
    );
}

#[test]
fn bytes_reader_implements_clone() {
    check_bytes_reader_api(
        "fn duplicate[T: Clone](value: &T) T = value.clone()\nfn main() { let reader = BytesReader::new(Bytes::new()); let copied: BytesReader = duplicate(&reader); _ = copied }",
    );
}

fn check_bytes_reader_value_traits(target: TargetName) {
    let compiled = check_source(
        target,
        include_str!("../../../../ci/e2e/fixtures/bytes_reader_value_traits.gg"),
        &["defaults_and_take", "clone_cursor", "aggregate_clone"],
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
fn bytes_reader_value_traits_x64() {
    check_bytes_reader_value_traits(TargetName::X86_64Linux);
}

#[test]
fn bytes_reader_value_traits_a64() {
    check_bytes_reader_value_traits(TargetName::Aarch64Linux);
}
