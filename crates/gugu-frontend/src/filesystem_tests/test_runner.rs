use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, put, word},
    printing::{capture, captured_stdout},
};
use crate::lir::body::CallTarget;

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
