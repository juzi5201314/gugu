//! 执行 Windows 绑定及自然退出的生产 LIR，仅原生网络和 worker 完成使用固定响应。
use super::super::process::{Protocol, protocol_source};
use super::*;
use crate::lir::body::CallTarget;
use crate::runtime::RuntimeMachineOp;

const FILESYSTEM: &str = "std/runtime/fs_platform.gg";
const NETWORK: &str = "std/runtime/network_service.gg";
const PROCESSOR: u64 = 262144;
const SYSTEM_SLOT: u64 = 256;

#[test]
fn windows_bound_sockets_close_once_before_winsock_shutdown_without_coroutine_state() {
    let program = protocol_source(
        TargetName::X86_64Windows,
        include_str!("../fixtures/net_shutdown.gg"),
    );
    for entry in ["tcp", "udp"] {
        for explicit in [false, true] {
            socket_shutdown(&program, entry, explicit);
        }
    }
}

#[test]
fn windows_resolver_only_frees_addresses_before_winsock_shutdown() {
    let program = super::super::process::protocol_source_with_entries(
        TargetName::X86_64Windows,
        include_str!("../fixtures/net_resolver.gg"),
        &[("std/runtime/net_platform.gg", "family6")],
    );
    let mut h = program.harness();
    h.call_hook = Some(shutdown_calls);
    h.bridge_hook = Some(super::platform::resolver_response);
    h.park_hook = Some(|h, memory| h.run_scheduled(0, memory));
    let mut memory = vec![0; 524288];
    put(&mut memory, h.current + 16, PROCESSOR);
    put(&mut memory, h.current + 48, 1024);
    put(&mut memory, SYSTEM_SLOT + 16, PROCESSOR);
    h.script.extend([(12, 0, 0), (13, 0, 0)]);
    assert_eq!(h.invoke("main.gg", "socket_addrs", &[], &mut memory), [2]);
    h.current = SYSTEM_SLOT;
    h.invoke(NETWORK, "shutdown_filesystem", &[PROCESSOR], &mut memory);
    h.invoke(NETWORK, "shutdown", &[PROCESSOR], &mut memory);
    assert_eq!(
        h.calls.iter().map(|call| call.0).collect::<Vec<_>>(),
        [12, 100, 101, 13]
    );
    assert!(h.allocations.is_empty());
    assert!(h.script.is_empty());
}

fn socket_shutdown(program: &Protocol, entry: &str, explicit: bool) {
    let mut h = program.harness();
    h.call_hook = Some(shutdown_calls);
    h.machine_hook = Some(close_worker);
    h.park_hook = Some(|h, memory| {
        h.invoke(FILESYSTEM, "service", &[PROCESSOR], memory);
        h.invoke(FILESYSTEM, "service", &[PROCESSOR], memory);
    });
    let mut memory = vec![0; 524288];
    put(&mut memory, h.current + 16, PROCESSOR);
    put(&mut memory, h.current + 48, 1024);
    put(&mut memory, SYSTEM_SLOT + 16, PROCESSOR);
    h.script
        .extend([(12, 0, 0), (0, 42, 0), (11, 0, 0), (1, 0, 0), (2, 0, 0)]);
    if entry == "tcp" {
        h.script.push_back((3, 0, 0));
    }
    h.script.extend([(8, 10, 0), (19, 1000, 0)]);
    assert_eq!(
        h.invoke("main.gg", entry, &[u64::from(explicit)], &mut memory),
        [1]
    );
    assert_eq!(h.close_requests.len(), usize::from(explicit));
    h.current = SYSTEM_SLOT;
    h.script.extend([(20, 1, 0), (13, 0, 0)]);
    for module in ["std/runtime/resource.gg", FILESYSTEM, NETWORK] {
        h.invoke(module, "shutdown", &[PROCESSOR], &mut memory);
    }
    assert_eq!(h.close_requests.len(), 1, "显式和自然退出关闭共用一次请求");
    assert_eq!(&h.close_requests[0][1..], &[42, 3]);
    assert_eq!(
        h.calls.last().unwrap().0,
        13,
        "WSACleanup 在资源与 IOCP 回收之后"
    );
    assert!(h.script.is_empty());
    assert_eq!(word(&memory, PROCESSOR + 4016), 0);
    assert_eq!(word(&memory, PROCESSOR + 4024), 0);
    assert!(h.allocations.is_empty(), "所有资源控制页与服务状态均已归还");
    h.invoke(NETWORK, "shutdown", &[PROCESSOR], &mut memory);
}

fn shutdown_calls(
    h: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    let CallTarget::Instance(key) = target else {
        return None;
    };
    let name = h.names.get(key).copied();
    if h.current == SYSTEM_SLOT {
        assert_eq!(word(memory, h.current + 48), 0);
        assert!(
            !matches!(name, Some((FILESYSTEM, "raw_allocate" | "raw_free"))),
            "系统退出清理不得访问用户协程载荷账本"
        );
    }
    if name == Some((FILESYSTEM, "enqueue_close")) {
        h.close_requests.push(args.to_vec());
    }
    if matches!(
        name,
        Some((FILESYSTEM, "ensure_pool" | "enqueue_close"))
            | Some((NETWORK, "install" | "install_resolver"))
    ) {
        return Some(h.run(h.bodies[key], args, memory));
    }
    None
}

#[expect(clippy::ptr_arg, reason = "签名需与 machine_hook 一致")]
fn close_worker(
    h: &mut Harness<'_>,
    operation: RuntimeMachineOp,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Vec<u64> {
    match operation {
        RuntimeMachineOp::CallbackControl => vec![2048],
        RuntimeMachineOp::FsStart => {
            let request = args[0];
            let control = word(memory, request + 104) & !1;
            assert_eq!(word(memory, request + 8), u64::MAX);
            assert_eq!(word(memory, request + 16), control + 256);
            assert_eq!(word(memory, control + 256), 1000, "closesocket 函数地址");
            assert_eq!(word(memory, control + 272), 42);
            assert_eq!(h.close_requests.len(), 1);
            vec![0]
        }
        RuntimeMachineOp::FsPoll => vec![1],
        _ => panic!("未登记的网络关闭边界 {operation:?}"),
    }
}
