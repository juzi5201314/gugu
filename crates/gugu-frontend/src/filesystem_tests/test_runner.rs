use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, put, word},
    printing::{capture, captured_stdout},
};
use crate::lir::body::{CallTarget, RuntimeCall};

const ARG_MODE: u64 = 512;
const USAGE: &str = "usage: <test> [FILTER] [--list] [--exact] [--skip FILTER]... [--ignored | --include-ignored] [-h | --help]\n";

#[test]
fn built_in_runner_filters_by_substring_or_exact_identity() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file_test(
        "basic.gg",
        include_str!("fixtures/test_runner.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    let mut memory = vec![0; 262144];
    // 仅替换命令行来源；参数解析、名称匹配与报告都执行内建运行器的实际代码。
    harness.call_hook = Some(|h, call, _, memory| {
        if let CallTarget::Instance(key) = call
            && h.names.get(key).copied() == Some(("std/env.gg", "args"))
        {
            return Some(h.invoke("basic.gg", "runner_args", &[word(memory, ARG_MODE)], memory));
        }
        None
    });
    harness.machine_hook = Some(capture);
    for (mode, expected) in [
        (0, "basic.advances: test\nbasic.advances_twice: test\n"),
        (1, "basic.advances: test\n"),
        (2, ""),
        (
            3,
            "basic.advances: test\nbasic.advances_twice: test\nbasic.other: test\n",
        ),
        (4, "basic.advances: test\n"),
        (5, "test result: ok. 0 passed; 0 failed; 0 ignored\n"),
        (
            6,
            "test basic.advances_twice ... ignored\ntest result: ok. 0 passed; 0 failed; 1 ignored\n",
        ),
        (7, "basic.advances: test\n"),
        (8, "basic.advances: test\n"),
        (9, "basic.advances_twice: test\nbasic.other: test\n"),
        (10, "test result: ok. 0 passed; 0 failed; 0 ignored\n"),
        (12, "basic.advances_twice: test\n"),
        (13, ""),
        (14, ""),
        (15, "test result: ok. 0 passed; 0 failed; 0 ignored\n"),
        (
            17,
            "basic.advances: test\nbasic.advances_twice: test\nbasic.other: test\n",
        ),
        (18, USAGE),
        (20, USAGE),
    ] {
        harness.reset_for_next_call(&mut memory);
        put(&mut memory, ARG_MODE, mode);
        assert_eq!(
            harness.invoke("__gugu_harness.gg", "main", &[], &mut memory),
            [0, 0]
        );
        assert_eq!(captured_stdout(&harness), expected, "mode {mode}");
    }
    check_argument_errors(
        &mut harness,
        &mut memory,
        ARG_MODE,
        &[
            (11, "error: --skip requires a non-empty filter\n"),
            (
                16,
                "error: --ignored and --include-ignored cannot be used together\n",
            ),
            (
                19,
                "error: unrecognized harness option `--lsit`; try --help\n",
            ),
        ],
    );
}

const SPAWNED: u64 = 512;
const RESULT_BYTES: u64 = 520;
const RESULTS: u64 = 640;
const PANIC: u64 = 832;

fn runner_scheduler(
    h: &mut Harness<'_>,
    call: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    match call {
        CallTarget::Instance(key) => match h.names.get(key).copied() {
            Some(("std/env.gg", "args")) => {
                Some(h.invoke("reports.gg", "runner_args", &[], memory))
            }
            Some(("std/runtime/scheduler.gg", "subtree_group_new")) => {
                Some(vec![word(memory, SPAWNED) + 1])
            }
            Some(("std/runtime/scheduler.gg", "subtree_group_attach")) => Some(vec![]),
            Some(("std/runtime/scheduler.gg", "subtree_group_pending")) => Some(vec![0]),
            Some(("std/runtime/scheduler.gg", "subtree_group_panics")) => {
                // 只有 zeta 的分离后代失败，顶层消息本身符合预期。
                Some(vec![u64::from(args[0] == 6)])
            }
            _ => None,
        },
        CallTarget::Runtime(RuntimeCall::Spawn) => {
            let id = word(memory, SPAWNED) + 1;
            put(memory, SPAWNED, id);
            Some(vec![id])
        }
        CallTarget::Runtime(RuntimeCall::JoinWait) => {
            assert_eq!(word(memory, SPAWNED), 6);
            if matches!(args[0], 4 | 6) {
                // epsilon 和 zeta 的 panic 由调度替身返回，不在测试进程内展开。
                return Some(vec![2]);
            }
            let slot = RESULTS + (args[0] - 1) * 16;
            let end = slot + word(memory, RESULT_BYTES);
            memory.copy_within(slot as usize..end as usize, args[1] as usize);
            Some(vec![1])
        }
        CallTarget::Runtime(RuntimeCall::JoinPanic) => Some(vec![PANIC]),
        _ => None,
    }
}

#[test]
fn result_details_follow_test_names_even_when_workers_finish_out_of_order() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file_test(
        "reports.gg",
        include_str!("fixtures/test_result_reports.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut h = Harness::new(&output);
    let mut memory = vec![0; 262144];
    h.machine_hook = Some(capture);
    // 调度替身不提供调用点，留空整个 Location，验证声明位置回退。
    put(&mut memory, PANIC, PANIC + 64);
    put(&mut memory, PANIC + 8, 6);
    memory[(PANIC + 64) as usize..(PANIC + 70) as usize].copy_from_slice(b"actual");
    // 先逆序完成四个正常返回的包装器，再让调度器替身在 join 时按 id 交回结果。
    for (slot, wrapper) in [
        (4, "__gugu_wrap_5"),
        (2, "__gugu_wrap_2"),
        (1, "__gugu_wrap_1"),
        (0, "__gugu_wrap_0"),
    ] {
        let result = h.invoke("__gugu_harness.gg", wrapper, &[], &mut memory);
        assert!((1..=2).contains(&result.len()), "详情应直接返回");
        put(&mut memory, RESULT_BYTES, result.len() as u64 * 8);
        for (index, value) in result.into_iter().enumerate() {
            put(&mut memory, RESULTS + slot * 16 + index as u64 * 8, value);
        }
    }
    assert_eq!(captured_stdout(&h), "");
    h.call_hook = Some(runner_scheduler);
    assert_eq!(
        h.invoke("__gugu_harness.gg", "main", &[], &mut memory),
        [1, 5]
    );
    assert_eq!(
        captured_stdout(&h),
        concat!(
            "test reports.alpha ... FAILED\n    returned Err: one\n",
            "    at: reports.gg:8:4\n",
            "test reports.beta ... ok\n",
            "test reports.delta ... FAILED\n",
            "    expected panic, but none occurred\n    expected: wanted\n",
            "    at: reports.gg:15:4\n",
            "test reports.epsilon ... FAILED\n",
            "    panic message mismatch\n    expected: wanted\n    panic: actual\n",
            "    at: reports.gg:19:4\n",
            "test reports.gamma ... ignored\n",
            "test reports.omega ... FAILED\n    returned Err: \n",
            "    at: reports.gg:26:4\n",
            "test reports.zeta ... FAILED\n    未处理的分离协程 panic: 1\n",
            "    at: reports.gg:31:4\n",
            "test result: FAILED. 1 passed; 5 failed; 1 ignored\n",
        )
    );
}

#[test]
fn should_panic_expectations_decode_literals_once_and_distinguish_empty_from_missing() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file_test(
        "expected.gg",
        include_str!("fixtures/test_expectation_strings.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut h = Harness::new(&output);
    let mut memory = vec![0; 65536];
    for (index, (flags, expected)) in [
        (2, ""),
        (6, ""),
        (0, ""),
        (6, "page \"tea\""),
        (6, "a\\b"),
        (6, "A\nB\tC"),
        (6, "茶"),
    ]
    .into_iter()
    .enumerate()
    {
        let index = [index as u64];
        assert_eq!(
            h.invoke(
                "__gugu_harness.gg",
                "__gugu_test_flags",
                &index,
                &mut memory
            ),
            [flags]
        );
        let value = h.invoke(
            "__gugu_harness.gg",
            "__gugu_test_expect",
            &index,
            &mut memory,
        );
        let [at, len] = value.as_slice() else {
            panic!("期望值应为字符串")
        };
        assert_eq!(
            &memory[*at as usize..(*at + *len) as usize],
            expected.as_bytes()
        );
    }
}

pub(super) fn check_argument_errors(
    harness: &mut Harness<'_>,
    memory: &mut Vec<u8>,
    mode_slot: u64,
    cases: &[(u64, &str)],
) {
    for &(mode, message) in cases {
        harness.reset_for_next_call(memory);
        put(memory, mode_slot, mode);
        assert_eq!(
            harness.invoke("__gugu_harness.gg", "main", &[], memory),
            [1, 1]
        );
        assert_eq!(harness.calls.len(), 1);
        assert_eq!(harness.calls[0].0, 2);
        assert_eq!(
            harness.calls[0].1,
            message.bytes().map(u64::from).collect::<Vec<_>>()
        );
    }
}
