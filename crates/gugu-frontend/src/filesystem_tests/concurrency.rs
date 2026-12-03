use super::{CompileRequest, Compiler, TargetName, harness::Harness};
use crate::lir::body::{CallTarget, RuntimeCall};

#[test]
fn mutex_copies_and_guards_share_the_protected_value() {
    use super::harness::{put, word};
    let protocol = super::process::protocol_source(
        TargetName::X86_64Linux,
        include_str!("fixtures/mutex_shared.gg"),
    );
    let mut harness = protocol.harness();
    let mut memory = vec![0; 262144];
    harness.current = 128;
    put(&mut memory, 128 + 16, 131072);
    put(&mut memory, 131072 + 4048, 196608);
    assert_eq!(harness.invoke("main.gg", "shared", &[], &mut memory), [41]);
    assert_eq!(harness.invoke("main.gg", "guarded", &[], &mut memory), [42]);
    let shared = harness.invoke("main.gg", "scheduled", &[], &mut memory)[0];
    assert_eq!(word(&memory, shared), 0);
    harness.run_scheduled(0, &mut memory);
    assert_eq!(word(&memory, shared), 41);
    let mutex = word(&memory, 131072 + 4048);
    harness.invoke("main.gg", "abandoned", &[], &mut memory);
    harness.collect_unreachable_resources(&mut memory);
    assert_eq!(
        word(&memory, mutex),
        0,
        "最后一个 guard 租约结束必须自动解锁"
    );
    assert_eq!(word(&memory, mutex + 32), 0);
    harness.park_hook = Some(|harness, memory| harness.run_scheduled(1, memory));
    assert_eq!(
        harness.invoke("main.gg", "conditional", &[], &mut memory),
        [42]
    );
    let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "closed_guard", &[], &mut memory);
    }))
    .expect_err("解锁后不能继续通过 guard 取值");
    assert!(
        error
            .downcast_ref::<String>()
            .unwrap()
            .contains("MutexGuard 已解锁")
    );
}

#[test]
fn diverging_async_blocks_infer_never_or_the_expected_result() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/async_never.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    harness.call_hook = Some(never_wait_calls);
    let mut memory = vec![0; 65536];
    assert_eq!(
        harness.invoke("main.gg", "waited", &[128], &mut memory),
        [1]
    );
    assert_eq!(
        harness.invoke("main.gg", "selected", &[128], &mut memory),
        [1]
    );
}

#[expect(clippy::ptr_arg, reason = "签名需与 call_hook 一致")]
fn never_wait_calls(
    _: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    use super::harness::{put, word};

    match target {
        CallTarget::Runtime(RuntimeCall::JoinWait) => {
            assert_eq!(&args[1..], &[0, 0]);
            Some(vec![2])
        }
        CallTarget::Runtime(RuntimeCall::JoinPanic) => Some(vec![42]),
        CallTarget::Runtime(RuntimeCall::SelectCommit { .. }) => {
            let record = args[0];
            assert_eq!(word(memory, record + 40), 0);
            let result = word(memory, record + 32);
            let field = word(memory, record + 48);
            put(memory, result, 1);
            put(memory, result + field, 42);
            Some(vec![0, 0])
        }
        _ => None,
    }
}

fn channel_calls(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    let CallTarget::Runtime(call) = target else {
        return None;
    };
    let name = match call {
        RuntimeCall::ChannelNew => "channel_new",
        RuntimeCall::ChannelSend => "channel_send",
        RuntimeCall::ChannelReceive => "channel_receive",
        RuntimeCall::ChannelClose => "channel_close",
        RuntimeCall::ChannelTrySend => "channel_try_send",
        RuntimeCall::ChannelTryRecv => "channel_try_recv",
        RuntimeCall::SelectCommit { .. } => "select_commit",
        _ => return None,
    };
    Some(harness.invoke("std/runtime/channel.gg", name, args, memory))
}

#[test]
fn channel_try_preserves_payloads_and_error_variants_x64() {
    channel_try_preserves_payloads_and_error_variants(TargetName::X86_64Linux);
}

#[test]
fn channel_try_preserves_payloads_and_error_variants_a64() {
    channel_try_preserves_payloads_and_error_variants(TargetName::Aarch64Macos);
}

fn channel_try_preserves_payloads_and_error_variants(target: TargetName) {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/channel_try_payloads.gg"),
        target,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    let (hir, bodies) = super::harness::runtime_bodies();
    let runtime = Harness::from_bodies(hir, bodies);
    harness.bodies.extend(runtime.bodies);
    harness.names.extend(runtime.names);
    harness.call_hook = Some(channel_calls);
    harness.current = 128;
    let mut memory = vec![0; 65536];
    // fixture 的载荷只有零字节 unit、8 字节 int 和 16 字节位元组。
    for size in [0, 8, 16] {
        super::harness::put(&mut memory, size, size);
    }
    super::harness::put(&mut memory, 128 + 16, 512);
    super::harness::put(&mut memory, 512 + 4048, 32768);
    for send in [0, 1] {
        for value in [5, 0x10203, u64::MAX] {
            assert_eq!(
                harness.invoke("main.gg", "receive", &[send, value], &mut memory),
                [value],
                "{target:?}: try_send={send}, value={value}"
            );
        }
    }
    for (entry, expected) in [
        ("tuple_payload", 57),
        ("unit_payload", 1),
        ("errors", 1),
        ("default_then_receive", 7),
    ] {
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [expected],
            "{target:?}: {entry}"
        );
    }
}

#[test]
fn successive_selects_bind_their_own_payloads() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/successive_selects.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    let (hir, bodies) = super::harness::runtime_bodies();
    let runtime = Harness::from_bodies(hir, bodies);
    harness.bodies.extend(runtime.bodies);
    harness.names.extend(runtime.names);
    harness.call_hook = Some(channel_calls);
    harness.current = 128;
    let mut memory = vec![0; 65536];
    // 此 fixture 只有 int 载荷；Harness 的描述符替身以大小为地址。
    super::harness::put(&mut memory, 8, 8);
    super::harness::put(&mut memory, 128 + 16, 512);
    super::harness::put(&mut memory, 512 + 4048, 32768);
    assert_eq!(
        harness.invoke("main.gg", "sequential", &[], &mut memory),
        [42]
    );
    assert_eq!(
        harness.invoke("main.gg", "repeated", &[], &mut memory),
        [123]
    );
    assert_eq!(harness.invoke("main.gg", "nested", &[], &mut memory), [23]);
    assert_eq!(
        harness.invoke("main.gg", "nested_operand", &[], &mut memory),
        [42]
    );
    super::harness::put(&mut memory, 256 + 48, 1024);
    super::harness::put(&mut memory, 1024 + 368, 1);
    super::harness::put(&mut memory, 1024 + 376, 77);
    assert_eq!(
        harness.invoke("main.gg", "waited", &[256], &mut memory),
        [77]
    );
}

#[test]
fn loop_bindings_have_distinct_capture_cells() {
    for target in [TargetName::X86_64Linux, TargetName::Aarch64Macos] {
        let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            include_str!("fixtures/loop_captures.gg"),
            target,
        ));
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        let mut harness = Harness::new(&output);
        let mut memory = vec![0; 65536];
        for (entry, expected) in [
            ("closures", 33),
            ("async_slots", 3),
            ("shared_outer", 16),
            ("or_pattern", 1),
        ] {
            assert_eq!(
                harness.invoke("main.gg", entry, &[], &mut memory),
                [expected],
                "{target:?}: {entry}"
            );
        }
    }
}
