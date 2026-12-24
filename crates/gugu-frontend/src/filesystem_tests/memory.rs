use super::{CompileRequest, Compiler, TargetName, harness::Harness};
use crate::lir::body::{CallTarget, RuntimeCall};

fn check_slot_function(function: &str, call: &str) {
    let source = format!("use std.mem.{{{function}}}\nfn main() {{ {call} }}");
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn memory_slot_swap_exists_without_trait_bounds() {
    check_slot_function("swap", "let left = 1; let right = 2; swap(&left, &right)");
}

#[test]
fn memory_slot_replace_exists_without_trait_bounds() {
    check_slot_function("replace", "let value = 1; _ = replace(&value, 2)");
}

#[test]
fn memory_slot_take_exists_for_default_values() {
    check_slot_function("take", "let value = 1; _ = take(&value)");
}

#[test]
fn memory_slot_take_requires_default() {
    let source = "use std.mem.{take}\nstruct Missing { number: int }\nfn main() { let value = Missing { number: 1 }; _ = take(&value) }";
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidType
                && diagnostic
                    .message()
                    .contains("Missing 不满足 trait Default")
        }),
        "{:?}",
        compiled.diagnostics().items()
    );
}

fn check_memory_slots(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/memory_slots.gg"),
        target,
    ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| { diagnostic.severity() != crate::Severity::Warning }),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in [
        "scalar_slots",
        "argument_order",
        "ordinary_payloads",
        "cow_slots",
        "default_order",
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn memory_slot_values_x64() {
    check_memory_slots(TargetName::X86_64Linux);
}

#[test]
fn memory_slot_values_a64() {
    check_memory_slots(TargetName::Aarch64Linux);
}

#[test]
fn imported_embed_file_folds_constants_statics_and_tracks_content() {
    embed_file_updates(
        include_str!("fixtures/embed_imports.gg"),
        [402, 494],
        TargetName::X86_64Linux,
    );
}

#[test]
fn imported_embed_file_folds_windows_constants_statics_and_tracks_content() {
    embed_file_updates(
        include_str!("fixtures/embed_imports.gg"),
        [402, 494],
        TargetName::X86_64Windows,
    );
}

#[test]
fn imported_embed_file_updates_source_macros_in_shared_sessions() {
    embed_file_updates(
        include_str!("fixtures/embed_source_macro.gg"),
        [97, 120],
        TargetName::X86_64Linux,
    );
}

#[test]
fn imported_embed_file_updates_constant_read_failures_in_shared_sessions() {
    embed_file_failure_updates(include_str!("fixtures/embed_imports.gg"));
}

#[test]
fn imported_embed_file_updates_source_macro_read_failures_in_shared_sessions() {
    embed_file_failure_updates(include_str!("fixtures/embed_source_macro.gg"));
}

fn embed_file_failure_updates(program: &str) {
    let root = tempfile::Builder::new().prefix("embed_").tempdir().unwrap();
    let source = root.path().join("main.gg");
    std::fs::write(&source, program).unwrap();
    let check = |expected: &str| {
        let output = Compiler::shared().compile_sema_for_test(CompileRequest::single_file_path(
            &source,
            TargetName::X86_64Linux,
        ));
        assert!(!output.is_success());
        assert!(
            output
                .diagnostics()
                .items()
                .iter()
                .any(|error| error.message().contains(expected)),
            "{:?}",
            output.diagnostics().items()
        );
    };
    check("embed_file 无法解析");
    std::fs::create_dir(root.path().join("data.bin")).unwrap();
    check("embed_file 目标 `data.bin` 不是文件");
}

fn embed_file_updates(program: &str, expected: [u64; 2], target: TargetName) {
    let root = tempfile::Builder::new().prefix("embed_").tempdir().unwrap();
    let source = root.path().join("main.gg");
    let module = crate::logical_input_path(&source).expect("合法的嵌入文件示例路径");
    std::fs::write(&source, program).unwrap();
    let mut previous = None;
    for (bytes, expected) in [
        include_bytes!("fixtures/embed_data.txt").as_slice(),
        include_bytes!("fixtures/embed_changed_data.txt").as_slice(),
    ]
    .into_iter()
    .zip(expected)
    {
        std::fs::write(root.path().join("data.bin"), bytes).unwrap();
        let output = Compiler::shared()
            .compile_full_for_test(CompileRequest::single_file_path(&source, target));
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        let mut harness = Harness::new(&output);
        assert_eq!(
            harness.invoke(
                &module.to_string_lossy(),
                "answer",
                &[],
                &mut vec![0; 65536]
            ),
            [expected]
        );
        let key = output.action_key().expect("编译输入摘要");
        if let Some(previous) = previous.replace(key) {
            assert_ne!(previous, key, "嵌入字节变化必须使编译输入摘要失效");
        }
    }
}

#[test]
fn imported_embed_file_rejects_runtime_calls() {
    let output = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/embed_runtime.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        output.diagnostics().items().iter().any(|error| {
            error
                .message()
                .contains("embed_file 只能在 const/static 初始值等早期常量位置使用")
        }),
        "{:?}",
        output.diagnostics().items()
    );
}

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
        // 测试直接构造 File 控制页，先执行正常 open 路径负责的请求池与关闭回调登记。
        harness.invoke("std/runtime/fs_platform.gg", "state", &[0], &mut memory);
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
