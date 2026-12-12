use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, put, word},
};

const SIGNAL: &str = "std/runtime/signal.gg";
const RESOURCE: &str = "std/runtime/resource.gg";
const USER1: u64 = 1 << 29;
const USER2: u64 = 1 << 30;
const HANDLER: u64 = 0x1234;

#[test]
fn linux_subscription_returns_a_live_shared_resource_lease() {
    let protocol = super::process::protocol_source(
        TargetName::X86_64Linux,
        include_str!("fixtures/signal_subscription.gg"),
    );
    let mut h = protocol.harness();
    let mut memory = vec![0; 262144];
    h.current = 128;
    put(&mut memory, h.current + 16, 131072);
    h.native_hook = Some(subscription_native);
    assert_eq!(
        h.invoke("main.gg", "invalid_subscription", &[], &mut memory),
        [0]
    );
    assert!(h.calls.is_empty(), "无效订阅不能访问系统信号接口");
    h.script
        .extend([(31, 0, 0), (32, 7, 0), (31, 0, 0), (7, 0, 0)]);
    assert_eq!(h.invoke("main.gg", "subscription", &[], &mut memory), [0]);
    assert_eq!(h.calls.len(), 4);
    assert_eq!(h.invoke(SIGNAL, "pending", &[], &mut memory), [0]);
    h.invoke(SIGNAL, "service", &[], &mut memory);
    assert_eq!(h.calls.len(), 4, "全部关闭后不再发起原生读取");
    assert!(h.close_requests.is_empty(), "信号资源不能走文件关闭队列");
    h.invoke(RESOURCE, "shutdown", &[131072], &mut memory);
    h.invoke(
        "std/runtime/network_service.gg",
        "shutdown",
        &[131072],
        &mut memory,
    );
    assert!(h.allocations.is_empty(), "退出必须归还订阅队列和信号控制页");
}

#[test]
fn windows_subscription_returns_a_live_shared_resource_lease() {
    let protocol = super::process::protocol_source(
        TargetName::X86_64Windows,
        include_str!("fixtures/signal_subscription.gg"),
    );
    let mut h = protocol.harness();
    let mut memory = vec![0; 262144];
    h.current = 128;
    put(&mut memory, h.current + 16, 131072);
    h.bridge_hook = Some(|h, args, _| {
        assert_eq!(args, &[21, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        h.calls.push((21, vec![]));
        vec![7, 0]
    });
    h.machine_hook = Some(|_, op, args, memory| {
        assert_eq!(op, crate::runtime::RuntimeMachineOp::SignalInstall);
        assert_eq!(args[1], 7);
        put(memory, args[0] + 64, args[1]);
        vec![1]
    });
    assert_eq!(
        h.invoke("main.gg", "invalid_subscription", &[], &mut memory),
        [0]
    );
    assert!(h.calls.is_empty());
    assert_eq!(h.invoke("main.gg", "subscription", &[], &mut memory), [0]);
    assert_eq!(h.calls, [(21, vec![])]);
    assert_eq!(h.invoke(SIGNAL, "pending", &[], &mut memory), [0]);
    assert!(h.close_requests.is_empty(), "信号资源不能走文件关闭队列");
}

#[expect(clippy::ptr_arg, reason = "签名需与 native_hook 一致")]
fn subscription_native(h: &mut Harness<'_>, op: u64, _: u64, memory: &mut Vec<u8>) {
    let args = &h.calls.last().unwrap().1;
    if op == 7 {
        assert_eq!(args[0], 7);
        return;
    }
    assert_eq!(word(memory, args[1]), 2);
    match op {
        31 => assert_eq!(
            (args[0], args[2], args[3]),
            (u64::from(h.calls.len() == 3), 0, 8)
        ),
        32 => assert_eq!((args[0], args[2], args[3]), (u64::MAX, 8, 526336)),
        other => panic!("意外信号操作 {other}"),
    }
}

#[expect(clippy::ptr_arg, reason = "签名需与 native_hook 一致")]
fn linux_native(h: &mut Harness<'_>, operation: u64, _: u64, memory: &mut Vec<u8>) {
    let args = &h.calls.last().unwrap().1;
    if operation == 33 {
        assert_eq!((args[0], args[2]), (7, 128));
        return;
    }
    if operation == 31 {
        assert_eq!((args[0], args[2], args[3]), (0, 0, 8));
    } else {
        assert_eq!(operation, 32);
        assert_eq!((args[0], args[2], args[3]), (u64::MAX, 8, 526336));
    }
    assert_eq!(word(memory, args[1]), 1 << 9);
}

#[test]
fn linux_signal_arm_passes_kernel_sigset_size_before_signalfd_flags() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../gugu-compiler/tests/fixtures/linux_signal.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    for (script, expected) in [
        (vec![(31, 0, 0), (32, 7, 0)], 0),
        (vec![(31, 0, 0), (32, 0, 22)], 22),
        (vec![(31, 0, 13)], 13),
    ] {
        let mut h = Harness::new(&output);
        let mut memory = vec![0; 262144];
        h.native_hook = Some(linux_native);
        assert_eq!(h.invoke(SIGNAL, "arm", &[0], &mut memory), [0]);
        h.script.extend(script);
        assert_eq!(h.invoke(SIGNAL, "arm", &[1 << 9], &mut memory), [expected]);
        assert!(h.script.is_empty());
        if expected == 0 {
            let page = h.invoke(SIGNAL, "control", &[], &mut memory)[0];
            assert_eq!(h.allocations.len(), 1, "掩码与读取区必须复用控制页");
            assert_eq!(h.allocations[&page], 4096);
            assert_eq!(h.calls[0].1[1], page + 48);
            // 调度器 hot 没有协程冷记录；同步掩码不能进入阻塞 bridge 或 park。
            h.current = 128;
            assert_eq!(word(&memory, h.current + 48), 0);
            h.script.push_back((31, 0, 0));
            h.invoke(SIGNAL, "mask_sync", &[page], &mut memory);
            h.script.push_back((33, 0, 11));
            h.invoke(SIGNAL, "harvest", &[page], &mut memory);
            assert_eq!(h.calls.last().unwrap().1[1], page + 128);
            assert!(h.script.is_empty());
        }
    }
}

#[expect(clippy::ptr_arg, reason = "签名需与 native_hook 一致")]
fn native(h: &mut Harness<'_>, op: u64, request: u64, memory: &mut Vec<u8>) {
    let args = &mut h.calls.last_mut().unwrap().1;
    if op == 9 && args[2] == 1 {
        let change = word(memory, request + 8);
        args[6] = word(memory, change);
        args[7] = word(memory, change + 8);
        assert_eq!(word(memory, change + 16), 0);
    } else if op == 9 {
        assert_eq!(args[..3], [0, 0, 0]);
        assert_eq!(args[4], 5);
        assert_eq!((word(memory, args[5]), word(memory, args[5] + 8)), (0, 0));
        for index in 0..word(memory, request + 72) {
            put(memory, args[3] + index * 32, 30);
            put(memory, args[3] + index * 32 + 16, 3 + index);
        }
    } else if op == 29 {
        let action = args[1];
        args[6] = word(memory, action);
        args[7] = word(memory, action + 8);
        if args[2] != 0 {
            assert_eq!((args[6], args[7]), (HANDLER, 2 << 32));
            put(memory, args[2], 1);
            put(memory, args[2] + 8, 2);
        }
    }
}

#[test]
fn darwin_signals_arm_deliver_counts_and_restore_disposition() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../gugu-compiler/tests/fixtures/macos_signal.gg"),
        TargetName::X86_64Macos,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(
        output
            .diagnostics()
            .items()
            .iter()
            .all(|d| d.code() != crate::DiagnosticCode::LargeCopy),
        "{:?}",
        output.diagnostics().items()
    );
    let mut h = Harness::new(&output);
    let mut memory = vec![0; 262144];
    h.native_hook = Some(native);
    h.script.extend([
        (8, 0, 0),
        (26, 0, 0),
        (30, HANDLER, 0),
        (9, 0, 0),
        (29, 0, 0),
    ]);
    assert_eq!(h.invoke(SIGNAL, "arm", &[USER1], &mut memory), [0]);
    assert_eq!(h.calls[1].1[..3], [0, 2, 1]);
    assert_eq!(h.calls[3].1[6..8], [30, 0x21_fffa]);
    assert_eq!(h.invoke(SIGNAL, "arm", &[USER1], &mut memory), [0]);

    let page = h.invoke(SIGNAL, "control", &[], &mut memory)[0];
    assert_eq!(h.allocations.len(), 1, "Darwin 无需额外分配 Linux 缓冲");
    assert_eq!(h.allocations[&page], 4096);
    let mut previous = 0;
    put(&mut memory, h.current + 16, 131072);
    let subscriptions = [(256, 768), (384, 896)].map(|(sub, ring)| {
        let cell = h.allocate(&mut memory, 4096);
        h.allocations.insert(cell, 4096);
        put(&mut memory, cell, 1);
        put(&mut memory, cell + 64, sub);
        put(&mut memory, cell + 72, 6);
        h.invoke(
            "std/runtime/resource_state.gg",
            "register",
            &[cell],
            &mut memory,
        );
        put(&mut memory, sub, previous);
        put(&mut memory, sub + 8, USER1);
        put(&mut memory, sub + 24, ring);
        put(&mut memory, sub + 32, 1);
        previous = sub;
        (sub, cell, ring)
    });
    put(&mut memory, page, previous);
    // 满批、空批、EINTR 和下一次短批都不能重读槽内旧事件。
    for (ready, error, expected) in [(1, 0, 3), (5, 0, 25), (0, 0, 0), (0, 4, 0), (1, 0, 3)] {
        h.script.push_back((9, ready, error));
        h.invoke(SIGNAL, "service", &[], &mut memory);
        let events = h.calls.last().unwrap().1[3];
        assert_eq!(events, page + 128 + 65 * 16);
        assert!(events + 5 * 32 <= page + 4096);
        for (sub, cell, _) in subscriptions {
            if expected == 0 {
                assert_eq!(word(&memory, sub + 48), 0);
            } else {
                assert_eq!(
                    h.invoke(SIGNAL, "try_recv", &[cell], &mut memory),
                    [30, expected, 0]
                );
            }
        }
    }

    h.script
        .extend([(30, HANDLER, 0), (9, 0, 0), (29, 0, 22), (9, 0, 0)]);
    assert_eq!(h.invoke(SIGNAL, "arm", &[USER2], &mut memory), [22]);
    assert_eq!(word(&memory, page + 16), USER1);
    assert_eq!(h.calls.last().unwrap().1[6..8], [31, 0x2_fffa]);

    let calls = h.calls.len();
    h.invoke(
        RESOURCE,
        "release_control",
        &[subscriptions[0].1],
        &mut memory,
    );
    assert_eq!(h.calls.len(), calls);
    assert_eq!(word(&memory, page + 16), USER1);

    h.script.extend([(29, 0, 0), (9, 0, 0), (7, 0, 0)]);
    h.invoke(
        RESOURCE,
        "release_control",
        &[subscriptions[1].1],
        &mut memory,
    );
    assert_eq!(h.calls.len(), calls + 3);
    let tail = &h.calls[h.calls.len() - 3..];
    assert_eq!((tail[0].1[0], tail[0].1[2]), (30, 0));
    assert_eq!(tail[0].1[6..8], [1, 2]);
    assert_eq!(tail[1].1[6..8], [30, 0x2_fffa]);
    assert_eq!(tail[2].1[0], 0);
    assert_eq!(h.invoke(SIGNAL, "pending", &[], &mut memory), [0]);
    assert!(h.script.is_empty());
}
