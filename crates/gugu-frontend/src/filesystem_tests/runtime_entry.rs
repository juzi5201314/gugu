use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, put},
    printing,
};
use crate::{lir::body::CallTarget, runtime::RuntimeMachineOp};

#[test]
fn main_adapter_receives_unit_x64() {
    main_adapter(
        TargetName::X86_64Linux,
        include_str!("fixtures/main_unit.gg"),
        None,
    );
}

#[test]
fn main_adapter_receives_unit_a64() {
    main_adapter(
        TargetName::Aarch64Macos,
        include_str!("fixtures/main_unit.gg"),
        None,
    );
}

#[test]
fn main_adapter_receives_ok_x64() {
    main_adapter(
        TargetName::X86_64Linux,
        include_str!("fixtures/main_ok.gg"),
        None,
    );
}

#[test]
fn main_adapter_receives_ok_a64() {
    main_adapter(
        TargetName::Aarch64Macos,
        include_str!("fixtures/main_ok.gg"),
        None,
    );
}

#[test]
fn main_adapter_receives_error_x64() {
    main_adapter(
        TargetName::X86_64Linux,
        include_str!("fixtures/main_error.gg"),
        Some("InvalidInput"),
    );
}

#[test]
fn main_adapter_receives_error_a64() {
    main_adapter(
        TargetName::Aarch64Macos,
        include_str!("fixtures/main_error.gg"),
        Some("InvalidInput"),
    );
}

#[test]
fn main_adapter_receives_ok_windows() {
    main_adapter(
        TargetName::X86_64Windows,
        include_str!("fixtures/main_ok.gg"),
        None,
    );
}

#[test]
fn main_adapter_receives_string_error_windows() {
    main_adapter(
        TargetName::X86_64Windows,
        include_str!("fixtures/main_same_span.gg"),
        Some("same-source-range"),
    );
}

fn stderr(harness: &Harness<'_>) -> Vec<u8> {
    harness
        .calls
        .iter()
        .flat_map(|(fd, bytes)| {
            assert_eq!(*fd, 2);
            bytes.iter().map(|byte| *byte as u8)
        })
        .collect()
}

fn main_adapter(target: TargetName, source: &str, error: Option<&str>) {
    let compiled =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", source, target));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let bodies = compiled.lir.as_ref().unwrap().bodies();
    let adapter = bodies
        .iter()
        .find(|body| body.name == "$entry")
        .expect("真实的 $entry LIR 函数");
    assert!(adapter.signature.sret.is_none());
    assert_eq!(adapter.params(adapter.entry).len(), 1);
    let mut harness = Harness::new(&compiled);
    harness.machine_hook = Some(printing::capture);
    let mut memory = vec![0; 262144];
    assert!(harness.run(adapter, &[], &mut memory).is_empty());
    assert_eq!(
        harness.invoke("std/runtime/report.gg", "exit_code", &[0], &mut memory),
        [u64::from(error.is_some())]
    );
    let output = stderr(&harness);
    if let Some(error) = error {
        assert_eq!(output, format!("{error}\ntermination[main-error]: main returned Err\n  = exit: program-failure (1)\n").as_bytes());
        harness.reset_for_next_call(&mut memory);
        harness.invoke("std/runtime/report.gg", "init", &[1], &mut memory);
        assert!(harness.run(adapter, &[], &mut memory).is_empty());
        let json = stderr(&harness);
        assert_eq!(json, format!("{error}\n{{\"schema\":\"gugu-runtime-report-v1\",\"event\":\"termination\",\"class\":\"program-failure\",\"reason\":\"main-error\",\"message\":\"main returned Err\",\"location\":null,\"backtrace\":[],\"exit_code\":1}}\n").as_bytes());
        assert_eq!(
            harness.invoke("std/runtime/report.gg", "exit_code", &[0], &mut memory),
            [1]
        );
    } else {
        assert!(output.is_empty());
    }
}

#[test]
fn idle_scheduler_keeps_live_coroutines_until_a_ready_event_x64() {
    idle_scheduler(TargetName::X86_64Linux);
}

#[test]
fn idle_scheduler_keeps_live_coroutines_until_a_ready_event_windows() {
    idle_scheduler(TargetName::X86_64Windows);
}

#[test]
fn idle_scheduler_keeps_live_coroutines_until_a_ready_event_a64() {
    idle_scheduler(TargetName::Aarch64Macos);
}

fn idle_scheduler(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/main_unit.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    harness.call_hook = Some(idle_calls);
    harness.machine_hook = Some(idle_wakeup);
    let mut memory = vec![0; 65536];
    put(&mut memory, 2048 + 4032, 1);
    assert_eq!(
        harness.invoke(
            "std/runtime/core.gg",
            "resume_with_io",
            &[512, 2048],
            &mut memory
        ),
        [1]
    );
    assert_eq!(harness.calls, [(1, vec![])]);
    harness.calls.clear();
    put(&mut memory, 2048 + 4032, 0);
    assert_eq!(
        harness.invoke(
            "std/runtime/core.gg",
            "resume_with_io",
            &[512, 2048],
            &mut memory
        ),
        [0]
    );
    assert!(harness.calls.is_empty());
}

fn idle_calls(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    _: &[u64],
    _: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    let CallTarget::Instance(key) = target else {
        return None;
    };
    match harness.names.get(key).copied()? {
        ("std/runtime/scheduler.gg", "resume_ready") => {
            Some(vec![u64::from(!harness.calls.is_empty())])
        }
        ("std/runtime/network_service.gg", "poll")
        | (
            "std/runtime/fs_platform.gg" | "std/runtime/timer.gg" | "std/runtime/signal.gg",
            "service",
        )
        | ("std/runtime/pressure.gg", "pressure_service")
        | ("std/runtime/scheduler.gg", "callback_service") => Some(vec![]),
        (
            "std/runtime/fs_platform.gg"
            | "std/runtime/network_service.gg"
            | "std/runtime/timer.gg"
            | "std/runtime/signal.gg",
            "pending",
        )
        | ("std/runtime/scheduler.gg", "callback_pending") => Some(vec![0]),
        _ => None,
    }
}

fn idle_wakeup(
    harness: &mut Harness<'_>,
    op: RuntimeMachineOp,
    args: &[u64],
    _: &mut Vec<u8>,
) -> Vec<u64> {
    assert_eq!(op, RuntimeMachineOp::SchedulerIdle);
    assert!(args.is_empty());
    harness.calls.push((1, vec![]));
    vec![]
}
