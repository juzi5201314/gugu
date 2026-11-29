//! 固定调度事件覆盖超时胜出后的 Join 与通道败选注销，不使用真实计时器。
use super::harness::{Harness, put, runtime_bodies, word};

const CHANNEL_MODULE: &str = "std/runtime/channel.gg";
const SCHEDULER: &str = "std/runtime/scheduler.gg";
const HOT: u64 = 128;
const CHILD: u64 = 256;
const CHILD_COLD: u64 = 512;
const PROCESSOR: u64 = 2048;
const RECORDS: u64 = 8192;
const CHANNEL: u64 = 8448;
const OTHER_CHANNEL: u64 = 8704;

fn setup() -> (Harness<'static>, Vec<u8>) {
    static PROGRAM: std::sync::OnceLock<super::Compilation> = std::sync::OnceLock::new();
    let output = PROGRAM.get_or_init(|| {
        let output = super::Compiler::shared().compile_to_lir(super::CompileRequest::single_file(
            "main.gg",
            include_str!("fixtures/successive_selects.gg"),
            super::TargetName::X86_64Linux,
        ));
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        output
    });
    let (hir, bodies) = runtime_bodies();
    let mut h = Harness::from_bodies(hir, bodies);
    let program = Harness::new(output);
    h.bodies.extend(program.bodies);
    h.names.extend(program.names);
    let mut memory = vec![0; 65536];
    h.heap = 32768;
    for (at, value) in [
        (HOT + 16, PROCESSOR),
        (CHILD + 16, PROCESSOR),
        (CHILD + 48, CHILD_COLD),
        (PROCESSOR + 4048, 16384),
        (PROCESSOR + 4000, 12288),
        (PROCESSOR + 4032, 1),
        (12288 + 8, CHILD),
        (RECORDS, 2),
        (RECORDS + 8, CHILD),
        (RECORDS + 64, 1),
        (RECORDS + 72, CHANNEL),
    ] {
        put(&mut memory, at, value);
    }
    (h, memory)
}

fn select(h: &mut Harness<'_>, memory: &mut Vec<u8>) -> Vec<u64> {
    h.invoke(CHANNEL_MODULE, "select_commit", &[RECORDS, 2, 0], memory)
}

#[test]
fn timeout_winner_detaches_late_join_before_parent_finishes() {
    let (mut h, mut memory) = setup();
    h.park_hook = Some(|h, memory| {
        assert_eq!(word(memory, CHILD_COLD + 512), HOT);
        assert_eq!(
            h.invoke(CHANNEL_MODULE, "channel_try_send", &[CHANNEL, 0, 0], memory),
            [1]
        );
    });
    assert_eq!(select(&mut h, &mut memory), [1, 0]);
    assert_eq!(word(&memory, CHILD_COLD + 512), 0);
    assert_eq!(word(&memory, CHANNEL + 64), 0);
    assert_eq!(h.woken, [HOT]);
    put(&mut memory, HOT, 16);
    h.invoke(SCHEDULER, "finish_hot", &[CHILD, 7, 0], &mut memory);
    assert_eq!(h.woken, [HOT], "迟到的 operation 不得重唤醒已退出主协程");
    assert_eq!(word(&memory, HOT), 16);
}

#[test]
fn select_removes_losing_channel_nodes_and_keeps_other_waiters() {
    let (mut h, mut memory) = setup();
    put(&mut memory, RECORDS, 1);
    put(&mut memory, RECORDS + 8, OTHER_CHANNEL);
    // 另一协程先登记；清理不得把它一并移走。
    put(&mut memory, OTHER_CHANNEL + 64, 12544);
    put(&mut memory, 12544, CHILD);
    h.park_hook = Some(|h, memory| {
        assert_eq!(
            h.invoke(CHANNEL_MODULE, "channel_try_send", &[CHANNEL, 0, 0], memory),
            [1]
        );
    });
    assert_eq!(select(&mut h, &mut memory), [1, 0]);
    assert_eq!(word(&memory, OTHER_CHANNEL + 64), 12544);
    assert_eq!(word(&memory, 12544 + 48), 0);
    assert_eq!(
        h.invoke(
            CHANNEL_MODULE,
            "channel_try_send",
            &[OTHER_CHANNEL, 0, 0],
            &mut memory
        ),
        [1]
    );
    assert_eq!(
        h.invoke(
            CHANNEL_MODULE,
            "channel_try_send",
            &[OTHER_CHANNEL, 0, 0],
            &mut memory
        ),
        [0]
    );
    assert_eq!(h.woken, [HOT, CHILD]);
}
