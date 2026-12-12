//! 固定调度事件覆盖超时胜出后的 Join 与通道败选注销，不使用真实计时器。
use super::harness::{Harness, put, word};

const CHANNEL_MODULE: &str = "std/runtime/channel.gg";
const SCHEDULER: &str = "std/runtime/scheduler.gg";
const HOT: u64 = 128;
const CHILD: u64 = 256;
const CHILD_COLD: u64 = 512;
const COLD: u64 = 1280;
const PROCESSOR: u64 = 2048;
const RECORDS: u64 = 8192;
const CHANNEL: u64 = 8448;
const OTHER_CHANNEL: u64 = 8704;

#[test]
fn timeout_public_api_reaches_windows_image() {
    let output =
        super::Compiler::shared().compile_full_for_test(super::CompileRequest::single_file(
            "main.gg",
            include_str!("fixtures/timeout_public.gg"),
            super::TargetName::X86_64Windows,
        ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(output.image_plan().is_some());
}

fn setup() -> (Harness<'static>, Vec<u8>) {
    static PROGRAM: std::sync::OnceLock<super::Compilation> = std::sync::OnceLock::new();
    let output = PROGRAM.get_or_init(|| {
        let output = super::Compiler::shared()
            .for_interpreter(&[])
            .compile_to_lir(super::CompileRequest::single_file(
                "main.gg",
                include_str!("fixtures/successive_selects.gg"),
                super::TargetName::X86_64Linux,
            ));
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        output
    });
    let mut h = Harness::new(output);
    let mut memory = vec![0; 65536];
    h.heap = 32768;
    for (at, value) in [
        (HOT + 16, PROCESSOR),
        (HOT + 48, COLD),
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
fn parked_select_copies_completed_join_payload_at_each_case_index() {
    for index in [0, 1] {
        let (mut h, mut memory) = setup();
        let join = RECORDS + index * 64;
        let channel = RECORDS + (1 - index) * 64;
        for (address, value) in [
            (join, 2),
            (join + 8, CHILD),
            (join + 32, 9216),
            (join + 40, 9280),
            (join + 48, 8),
            (9280, 16),
            (channel, 1),
            (channel + 8, CHANNEL),
        ] {
            put(&mut memory, address, value);
        }
        h.park_hook = Some(|h, memory| {
            assert_eq!(word(memory, CHILD_COLD + 512), HOT);
            h.invoke(SCHEDULER, "finish_hot", &[CHILD, 123, 456], memory);
            assert_eq!(word(memory, CHANNEL + 64), 0, "Join 胜出时立即撤销通道登记");
        });
        assert_eq!(select(&mut h, &mut memory), [index, 0]);
        assert_eq!(word(&memory, 9224), 123);
        assert_eq!(word(&memory, 9232), 456);
        assert_eq!(word(&memory, CHILD_COLD + 512), 0);
        assert_eq!(word(&memory, CHANNEL + 64), 0);
    }
}

#[test]
fn parked_select_preserves_join_panic_status_and_handle() {
    let (mut h, mut memory) = setup();
    put(&mut memory, RECORDS + 32, 9216);
    put(&mut memory, RECORDS + 48, 8);
    h.park_hook = Some(|h, memory| {
        put(memory, CHILD_COLD + 544, 1);
        h.invoke(SCHEDULER, "finish_hot", &[CHILD, 999, 0], memory);
    });
    // Join 的 panic 是胜出分支中的 Err 载荷，不是 select 自身的 send-on-closed 状态。
    assert_eq!(select(&mut h, &mut memory), [0, 0]);
    assert_eq!(word(&memory, 9216), 1);
    assert_eq!(word(&memory, 9224), 999);
    assert_eq!(word(&memory, CHILD_COLD + 544), 0);
    assert_eq!(word(&memory, CHILD_COLD + 512), 0);
    assert_eq!(word(&memory, CHANNEL + 64), 0);
    assert_eq!(
        word(&memory, CHILD_COLD + 368),
        7,
        "已处理的完成记录仍是 panic"
    );
    put(&mut memory, 9216, 0);
    put(&mut memory, 9224, 0);
    assert_eq!(select(&mut h, &mut memory), [0, 0]);
    assert_eq!(word(&memory, 9216), 1);
    assert_eq!(word(&memory, 9224), 999);
}

#[test]
fn repeated_join_settles_group_panic_only_once() {
    let (mut h, mut memory) = setup();
    let group = 9472;
    put(&mut memory, CHILD_COLD + 536, group);
    put(&mut memory, CHILD_COLD + 544, 2);
    put(&mut memory, group, 1);
    put(&mut memory, group + 8, 2);
    h.invoke(SCHEDULER, "finish_hot", &[CHILD, 999, 0], &mut memory);
    assert_eq!(word(&memory, CHILD_COLD + 368), 3);
    for _ in 0..2 {
        assert_eq!(
            h.invoke(CHANNEL_MODULE, "join_panic", &[CHILD], &mut memory),
            [999]
        );
        assert_eq!(word(&memory, group + 8), 1);
    }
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
fn rendezvous_withdraws_other_cases_before_the_selector_resumes() {
    let (mut h, mut memory) = setup();
    put(&mut memory, RECORDS, 1);
    put(&mut memory, RECORDS + 8, OTHER_CHANNEL);
    h.park_hook = Some(|h, memory| {
        for (channel, expected) in [(CHANNEL, 1), (OTHER_CHANNEL, 0)] {
            assert_eq!(
                h.invoke(CHANNEL_MODULE, "channel_try_send", &[channel, 0, 0], memory),
                [expected]
            );
        }
        assert_eq!(h.woken, [HOT]);
    });
    assert_eq!(select(&mut h, &mut memory), [1, 0]);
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
