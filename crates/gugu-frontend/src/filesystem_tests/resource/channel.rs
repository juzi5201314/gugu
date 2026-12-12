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
fn ring_gc_visits_only_the_active_variant_with_its_exact_root_kind() {
    let output = Compiler::shared()
        .for_interpreter(RUNTIME_ENTRIES)
        .compile_to_lir(CompileRequest::single_file(
            "main.gg",
            include_str!("../../../../../ci/e2e/fixtures/channel_variants.gg"),
            TargetName::X86_64Linux,
        ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = ResourceHarness::new(&output);
    harness.block_budget = 4096;
    let metadata = harness.metadata.unwrap();
    let index = metadata
        .world
        .types
        .iter()
        .position(|entry| entry.name.ends_with("RingMessage"))
        .unwrap();
    assert_eq!(metadata.world.types[index].layout, Some((24, 8)));
    let mut memory = vec![0; 32768];
    let base = memory.len() as u64;
    memory.extend_from_slice(&metadata.type_section);
    harness.registration_types = Some((base, metadata));
    let desc = base + crate::runtime::gc_metadata_section::descriptor_offset(index as u32);
    let roots = 8192;
    let scan = 10000;
    let ring = 12288;
    for (address, value) in [
        (PROCESSOR + 4064, roots),
        (PROCESSOR + 3608, 16384),
        (roots, 4),
        (CHANNEL + 72, 24),
        (CHANNEL + 96, PROCESSOR),
    ] {
        put(&mut memory, address, value);
    }
    // Numbers(19, 1)、Call(code, env) 和 Field(&pair.1) 的活动字段互不相同。
    for (index, tag) in [9, 2, 5].into_iter().enumerate() {
        let slot = ring + index as u64 * 24;
        put(&mut memory, slot, tag);
        put(&mut memory, slot + 8, 19 + index as u64);
        put(&mut memory, slot + 16, 1 + index as u64);
        harness.run(
            "channel",
            "register_ring_slot",
            &[CHANNEL, slot, desc],
            &mut memory,
        );
    }
    assert_eq!(word(&memory, roots + 8), 3);
    for capacity in [1, 2] {
        put(&mut memory, scan, 0);
        put(&mut memory, scan + 8, 0);
        assert_eq!(
            harness.run(
                "roots",
                "gc_visit_dynamic_roots",
                &[PROCESSOR, scan, capacity],
                &mut memory
            ),
            [2]
        );
        assert_eq!(word(&memory, scan + 8), capacity);
        let record = scan + 96 + (capacity - 1) * 32;
        let (address, kind, value) = if capacity == 1 {
            (ring + 40, 0, 2)
        } else {
            (ring + 56, 1, 21)
        };
        assert_eq!(word(&memory, record), address);
        assert_eq!(word(&memory, record + 8), kind);
        assert_eq!(word(&memory, record + 16), value);
    }
    for i in 0..3 {
        harness.run(
            "channel",
            "retire_ring_slot",
            &[CHANNEL, ring + 24 * i],
            &mut memory,
        );
    }
    assert_eq!(word(&memory, roots + 8), 0);
}

#[test]
fn dynamic_roots_grow_without_losing_entries_and_reuse_sparse_slots() {
    let mut harness = runtime_harness();
    let mut memory = request_memory();
    let table = 9216;
    for (address, value) in [
        (PROCESSOR + 4064, table),
        (PROCESSOR + 4048, 10240),
        (PROCESSOR + 4056, 16384),
        (PROCESSOR + 3840, 16384),
        (table, 2),
    ] {
        put(&mut memory, address, value);
    }
    for id in 1..=3 {
        harness.run(
            "scheduler",
            "dynamic_root_publish",
            &[PROCESSOR, id, id * 8, 1, 1, 0],
            &mut memory,
        );
    }
    let enlarged = word(&memory, PROCESSOR + 4064);
    assert_ne!(enlarged, table);
    assert_eq!(word(&memory, enlarged), 4);
    assert_eq!(word(&memory, enlarged + 8), 3);
    for id in 1..=3 {
        let record = enlarged + 16 + (id - 1) * 48;
        assert_eq!(word(&memory, record), id);
        assert_eq!(word(&memory, record + 8), id * 8);
    }
    harness.run(
        "scheduler",
        "dynamic_root_retire",
        &[PROCESSOR, 1],
        &mut memory,
    );
    harness.run(
        "scheduler",
        "dynamic_root_publish",
        &[PROCESSOR, 4, 32, 1, 1, 0],
        &mut memory,
    );
    assert_eq!(word(&memory, enlarged + 16), 4);
    assert_eq!(word(&memory, PROCESSOR + 4064), enlarged);
    for id in 2..=4 {
        harness.run(
            "scheduler",
            "dynamic_root_retire",
            &[PROCESSOR, id],
            &mut memory,
        );
    }
    assert_eq!(word(&memory, enlarged + 8), 0);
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
fn select_join_rewrites_the_tag_when_reusing_a_result_slot() {
    let mut harness = runtime_harness();
    let mut memory = channel_memory();
    let child = 5120;
    let cold = 5376;
    let result = PAYLOAD + 256;
    let descriptor = PAYLOAD + 288;
    for (at, value) in [
        (child + 48, cold),
        (CASES, 2),
        (CASES + 8, child),
        (CASES + 32, result),
        (CASES + 40, descriptor),
        (CASES + 48, 8),
        (descriptor, 8),
        (result, u64::MAX),
    ] {
        put(&mut memory, at, value);
    }
    // 在同一片非零栈槽里交替交付 Panic 句柄与正常值。
    for (completion, tag, value) in [(3, 1, 7000), (1, 0, 42), (3, 1, 7200), (1, 0, 43)] {
        put(&mut memory, cold + 368, completion);
        put(&mut memory, cold + 376, value);
        assert_eq!(
            harness.run("channel", "select_commit", &[CASES, 1, 0], &mut memory),
            [0, 0]
        );
        assert_eq!(memory[result as usize], tag);
        assert_eq!(word(&memory, result + 8), value);
    }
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
