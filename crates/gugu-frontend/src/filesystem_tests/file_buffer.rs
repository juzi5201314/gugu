//! File 的真实缓冲读取、平台边界与资源租约；固定解释器堆拒绝超大分配。
use super::{
    TargetName,
    harness::{Harness, put, word},
    process::protocol_source,
};

const FILE: u64 = 64;
const TOKEN: u64 = 256;
const CONTROL: u64 = 1024;
const CANCEL: u64 = 777;
const CHUNK: u64 = 65536;
const LARGE: u64 = 1 << 30;
const FIXTURE: &str = include_str!("fixtures/file_buffer.gg");

#[expect(clippy::ptr_arg, reason = "签名需与 bridge_hook 一致")]
fn native_read(h: &mut Harness<'_>, args: &[u64], memory: &mut Vec<u8>) -> Vec<u64> {
    let (op, count, error) = h.script.pop_front().expect("只允许一次原生读");
    assert_eq!(args.len(), 10);
    assert_eq!(&args[..2], &[op, 42]);
    assert_eq!(word(memory, CONTROL + 80), 1, "原生读持有操作租约");
    let raw = args[2] as usize;
    assert!(count <= args[3]);
    assert_eq!(h.allocations[&args[2]], args[3] + 1);
    memory[raw..raw + count as usize].copy_from_slice(&b"abc"[..count as usize]);
    h.calls.push((op, args.to_vec()));
    if op == 2 {
        assert_eq!(h.allocations[&args[4]], 8);
        put(memory, args[4], count);
        vec![0, error]
    } else {
        vec![count, error]
    }
}

fn reset(h: &mut Harness<'_>, memory: &mut [u8]) {
    h.reset_for_next_call(memory);
    put(memory, FILE, CONTROL);
    put(memory, CONTROL, 1);
    put(memory, CONTROL + 64, 42);
    put(memory, CONTROL + 72, 1);
    put(memory, TOKEN, CANCEL);
}

fn check_reads(target: TargetName, cancellable: bool, large: bool) {
    let protocol = protocol_source(target, FIXTURE);
    let mut h = protocol.harness();
    let mut memory = vec![0; 262144];
    h.bridge_hook = Some(native_read);
    let windows = target == TargetName::X86_64Windows;
    let op = if windows { 2 } else { 0 };
    let denied = if windows { 5 } else { 13 };
    let cases = if large {
        vec![
            (LARGE, 3, 0, 3),
            (LARGE, 0, denied, -1),
            (LARGE, 1, u64::MAX, -2),
        ]
    } else {
        vec![
            (2, 2, 0, 2),
            (0, 0, 0, 0),
            (8, 0, 0, 0),
            (2, 0, denied, -1),
            (2, 1, u64::MAX, -2),
        ]
    };
    for (limit, count, error, expected) in cases {
        reset(&mut h, &mut memory);
        h.script.push_back((op, count, error));
        assert_eq!(
            h.invoke(
                "main.gg",
                "read_buffer",
                &[FILE, TOKEN, limit, u64::from(cancellable), expected as u64],
                &mut memory
            ),
            [1],
            "{target}: limit={limit}, cancel={cancellable}, error={error}"
        );
        assert!(h.script.is_empty());
        assert_eq!(h.calls.len(), 1);
        let args = &h.calls[0].1;
        assert_eq!(args[3], limit.min(CHUNK));
        assert_eq!(args[9], if cancellable { CANCEL } else { 0 });
        assert!(h.allocations.is_empty());
        let mut sizes = h.freed.iter().map(|&(_, size)| size).collect::<Vec<_>>();
        sizes.sort_unstable();
        assert_eq!(
            sizes,
            if windows {
                let mut sizes = vec![limit.min(CHUNK) + 1, 8];
                sizes.sort_unstable();
                sizes
            } else {
                vec![limit.min(CHUNK) + 1]
            }
        );
        assert_eq!(word(&memory, CONTROL + 80), 0);
        assert_eq!(word(&memory, CONTROL), 1);
    }
    if !large {
        reset(&mut h, &mut memory);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            h.invoke(
                "main.gg",
                "read_buffer",
                &[FILE, TOKEN, u64::MAX, u64::from(cancellable), 0],
                &mut memory,
            )
        }))
        .expect_err("negative read limit must panic");
        assert!(
            panic
                .downcast_ref::<String>()
                .expect("runtime panic")
                .contains("Runtime(Panic): negative read limit")
        );
        assert!(h.calls.is_empty());
        assert!(h.allocations.is_empty());
        assert_eq!(word(&memory, CONTROL + 80), 0);
    }
    for &limit in if large { &[LARGE][..] } else { &[0, 2][..] } {
        reset(&mut h, &mut memory);
        put(&mut memory, CONTROL + 8, 2); // CLOSED
        assert_eq!(
            h.invoke(
                "main.gg",
                "read_buffer",
                &[FILE, TOKEN, limit, u64::from(cancellable), (-3i64) as u64],
                &mut memory
            ),
            [1]
        );
        assert!(h.calls.is_empty());
        assert!(h.allocations.is_empty());
        assert!(h.freed.is_empty());
        assert_eq!(word(&memory, CONTROL + 80), 0);
    }
}

#[test]
fn file_read_buffer_caps_oversized_limit() {
    for target in [TargetName::X86_64Linux, TargetName::X86_64Windows] {
        check_reads(target, false, true);
    }
}

#[test]
fn file_read_buffer_cancel_caps_oversized_limit() {
    for target in [TargetName::X86_64Linux, TargetName::X86_64Windows] {
        check_reads(target, true, true);
    }
}

#[test]
fn file_buffer_small_zero_and_native_errors_preserve_contract() {
    for target in [TargetName::X86_64Linux, TargetName::X86_64Windows] {
        for cancellable in [false, true] {
            check_reads(target, cancellable, false);
        }
    }
}
