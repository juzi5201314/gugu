//! 构建期物化的 driver 段：GIR 层物化表之后，录制内建实例的函数表。
//!
//! 录制在刚物化的 artifact 上按安装模式编译 canonical 程序 `fn main() {}`：此时函数表为空，
//! 内建实例全部现算，产物与用户编译现算的结果同源。分析分片取自 GIR 层，LIR 层取 poll
//! 之后的 body，机器层取 world 装配之前的片段；入选规则由 [`frontend::functions::record`] 统一判定。

use std::collections::BTreeSet;

use crate::backend::{
    a64,
    x64::{self, codegen, glue::RuntimeGlueBindings, installed},
};
use crate::frontend::{self, PrefixMode, SourceInput, cfg::CfgContext, prebuild};
use crate::{MaterializeError, QueryEngine, RuntimeArtifactV1, RuntimeResources, SourceMap};
use crate::{SourceSnapshot, TargetName, lir, raw_model, runtime::RawPlanePolicyV1};

/// 把 source-only artifact 物化成带内建块派生表与函数表的 artifact。
pub fn materialize(
    target: TargetName,
    source: RuntimeArtifactV1,
) -> Result<RuntimeArtifactV1, MaterializeError> {
    materialize_functions(target, prebuild::materialize_tables(target, source)?)
}

/// 在已物化的基础表上录制函数表；输入的函数表必须为空。
pub fn materialize_functions(
    target: TargetName,
    mut artifact: RuntimeArtifactV1,
) -> Result<RuntimeArtifactV1, MaterializeError> {
    let mut functions = Vec::new();
    // 分析发生在优化目标分派之前；两档共用查询缓存，LIR key 仍包含各自的优化策略。
    let queries = QueryEngine::new();
    for goal in [
        crate::OptimizationGoal::Speed,
        crate::OptimizationGoal::Size,
    ] {
        functions.extend(
            record_functions(&artifact, target, goal, &queries)
                .map_err(MaterializeError::Derive)?,
        );
    }
    let prebuilt = artifact
        .payload
        .prebuilt
        .as_mut()
        .expect("物化表刚写入 artifact");
    prebuilt.function_revisions = frontend::functions::revisions();
    prebuilt
        .function_revisions
        .extend(lir::installed::revisions());
    prebuilt
        .function_revisions
        .extend(match target.descriptor().arch {
            crate::target::Architecture::Aarch64 => a64::installed::revisions(),
            _ => installed::revisions(),
        });
    prebuilt
        .function_revisions
        .sort_unstable_by(|left, right| left.0.cmp(&right.0));
    prebuilt.functions = functions;
    artifact.validate()?;
    Ok(artifact)
}

/// 编译 canonical 程序并录制内建实例的函数表。
fn record_functions(
    artifact: &RuntimeArtifactV1,
    target: TargetName,
    goal: crate::OptimizationGoal,
    queries: &QueryEngine,
) -> Result<Vec<crate::RuntimeFunctionArtifactV1>, Vec<crate::Diagnostic>> {
    let resources = RuntimeResources::new(artifact)
        .with_optimization_goal(goal)
        .with_runtime_roots();
    let prebuilt = resources.prebuilt().expect("物化表刚写入 artifact");
    let cfg = CfgContext::target_only(target);
    let mut source_map = SourceMap::new(vec![
        SourceSnapshot::from_str("main.gg", "fn main() {}\n").expect("canonical 程序是合法快照"),
    ])
    .expect("canonical 程序的源码表合法");
    let output = frontend::bootstrap_with(
        SourceInput::Sources {
            packages: &[],
            source_map: &mut source_map,
            entry: "main.gg",
            source_root: "",
            package_identity: "single-file",
            require_main: true,
            cfg: &cfg,
            external_packages: &BTreeSet::new(),
            embed: None,
        },
        queries,
        resources,
        PrefixMode::Install,
    )?;
    let lir = lir::build(
        &output.hir,
        &output.gir,
        &output.mono,
        target,
        lir::installed::RECORDED_COMPRESSION,
        crate::target_oracle(target).as_ref(),
        queries,
        &source_map,
        (&output.installed, Some(prebuilt)),
    )?;
    let glues =
        RuntimeGlueBindings::resolve(&resources, &output.hir, &lir).map_err(|error| vec![error])?;
    let recorder = match target.descriptor().arch {
        crate::target::Architecture::Aarch64 => MachineRecorder::A64(
            a64::runtime::Catalog::from_resolved(&glues, &lir)
                .map_err(|error| vec![a64_diagnostic(error, &source_map)])?,
        ),
        _ => {
            let gc_metadata =
                frontend::gc::derive(&output.mono.universe, &output.gir, output.hir.module())
                    .map_err(|error| vec![error])?;
            let policy = RawPlanePolicyV1 {
                compression: lir::installed::RECORDED_COMPRESSION,
                ..RawPlanePolicyV1::default()
            };
            let raw = raw_model::derive(
                target,
                policy,
                &output,
                &lir,
                &gc_metadata,
                &resources,
                queries,
            )?;
            let contract = x64::contract::EncoderContract::build(target.descriptor().cpu_baseline);
            contract.verify().expect("目标 encoder 契约");
            MachineRecorder::X64(Box::new((raw, contract, glues)))
        }
    };
    let bodies = lir.bodies();
    frontend::functions::record(
        output.hir.module(),
        &output.mono,
        &output.gir,
        &output.analysis,
        prebuild::builtin_definitions(prebuilt),
        |digest| {
            let index = bodies
                .binary_search_by_key(digest, |body| body.instance)
                .expect("录制集实例都有 LIR body");
            let (x64, a64) =
                recorder.encode(&bodies[index], &output.mono.universe, target, &source_map)?;
            Ok((lir::installed::encode(&bodies[index]), x64, a64))
        },
    )
    .map_err(|error| vec![error])
}

enum MachineRecorder<'a> {
    A64(a64::runtime::Catalog<'a>),
    X64(
        Box<(
            crate::RuntimeRawContractV1,
            x64::contract::EncoderContract,
            RuntimeGlueBindings,
        )>,
    ),
}

impl MachineRecorder<'_> {
    fn encode(
        &self,
        body: &lir::body::Body,
        universe: &gugu_gir::late::universe::TypeUniverse,
        target: TargetName,
        source_map: &SourceMap,
    ) -> Result<(Vec<u8>, Vec<u8>), crate::Diagnostic> {
        match self {
            Self::A64(catalog) => a64::installed::record(body, catalog, universe)
                .map(|a64| (Vec::new(), a64))
                .map_err(|error| a64_diagnostic(error, source_map)),
            Self::X64(context) => {
                let (raw, contract, glues) = context.as_ref();
                let x64 = if installed::recordable(body) {
                    let fragment =
                        codegen::record_fragment(body, universe, raw, target, contract, glues)
                            .map_err(|errors| {
                                errors.into_iter().next().expect("编码失败包含诊断")
                            })?;
                    installed::encode(&fragment)
                } else {
                    Vec::new()
                };
                Ok((x64, Vec::new()))
            }
        }
    }
}

fn a64_diagnostic(error: a64::Error, source_map: &SourceMap) -> crate::Diagnostic {
    crate::Diagnostic::error(
        crate::DiagnosticCode::BackendInvariant,
        error.0,
        error.1.as_ref().map(|location| location.span(source_map)),
    )
}
