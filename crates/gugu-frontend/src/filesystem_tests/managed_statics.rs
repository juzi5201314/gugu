use super::harness::{Harness, put, word};
use super::{CompileRequest, Compiler, TargetName};
use crate::lir::body::{CallTarget, Op, RuntimeCall};

const PROCESSOR: u64 = 4096;
const ROOTS: u64 = 8192;
const SCAN: u64 = 40960;

fn protocol() -> (crate::frontend::FrontendOutput, crate::lir::Validated) {
    use crate::frontend::{PrefixMode, SourceInput, cfg::CfgContext};
    let target = TargetName::X86_64Linux;
    let queries = crate::QueryEngine::new();
    let mut sources = crate::SourceMap::new(vec![
        crate::SourceSnapshot::from_str("main.gg", include_str!("fixtures/managed_statics.gg"))
            .unwrap(),
    ])
    .unwrap();
    let resources =
        crate::runtime::RuntimeResources::new(crate::testing::provider().artifact(target).unwrap())
            .with_runtime_roots();
    let frontend = crate::frontend::bootstrap_with(
        SourceInput::Sources {
            packages: &[],
            source_map: &mut sources,
            entry: "main.gg",
            source_root: "",
            package_identity: "single-file",
            require_main: true,
            cfg: &CfgContext::target_only(target),
            external_packages: &Default::default(),
            embed: None,
        },
        &queries,
        resources,
        PrefixMode::Install,
    )
    .unwrap();
    let lir = crate::lir::build(
        &frontend.hir,
        &frontend.gir,
        &frontend.mono,
        target,
        crate::CompressionPolicyV1::disabled(),
        &crate::backend::x64::oracle::X64Oracle::new(target.descriptor().cpu_baseline),
        &queries,
        &sources,
        (&frontend.installed, resources.prebuilt()),
    )
    .unwrap();
    (frontend, lir)
}

fn calls(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    if *target != CallTarget::Runtime(RuntimeCall::StaticRootRegister) {
        return None;
    }
    assert_eq!(word(memory, args[0]), 0, "根登记先于初始化值发布");
    let before = roots(harness, memory).len();
    let result = harness.invoke(
        "std/runtime/scheduler.gg",
        "static_root_register",
        args,
        memory,
    );
    assert_eq!(
        roots(harness, memory).len(),
        before,
        "未发布的槽不能参与扫描"
    );
    Some(result)
}

fn roots(harness: &mut Harness<'_>, memory: &mut Vec<u8>) -> Vec<(u64, u64)> {
    put(memory, SCAN, 0);
    put(memory, SCAN + 8, 0);
    let count = harness.invoke(
        "std/runtime/roots.gg",
        "gc_visit_dynamic_roots",
        &[PROCESSOR, SCAN, 16],
        memory,
    )[0];
    (0..count)
        .map(|index| {
            let record = SCAN + 96 + index * 32;
            (word(memory, record), word(memory, record + 16))
        })
        .collect()
}

#[test]
fn managed_static_roots_follow_initialization_mutation_and_enum_tags() {
    let (frontend, lir) = protocol();
    let mut harness = Harness::from_bodies(frontend.hir.module(), lir.bodies());
    harness.set_sizes(&frontend.gir);
    harness.metadata = Some(
        crate::frontend::gc::derive(
            &frontend.mono.universe,
            &frontend.gir,
            frontend.hir.module(),
        )
        .unwrap(),
    );
    harness.call_hook = Some(calls);
    harness.heap = 131072;
    let mut memory = vec![0; 1048576];
    put(&mut memory, harness.current + 16, PROCESSOR);
    put(&mut memory, PROCESSOR + 4064, ROOTS);
    put(&mut memory, PROCESSOR + 3608, 32768);
    put(&mut memory, PROCESSOR + 4048, 65536);
    put(&mut memory, PROCESSOR + 4056, 131072);
    put(&mut memory, PROCESSOR + 3840, 131072);
    put(&mut memory, ROOTS, 16);

    assert!(roots(&mut harness, &mut memory).is_empty());
    assert_eq!(harness.invoke("main.gg", "name_len", &[], &mut memory), [4]);
    let original = roots(&mut harness, &mut memory);
    assert_eq!(original.len(), 1);
    harness.invoke("main.gg", "replace_name", &[], &mut memory);
    assert_eq!(harness.invoke("main.gg", "name_len", &[], &mut memory), [7]);
    let replaced = roots(&mut harness, &mut memory);
    assert_eq!(replaced.len(), 1, "读写不能重复登记静态根");
    assert_eq!(replaced[0].0, original[0].0, "静态值槽地址保持稳定");
    assert_ne!(replaced[0].1, original[0].1, "根读取当前字符串载荷");
    harness.invoke("main.gg", "append_name", &[], &mut memory);
    assert_eq!(harness.invoke("main.gg", "name_len", &[], &mut memory), [8]);
    let appended = roots(&mut harness, &mut memory);
    assert_eq!(appended.len(), 1, "方法通过安全引用修改同一静态根");
    assert_eq!(appended[0].0, replaced[0].0);
    assert_ne!(appended[0].1, replaced[0].1);

    assert_eq!(
        harness.invoke("main.gg", "pair_len", &[], &mut memory),
        [11]
    );
    assert_eq!(
        harness.invoke("main.gg", "optional_len", &[], &mut memory),
        [8]
    );
    assert_eq!(
        harness.invoke("main.gg", "local_len", &[], &mut memory),
        [5]
    );
    assert_eq!(roots(&mut harness, &mut memory).len(), 4);
    harness.invoke("main.gg", "clear_optional", &[], &mut memory);
    assert_eq!(
        harness.invoke("main.gg", "optional_len", &[], &mut memory),
        [0]
    );
    assert_eq!(
        roots(&mut harness, &mut memory).len(),
        3,
        "仅扫描当前枚举变体"
    );
    let table = word(&memory, PROCESSOR + 4064);
    assert_eq!(word(&memory, table + 8), 4, "空变体保留静态槽登记");
    // 私有服务只保存无环境的入口；不允许在轮询或关闭时登记多余静态根。
    let declarations = lir
        .bodies()
        .iter()
        .filter(|body| {
            body.instructions.iter().any(|inst| {
                matches!(&inst.op, Op::Call(call)
            if call.target == CallTarget::Runtime(RuntimeCall::StaticRootRegister))
            })
        })
        .count() as u64;
    assert_eq!(declarations, 5);
    assert_eq!(word(&memory, table), 256 + declarations);
    assert_eq!(
        harness.invoke("main.gg", "captured_static", &[], &mut memory),
        [11],
        "返回后的闭包共同修改同一个局部静态字符串"
    );
    assert_eq!(roots(&mut harness, &mut memory).len(), 4);
    assert_eq!(word(&memory, table + 8), 5, "闭包创建不能重复登记静态槽");
}

#[test]
fn erased_handle_descriptors_trace_environment_and_data_but_not_code_or_tables() {
    fn record(
        harness: &mut Harness<'_>,
        target: &CallTarget,
        args: &[u64],
        memory: &mut Vec<u8>,
    ) -> Option<Vec<u64>> {
        let result = calls(harness, target, args, memory)?;
        harness.calls.push((args[0], args.to_vec()));
        Some(result)
    }

    let output = Compiler::shared()
        .for_interpreter(&[
            ("std/runtime/roots.gg", "gc_visit_dynamic_roots"),
            ("std/runtime/scheduler.gg", "static_root_register"),
        ])
        .compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            include_str!("fixtures/managed_handles.gg"),
            TargetName::X86_64Linux,
        ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    harness.metadata = output.interpreter_metadata.clone();
    harness.call_hook = Some(record);
    harness.heap = 131072;
    let mut memory = vec![0; 1048576];
    put(&mut memory, harness.current + 16, PROCESSOR);
    put(&mut memory, PROCESSOR + 4064, ROOTS);
    put(&mut memory, PROCESSOR + 3608, 32768);
    put(&mut memory, PROCESSOR + 4048, 65536);
    put(&mut memory, PROCESSOR + 4056, 131072);
    put(&mut memory, PROCESSOR + 3840, 131072);
    put(&mut memory, ROOTS, 16);

    let mut expected = Vec::new();
    for (function, answer, offset) in [("invoke", 42, 16), ("inspect", 19, 8), ("nested", 21, 24)] {
        assert_eq!(
            harness.invoke("main.gg", function, &[], &mut memory),
            [answer]
        );
        assert_eq!(
            harness.calls.len(),
            expected.len() + 1,
            "每个静态值只登记一次"
        );
        // initialized 占首字；Option 的判别值使闭包环境再向后移一字。
        let address = harness.calls.last().unwrap().0 + offset;
        let pointer = word(&memory, address);
        assert_ne!(pointer, 0);
        expected.push((address, pointer));
        assert_eq!(roots(&mut harness, &mut memory), expected);
    }
    harness.invoke("main.gg", "clear", &[], &mut memory);
    assert_eq!(harness.invoke("main.gg", "nested", &[], &mut memory), [0]);
    assert_eq!(roots(&mut harness, &mut memory), &expected[..2]);
}

fn compile_for(target: TargetName) {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/managed_statics.gg"),
        target,
    ));
    assert!(
        output.is_success(),
        "{target:?}: {:?}",
        output.diagnostics().items()
    );
}

#[test]
fn managed_statics_compile_for_windows() {
    compile_for(TargetName::X86_64Windows);
}

#[test]
fn managed_statics_compile_for_x64_macos() {
    compile_for(TargetName::X86_64Macos);
}

#[test]
fn managed_statics_compile_for_a64_linux() {
    compile_for(TargetName::Aarch64Linux);
}

#[test]
fn managed_statics_compile_for_a64_macos() {
    compile_for(TargetName::Aarch64Macos);
}
