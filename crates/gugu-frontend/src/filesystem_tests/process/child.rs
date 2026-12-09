use super::*;

#[test]
fn child_wait_and_live_leases_allow_natural_runtime_shutdown() {
    let output = protocol(TargetName::X86_64Linux);
    check_natural_shutdown(&output, false);
}

#[test]
fn windows_child_wait_and_live_leases_allow_natural_runtime_shutdown() {
    let output = protocol(TargetName::X86_64Windows);
    check_natural_shutdown(&output, true);
}

fn check_natural_shutdown(output: &Protocol, close_process_handle: bool) {
    for (waited, pipes) in [(true, false), (true, true), (false, false)] {
        child_shutdown(output, waited, pipes, close_process_handle);
    }
}

fn child_shutdown(output: &Protocol, waited: bool, pipes: bool, close_process_handle: bool) {
    let mut h = output.harness();
    let mut memory = vec![0; 524288];
    let processor = 262144;
    put(&mut memory, h.current + 16, processor);
    h.call_hook = Some(install_shutdown_service);
    h.machine_hook = Some(|_, op, _, _| {
        assert_eq!(op, crate::runtime::RuntimeMachineOp::CallbackControl);
        vec![2048]
    });
    h.invoke(
        "std/runtime/fs_platform.gg",
        "state",
        &[processor],
        &mut memory,
    );
    let stdio = if pipes { [72, 73, 74] } else { [u64::MAX; 3] };
    store(&mut memory, 512, &[71, 71, stdio[0], stdio[1], stdio[2]]);
    let child = h.invoke(STATE, "adopt", &[512], &mut memory);
    store(&mut memory, 512, &child);
    if waited {
        if pipes {
            h.script.push_back((2, 0, 0));
        }
        h.script.push_back((0, 1, 0));
        h.park_hook = Some(|h, memory| {
            h.invoke("std/runtime/process_service.gg", "service", &[0], memory);
        });
        assert_eq!(
            &h.invoke(STATE, "wait", &[512], &mut memory)[..3],
            &[0, 1, 0]
        );
    } else {
        h.script.push_back((0, 0, 0));
    }
    if pipes {
        h.script.extend([(2, 0, 0), (2, 0, 0)]);
    }
    if close_process_handle {
        h.script.push_back((2, 0, 0));
    }
    h.invoke(
        "std/runtime/resource.gg",
        "shutdown",
        &[processor],
        &mut memory,
    );
    h.invoke(
        "std/runtime/fs_platform.gg",
        "shutdown",
        &[processor],
        &mut memory,
    );
    h.invoke(
        "std/runtime/network_service.gg",
        "shutdown",
        &[processor],
        &mut memory,
    );
    assert!(h.script.is_empty());
    assert!(
        h.close_requests.is_empty(),
        "Child 与 pipe 不得进入普通 fd 关闭队列"
    );
    assert!(
        !h.calls.iter().any(|(op, _)| *op == 1),
        "自然退出不终止子进程"
    );
    let mut closed: Vec<_> = h
        .calls
        .iter()
        .filter(|(op, _)| *op == 2)
        .map(|(_, request)| request[1])
        .collect();
    closed.sort_unstable();
    let mut expected = Vec::new();
    if close_process_handle {
        expected.push(71);
    }
    if pipes {
        expected.extend(stdio);
    }
    assert_eq!(closed, expected, "每个本机句柄只关闭一次");
    assert_eq!(
        h.invoke("std/runtime/report.gg", "exit_code", &[0], &mut memory),
        [0]
    );
    assert_eq!(word(&memory, processor + 4016), 0);
    assert_eq!(word(&memory, processor + 4024), 0);
    assert!(
        h.allocations.is_empty(),
        "控制页、observer 与请求池均须回收"
    );
}

fn install_shutdown_service(
    h: &mut Harness<'_>,
    target: &crate::lir::body::CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    if let crate::lir::body::CallTarget::Instance(key) = target
        && h.names.get(key) == Some(&("std/runtime/network_service.gg", "install_process"))
    {
        // 本回归执行真实服务登记，使 teardown 经过实际 process 回调。
        return Some(h.run(h.bodies[key], args, memory));
    }
    None
}

pub(super) fn child_exit_is_shared_and_cancellation_removes_only_its_waiter(output: &Protocol) {
    let mut h = output.harness();
    let mut m = vec![0; 1048576];
    let control = child(&mut h, &mut m);
    h.native_hook = Some(exit_code);
    h.script.extend([(0, 0, 0), (0, 1, 0)]);
    assert_eq!(h.invoke(STATE, "try_wait", &[512], &mut m)[..2], [0, 1]);
    store(&mut m, 1024, &[1088, 101, 1536]);
    store(&mut m, 1088, &[0, 102, 0]);
    put(&mut m, 1536, 1);
    put(&mut m, control + 256, 1024);
    put(&mut m, control + 264, 1088);
    h.invoke(STATE, "waiters", &[control], &mut m);
    assert_eq!(h.woken, [101]);
    assert_eq!(word(&m, 1024 + 48), u64::MAX);
    assert_eq!(word(&m, control + 256), 1088);
    h.invoke(STATE, "poll", &[0], &mut m);
    assert_eq!(h.woken, [101, 102]);
    assert_eq!((word(&m, 1088 + 32), word(&m, 1088 + 40)), (1, 7));
    assert_eq!(word(&m, control + 256), 0);
    let cached = h.invoke(STATE, "try_wait", &[512], &mut m);
    assert_eq!(&cached[..4], &[0, 0, 1, 7]);
    assert_eq!(h.invoke(STATE, "try_wait", &[512], &mut m), cached);
    assert_eq!(h.calls.len(), 2, "缓存状态不能再次 waitpid");
    put(&mut m, control + 256, 1024);
    put(&mut m, control + 264, 1024);
    put(&mut m, 1024, 0);
    h.invoke(STATE, "waiters", &[control], &mut m);
    assert_eq!(word(&m, 1024 + 48), 0, "已提交退出优先于同轮取消");
    assert_eq!(word(&m, 1024 + 40), 7);
}

pub(super) fn explicit_close_kills_once_and_detach_never_kills(output: &Protocol) {
    for detach in [false, true] {
        let mut h = output.harness();
        let mut m = vec![0; 1048576];
        let control = child(&mut h, &mut m);
        h.native_hook = Some(exit_code);
        h.park_hook = Some(|h, m| {
            h.invoke(STATE, "poll", &[0], m);
            if word(m, word(m, 512) + 8) & 8 == 0 {
                h.invoke(STATE, "poll", &[0], m);
            }
        });
        if detach {
            h.script.push_back((0, 0, 0));
        } else {
            h.script.extend([(0, 0, 0), (1, 0, 0), (0, 1, 0)]);
        }
        let operation = if detach { "detach" } else { "close" };
        assert_eq!(h.invoke(STATE, operation, &[512], &mut m)[0], 0);
        assert_eq!(h.invoke(STATE, operation, &[512], &mut m)[0], 0);
        assert_eq!(
            h.calls.iter().filter(|(op, _)| *op == 1).count(),
            usize::from(!detach)
        );
        assert_eq!(h.invoke(STATE, "try_wait", &[512], &mut m)[..2], [1, 10]);
        assert_eq!(h.invoke(STATE, "kill", &[512], &mut m)[..2], [1, 10]);
        assert_eq!(h.invoke(STATE, "pending", &[0], &mut m), [0]);
        if detach {
            assert_eq!(h.invoke(STATE, "close", &[512], &mut m)[..2], [1, 10]);
            h.script.push_back((0, 1, 0));
            h.invoke(STATE, "poll", &[0], &mut m);
        }
        h.invoke(
            "std/runtime/resource.gg",
            "release_control",
            &[control],
            &mut m,
        );
        h.collect_unreachable_resources(&mut m);
        assert!(
            h.allocations.is_empty(),
            "observer 与控制页均已归还：{:?}，租约 {}",
            h.allocations,
            word(&m, control)
        );
        assert!(h.script.is_empty());
    }
}

pub(super) fn child_wait_precancel_has_no_effect_and_supervisor_does_not_keep_runtime_alive(
    output: &Protocol,
) {
    let mut h = output.harness();
    let mut m = vec![0; 1048576];
    let control = child(&mut h, &mut m);
    put(&mut m, 1536, 1);
    store(&mut m, 1552, &[1536]);
    assert_eq!(
        h.invoke(STATE, "wait_cancel", &[512, 1552], &mut m)[..2],
        [1, 9]
    );
    assert_eq!(word(&m, control + 80), 0);
    assert_eq!(word(&m, control + 256), 0);
    assert!(h.calls.is_empty());
    h.invoke(STATE, "request_close", &[control], &mut m);
    put(&mut m, control + 8, 6);
    h.script.push_back((0, 0, 0));
    h.invoke(STATE, "poll", &[0], &mut m);
    assert_eq!(h.invoke(STATE, "pending", &[0], &mut m), [0]);
    h.invoke(STATE, "shutdown", &[0], &mut m);
    assert_eq!(h.calls.iter().filter(|(op, _)| *op == 1).count(), 0);
    h.invoke(
        "std/runtime/resource.gg",
        "release_control",
        &[control],
        &mut m,
    );
    h.collect_unreachable_resources(&mut m);
    assert!(
        h.allocations.is_empty(),
        "残留 {:?}，租约 {}",
        h.allocations,
        word(&m, control)
    );
}

pub(super) fn nine_children_progress_without_blocking_worker_credits(output: &Protocol) {
    let mut h = output.harness();
    let mut m = vec![0; 1048576];
    let mut nodes = Vec::new();
    for index in 0..9 {
        let control = child(&mut h, &mut m);
        let node = h.allocate(&mut m, 64);
        store(&mut m, node, &[0, 100 + index, 0]);
        put(&mut m, control + 256, node);
        put(&mut m, control + 264, node);
        nodes.push(node);
        h.script.push_back((0, 0, 0));
    }
    h.invoke(STATE, "poll", &[0], &mut m);
    assert!(h.woken.is_empty());
    h.native_hook = Some(exit_code);
    h.script.extend((0..9).map(|_| (0, 1, 0)));
    h.invoke(STATE, "poll", &[0], &mut m);
    h.woken.sort_unstable();
    assert_eq!(h.woken, (100..109).collect::<Vec<_>>());
    for node in nodes {
        assert_eq!((word(&m, node + 32), word(&m, node + 40)), (1, 7));
    }
    assert!(h.script.is_empty());
    assert_eq!(h.invoke(STATE, "pending", &[0], &mut m), [0]);
}

pub(super) fn wait_closes_stdin_but_try_wait_does_not(output: &Protocol) {
    let mut h = output.harness();
    let mut m = vec![0; 1048576];
    store(&mut m, 512, &[71, 71, 72, u64::MAX, u64::MAX]);
    let child = h.invoke(STATE, "adopt", &[512], &mut m);
    store(&mut m, 512, &child);
    let input = word(&m, child[0] + 232);
    h.script.extend([(0, 0, 0), (2, 0, 0), (0, 1, 0)]);
    h.native_hook = Some(exit_code);
    h.park_hook = Some(|h, m| {
        h.invoke(PIPE, "poll", &[0], m);
        h.invoke(STATE, "poll", &[0], m);
    });
    assert_eq!(&h.invoke(STATE, "try_wait", &[512], &mut m)[..2], &[0, 1]);
    assert_eq!(word(&m, input + 8) & 6, 0);
    assert_eq!(&h.invoke(STATE, "wait", &[512], &mut m)[..3], &[0, 1, 7]);
    assert_ne!(word(&m, input + 8) & 8, 0);
    assert_eq!(h.calls.iter().filter(|(op, _)| *op == 2).count(), 1);
    assert!(h.script.is_empty());
}
