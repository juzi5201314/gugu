//! 进程内执行生产 panic 分派与完成路径，仅替换报告和上下文切换边界。
use super::harness::{Harness, put, runtime_bodies, word};
use crate::backend::x64::unwind::{self, Landing, UnwindFunction};
use crate::runtime::{
    RuntimeMachineOp,
    coroutine::CoroutineCold,
    stackmap_codec::{self, CodeLayout, SafepointLayout},
};
use std::mem::offset_of;

const CORE: &str = "std/runtime/core.gg";
const STATE: u64 = 128;
const HOT: u64 = 2048;
const COLD: u64 = 3072;
const GROUP: u64 = 2304;
const PAYLOAD: u64 = 2560;
const PROCESSOR: u64 = 8192;
const MESSAGE: u64 = 3000;
const PATH: u64 = 3024;
const BASE: u64 = 1048576;
const PANIC_ARGS: [u64; 6] = [MESSAGE, 4, PATH, 7, 3, 5];
const TRACE: u64 = STATE + crate::runtime::entry::state::PANIC_TRACE;
const MAIN_RETURN: u64 = BASE + 0x1_0000_0000;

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
        RuntimeMachineOp::ContextRestore => {
            assert_eq!(args, [STATE + 40, HOT, PROCESSOR]);
            assert_eq!(word(memory, STATE + 104), 0, "完成展开后必须允许后续 panic");
            assert_eq!(word(memory, TRACE), 0, "展开结束时必须清理回溯");
            assert!(
                memory[(STATE + 704) as usize..(STATE + 752) as usize]
                    .iter()
                    .all(|byte| *byte == 0)
            );
            h.calls.push((0, args.to_vec()));
            vec![]
        }
        RuntimeMachineOp::ReportWrite => {
            assert_eq!(args[0], 2);
            h.calls.push((1, args.to_vec()));
            vec![args[2]]
        }
        RuntimeMachineOp::ProcessExit => std::panic::panic_any(RuntimeExit(args[0])),
        other => panic!("未登记的 panic 机器边界 {other:?}"),
    }
}

fn panic_metadata(memory: &mut [u8]) {
    let code = CodeLayout {
        code_rva: 4096,
        code_size: 64,
        frame_size: 8,
        unwind_index: 0,
        runtime_bridge: false,
        panic_landing: true,
        has_stack_interior: false,
    };
    let point = SafepointLayout {
        pc_offset: 8,
        kind: 0,
        dirty: false,
        copy_allowed: true,
        scan_allowed: true,
        slots: std::array::from_fn(|_| vec![0]),
        registers: [0; 5],
        typed: vec![],
        function: 0,
        slot_count: 1,
    };
    let maps = stackmap_codec::encode(&[code], &[(0, point)]).unwrap();
    let unwind = unwind::encode(
        super::TargetName::X86_64Linux,
        &[UnwindFunction::new(4096, 64, 8, &[], 0, 1, false)],
        &[Landing {
            pc_start: 0,
            pc_end: 8,
            landing_pc: 32,
            cleanup: u32::MAX,
        }],
        &[vec![]],
    )
    .unwrap();
    memory[4096..4096 + maps.len()].copy_from_slice(&maps);
    memory[6144..6144 + unwind.len()].copy_from_slice(&unwind);
    for (offset, value) in [
        (48, 4096),
        (56, BASE),
        (64, maps.len() as u64),
        (72, 6144),
        (80, unwind.len() as u64),
    ] {
        put(memory, PAYLOAD + offset, value);
    }
}

fn setup() -> (Harness<'static>, Vec<u8>) {
    let (hir, bodies) = runtime_bodies();
    let mut h = Harness::from_bodies(hir, bodies);
    h.machine_hook = Some(machine);
    h.heap = 24576;
    (h, panic_memory())
}

fn panic_memory() -> Vec<u8> {
    let mut memory = vec![0; 65536];
    for (at, value) in [
        (STATE, HOT),
        (STATE + 96, PROCESSOR),
        (STATE + 112, PAYLOAD),
        (HOT + 48, COLD),
        (PROCESSOR + 4048, 16384),
        (PROCESSOR + 4056, 24576),
        (PROCESSOR + 3840, 24576),
        (PROCESSOR + 4088, HOT),
    ] {
        put(&mut memory, at, value);
    }
    memory[MESSAGE as usize..MESSAGE as usize + 4].copy_from_slice(b"boom");
    memory[PATH as usize..PATH as usize + 7].copy_from_slice(b"test.gg");
    panic_metadata(&mut memory);
    memory
}

fn dispatch(h: &mut Harness<'_>, memory: &mut Vec<u8>) {
    let args: Vec<_> = PANIC_ARGS.into_iter().chain([BASE + 4104, STATE]).collect();
    assert_eq!(
        h.invoke(CORE, "panic_dispatch", &args, memory),
        [BASE + 4128]
    );
    assert_eq!(word(memory, STATE + 104), 1);
    for (index, expected) in PANIC_ARGS
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !matches!(index, 0 | 2))
    {
        assert_eq!(word(memory, STATE + 704 + index as u64 * 8), expected);
    }
    let message = word(memory, STATE + 704) as usize;
    let path = word(memory, STATE + 720) as usize;
    assert_eq!(&memory[message..message + 4], b"boom");
    assert_eq!(&memory[path..path + 7], b"test.gg");
}

#[test]
fn completed_panics_release_dispatch_state_for_later_coroutines() {
    let (mut h, mut memory) = setup();
    let mut records = Vec::new();
    for (index, (waiter, group, result)) in [(HOT, 0, 1), (0, GROUP, 2), (0, 0, 3), (HOT, 0, 1)]
        .into_iter()
        .enumerate()
    {
        // 冷记录位于元数据之后的保留区，每个场景使用独立协程。
        let cold = 32768 + index as u64 * std::mem::size_of::<CoroutineCold>() as u64;
        put(&mut memory, HOT + 48, cold);
        put(
            &mut memory,
            cold + offset_of!(CoroutineCold, join_waiter) as u64,
            waiter,
        );
        put(
            &mut memory,
            cold + offset_of!(CoroutineCold, subtree_group) as u64,
            group,
        );
        put(
            &mut memory,
            cold + offset_of!(CoroutineCold, payload_state) as u64,
            7,
        );
        dispatch(&mut h, &mut memory);
        let args: Vec<_> = PANIC_ARGS.into_iter().chain([STATE]).collect();
        assert_eq!(h.invoke(CORE, "panic_unwind", &args, &mut memory), [0]);
        assert_eq!(
            word(
                &memory,
                cold + offset_of!(CoroutineCold, payload_state) as u64
            ),
            1
        );
        assert_eq!(
            word(
                &memory,
                cold + offset_of!(CoroutineCold, panic_result) as u64
            ),
            result
        );
        assert_eq!(word(&memory, STATE + 752), 2);
        records.push(word(&memory, STATE + 88));
    }
    assert_eq!(word(&memory, GROUP + 8), 1);
    let state = crate::runtime::entry::state::DETACHED_PANICS;
    assert_eq!(word(&memory, STATE + state), 1);
    assert_eq!(
        word(&memory, STATE + crate::runtime::entry::state::CALLBACK),
        0,
        "分离 panic 不能占用回调队列锁"
    );
    assert_eq!(h.calls.iter().filter(|(kind, _)| *kind == 0).count(), 4);
    memory[MESSAGE as usize..MESSAGE as usize + 4].fill(0);
    memory[PATH as usize..PATH as usize + 7].fill(0);
    for record in records {
        let message = word(&memory, record) as usize;
        let path = word(&memory, record + 16) as usize;
        assert_eq!(&memory[message..message + 4], b"boom");
        assert_eq!(&memory[path..path + 7], b"test.gg");
        assert_eq!(
            (word(&memory, record + 32), word(&memory, record + 40)),
            (3, 5)
        );
    }
}

#[test]
fn a64_child_panic_publishes_record_in_return_mailbox() {
    use crate::runtime::coroutine::A64MorestackMailbox;
    const RECORD: u64 = 16384;
    const SYSTEM: u64 = 32768;
    let (hir, bodies) = super::harness::runtime_bodies_for(super::TargetName::Aarch64Linux);
    let mut h = Harness::from_bodies(hir, bodies);
    h.machine_hook = Some(|h, op, args, memory| {
        assert!(matches!(op, RuntimeMachineOp::ContextRestore));
        h.calls.push((0, args.to_vec()));
        let result = STATE + offset_of!(A64MorestackMailbox, return_value) as u64;
        assert_eq!(word(memory, result), RECORD, "恢复系统栈前必须交付异常句柄");
        assert_eq!(word(memory, STATE + 752), 2);
        vec![]
    });
    let mut memory = panic_memory();
    put(&mut memory, STATE + 48, SYSTEM);
    put(&mut memory, STATE + 104, 1);
    put(&mut memory, STATE + 704, RECORD + 48);
    put(
        &mut memory,
        COLD + offset_of!(CoroutineCold, join_waiter) as u64,
        HOT,
    );
    let args: Vec<_> = PANIC_ARGS.into_iter().chain([STATE]).collect();
    assert_eq!(h.invoke(CORE, "panic_unwind", &args, &mut memory), [0]);
    assert_eq!(h.calls, [(0, vec![SYSTEM, HOT, PROCESSOR])]);
}

#[test]
fn panic_during_active_unwind_remains_fatal() {
    let (mut h, mut memory) = setup();
    dispatch(&mut h, &mut memory);
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        dispatch(&mut h, &mut memory)
    }))
    .expect_err("展开尚未结束时的第二次 panic 必须 fatal");
    assert_eq!(
        failure
            .downcast_ref::<RuntimeExit>()
            .expect("必须退出进程")
            .0,
        2
    );
    assert_eq!(word(&memory, STATE + 104), 1);
    let report: Vec<_> = h
        .calls
        .iter()
        .flat_map(|(event, args)| {
            assert_eq!(*event, 1);
            &memory[args[1] as usize..(args[1] + args[2]) as usize]
        })
        .copied()
        .collect();
    assert!(report.starts_with(b"termination[panic-during-unwind]"));
}

#[test]
fn panic_continue_rejects_missing_landing_inside_known_function() {
    let (mut h, mut memory) = setup();
    dispatch(&mut h, &mut memory);
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.invoke(CORE, "panic_continue", &[BASE + 4112, STATE], &mut memory)
    }))
    .expect_err("已登记函数中的传播调用必须有 landing");
    assert_eq!(failure.downcast_ref::<RuntimeExit>().unwrap().0, 2);
    assert_eq!(word(&memory, STATE + 104), 1);
}

#[test]
fn caught_panic_preserves_payload_and_allows_another_unwind() {
    let compiled = super::Compiler::shared().compile_to_lir(super::CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/panic_catch.gg"),
        super::TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut h = Harness::new(&compiled);
    let mut memory = panic_memory();
    h.heap = 32768;
    h.machine_hook = Some(machine);
    h.current = HOT;
    put(&mut memory, HOT + 16, PROCESSOR);
    put(&mut memory, PROCESSOR + 4080, STATE);
    for _ in 0..2 {
        dispatch(&mut h, &mut memory);
        assert_eq!(
            h.invoke(CORE, "panic_continue", &[BASE + 4104, STATE], &mut memory),
            [BASE + 4128]
        );
        memory[MESSAGE as usize..MESSAGE as usize + 4].fill(0);
        memory[PATH as usize..PATH as usize + 7].fill(0);
        let record = h.invoke(CORE, "panic_take", &[], &mut memory)[0];
        assert_eq!(word(&memory, STATE + 104), 0);
        assert_eq!(word(&memory, record + 32), 3);
        assert_eq!(word(&memory, record + 40), 5);
        let message = word(&memory, record) as usize;
        assert_eq!(&memory[message..message + 4], b"boom");
        let path = word(&memory, record + 16) as usize;
        assert_eq!(&memory[path..path + 7], b"test.gg");
        memory[MESSAGE as usize..MESSAGE as usize + 4].copy_from_slice(b"boom");
        memory[PATH as usize..PATH as usize + 7].copy_from_slice(b"test.gg");
    }
    assert!(h.calls.is_empty(), "捕获与传播都不输出报告或结束协程");
}

fn catch_calls(
    h: &mut Harness<'_>,
    target: &crate::lir::body::CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    use crate::lir::body::{CallTarget, RuntimeCall};
    match target {
        CallTarget::Runtime(RuntimeCall::Panic) => {
            let arguments: Vec<_> = args.iter().copied().chain([BASE + 4104, STATE]).collect();
            h.invoke(CORE, "panic_dispatch", &arguments, memory);
            std::panic::panic_any(super::root_trace::InterpretedPanic);
        }
        CallTarget::Runtime(RuntimeCall::PanicTake) => {
            Some(h.invoke(CORE, "panic_take", &[], memory))
        }
        _ => None,
    }
}

#[test]
fn catch_runs_inner_defers_and_leaves_outer_scope_alive() {
    let compiled = super::Compiler::shared().compile_to_lir(super::CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/panic_catch.gg"),
        super::TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut h = Harness::new(&compiled);
    let mut memory = panic_memory();
    h.heap = 32768;
    h.current = HOT;
    h.call_hook = Some(catch_calls);
    h.machine_hook = Some(machine);
    put(&mut memory, HOT + 16, PROCESSOR);
    put(&mut memory, PROCESSOR + 4080, STATE);
    assert_eq!(h.invoke("main.gg", "probe", &[], &mut memory), [42]);
    assert_eq!(
        h.invoke("main.gg", "cleanup_value", &[], &mut memory),
        [123]
    );
    assert_eq!(h.invoke("main.gg", "nested", &[], &mut memory), [1]);
    assert_eq!(h.invoke("main.gg", "function_value", &[], &mut memory), [1]);
    assert_eq!(h.invoke("main.gg", "read_fields", &[], &mut memory), [705]);
    assert!(h.calls.is_empty(), "catch 不产生 panic 报告");
}

#[test]
fn channel_operation_failures_are_catchable_and_run_defers() {
    let compiled = super::Compiler::shared()
        .for_interpreter(&[])
        .compile_to_lir(super::CompileRequest::single_file(
            "main.gg",
            include_str!("fixtures/channel_panic.gg"),
            super::TargetName::X86_64Linux,
        ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut h = Harness::new(&compiled);
    let mut memory = panic_memory();
    h.heap = 49152;
    h.current = HOT;
    h.machine_hook = Some(machine);
    put(&mut memory, HOT + 16, PROCESSOR);
    put(&mut memory, PROCESSOR + 4080, STATE);
    h.call_hook = Some(channel_panic_calls);
    assert_eq!(h.invoke("main.gg", "probe", &[u64::MAX], &mut memory), [12]);
    let expected = [
        (9, b"channel capacity must not be negative".as_slice()),
        (14, b"close on closed channel"),
    ]
    .map(|(line, message)| (line, message.iter().copied().map(u64::from).collect()));
    assert_eq!(h.calls, expected);
}

fn channel_panic_calls(
    h: &mut Harness<'_>,
    target: &crate::lir::body::CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    use crate::lir::body::{CallTarget, RuntimeCall};
    match target {
        CallTarget::Runtime(RuntimeCall::Panic) => {
            let &[message, len, path, path_len, line, _column] = args else {
                panic!("通道 panic 必须传递消息与源码位置：{args:?}");
            };
            let bytes = &memory[message as usize..(message + len) as usize];
            assert_eq!(
                &memory[path as usize..(path + path_len) as usize],
                b"main.gg"
            );
            h.calls
                .push((line, bytes.iter().copied().map(u64::from).collect()));
        }
        CallTarget::Runtime(RuntimeCall::ChannelNew) => {
            assert_eq!(args[0], 1, "负容量不得进入分配")
        }
        _ => {}
    }
    catch_calls(h, target, args, memory)
        .or_else(|| super::concurrency::channel_calls(h, target, args, memory))
}

#[test]
fn catch_unwinds_function_and_vtable_adapters_at_suspend_return_sites() {
    let compiled =
        super::Compiler::shared().compile_full_for_test(super::CompileRequest::single_file(
            "main.gg",
            include_str!("fixtures/panic_catch.gg"),
            super::TargetName::X86_64Linux,
        ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let world = compiled.x64_world().unwrap();
    let mut h = Harness::new(&compiled);
    let mut memory = panic_memory();
    h.machine_hook = Some(machine);
    h.heap = 32768;
    let maps = memory.len() as u64;
    memory.extend_from_slice(&world.metadata.stackmap_section);
    let unwind = memory.len() as u64;
    memory.extend_from_slice(&world.metadata.unwind_section);
    for (offset, value) in [
        (48, maps),
        (64, world.metadata.stackmap_section.len() as u64),
        (72, unwind),
        (80, world.metadata.unwind_section.len() as u64),
    ] {
        put(&mut memory, PAYLOAD + offset, value);
    }
    put(&mut memory, STATE + 104, 1);
    let mut seen = [false; 2];
    for (kind, pc, range) in adapter_return_sites(&compiled) {
        let landing = h.invoke(CORE, "panic_continue", &[pc, STATE], &mut memory);
        assert!(range.contains(&landing[0]), "适配帧必须进入自己的清理落点");
        assert_eq!(word(&memory, STATE + 104), 1, "到 catch 前仍在展开");
        seen[kind] = true;
    }
    assert_eq!(seen, [true; 2], "fixture 必须覆盖函数值与动态接口适配帧");
    assert!(h.calls.is_empty(), "经过适配帧的 panic 不得被当作 fatal");
}

fn adapter_return_sites(compiled: &super::Compilation) -> Vec<(usize, u64, std::ops::Range<u64>)> {
    let world = compiled.x64_world().unwrap();
    let maps = stackmap_codec::decode_tables(&world.metadata.stackmap_section).unwrap();
    let h = Harness::new(compiled);
    let mut sites = Vec::new();
    for fragment in &world.fragments {
        let body = h.bodies[&fragment.instance];
        if !h
            .names
            .get(&fragment.instance)
            .is_some_and(|(path, _)| *path == "main.gg")
        {
            continue;
        }
        let kind = if body.name.ends_with("$function") {
            0
        } else if body.name.ends_with("$vtable") {
            1
        } else {
            continue;
        };
        let return_pcs: Vec<_> = fragment
            .sites
            .iter()
            .filter(|site| site.op == "Invoke")
            .flat_map(|site| site.call_return_pcs.iter().copied())
            .collect();
        let mut return_pcs = return_pcs;
        return_pcs.sort_unstable();
        return_pcs.dedup();
        for function in maps.functions.iter().filter(|function| {
            if function.code_size as usize != fragment.bytes.len()
                || function.frame_size != fragment.frame.frame_size
                || function.flags & 2 == 0
            {
                return false;
            }
            let start = function.safepoint_start as usize;
            let points = &maps.safepoints[start..start + function.safepoint_count as usize];
            let mut mapped: Vec<_> = points
                .iter()
                .filter(|point| point.kind == 2)
                .map(|point| point.pc_offset)
                .collect();
            mapped.sort_unstable();
            mapped.dedup();
            mapped == return_pcs
        }) {
            let start = function.safepoint_start as usize;
            let points = &maps.safepoints[start..start + function.safepoint_count as usize];
            for point in points.iter().filter(|point| point.kind == 2) {
                let base = BASE + function.code_rva;
                sites.push((
                    kind,
                    base + u64::from(point.pc_offset),
                    base..base + u64::from(function.code_size),
                ));
            }
        }
    }
    sites.sort_by_key(|(kind, pc, _)| (*kind, *pc));
    sites.dedup_by_key(|(kind, pc, _)| (*kind, *pc));
    sites
}

#[test]
fn windows_unhandled_panic_reports_named_frames_in_call_order() {
    let compiled =
        super::Compiler::shared().compile_full_for_test(super::CompileRequest::single_file(
            "main.gg",
            include_str!("fixtures/panic_backtrace.gg"),
            super::TargetName::X86_64Windows,
        ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let meta = &compiled.x64_world().unwrap().metadata;
    let maps = &meta.stackmap_section;
    let sites = panic_return_sites(maps);
    for (format, mode) in [(1, 0), (1, 1), (2, 2)] {
        let (output, status) =
            run_unhandled_panic(&compiled, maps, &meta.unwind_section, sites, format, mode);
        assert_eq!(status, 1);
        let mut records = output
            .lines()
            .filter(|line| line.starts_with('{'))
            .map(|line| {
                serde_json::from_str::<serde_json::Value>(line)
                    .expect("每个报告事件都是完整的一行 JSON")
            });
        let panic = records.next().unwrap();
        assert_eq!(panic["event"], "panic");
        assert_eq!(
            panic["location"],
            serde_json::json!({"file": "test.gg", "line": 3, "column": 5})
        );
        let expected = if mode == 0 {
            serde_json::json!([])
        } else {
            serde_json::json!(["inner", "outer", "main"])
        };
        assert_eq!(panic["backtrace"], expected);
        assert_eq!(records.next().unwrap()["event"], "termination");
        assert!(records.next().is_none());
        if format == 2 {
            assert!(output.contains("  = inner\n  = outer\n  = main\n"));
        }
    }
}

fn panic_return_sites(maps: &[u8]) -> [u64; 3] {
    let table = stackmap_codec::decode_tables(maps).unwrap();
    let read32 = |offset| u32::from_le_bytes(maps[offset..offset + 4].try_into().unwrap()) as usize;
    let directory = read32(28);
    assert_ne!(directory, 0, "Windows 镜像必须保留帧名目录");
    let names = directory + (table.functions.len() + 1) * 4;
    [b"inner".as_slice(), b"outer", b"main"].map(|name| {
        let id = (0..table.functions.len())
            .find(|id| {
                let entry = directory + id * 4;
                &maps[names + read32(entry)..names + read32(entry + 4)] == name
            })
            .unwrap();
        let function = &table.functions[id];
        let start = function.safepoint_start as usize;
        let end = start + function.safepoint_count as usize;
        let point = table.safepoints[start..end]
            .iter()
            .find(|point| point.kind == 0)
            .unwrap();
        BASE + function.code_rva + u64::from(point.pc_offset)
    })
}

fn run_unhandled_panic(
    compiled: &super::Compilation,
    maps: &[u8],
    unwind: &[u8],
    sites: [u64; 3],
    format: u64,
    mode: u64,
) -> (String, u64) {
    let mut h = Harness::new(compiled);
    h.heap = 32768;
    h.machine_hook = Some(|h, op, args, memory| match op {
        RuntimeMachineOp::ProcessExit => std::panic::panic_any(RuntimeExit(args[0])),
        _ => super::printing::capture(h, op, args, memory),
    });
    let mut memory = panic_memory();
    let section = memory.len() as u64;
    memory.extend_from_slice(maps);
    let unwind_section = memory.len() as u64;
    memory.extend_from_slice(unwind);
    for (offset, value) in [
        (48, section),
        (64, maps.len() as u64),
        (72, unwind_section),
        (80, unwind.len() as u64),
    ] {
        put(&mut memory, PAYLOAD + offset, value);
    }
    put(&mut memory, HOT + 48, STATE + 128);
    put(&mut memory, PAYLOAD + 40, MAIN_RETURN);
    h.invoke(
        "std/runtime/control.gg",
        "init_diagnostics",
        &[format, mode],
        &mut memory,
    );
    let args: Vec<_> = PANIC_ARGS.into_iter().chain([sites[0], STATE]).collect();
    assert_ne!(h.invoke(CORE, "panic_dispatch", &args, &mut memory), [0]);
    assert_eq!(word(&memory, TRACE), u64::from(mode != 0));
    for pc in sites[1..].iter().copied() {
        assert_ne!(
            h.invoke(CORE, "panic_continue", &[pc, STATE], &mut memory),
            [0]
        );
    }
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.invoke(CORE, "panic_continue", &[MAIN_RETURN, STATE], &mut memory)
    }))
    .expect_err("主协程展开后应以失败退出");
    let status = failure.downcast_ref::<RuntimeExit>().unwrap().0;
    let output = h
        .calls
        .iter()
        .flat_map(|(fd, bytes)| {
            assert_eq!(*fd, 2);
            bytes.iter().map(|&byte| byte as u8)
        })
        .collect();
    (String::from_utf8(output).unwrap(), status)
}
