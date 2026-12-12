use super::{CompileRequest, Compiler, TargetName, harness::Harness};
use crate::lir::body::{CallTarget, RuntimeCall};

fn run_async(source: &str, target: TargetName) -> Vec<(u64, Vec<u64>)> {
    let output =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", source, target));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    harness.root_frames = Some(Default::default());
    harness.call_hook = Some(async_result_calls);
    let mut memory = vec![0; 262144];
    assert!(
        harness
            .invoke("main.gg", "main", &[], &mut memory)
            .is_empty()
    );
    harness.calls
}

fn async_results(target: TargetName) {
    let calls = run_async(include_str!("fixtures/async_results.gg"), target);
    assert_eq!(calls.len(), 4);
    assert_ne!(calls[0].1[0] & crate::runtime::COROUTINE_RESULT_SRET, 0);
    assert_ne!(calls[1].1[0] & crate::runtime::COROUTINE_RESULT_SRET, 0);
    assert_eq!(calls[2].1[0], 0);
    assert_ne!(calls[3].1[0] & crate::runtime::COROUTINE_RESULT_SRET, 0);
}

#[test]
fn async_erased_calls_keep_the_selected_environment_and_payload() {
    fn hook(
        harness: &mut Harness<'_>,
        target: &CallTarget,
        args: &[u64],
        memory: &mut Vec<u8>,
    ) -> Option<Vec<u64>> {
        if matches!(target, CallTarget::Runtime(RuntimeCall::Spawn)) {
            assert_ne!(
                args[0],
                0,
                "第 {} 次启动必须携带有效入口",
                harness.calls.len() + 1
            );
        }
        let output = async_result_calls(harness, target, args, memory);
        if matches!(target, CallTarget::Runtime(RuntimeCall::Spawn)) {
            harness.calls.last_mut().unwrap().1.push(args[2]);
        }
        output
    }
    let output = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/async_handles.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    harness.root_frames = Some(Default::default());
    harness.call_hook = Some(hook);
    assert!(
        harness
            .invoke("main.gg", "check", &[], &mut vec![0; 262144])
            .is_empty()
    );
    let root = |lane| {
        crate::runtime::coroutine_pack_trace_code(0)
            << crate::runtime::coroutine_pack_trace_shift(lane)
    };
    let traces: Vec<_> = harness.calls.iter().map(|(_, args)| args[1]).collect();
    assert_eq!(
        traces,
        [
            root(0) | root(1),
            root(0),
            root(0),
            root(0) | root(1),
            root(0) | root(2),
            root(0) | root(1) | root(2),
            root(0) | root(1),
        ],
        "只登记环境、接收者载荷、实参载荷和隐藏结果，不登记代码与表"
    );
}

#[test]
fn async_methods_launch_the_selected_generic_and_trait_instances() {
    let calls = run_async(
        include_str!("fixtures/async_method_instances.gg"),
        TargetName::X86_64Linux,
    );
    assert_eq!(calls.len(), 5);
}

#[test]
fn async_results_keep_roots_in_their_physical_lanes() {
    let calls = run_async(
        include_str!("fixtures/async_result_roots.gg"),
        TargetName::X86_64Linux,
    );
    let high = crate::runtime::COROUTINE_RESULT_SECOND_SHIFT;
    let direct = crate::runtime::coroutine_pack_trace_code(0);
    let interior = crate::runtime::coroutine_pack_trace_code(1);
    let kinds: Vec<_> = calls.iter().map(|(_, args)| args[0]).collect();
    assert_eq!(
        kinds,
        [
            direct << high,
            interior | (interior << high),
            interior << high
        ]
    );
}

#[test]
fn async_float_lanes_preserve_width_bits_and_independent_bank_order() {
    let calls = run_async(
        include_str!("fixtures/async_float_lanes.gg"),
        TargetName::X86_64Linux,
    );
    let float = crate::runtime::COROUTINE_RESULT_FLOAT;
    let kinds: Vec<_> = calls.iter().map(|(_, args)| args[0]).collect();
    assert_eq!(kinds, [0, float, float, float, float]);
}

#[test]
fn async_indirect_arguments_have_owned_typed_storage() {
    let calls = run_async(
        include_str!("fixtures/async_indirect_args.gg"),
        TargetName::X86_64Linux,
    );
    assert_eq!(calls.len(), 4);
    assert_ne!(calls[2].1[0] & crate::runtime::COROUTINE_RESULT_SRET, 0);
}

/// 只转移或复制载荷还不够；载荷所引用的槽不得留在已经返回的栈帧。
#[test]
fn asynchronous_references_keep_their_source_storage() {
    use crate::frontend::gir::placement::PlacementKind;
    use crate::lir::body::Op;

    let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/async_references.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compilation.is_success(),
        "{:?}",
        compilation.diagnostics().items()
    );
    let bodies = compilation.lir.as_ref().unwrap().bodies();
    for (name, expected) in [
        ("start_local", 1),
        ("start_field", 1),
        ("start_nested", 2),
        ("start_slice", 1),
        ("start_array", 1),
        ("keep_slice", 1),
        ("queue_local", 1),
        ("try_local", 1),
        ("select_local", 1),
    ] {
        let slots = bodies
            .iter()
            .find(|body| body.name == name)
            .unwrap()
            .instructions
            .iter()
            .filter(|instruction| {
                matches!(
                    instruction.op,
                    Op::GcAlloc {
                        placement: PlacementKind::LocalHeap,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(slots, expected, "{name} 应只保活被引用的源槽");
    }
}

#[test]
fn async_results_x64_linux() {
    async_results(TargetName::X86_64Linux);
}

#[test]
fn async_results_a64_linux() {
    async_results(TargetName::Aarch64Linux);
}

#[test]
fn async_results_x64_windows() {
    async_results(TargetName::X86_64Windows);
}

fn async_result_calls(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    use super::harness::put;
    match target {
        CallTarget::Runtime(RuntimeCall::Spawn) => {
            let body = harness.function_body(args[0]);
            let parameters = harness.spawn_arguments(body, args, memory);
            let indirect = args[3] & crate::runtime::COROUTINE_RESULT_SRET != 0;
            assert_eq!(indirect, body.signature.sret.is_some());
            let output = if indirect {
                assert_eq!(args[2] & 7, 1, "sret 对象由参数包精确根保活");
                assert_ne!(parameters[0], 0);
                parameters[0]
            } else {
                harness.allocate(memory, crate::runtime::COROUTINE_RESULT_BYTES as usize)
            };
            let values = harness.run(body, &parameters, memory);
            if !indirect {
                for (lane, value) in values.into_iter().enumerate() {
                    put(memory, output + lane as u64 * 8, value);
                }
            }
            harness.calls.push((0, vec![args[3]]));
            Some(vec![output])
        }
        CallTarget::Runtime(RuntimeCall::JoinWait) => {
            let bytes = args[2] as usize;
            memory.copy_within(args[0] as usize..args[0] as usize + bytes, args[1] as usize);
            Some(vec![1])
        }
        _ => None,
    }
}

#[test]
fn synchronization_constructors_accept_static_initializers() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/sync_static.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
}

macro_rules! sync_image {
    ($name:ident, $target:ident) => {
        #[test]
        fn $name() {
            let output = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
                "main.gg",
                include_str!("fixtures/sync_static.gg"),
                TargetName::$target,
            ));
            assert!(output.is_success(), "{:?}", output.diagnostics().items());
            assert!(output.image_plan().is_some());
        }
    };
}

sync_image!(synchronization_image_x64_linux, X86_64Linux);
sync_image!(synchronization_image_x64_windows, X86_64Windows);
sync_image!(synchronization_image_x64_macos, X86_64Macos);
sync_image!(synchronization_image_a64_linux, Aarch64Linux);
sync_image!(synchronization_image_a64_macos, Aarch64Macos);

#[test]
fn rwlock_guards_share_values_and_release_their_lease() {
    use super::harness::{put, word};
    let protocol = super::process::protocol_source(
        TargetName::X86_64Linux,
        include_str!("fixtures/rwlock_shared.gg"),
    );
    let mut harness = protocol.harness();
    let mut memory = vec![0; 262144];
    harness.current = 128;
    put(&mut memory, 128 + 16, 131072);
    put(&mut memory, 131072 + 4048, 196608);
    assert_eq!(harness.invoke("main.gg", "shared", &[], &mut memory), [41]);
    assert_eq!(
        harness.invoke("main.gg", "callbacks", &[], &mut memory),
        [42]
    );
    let lock = word(&memory, 131072 + 4048);
    harness.invoke("main.gg", "abandoned", &[], &mut memory);
    harness.collect_unreachable_resources(&mut memory);
    assert_eq!(word(&memory, lock), 0, "最后一个写守卫租约结束必须解锁");
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke("main.gg", "closed_guard", &[], &mut memory);
        }))
        .is_err()
    );

    const SYNC: &str = "std/runtime/sync.gg";
    let lock = harness.invoke(SYNC, "rwlock_new", &[], &mut memory)[0];
    put(&mut memory, lock, 1);
    put(&mut memory, lock + 32, 2);
    put(&mut memory, lock + 24, 256);
    harness.invoke(SYNC, "rwlock_unlock", &[lock], &mut memory);
    assert!(harness.woken.is_empty());
    assert_eq!(word(&memory, lock + 32), 1);
    harness.invoke(SYNC, "rwlock_unlock", &[lock], &mut memory);
    assert_eq!(harness.woken, [256]);
    assert_eq!(word(&memory, lock), 2, "写者被唤醒前已经持锁");
    put(&mut memory, lock + 16, 512);
    put(&mut memory, 512 + 40, 768);
    harness.invoke(SYNC, "rwlock_unlock", &[lock], &mut memory);
    assert_eq!(harness.woken, [256, 512, 768]);
    assert_eq!(word(&memory, lock + 32), 2, "每个读者占用一次读租约");
    assert_eq!(word(&memory, lock + 16), 0);

    let queued = harness.invoke(SYNC, "rwlock_new", &[], &mut memory)[0];
    harness.invoke(SYNC, "rwlock_read", &[queued], &mut memory);
    harness.park_hook = Some(|_, _| {});
    for waiter in [256, 512] {
        harness.current = waiter;
        harness.invoke(SYNC, "rwlock_write", &[queued], &mut memory);
    }
    harness.current = 768;
    harness.invoke(SYNC, "rwlock_read", &[queued], &mut memory);
    harness.woken.clear();
    for _ in 0..3 {
        harness.invoke(SYNC, "rwlock_unlock", &[queued], &mut memory);
    }
    assert_eq!(harness.woken, [256, 768, 512], "同类 FIFO，读写批次交替");
}

#[test]
fn once_lock_and_lazy_publish_a_single_shared_value() {
    use super::harness::{put, word};
    let protocol = super::process::protocol_source(
        TargetName::X86_64Linux,
        include_str!("fixtures/once_lock.gg"),
    );
    let mut harness = protocol.harness();
    let mut memory = vec![0; 262144];
    harness.current = 128;
    put(&mut memory, 128 + 16, 131072);
    put(&mut memory, 131072 + 4048, 196608);
    for (entry, expected) in [("initialized", 16), ("lazy_value", 42), ("formed", 42)] {
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [expected]
        );
    }
    const SYNC: &str = "std/runtime/sync.gg";
    let cell = harness.invoke(SYNC, "once_new", &[], &mut memory)[0];
    put(&mut memory, cell + 16, 256);
    put(&mut memory, 256 + 40, 512);
    harness.invoke(SYNC, "once_ready", &[cell], &mut memory);
    assert_eq!(harness.woken, [256, 512]);
    assert_eq!(word(&memory, cell + 16), 0, "完成后必须清空等待队列");
    let failed = harness.invoke(SYNC, "once_new", &[], &mut memory)[0];
    put(&mut memory, 131072 + 4080, 1024);
    put(&mut memory, 1024 + 704, 2096);
    put(&mut memory, failed, 1);
    put(&mut memory, failed + 16, 768);
    harness.invoke(SYNC, "once_failed", &[failed], &mut memory);
    assert_eq!(word(&memory, failed), 3, "失败不能短暂发布为 Ready");
    assert_eq!(word(&memory, failed + 24), 2048, "保留同一 Panic 记录");
    assert_eq!(word(&memory, failed + 16), 0);
    assert_eq!(harness.woken, [256, 512, 768]);
    harness.call_hook = Some(once_panic_calls);
    assert_eq!(harness.invoke("main.gg", "failed", &[], &mut memory), [1]);

    let initializing = harness.invoke(SYNC, "once_new", &[], &mut memory)[0];
    assert_eq!(
        harness.invoke(SYNC, "once_begin", &[initializing], &mut memory),
        [1]
    );
    put(&mut memory, 64, initializing);
    harness.park_hook = Some(|harness, memory| {
        let cell = word(memory, 64);
        harness.invoke(SYNC, "once_ready", &[cell], memory);
    });
    harness.current = 256;
    assert_eq!(
        harness.invoke(SYNC, "once_begin", &[initializing], &mut memory),
        [0]
    );
    assert_eq!(
        word(&memory, initializing + 16),
        0,
        "竞争者等待完成后不能再次初始化"
    );
}

#[expect(clippy::ptr_arg, reason = "签名需与 call_hook 一致")]
fn once_panic_calls(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    use super::harness::{put, word};
    let state = 1024;
    match target {
        CallTarget::Runtime(RuntimeCall::Panic) => {
            // 固定调度替身只物化 panic 记录；原生展开由解释器的异常边执行。
            let record = harness.allocate(memory, 48);
            for (index, value) in args.iter().enumerate() {
                put(memory, record + index as u64 * 8, *value);
            }
            put(memory, state + 704, record + 48);
            put(memory, state + 104, 1);
            std::panic::panic_any(super::root_trace::InterpretedPanic);
        }
        CallTarget::Runtime(RuntimeCall::PanicTake) => {
            assert_eq!(word(memory, state + 104), 1);
            let record = word(memory, state + 704) - 48;
            put(memory, state + 104, 0);
            Some(vec![record])
        }
        CallTarget::Instance(key)
            if harness.names.get(key) == Some(&("std/runtime/sync.gg", "panic_rethrow")) =>
        {
            // ResumePanic 是原生异常转移；以同一记录注入解释器，不构造新 panic。
            let body = harness.bodies[key];
            assert!(body.blocks.iter().any(|block| matches!(
                block.terminator,
                crate::lir::body::Terminator::ResumePanic { .. }
            )));
            put(memory, state + 704, args[0] + 48);
            put(memory, state + 104, 1);
            std::panic::panic_any(super::root_trace::InterpretedPanic);
        }
        _ => None,
    }
}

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
    const SYNC: &str = "std/runtime/sync.gg";
    let cond = harness.invoke(SYNC, "condvar_new", &[], &mut memory)[0];
    put(&mut memory, cond + 16, 256);
    put(&mut memory, 256 + 40, 512);
    harness.woken.clear();
    harness.invoke(SYNC, "condvar_notify_all", &[cond], &mut memory);
    assert_eq!(harness.woken, [256, 512]);
    assert_eq!(word(&memory, cond + 16), 0, "通知后不能残留旧的等待者");
    harness.invoke(SYNC, "condvar_notify_all", &[cond], &mut memory);
    assert_eq!(harness.woken, [256, 512], "重复通知不能再次唤醒旧等待者");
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
fn condvar_wait_in_async_reacquires_and_releases_the_guard() {
    use super::harness::{put, word};
    let protocol = super::process::protocol_source(
        TargetName::X86_64Linux,
        include_str!("fixtures/condvar_wait.gg"),
    );
    let mut harness = protocol.harness();
    let mut memory = vec![0; 262144];
    harness.current = 128;
    put(&mut memory, 128 + 16, 131072);
    put(&mut memory, 256 + 16, 131072);
    put(&mut memory, 131072 + 4048, 196608);
    harness.call_hook = Some(channel_calls);
    harness.machine_hook = Some(super::printing::capture);
    harness.park_hook = Some(|harness, memory| {
        // 等待者已释放锁并登记；切换到通知者，恢复后继续使用原守卫。
        assert_eq!(word(memory, 196608), 0);
        harness.current = 256;
        harness.run_scheduled(1, memory);
        harness.current = 128;
        assert_eq!(harness.woken, [128]);
    });
    harness.invoke("main.gg", "main", &[], &mut memory);
    let output: Vec<u8> = harness
        .calls
        .iter()
        .flat_map(|(fd, bytes)| {
            assert_eq!(*fd, 1);
            bytes.iter().map(|byte| *byte as u8)
        })
        .collect();
    assert_eq!(output, b"7\n");
    assert_eq!(harness.woken, [128], "必须经过条件变量的登记和通知");
    assert_eq!(word(&memory, 196608), 0, "恢复后守卫仍能释放锁");
    assert_eq!(word(&memory, 196608 + 32), 0, "不能遗留活动租约");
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

pub(super) fn channel_calls(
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
    let output =
        Compiler::shared()
            .for_interpreter(&[])
            .compile_to_lir(CompileRequest::single_file(
                "main.gg",
                include_str!("fixtures/channel_try_payloads.gg"),
                target,
            ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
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
    let output =
        Compiler::shared()
            .for_interpreter(&[])
            .compile_to_lir(CompileRequest::single_file(
                "main.gg",
                include_str!("fixtures/successive_selects.gg"),
                TargetName::X86_64Linux,
            ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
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
fn loop_bindings_have_distinct_capture_cells_x64() {
    loop_bindings_have_distinct_capture_cells(TargetName::X86_64Linux);
}

#[test]
fn loop_bindings_have_distinct_capture_cells_windows() {
    loop_bindings_have_distinct_capture_cells(TargetName::X86_64Windows);
}

#[test]
fn loop_bindings_have_distinct_capture_cells_a64() {
    loop_bindings_have_distinct_capture_cells(TargetName::Aarch64Macos);
}

fn loop_bindings_have_distinct_capture_cells(target: TargetName) {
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
