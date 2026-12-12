//! 跨目标执行公开 Unix socket 与 Resolver 路径，系统边界仅使用固定协议响应。
use super::super::process::{Protocol, protocol_source, protocol_source_with_entries};
use super::*;

const DNS: &str = "std/runtime/net_resolver.gg";
const NATIVE: &str = "std/runtime/net_platform.gg";

#[test]
fn unix_socket_public_api_and_native_paths_on_aarch64_linux() {
    unix_socket_contract(TargetName::Aarch64Linux);
}

#[test]
fn unix_socket_public_api_and_native_paths_on_aarch64_macos() {
    unix_socket_contract(TargetName::Aarch64Macos);
}

fn unix_socket_contract(target: TargetName) {
    let program = protocol_source(target, include_str!("../fixtures/net_unix.gg"));
    let macos = target == TargetName::Aarch64Macos;
    for connect in [false, true] {
        let mut h = program.harness();
        let mut memory = vec![0; 524288];
        put(&mut memory, 384, u64::from(macos));
        put(&mut memory, h.current + 16, 262144);
        put(&mut memory, 262144 + 4048, 327680);
        h.script.push_back((8, 9, 0));
        if macos {
            h.script.push_back((26, 0, 0));
        }
        h.script.push_back((0, 42, 0));
        if macos {
            h.script.extend([(26, 0, 0), (26, 0, 0), (1, 0, 0)]);
        }
        if connect {
            h.script.push_back((21, 0, 0));
        } else {
            h.script.extend([(2, 0, 0), (3, 0, 0)]);
        }
        h.native_hook = Some(unix_address);
        h.park_hook = Some(unix_progress);
        let entry = if connect { "unix_connect" } else { "unix_bind" };
        assert_eq!(
            h.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target:?}"
        );
        assert!(h.script.is_empty());
        assert_eq!(h.close_requests.len(), 1);
        assert_eq!(h.close_requests[0][1], 42);
    }
    unix_path_limit(&program, if macos { 103 } else { 107 });
}

fn unix_path_limit(program: &Protocol, maximum: usize) {
    for (length, expected) in [(maximum, 1), (maximum + 1, 0)] {
        let mut h = program.harness();
        // 完整协议 fixture 的冻结类型表也由 Harness 放入解释器内存；路径数据另留 64 KiB。
        let metadata_bytes = h.metadata.as_ref().unwrap().type_section.len();
        let mut memory = vec![0; metadata_bytes + 65536];
        memory[512..512 + length].fill(b'a');
        put(&mut memory, 64, 512);
        put(&mut memory, 72, length as u64);
        assert_eq!(
            h.invoke("main.gg", "unix_path", &[64], &mut memory),
            [expected]
        );
    }
}

#[expect(clippy::ptr_arg, reason = "签名需与 native_hook 一致")]
fn unix_address(_: &mut Harness<'_>, op: u64, request: u64, memory: &mut Vec<u8>) {
    if op != 2 && op != 21 {
        return;
    }
    assert_eq!(word(memory, request), 42);
    let path = b"/tmp/gugu.sock\0";
    assert_eq!(word(memory, request + 16), path.len() as u64 + 2);
    let at = word(memory, request + 8) as usize;
    let macos = word(memory, 384) != 0;
    let header = if macos {
        [u8::try_from(path.len() + 2).unwrap(), 1]
    } else {
        [1, 0]
    };
    assert_eq!(&memory[at..at + 2], &header);
    assert_eq!(&memory[at + 2..at + 2 + path.len()], path);
}

fn unix_progress(h: &mut Harness<'_>, memory: &mut Vec<u8>) {
    if let Some(close) = h.close_requests.last() {
        let control = close[0];
        h.invoke(
            "std/runtime/resource_state.gg",
            "complete_close",
            &[control, 0],
            memory,
        );
    } else {
        h.invoke("std/runtime/net_transport.gg", "service", &[], memory);
    }
}

#[test]
fn resolver_numeric_and_localhost_preserve_system_order_on_linux() {
    resolver_contract(TargetName::X86_64Linux);
}

#[test]
fn resolver_numeric_and_localhost_preserve_system_order_on_macos() {
    resolver_contract(TargetName::Aarch64Macos);
}

fn resolver_contract(target: TargetName) {
    let program = protocol_source_with_entries(
        target,
        include_str!("../fixtures/net_resolver.gg"),
        &[(NATIVE, "family6")],
    );
    for (entry, expected) in [("resolve_numeric", 4), ("resolve_localhost", 64)] {
        let mut h = program.harness();
        let mut memory = vec![0; 262144];
        h.bridge_hook = Some(resolver_response);
        h.park_hook = Some(|h, memory| h.run_scheduled(0, memory));
        assert_eq!(
            h.invoke("main.gg", entry, &[], &mut memory),
            [expected],
            "{target:?}"
        );
        assert_eq!(
            h.calls.iter().map(|call| call.0).collect::<Vec<_>>(),
            [100, 101]
        );
        assert_eq!(h.woken, [h.current]);
        // 请求完成后仍保留共享 worker 池；服务退出才释放这一映射。
        h.invoke("std/runtime/fs_platform.gg", "shutdown", &[0], &mut memory);
        assert!(h.allocations.is_empty(), "请求 raw 页必须释放");
        assert_eq!(h.invoke(DNS, "pending", &[0], &mut memory), [0]);
    }
}

pub(super) fn resolver_response(
    h: &mut Harness<'_>,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Vec<u64> {
    let packet = args[1];
    let symbol = word(memory, packet);
    h.calls.push((symbol, args.to_vec()));
    if symbol == 101 {
        assert_eq!(word(memory, packet + 16), word(memory, 512));
        return vec![0, 0];
    }
    assert_eq!(symbol, 100);
    let host = word(memory, packet + 16) as usize;
    let length = memory[host..].iter().position(|&byte| byte == 0).unwrap();
    let localhost = &memory[host..host + length] == b"localhost";
    if !localhost {
        assert_eq!(&memory[host..host + length], b"127.0.0.1");
    }
    let service = word(memory, packet + 24) as usize;
    assert_eq!(&memory[service..service + 3], b"80\0");
    let hints = word(memory, packet + 32);
    assert_eq!(word(memory, hints + 8), 1, "SOCK_STREAM 不重复协议组合");
    let family6 = h.invoke(NATIVE, "family6", &[], memory)[0];
    let first = resolver_address(h, memory, family6, localhost);
    if localhost {
        let second = resolver_address(h, memory, family6, false);
        put(memory, first + 40, second);
    }
    put(memory, 512, first);
    let result = word(memory, packet + 40);
    put(memory, result, first);
    put(memory, packet + 128, 0);
    vec![0, 0]
}

fn resolver_address(h: &mut Harness<'_>, memory: &mut [u8], family6: u64, ipv6: bool) -> u64 {
    let info = h.allocate(memory, 48);
    let address = h.allocate(memory, 32);
    let length = if ipv6 { 28 } else { 16 };
    let family = if ipv6 { family6 } else { 2 };
    put(memory, info + 4, family);
    put(memory, info + 16, length);
    put(memory, info + if family6 == 10 { 24 } else { 32 }, address);
    let at = address as usize;
    if family6 == 30 {
        memory[at] = length as u8;
        memory[at + 1] = family as u8;
    } else {
        memory[at] = family as u8;
    }
    memory[at + 3] = 80;
    if ipv6 {
        memory[at + 23] = 1;
    } else {
        memory[at + 4] = 127;
        memory[at + 7] = 1;
    }
    info
}
