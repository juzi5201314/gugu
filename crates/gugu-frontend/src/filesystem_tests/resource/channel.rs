use super::*;

const CHANNEL: u64 = 512;
const PAYLOAD: u64 = 3072;

fn channel_program(target: TargetName) -> Compilation {
    let output = Compiler::shared()
        .for_interpreter(RUNTIME_ENTRIES)
        .compile_to_lir(CompileRequest::single_file(
            "main.gg",
            include_str!("../fixtures/channel_waits.gg"),
            target,
        ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    output
}

fn channel_memory() -> Vec<u8> {
    let mut memory = request_memory();
    put(&mut memory, PROCESSOR + 4048, 9216);
    put(&mut memory, CHANNEL + 72, 8);
    put(&mut memory, PAYLOAD, 9);
    memory
}

#[test]
fn buffered_channel_full_send_and_empty_receive_resume_after_peer_progress() {
    let output = channel_program(TargetName::X86_64Linux);
    let mut harness = ResourceHarness::new(&output);
    let mut memory = channel_memory();
    put(&mut memory, CHANNEL + 16, 1);
    put(&mut memory, CHANNEL + 80, PAYLOAD + 32);
    put(&mut memory, PAYLOAD, 7);
    assert_eq!(
        harness.run(
            "channel",
            "channel_send",
            &[CHANNEL, PAYLOAD, 0],
            &mut memory
        ),
        [1]
    );
    put(&mut memory, PAYLOAD, 9);
    harness.on_park = Some(|harness, memory| {
        assert_eq!(word(memory, CHANNEL + 48), 1);
        assert_ne!(word(memory, CHANNEL + 56), 0);
        assert_eq!(
            harness.run(
                "channel",
                "channel_receive",
                &[CHANNEL, PAYLOAD + 8, 0],
                memory
            ),
            [1]
        );
        assert_eq!(word(memory, PAYLOAD + 8), 7);
    });
    assert_eq!(
        harness.run(
            "channel",
            "channel_send",
            &[CHANNEL, PAYLOAD, 0],
            &mut memory
        ),
        [1]
    );
    assert_eq!(
        harness.run(
            "channel",
            "channel_receive",
            &[CHANNEL, PAYLOAD + 8, 0],
            &mut memory
        ),
        [1]
    );
    assert_eq!(word(&memory, PAYLOAD + 8), 9);
    harness.on_park = Some(|harness, memory| {
        assert_eq!(word(memory, CHANNEL + 48), 0);
        assert_ne!(word(memory, CHANNEL + 64), 0);
        put(memory, PAYLOAD, 11);
        assert_eq!(
            harness.run(
                "channel",
                "channel_try_send",
                &[CHANNEL, PAYLOAD, 0],
                memory
            ),
            [1]
        );
    });
    assert_eq!(
        harness.run(
            "channel",
            "channel_receive",
            &[CHANNEL, PAYLOAD + 8, 0],
            &mut memory
        ),
        [1]
    );
    assert_eq!(word(&memory, PAYLOAD + 8), 11);
    assert_eq!(harness.woken, [HOT, HOT]);
}

#[test]
fn rendezvous_close_does_not_redeliver_previous_payload() {
    check_rendezvous_close_does_not_redeliver_previous_payload(TargetName::X86_64Linux);
}

#[test]
fn windows_rendezvous_close_does_not_redeliver_previous_payload() {
    check_rendezvous_close_does_not_redeliver_previous_payload(TargetName::X86_64Windows);
}

fn check_rendezvous_close_does_not_redeliver_previous_payload(target: TargetName) {
    let output = channel_program(target);
    let mut harness = ResourceHarness::new(&output);
    let mut memory = channel_memory();
    harness.on_park = Some(|harness, memory| {
        harness.run("channel", "channel_close", &[CHANNEL], memory);
    });
    assert_eq!(
        harness.run(
            "channel",
            "channel_receive",
            &[CHANNEL, PAYLOAD, 0],
            &mut memory
        ),
        [0]
    );
    assert_eq!(word(&memory, PAYLOAD), 9);
    assert_eq!(word(&memory, CHANNEL + 64), 0);
    assert_eq!(harness.woken, [HOT]);
}

#[test]
fn rendezvous_delivery_remains_successful_when_channel_closes_before_resume() {
    let output = channel_program(TargetName::X86_64Linux);
    let mut harness = ResourceHarness::new(&output);
    let mut memory = channel_memory();
    put(&mut memory, PAYLOAD + 8, 42);
    harness.on_park = Some(|harness, memory| {
        assert_eq!(
            harness.run(
                "channel",
                "channel_try_send",
                &[CHANNEL, PAYLOAD + 8, 0],
                memory
            ),
            [1]
        );
        harness.run("channel", "channel_close", &[CHANNEL], memory);
    });
    assert_eq!(
        harness.run(
            "channel",
            "channel_receive",
            &[CHANNEL, PAYLOAD, 0],
            &mut memory
        ),
        [1]
    );
    assert_eq!(word(&memory, PAYLOAD), 42);
    assert_eq!(
        harness.run(
            "channel",
            "channel_receive",
            &[CHANNEL, PAYLOAD, 0],
            &mut memory
        ),
        [0]
    );
}

#[test]
fn rendezvous_sender_woken_by_close_reports_failure() {
    let output = channel_program(TargetName::X86_64Linux);
    let mut harness = ResourceHarness::new(&output);
    let mut memory = channel_memory();
    harness.on_park = Some(|harness, memory| {
        harness.run("channel", "channel_close", &[CHANNEL], memory);
    });
    assert_eq!(
        harness.run(
            "channel",
            "channel_send",
            &[CHANNEL, PAYLOAD, 0],
            &mut memory
        ),
        [0]
    );
    assert_eq!(word(&memory, CHANNEL + 56), 0);
}

#[test]
fn channel_close_wakes_every_queued_sender_and_receiver() {
    let output = channel_program(TargetName::X86_64Linux);
    let mut harness = ResourceHarness::new(&output);
    let mut memory = channel_memory();
    for (head, first, second, hot) in [(56, 9216, 9280, 128), (64, 9344, 9408, 256)] {
        put(&mut memory, CHANNEL + head, first);
        put(&mut memory, first, hot);
        put(&mut memory, first + 48, second);
        put(&mut memory, second, hot + 64);
    }
    assert_eq!(
        harness.run("channel", "channel_close", &[CHANNEL], &mut memory),
        [1]
    );
    assert_eq!(
        harness.run("channel", "channel_close", &[CHANNEL], &mut memory),
        [0]
    );
    assert_eq!(harness.woken, [128, 192, 256, 320]);
    assert_eq!(word(&memory, CHANNEL + 56), 0);
    assert_eq!(word(&memory, CHANNEL + 64), 0);
}

const CASES: u64 = 4096;
const SELECT_RNG: u64 =
    COLD + std::mem::offset_of!(crate::runtime::coroutine::CoroutineCold, select_rng) as u64;

fn recv_case(memory: &mut [u8], index: u64, channel: u64) -> u64 {
    let record = CASES + index * 64;
    let result = PAYLOAD + 256 + index * 16;
    put(memory, record, 1);
    put(memory, record + 8, channel);
    put(memory, record + 32, result);
    put(memory, record + 48, 8);
    result + 8
}

#[test]
fn select_random_order_commits_one_ready_case_and_registers_fairly() {
    let output = channel_program(TargetName::X86_64Linux);
    for (s3, winner) in [(4, 0), (3, 2)] {
        let mut harness = ResourceHarness::new(&output);
        let mut memory = channel_memory();
        for (i, value) in [1, 2, 3, s3].into_iter().enumerate() {
            put(&mut memory, SELECT_RNG + i as u64 * 8, value);
        }
        for index in 0..3 {
            let channel = CHANNEL + index * 128;
            recv_case(&mut memory, index, channel);
            put(&mut memory, channel + 16, 1);
            put(&mut memory, channel + 72, 8);
            put(&mut memory, channel + 80, PAYLOAD + index * 8);
            if index != 1 {
                put(&mut memory, channel + 48, 1);
                put(&mut memory, PAYLOAD + index * 8, 9 + index);
            }
        }
        assert_eq!(
            harness.run("channel", "select_commit", &[CASES, 3, 1], &mut memory),
            [winner, 0],
            "选择顺序必须使用当前协程的随机状态"
        );
        assert_eq!(word(&memory, PAYLOAD + 264 + winner * 16), 9 + winner);
        assert_eq!(
            word(&memory, CHANNEL + (2 - winner) * 128 + 48),
            1,
            "败选臂的消息不能被消费"
        );
    }
    for (seed, winner) in [(1, 0), (2, 1)] {
        let mut harness = ResourceHarness::new(&output);
        let mut memory = channel_memory();
        put(&mut memory, SELECT_RNG, seed);
        let results = [
            recv_case(&mut memory, 0, CHANNEL),
            recv_case(&mut memory, 1, CHANNEL),
        ];
        harness.on_park = Some(|harness, memory| {
            assert_eq!(
                harness.run(
                    "channel",
                    "channel_try_send",
                    &[CHANNEL, PAYLOAD, 0],
                    memory
                ),
                [1]
            );
        });
        assert_eq!(
            harness.run("channel", "select_commit", &[CASES, 2, 0], &mut memory),
            [winner, 0]
        );
        assert_eq!(word(&memory, results[winner as usize]), 9);
        assert_eq!(word(&memory, CHANNEL + 64), 0, "本轮败选的等待节点已撤销");
    }
}
