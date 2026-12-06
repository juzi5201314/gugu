//! 在真实用户程序上比较 A64 函数表安装与全部函数现算，覆盖两种平台与优化目标。
use std::sync::LazyLock;

use crate::{CompileRequest, Compiler, OptimizationGoal, RuntimeArtifactV1, TargetName, runtime};

#[derive(Debug)]
struct DerivedFunctions;

fn without_functions(target: TargetName) -> RuntimeArtifactV1 {
    let mut artifact = crate::testing::provider().artifact(target).unwrap().clone();
    artifact
        .payload
        .prebuilt
        .as_mut()
        .unwrap()
        .functions
        .clear();
    artifact
}

impl runtime::RuntimeArtifactProvider for DerivedFunctions {
    fn artifact(
        &self,
        target: TargetName,
    ) -> Result<&'static RuntimeArtifactV1, runtime::RuntimeArtifactError> {
        static LINUX: LazyLock<RuntimeArtifactV1> =
            LazyLock::new(|| without_functions(TargetName::Aarch64Linux));
        static MACOS: LazyLock<RuntimeArtifactV1> =
            LazyLock::new(|| without_functions(TargetName::Aarch64Macos));
        Ok(match target {
            TargetName::Aarch64Linux => &LINUX,
            TargetName::Aarch64Macos => &MACOS,
            _ => unreachable!("A64 等价性回归只使用 A64 目标"),
        })
    }
}

fn assert_equivalent(target: TargetName, goal: OptimizationGoal) {
    let source = include_str!("filesystem_tests/fixtures/atomic.gg");
    let request =
        || CompileRequest::single_file("main.gg", source, target).with_optimization_goal(goal);
    let installed = Compiler::shared().compile_full_for_test(request());
    let derived = Compiler::with_artifacts(&DerivedFunctions).compile_full_for_test(request());
    assert!(
        installed.is_success(),
        "{:?}",
        installed.diagnostics().items()
    );
    assert!(derived.is_success(), "{:?}", derived.diagnostics().items());
    assert_eq!(installed.gir_fingerprint(), derived.gir_fingerprint());
    assert_eq!(installed.lir_fingerprint(), derived.lir_fingerprint());
    assert_eq!(
        installed.runtime_raw_fingerprint(),
        derived.runtime_raw_fingerprint()
    );
    let installed_lir = installed.lir.as_ref().unwrap();
    assert!(installed_lir.installed().iter().any(|installed| *installed));
    assert!(
        derived
            .lir
            .as_ref()
            .unwrap()
            .installed()
            .iter()
            .all(|installed| !installed)
    );
    let installed_program = installed.a64_program().unwrap();
    let derived_program = derived.a64_program().unwrap();
    assert!(
        installed_program.world.installed_functions > 0,
        "必须实际跳过 A64 选指与分配"
    );
    assert_eq!(derived_program.world.installed_functions, 0);
    assert_eq!(
        installed_program.image, derived_program.image,
        "链接后完整镜像必须逐字节相等"
    );
    assert_eq!(
        installed_program.world.sections, derived_program.world.sections,
        "机器码、常量、栈图与 CFA 必须一致"
    );
    assert_eq!(
        installed_program.world.relocations,
        derived_program.world.relocations
    );
    let artifact = crate::testing::provider().artifact(target).unwrap();
    let prebuilt = artifact.payload.prebuilt.as_ref().unwrap();
    let functions = prebuilt.functions_for(goal);
    assert!(!functions.is_empty());
    assert!(
        functions.iter().all(|entry| !entry.analysis.is_empty()
            && !entry.lir.is_empty()
            && entry.x64.is_empty())
    );
    assert!(functions.iter().any(|entry| !entry.a64.is_empty()));
    assert_rejects_changed_body(installed_lir, prebuilt, target);
    let mut invalid = prebuilt.clone();
    invalid
        .function_revisions
        .iter_mut()
        .find(|(name, _)| name == "a64.codegen")
        .unwrap()
        .1 += 1;
    assert!(
        crate::backend::a64::installed::Functions::new(
            installed_lir,
            &Default::default(),
            Some(&invalid),
        )
        .is_err(),
        "A64 revision 不符必须拒绝安装"
    );
}

fn assert_rejects_changed_body(
    lir: &crate::lir::Validated,
    prebuilt: &runtime::RuntimePrebuiltV1,
    target: TargetName,
) {
    use crate::backend::a64::{
        codegen, foreign::Platform, glue::RuntimeBindings, installed::Functions,
    };
    let mut body = lir
        .bodies()
        .iter()
        .zip(lir.installed())
        .find(|(_, installed)| **installed)
        .unwrap()
        .0
        .clone();
    body.name.push_str("_changed");
    let error = codegen::build(codegen::BuildRequest {
        bodies: std::slice::from_ref(&body),
        entry: body.instance,
        platform: if target == TargetName::Aarch64Linux {
            Platform::Linux
        } else {
            Platform::Darwin
        },
        bindings: &RuntimeBindings {
            morestack_or_poll: "morestack".into(),
            safepoint_slow: "poll".into(),
            foreign: None,
        },
        definitions: &[],
        imports: &[],
        universe: None,
        functions: Some(Functions::new(lir, &Default::default(), Some(prebuilt)).unwrap()),
    })
    .unwrap_err();
    assert!(error.to_string().contains("安装 body 与冻结 LIR 不符"));
    assert!(error.1.is_some(), "安装失败应保留源 body 的诊断位置");
}

macro_rules! equivalence {
    ($name:ident, $target:ident, $goal:ident) => {
        #[test]
        fn $name() {
            assert_equivalent(TargetName::$target, OptimizationGoal::$goal);
        }
    };
}

equivalence!(linux_speed_installs_complete_functions, Aarch64Linux, Speed);
equivalence!(linux_size_installs_complete_functions, Aarch64Linux, Size);
equivalence!(macos_speed_installs_complete_functions, Aarch64Macos, Speed);
equivalence!(macos_size_installs_complete_functions, Aarch64Macos, Size);
