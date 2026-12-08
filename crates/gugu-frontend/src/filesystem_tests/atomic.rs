use super::harness::{Harness, put, word};
use super::{CompileRequest, Compiler, TargetName};

#[test]
fn atomic_scalar_widths_preserve_values_and_share_storage_x64() {
    atomic_scalar_widths_preserve_values_and_share_storage(TargetName::X86_64Linux);
}

#[test]
fn atomic_scalar_widths_preserve_values_and_share_storage_windows() {
    atomic_scalar_widths_preserve_values_and_share_storage(TargetName::X86_64Windows);
}

#[test]
fn atomic_scalar_widths_preserve_values_and_share_storage_a64() {
    atomic_scalar_widths_preserve_values_and_share_storage(TargetName::Aarch64Macos);
}

fn atomic_scalar_widths_preserve_values_and_share_storage(target: TargetName) {
    let output =
        Compiler::shared()
            .for_interpreter(&[])
            .compile_to_lir(CompileRequest::single_file(
                "main.gg",
                include_str!("fixtures/atomic.gg"),
                target,
            ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    harness.current = 128;
    harness.heap = 65536;
    let mut memory = vec![0; 131072];
    put(&mut memory, 144, 512);
    put(&mut memory, 512 + 4064, 8192);
    put(&mut memory, 512 + 4048, 32768);
    put(&mut memory, 512 + 4056, 65536);
    put(&mut memory, 512 + 3840, 65536);
    put(&mut memory, 8192, 256);
    for (entry, expected) in [
        ("signed", 49),
        ("narrow", 6),
        ("wide", 23),
        ("initialized", 13),
    ] {
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [expected],
            "{target:?}: {entry}"
        );
    }
    let table = word(&memory, 512 + 4064);
    assert_eq!(word(&memory, table + 8), 1, "静态 Atomic 只登记一个根");
    let block = word(&memory, table + 16);
    assert!(harness.globals.values().any(|&address| address == block));
    assert_eq!(word(&memory, block), 1, "静态初始化完成后发布根槽");
    assert_eq!(word(&memory, word(&memory, block + 8)), 13);
    assert_eq!(harness.invoke("main.gg", "dynamic", &[1], &mut memory), [5]);
    let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "dynamic", &[2], &mut memory);
    }));
    let error = error.expect_err("动态非法 load 内存序必须 panic");
    assert!(
        error
            .downcast_ref::<String>()
            .is_some_and(|message| message.contains("原子 load 的内存序无效"))
    );
}

#[test]
fn atomic_rejects_gc_values_and_known_invalid_orderings() {
    for (expression, expected) in [
        ("Atomic::new(\"text\")", "原子值只能是 bool 或整数"),
        ("make(\"text\")", "原子值只能是 bool 或整数"),
        ("Atomic::new(1.0)", "float 不满足 trait Eq"),
        (
            "Atomic::new(1).load(Ordering::Release)",
            "原子操作的内存序组合无效",
        ),
        (
            "Atomic::new(1).store(2, Ordering::Acquire)",
            "原子操作的内存序组合无效",
        ),
        (
            "Atomic::new(1).compare_exchange(1, 2, Ordering::Release, Ordering::Acquire)",
            "原子操作的内存序组合无效",
        ),
        (
            "Atomic::new(1).compare_exchange(1, 2, Ordering::SeqCst, Ordering::Release)",
            "原子操作的内存序组合无效",
        ),
        ("fence(Ordering::Relaxed)", "原子 fence 不能使用 Relaxed"),
    ] {
        let source = format!(
            "use std.sync.{{Atomic, Ordering, fence}}\nfn make[T: Eq](value: T) Atomic[T] = Atomic::new(value)\nfn main() {{ _ = {expression} }}"
        );
        let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            &source,
            TargetName::X86_64Linux,
        ));
        assert!(!output.is_success(), "非法原子操作被接受：{expression}");
        assert!(
            output
                .diagnostics()
                .items()
                .iter()
                .any(|diagnostic| diagnostic.message().contains(expected)),
            "{:?}",
            output.diagnostics().items()
        );
    }
}
