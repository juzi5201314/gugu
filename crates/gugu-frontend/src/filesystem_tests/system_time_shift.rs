//! 墙钟和单调时刻只对已保存纳秒做带边界的时长位移。
use super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn check_api(method: &str) {
    let source = format!(
        "use std.time.{{Duration, SystemTime}}\nfn main() {{ let saved = SystemTime::now(); let shifted: Option[SystemTime] = saved.{method}(Duration::from_nanos(1)); _ = shifted }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{method}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn system_time_checked_add_api() {
    check_api("checked_add");
}

#[test]
fn system_time_checked_sub_api() {
    check_api("checked_sub");
}

fn check_values(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/system_time_shift.gg"),
        target,
    ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    harness.now = 1000;
    harness.clock_step = 17;
    assert_eq!(
        harness.invoke("main.gg", "instant_boundaries", &[], &mut memory),
        [1],
        "{target}: instant"
    );
    assert_eq!(harness.now, 1017, "仅显式 Instant::now 采样一次");
    harness.reset_for_next_call(&mut memory);
    harness.machine_hook = Some(|harness, op, args, _| {
        assert_eq!(op, crate::runtime::RuntimeMachineOp::WallNanos);
        assert!(args.is_empty());
        let (_, sample, _) = harness.script.pop_front().expect("仅一次显式墙钟采样");
        vec![sample]
    });
    harness.script.push_back((0, 1000, 0));
    assert_eq!(
        harness.invoke("main.gg", "wall_boundaries", &[], &mut memory),
        [1],
        "{target}: wall"
    );
    assert!(harness.script.is_empty(), "恰好一次显式墙钟采样");
    assert_eq!(harness.now, 1017, "墙钟位移不采样单调时钟");
}

#[test]
fn system_time_shift_x64() {
    check_values(TargetName::X86_64Linux);
}

#[test]
fn system_time_shift_a64() {
    check_values(TargetName::Aarch64Linux);
}
