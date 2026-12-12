use super::harness::{Harness, put, word};
use super::{CompileRequest, Compiler, TargetName};
use crate::lir::body::{CallTarget, RuntimeCall};

const SCHEDULER: &str = "std/runtime/scheduler.gg";
const MAIN: u64 = 128;
const CHILD: u64 = 256;
const MAIN_COLD: u64 = 512;
const CHILD_COLD: u64 = 1536;
const PROCESSOR: u64 = 4096;
const ROOTS: u64 = 8192;

fn calls(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    match target {
        CallTarget::Runtime(RuntimeCall::CoroutineLocal) => {
            Some(harness.invoke(SCHEDULER, "coroutine_local", args, memory))
        }
        CallTarget::Instance(key)
            if harness.names.get(key) == Some(&("std/runtime/heap.gg", "gc_alloc_slow")) =>
        {
            assert_eq!(args[3], 2, "协程局部值分配在受管堆中");
            let address = harness.allocate(memory, args[1] as usize);
            harness.gc_objects.insert(address, args[1] as usize);
            Some(vec![address])
        }
        _ => None,
    }
}

fn setup() -> (Harness<'static>, Vec<u8>) {
    static OUTPUT: std::sync::OnceLock<crate::Compilation> = std::sync::OnceLock::new();
    let output = OUTPUT.get_or_init(|| {
        Compiler::shared()
            .for_interpreter(&[])
            .compile_to_lir(CompileRequest::single_file(
                "main.gg",
                include_str!("fixtures/coroutine_locals.gg"),
                TargetName::X86_64Linux,
            ))
    });
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(output);
    harness.call_hook = Some(calls);
    harness.heap = 32768;
    let mut memory = vec![0; 65536];
    for (address, value) in [
        (MAIN + 16, PROCESSOR),
        (MAIN + 48, MAIN_COLD),
        (CHILD + 16, PROCESSOR),
        (CHILD + 48, CHILD_COLD),
        (PROCESSOR + 4000, 12288),
        (PROCESSOR + 4032, 2),
        (PROCESSOR + 4048, 16384),
        (PROCESSOR + 4056, 24576),
        (PROCESSOR + 3840, 24576),
        (PROCESSOR + 4064, ROOTS),
        (12288, 12304),
        (12288 + 8, CHILD),
        (12304 + 8, MAIN),
        (ROOTS, 16),
    ] {
        put(&mut memory, address, value);
    }
    (harness, memory)
}

#[test]
fn coroutine_local_initialization_and_writes_follow_the_current_coroutine() {
    let (mut harness, mut memory) = setup();
    assert_eq!(harness.invoke("main.gg", "read", &[], &mut memory), [1]);
    harness.invoke("main.gg", "write", &[99], &mut memory);
    harness.current = CHILD;
    assert_eq!(harness.invoke("main.gg", "read", &[], &mut memory), [1]);
    harness.invoke("main.gg", "write", &[7], &mut memory);
    assert_eq!(harness.invoke("main.gg", "read", &[], &mut memory), [7]);
    assert_eq!(harness.invoke("main.gg", "second", &[], &mut memory), [2]);
    harness.current = MAIN;
    assert_eq!(harness.invoke("main.gg", "read", &[], &mut memory), [99]);
    assert_eq!(harness.invoke("main.gg", "second", &[], &mut memory), [2]);
    assert_eq!(
        harness.invoke("main.gg", "initializations", &[], &mut memory),
        [2]
    );
    assert_eq!(word(&memory, ROOTS + 8), 4);
    for (hot, cold, remaining) in [(CHILD, CHILD_COLD, 2), (MAIN, MAIN_COLD, 0)] {
        harness.invoke(SCHEDULER, "finish_hot", &[hot, 0, 0], &mut memory);
        assert_eq!(word(&memory, cold + 400), 0);
        assert_eq!(word(&memory, ROOTS + 8), remaining);
    }
    assert!(harness.allocations.is_empty(), "局部值不占用原生分配账目");
}

#[test]
fn coroutine_float_result_uses_the_mailbox_bits_without_publishing_a_root() {
    let (mut harness, mut memory) = setup();
    let mailbox = 2816;
    let bits = 0x7ff8_0000_0000_0123;
    put(&mut memory, PROCESSOR + 4080, mailbox);
    put(&mut memory, mailbox + 24, bits);
    put(
        &mut memory,
        CHILD_COLD + 504,
        crate::runtime::COROUTINE_RESULT_FLOAT << 3,
    );
    harness.invoke(SCHEDULER, "finish_hot", &[CHILD, 42, 0], &mut memory);
    assert_eq!(word(&memory, CHILD_COLD + 376), bits);
    assert_eq!(word(&memory, CHILD_COLD + 504), 0);
    assert_eq!(word(&memory, ROOTS + 8), 0);
    put(&mut memory, 3072, 8);
    harness.invoke(SCHEDULER, "take_result", &[CHILD, 3080, 3072], &mut memory);
    assert_eq!(word(&memory, 3080), bits);
}

#[test]
fn coroutine_local_reference_survives_completion_and_join() {
    let (mut harness, mut memory) = setup();
    harness.current = CHILD;
    harness.invoke("main.gg", "write", &[7], &mut memory);
    let reference = harness.invoke("main.gg", "reference", &[], &mut memory)[0];
    assert!(harness.gc_objects.contains_key(&reference));
    assert_eq!(word(&memory, ROOTS + 8), 1);
    // 引用结果由 Join 的 GcInterior 根接替局部值根，取走后交给调用方。
    put(&mut memory, CHILD_COLD + 504, 2 << 3);
    harness.current = MAIN;
    harness.invoke(SCHEDULER, "finish_hot", &[CHILD, reference, 0], &mut memory);
    assert_eq!(word(&memory, CHILD_COLD + 400), 0);
    assert_eq!(word(&memory, CHILD_COLD + 376), reference);
    assert_eq!(word(&memory, ROOTS + 8), 1);
    assert_eq!(
        harness.invoke("main.gg", "dereference", &[reference], &mut memory),
        [7]
    );
    put(&mut memory, 3072, 8);
    harness.invoke(SCHEDULER, "take_result", &[CHILD, 3080, 3072], &mut memory);
    assert_eq!(word(&memory, 3080), reference);
    assert_eq!(word(&memory, ROOTS + 8), 0);
    assert_eq!(
        harness.invoke("main.gg", "dereference", &[reference], &mut memory),
        [7]
    );
}
