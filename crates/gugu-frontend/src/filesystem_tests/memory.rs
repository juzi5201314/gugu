use super::{CompileRequest, Compiler, TargetName, harness::Harness};
use crate::lir::body::{CallTarget, RuntimeCall};

#[test]
fn arena_constructor_aliases_preserve_argument_counts() {
    let output = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/arena_invalid_arguments.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(!output.is_success());
    assert_eq!(
        output
            .diagnostics()
            .items()
            .iter()
            .filter(|error| { error.message().contains("个容量实参") })
            .count(),
        4,
        "{:?}",
        output.diagnostics().items()
    );
}

#[test]
fn arena_constructors_and_inferred_allocations_reach_x64_image() {
    arena_constructors_and_inferred_allocations(TargetName::X86_64Linux);
}

#[test]
fn arena_constructors_and_inferred_allocations_reach_a64_image() {
    arena_constructors_and_inferred_allocations(TargetName::Aarch64Macos);
}

fn arena_constructors_and_inferred_allocations(target: TargetName) {
    let output = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/arena_inferred_allocations.gg"),
        target,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(output.image_plan().is_some());
    let mut harness = Harness::new(&output);
    harness.call_hook = Some(arena_calls);
    let mut memory = vec![0; 65536];
    assert_eq!(harness.invoke("main.gg", "answer", &[], &mut memory), [42]);
    let constructors: Vec<_> = harness
        .calls
        .iter()
        .filter(|(kind, _)| *kind == 0)
        .map(|(_, args)| args.as_slice())
        .collect();
    assert_eq!(constructors, [&[0, 0], &[32, 0], &[0, 1], &[64, 1]]);
    for kind in [1, 2] {
        assert_eq!(
            harness
                .calls
                .iter()
                .filter(|(call, _)| *call == kind)
                .count(),
            2
        );
    }
}

#[expect(clippy::ptr_arg, reason = "签名需与 call_hook 一致")]
fn arena_calls(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    use super::harness::{put, word};
    match target {
        CallTarget::Runtime(RuntimeCall::ArenaNew) => {
            assert_eq!(args.len(), 2);
            let region = harness.allocate(memory, 16);
            put(memory, region, args[1]);
            harness.calls.push((0, args.to_vec()));
            Some(vec![region])
        }
        CallTarget::Runtime(call @ (RuntimeCall::ArenaAlloc | RuntimeCall::ArenaAllocSync)) => {
            assert_eq!(args.len(), 4);
            let shared = u64::from(*call == RuntimeCall::ArenaAllocSync);
            assert_eq!(word(memory, args[0]), shared);
            assert_eq!(&args[2..], &[8, 8]);
            harness.calls.push((1 + shared, args.to_vec()));
            Some(vec![harness.allocate(memory, 8)])
        }
        _ => None,
    }
}

#[test]
fn listener_async_capture_reaches_a64_image() {
    resource_captures_reach_a64_image(include_str!("fixtures/resource_listener_capture.gg"));
}

#[test]
fn file_managed_closures_reach_a64_image() {
    resource_captures_reach_a64_image(include_str!("fixtures/resource_file_captures.gg"));
}

fn resource_captures_reach_a64_image(source: &str) {
    let output = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::Aarch64Macos,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(output.image_plan().is_some());
}

#[test]
fn captured_resource_cell_keeps_one_lease_until_its_environment_dies() {
    use super::harness::{put, word};
    let protocol = super::process::protocol_source(
        TargetName::X86_64Linux,
        include_str!("fixtures/resource_file_captures.gg"),
    );
    let mut harness = protocol.harness();
    let mut memory = vec![0; 262144];
    harness.park_hook = Some(complete_captured_file_close);
    for asynchronous in [false, true] {
        harness.reset_for_next_call(&mut memory);
        put(&mut memory, 64, 1024);
        // 一份外部租约和一份移交给 File 参数的租约；捕获不应增加第三份。
        put(&mut memory, 1024, 2);
        put(&mut memory, 1024 + 64, 42);
        put(&mut memory, 1024 + 72, 1);
        let function = if asynchronous {
            "close_async"
        } else {
            "file_closure"
        };
        let value = harness.invoke("main.gg", function, &[64], &mut memory);
        assert_eq!(word(&memory, 1024), 2, "创建者退出后捕获槽仍持有租约");
        assert!(harness.close_requests.is_empty());
        if asynchronous {
            assert_eq!(word(&memory, 1032) & 1, 1, "async 发布标记共享控制页");
            harness.run_scheduled(0, &mut memory);
        } else {
            assert_eq!(
                harness.invoke("main.gg", "call_twice", &value, &mut memory),
                [1]
            );
        }
        assert_eq!(harness.close_requests.len(), 1, "显式关闭共享同一控制页");
        assert_eq!(harness.close_requests[0][..2], [1024, 42]);
        assert_eq!(word(&memory, 1024), 2, "调用结束不能释放仍被环境持有的槽");
        harness.collect_unreachable_resources(&mut memory);
        assert_eq!(word(&memory, 1024), 1, "不可达环境仅释放一次捕获槽租约");
        harness.collect_unreachable_resources(&mut memory);
        assert_eq!(word(&memory, 1024), 1, "重复收集不能再次释放资源");
    }
}

#[expect(clippy::ptr_arg, reason = "签名需与 park_hook 一致")]
fn complete_captured_file_close(harness: &mut Harness<'_>, memory: &mut Vec<u8>) {
    use super::harness::{put, word};
    let control = harness.close_requests.last().unwrap()[0];
    let state = word(memory, control + 8);
    put(memory, control + 8, state | 8);
}
