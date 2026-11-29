//! 固定报告输入执行生产 fatal 入口，不启动真实进程。
use super::harness::{Harness, runtime_bodies};
use crate::runtime::RuntimeMachineOp;

#[derive(Debug)]
struct RuntimeExit(u64);

#[expect(clippy::ptr_arg, reason = "签名需与 machine_hook 一致")]
fn machine(
    h: &mut Harness<'_>,
    op: RuntimeMachineOp,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Vec<u64> {
    match op {
        RuntimeMachineOp::ReportWrite => {
            assert_eq!(args[0], 2);
            h.calls.push((
                2,
                memory[args[1] as usize..(args[1] + args[2]) as usize]
                    .iter()
                    .map(|byte| u64::from(*byte))
                    .collect(),
            ));
            vec![args[2]]
        }
        RuntimeMachineOp::ProcessExit => std::panic::panic_any(RuntimeExit(args[0])),
        other => panic!("未登记的报告机器边界 {other:?}"),
    }
}

#[test]
fn allocation_fatal_emits_configured_report_before_exit() {
    let (hir, bodies) = runtime_bodies();
    for mode in 0..3 {
        let mut h = Harness::from_bodies(hir, bodies);
        h.machine_hook = Some(machine);
        let mut memory = vec![0; 65536];
        h.invoke("std/runtime/report.gg", "init", &[mode], &mut memory);
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            h.invoke("std/runtime/heap.gg", "heap_fail", &[], &mut memory)
        }))
        .expect_err("fatal 必须终止");
        assert_eq!(
            failed
                .downcast_ref::<RuntimeExit>()
                .expect("进程退出边界")
                .0,
            2
        );
        assert_eq!(h.calls.len(), if mode == 2 { 2 } else { 1 });
        let reports: Vec<String> = h
            .calls
            .iter()
            .map(|(_, bytes)| {
                String::from_utf8(bytes.iter().map(|byte| *byte as u8).collect()).unwrap()
            })
            .collect();
        if mode != 1 {
            assert_eq!(
                reports[0],
                "termination[runtime-invariant]: GC allocation invariant failed\n  = exit: runtime-failure (2)\n"
            );
        }
        if mode != 0 {
            assert_eq!(
                reports.last().unwrap(),
                "{\"schema\":\"gugu-runtime-report-v1\",\"event\":\"termination\",\"class\":\"runtime-failure\",\"reason\":\"runtime-invariant\",\"message\":\"GC allocation invariant failed\",\"location\":null,\"backtrace\":[],\"exit_code\":2}\n"
            );
        }
    }
}
