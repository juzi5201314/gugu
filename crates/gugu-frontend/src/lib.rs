#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Gugu compiler 的阶段化 bootstrap 接口。
//!
//! compiler 前端：源码快照、词法及 AST、名称/类型/控制流检查、版本化查询与冻结 HIR。
//! 后端只消费已验证 LIR 形成内存 image plan；机器代码生成由后续后端阶段实现。

#[cfg(test)]
mod a64_precompiled_tests;
#[cfg(test)]
mod a64_runtime_binding_tests;
mod backend;
mod dependency_sources;
#[cfg(test)]
mod diagnostics_tests;
#[cfg(test)]
mod filesystem_tests;
#[cfg(test)]
#[path = "lir_tests/foreign_abi.rs"]
mod foreign_abi_tests;
mod frontend;
#[cfg(all(test, feature = "slow-tests"))]
mod lir_tests;
#[cfg(test)]
#[path = "lir_tests/loop_cloning.rs"]
mod loop_cloning_tests;
mod materialize;
#[cfg(all(test, feature = "slow-tests"))]
mod numbering_tests;
#[cfg(test)]
#[path = "lir_tests/poll_budget.rs"]
mod poll_budget_tests;
mod project_sources;
mod raw_model;
mod runtime;
#[cfg(test)]
mod testing;
#[cfg(test)]
#[path = "lir_tests/unwind.rs"]
mod unwind_tests;
use gugu_base::{action, canonical, diagnostics, hash, query, source, target};
use gugu_lir as lir;
use gugu_project as project;
use gugu_sema::semantics::comptime::embed::EmbedHost;
pub use query::{
    DependencyFingerprint, ObjectCache, ObjectError, ObjectKey, QueryContext, QueryEngine,
    QueryError, QueryKey, QueryKind, QueryResult, QueryState,
};

pub use action::{ActionGraph, ActionKind, ActionNode, ActionStatus};
pub use backend::x64::codegen::{
    X64Fragment, X64FragmentFrame, X64FragmentRelocation, X64Fragments,
};
pub use backend::x64::harness::{
    X64Case, X64Code, X64DecodeFixture, X64Harness, X64HarnessError, X64HarnessReport,
    X64MemorySlot, X64Register, X64RelocationView,
};
pub use diagnostics::{Diagnostic, DiagnosticCode, Diagnostics, Severity};
pub use frontend::format::{FormatError, format_source};
pub use frontend::prebuild::{MaterializeError, closure_program_modules, materialize_tables};
pub use gugu_backend::x64::strip::{StripResult, strip_image};
pub use gugu_backend::{NativeImport, NativeImportKind, NativeLink};
pub use gugu_base::OptimizationGoal;
pub use gugu_gir::docs;
pub use materialize::{materialize, materialize_functions};
pub use project::{
    ActionInputs, ActionKey, ActionMeta, ActionStore, CacheError, CachePolicy, DependencyCache,
    DependencyDomain, DependencyInput, DependencySource, DependencySpec, LockGraph,
    LockedDependency, LockedPackage, Package, PackageFiles, PackageId, PackageMetadata,
    PackageSource, Project, ProjectError, ResolveOptions, Target, TargetArtifact, TargetCondition,
    TargetKind, TargetSelection, TargetView, Version, VersionReq, Workspace, candidates_from_lock,
    default_cache_root, materialize_vendor, prepare_dependency_inputs,
};
pub use runtime::{
    BlockReturnDemand, BlockReturnRuntimeContract, CompressionDemand, CompressionPolicyV1,
    CompressionRuntimeContract, ContextSwitchCode, CoroutineContext, CoroutineFieldLayout,
    CoroutineRecordLayout, CoroutineRuntimeContract, EdgeDemand, EdgeRuntimeContract,
    FragmentPatch, GcMetadataDemand, GcPacingDemand, GcPacingRuntimeContract, HeapTriggerProfile,
    IntrinsicBoundary, LocalHeapDemand, LocalHeapRuntimeContract, MainReturnCode, MarkDemand,
    MarkRuntimeContract, MorestackEntryCode, PlatformRangeDemand, Rt0Boundary, SchedulerDemand,
    SchedulerRuntimeContract, SharedHeapDemand, SharedHeapRuntimeContract, StackMapDemand,
    StackPolicy, SyncDemand, SyncRuntimeContract, TurnRegionDemand, TurnRegionRuntimeContract,
    WaitDemand, WaitRuntimeContract,
};
pub use runtime::{CombiningDemand, CombiningMode, CombiningPolicyV1, CombiningRuntimeContract};
pub use runtime::{ProvenanceDemand, ProvenancePolicyV1, ProvenanceRuntimeContract, SafetyProfile};
pub use runtime::{RouteMode, RoutingDemand, RoutingPolicyV1, RoutingRuntimeContract};
pub use runtime::{
    RuntimeArtifactError, RuntimeArtifactManifestV1, RuntimeArtifactPayloadV1,
    RuntimeArtifactProvider, RuntimeArtifactV1, RuntimeContractRecordV1, RuntimeFunctionArtifactV1,
    RuntimeGenericTemplateV1, RuntimeModuleInterfaceV1, RuntimeResources, RuntimeSource,
    RuntimeSourceRecordV1, RuntimeSourceRole,
};

use frontend::mono::roots::RootCategoryV1;
pub use source::{
    ExpansionId, ExpansionInput, ExpansionRecord, LineColumn, SourceError, SourceFileId, SourceMap,
    SourceMapError, SourceSlot, SourceSnapshot, SourceTableId, Span, SpanError,
    normalize_logical_path,
};
pub use target::{
    Architecture, BackendCostProfile, CpuBaseline, CpuFeature, ObjectFormat, OperatingSystem,
    PointerCompression, Rt0Kind, TargetDescriptor, TargetName, TargetParseError,
    baseline_cost_profile,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use backend::BackendPlan;
use frontend::{SourceInput, cfg::CfgContext};
use project_sources::ProjectSources;
use runtime::{RawPlanePolicyV1, RuntimeRawContractV1};

/// 一次 bootstrap 编译请求。
#[derive(Clone, Debug)]
pub struct CompileRequest {
    target: TargetName,
    optimization_goal: OptimizationGoal,
    input: CompileInput,
    compression: CompressionPolicyV1,
    routing: RoutingPolicyV1,
    provenance: ProvenancePolicyV1,
    combining: CombiningPolicyV1,
    native_link: NativeLink,
}

impl CompileRequest {
    /// 将锁图与已验证的依赖文件集接入项目的闭世界编译。
    pub fn with_dependencies(mut self, lock: &LockGraph, inputs: &[DependencyInput]) -> Self {
        if let CompileInput::Project { dependencies, .. } = &mut self.input {
            *dependencies = Some(Box::new((lock.clone(), inputs.to_vec())));
        }
        self
    }
    /// 显式指定 native 导入；配置参与 action key，不探测宿主库或解释器。
    pub fn with_native_link(mut self, native_link: NativeLink) -> Self {
        self.native_link = native_link;
        self
    }
    /// 注入 build task `define_cfg`/`define_cfg_value` 声明的自定义 cfg。
    ///
    /// 只作用于 project 输入；内建 cfg（os/arch/test/bench/feature）在 CfgContext 里
    /// 已按身份占用，自定义条目与内建名冲突时按现有 cfg 规则诊断。
    pub fn with_custom_cfg(mut self, custom_cfg: BTreeMap<String, Option<String>>) -> Self {
        if let CompileInput::Project {
            custom_cfg: slot, ..
        } = &mut self.input
        {
            *slot = custom_cfg;
        }
        self
    }
    /// 注入 build task `emit_module` 生成的模块；`generated.<name>` 进入闭包。
    ///
    /// `name` 以 `.` 分隔模块段；内容即 `.gg` 源码文本。只作用于 project 输入。
    pub fn with_generated_modules(mut self, modules: Vec<(String, String)>) -> Self {
        if let CompileInput::Project {
            generated_modules, ..
        } = &mut self.input
        {
            *generated_modules = modules;
        }
        self
    }
    /// 把 project 输入切到 test 解析域，并保留 target 的 harness 开关。
    ///
    /// 用于 `gugu test --lib`：lib target 自身不是 `[[test]]`，但可以在 test 域下
    /// 编译其内部 `#[test]` 项并生成可执行测试镜像。对非 project 输入无作用。
    pub fn with_test_domain(mut self) -> Self {
        if let CompileInput::Project {
            test,
            bench,
            harness,
            require_main,
            dependency_domain,
            ..
        } = &mut self.input
        {
            *test = true;
            *dependency_domain = DependencyDomain::Test;
            *bench = false;
            *require_main = !*harness;
        }
        self
    }
    /// 把 project 输入切到 bench 解析域，并保留 target 的 harness 开关。
    ///
    /// 用于 `gugu bench --lib`；对非 project 输入无作用。
    pub fn with_bench_domain(mut self) -> Self {
        if let CompileInput::Project {
            test,
            bench,
            harness,
            require_main,
            dependency_domain,
            ..
        } = &mut self.input
        {
            *test = false;
            *dependency_domain = DependencyDomain::Test;
            *bench = true;
            *require_main = !*harness;
        }
        self
    }
    /// 创建空 package 请求。
    pub fn empty_package(target: TargetName) -> Self {
        Self {
            target,
            optimization_goal: OptimizationGoal::default(),
            input: CompileInput::EmptyPackage,
            compression: CompressionPolicyV1::disabled(),
            routing: RoutingPolicyV1::default(),
            provenance: ProvenancePolicyV1::release(),
            combining: CombiningPolicyV1::direct(),
            native_link: NativeLink::default(),
        }
    }

    /// 创建内存中的单文件请求，适合确定性测试和编辑器集成。
    pub fn single_file(
        path: impl Into<PathBuf>,
        source: impl Into<String>,
        target: TargetName,
    ) -> Self {
        Self {
            target,
            input: CompileInput::SingleFileSource {
                path: path.into(),
                source: source.into(),
                test: false,
                bench: false,
            },
            compression: CompressionPolicyV1::disabled(),
            optimization_goal: OptimizationGoal::default(),
            routing: RoutingPolicyV1::default(),
            provenance: ProvenancePolicyV1::release(),
            combining: CombiningPolicyV1::direct(),
            native_link: NativeLink::default(),
        }
    }

    /// 创建内存中的单文件 test 域请求：`cfg(test)` 生效并生成测试 harness 入口。
    pub fn single_file_test(
        path: impl Into<PathBuf>,
        source: impl Into<String>,
        target: TargetName,
    ) -> Self {
        Self {
            input: CompileInput::SingleFileSource {
                path: path.into(),
                source: source.into(),
                test: true,
                bench: false,
            },
            ..CompileRequest::single_file("", "", target)
        }
    }

    /// 创建内存中的单文件 bench 域请求：`cfg(bench)` 生效并生成 bench harness 入口。
    pub fn single_file_bench(
        path: impl Into<PathBuf>,
        source: impl Into<String>,
        target: TargetName,
    ) -> Self {
        Self {
            input: CompileInput::SingleFileSource {
                path: path.into(),
                source: source.into(),
                test: false,
                bench: true,
            },
            ..CompileRequest::single_file("", "", target)
        }
    }

    /// 创建从文件系统读取的单文件请求；逻辑路径按输入路径推导。
    pub fn single_file_path(path: impl Into<PathBuf>, target: TargetName) -> Self {
        Self {
            target,
            optimization_goal: OptimizationGoal::default(),
            input: CompileInput::File {
                path: path.into(),
                logical_path: None,
                require_main: true,
            },
            compression: CompressionPolicyV1::disabled(),
            routing: RoutingPolicyV1::default(),
            provenance: ProvenancePolicyV1::release(),
            combining: CombiningPolicyV1::direct(),
            native_link: NativeLink::default(),
        }
    }
    /// 编译构建内登记的 runtime GC 探针入口；case 进入 cfg 与 action key。
    #[cfg(feature = "runtime-gc-probes")]
    pub fn runtime_gc_probe(case: impl Into<String>, target: TargetName) -> Self {
        Self {
            input: CompileInput::RuntimeGcProbe { case: case.into() },
            ..Self::empty_package(target)
        }
    }

    /// 创建库 target 入口请求：读取源码快照但不要求可执行 `main`。
    pub fn library_file(path: impl Into<PathBuf>, target: TargetName) -> Self {
        Self {
            target,
            optimization_goal: OptimizationGoal::default(),
            input: CompileInput::File {
                path: path.into(),
                logical_path: None,
                require_main: false,
            },
            compression: CompressionPolicyV1::disabled(),
            routing: RoutingPolicyV1::default(),
            provenance: ProvenancePolicyV1::release(),
            combining: CombiningPolicyV1::direct(),
            native_link: NativeLink::default(),
        }
    }

    /// 创建项目 target 请求并携带该解析域的 feature 与直接依赖别名。
    pub fn project_target(
        package: &Package,
        package_target: &Target,
        package_identity: impl Into<String>,
        output_target: TargetName,
        enabled_features: Vec<String>,
        external_packages: BTreeSet<String>,
    ) -> Self {
        let target = if package_target.is_host_target() {
            TargetName::host().unwrap_or(output_target)
        } else {
            output_target
        };
        let require_main = matches!(package_target.kind(), TargetKind::Bin | TargetKind::Example)
            || (matches!(package_target.kind(), TargetKind::Test | TargetKind::Bench)
                && !package_target.harness());
        Self {
            target,
            input: CompileInput::Project {
                sources: Box::new(ProjectSources::new(package, package_target)),
                package_identity: package_identity.into(),
                require_main,
                declared_features: package.declared_features().to_vec(),
                enabled_features,
                external_packages,
                dependencies: None,
                dependency_domain: match package_target.kind() {
                    TargetKind::Build => DependencyDomain::Build,
                    TargetKind::Test | TargetKind::Bench | TargetKind::Example => {
                        DependencyDomain::Test
                    }
                    TargetKind::Lib | TargetKind::Bin => DependencyDomain::Normal,
                },
                test: package_target.kind() == TargetKind::Test,
                bench: package_target.kind() == TargetKind::Bench,
                harness: package_target.harness(),
                isolate_harness: matches!(
                    package_target.kind(),
                    TargetKind::Test | TargetKind::Bench
                ),
                custom_cfg: BTreeMap::new(),
                generated_modules: Vec::new(),
                build_task: package_target.kind() == TargetKind::Build,
            },
            optimization_goal: OptimizationGoal::default(),
            compression: CompressionPolicyV1::disabled(),
            routing: RoutingPolicyV1::default(),
            provenance: ProvenancePolicyV1::release(),
            combining: CombiningPolicyV1::direct(),
            native_link: NativeLink::default(),
        }
    }

    /// 设置目标及其依赖的优化取向，默认优先运行速度。
    pub fn with_optimization_goal(mut self, goal: OptimizationGoal) -> Self {
        self.optimization_goal = goal;
        self
    }

    /// 显式设置 cage profile 开关；默认关闭，即 full-pointer 语义。
    ///
    /// 策略必须在 lowering 前已知：压缩需求由优化后 LIR 推导，不允许事后改契约。
    pub fn with_compression_policy(mut self, policy: CompressionPolicyV1) -> Self {
        self.compression = policy;
        self
    }

    /// 显式设置路由 profile；默认 direct，即 owner inbox 直达语义。
    ///
    /// mode 是 runtime tuning profile：它不改变编译语义，只随 raw policy 进入契约与
    /// action key，供世界与确定性测试按契约配置路由平面。
    pub fn with_routing_policy(mut self, policy: RoutingPolicyV1) -> Self {
        self.routing = policy;
        self
    }

    /// 显式设置 release 安全 profile；默认 release，即基线 provenance 检查语义。
    ///
    /// profile 是 runtime tuning：debug/security 只追加显式登记的额外检查，不改变编译
    /// 语义，只随 raw policy 进入契约与 action key，供世界与确定性测试按契约配置
    /// provenance 平面。
    pub fn with_provenance_policy(mut self, policy: ProvenancePolicyV1) -> Self {
        self.provenance = policy;
        self
    }

    /// 显式设置 combining profile；默认 direct，即冷操作在请求者上下文直接执行。
    ///
    /// mode 是 runtime tuning profile：combined 只在显式开启后把同一批冷操作记录进
    /// 非移动 operation record 池并按轮次合并执行，不改变编译语义，只随 raw policy
    /// 进入契约与 action key，供世界、bench 与确定性测试按契约配置 combining 平面。
    pub fn with_combining_policy(mut self, policy: CombiningPolicyV1) -> Self {
        self.combining = policy;
        self
    }
}

#[derive(Clone, Debug)]
enum CompileInput {
    EmptyPackage,
    #[cfg(feature = "runtime-gc-probes")]
    RuntimeGcProbe {
        case: String,
    },
    SingleFileSource {
        path: PathBuf,
        source: String,
        test: bool,
        bench: bool,
    },
    File {
        path: PathBuf,
        logical_path: Option<PathBuf>,
        require_main: bool,
    },
    Project {
        sources: Box<ProjectSources>,
        package_identity: String,
        require_main: bool,
        declared_features: Vec<String>,
        enabled_features: Vec<String>,
        external_packages: BTreeSet<String>,
        dependencies: Option<Box<(LockGraph, Vec<DependencyInput>)>>,
        dependency_domain: DependencyDomain,
        test: bool,
        bench: bool,
        /// test/bench target 是否生成内建 harness。
        harness: bool,
        isolate_harness: bool,
        custom_cfg: BTreeMap<String, Option<String>>,
        /// build task 经 `emit_module` 生成的模块：`generated.<name>` 的内容。
        generated_modules: Vec<(String, String)>,
        /// build task 输入只编译入口 build.gg，不收集 package 其余源码。
        build_task: bool,
    },
}

/// compiler 返回的内存结果。
#[derive(Clone, Debug)]
pub struct Compilation {
    graph: ActionGraph,
    diagnostics: Diagnostics,
    source_map: SourceMap,
    image_plan: Option<ImagePlan>,
    hir: Option<frontend::hir::Validated>,
    gir: Option<frontend::gir::GirWorldV1>,
    gir_stats: frontend::gir::pass::GirPassStats,
    lir: Option<lir::Validated>,
    raw_contract: Option<RuntimeRawContractV1>,
    x64: Option<backend::x64::codegen::X64World>,
    a64: Option<A64Codegen>,
    action_key: Option<project::ActionKey>,
    docs: Option<gugu_gir::docs::DocWorld>,
    #[cfg(any(test, feature = "test-support"))]
    mono_summary: Option<(u32, [u8; 32])>,
    #[cfg(test)]
    interpreter_metadata: Option<frontend::gc::GcMetadataBundle>,
}

impl Compilation {
    /// 返回 action graph。
    pub fn action_graph(&self) -> &ActionGraph {
        &self.graph
    }

    /// 返回公共 API 文档表；前端成功时存在。
    pub fn docs(&self) -> Option<&gugu_gir::docs::DocWorld> {
        self.docs.as_ref()
    }

    /// 返回按规范排序的诊断。
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }

    /// 返回本次 action 的源码与展开表。
    pub fn source_map(&self) -> &SourceMap {
        &self.source_map
    }

    /// 返回成功时的内存镜像计划。
    pub fn image_plan(&self) -> Option<&ImagePlan> {
        self.image_plan.as_ref()
    }

    /// 返回单态化实例数量；前端成功后即可读取，无需执行 LIR 或后端镜像。
    #[cfg(any(test, feature = "test-support"))]
    pub fn mono_instance_count(&self) -> Option<u32> {
        self.mono_summary.map(|(count, _)| count)
    }

    /// 返回单态化调用图指纹；前端成功后即可读取，无需执行 LIR 或后端镜像。
    #[cfg(any(test, feature = "test-support"))]
    pub fn mono_graph_fingerprint(&self) -> Option<[u8; 32]> {
        self.mono_summary.map(|(_, fingerprint)| fingerprint)
    }

    /// 判断本次 action 是否成功且没有错误诊断。
    pub fn is_success(&self) -> bool {
        let frontend_only_ok = self.lir.is_none()
            && self.hir.is_some()
            && self
                .graph
                .nodes()
                .iter()
                .all(|node| node.status() != ActionStatus::Failed);
        (self.lir.is_some() || frontend_only_ok) && !self.diagnostics.has_errors()
    }

    /// 返回完整编译 action 的内容寻址 key。
    pub fn action_key(&self) -> Option<project::ActionKey> {
        self.action_key
    }

    /// 返回 generic GIR 的稳定 dump；前端失败时为 `None`。
    pub fn dump_gir(&self) -> Option<String> {
        let hir = self.hir.as_ref()?;
        let gir = self.gir.as_ref()?;
        Some(frontend::gir::dump_world(hir.module(), gir, self.gir_stats))
    }

    /// 返回 generic GIR 世界指纹。
    pub fn gir_fingerprint(&self) -> Option<[u8; 32]> {
        self.gir.as_ref().map(|world| world.fingerprint)
    }

    /// 返回已通过 verifier 的 LIR dump。
    pub fn dump_lir(&self) -> Option<String> {
        let lir = self.lir.as_ref()?;
        let oracle = target_oracle(lir.target());
        Some(lir.dump(oracle.as_ref()))
    }

    /// 返回 LIR 世界指纹。
    pub fn lir_fingerprint(&self) -> Option<[u8; 32]> {
        self.lir.as_ref().map(lir::Validated::fingerprint)
    }

    /// 返回 runtime raw 平面契约与 runtime glue 绑定的稳定 dump；契约失败时为 `None`。
    pub fn dump_runtime(&self) -> Option<String> {
        self.raw_contract.as_ref().map(|contract| {
            let mut dump = contract.dump();
            let Some(world) = self.x64.as_ref() else {
                return dump;
            };
            let (bound, stubbed) = world.runtime_glue_counts();
            if !dump.ends_with('\n') {
                dump.push('\n');
            }
            dump.push_str(&format!("runtime-glue bound={bound} stubbed={stubbed}\n"));
            for (name, referenced, bound) in world.glue_status() {
                let state = match (referenced, bound) {
                    (_, true) => "bound",
                    (true, false) => "referenced-unimplemented",
                    (false, false) => "unreferenced-unimplemented",
                };
                dump.push_str(&format!("runtime-glue-status {name}={state}\n"));
            }
            for site in world.stubbed_glue_sites() {
                dump.push_str(&format!("runtime-glue-site {site}\n"));
            }
            for line in world.glues().dump_lines() {
                dump.push_str(&line);
                dump.push('\n');
            }
            dump
        })
    }
    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn raw_contract(&self) -> Option<&RuntimeRawContractV1> {
        self.raw_contract.as_ref()
    }

    /// 返回 runtime raw 契约的稳定指纹。
    pub fn runtime_raw_fingerprint(&self) -> Option<[u8; 32]> {
        self.raw_contract
            .as_ref()
            .map(RuntimeRawContractV1::fingerprint)
    }

    /// 返回机器码片段的稳定 dump；没有可执行入口或片段生成失败时为 `None`。
    pub fn dump_x64(&self) -> Option<String> {
        self.x64.as_ref().map(backend::x64::codegen::X64World::dump)
    }

    /// 返回机器码片段世界指纹。
    pub fn x64_fingerprint(&self) -> Option<[u8; 32]> {
        self.x64
            .as_ref()
            .map(backend::x64::codegen::X64World::fingerprint)
    }

    /// 返回片段世界本体；供 crate 内证明（调用返回 PC 与栈图 PC 的对照）使用。
    #[cfg(test)]
    pub(crate) fn x64_world(&self) -> Option<&backend::x64::codegen::X64World> {
        self.x64.as_ref()
    }

    /// 返回 a64 整程序装配产物（aarch64 目标的可执行编译才有）。
    pub fn a64_program(&self) -> Option<&backend::a64::program::Program> {
        self.a64.as_ref().map(|codegen| &codegen.program)
    }

    /// 返回已编码的栈图 section 字节；供 crate 内证明（门控根条目）使用。
    #[cfg(test)]
    pub(crate) fn stackmap_section_bytes(&self) -> Option<&[u8]> {
        self.image_plan
            .as_ref()
            .map(|plan| plan.x64_stackmap_section.as_slice())
    }

    /// 返回全部机器码片段的公开视图；没有可执行入口或片段生成失败时为 `None`。
    pub fn x64_fragments(&self) -> Option<X64Fragments> {
        let stack_check_offset = self
            .raw_contract
            .as_ref()
            .map(|contract| contract.coroutine().stack_check_offset)?;
        self.x64
            .as_ref()
            .map(|world| world.view(stack_check_offset))
    }

    /// 返回规范退出码；内部 IR 不变量失败与用户源码错误分开报告。
    pub fn exit_code(&self) -> i32 {
        if self.diagnostics.items().iter().any(|diagnostic| {
            matches!(
                diagnostic.code(),
                DiagnosticCode::LirInvariant
                    | DiagnosticCode::RuntimeRawInvariant
                    | DiagnosticCode::ResourceInvariant
                    | DiagnosticCode::BackendInvariant
            )
        }) {
            101
        } else {
            i32::from(!self.is_success())
        }
    }
}

/// compiler 入口与 session-local query store。
#[derive(Clone, Debug)]
pub struct Compiler {
    queries: std::sync::Arc<query::QueryEngine>,
    artifacts: &'static dyn RuntimeArtifactProvider,
    #[cfg(test)]
    interpreter_roots: Option<&'static [(&'static str, &'static str)]>,
    /// 测试专用：强制内建块从源码派生，用于比对两条加载路径的编号无关指纹。
    #[cfg(all(test, feature = "slow-tests"))]
    derive_builtins: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum CompileStage {
    #[cfg(any(test, feature = "test-support"))]
    Sema,
    #[cfg(any(test, feature = "test-support"))]
    Frontend,
    #[cfg(any(test, feature = "test-support"))]
    Lir,
    Full,
}

impl Compiler {
    /// 创建 bootstrap compiler；runtime artifact provider 由调用方按目标注入。
    ///
    /// 前端不嵌入 artifact 字节，也不从目标名推断字节来源：`build.rs` 产出的静态字节留在
    /// façade，这里只持有解析器。
    pub fn with_artifacts(artifacts: &'static dyn RuntimeArtifactProvider) -> Self {
        Self {
            queries: std::sync::Arc::new(query::QueryEngine::new()),
            artifacts,
            #[cfg(test)]
            interpreter_roots: None,
            #[cfg(all(test, feature = "slow-tests"))]
            derive_builtins: false,
        }
    }

    /// 测试专用：同一 query session 上强制内建块现算的会话。
    ///
    /// 共用 session 是刻意的：两条加载路径必须能在同一个缓存里共存而不互相污染。
    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn deriving_builtins(&self) -> Self {
        Self {
            derive_builtins: true,
            ..self.clone()
        }
    }

    /// 测试构建下的无参 session：取 façade 嵌入的 artifact。
    ///
    /// 生产入口必须显式注入 provider；无参构造只在测试构建里存在，避免任何隐式字节来源。
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_artifacts(crate::testing::provider())
    }

    /// 测试用共享编译会话：同一测试二进制内复用 query session。
    ///
    /// 测试里只做「编译并检查结果」的用例共用同一个 session：runtime 源树的逐模块
    /// query 结果不必在每个用例里重算。共享 session 的编译必须与全新 world 一致，
    /// 该不变量由专门的冷/热对比用例单独覆盖，因此这些用例与跨编译器的确定性对比
    /// 用例仍各自 `Compiler::new()`。
    #[cfg(test)]
    pub(crate) fn shared() -> Self {
        static SHARED: std::sync::LazyLock<Compiler> = std::sync::LazyLock::new(Compiler::new);
        SHARED.clone()
    }

    /// 在被测程序的同一次编译中保留 runtime 入口，并生成同一类型世界的 GC 元数据。
    #[cfg(test)]
    pub(crate) fn for_interpreter(&self, roots: &'static [(&'static str, &'static str)]) -> Self {
        Self {
            interpreter_roots: Some(roots),
            ..self.clone()
        }
    }

    /// 内建块的加载方式：生产会话按物化表安装，测试会话可以强制现算。
    fn prefix_mode(&self) -> frontend::PrefixMode {
        #[cfg(all(test, feature = "slow-tests"))]
        if self.derive_builtins {
            return frontend::PrefixMode::Derive;
        }
        frontend::PrefixMode::Install
    }

    /// 返回当前目标的已验证 runtime artifact。
    fn artifact_for_target(
        &self,
        target: TargetName,
    ) -> Result<&'static RuntimeArtifactV1, RuntimeArtifactError> {
        self.artifacts.artifact(target)
    }

    /// 执行一次确定性的 bootstrap action graph。
    pub fn compile(&self, request: CompileRequest) -> Compilation {
        self.compile_inner(request, CompileStage::Full)
    }

    /// 完成 runtime 契约、机器码与镜像编译，供后端回归测试使用。
    #[cfg(any(test, feature = "test-support"))]
    #[expect(
        clippy::disallowed_methods,
        reason = "显式完整编译回归必须覆盖后端契约"
    )]
    pub fn compile_full_for_test(&self, request: CompileRequest) -> Compilation {
        self.compile(request)
    }

    /// 沿生产流水线编译至已验证 LIR，供回归测试读取 IR、诊断或解释执行。
    #[cfg(any(test, feature = "test-support"))]
    pub fn compile_to_lir(&self, request: CompileRequest) -> Compilation {
        self.compile_inner(request, CompileStage::Lir)
    }

    /// 沿生产流水线编译至语义检查与 HIR（含 docs、must_use 与 missing_docs 诊断），
    /// 跳过 GIR/单态化/全程序分析、LIR 与后端。
    #[cfg(any(test, feature = "test-support"))]
    pub fn compile_sema_for_test(&self, request: CompileRequest) -> Compilation {
        self.compile_inner(request, CompileStage::Sema)
    }

    /// 沿生产流水线编译至前端（含 HIR/mono/GIR、docs 与 lint 诊断），跳过 LIR 与后端。
    #[cfg(any(test, feature = "test-support"))]
    pub fn compile_frontend_for_test(&self, request: CompileRequest) -> Compilation {
        self.compile_inner(request, CompileStage::Frontend)
    }

    fn compile_inner(&self, request: CompileRequest, stage: CompileStage) -> Compilation {
        let CompileRequest {
            target,
            optimization_goal,
            input,
            compression,
            routing,
            provenance,
            combining,
            native_link,
        } = request;
        let mut graph = ActionGraph::new();
        let mut diagnostics = Diagnostics::default();
        let descriptor = target.descriptor();
        graph.complete(ActionKind::ResolveTarget, target.to_string());
        let resources = match self.artifact_for_target(target).map(RuntimeResources::new) {
            Ok(resources) => resources.with_optimization_goal(optimization_goal),
            Err(error) => {
                diagnostics.push(Diagnostic::error(
                    DiagnosticCode::BackendInvariant,
                    format!("runtime artifact 无效：{error}"),
                    None,
                ));
                graph.fail(ActionKind::ResolveTarget, "runtime artifact 校验失败");
                graph.skip_after(ActionKind::ResolveTarget, "runtime artifact 不可用");
                diagnostics.sort();
                return Compilation {
                    graph,
                    diagnostics,
                    source_map: SourceMap::empty(),
                    image_plan: None,
                    hir: None,
                    gir: None,
                    gir_stats: Default::default(),
                    lir: None,
                    raw_contract: None,
                    x64: None,
                    a64: None,
                    action_key: None,
                    docs: None,
                    #[cfg(any(test, feature = "test-support"))]
                    mono_summary: None,
                    #[cfg(test)]
                    interpreter_metadata: None,
                };
            }
        };

        #[cfg(test)]
        let resources = if let Some(roots) = self.interpreter_roots {
            resources.with_runtime_roots().with_runtime_entries(roots)
        } else {
            resources
        };

        let mut loaded = match load_input(input, target) {
            Ok(loaded) => loaded,
            Err(error) => {
                diagnostics.push(error.diagnostic());
                graph.fail(ActionKind::LoadSources, "源文件读取或快照校验失败");
                graph.skip_after(ActionKind::LoadSources, "前置 action 失败");
                diagnostics.sort();
                return Compilation {
                    graph,
                    diagnostics,
                    source_map: SourceMap::empty(),
                    image_plan: None,
                    hir: None,
                    gir: None,
                    gir_stats: Default::default(),
                    lir: None,
                    raw_contract: None,
                    x64: None,
                    a64: None,
                    action_key: None,
                    docs: None,
                    #[cfg(any(test, feature = "test-support"))]
                    mono_summary: None,
                    #[cfg(test)]
                    interpreter_metadata: None,
                };
            }
        };
        graph.complete(ActionKind::LoadSources, loaded.detail());

        #[cfg(any(test, feature = "test-support"))]
        let frontend_result = if stage == CompileStage::Sema {
            gugu_gir::bootstrap_sema_with(
                loaded.as_source_input(),
                &self.queries,
                resources,
                self.prefix_mode(),
            )
        } else {
            frontend::bootstrap_with(
                loaded.as_source_input(),
                &self.queries,
                resources,
                self.prefix_mode(),
            )
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let frontend_result = frontend::bootstrap_with(
            loaded.as_source_input(),
            &self.queries,
            resources,
            self.prefix_mode(),
        );
        let source_map = loaded.source_map;
        let mut frontend = match frontend_result {
            Ok(output) => output,
            Err(errors) => {
                for diagnostic in errors {
                    diagnostics.push(diagnostic);
                }
                graph.fail(ActionKind::Frontend, "配置、名称或语义检查失败");
                graph.skip_after(ActionKind::Frontend, "前置 action 失败");
                diagnostics.sort();
                return Compilation {
                    graph,
                    diagnostics,
                    source_map,
                    image_plan: None,
                    hir: None,
                    gir: None,
                    gir_stats: Default::default(),
                    lir: None,
                    raw_contract: None,
                    x64: None,
                    a64: None,
                    action_key: None,
                    docs: None,
                    #[cfg(any(test, feature = "test-support"))]
                    mono_summary: None,
                    #[cfg(test)]
                    interpreter_metadata: None,
                };
            }
        };
        graph.complete(ActionKind::Frontend, frontend.detail());
        for diagnostic in frontend.lints.iter().cloned() {
            diagnostics.push(diagnostic);
        }
        // lint 中的错误（如 deny 级别）必须阻断后续产物，不能照常生成镜像计划。
        #[cfg(any(test, feature = "test-support"))]
        let mono_summary = Some((
            frontend.mono.instances.len() as u32,
            frontend.mono.graph_fingerprint,
        ));
        if diagnostics.has_errors() {
            graph.fail(ActionKind::BuildIr, "lint 诊断包含错误");
            graph.skip_after(ActionKind::BuildIr, "lint 诊断无效");
            diagnostics.sort();
            return Compilation {
                graph,
                diagnostics,
                source_map,
                image_plan: None,
                hir: Some(frontend.hir),
                gir: Some(frontend.gir),
                gir_stats: frontend.gir_stats,
                lir: None,
                raw_contract: None,
                x64: None,
                a64: None,
                action_key: None,
                docs: Some(frontend.docs),
                #[cfg(any(test, feature = "test-support"))]
                mono_summary,
                #[cfg(test)]
                interpreter_metadata: None,
            };
        }
        #[cfg(any(test, feature = "test-support"))]
        if matches!(stage, CompileStage::Sema | CompileStage::Frontend) {
            graph.skip_after(ActionKind::Frontend, "测试请求只编译到前端");
            diagnostics.sort();
            return Compilation {
                graph,
                diagnostics,
                source_map,
                image_plan: None,
                hir: Some(frontend.hir),
                gir: Some(frontend.gir),
                gir_stats: frontend.gir_stats,
                lir: None,
                raw_contract: None,
                x64: None,
                a64: None,
                action_key: None,
                docs: Some(frontend.docs),
                mono_summary,
                #[cfg(test)]
                interpreter_metadata: None,
            };
        }
        let oracle = target_oracle(target);
        let lir = match lir::build(
            &frontend.hir,
            &frontend.gir,
            &frontend.mono,
            target,
            compression,
            oracle.as_ref(),
            &self.queries,
            &source_map,
            (&frontend.installed, resources.prebuilt()),
        )
        .and_then(|lir| {
            backend::reachability::retain(&resources, &frontend.hir, &frontend.mono, lir, target)
                .map_err(|error| vec![error])
        }) {
            Ok(lir) => lir,
            Err(errors) => {
                for error in errors {
                    diagnostics.push(error);
                }
                graph.fail(ActionKind::BuildIr, "LIR 构造或结构校验失败");
                graph.skip_after(ActionKind::BuildIr, "内部表示无效");
                diagnostics.sort();
                return Compilation {
                    graph,
                    diagnostics,
                    source_map,
                    image_plan: None,
                    hir: Some(frontend.hir),
                    gir: Some(frontend.gir),
                    gir_stats: frontend.gir_stats,
                    lir: None,
                    raw_contract: None,
                    x64: None,
                    a64: None,
                    action_key: None,
                    docs: Some(frontend.docs),
                    #[cfg(any(test, feature = "test-support"))]
                    mono_summary,
                    #[cfg(test)]
                    interpreter_metadata: None,
                };
            }
        };
        frontend.gir.retain_instances(|key| {
            lir.bodies()
                .binary_search_by_key(key, |body| body.instance)
                .is_ok()
        });
        #[cfg(any(test, feature = "test-support"))]
        if stage == CompileStage::Lir {
            graph.complete(
                ActionKind::BuildIr,
                format!(
                    "{} 个 LIR body / {} 条指令 / {} 个 Mem effect，已通过 verifier",
                    lir.body_count(),
                    lir.instructions(),
                    lir.memory_operations()
                ),
            );
            graph.skip_after(ActionKind::BuildIr, "测试请求只编译到已验证 LIR");
            #[cfg(test)]
            let interpreter_metadata = if self.interpreter_roots.is_some() {
                match frontend::gc::derive(
                    &frontend.mono.universe,
                    &frontend.gir,
                    frontend.hir.module(),
                ) {
                    Ok(metadata) => Some(metadata),
                    Err(error) => {
                        diagnostics.push(error);
                        graph.fail(ActionKind::BuildIr, "解释器 GC metadata 构造失败");
                        None
                    }
                }
            } else {
                None
            };
            diagnostics.sort();
            return Compilation {
                graph,
                diagnostics,
                source_map,
                image_plan: None,
                hir: Some(frontend.hir),
                gir: Some(frontend.gir),
                gir_stats: frontend.gir_stats,
                lir: Some(lir),
                raw_contract: None,
                x64: None,
                a64: None,
                action_key: None,
                docs: Some(frontend.docs),
                mono_summary,
                #[cfg(test)]
                interpreter_metadata,
            };
        }
        let _ = stage;
        // runtime glue 绑定：被 LIR 引用的 glue 在此解析为镜像内定义；失败在写出前闭环。
        let glues =
            match backend::x64::glue::RuntimeGlueBindings::resolve(&resources, &frontend.hir, &lir)
            {
                Ok(glues) => glues,
                Err(error) => {
                    diagnostics.push(error);
                    graph.fail(ActionKind::BuildIr, "runtime glue 绑定失败");
                    graph.skip_after(ActionKind::BuildIr, "runtime glue 绑定无效");
                    diagnostics.sort();
                    return Compilation {
                        graph,
                        diagnostics,
                        source_map,
                        image_plan: None,
                        hir: Some(frontend.hir),
                        gir: Some(frontend.gir),
                        gir_stats: frontend.gir_stats,
                        lir: Some(lir),
                        raw_contract: None,
                        x64: None,
                        a64: None,
                        action_key: None,
                        docs: Some(frontend.docs),
                        #[cfg(any(test, feature = "test-support"))]
                        mono_summary,
                        #[cfg(test)]
                        interpreter_metadata: None,
                    };
                }
            };
        let gc_metadata = match frontend::gc::derive(
            &frontend.mono.universe,
            &frontend.gir,
            frontend.hir.module(),
        ) {
            Ok(bundle) => bundle,
            Err(error) => {
                diagnostics.push(error);
                graph.fail(ActionKind::BuildIr, "GC metadata 构造失败");
                graph.skip_after(ActionKind::BuildIr, "GC metadata 无效");
                diagnostics.sort();
                return Compilation {
                    graph,
                    diagnostics,
                    source_map,
                    image_plan: None,
                    hir: Some(frontend.hir),
                    gir: Some(frontend.gir),
                    gir_stats: frontend.gir_stats,
                    lir: Some(lir),
                    raw_contract: None,
                    x64: None,
                    a64: None,
                    action_key: None,
                    docs: Some(frontend.docs),
                    #[cfg(any(test, feature = "test-support"))]
                    mono_summary,
                    #[cfg(test)]
                    interpreter_metadata: None,
                };
            }
        };
        #[cfg(test)]
        let interpreter_metadata = self.interpreter_roots.map(|_| gc_metadata.clone());
        // runtime raw 平面契约：输入来自冻结前端产物与目标描述，与 LIR 一起构成内部表示。
        let raw_contract = match raw_model::derive(
            target,
            // cage profile 是编译期策略：demand 由优化后 LIR 推导，policy 必须在
            // lowering 前已知，这里只把它带进 raw 平面契约，不做事后修正。
            RawPlanePolicyV1 {
                compression,
                routing,
                provenance,
                combining,
                ..RawPlanePolicyV1::default()
            },
            &frontend,
            &lir,
            &gc_metadata,
            &resources,
            &self.queries,
        ) {
            Ok(contract) => contract,
            Err(errors) => {
                for error in errors {
                    diagnostics.push(error);
                }
                graph.fail(ActionKind::BuildIr, "runtime raw 契约校验失败");
                graph.skip_after(ActionKind::BuildIr, "runtime 契约无效");
                diagnostics.sort();
                return Compilation {
                    graph,
                    diagnostics,
                    source_map,
                    image_plan: None,
                    hir: Some(frontend.hir),
                    gir: Some(frontend.gir),
                    gir_stats: frontend.gir_stats,
                    lir: Some(lir),
                    raw_contract: None,
                    x64: None,
                    a64: None,
                    action_key: None,
                    docs: Some(frontend.docs),
                    #[cfg(any(test, feature = "test-support"))]
                    mono_summary,
                    #[cfg(test)]
                    interpreter_metadata,
                };
            }
        };
        let gir_blocks = frontend
            .gir
            .bodies
            .iter()
            .map(|body| body.blocks.len())
            .sum::<usize>();
        let gir_stmts = frontend
            .gir
            .bodies
            .iter()
            .map(|body| body.statements.len())
            .sum::<usize>();
        graph.complete(
            ActionKind::BuildIr,
            format!(
                "{} 个定义，{} 个已冻结 HIR owner，{} 个 GIR body / {} 个 block / {} 条语句，{} 个 LIR body / {} 条指令 / {} 个 Mem effect",
                frontend.hir.module().definitions.len(),
                frontend.hir.module().owners.len(),
                frontend.gir.bodies.len(),
                gir_blocks,
                gir_stmts,
                lir.body_count(), lir.instructions(), lir.memory_operations()
            ),
        );

        let native_link = native_link.with_standard_library(target, &lir);

        // 机器码生成：x64 走片段世界，aarch64 走整程序装配（runtime catalog + 启动存储）。
        // 只有可执行入口才产出；统计供给 PlanBackend 的镜像计划。
        let entry_instance = frontend
            .mono
            .root_categories
            .iter()
            .position(|category| *category == RootCategoryV1::Entry)
            .and_then(|index| frontend.mono.roots.get(index).copied());
        let (x64, a64) = if frontend.hir.module().entry.is_some() {
            let outcome = entry_instance
                .ok_or_else(|| {
                    vec![Diagnostic::error(
                        DiagnosticCode::BackendInvariant,
                        "可执行入口没有对应的 mono 根",
                        None,
                    )]
                })
                .and_then(|entry| {
                    build_machine_codegen(
                        target,
                        &lir,
                        &frontend.mono.universe,
                        &raw_contract,
                        &self.queries,
                        &source_map,
                        entry,
                        glues,
                        &frontend.installed,
                        resources.prebuilt(),
                        &native_link,
                    )
                });
            match outcome {
                Ok(MachineCodegen::X64(world)) => {
                    let world = *world;
                    graph.complete(
                        ActionKind::Codegen,
                        format!(
                            "{} 个实例，{} 个机器站点，{} 字节，{} 个重定位",
                            world.fragment_count(),
                            world.site_count(),
                            world.encoded_bytes(),
                            world.relocation_count()
                        ),
                    );
                    (Some(world), None)
                }
                Ok(MachineCodegen::A64(a64)) => {
                    let A64Codegen { program, glues } = *a64;
                    graph.complete(
                        ActionKind::Codegen,
                        format!(
                            "A64 整程序装配：{} 个节，{} 字节镜像，{} 个重定位",
                            program.world.sections.len(),
                            program.image.len(),
                            program.world.relocations.len() + program.world.pointers.len()
                        ),
                    );
                    (None, Some(A64Codegen { program, glues }))
                }
                Err(errors) => {
                    for error in errors {
                        diagnostics.push(error);
                    }
                    graph.fail(ActionKind::Codegen, "机器片段生成失败");
                    graph.skip_after(ActionKind::Codegen, "机器片段无效");
                    diagnostics.sort();
                    return Compilation {
                        graph,
                        diagnostics,
                        source_map,
                        image_plan: None,
                        hir: Some(frontend.hir),
                        gir: Some(frontend.gir),
                        gir_stats: frontend.gir_stats,
                        lir: Some(lir),
                        raw_contract: Some(raw_contract),
                        x64: None,
                        a64: None,
                        action_key: None,
                        docs: Some(frontend.docs),
                        #[cfg(any(test, feature = "test-support"))]
                        mono_summary,
                        #[cfg(test)]
                        interpreter_metadata,
                    };
                }
            }
        } else {
            graph.complete(ActionKind::Codegen, "没有可执行入口");
            (None, None)
        };

        let codegen_key = x64
            .as_ref()
            .map(|world| CodegenKey {
                encoder: world.encoder_fingerprint(),
                fragments: world.fingerprint(),
                glues: world.glues().summary(),
            })
            .or_else(|| {
                a64.as_ref().map(|codegen| CodegenKey {
                    encoder: backend::a64::contract::fingerprint(),
                    fragments: hash::hash_domain("gugu-a64-image-v1", &codegen.program.image),
                    glues: codegen.glues.summary(),
                })
            });
        let action_key = Some(compilation_action_key(
            target,
            &source_map,
            &frontend,
            &lir,
            &raw_contract,
            resources.manifest_digest(),
            codegen_key,
            loaded
                .plan
                .as_ref()
                .map(|plan| (plan.require_main, &plan.cfg)),
            &native_link,
            loaded.embed.as_ref(),
        ));

        let hir = frontend.hir;
        let gir = frontend.gir;

        let backend_plan = match (&x64, &a64) {
            (None, None) => Ok(None),
            (Some(world), _) => backend::plan(
                target,
                &hir,
                &frontend.mono,
                &gir,
                &lir,
                &raw_contract,
                backend::PlanCodegen::X64(world),
                frontend.analysis.runtime_checks_elided_count,
                &native_link,
            ),
            (None, Some(codegen)) => backend::plan(
                target,
                &hir,
                &frontend.mono,
                &gir,
                &lir,
                &raw_contract,
                backend::PlanCodegen::A64 {
                    program: &codegen.program,
                    glues: &codegen.glues,
                },
                frontend.analysis.runtime_checks_elided_count,
                &native_link,
            ),
        };
        let backend_plan = match backend_plan {
            Ok(Some(plan)) => plan,
            Ok(None) => {
                graph.complete(ActionKind::PlanBackend, "没有可执行入口");
                graph.skip_after(ActionKind::PlanBackend, "没有可执行入口");
                diagnostics.sort();
                return Compilation {
                    graph,
                    diagnostics,
                    source_map,
                    image_plan: None,
                    hir: Some(hir),
                    gir: Some(gir),
                    gir_stats: frontend.gir_stats,
                    lir: Some(lir),
                    raw_contract: Some(raw_contract),
                    x64,
                    a64,
                    action_key,
                    docs: Some(frontend.docs),
                    #[cfg(any(test, feature = "test-support"))]
                    mono_summary,
                    #[cfg(test)]
                    interpreter_metadata,
                };
            }
            Err(message) => {
                diagnostics.push(Diagnostic::error(
                    DiagnosticCode::BackendInvariant,
                    message,
                    None,
                ));
                graph.fail(ActionKind::PlanBackend, "镜像写出失败");
                graph.skip_after(ActionKind::PlanBackend, "镜像无效");
                diagnostics.sort();
                return Compilation {
                    graph,
                    diagnostics,
                    source_map,
                    image_plan: None,
                    hir: Some(hir),
                    gir: Some(gir),
                    gir_stats: frontend.gir_stats,
                    lir: Some(lir),
                    raw_contract: Some(raw_contract),
                    x64,
                    a64,
                    action_key,
                    docs: Some(frontend.docs),
                    #[cfg(any(test, feature = "test-support"))]
                    mono_summary,
                    #[cfg(test)]
                    interpreter_metadata,
                };
            }
        };
        graph.complete(ActionKind::PlanBackend, "内存 image plan");

        let attachment = resources.attach(descriptor.name);
        graph.complete(
            ActionKind::AttachRuntime,
            format!(
                "{} 个 Gugu 源单元，rt0={}，{} 个 raw size class / {} 个 shard / {} 个常驻 node",
                attachment.source_count,
                attachment.rt0,
                raw_contract.class_count(),
                raw_contract.shard_count(),
                raw_contract.message_node_capacity()
            ),
        );
        graph.complete(ActionKind::ValidateImage, "image plan 校验通过");
        graph.complete(ActionKind::EmitImage, "镜像已生成，由宿主工具物化");

        let image_plan = Some(ImagePlan::new(backend_plan, attachment, &raw_contract));
        diagnostics.sort();
        Compilation {
            graph,
            diagnostics,
            source_map,
            image_plan,
            hir: Some(hir),
            gir: Some(gir),
            gir_stats: frontend.gir_stats,
            lir: Some(lir),
            raw_contract: Some(raw_contract),
            x64,
            a64,
            action_key,
            docs: Some(frontend.docs),
            #[cfg(any(test, feature = "test-support"))]
            mono_summary,
            #[cfg(test)]
            interpreter_metadata,
        }
    }
}

/// 编译器构建身份。`unicode-` 后缀是目标 Unicode 数据版本，另附依赖 crate 提供的表版本。
///
/// 规范化与分段表来自依赖，版本不必等于目标版本；两者的实际版本必须进身份，否则 crate 升级
/// 会改变文本行为却不改变缓存键。
pub(crate) fn compiler_identity() -> String {
    let (normalization, segmentation) = runtime::text::table_versions();
    format!(
        "gugu-compiler-{} unicode-{} unicode-tables-normalization-{} segmentation-{} \
         runtime-artifact-schema-{} core-revision-{}",
        env!("CARGO_PKG_VERSION"),
        UNICODE_VERSION,
        normalization,
        segmentation,
        gugu_compiler_core::ARTIFACT_SCHEMA,
        gugu_compiler_core::GBC_SCHEMA,
    )
}

/// 最终 Mach-O 镜像还依赖共享 writer 的版本；x64 机器片段本身不包含链接后的字节。
fn action_compiler_identity(target: TargetName, has_codegen: bool) -> String {
    let identity = compiler_identity();
    if has_codegen && target.descriptor().object_format == target::ObjectFormat::MachO64 {
        format!(
            "{identity} macho-writer-revision-{}",
            backend::macho::IMAGE_WRITER_REVISION
        )
    } else {
        identity
    }
}

/// 工具链的目标 Unicode 数据版本：编码、大小写映射与随附 case fold 数据都按这一版；
/// 规范化与分段表来自依赖，实际版本记录在 [`compiler_identity`] 里。
pub const UNICODE_VERSION: &str = runtime::text::UNICODE_VERSION;

/// aarch64 整程序装配产物与解析它的 glue 绑定表。
#[derive(Clone, Debug)]
struct A64Codegen {
    program: backend::a64::program::Program,
    glues: backend::x64::glue::RuntimeGlueBindings,
}

/// 一次编译的机器世界产出：x64 片段世界或 a64 整程序装配。
enum MachineCodegen {
    X64(Box<backend::x64::codegen::X64World>),
    A64(Box<A64Codegen>),
}

/// 写进 action key 的编码器身份、片段指纹与 glue 摘要。
struct CodegenKey {
    encoder: [u8; 32],
    fragments: [u8; 32],
    glues: Vec<u8>,
}

/// 按目标描述符选择 LIR `TargetOracle`：x86_64 走 x64 表与 baseline verifier，
/// aarch64 复用 a64 lowering 的同一分派（见 `a64::oracle::A64Oracle`）。
fn target_oracle(target: TargetName) -> Box<dyn lir::target::TargetOracle> {
    match target.descriptor().arch {
        crate::target::Architecture::Aarch64 => {
            Box::new(backend::a64::oracle::A64Oracle::new(target.name()))
        }
        _ => Box::new(backend::x64::oracle::X64Oracle::new(
            target.descriptor().cpu_baseline,
        )),
    }
}

/// 按目标架构分派机器码生成：x64 录片段世界，aarch64 装配整程序镜像。
#[expect(
    clippy::too_many_arguments,
    reason = "机器码生成需要冻结前端各层产物与 runtime 契约"
)]
fn build_machine_codegen(
    target: TargetName,
    lir: &lir::Validated,
    universe: &gugu_gir::late::universe::TypeUniverse,
    raw_contract: &RuntimeRawContractV1,
    queries: &QueryEngine,
    source_map: &SourceMap,
    entry: [u8; 32],
    glues: backend::x64::glue::RuntimeGlueBindings,
    installed: &gugu_gir::functions::InstalledFunctions,
    prebuilt: Option<&crate::runtime::RuntimePrebuiltV1>,
    native_link: &NativeLink,
) -> Result<MachineCodegen, Vec<Diagnostic>> {
    let descriptor = target.descriptor();
    if !matches!(descriptor.arch, crate::target::Architecture::Aarch64) {
        return backend::x64::codegen::build(
            lir,
            universe,
            raw_contract,
            target,
            queries,
            source_map,
            &entry,
            glues,
            (installed, prebuilt),
        )
        .map(|world| MachineCodegen::X64(Box::new(world)));
    }
    let a64_error = |error: backend::a64::Error| {
        vec![Diagnostic::error(
            DiagnosticCode::BackendInvariant,
            error.0,
            error.1.as_ref().map(|location| location.span(source_map)),
        )]
    };
    let catalog = backend::a64::runtime::Catalog::from_resolved(&glues, lir).map_err(a64_error)?;
    let platform = match descriptor.os {
        OperatingSystem::Linux => backend::a64::foreign::Platform::Linux,
        OperatingSystem::Macos => backend::a64::foreign::Platform::Darwin,
        os => {
            return Err(vec![Diagnostic::error(
                DiagnosticCode::BackendInvariant,
                format!("aarch64 目标不支持 OS {os:?}"),
                None,
            )]);
        }
    };
    let gc_metadata = raw_contract.gc_metadata();
    let program = backend::a64::program::build(&backend::a64::program::ProgramRequest {
        bodies: lir.bodies(),
        entry,
        platform,
        catalog: &catalog,
        gc_types: &gc_metadata.type_section,
        gc_meta: &gc_metadata.metadata_section,
        cage_bytes: raw_contract.compression().cage_bytes(),
        interpreter: native_link.interpreter.as_deref().unwrap_or(""),
        identifier: "gugu",
        universe: Some(universe),
        imports: &native_link.imports,
        functions: Some(
            backend::a64::installed::Functions::new(lir, installed, prebuilt).map_err(a64_error)?,
        ),
    })
    .map_err(a64_error)?;
    Ok(MachineCodegen::A64(Box::new(A64Codegen { program, glues })))
}

/// 前端 action 的完整输入集合：identity、host/target、源码摘要、cfg 与 registry 摘要。
#[expect(
    clippy::too_many_arguments,
    reason = "action key 需要冻结前端、LIR、raw 契约与 artifact 身份"
)]
fn compilation_action_key(
    target: TargetName,
    source_map: &SourceMap,
    frontend: &frontend::FrontendOutput,
    lir: &lir::Validated,
    raw_contract: &RuntimeRawContractV1,
    runtime_artifact: [u8; 32],
    codegen: Option<CodegenKey>,
    plan: Option<(bool, &frontend::cfg::CfgContext)>,
    native_link: &NativeLink,
    embed: Option<&EmbedHost>,
) -> project::ActionKey {
    const EMPTY_PLAN: (bool, Option<&frontend::cfg::CfgContext>) = (true, None);
    let (require_main, cfg) = plan
        .map(|(require_main, cfg)| (require_main, Some(cfg)))
        .unwrap_or(EMPTY_PLAN);
    let fallback_cfg;
    let cfg = match cfg {
        Some(cfg) => cfg,
        None => {
            fallback_cfg = frontend::cfg::CfgContext::target_only(target);
            &fallback_cfg
        }
    };
    let mut inputs = ActionInputs::new(
        action_compiler_identity(target, codegen.is_some()),
        target.to_string(),
        target.to_string(),
        if require_main { "bin" } else { "lib" },
    );
    for snapshot in source_map.snapshots() {
        inputs.add_source(snapshot.logical_path(), snapshot.content());
    }
    for (key, value) in cfg.action_inputs() {
        inputs.set_cfg(key, value);
    }
    let mut packages = BTreeSet::new();
    for module in &frontend.modules {
        if let Some(package) = &module.package
            && packages.insert(&package.identity)
        {
            for (key, value) in package.cfg.action_inputs() {
                inputs.set_cfg(format!("package:{}:{key}", package.identity), value);
            }
            for (alias, (namespace, entry)) in &package.dependencies {
                inputs.set_cfg(
                    format!("package:{}:dependency:{alias}", package.identity),
                    format!("{namespace}:{entry}"),
                );
            }
        }
    }
    inputs.set_native_link_metadata(native_link.canonical_bytes());
    inputs.set_comptime_registry(frontend.comptime_registry.1);
    inputs.set_type_universe(frontend.mono.universe.fingerprint);
    inputs.set_late_constants(frontend.mono.late.fingerprint);
    for (key, hash) in &frontend.expansion_inputs.macros {
        inputs.add_macro_input(key.clone(), *hash);
    }
    if !frontend.expansion_inputs.budget.is_empty() {
        inputs.set_macro_budget(&frontend.expansion_inputs.budget);
    }
    if let Some(host) = embed {
        for (path, bytes) in host.recorded() {
            inputs.add_embedded_file(path.to_string_lossy().into_owned(), bytes);
        }
    }
    inputs.set_analysis_policy(frontend::analysis::AnalysisPolicyV1::default().canonical_bytes());
    inputs.set_analysis_world(frontend.analysis.input_fingerprint);
    inputs.set_generic_gir(frontend.gir.fingerprint);
    inputs.set_lir(lir.fingerprint());
    inputs.set_runtime_raw(raw_contract.fingerprint());
    inputs.set_runtime_artifact(runtime_artifact);
    inputs.set_target_descriptor(target.descriptor().digest());
    if let Some(codegen) = codegen {
        inputs.set_backend_encoder(codegen.encoder);
        inputs.set_backend_fragments(codegen.fragments);
        inputs.set_runtime_glues(codegen.glues);
    }
    inputs.set_query_registry(crate::query::registry_fingerprint());
    let mut policy = frontend::gir::pass::policy_bytes(lir.optimization_goal());
    policy.extend_from_slice(&lir::optimization_policy_bytes(lir.optimization_goal()));
    inputs.set_optimization_policy(policy);
    for (key, digest) in &frontend.mono.public_summaries {
        inputs.add_public_summary(key.clone(), digest);
    }
    inputs.key()
}

#[derive(Clone, Debug)]
struct FrontendPlan {
    entry: String,
    source_root: String,
    package_identity: String,
    require_main: bool,
    cfg: CfgContext,
    external_packages: BTreeSet<String>,
}

#[derive(Clone, Debug)]
struct LoadedInput {
    source_map: SourceMap,
    plan: Option<FrontendPlan>,
    /// `embed_file` 的编译输入根；内存源码等无文件系统边界的输入为 `None`。
    embed: Option<EmbedHost>,
    packages: Vec<gugu_sema::modules::PackageSources>,
}

impl LoadedInput {
    fn as_source_input(&mut self) -> SourceInput<'_> {
        match &mut self.plan {
            None => SourceInput::EmptyPackage,
            Some(plan) => SourceInput::Sources {
                source_map: &mut self.source_map,
                entry: &plan.entry,
                source_root: &plan.source_root,
                package_identity: &plan.package_identity,
                require_main: plan.require_main,
                cfg: &plan.cfg,
                external_packages: &plan.external_packages,
                embed: self.embed.as_ref(),
                packages: &self.packages,
            },
        }
    }

    fn detail(&self) -> String {
        match &self.plan {
            None => "空 package".to_owned(),
            Some(plan) => format!(
                "{} 个源码模块，入口 {}",
                self.source_map.snapshots().len(),
                plan.entry
            ),
        }
    }
}

#[derive(Debug)]
enum LoadInputError {
    Read {
        path: PathBuf,
        error: std::io::Error,
    },
    Snapshot(SourceError),
    /// target 源码树的结构违规：bootstrap 无法识别的源码树形态（例如符号链接）。
    SourceStructure {
        path: PathBuf,
        message: String,
    },
    ModuleTree {
        path: PathBuf,
        message: String,
    },
}

impl LoadInputError {
    fn diagnostic(&self) -> Diagnostic {
        match self {
            Self::Read { path, error } => Diagnostic::source_read(path, error),
            Self::Snapshot(error) => Diagnostic::source_error(error),
            Self::SourceStructure { path, message } => Diagnostic::error(
                DiagnosticCode::MalformedSource,
                message,
                Some(Span::detached(path, 0, 0)),
            ),
            Self::ModuleTree { path, message } => Diagnostic::error(
                DiagnosticCode::ModuleInvalidPath,
                message,
                Some(Span::detached(path, 0, 0)),
            ),
        }
    }
}

fn load_input(input: CompileInput, target: TargetName) -> Result<LoadedInput, LoadInputError> {
    match input {
        CompileInput::EmptyPackage => Ok(LoadedInput {
            packages: Vec::new(),
            source_map: SourceMap::empty(),
            plan: None,
            embed: None,
        }),
        #[cfg(feature = "runtime-gc-probes")]
        CompileInput::RuntimeGcProbe { case } => Ok(LoadedInput {
            packages: Vec::new(),
            source_map: SourceMap::empty(),
            plan: Some(FrontendPlan {
                entry: "std/runtime/fixtures/gc_image.gg".to_owned(),
                source_root: String::new(),
                package_identity: "runtime-gc-probes".to_owned(),
                require_main: true,
                cfg: {
                    let mut custom = BTreeMap::new();
                    custom.insert("runtime_gc_case".to_owned(), Some(case));
                    CfgContext::new(target, [], [], false, false, custom)
                },
                external_packages: BTreeSet::new(),
            }),
            embed: None,
        }),
        CompileInput::SingleFileSource {
            path,
            source,
            test,
            bench,
        } => {
            let logical = logical_input_path(&path).map_err(LoadInputError::Snapshot)?;
            let snapshot =
                SourceSnapshot::from_string(logical, source).map_err(LoadInputError::Snapshot)?;
            loaded_single(snapshot, target, true, None, test, bench)
        }
        CompileInput::File {
            path,
            logical_path,
            require_main,
        } => {
            let bytes = fs::read(&path).map_err(|error| LoadInputError::Read {
                path: path.clone(),
                error,
            })?;
            let logical = match logical_path {
                Some(logical) => logical,
                None => logical_input_path(&path).map_err(LoadInputError::Snapshot)?,
            };
            // 输入根即文件所在目录；裸文件名的空父路径表示当前目录。
            let root = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .canonicalize()
                .map_err(|error| LoadInputError::Read {
                    path: path.clone(),
                    error,
                })?;
            let dirs = [(
                Path::new(&logical)
                    .parent()
                    .unwrap_or_else(|| Path::new(""))
                    .to_path_buf(),
                root.clone(),
            )]
            .into_iter()
            .collect();
            let snapshot = SourceSnapshot::from_owned_bytes(logical, bytes)
                .map_err(LoadInputError::Snapshot)?;
            loaded_single(
                snapshot,
                target,
                require_main,
                Some(EmbedHost::new(root, dirs)),
                false,
                false,
            )
        }
        CompileInput::Project {
            sources,
            package_identity,
            require_main,
            declared_features,
            enabled_features,
            external_packages,
            dependencies,
            dependency_domain,
            test,
            bench,
            harness,
            isolate_harness,
            custom_cfg,
            generated_modules,
            build_task,
        } => load_project_sources(
            &sources,
            package_identity,
            require_main,
            {
                // build 域定义 cfg(build_task)：build.gg 可据此区分自身与普通 target 编译。
                let mut custom_cfg = custom_cfg;
                if build_task {
                    custom_cfg.insert("build_task".to_owned(), None);
                }
                CfgContext::new(
                    target,
                    declared_features,
                    enabled_features,
                    test,
                    bench,
                    custom_cfg,
                )
                .with_harness(harness)
                .with_isolated_harness(isolate_harness)
            },
            external_packages,
            generated_modules,
            build_task,
            dependencies.map(|dependencies| *dependencies),
            dependency_domain,
        ),
    }
}

fn loaded_single(
    snapshot: SourceSnapshot,
    target: TargetName,
    require_main: bool,
    embed: Option<EmbedHost>,
    test: bool,
    bench: bool,
) -> Result<LoadedInput, LoadInputError> {
    let entry = snapshot.logical_path().to_owned();
    let source_map =
        SourceMap::new(vec![snapshot]).map_err(|error| LoadInputError::ModuleTree {
            path: PathBuf::from(&entry),
            message: error.to_string(),
        })?;
    Ok(LoadedInput {
        packages: Vec::new(),
        source_map,
        plan: Some(FrontendPlan {
            entry,
            source_root: String::new(),
            package_identity: "single-file".to_owned(),
            require_main,
            cfg: CfgContext::new(target, [], [], test, bench, BTreeMap::new()),
            external_packages: BTreeSet::new(),
        }),
        embed,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "源码加载需要 package 布局、cfg 与外部 package 上下文"
)]
fn load_project_sources(
    sources: &ProjectSources,
    package_identity: String,
    require_main: bool,
    cfg: CfgContext,
    external_packages: BTreeSet<String>,
    generated_modules: Vec<(String, String)>,
    build_task: bool,
    dependencies: Option<(LockGraph, Vec<DependencyInput>)>,
    dependency_domain: DependencyDomain,
) -> Result<LoadedInput, LoadInputError> {
    let package_root = sources.package_root.as_path();
    let source_root = sources.source_root.as_path();
    let entry = sources.entry.as_path();
    let paths = sources.paths(build_task)?;
    // 输入根即 package 根：每个源文件的逻辑父目录映射回物理父目录。
    let embed_root = package_root
        .canonicalize()
        .map_err(|error| LoadInputError::Read {
            path: package_root.to_path_buf(),
            error,
        })?;
    let mut embed_dirs = BTreeMap::new();
    let mut snapshots = Vec::with_capacity(paths.len());
    for path in paths {
        let logical = project_logical_path(package_root, &path)?;
        embed_dirs.insert(
            Path::new(&logical)
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .to_path_buf(),
            path.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| package_root.to_path_buf()),
        );
        snapshots.push(read_project_snapshot(&path, &logical)?);
    }
    let entry = project_logical_path(package_root, entry)?;
    let cfg = cfg.with_project_entry(&entry);
    let source_root = if package_root == source_root {
        String::new()
    } else {
        project_logical_path(package_root, source_root)?
    };
    for (name, content) in generated_modules {
        let logical = generated_logical_path(&source_root, &name).map_err(|message| {
            LoadInputError::ModuleTree {
                path: package_root.to_path_buf(),
                message,
            }
        })?;
        let snapshot = SourceSnapshot::from_string(&logical, content).map_err(|error| {
            LoadInputError::ModuleTree {
                path: package_root.to_path_buf(),
                message: format!("build task 生成模块 `{name}` 无效: {error}"),
            }
        })?;
        snapshots.push(snapshot);
    }
    let mut embed = EmbedHost::new(embed_root, embed_dirs);
    let packages = if let Some((lock, inputs)) = dependencies {
        dependency_sources::load(
            &mut snapshots,
            &mut embed,
            &lock,
            &inputs,
            &package_identity,
            &source_root,
            &cfg,
            &external_packages,
            dependency_domain,
        )?
    } else {
        Vec::new()
    };
    let source_map = SourceMap::new(snapshots).map_err(|error| LoadInputError::ModuleTree {
        path: package_root.to_path_buf(),
        message: error.to_string(),
    })?;
    Ok(LoadedInput {
        source_map,
        plan: Some(FrontendPlan {
            entry,
            source_root,
            package_identity,
            require_main,
            cfg,
            external_packages,
        }),
        embed: Some(embed),
        packages,
    })
}

/// 把 build task `emit_module` 的 `generated.<name>` 映射成逻辑源码路径：
/// `name` 按 `.` 分段落在 target 源码根下的 `generated/` 目录。
fn generated_logical_path(source_root: &str, name: &str) -> Result<String, String> {
    let mut segments = Vec::new();
    for segment in name.split('.') {
        if segment.is_empty()
            || !segment
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            || segment.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return Err(format!("emit_module 名称 `{name}` 不是合法模块段"));
        }
        segments.push(segment);
    }
    let relative = format!("generated/{}.gg", segments.join("/"));
    Ok(if source_root.is_empty() {
        relative
    } else {
        format!("{source_root}/{relative}")
    })
}

fn read_project_snapshot(path: &Path, logical: &str) -> Result<SourceSnapshot, LoadInputError> {
    let bytes = fs::read(path).map_err(|error| LoadInputError::Read {
        path: path.to_path_buf(),
        error,
    })?;
    SourceSnapshot::from_owned_bytes(logical, bytes).map_err(LoadInputError::Snapshot)
}

fn project_logical_path(package_root: &Path, path: &Path) -> Result<String, LoadInputError> {
    let relative = path
        .strip_prefix(package_root)
        .map_err(|_| LoadInputError::ModuleTree {
            path: path.to_path_buf(),
            message: "target 路径越过 package 根".to_owned(),
        })?;
    let logical = relative
        .to_str()
        .ok_or_else(|| {
            LoadInputError::Snapshot(SourceError::InvalidPath {
                path: relative.to_string_lossy().into_owned(),
            })
        })?
        .replace(std::path::MAIN_SEPARATOR, "/");
    crate::source::normalize_logical_path(Path::new(&logical)).map_err(LoadInputError::Snapshot)
}

fn logical_input_path(path: &Path) -> Result<PathBuf, SourceError> {
    let relative = if !path.is_absolute() {
        path.to_path_buf()
    } else {
        // 绝对输入优先按工作目录相对名推导；无法剥离时退回末尾两个普通分量，
        // 保留目录信息、避免同名不同目录被合并，也不依赖宿主硬编码占位名。
        std::env::current_dir()
            .ok()
            .and_then(|current| path.strip_prefix(current).ok())
            .filter(|relative| !relative.as_os_str().is_empty())
            .map(PathBuf::from)
            .or_else(|| trailing_components(path))
            .unwrap_or_default()
    };
    // 保留原生分量直到统一校验，不能跳过非 UTF-8 名称或抹掉相对输入的根前缀。
    crate::source::normalize_logical_path(&relative).map(PathBuf::from)
}

/// 取出绝对路径末尾两个普通分量作为逻辑名，方便诊断定位且与工作目录无关。
fn trailing_components(path: &std::path::Path) -> Option<PathBuf> {
    let names = path
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(value) => Some(value),
            _ => None,
        })
        .rev()
        .take(2)
        .collect::<Vec<_>>();
    let mut names = names.into_iter().rev();
    let mut logical = names.next()?.to_os_string();
    for name in names {
        // 拼接原始分量，避免 PathBuf::push 把内部形似盘符的文件名重解释为前缀。
        logical.push("/");
        logical.push(name);
    }
    Some(PathBuf::from(logical))
}

/// 内存镜像计划，不是可执行文件。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImagePlan {
    target: TargetName,
    entry: String,
    function_count: u32,
    runtime_source_count: u32,
    runtime_glue_bound: u32,
    runtime_glue_stubbed: u32,
    runtime_glue_fingerprint: [u8; 32],
    runtime_checks_elided_count: u32,
    mono_instance_count: u32,
    mono_root_count: u32,
    mono_graph_fingerprint: [u8; 32],
    type_id_count: u32,
    type_universe_fingerprint: [u8; 32],
    late_constant_count: u32,
    late_constants_fingerprint: [u8; 32],
    gir_body_count: u32,
    gir_block_count: u32,
    gir_statement_count: u32,
    gir_fingerprint: [u8; 32],
    lir_body_count: u32,
    lir_block_count: u32,
    lir_instruction_count: u32,
    lir_memory_operation_count: u32,
    lir_safepoint_count: u32,
    lir_fingerprint: [u8; 32],
    optimization_revision: u32,
    optimization_goal: OptimizationGoal,
    poll_budget: u32,
    poll_count: u32,
    poll_free_leaf_count: u32,
    poll_summary_fingerprint: [u8; 32],
    raw_size_class_count: u32,
    raw_shard_count: u32,
    raw_batch_max_items: u32,
    raw_batch_soft_bytes: u64,
    raw_message_node_capacity: u32,
    raw_model_fingerprint: [u8; 32],
    coroutine_runtime: CoroutineRuntimeContract,
    scheduler_local_capacity: u32,
    scheduler_remote_shard_count: u32,
    scheduler_batch_max_items: u32,
    scheduler_service_interval: u32,
    scheduler_service_batch: u32,
    scheduler_contract_fingerprint: [u8; 32],
    scheduler_runtime: SchedulerRuntimeContract,
    foreign_max_blocking_workers: u32,
    foreign_ordinary_sites: u32,
    foreign_dirty_sites: u32,
    foreign_leaf_sites: u32,
    blocking_io_sites: u32,
    foreign_contract_fingerprint: [u8; 32],
    foreign_runtime: crate::runtime::ForeignRuntimeContract,
    wait_inline_select_cases: u32,
    wait_scratch_class_count: u32,
    wait_node_class_count: u32,
    wait_contract_fingerprint: [u8; 32],
    wait_demand: WaitDemand,
    wait_runtime: WaitRuntimeContract,
    sync_contract_fingerprint: [u8; 32],
    sync_demand: crate::runtime::SyncDemand,
    sync_primitive_count: u32,
    sync_runtime: crate::runtime::SyncRuntimeContract,
    stackmap_function_count: u32,
    stackmap_safepoint_count: u32,
    stackmap_map_count: u32,
    stackmap_root_words: u32,
    stackmap_contract_fingerprint: [u8; 32],
    stackmap_demand: crate::runtime::StackMapDemand,
    gc_metadata_type_count: u32,
    gc_metadata_trace_bytes: u32,
    gc_metadata_value_bytes: u32,
    gc_metadata_vtable_count: u32,
    gc_metadata_root_count: u32,
    gc_metadata_arena_bytes: u64,
    gc_metadata_block_bytes: u32,
    gc_metadata_line_bytes: u32,
    gc_metadata_contract_fingerprint: [u8; 32],
    gc_metadata_demand: crate::runtime::GcMetadataDemand,
    gc_type_section: Vec<u8>,
    gc_metadata_section: Vec<u8>,
    gc_type_section_fingerprint: [u8; 32],
    gc_metadata_section_fingerprint: [u8; 32],
    barrier_contract_fingerprint: [u8; 32],
    barrier_demand: crate::runtime::BarrierDemand,
    barrier_card_granularity_bytes: u32,
    barrier_card_mark_buffer_entries: u32,
    barrier_card_mark_stamp_entries: u32,
    barrier_flush_reason_count: u32,
    barrier_card_mark_batch_fields: u32,
    barrier_record_count: u32,
    barrier_runtime: crate::runtime::BarrierRuntimeContract,
    edge_contract_fingerprint: [u8; 32],
    edge_demand: crate::runtime::EdgeDemand,
    edge_runtime: crate::runtime::EdgeRuntimeContract,
    local_heap_contract_fingerprint: [u8; 32],
    local_heap_demand: crate::runtime::LocalHeapDemand,
    local_heap_runtime: crate::runtime::LocalHeapRuntimeContract,
    shared_heap_contract_fingerprint: [u8; 32],
    shared_heap_demand: crate::runtime::SharedHeapDemand,
    shared_heap_runtime: crate::runtime::SharedHeapRuntimeContract,
    block_return_contract_fingerprint: [u8; 32],
    block_return_demand: crate::runtime::BlockReturnDemand,
    block_return_runtime: crate::runtime::BlockReturnRuntimeContract,
    compression_contract_fingerprint: [u8; 32],
    compression_demand: crate::runtime::CompressionDemand,
    compression_runtime: crate::runtime::CompressionRuntimeContract,
    compression_capability: PointerCompression,
    routing_contract_fingerprint: [u8; 32],
    routing_demand: crate::runtime::RoutingDemand,
    routing_runtime: crate::runtime::RoutingRuntimeContract,
    provenance_contract_fingerprint: [u8; 32],
    provenance_demand: crate::runtime::ProvenanceDemand,
    provenance_runtime: crate::runtime::ProvenanceRuntimeContract,
    combining_contract_fingerprint: [u8; 32],
    combining_demand: crate::runtime::CombiningDemand,
    combining_runtime: crate::runtime::CombiningRuntimeContract,
    mark_contract_fingerprint: [u8; 32],
    mark_demand: crate::runtime::MarkDemand,
    mark_runtime: crate::runtime::MarkRuntimeContract,
    mark_cycle_state_count: u32,
    mark_condition_count: u32,
    mark_snapshot_participant_count: u32,
    mark_credit_pool: u64,
    mark_mailbox_consumer_count: u32,
    mark_ticket_field_count: u32,
    mark_record_count: u32,
    pacing_contract_fingerprint: [u8; 32],
    pacing_profile: String,
    pacing_profile_revision: u32,
    pacing_min_growth_budget: u64,
    pacing_assist_threshold: u64,
    pacing_assist_quantum: u64,
    pacing_mark_cost_per_byte: u32,
    pacing_gc_cpu_fraction: u32,
    pacing_gc_cpu_window_cost: u64,
    pacing_remark_cost_budget: u64,
    pacing_evacuation_pause_bytes: u64,
    pacing_evacuation_pause_roots: u32,
    pacing_evacuation_pause_fields: u32,
    pacing_pressure_enter_ratio: u32,
    pacing_pressure_clear_ratio: u32,
    pacing_credit_source_count: u32,
    pacing_pressure_poll_bytes: u64,
    pacing_owner_drain_items: u32,
    pacing_owner_drain_bytes: u64,
    pacing_owner_drain_interval_bytes: u64,
    turn_region_sites: u32,
    turn_region_publish_sites: u32,
    turn_region_reset_sites: u32,
    turn_region_promote_sites: u32,
    turn_region_transfer_sites: u32,
    turn_region_capacity_class_count: u32,
    turn_region_object_limit: u32,
    turn_region_max_bytes: u64,
    turn_region_total_bytes: u64,
    turn_region_contract_fingerprint: [u8; 32],
    turn_region_demand: crate::runtime::TurnRegionDemand,
    turn_region_runtime: crate::runtime::TurnRegionRuntimeContract,
    pacing_demand: crate::runtime::GcPacingDemand,
    pacing_runtime: crate::runtime::GcPacingRuntimeContract,
    resource_cell_header_bytes: u32,
    resource_class_count: u32,
    resource_kind_count: u32,
    release_descriptor_count: u32,
    resource_sites: u32,
    release_sites: u32,
    platform_profile: String,
    platform_op_count: u32,
    platform_range_class_count: u32,
    platform_contract_fingerprint: [u8; 32],
    platform_range_demand: PlatformRangeDemand,
    ledger_category_count: u32,
    rt0_step_count: u32,
    rt0_lifecycle_count: u32,
    startup_config_var_count: u32,
    startup_fatal_count: u32,
    report_reason_count: u32,
    rt0_emergency_buffer_bytes: u32,
    rt0_contract_fingerprint: [u8; 32],
    rt0_entry_present: bool,
    rt0_main_returns_result: bool,
    placement_count: u32,
    turn_region_count: u32,
    local_heap_count: u32,
    shared_heap_count: u32,
    placement_fingerprint: [u8; 32],
    rt0: Rt0Boundary,
    semantic_fingerprint: [u8; 32],
    target_descriptor_digest: [u8; 32],
    target_page_size: u32,
    target_cpu_baseline: CpuBaseline,
    import_policy_revision: u32,
    x64_encoder_fingerprint: [u8; 32],
    x64_form_count: u32,
    x64_lowering_revision: u32,
    x64_site_count: u32,
    x64_instruction_count: u32,
    x64_encoded_bytes: u32,
    x64_relocation_count: u32,
    x64_cold_edge_count: u32,
    x64_decode_sequence_bytes: u32,
    x64_fragment_fingerprint: [u8; 32],
    x64_rel8_count: u32,
    x64_hot_block_count: u32,
    x64_cold_block_count: u32,
    x64_entry_symbol: String,
    x64_frame_size_max: u32,
    x64_spill_slot_count: u32,
    x64_spill_bytes: u32,
    x64_saved_gpr_count: u32,
    x64_reload_count: u32,
    x64_spill_store_count: u32,
    x64_copy_move_count: u32,
    x64_copy_cycle_count: u32,
    x64_peak_live_gpr: u32,
    x64_peak_live_xmm: u32,
    x64_allocated_values: u32,
    coroutine_stack_check_offset: u32,
    scheduler_poll_flags_offset: u32,
    x64_stackmap_name: String,
    x64_unwind_name: String,
    x64_source_name: String,
    x64_stackmap_section: Vec<u8>,
    x64_unwind_section: Vec<u8>,
    x64_source_section: Vec<u8>,
    x64_stackmap_functions: u32,
    x64_stackmap_safepoints: u32,
    x64_stackmap_maps: u32,
    x64_unwind_functions: u32,
    x64_landing_count: u32,
    x64_source_records: u32,
    x64_metadata_fingerprint: [u8; 32],
    linux_image: Vec<u8>,
    linux_image_kind: String,
    linux_entry_vaddr: u64,
    linux_relative_relocs: u32,
    linux_load_segments: u32,
    linux_interpreter: String,
    linux_image_fingerprint: [u8; 32],
    windows_image: Vec<u8>,
    macos_image: Vec<u8>,
    windows_image_kind: String,
    windows_entry_rva: u32,
    windows_reloc_count: u32,
    windows_import_dlls: u32,
    windows_image_fingerprint: [u8; 32],
}

impl ImagePlan {
    fn new(
        plan: BackendPlan,
        attachment: runtime::RuntimeAttachment,
        raw: &RuntimeRawContractV1,
    ) -> Self {
        let gc_type_section_fingerprint =
            crate::hash::hash_domain("gugu-gc-type-section-v1", &plan.gc_type_section);
        let gc_metadata_section_fingerprint =
            crate::hash::hash_domain("gugu-gc-metadata-section-v1", &plan.gc_metadata_section);
        Self {
            target: plan.target,
            entry: plan.entry,
            function_count: plan.function_count,
            runtime_source_count: attachment.source_count,
            runtime_glue_bound: plan.runtime_glue_bound,
            runtime_glue_stubbed: plan.runtime_glue_stubbed,
            runtime_glue_fingerprint: plan.runtime_glue_fingerprint,
            runtime_checks_elided_count: plan.runtime_checks_elided_count,
            mono_instance_count: plan.mono_instance_count,
            mono_root_count: plan.mono_root_count,
            mono_graph_fingerprint: plan.mono_graph_fingerprint,
            type_id_count: plan.type_id_count,
            type_universe_fingerprint: plan.type_universe_fingerprint,
            late_constant_count: plan.late_constant_count,
            late_constants_fingerprint: plan.late_constants_fingerprint,
            gir_body_count: plan.gir_body_count,
            gir_block_count: plan.gir_block_count,
            gir_statement_count: plan.gir_statement_count,
            gir_fingerprint: plan.gir_fingerprint,
            lir_body_count: plan.lir_body_count,
            lir_block_count: plan.lir_block_count,
            lir_instruction_count: plan.lir_instruction_count,
            lir_memory_operation_count: plan.lir_memory_operation_count,
            lir_safepoint_count: plan.lir_safepoint_count,
            lir_fingerprint: plan.lir_fingerprint,
            optimization_revision: plan.optimization_revision,
            optimization_goal: plan.optimization_goal,
            poll_budget: plan.poll_budget,
            poll_count: plan.poll_count,
            poll_free_leaf_count: plan.poll_free_leaf_count,
            poll_summary_fingerprint: plan.poll_summary_fingerprint,
            raw_size_class_count: raw.class_count(),
            raw_shard_count: raw.shard_count(),
            raw_batch_max_items: raw.batch_limits().items,
            raw_batch_soft_bytes: raw.batch_limits().batch_soft_bytes,
            raw_message_node_capacity: raw.message_node_capacity(),
            raw_model_fingerprint: raw.fingerprint(),
            coroutine_runtime: plan.coroutine_runtime,
            scheduler_local_capacity: plan.scheduler_local_capacity,
            scheduler_remote_shard_count: plan.scheduler_remote_shard_count,
            scheduler_batch_max_items: plan.scheduler_batch_max_items,
            scheduler_service_interval: plan.scheduler_service_interval,
            scheduler_service_batch: plan.scheduler_service_batch,
            scheduler_contract_fingerprint: plan.scheduler_contract_fingerprint,
            scheduler_runtime: plan.scheduler_runtime,
            foreign_max_blocking_workers: plan.foreign_max_blocking_workers,
            foreign_ordinary_sites: plan.foreign_ordinary_sites,
            foreign_dirty_sites: plan.foreign_dirty_sites,
            foreign_leaf_sites: plan.foreign_leaf_sites,
            blocking_io_sites: plan.blocking_io_sites,
            foreign_contract_fingerprint: plan.foreign_contract_fingerprint,
            foreign_runtime: plan.foreign_runtime,
            wait_inline_select_cases: plan.wait_inline_select_cases,
            wait_scratch_class_count: plan.wait_scratch_class_count,
            wait_node_class_count: plan.wait_node_class_count,
            wait_contract_fingerprint: plan.wait_contract_fingerprint,
            wait_demand: plan.wait_demand,
            wait_runtime: plan.wait_runtime,
            sync_contract_fingerprint: plan.sync_contract_fingerprint,
            sync_demand: plan.sync_demand,
            sync_primitive_count: plan.sync_primitive_count,
            sync_runtime: plan.sync_runtime,
            stackmap_function_count: plan.stackmap_function_count,
            stackmap_safepoint_count: plan.stackmap_safepoint_count,
            stackmap_map_count: plan.stackmap_map_count,
            stackmap_root_words: plan.stackmap_root_words,
            stackmap_contract_fingerprint: plan.stackmap_contract_fingerprint,
            stackmap_demand: plan.stackmap_demand,
            gc_metadata_type_count: plan.gc_metadata_type_count,
            gc_metadata_trace_bytes: plan.gc_metadata_trace_bytes,
            gc_metadata_value_bytes: plan.gc_metadata_value_bytes,
            gc_metadata_vtable_count: plan.gc_metadata_vtable_count,
            gc_metadata_root_count: plan.gc_metadata_root_count,
            gc_metadata_arena_bytes: plan.gc_metadata_arena_bytes,
            gc_metadata_block_bytes: plan.gc_metadata_block_bytes,
            gc_metadata_line_bytes: plan.gc_metadata_line_bytes,
            gc_metadata_contract_fingerprint: plan.gc_metadata_contract_fingerprint,
            gc_metadata_demand: plan.gc_metadata_demand,
            gc_type_section: plan.gc_type_section,
            gc_metadata_section: plan.gc_metadata_section,
            gc_type_section_fingerprint,
            gc_metadata_section_fingerprint,
            barrier_contract_fingerprint: plan.barrier_contract_fingerprint,
            barrier_demand: plan.barrier_demand,
            barrier_card_granularity_bytes: plan.barrier_card_granularity_bytes,
            barrier_card_mark_buffer_entries: plan.barrier_card_mark_buffer_entries,
            barrier_card_mark_stamp_entries: plan.barrier_card_mark_stamp_entries,
            barrier_flush_reason_count: plan.barrier_flush_reason_count,
            barrier_card_mark_batch_fields: plan.barrier_card_mark_batch_fields,
            barrier_record_count: plan.barrier_record_count,
            barrier_runtime: plan.barrier_runtime,
            edge_contract_fingerprint: plan.edge_contract_fingerprint,
            edge_demand: plan.edge_demand,
            edge_runtime: plan.edge_runtime,
            local_heap_contract_fingerprint: plan.local_heap_contract_fingerprint,
            local_heap_demand: plan.local_heap_demand,
            local_heap_runtime: plan.local_heap_runtime,
            shared_heap_contract_fingerprint: plan.shared_heap_contract_fingerprint,
            shared_heap_demand: plan.shared_heap_demand,
            shared_heap_runtime: plan.shared_heap_runtime,
            block_return_contract_fingerprint: plan.block_return_contract_fingerprint,
            block_return_demand: plan.block_return_demand,
            block_return_runtime: plan.block_return_runtime,
            compression_contract_fingerprint: plan.compression_contract_fingerprint,
            compression_demand: plan.compression_demand,
            compression_runtime: plan.compression_runtime,
            compression_capability: plan.compression_capability,
            routing_contract_fingerprint: plan.routing_contract_fingerprint,
            routing_demand: plan.routing_demand,
            routing_runtime: plan.routing_runtime,
            provenance_contract_fingerprint: plan.provenance_contract_fingerprint,
            provenance_demand: plan.provenance_demand,
            provenance_runtime: plan.provenance_runtime,
            combining_contract_fingerprint: plan.combining_contract_fingerprint,
            combining_demand: plan.combining_demand,
            combining_runtime: plan.combining_runtime,
            mark_contract_fingerprint: plan.mark_contract_fingerprint,
            mark_demand: plan.mark_demand,
            mark_runtime: plan.mark_runtime,
            mark_cycle_state_count: plan.mark_cycle_state_count,
            mark_condition_count: plan.mark_condition_count,
            mark_snapshot_participant_count: plan.mark_snapshot_participant_count,
            mark_credit_pool: plan.mark_credit_pool,
            mark_mailbox_consumer_count: plan.mark_mailbox_consumer_count,
            mark_ticket_field_count: plan.mark_ticket_field_count,
            mark_record_count: plan.mark_record_count,
            pacing_contract_fingerprint: plan.pacing_contract_fingerprint,
            pacing_profile: plan.pacing_profile,
            pacing_profile_revision: plan.pacing_profile_revision,
            pacing_min_growth_budget: plan.pacing_min_growth_budget,
            pacing_assist_threshold: plan.pacing_assist_threshold,
            pacing_assist_quantum: plan.pacing_assist_quantum,
            pacing_mark_cost_per_byte: plan.pacing_mark_cost_per_byte,
            pacing_gc_cpu_fraction: plan.pacing_gc_cpu_fraction,
            pacing_gc_cpu_window_cost: plan.pacing_gc_cpu_window_cost,
            pacing_remark_cost_budget: plan.pacing_remark_cost_budget,
            pacing_evacuation_pause_bytes: plan.pacing_evacuation_pause_bytes,
            pacing_evacuation_pause_roots: plan.pacing_evacuation_pause_roots,
            pacing_evacuation_pause_fields: plan.pacing_evacuation_pause_fields,
            pacing_pressure_enter_ratio: plan.pacing_pressure_enter_ratio,
            pacing_pressure_clear_ratio: plan.pacing_pressure_clear_ratio,
            pacing_credit_source_count: plan.pacing_credit_source_count,
            pacing_pressure_poll_bytes: plan.pacing_pressure_poll_bytes,
            pacing_owner_drain_items: plan.pacing_owner_drain_items,
            pacing_owner_drain_bytes: plan.pacing_owner_drain_bytes,
            pacing_owner_drain_interval_bytes: plan.pacing_owner_drain_interval_bytes,
            turn_region_sites: plan.turn_region_sites,
            turn_region_publish_sites: plan.turn_region_publish_sites,
            turn_region_reset_sites: plan.turn_region_reset_sites,
            turn_region_promote_sites: plan.turn_region_promote_sites,
            turn_region_transfer_sites: plan.turn_region_transfer_sites,
            turn_region_capacity_class_count: plan.turn_region_capacity_class_count,
            turn_region_object_limit: plan.turn_region_object_limit,
            turn_region_max_bytes: plan.turn_region_max_bytes,
            turn_region_total_bytes: plan.turn_region_total_bytes,
            turn_region_contract_fingerprint: plan.turn_region_contract_fingerprint,
            turn_region_demand: plan.turn_region_demand,
            turn_region_runtime: plan.turn_region_runtime,
            pacing_demand: plan.pacing_demand,
            pacing_runtime: plan.pacing_runtime,
            resource_cell_header_bytes: plan.resource_cell_header_bytes,
            resource_class_count: plan.resource_class_count,
            resource_kind_count: plan.resource_kind_count,
            release_descriptor_count: plan.release_descriptor_count,
            resource_sites: plan.resource_sites,
            release_sites: plan.release_sites,
            platform_profile: plan.platform_profile,
            platform_op_count: plan.platform_op_count,
            platform_range_class_count: plan.platform_range_class_count,
            platform_contract_fingerprint: plan.platform_contract_fingerprint,
            platform_range_demand: plan.platform_demand,
            ledger_category_count: plan.ledger_category_count,
            rt0_step_count: raw.rt0().steps().len() as u32,
            rt0_lifecycle_count: raw.rt0().states().len() as u32,
            startup_config_var_count: raw.rt0().startup_vars().len() as u32,
            startup_fatal_count: raw.rt0().fatal_kinds().len() as u32,
            report_reason_count: raw.rt0().report_reasons().len() as u32,
            rt0_emergency_buffer_bytes: raw.rt0().emergency().capacity_bytes,
            rt0_contract_fingerprint: raw.rt0().fingerprint(),
            rt0_entry_present: raw.rt0().demand().entry_present,
            rt0_main_returns_result: raw.rt0().demand().main_returns_result,
            placement_count: plan.placement_count,
            turn_region_count: plan.turn_region_count,
            local_heap_count: plan.local_heap_count,
            shared_heap_count: plan.shared_heap_count,
            placement_fingerprint: plan.placement_fingerprint,
            rt0: attachment.rt0,
            semantic_fingerprint: plan.semantic_fingerprint,
            target_descriptor_digest: plan.target_descriptor_digest,
            target_page_size: plan.target_page_size,
            target_cpu_baseline: plan.target_cpu_baseline,
            import_policy_revision: plan.import_policy_revision,
            x64_encoder_fingerprint: plan.x64_encoder_fingerprint,
            x64_form_count: plan.x64_form_count,
            x64_lowering_revision: plan.x64_lowering_revision,
            x64_site_count: plan.x64_site_count,
            x64_instruction_count: plan.x64_instruction_count,
            x64_encoded_bytes: plan.x64_encoded_bytes,
            x64_relocation_count: plan.x64_relocation_count,
            x64_cold_edge_count: plan.x64_cold_edge_count,
            x64_decode_sequence_bytes: plan.x64_decode_sequence_bytes,
            x64_fragment_fingerprint: plan.x64_fragment_fingerprint,
            x64_rel8_count: plan.x64_rel8_count,
            x64_hot_block_count: plan.x64_hot_block_count,
            x64_cold_block_count: plan.x64_cold_block_count,
            x64_entry_symbol: plan.x64_entry_symbol,
            x64_frame_size_max: plan.x64_frame_size_max,
            x64_spill_slot_count: plan.x64_spill_slot_count,
            x64_spill_bytes: plan.x64_spill_bytes,
            x64_saved_gpr_count: plan.x64_saved_gpr_count,
            x64_reload_count: plan.x64_reload_count,
            x64_spill_store_count: plan.x64_spill_store_count,
            x64_copy_move_count: plan.x64_copy_move_count,
            x64_copy_cycle_count: plan.x64_copy_cycle_count,
            x64_peak_live_gpr: plan.x64_peak_live_gpr,
            x64_peak_live_xmm: plan.x64_peak_live_xmm,
            x64_allocated_values: plan.x64_allocated_values,
            coroutine_stack_check_offset: plan.coroutine_stack_check_offset,
            scheduler_poll_flags_offset: plan.scheduler_poll_flags_offset,
            x64_stackmap_name: plan.x64_stackmap_name,
            x64_unwind_name: plan.x64_unwind_name,
            x64_source_name: plan.x64_source_name,
            x64_stackmap_section: plan.x64_stackmap_section,
            x64_unwind_section: plan.x64_unwind_section,
            x64_source_section: plan.x64_source_section,
            x64_stackmap_functions: plan.x64_stackmap_functions,
            x64_stackmap_safepoints: plan.x64_stackmap_safepoints,
            x64_stackmap_maps: plan.x64_stackmap_maps,
            x64_unwind_functions: plan.x64_unwind_functions,
            x64_landing_count: plan.x64_landing_count,
            x64_source_records: plan.x64_source_records,
            x64_metadata_fingerprint: plan.x64_metadata_fingerprint,
            linux_image: plan.linux_image,
            linux_image_kind: plan.linux_image_kind,
            linux_entry_vaddr: plan.linux_entry_vaddr,
            linux_relative_relocs: plan.linux_relative_relocs,
            linux_load_segments: plan.linux_load_segments,
            linux_interpreter: plan.linux_interpreter,
            linux_image_fingerprint: plan.linux_image_fingerprint,
            windows_image: plan.windows_image,
            macos_image: plan.macos_image,
            windows_image_kind: plan.windows_image_kind,
            windows_entry_rva: plan.windows_entry_rva,
            windows_reloc_count: plan.windows_reloc_count,
            windows_import_dlls: plan.windows_import_dlls,
            windows_image_fingerprint: plan.windows_image_fingerprint,
        }
    }

    /// 返回已验证的协程布局、栈策略与实际context切换片段。
    pub fn coroutine_runtime(&self) -> &CoroutineRuntimeContract {
        &self.coroutine_runtime
    }

    /// 返回目标名称。
    pub fn target(&self) -> TargetName {
        self.target
    }

    /// 返回入口符号。
    pub fn entry(&self) -> &str {
        &self.entry
    }

    /// 返回已冻结的函数、闭包及 async body 数量。
    pub fn function_count(&self) -> u32 {
        self.function_count
    }

    /// 返回计划附加的 Gugu 源单元数量。
    pub fn runtime_source_count(&self) -> u32 {
        self.runtime_source_count
    }

    /// 返回已绑定的 runtime glue 数量。
    pub fn runtime_glue_bound(&self) -> u32 {
        self.runtime_glue_bound
    }

    /// 返回实际引用、仍走 stub 兜底的 runtime glue 数量。
    pub fn runtime_glue_stubbed(&self) -> u32 {
        self.runtime_glue_stubbed
    }

    /// 返回 runtime glue 绑定表摘要指纹。
    pub fn runtime_glue_fingerprint(&self) -> [u8; 32] {
        self.runtime_glue_fingerprint
    }

    /// 返回计划使用的 rt0 边界。
    pub fn rt0(&self) -> Rt0Boundary {
        self.rt0
    }

    /// 返回平台范围适配的 profile 名。
    pub fn platform_profile(&self) -> &str {
        &self.platform_profile
    }

    /// 返回平台范围操作目录数量。
    pub fn platform_op_count(&self) -> u32 {
        self.platform_op_count
    }

    /// 返回二次幂 extent 阶梯的 class 数量。
    pub fn platform_range_class_count(&self) -> u32 {
        self.platform_range_class_count
    }

    /// 返回平台范围契约段的稳定指纹。
    pub fn platform_contract_fingerprint(&self) -> [u8; 32] {
        self.platform_contract_fingerprint
    }

    /// 返回平台范围需求下界。
    pub fn platform_range_demand(&self) -> PlatformRangeDemand {
        self.platform_range_demand
    }

    /// 返回内存账本的分类数量。
    pub fn ledger_category_count(&self) -> u32 {
        self.ledger_category_count
    }

    /// 返回目标描述符指纹。
    pub fn target_descriptor_digest(&self) -> [u8; 32] {
        self.target_descriptor_digest
    }

    /// 返回目标页大小。
    pub fn target_page_size(&self) -> u32 {
        self.target_page_size
    }

    /// 返回目标 CPU 基线。
    pub fn target_cpu_baseline(&self) -> CpuBaseline {
        self.target_cpu_baseline
    }

    /// 返回导入策略 revision。
    pub fn import_policy_revision(&self) -> u32 {
        self.import_policy_revision
    }

    /// 返回 x64 encoder 契约指纹。
    pub fn x64_encoder_fingerprint(&self) -> [u8; 32] {
        self.x64_encoder_fingerprint
    }

    /// 返回 form 目录长度。
    pub fn x64_form_count(&self) -> u32 {
        self.x64_form_count
    }

    /// 返回 lowering 规则 revision。
    pub fn x64_lowering_revision(&self) -> u32 {
        self.x64_lowering_revision
    }

    /// 返回 lowered 站点总数。
    pub fn x64_site_count(&self) -> u32 {
        self.x64_site_count
    }

    /// 返回站点机器指令总数。
    pub fn x64_instruction_count(&self) -> u32 {
        self.x64_instruction_count
    }

    /// 返回片段字节总数。
    pub fn x64_encoded_bytes(&self) -> u32 {
        self.x64_encoded_bytes
    }

    /// 返回重定位总数。
    pub fn x64_relocation_count(&self) -> u32 {
        self.x64_relocation_count
    }

    /// 返回冷边站点数。
    pub fn x64_cold_edge_count(&self) -> u32 {
        self.x64_cold_edge_count
    }

    /// 返回压缩引用解码序列字节数。
    pub fn x64_decode_sequence_bytes(&self) -> u32 {
        self.x64_decode_sequence_bytes
    }

    /// 返回机器码片段世界指纹。
    pub fn x64_fragment_fingerprint(&self) -> [u8; 32] {
        self.x64_fragment_fingerprint
    }

    /// 返回收缩后的 rel8 条数。
    pub fn x64_rel8_count(&self) -> u32 {
        self.x64_rel8_count
    }

    /// 返回热块数。
    pub fn x64_hot_block_count(&self) -> u32 {
        self.x64_hot_block_count
    }

    /// 返回冷块数。
    pub fn x64_cold_block_count(&self) -> u32 {
        self.x64_cold_block_count
    }

    /// 返回入口 mangled 符号。
    pub fn x64_entry_symbol(&self) -> &str {
        &self.x64_entry_symbol
    }

    /// 返回分配后的最大栈帧字节数。
    pub fn x64_frame_size_max(&self) -> u32 {
        self.x64_frame_size_max
    }

    /// 返回溢出槽总数。
    pub fn x64_spill_slot_count(&self) -> u32 {
        self.x64_spill_slot_count
    }

    /// 返回溢出区字节数。
    pub fn x64_spill_bytes(&self) -> u32 {
        self.x64_spill_bytes
    }

    /// 返回保存的 callee-saved GPR 数。
    pub fn x64_saved_gpr_count(&self) -> u32 {
        self.x64_saved_gpr_count
    }

    /// 返回溢出重载次数。
    pub fn x64_reload_count(&self) -> u32 {
        self.x64_reload_count
    }

    /// 返回溢出写回次数。
    pub fn x64_spill_store_count(&self) -> u32 {
        self.x64_spill_store_count
    }

    /// 返回并行拷贝移动总数。
    pub fn x64_copy_move_count(&self) -> u32 {
        self.x64_copy_move_count
    }

    /// 返回并行拷贝破环次数。
    pub fn x64_copy_cycle_count(&self) -> u32 {
        self.x64_copy_cycle_count
    }

    /// 返回峰值活跃 GPR 数。
    pub fn x64_peak_live_gpr(&self) -> u32 {
        self.x64_peak_live_gpr
    }

    /// 返回峰值活跃 XMM 数。
    pub fn x64_peak_live_xmm(&self) -> u32 {
        self.x64_peak_live_xmm
    }

    /// 返回分配器处理的值总数。
    pub fn x64_allocated_values(&self) -> u32 {
        self.x64_allocated_values
    }

    /// 返回协程栈检查偏移。
    pub fn coroutine_stack_check_offset(&self) -> u32 {
        self.coroutine_stack_check_offset
    }

    /// 返回 `[r15 + poll_flags]` 偏移。
    pub fn scheduler_poll_flags_offset(&self) -> u32 {
        self.scheduler_poll_flags_offset
    }

    /// 返回栈图 section 名。
    pub fn x64_stackmap_name(&self) -> &str {
        &self.x64_stackmap_name
    }

    /// 返回展开 section 名。
    pub fn x64_unwind_name(&self) -> &str {
        &self.x64_unwind_name
    }

    /// 返回源码位置 section 名。
    pub fn x64_source_name(&self) -> &str {
        &self.x64_source_name
    }

    /// 返回栈图 section 字节。
    pub fn x64_stackmap_section(&self) -> &[u8] {
        &self.x64_stackmap_section
    }

    /// 返回展开 section 字节。
    pub fn x64_unwind_section(&self) -> &[u8] {
        &self.x64_unwind_section
    }

    /// 返回源码位置 section 字节。
    pub fn x64_source_section(&self) -> &[u8] {
        &self.x64_source_section
    }

    /// 返回进入栈图表的函数数。
    pub fn x64_stackmap_functions(&self) -> u32 {
        self.x64_stackmap_functions
    }

    /// 返回栈图安全点数。
    pub fn x64_stackmap_safepoints(&self) -> u32 {
        self.x64_stackmap_safepoints
    }

    /// 返回去重后的 map 数。
    pub fn x64_stackmap_maps(&self) -> u32 {
        self.x64_stackmap_maps
    }

    /// 返回展开表中的函数数。
    pub fn x64_unwind_functions(&self) -> u32 {
        self.x64_unwind_functions
    }

    /// 返回落地记录数。
    pub fn x64_landing_count(&self) -> u32 {
        self.x64_landing_count
    }

    /// 返回源码位置记录数。
    pub fn x64_source_records(&self) -> u32 {
        self.x64_source_records
    }

    /// 返回栈图、展开与源码记录的内容指纹。
    pub fn x64_metadata_fingerprint(&self) -> [u8; 32] {
        self.x64_metadata_fingerprint
    }

    /// 返回 Linux ELF 镜像字节。Windows 目标为空。
    pub fn linux_image(&self) -> &[u8] {
        &self.linux_image
    }

    /// 返回 `static-pie`、`dynamic-pie`，或 Windows 上的空串。
    pub fn linux_image_kind(&self) -> &str {
        &self.linux_image_kind
    }

    /// 返回 ELF `e_entry`。
    pub fn linux_entry_vaddr(&self) -> u64 {
        self.linux_entry_vaddr
    }

    /// 返回运行时相对重定位条数。
    pub fn linux_relative_relocs(&self) -> u32 {
        self.linux_relative_relocs
    }

    /// 返回 `PT_LOAD` 数量。
    pub fn linux_load_segments(&self) -> u32 {
        self.linux_load_segments
    }

    /// 返回 `PT_INTERP` 路径。无动态导入时为空。
    pub fn linux_interpreter(&self) -> &str {
        &self.linux_interpreter
    }

    /// 返回 Linux 镜像字节指纹。
    pub fn linux_image_fingerprint(&self) -> [u8; 32] {
        self.linux_image_fingerprint
    }

    /// 返回 Windows PE 镜像字节。Linux 目标为空。
    pub fn windows_image(&self) -> &[u8] {
        &self.windows_image
    }

    /// 内部 macOS 目标的 Mach-O 镜像。
    #[doc(hidden)]
    pub fn macos_image(&self) -> &[u8] {
        &self.macos_image
    }

    /// 返回 `exe`、`cdylib`，或 Linux 上的空串。
    pub fn windows_image_kind(&self) -> &str {
        &self.windows_image_kind
    }

    /// 返回 PE `AddressOfEntryPoint`。
    pub fn windows_entry_rva(&self) -> u32 {
        self.windows_entry_rva
    }

    /// 返回 DIR64 重定位条数。
    pub fn windows_reloc_count(&self) -> u32 {
        self.windows_reloc_count
    }

    /// 返回导入的 DLL 数量。
    pub fn windows_import_dlls(&self) -> u32 {
        self.windows_import_dlls
    }

    /// 返回 Windows 镜像字节指纹。
    pub fn windows_image_fingerprint(&self) -> [u8; 32] {
        self.windows_image_fingerprint
    }

    /// 返回 rt0 启动序列的步骤数量。
    pub fn rt0_step_count(&self) -> u32 {
        self.rt0_step_count
    }

    /// 返回生命周期状态数量。
    pub fn rt0_lifecycle_count(&self) -> u32 {
        self.rt0_lifecycle_count
    }

    /// 返回启动变量的数量。
    pub fn startup_config_var_count(&self) -> u32 {
        self.startup_config_var_count
    }

    /// 返回 fatal 分类的数量。
    pub fn startup_fatal_count(&self) -> u32 {
        self.startup_fatal_count
    }

    /// 返回报告 reason 目录的数量。
    pub fn report_reason_count(&self) -> u32 {
        self.report_reason_count
    }

    /// 返回 emergency buffer 容量。
    pub fn rt0_emergency_buffer_bytes(&self) -> u32 {
        self.rt0_emergency_buffer_bytes
    }

    /// 返回 rt0 启动契约段的稳定指纹。
    pub fn rt0_contract_fingerprint(&self) -> [u8; 32] {
        self.rt0_contract_fingerprint
    }

    /// 返回编译产物是否含 `main` 入口。
    pub fn rt0_entry_present(&self) -> bool {
        self.rt0_entry_present
    }

    /// 返回 `main` 是否返回 `Result[(), E]`。
    pub fn rt0_main_returns_result(&self) -> bool {
        self.rt0_main_returns_result
    }

    /// 返回已验证前端语义的稳定指纹，用于区分相同入口的不同程序。
    pub fn semantic_fingerprint(&self) -> [u8; 32] {
        self.semantic_fingerprint
    }

    /// 返回 AbstractAnalysis 判定为 `Proved` 的运行时检查数量。
    pub fn runtime_checks_elided_count(&self) -> u32 {
        self.runtime_checks_elided_count
    }

    /// 返回闭世界可达的单态化实例数量。
    pub fn mono_instance_count(&self) -> u32 {
        self.mono_instance_count
    }

    /// 返回闭世界根数量（入口/导出/used/static/asm/harness）。
    pub fn mono_root_count(&self) -> u32 {
        self.mono_root_count
    }

    /// 返回闭世界实例图指纹；实例集合或边变化必然改变该值。
    pub fn mono_graph_fingerprint(&self) -> [u8; 32] {
        self.mono_graph_fingerprint
    }
    /// 返回当前镜像的稠密类型编号数量。
    pub fn type_id_count(&self) -> u32 {
        self.type_id_count
    }
    /// 返回冻结类型集合的内容身份。
    pub fn type_universe_fingerprint(&self) -> [u8; 32] {
        self.type_universe_fingerprint
    }
    /// 返回已物化的后期常量与类型重定位数量。
    pub fn late_constant_count(&self) -> u32 {
        self.late_constant_count
    }
    /// 返回本镜像消费的后期结果指纹。
    pub fn late_constants_fingerprint(&self) -> [u8; 32] {
        self.late_constants_fingerprint
    }
    /// 返回 generic GIR body 数量。
    pub fn gir_body_count(&self) -> u32 {
        self.gir_body_count
    }
    /// 返回 generic GIR block 数量。
    pub fn gir_block_count(&self) -> u32 {
        self.gir_block_count
    }
    /// 返回 generic GIR 语句数量。
    pub fn gir_statement_count(&self) -> u32 {
        self.gir_statement_count
    }
    /// 返回 generic GIR 世界指纹。
    pub fn gir_fingerprint(&self) -> [u8; 32] {
        self.gir_fingerprint
    }
    /// 返回 placement 记录与分配点总数。
    pub fn placement_count(&self) -> u32 {
        self.placement_count
    }
    /// 返回已证明的 TurnRegion 选择数量。
    pub fn turn_region_count(&self) -> u32 {
        self.turn_region_count
    }
    /// 返回 LocalHeap 选择数量。
    pub fn local_heap_count(&self) -> u32 {
        self.local_heap_count
    }
    /// 返回 SharedHeap 选择数量。
    pub fn shared_heap_count(&self) -> u32 {
        self.shared_heap_count
    }
    /// 返回 placement 世界指纹。
    pub fn placement_fingerprint(&self) -> [u8; 32] {
        self.placement_fingerprint
    }

    /// 返回具体 LIR body 数量。
    pub fn lir_body_count(&self) -> u32 {
        self.lir_body_count
    }
    /// 返回 LIR block 数量。
    pub fn lir_block_count(&self) -> u32 {
        self.lir_block_count
    }
    /// 返回 LIR 指令数量。
    pub fn lir_instruction_count(&self) -> u32 {
        self.lir_instruction_count
    }
    /// 返回消费并产生 Mem 的操作数量。
    pub fn lir_memory_operation_count(&self) -> u32 {
        self.lir_memory_operation_count
    }
    /// 返回已登记 safepoint 数量。
    pub fn lir_safepoint_count(&self) -> u32 {
        self.lir_safepoint_count
    }
    /// 返回已验证 LIR 的确定性指纹。
    pub fn lir_fingerprint(&self) -> [u8; 32] {
        self.lir_fingerprint
    }
    /// 返回固定优化管线的 revision。
    pub fn optimization_revision(&self) -> u32 {
        self.optimization_revision
    }
    /// 返回本镜像与 runtime/std 共同采用的优化取向。
    pub fn optimization_goal(&self) -> OptimizationGoal {
        self.optimization_goal
    }
    /// 返回 poll 预算。
    pub fn poll_budget(&self) -> u32 {
        self.poll_budget
    }
    /// 返回预算化 poll 数量。
    pub fn poll_count(&self) -> u32 {
        self.poll_count
    }
    /// 返回 poll-free 叶调用目标数量。
    pub fn poll_free_leaf_count(&self) -> u32 {
        self.poll_free_leaf_count
    }
    /// 返回 poll 摘要指纹。
    pub fn poll_summary_fingerprint(&self) -> [u8; 32] {
        self.poll_summary_fingerprint
    }
    /// 返回 runtime raw 平面的 dense size class 数量。
    pub fn raw_size_class_count(&self) -> u32 {
        self.raw_size_class_count
    }
    /// 返回 owner inbox 的 shard 数量。
    pub fn raw_shard_count(&self) -> u32 {
        self.raw_shard_count
    }
    /// 返回 batch 的 item 上限。
    pub fn raw_batch_max_items(&self) -> u32 {
        self.raw_batch_max_items
    }
    /// 返回 batch 的 byte 上限。
    pub fn raw_batch_soft_bytes(&self) -> u64 {
        self.raw_batch_soft_bytes
    }
    /// 返回常驻 message node 容量下限。
    pub fn raw_message_node_capacity(&self) -> u32 {
        self.raw_message_node_capacity
    }
    /// 返回 runtime raw 平面契约指纹。
    pub fn raw_model_fingerprint(&self) -> [u8; 32] {
        self.raw_model_fingerprint
    }
    /// 返回调度本地队列容量。
    pub fn scheduler_local_capacity(&self) -> u32 {
        self.scheduler_local_capacity
    }
    /// 返回调度 remote 分片数。
    pub fn scheduler_remote_shard_count(&self) -> u32 {
        self.scheduler_remote_shard_count
    }
    /// 返回调度 batch 上限。
    pub fn scheduler_batch_max_items(&self) -> u32 {
        self.scheduler_batch_max_items
    }
    /// 返回调度 service 间隔。
    pub fn scheduler_service_interval(&self) -> u32 {
        self.scheduler_service_interval
    }
    /// 返回调度 service 批量。
    pub fn scheduler_service_batch(&self) -> u32 {
        self.scheduler_service_batch
    }
    /// 返回调度契约指纹。
    pub fn scheduler_contract_fingerprint(&self) -> [u8; 32] {
        self.scheduler_contract_fingerprint
    }
    /// 返回调度契约段。
    pub fn scheduler_runtime(&self) -> &SchedulerRuntimeContract {
        &self.scheduler_runtime
    }
    /// 返回普通 blocking worker 上限。
    pub fn foreign_max_blocking_workers(&self) -> u32 {
        self.foreign_max_blocking_workers
    }
    /// 返回普通 `ForeignBridge` 调用点数量。
    pub fn foreign_ordinary_sites(&self) -> u32 {
        self.foreign_ordinary_sites
    }
    /// 返回 dirty CPU 调用点数量。
    pub fn foreign_dirty_sites(&self) -> u32 {
        self.foreign_dirty_sites
    }
    /// 返回 `ForeignLeaf` 调用点数量。
    pub fn foreign_leaf_sites(&self) -> u32 {
        self.foreign_leaf_sites
    }
    /// 返回阻塞 I/O 原语站点数。
    pub fn blocking_io_sites(&self) -> u32 {
        self.blocking_io_sites
    }
    /// 返回外调契约指纹。
    pub fn foreign_contract_fingerprint(&self) -> [u8; 32] {
        self.foreign_contract_fingerprint
    }
    /// 返回外调契约段。
    pub fn foreign_runtime(&self) -> &crate::runtime::ForeignRuntimeContract {
        &self.foreign_runtime
    }
    /// 返回内联 select case 上限。
    pub fn wait_inline_select_cases(&self) -> u32 {
        self.wait_inline_select_cases
    }
    /// 返回 scratch class 数量（不含 0 号内联 class）。
    pub fn wait_scratch_class_count(&self) -> u32 {
        self.wait_scratch_class_count
    }
    /// 返回 wait-node class 数量。
    pub fn wait_node_class_count(&self) -> u32 {
        self.wait_node_class_count
    }
    /// 返回等待契约指纹。
    pub fn wait_contract_fingerprint(&self) -> [u8; 32] {
        self.wait_contract_fingerprint
    }
    /// 返回等待需求视图。
    pub fn wait_demand(&self) -> WaitDemand {
        self.wait_demand
    }
    /// 返回等待契约段。
    pub fn wait_runtime(&self) -> &WaitRuntimeContract {
        &self.wait_runtime
    }
    /// 返回同步契约指纹。
    pub fn sync_contract_fingerprint(&self) -> [u8; 32] {
        self.sync_contract_fingerprint
    }
    /// 返回同步需求视图。
    pub fn sync_demand(&self) -> crate::runtime::SyncDemand {
        self.sync_demand
    }
    /// 返回同步控制块数量。
    pub fn sync_primitive_count(&self) -> u32 {
        self.sync_primitive_count
    }
    /// 返回同步契约段。
    pub fn sync_runtime(&self) -> &crate::runtime::SyncRuntimeContract {
        &self.sync_runtime
    }
    /// 返回栈图逻辑函数记录数。
    pub fn stackmap_function_count(&self) -> u32 {
        self.stackmap_function_count
    }
    /// 返回栈图逻辑安全点记录数。
    pub fn stackmap_safepoint_count(&self) -> u32 {
        self.stackmap_safepoint_count
    }
    /// 返回栈图去重 map 记录数。
    pub fn stackmap_map_count(&self) -> u32 {
        self.stackmap_map_count
    }
    /// 返回栈图五类根字数合计。
    pub fn stackmap_root_words(&self) -> u32 {
        self.stackmap_root_words
    }
    /// 返回栈图契约指纹。
    pub fn stackmap_contract_fingerprint(&self) -> [u8; 32] {
        self.stackmap_contract_fingerprint
    }
    /// 返回栈图需求视图。
    pub fn stackmap_demand(&self) -> crate::runtime::StackMapDemand {
        self.stackmap_demand
    }
    /// 返回 GC metadata 类型表条目数。
    pub fn gc_metadata_type_count(&self) -> u32 {
        self.gc_metadata_type_count
    }
    /// 返回 GC metadata trace program 字节数。
    pub fn gc_metadata_trace_bytes(&self) -> u32 {
        self.gc_metadata_trace_bytes
    }
    /// 返回 GC metadata value program 字节数。
    pub fn gc_metadata_value_bytes(&self) -> u32 {
        self.gc_metadata_value_bytes
    }
    /// 返回 GC metadata vtable 条目数。
    pub fn gc_metadata_vtable_count(&self) -> u32 {
        self.gc_metadata_vtable_count
    }
    /// 返回 GC metadata root 范围条目数。
    pub fn gc_metadata_root_count(&self) -> u32 {
        self.gc_metadata_root_count
    }
    /// 返回 GC arena 字节数。
    pub fn gc_metadata_arena_bytes(&self) -> u64 {
        self.gc_metadata_arena_bytes
    }
    /// 返回 GC block 字节数。
    pub fn gc_metadata_block_bytes(&self) -> u32 {
        self.gc_metadata_block_bytes
    }
    /// 返回 GC line 字节数。
    pub fn gc_metadata_line_bytes(&self) -> u32 {
        self.gc_metadata_line_bytes
    }
    /// 返回 GC metadata 契约指纹。
    pub fn gc_metadata_contract_fingerprint(&self) -> [u8; 32] {
        self.gc_metadata_contract_fingerprint
    }
    /// 返回 GC metadata 需求视图。
    pub fn gc_metadata_demand(&self) -> crate::runtime::GcMetadataDemand {
        self.gc_metadata_demand
    }
    /// 返回 hybrid write barrier 契约指纹。
    pub fn barrier_contract_fingerprint(&self) -> [u8; 32] {
        self.barrier_contract_fingerprint
    }
    /// 返回 barrier 需求视图。
    pub fn barrier_demand(&self) -> crate::runtime::BarrierDemand {
        self.barrier_demand
    }
    /// 返回 card table 粒度（字节）。
    pub fn barrier_card_granularity_bytes(&self) -> u32 {
        self.barrier_card_granularity_bytes
    }
    /// 返回 processor-local buffer 项数。
    pub fn barrier_card_mark_buffer_entries(&self) -> u32 {
        self.barrier_card_mark_buffer_entries
    }
    /// 返回 dedup stamp 表项数。
    pub fn barrier_card_mark_stamp_entries(&self) -> u32 {
        self.barrier_card_mark_stamp_entries
    }
    /// 返回 barrier flush 原因数量。
    pub fn barrier_flush_reason_count(&self) -> u32 {
        self.barrier_flush_reason_count
    }
    /// 返回 `CardMarkBatch` 字段数。
    pub fn barrier_card_mark_batch_fields(&self) -> u32 {
        self.barrier_card_mark_batch_fields
    }
    /// 返回 barrier record 数量。
    pub fn barrier_record_count(&self) -> u32 {
        self.barrier_record_count
    }
    /// 返回已验证的 barrier 契约段。
    pub fn barrier_runtime(&self) -> &crate::runtime::BarrierRuntimeContract {
        &self.barrier_runtime
    }
    /// 返回 LocalHeap 契约指纹。
    pub fn local_heap_contract_fingerprint(&self) -> [u8; 32] {
        self.local_heap_contract_fingerprint
    }

    /// 返回 `EdgeDelta` 消息与候选回收契约指纹。
    pub fn edge_contract_fingerprint(&self) -> [u8; 32] {
        self.edge_contract_fingerprint
    }

    /// 返回候选回收需求视图：edge 站点数与 scratch 预留。
    pub fn edge_demand(&self) -> crate::runtime::EdgeDemand {
        self.edge_demand
    }

    /// 返回已验证的 `EdgeDelta` 消息与候选回收契约段。
    pub fn edge_runtime(&self) -> &crate::runtime::EdgeRuntimeContract {
        &self.edge_runtime
    }

    /// 返回 nursery 触发与年龄参数。
    pub fn local_heap_trigger(&self) -> crate::runtime::HeapTriggerProfile {
        self.local_heap_runtime.trigger()
    }
    /// 返回 LocalHeap 需求视图。
    pub fn local_heap_demand(&self) -> crate::runtime::LocalHeapDemand {
        self.local_heap_demand
    }
    /// 返回已验证的 LocalHeap Immix/TLAB/分代契约段。
    pub fn local_heap_runtime(&self) -> &crate::runtime::LocalHeapRuntimeContract {
        &self.local_heap_runtime
    }

    /// 返回 SharedHeap 契约指纹。
    pub fn shared_heap_contract_fingerprint(&self) -> [u8; 32] {
        self.shared_heap_contract_fingerprint
    }

    /// 返回 SharedHeap 需求视图。
    pub fn shared_heap_demand(&self) -> crate::runtime::SharedHeapDemand {
        self.shared_heap_demand
    }

    /// 返回已验证的 SharedHeap stable handle 与 forwarding grace 契约段。
    pub fn shared_heap_runtime(&self) -> &crate::runtime::SharedHeapRuntimeContract {
        &self.shared_heap_runtime
    }

    /// 返回 block return 契约指纹。
    pub fn block_return_contract_fingerprint(&self) -> [u8; 32] {
        self.block_return_contract_fingerprint
    }

    /// 返回 block return 需求视图。
    pub fn block_return_demand(&self) -> crate::runtime::BlockReturnDemand {
        self.block_return_demand
    }

    /// 返回已验证的 owner-directed managed block return 契约段。
    pub fn block_return_runtime(&self) -> &crate::runtime::BlockReturnRuntimeContract {
        &self.block_return_runtime
    }

    /// 返回压缩契约指纹。
    pub fn compression_contract_fingerprint(&self) -> [u8; 32] {
        self.compression_contract_fingerprint
    }

    /// 返回压缩需求视图。
    pub fn compression_demand(&self) -> crate::runtime::CompressionDemand {
        self.compression_demand
    }

    /// 返回已验证的 checked pointer compression 契约段。
    pub fn compression_runtime(&self) -> &crate::runtime::CompressionRuntimeContract {
        &self.compression_runtime
    }

    /// 返回目标对 checked pointer compression 的能力声明。
    pub fn compression_capability(&self) -> PointerCompression {
        self.compression_capability
    }

    /// 返回 routing 契约指纹。
    pub fn routing_contract_fingerprint(&self) -> [u8; 32] {
        self.routing_contract_fingerprint
    }

    /// 返回 routing 需求视图。
    pub fn routing_demand(&self) -> crate::runtime::RoutingDemand {
        self.routing_demand
    }

    /// 返回已验证的 temporal radix fan-out 契约段。
    pub fn routing_runtime(&self) -> &crate::runtime::RoutingRuntimeContract {
        &self.routing_runtime
    }

    /// 返回 raw link provenance 契约指纹。
    pub fn provenance_contract_fingerprint(&self) -> [u8; 32] {
        self.provenance_contract_fingerprint
    }

    /// 返回 raw link provenance 需求视图。
    pub fn provenance_demand(&self) -> crate::runtime::ProvenanceDemand {
        self.provenance_demand
    }

    /// 返回已验证的 raw link provenance 与 release 安全 profile 契约段。
    pub fn provenance_runtime(&self) -> &crate::runtime::ProvenanceRuntimeContract {
        &self.provenance_runtime
    }

    /// 返回 typed combining 契约指纹。
    pub fn combining_contract_fingerprint(&self) -> [u8; 32] {
        self.combining_contract_fingerprint
    }

    /// 返回 typed combining 需求视图。
    pub fn combining_demand(&self) -> crate::runtime::CombiningDemand {
        self.combining_demand
    }

    /// 返回已验证的 typed combining 冷操作契约段。
    pub fn combining_runtime(&self) -> &crate::runtime::CombiningRuntimeContract {
        &self.combining_runtime
    }

    /// 返回 mark 契约指纹。
    pub fn mark_contract_fingerprint(&self) -> [u8; 32] {
        self.mark_contract_fingerprint
    }

    /// 返回 mark 需求视图。
    pub fn mark_demand(&self) -> crate::runtime::MarkDemand {
        self.mark_demand
    }

    /// 返回 mark cycle 状态数量。
    pub fn mark_cycle_state_count(&self) -> u32 {
        self.mark_cycle_state_count
    }

    /// 返回收敛条件数量。
    pub fn mark_condition_count(&self) -> u32 {
        self.mark_condition_count
    }

    /// 返回 root snapshot 参与者数量。
    pub fn mark_snapshot_participant_count(&self) -> u32 {
        self.mark_snapshot_participant_count
    }

    /// 返回 cycle credit 池上界。
    pub fn mark_credit_pool(&self) -> u64 {
        self.mark_credit_pool
    }

    /// 返回 MarkMailbox consumer 数量。
    pub fn mark_mailbox_consumer_count(&self) -> u32 {
        self.mark_mailbox_consumer_count
    }

    /// 返回 `MarkTicket` 字段数量。
    pub fn mark_ticket_field_count(&self) -> u32 {
        self.mark_ticket_field_count
    }

    /// 返回 mark record 数量。
    pub fn mark_record_count(&self) -> u32 {
        self.mark_record_count
    }

    /// 返回 mark 契约段。
    pub fn mark_runtime(&self) -> &crate::runtime::MarkRuntimeContract {
        &self.mark_runtime
    }
    /// 返回 GC debt、credit、pacing 与 pressure 契约指纹。
    pub fn pacing_contract_fingerprint(&self) -> [u8; 32] {
        self.pacing_contract_fingerprint
    }
    /// 返回内建 pacing profile 名。
    pub fn pacing_profile(&self) -> &str {
        &self.pacing_profile
    }
    /// 返回 pacing profile revision。
    pub fn pacing_profile_revision(&self) -> u32 {
        self.pacing_profile_revision
    }
    /// 返回增长预算下限。
    pub fn pacing_min_growth_budget(&self) -> u64 {
        self.pacing_min_growth_budget
    }
    /// 返回 assist 触发阈值。
    pub fn pacing_assist_threshold(&self) -> u64 {
        self.pacing_assist_threshold
    }
    /// 返回单次 assist 的偿还上界。
    pub fn pacing_assist_quantum(&self) -> u64 {
        self.pacing_assist_quantum
    }
    /// 返回每 byte 折算的 mark cost unit。
    pub fn pacing_mark_cost_per_byte(&self) -> u32 {
        self.pacing_mark_cost_per_byte
    }
    /// 返回 GC CPU 比例。
    pub fn pacing_gc_cpu_fraction(&self) -> u32 {
        self.pacing_gc_cpu_fraction
    }
    /// 返回滑动 cost window 容量。
    pub fn pacing_gc_cpu_window_cost(&self) -> u64 {
        self.pacing_gc_cpu_window_cost
    }
    /// 返回 remark cost 上界。
    pub fn pacing_remark_cost_budget(&self) -> u64 {
        self.pacing_remark_cost_budget
    }
    /// 返回 evacuation payload 上界。
    pub fn pacing_evacuation_pause_bytes(&self) -> u64 {
        self.pacing_evacuation_pause_bytes
    }
    /// 返回 evacuation root 上界。
    pub fn pacing_evacuation_pause_roots(&self) -> u32 {
        self.pacing_evacuation_pause_roots
    }
    /// 返回 evacuation 字段上界。
    pub fn pacing_evacuation_pause_fields(&self) -> u32 {
        self.pacing_evacuation_pause_fields
    }
    /// 返回 episode 开启比例。
    pub fn pacing_pressure_enter_ratio(&self) -> u32 {
        self.pacing_pressure_enter_ratio
    }
    /// 返回 episode 结束比例。
    pub fn pacing_pressure_clear_ratio(&self) -> u32 {
        self.pacing_pressure_clear_ratio
    }
    /// 返回 owner credit 来源目录长度。
    pub fn pacing_credit_source_count(&self) -> u32 {
        self.pacing_credit_source_count
    }
    /// 返回 committed 快照的刷新间隔。
    pub fn pacing_pressure_poll_bytes(&self) -> u64 {
        self.pacing_pressure_poll_bytes
    }
    /// 返回有界 owner drain 的单 shard item 预算。
    pub fn pacing_owner_drain_items(&self) -> u32 {
        self.pacing_owner_drain_items
    }
    /// 返回有界 owner drain 的单 shard byte 预算。
    pub fn pacing_owner_drain_bytes(&self) -> u64 {
        self.pacing_owner_drain_bytes
    }
    /// 返回两次有界 owner drain 之间的分配字节间隔。
    pub fn pacing_owner_drain_interval_bytes(&self) -> u64 {
        self.pacing_owner_drain_interval_bytes
    }

    /// 返回已建立计划的 TurnRegion 数量。
    pub fn turn_region_sites(&self) -> u32 {
        self.turn_region_sites
    }

    /// 返回 `RegionPublish` 站点数。
    pub fn turn_region_publish_sites(&self) -> u32 {
        self.turn_region_publish_sites
    }

    /// 返回 `RegionReset` 站点数。
    pub fn turn_region_reset_sites(&self) -> u32 {
        self.turn_region_reset_sites
    }

    /// 返回 `PromoteManaged` 站点数。
    pub fn turn_region_promote_sites(&self) -> u32 {
        self.turn_region_promote_sites
    }

    /// 返回 `RegionTransfer` 站点数。
    pub fn turn_region_transfer_sites(&self) -> u32 {
        self.turn_region_transfer_sites
    }

    /// 返回容量 class 阶梯长度。
    pub fn turn_region_capacity_class_count(&self) -> u32 {
        self.turn_region_capacity_class_count
    }

    /// 返回单 region 对象数上界。
    pub fn turn_region_object_limit(&self) -> u32 {
        self.turn_region_object_limit
    }

    /// 返回单个 region 的最大 payload 字节上界。
    pub fn turn_region_max_bytes(&self) -> u64 {
        self.turn_region_max_bytes
    }

    /// 返回全部 region 的 payload 字节总和。
    pub fn turn_region_total_bytes(&self) -> u64 {
        self.turn_region_total_bytes
    }

    /// 返回 TurnRegion 契约指纹。
    pub fn turn_region_contract_fingerprint(&self) -> [u8; 32] {
        self.turn_region_contract_fingerprint
    }

    /// 返回 TurnRegion 需求视图。
    pub fn turn_region_demand(&self) -> crate::runtime::TurnRegionDemand {
        self.turn_region_demand
    }

    /// 返回 TurnRegion runtime 契约。
    pub fn turn_region_runtime(&self) -> &crate::runtime::TurnRegionRuntimeContract {
        &self.turn_region_runtime
    }
    /// 返回 pacing 需求视图。
    pub fn pacing_demand(&self) -> crate::runtime::GcPacingDemand {
        self.pacing_demand
    }
    /// 返回已验证的 pacing 契约段。
    pub fn pacing_runtime(&self) -> &crate::runtime::GcPacingRuntimeContract {
        &self.pacing_runtime
    }
    /// 返回真实 `.gugu.types` section。
    pub fn gc_type_section(&self) -> &[u8] {
        &self.gc_type_section
    }
    /// 返回真实 `.gugu.meta` section。
    pub fn gc_metadata_section(&self) -> &[u8] {
        &self.gc_metadata_section
    }
    /// 返回 type section 字节数。
    pub fn gc_type_section_bytes(&self) -> u32 {
        self.gc_type_section.len() as u32
    }
    /// 返回 metadata section 字节数。
    pub fn gc_metadata_section_bytes(&self) -> u32 {
        self.gc_metadata_section.len() as u32
    }
    /// 返回 type section 内容指纹。
    pub fn gc_type_section_fingerprint(&self) -> [u8; 32] {
        self.gc_type_section_fingerprint
    }
    /// 返回 metadata section 内容指纹。
    pub fn gc_metadata_section_fingerprint(&self) -> [u8; 32] {
        self.gc_metadata_section_fingerprint
    }
    /// 返回调度需求视图。
    pub fn scheduler_demand(&self) -> crate::runtime::SchedulerDemand {
        self.scheduler_runtime.demand
    }
    /// 返回 ResourceCell header 字节数。
    pub fn resource_cell_header_bytes(&self) -> u32 {
        self.resource_cell_header_bytes
    }
    /// 返回 Resource domain 的 class 数量。
    pub fn resource_class_count(&self) -> u32 {
        self.resource_class_count
    }
    /// 返回登记的资源种类数量。
    pub fn resource_kind_count(&self) -> u32 {
        self.resource_kind_count
    }
    /// 返回 release 描述符字段数量。
    pub fn release_descriptor_count(&self) -> u32 {
        self.release_descriptor_count
    }
    /// 返回资源分配点数量。
    pub fn resource_sites(&self) -> u32 {
        self.resource_sites
    }
    /// 返回 lease 结束动作数量。
    pub fn release_sites(&self) -> u32 {
        self.release_sites
    }
}

#[cfg(test)]
#[allow(unused_imports)]
mod tests {
    use std::{
        collections::BTreeSet,
        path::{Path, PathBuf},
    };

    use super::{
        ActionKind, ActionStatus, CompileRequest, Compiler, DiagnosticCode, Project, TargetKind,
        TargetName, logical_input_path, runtime,
    };

    #[test]
    fn macho_writer_revision_only_enters_final_macho_action_identity() {
        let base = super::compiler_identity();
        for target in [
            TargetName::X86_64Linux,
            TargetName::X86_64Windows,
            TargetName::Aarch64Linux,
        ] {
            assert_eq!(super::action_compiler_identity(target, true), base);
        }
        for target in [TargetName::X86_64Macos, TargetName::Aarch64Macos] {
            assert_eq!(super::action_compiler_identity(target, false), base);
            let identity = super::action_compiler_identity(target, true);
            assert_eq!(
                identity,
                format!(
                    "{base} macho-writer-revision-{}",
                    super::backend::macho::IMAGE_WRITER_REVISION
                )
            );
            let old = super::ActionInputs::new(&base, target.name(), target.name(), "bin").key();
            let current =
                super::ActionInputs::new(identity, target.name(), target.name(), "bin").key();
            assert_ne!(old, current, "writer 变更不能复用旧镜像 action key");
        }
    }

    /// op 形式的隐含调用必须参与 glue 引用判定：分配没有 `Call` 节点，若引用判定只看调用点，
    /// 缺失定义会静默落到 stub；这里断言它必须在写出镜像前失败（`E0062`）。
    ///
    /// 表里故意把 glue 指向 heap.gg 里不存在的源项：真实登记（`gc_alloc_slow` → heap.gg）由
    /// 镜像 bench 覆盖，这里锁的是引用判定本身。
    #[test]
    #[cfg(feature = "slow-tests")]
    fn allocation_op_implies_a_referenced_glue() {
        use runtime::compression_schema::CompressionPolicyV1;

        let defs = [runtime::GlueDef {
            glue: "gc_alloc_slow",
            def: runtime::GlueDefKind::Item {
                source: "std/runtime/heap.gg",
                item: "gc_alloc_slow_not_yet_registered",
            },
        }];
        // 逃逸闭包的环境必须落受管堆：这是仓库里已知会产生分配的最小形态。
        let source = "fn make() fn() int {\n let value = 1\n return fn() int { return value }\n}\nfn main() {\n let closure = make()\n _ = closure()\n}";
        let compilation = Compiler::new().compile_to_lir(
            CompileRequest::single_file("main.gg", source, TargetName::X86_64Linux)
                .with_compression_policy(CompressionPolicyV1::cage(
                    4 * runtime::gc_metadata_contract::GC_ARENA_BYTES,
                )),
        );
        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
        let hir = compilation.hir.as_ref().expect("HIR 已冻结");
        let lir = compilation.lir.as_ref().expect("LIR 已冻结");
        let error = crate::backend::x64::glue::RuntimeGlueBindings::resolve_defs(&defs, hir, lir)
            .expect_err("分配 op 隐含的 glue 缺失定义必须失败");
        assert_eq!(error.code(), DiagnosticCode::RuntimeGlueBinding);
        assert!(
            error.message().contains("gc_alloc_slow"),
            "诊断必须点名缺失的入口：{}",
            error.message()
        );
    }

    #[test]
    fn empty_package_has_complete_graph_without_image() {
        let compilation = Compiler::new()
            .compile_full_for_test(CompileRequest::empty_package(TargetName::X86_64Linux));

        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
        assert!(compilation.image_plan().is_none());
        assert!(
            compilation
                .action_graph()
                .nodes()
                .iter()
                .all(|node| node.status() != ActionStatus::Pending)
        );
        assert_eq!(
            compilation.action_graph().nodes()[2].kind(),
            ActionKind::Frontend
        );
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn simple_main_reaches_runtime_and_image_plan() {
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            "fn main() {}",
            TargetName::X86_64Linux,
        ));

        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
        let plan = compilation.image_plan().expect("simple main has a plan");
        assert_eq!(plan.entry(), "main");
        assert_eq!(plan.rt0(), super::Rt0Boundary::LinuxSyscall);
        // 入口符号必须是 `main` 自己的片段：片段顺序按实例键升序，runtime helper 会排在前
        // 面，所以这里比对 LIR dump 里 `fn main instance=<hex>` 的实例键。
        let lir = compilation.dump_lir().expect("入口有 LIR");
        let entry_symbol = plan.x64_entry_symbol();
        let instance = entry_symbol
            .strip_prefix("__gugu_fn_")
            .expect("入口符号是内部 fn mangling");
        assert_eq!(instance.len(), 64, "{entry_symbol}");
        assert!(
            lir.contains(&format!("fn main instance={instance}")),
            "入口符号没有指向 main 片段：{entry_symbol}"
        );
        assert_eq!(
            compilation
                .action_graph()
                .nodes()
                .iter()
                .find(|node| node.kind() == ActionKind::EmitImage)
                .map(|node| node.status()),
            Some(ActionStatus::Complete)
        );
    }

    #[test]
    fn malformed_source_never_reaches_image_plan() {
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "broken.gg",
            "fn main( {}",
            TargetName::X86_64Linux,
        ));

        assert!(!compilation.is_success());
        assert!(compilation.image_plan().is_none());
        assert!(!compilation.diagnostics().items().is_empty());
        assert_eq!(
            compilation.action_graph().nodes()[2].status(),
            ActionStatus::Failed
        );
        assert_eq!(
            compilation.action_graph().nodes()[7].status(),
            ActionStatus::Skipped
        );
    }

    #[test]
    fn registered_targets_have_distinct_image_boundaries() {
        assert_eq!(
            TargetName::parse("x86_64-linux")
                .expect("registered target")
                .descriptor()
                .rt0,
            super::Rt0Kind::LinuxSyscall
        );
        assert_eq!(
            TargetName::parse("x86_64-windows")
                .expect("registered target")
                .descriptor()
                .rt0,
            super::Rt0Kind::WindowsThinImport
        );
        assert!(TargetName::parse("x86_64-freebsd").is_err());
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn library_file_compiles_without_requiring_main() {
        let root = tempfile::tempdir().expect("tempdir");
        let entry = root.path().join("src/lib.gg");
        std::fs::create_dir_all(entry.parent().expect("parent exists")).expect("create src");
        std::fs::write(&entry, "fn util() int { 1 }\n").expect("write lib");
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::library_file(
            &entry,
            TargetName::X86_64Linux,
        ));

        // 库 target 没有 main：前端通过，但没有可执行入口，也不挂 runtime。
        assert!(compilation.is_success());
        assert!(compilation.image_plan().is_none());
        assert_eq!(
            compilation
                .action_graph()
                .nodes()
                .iter()
                .find(|node| node.kind() == ActionKind::PlanBackend)
                .map(|node| node.status()),
            Some(ActionStatus::Complete)
        );
        let source_map = compilation.source_map();
        // 内建 std/runtime 库源与用户源码共同组成会话源码表。
        crate::testing::assert_session_sources(&compilation, &["src/lib.gg"], "src/lib.gg");
        // 用户源与内建库源都在表内；库 target 仍然没有可执行入口。
        assert!(
            source_map
                .snapshots()
                .iter()
                .any(|snapshot| snapshot.logical_path() == "src/lib.gg")
        );
        assert!(compilation.image_plan().is_none());
        assert!(
            source_map
                .snapshots()
                .iter()
                .any(|snapshot| snapshot.logical_path() == "std/runtime/platform.gg"),
            "内建平台源单元必须进入源码表"
        );
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn project_target_snapshots_and_analyzes_its_module_tree() {
        let root = tempfile::tempdir().expect("tempdir");
        let src = root.path().join("src");
        std::fs::create_dir(&src).expect("create src");
        std::fs::write(
            root.path().join("gugu.toml"),
            "[package]\nname = \"demo\"\nversion = \"1.0.0\"\n",
        )
        .expect("write manifest");
        std::fs::write(src.join("main.gg"), "use platform.{boot}\nfn main() {}\n")
            .expect("write entry");
        std::fs::write(
            src.join("platform.gg"),
            "#[cfg(os = \"linux\")] pub fn boot() {}\n",
        )
        .expect("write module");
        std::fs::write(root.path().join("build.gg"), "fn configure() {}\n")
            .expect("write build task");
        let project = Project::discover(root.path()).expect("discover project");
        let package = project.current_package().expect("current package");
        let target = package
            .targets()
            .iter()
            .find(|target| target.kind() == TargetKind::Bin)
            .expect("bin target");
        let build_target = package
            .targets()
            .iter()
            .find(|target| target.kind() == TargetKind::Build)
            .expect("build target");
        let build_request = CompileRequest::project_target(
            package,
            build_target,
            "demo@1.0.0 (path+.)",
            TargetName::X86_64Windows,
            vec!["default".to_owned()],
            BTreeSet::new(),
        );
        assert_eq!(
            build_request.target,
            TargetName::host().unwrap_or(TargetName::X86_64Windows)
        );
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::project_target(
            package,
            target,
            "demo@1.0.0 (path+.)",
            TargetName::X86_64Linux,
            vec!["default".to_owned()],
            BTreeSet::new(),
        ));

        assert!(compilation.is_success());
        crate::testing::assert_session_sources(
            &compilation,
            &["src/main.gg", "src/platform.gg"],
            "src/main.gg",
        );
        assert!(compilation.image_plan().is_some());
    }

    #[test]
    fn single_file_paths_resolve_from_current_directory() {
        // 加载层不解析语法，复用 crate 根的 UTF-8 文件以免修改进程工作目录。
        let source = include_str!("../Cargo.toml");
        let current = std::env::current_dir().expect("读取工作目录");
        for path in [
            PathBuf::from("./Cargo.toml"),
            current.join("Cargo.toml"),
            PathBuf::from("Cargo.toml"),
        ] {
            let request = CompileRequest::single_file_path(&path, TargetName::X86_64Linux);
            let loaded = super::load_input(request.input, request.target)
                .unwrap_or_else(|error| panic!("加载 {} 失败：{error:?}", path.display()));
            let snapshot = &loaded.source_map.snapshots()[0];
            assert_eq!(snapshot.logical_path(), "Cargo.toml");
            assert_eq!(snapshot.content(), source);
            assert_eq!(
                loaded.plan.as_ref().expect("单文件计划").entry,
                "Cargo.toml"
            );
            let embed = loaded.embed.expect("文件系统输入根");
            assert_eq!(
                embed
                    .resolve(Path::new(""), "Cargo.toml")
                    .expect("嵌入同目录文件"),
                source.as_bytes()
            );
            assert!(
                embed
                    .resolve(Path::new(""), "../gugu-project/Cargo.toml")
                    .expect_err("拒绝越出输入根")
                    .contains("越出编译输入根")
            );
        }
    }

    #[test]
    fn single_file_subdirectory_paths_keep_the_source_directory_as_embed_root() {
        let path = Path::new("src/frontend/fixtures/literals.gg");
        let source = include_bytes!("frontend/fixtures/literals.gg");
        let current = std::env::current_dir().expect("读取工作目录");
        for path in [path.to_path_buf(), current.join(path)] {
            let request = CompileRequest::single_file_path(&path, TargetName::X86_64Linux);
            let loaded = super::load_input(request.input, request.target).expect("加载子目录源码");
            let snapshot = &loaded.source_map.snapshots()[0];
            assert_eq!(snapshot.logical_path(), "src/frontend/fixtures/literals.gg");
            assert_eq!(snapshot.bytes(), source);
            let caller_dir = snapshot.path().parent().expect("逻辑父目录");
            let embed = loaded.embed.expect("文件系统输入根");
            assert_eq!(
                embed
                    .resolve(caller_dir, "literals.gg")
                    .expect("嵌入同目录文件"),
                source
            );
            assert!(
                embed
                    .resolve(caller_dir, "../../../Cargo.toml")
                    .expect_err("拒绝越出源码目录")
                    .contains("越出编译输入根")
            );
        }
    }

    /// `embed_file` 按调用源文件目录解析，内容折叠为 `[byte; N]` 早期常量。
    #[test]
    #[cfg(feature = "slow-tests")]
    fn embed_file_reads_bytes_relative_to_source_file() {
        let root = tempfile::tempdir().expect("tempdir");
        let src = root.path().join("src");
        std::fs::create_dir(&src).expect("create src");
        std::fs::write(
            src.join("main.gg"),
            concat!(
                "fn main() { let first = blob[0] }\n",
                "const blob: [byte; 3] = std.mem.embed_file(\"data.bin\")\n",
                "const check: () = comptime {\n",
                "    if blob[0] != 97 { panic(\"embed_file 内容不符\") }\n",
                "    if blob[2] != 99 { panic(\"embed_file 内容不符\") }\n",
                "}\n",
            ),
        )
        .expect("write entry");
        std::fs::write(src.join("data.bin"), b"abc").expect("write asset");

        let compilation = Compiler::new().compile_to_lir(CompileRequest::single_file_path(
            src.join("main.gg"),
            TargetName::X86_64Linux,
        ));

        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
    }

    /// 经符号链接或 `..` 解析后的最终位置越出输入根是编译错误。
    #[test]
    #[cfg(feature = "slow-tests")]
    fn embed_file_rejects_paths_escaping_input_root() {
        let root = tempfile::tempdir().expect("tempdir");
        let src = root.path().join("src");
        std::fs::create_dir(&src).expect("create src");
        std::fs::write(root.path().join("secret.txt"), b"secret").expect("write outside");
        std::fs::write(
            src.join("main.gg"),
            "fn main() {}\nconst leak = std.mem.embed_file(\"../secret.txt\")\n",
        )
        .expect("write entry");

        let compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file_path(
            src.join("main.gg"),
            TargetName::X86_64Linux,
        ));

        assert!(!compilation.is_success());
        assert!(
            compilation
                .diagnostics()
                .items()
                .iter()
                .any(|diagnostic| diagnostic.message().contains("越出编译输入根")),
            "{:?}",
            compilation.diagnostics().items()
        );
    }

    /// Project 输入的根是 package 根；嵌入路径在各模块源目录内解析。
    #[test]
    #[cfg(feature = "slow-tests")]
    fn embed_file_resolves_under_project_package_root() {
        let root = tempfile::tempdir().expect("tempdir");
        let src = root.path().join("src");
        std::fs::create_dir(&src).expect("create src");
        std::fs::write(
            root.path().join("gugu.toml"),
            "[package]\nname = \"demo\"\nversion = \"1.0.0\"\n",
        )
        .expect("write manifest");
        std::fs::write(
            src.join("main.gg"),
            concat!(
                "fn main() { let first = blob[0] }\n",
                "const blob: [byte; 2] = std.mem.embed_file(\"data.bin\")\n",
                "const check: () = comptime {\n",
                "    if blob[0] != 104 { panic(\"embed_file 内容不符\") }\n",
                "}\n",
            ),
        )
        .expect("write entry");
        std::fs::write(src.join("data.bin"), b"hi").expect("write asset");
        let project = Project::discover(root.path()).expect("discover project");
        let package = project.current_package().expect("current package");
        let target = package
            .targets()
            .iter()
            .find(|target| target.kind() == TargetKind::Bin)
            .expect("bin target");

        let compilation = Compiler::new().compile_to_lir(CompileRequest::project_target(
            package,
            target,
            "demo@1.0.0 (path+.)",
            TargetName::X86_64Linux,
            vec!["default".to_owned()],
            BTreeSet::new(),
        ));

        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
    }

    #[test]
    fn bom_source_fails_at_load_sources_with_stable_code() {
        let root = tempfile::tempdir().expect("tempdir");
        let entry = root.path().join("src/main.gg");
        std::fs::create_dir_all(entry.parent().expect("parent exists")).expect("create src");
        std::fs::write(&entry, b"\xef\xbb\xbffn main() {}").expect("write bom source");
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file_path(
            &entry,
            TargetName::X86_64Linux,
        ));

        assert!(!compilation.is_success());
        assert!(compilation.image_plan().is_none());
        assert!(compilation.source_map().snapshots().is_empty());
        let diagnostic = &compilation.diagnostics().items()[0];
        assert_eq!(diagnostic.code(), DiagnosticCode::SourceBom);
        assert!(
            compilation
                .action_graph()
                .nodes()
                .iter()
                .any(|node| node.kind() == ActionKind::LoadSources
                    && node.status() == ActionStatus::Failed)
        );
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn image_plan_reports_runtime_raw_contract() {
        let compiler = Compiler::new();
        let request = || {
            CompileRequest::single_file(
                "main.gg",
                "fn main() { let first = 1\n let second = 2\n _ = first + second }",
                TargetName::X86_64Linux,
            )
        };
        let cold = compiler.compile_full_for_test(request());
        let warm = compiler.compile_full_for_test(request());
        assert!(cold.is_success(), "{:?}", cold.diagnostics().items());
        let plan = cold.image_plan().expect("可执行入口必须有镜像计划");
        assert!(plan.raw_size_class_count() > 0);
        assert_eq!(plan.raw_shard_count(), 8);
        assert!(plan.raw_batch_max_items() > 0);
        assert!(plan.raw_batch_soft_bytes() > 0);
        assert!(plan.raw_message_node_capacity() >= 8 * plan.raw_batch_max_items());
        assert_eq!(plan.platform_profile(), "linux");
        assert_eq!(plan.platform_op_count(), 13);
        assert_eq!(
            plan.platform_range_class_count(),
            super::runtime::EXTENT_CLASS_LADDER.len() as u32
        );
        assert_eq!(plan.ledger_category_count(), 5);
        let demand = plan.platform_range_demand();
        assert!(demand.payload_extents >= demand.owners);
        assert!(demand.guard_extents >= demand.stack_extents);
        assert_eq!(plan.resource_cell_header_bytes(), 64);
        assert!(plan.resource_class_count() > 0);
        assert_eq!(plan.resource_kind_count(), 5);
        assert!(plan.release_descriptor_count() >= 4);
        let dump = cold.dump_runtime().expect("契约 dump");
        assert_eq!(
            Some(dump.clone()),
            warm.dump_runtime(),
            "冷热 dump 必须一致"
        );
        assert!(dump.contains("wait schema=1"));
        assert_eq!(plan.wait_inline_select_cases(), 8);
        assert_eq!(plan.wait_scratch_class_count(), 11);
        assert_eq!(plan.wait_node_class_count(), 2);
        assert_ne!(plan.wait_contract_fingerprint(), [0_u8; 32]);
        assert!(plan.stackmap_function_count() > 0);
        assert!(plan.stackmap_safepoint_count() > 0);
        assert!(plan.stackmap_map_count() > 0);
        assert!(plan.stackmap_map_count() <= plan.stackmap_safepoint_count());
        assert_ne!(plan.stackmap_contract_fingerprint(), [0_u8; 32]);
        let stackmap = plan.stackmap_demand();
        assert_eq!(
            stackmap.call_return
                + stackmap.poll_resume
                + stackmap.suspend_resume
                + stackmap.foreign_bridge
                + stackmap.morestack_entry,
            stackmap.safepoints,
            "栈图 kind 分类必须求和为安全点总数"
        );
        assert!(dump.contains("stackmap schema=1"));
        assert!(dump.contains("stackmap-root-kinds heap-direct,heap-interior,shared-handle,compressed-ref,stack-interior"));
        assert_eq!(
            cold.runtime_raw_fingerprint(),
            warm.runtime_raw_fingerprint()
        );
        assert_eq!(cold.action_key(), warm.action_key());
        assert_eq!(cold.exit_code(), 0);
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn image_plan_reports_resource_lease_sites() {
        let source = "struct ResourceCell { id: uint }\nfn main() {\n let a = ResourceCell { id: 1 }\n let b = a\n b = ResourceCell { id: 2 }\n _ = b\n}";
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
        let plan = compilation.image_plan().expect("镜像计划");
        assert!(
            plan.resource_sites() > 0,
            "placement 必须报告 resource 站点"
        );
        assert!(plan.release_sites() > 0, "GIR 必须报告 release 站点");
        assert_eq!(plan.resource_class_count(), 7);
        assert_eq!(plan.platform_profile(), "linux");
        assert_eq!(plan.platform_op_count(), 13);
        assert_eq!(
            plan.platform_range_class_count(),
            super::runtime::EXTENT_CLASS_LADDER.len() as u32
        );
        assert_eq!(plan.ledger_category_count(), 5);
        let demand = plan.platform_range_demand();
        assert!(demand.payload_extents >= demand.owners);
        assert!(demand.guard_extents >= demand.stack_extents);
        assert_eq!(plan.resource_cell_header_bytes(), 64);
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn configured_target_changes_raw_contract_fingerprint() {
        let source = "fn main() { let value = 1\n _ = value }";
        let linux = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        let windows = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Windows,
        ));
        assert_eq!(linux.exit_code(), 0);
        assert_eq!(windows.exit_code(), 0);
        assert_ne!(
            linux.runtime_raw_fingerprint(),
            windows.runtime_raw_fingerprint(),
            "目标语义必须进入 raw 契约身份"
        );
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn image_plan_reports_rt0_startup_contract() {
        let source = "fn main() { let value = 1\n _ = value }";
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
        let plan = compilation.image_plan().expect("镜像计划");
        assert_eq!(plan.rt0_step_count(), 5);
        assert_eq!(plan.rt0_lifecycle_count(), 4);
        assert_eq!(plan.startup_config_var_count(), 7);
        assert_eq!(plan.startup_fatal_count(), 7);
        assert_eq!(plan.report_reason_count(), 15);
        assert_eq!(plan.rt0_emergency_buffer_bytes(), 4096);
        assert!(plan.rt0_entry_present());
        assert!(!plan.rt0_main_returns_result());
        let dump = compilation.dump_runtime().expect("runtime dump");
        assert!(dump.contains("rt0-state booting"));
        assert!(dump.contains("rt0-transition waiting -> terminating on termination-started"));
        assert!(dump.contains("startup-var GUGU_RUNTIME_STACK_MAX grammar=stack-max default=1GiB"));
        assert!(dump.contains("report-schema gugu-runtime-report-v1"));
        assert!(dump.contains("rt0-facility coroutine-slot-slab"));
        assert!(dump.contains("rt0-demand entry=true main-result=false"));
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn main_result_type_enters_rt0_demand_and_contract() {
        let unit = "fn main() { let value = 1\n _ = value }";
        let result = "fn main() Result[(), string] {\n Err(\"e\")\n}";
        let unit_compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            unit,
            TargetName::X86_64Linux,
        ));
        let unit_plan = unit_compilation.image_plan().expect("unit main 的镜像计划");
        assert!(unit_plan.rt0_entry_present());
        assert!(!unit_plan.rt0_main_returns_result());
        let result_compilation = Compiler::new().compile_full_for_test(
            CompileRequest::single_file("main.gg", result, TargetName::X86_64Linux),
        );
        assert!(
            result_compilation.is_success(),
            "{:?}",
            result_compilation.diagnostics().items()
        );
        let result_plan = result_compilation
            .image_plan()
            .expect("result main 的镜像计划");
        assert!(result_plan.rt0_main_returns_result());
        assert_ne!(
            unit_plan.rt0_contract_fingerprint(),
            result_plan.rt0_contract_fingerprint(),
            "main 返回类型改变 rt0 契约身份"
        );
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn rt0_contract_fingerprint_is_deterministic_across_compilations() {
        let source = "fn main() { let value = 1\n _ = value }";
        let first = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        let second = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert_eq!(
            first.image_plan().expect("计划").rt0_contract_fingerprint(),
            second
                .image_plan()
                .expect("计划")
                .rt0_contract_fingerprint()
        );
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn image_plan_reports_gc_metadata_contract() {
        let source = "struct ResourceCell { id: uint }\nfn main() {\n let value = ResourceCell { id: 1 }\n _ = value\n }";
        let compilation = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
        let plan = compilation.image_plan().expect("镜像计划");
        // 类型表至少含 int/bool/Unit 等基本类型与 fn main 的签名。
        assert!(plan.gc_metadata_type_count() > 0);
        assert!(plan.gc_metadata_trace_bytes() > 0);
        assert!(plan.gc_metadata_value_bytes() > 0);
        assert!(plan.gc_type_section_bytes() > 0);
        assert!(plan.gc_metadata_section_bytes() > 0);
        assert_eq!(&plan.gc_type_section()[..8], b"GUGUTY01");
        assert_eq!(&plan.gc_metadata_section()[..8], b"GUGUMT01");
        assert_ne!(plan.gc_type_section_fingerprint(), [0_u8; 32]);
        assert_ne!(plan.gc_metadata_section_fingerprint(), [0_u8; 32]);
        // 根范围只登记具体 GIR 中实际出现的 managed local。
        assert!(plan.gc_metadata_root_count() > 0);
        // arena/block/line 与契约常量一致。
        assert_eq!(plan.gc_metadata_arena_bytes(), 2 * 1024 * 1024);
        assert_eq!(plan.gc_metadata_block_bytes(), 32 * 1024);
        assert_eq!(plan.gc_metadata_line_bytes(), 128);
        // 指纹必须非零且跨编译稳定。
        assert_ne!(plan.gc_metadata_contract_fingerprint(), [0_u8; 32]);
        let dump = compilation.dump_runtime().expect("runtime dump");
        assert!(dump.contains("gc-metadata schema="));
        assert!(dump.contains("gc-metadata-types"));
        assert!(dump.contains("gc-metadata-sections"));
        assert!(dump.contains("gc-metadata-fingerprint"));
        // `ResourceCell` 是含 identity/passing 语义的聚合，它的 trace program
        // 必须携带真实 DIRECT/INTERIOR 指令，而不是只有单字节 END。
        assert!(
            plan.gc_metadata_trace_bytes() > plan.gc_metadata_type_count(),
            "trace program 必须包含逐类型指令而非单字节 END"
        );
    }

    /// 编译一份 GC metadata 用例源码：第一次整体编译约 1.2 秒，逐个场景分开成测。
    #[cfg(feature = "slow-tests")]
    fn gc_metadata_compilation(source: &str) -> crate::Compilation {
        Compiler::shared().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ))
    }

    /// 同一份源码重复编译（第二次命中 session 缓存）时 GC metadata 指纹必须一致。
    #[test]
    #[cfg(feature = "slow-tests")]
    fn gc_metadata_fingerprints_agree_across_cached_compiles() {
        let source = "struct ResourceCell { id: uint }\nfn main() {\n let value = ResourceCell { id: 1 }\n _ = value\n }";
        let cold = gc_metadata_compilation(source);
        let warm = gc_metadata_compilation(source);
        let cold_plan = cold.image_plan().expect("冷编译计划");
        let warm_plan = warm.image_plan().expect("热编译计划");
        assert_eq!(
            cold_plan.gc_metadata_contract_fingerprint(),
            warm_plan.gc_metadata_contract_fingerprint()
        );
        assert_eq!(
            cold_plan.gc_type_section_fingerprint(),
            warm_plan.gc_type_section_fingerprint()
        );
        assert_eq!(
            cold_plan.gc_metadata_section_fingerprint(),
            warm_plan.gc_metadata_section_fingerprint()
        );
    }

    /// 类型表变化时 GC metadata 指纹必须变化。
    #[test]
    #[cfg(feature = "slow-tests")]
    fn gc_metadata_fingerprint_changes_with_type_table() {
        let base = gc_metadata_compilation(
            "struct ResourceCell { id: uint }\nfn main() {\n let value = ResourceCell { id: 1 }\n _ = value\n }",
        );
        let bigger = gc_metadata_compilation(
            "struct ResourceCell { id: uint }\nstruct Extra { id: uint }\nfn helper(x: Extra) Extra = x\nfn main() {\n let value = ResourceCell { id: 1 }\n let extra = Extra { id: 2 }\n _ = helper(extra)\n _ = value\n }",
        );
        assert!(bigger.is_success(), "{:?}", bigger.diagnostics().items());
        let base_plan = base.image_plan().expect("基准计划");
        let bigger_plan = bigger.image_plan().expect("扩张计划");
        assert!(
            bigger_plan.gc_metadata_type_count() > base_plan.gc_metadata_type_count(),
            "helper 加入后 GC 类型表必须扩张"
        );
        assert_ne!(
            bigger_plan.gc_metadata_contract_fingerprint(),
            base_plan.gc_metadata_contract_fingerprint(),
            "GC metadata 指纹必须随类型表变化"
        );
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn image_plan_reports_turn_region_contract() {
        let reset_source = "fn main() {\n let value = 1\n let closure = fn() int { return value }\n _ = closure()\n }";
        let transfer_source = "fn main() {\n let channel = chan[fn() int](1)\n let value = 1\n let closure = fn() int { return value }\n channel.send(closure)\n }";
        let reset = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            reset_source,
            TargetName::X86_64Linux,
        ));
        assert!(reset.is_success(), "{:?}", reset.diagnostics().items());
        let plan = reset.image_plan().expect("镜像计划");
        // 闭包环境是唯一的 region 站点：建立计划、发布一次、重置一次，没有移交。
        assert!(plan.turn_region_sites() >= 1);
        assert!(plan.turn_region_publish_sites() >= 1);
        assert!(plan.turn_region_reset_sites() >= 1);
        assert_eq!(plan.turn_region_transfer_sites(), 0);
        assert_eq!(plan.turn_region_promote_sites(), 0);
        assert_eq!(
            plan.turn_region_capacity_class_count(),
            crate::runtime::region_schema::REGION_CAPACITY_CLASSES.len() as u32
        );
        assert_eq!(
            plan.turn_region_object_limit(),
            crate::runtime::region_schema::REGION_OBJECT_LIMIT
        );
        assert!(plan.turn_region_max_bytes() > 0);
        assert_eq!(
            plan.turn_region_total_bytes(),
            plan.turn_region_demand().total_bytes
        );
        assert_ne!(plan.turn_region_contract_fingerprint(), [0_u8; 32]);
        assert_eq!(
            plan.turn_region_runtime().capacity_class_count(),
            plan.turn_region_capacity_class_count()
        );
        assert_eq!(
            plan.turn_region_runtime().transfer_field_count(),
            13,
            "RegionTransfer 字段目录必须进入契约"
        );
        let dump = reset.dump_runtime().expect("runtime dump");
        assert!(dump.contains("region schema=2 object-limit=64 max-active=64 transfer-lease=1"));
        assert!(dump.contains("region-states private,publishing,reset-pending,reset,local-promote,region-transfer,received"));
        assert!(dump.contains("region-transfer-fields"));
        assert!(dump.contains("region-demand"));
        assert!(dump.contains("region-fingerprint"));

        // sender 之后不再使用闭包时整区移交：transfer 需求来自优化后的 LIR。
        let transfer = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            transfer_source,
            TargetName::X86_64Linux,
        ));
        assert!(
            transfer.is_success(),
            "{:?}",
            transfer.diagnostics().items()
        );
        let plan = transfer.image_plan().expect("镜像计划");
        assert_eq!(plan.turn_region_transfer_sites(), 1);
        assert_eq!(plan.turn_region_reset_sites(), 0);
        assert_eq!(plan.turn_region_publish_sites(), 1);
        assert_eq!(plan.turn_region_sites(), 1);
        assert_ne!(
            plan.turn_region_contract_fingerprint(),
            reset
                .image_plan()
                .expect("镜像计划")
                .turn_region_contract_fingerprint(),
            "需求变化必须改变 TurnRegion 契约指纹"
        );
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn image_plan_reports_barrier_contract_for_managed_writes() {
        let source = "fn main() {\n let value = 1\n let closure = fn() int { return value }\n _ = closure()\n }";
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
        let plan = compilation.image_plan().expect("镜像计划");
        let demand = plan.barrier_demand();
        assert!(demand.barrier_sites() > 0, "闭包捕获写入必须保留屏障");
        assert_eq!(demand.card_mark_sites, demand.barrier_sites());
        assert_eq!(demand.edge_summary_sites, demand.barrier_sites());
        assert_eq!(
            plan.local_heap_demand().barrier_sites,
            demand.barrier_sites()
        );
        assert_eq!(plan.edge_demand().edge_sites, demand.edge_summary_sites);
        assert_eq!(plan.edge_demand().reserve_slots, demand.shade_slots);
        assert_eq!(plan.mark_demand().barrier_sites, demand.card_mark_sites);
        assert_eq!(
            plan.mark_demand().edge_delta_sites,
            demand.edge_summary_sites
        );
        assert_eq!(
            plan.edge_demand().edge_sites,
            plan.mark_demand().edge_delta_sites
        );
        assert!(plan.pacing_demand().alloc_sites > 0, "闭包环境必须保留分配");
        assert_eq!(plan.pacing_demand().barrier_sites, demand.barrier_sites());
        // 契约布局必须同源，但独立 record 元数据不计入用户执行类型需求。
        let local_heap = plan.local_heap_runtime();
        assert_eq!(local_heap.arena_bytes(), plan.gc_metadata_arena_bytes());
        assert_eq!(local_heap.block_bytes(), plan.gc_metadata_block_bytes());
        assert_eq!(local_heap.line_bytes(), plan.gc_metadata_line_bytes());
    }

    #[test]
    #[cfg(feature = "slow-tests")]
    fn large_type_without_allocation_keeps_demand_bounded() {
        // 冻结类型表里出现、却没有分配站点的大类型不得让 large 上界越过分配站点上界：
        // 一个只有类型引用、没有任何分配的程序曾经被 E0058 拒绝。
        let source = "#[repr(C, align(64))] struct Large { head: uint, tail: [uint; 4096] }\n\
                      #[used] fn field(value: &Large) &uint = &value.head\n\
                      fn main() {}\n";
        let compilation = Compiler::new().compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(
            compilation.is_success(),
            "{:?}",
            compilation.diagnostics().items()
        );
        let plan = compilation.image_plan().expect("镜像计划");
        let demand = plan.block_return_demand();
        assert!(
            demand.large_sites <= demand.block_sites,
            "large 上界必须被分配站点上界夹住：large {} vs block {}",
            demand.large_sites,
            demand.block_sites
        );
    }

    #[test]
    fn generated_modules_enter_project_sources() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path();
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("lib.gg"), "pub fn x() int = 1\n").unwrap();

        let cfg = gugu_sema::cfg::CfgContext::new(
            TargetName::X86_64Linux,
            [],
            [],
            false,
            false,
            std::collections::BTreeMap::new(),
        );
        let loaded = super::load_project_sources(
            &super::ProjectSources {
                package_root: root.to_path_buf(),
                source_root: src.clone(),
                entry: src.join("lib.gg"),
                excluded: BTreeSet::new(),
            },
            "demo".to_owned(),
            false,
            cfg,
            BTreeSet::new(),
            vec![("values".to_owned(), "pub fn answer() int = 42\n".to_owned())],
            false,
            None,
            super::DependencyDomain::Normal,
        )
        .expect("project 源码加载");
        assert!(
            loaded
                .source_map
                .snapshots()
                .iter()
                .any(|snapshot| snapshot.logical_path() == "src/generated/values.gg"),
            "emit_module 内容必须以 generated.* 逻辑路径进入源码集"
        );
    }

    #[test]
    fn generated_logical_path_validates_segments() {
        assert_eq!(
            super::generated_logical_path("src", "values").unwrap(),
            "src/generated/values.gg"
        );
        assert_eq!(
            super::generated_logical_path("src", "a.b").unwrap(),
            "src/generated/a/b.gg"
        );
        assert!(super::generated_logical_path("src", "Bad-Name").is_err());
        assert!(super::generated_logical_path("src", "").is_err());
        assert!(super::generated_logical_path("src", "9x").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn single_file_paths_reject_unix_invalid_components() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let invalid = OsStr::from_bytes(b"bad-\xff.gg");
        for path in [
            Path::new("src").join(invalid),
            Path::new("src").join(invalid).join("main.gg"),
            Path::new("/src").join(invalid),
            Path::new("/").join(invalid).join("main.gg"),
        ] {
            let request =
                CompileRequest::single_file(&path, "fn main() {}\n", TargetName::X86_64Linux);
            assert!(
                matches!(
                    super::load_input(request.input, request.target),
                    Err(super::LoadInputError::Snapshot(
                        super::SourceError::InvalidPath { .. }
                    ))
                ),
                "{path:?} 不能丢弃非 UTF-8 分量后接受"
            );
        }
        let discarded_ancestor = Path::new("/").join(invalid).join("src/main.gg");
        assert_eq!(
            super::trailing_components(&discarded_ancestor),
            Some(PathBuf::from("src/main.gg"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn single_file_physical_paths_preserve_overrides_and_read_error_precedence() {
        use std::ffi::OsStr;
        #[cfg(target_os = "linux")]
        use std::os::unix::ffi::OsStrExt;

        let root = tempfile::tempdir().unwrap();
        let names = [
            OsStr::new("bad\\name.gg"),
            // APFS 仅允许创建有效 UTF-8 文件名；非 UTF-8 落盘回归在 Linux 上验证。
            #[cfg(target_os = "linux")]
            OsStr::from_bytes(b"bad-\xff.gg"),
        ];
        for name in names {
            let path = root.path().join(name);
            std::fs::write(&path, "fn main() {}\n").unwrap();
            let input = |logical_path| super::CompileInput::File {
                path: path.clone(),
                logical_path,
                require_main: true,
            };
            let loaded = super::load_input(
                input(Some(PathBuf::from("src/main.gg"))),
                TargetName::X86_64Linux,
            )
            .expect("显式逻辑路径与物理文件名独立");
            assert_eq!(
                loaded.source_map.snapshots()[0].logical_path(),
                "src/main.gg"
            );
            assert!(matches!(
                super::load_input(input(None), TargetName::X86_64Linux),
                Err(super::LoadInputError::Snapshot(
                    super::SourceError::InvalidPath { .. }
                ))
            ));
            std::fs::remove_file(&path).unwrap();
            assert!(matches!(
                super::load_input(input(None), TargetName::X86_64Linux),
                Err(super::LoadInputError::Read { .. })
            ));
        }
    }

    #[cfg(windows)]
    #[test]
    fn single_file_paths_reject_windows_invalid_components() {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};

        let invalid = OsString::from_wide(&[0xd800]);
        for path in [
            Path::new("src").join(&invalid),
            Path::new("src").join(&invalid).join("main.gg"),
            Path::new("C:\\src").join(&invalid),
            Path::new("C:\\").join(&invalid).join("main.gg"),
            PathBuf::from("C:main.gg"),
            PathBuf::from("\\src\\main.gg"),
        ] {
            let request =
                CompileRequest::single_file(&path, "fn main() {}\n", TargetName::X86_64Windows);
            assert!(
                matches!(
                    super::load_input(request.input, request.target),
                    Err(super::LoadInputError::Snapshot(
                        super::SourceError::InvalidPath { .. }
                    ))
                ),
                "{path:?} 不能丢弃无效分量或根前缀后接受"
            );
        }
        let discarded_ancestor = Path::new("C:\\").join(&invalid).join("src/main.gg");
        assert_eq!(
            super::trailing_components(&discarded_ancestor),
            Some(PathBuf::from("src/main.gg"))
        );
    }

    #[test]
    fn logical_input_path_normalizes_to_forward_slashes() {
        for (path, expected) in [
            (Path::new("src").join("main.gg"), "src/main.gg"),
            (PathBuf::from("./src/./nested/../main.gg"), "src/main.gg"),
            (PathBuf::from("version:1.gg"), "version:1.gg"),
            (PathBuf::from("src/main.gg::exp1/0"), "src/main.gg::exp1/0"),
        ] {
            assert_eq!(logical_input_path(&path), Ok(PathBuf::from(expected)));
            let request =
                CompileRequest::single_file(path, "fn main() {}\n", TargetName::X86_64Linux);
            let loaded = super::load_input(request.input, request.target).unwrap();
            assert_eq!(loaded.source_map.snapshots()[0].logical_path(), expected);
        }
    }

    #[test]
    fn project_logical_paths_follow_host_components() {
        let root = Path::new("package");
        for path in [
            root.join("src").join("green.gg"),
            root.join("src").join("nested").join("..").join("green.gg"),
        ] {
            assert_eq!(
                super::project_logical_path(root, &path).unwrap(),
                "src/green.gg"
            );
        }
    }

    #[test]
    fn project_logical_paths_reject_invalid_shapes() {
        for path in ["", "../outside.gg", "/absolute.gg"] {
            assert!(matches!(
                super::project_logical_path(Path::new(""), Path::new(path)),
                Err(super::LoadInputError::Snapshot(
                    super::SourceError::InvalidPath { .. }
                ))
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn project_logical_paths_reject_unix_invalid_components() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let root = Path::new("package");
        for name in [
            OsStr::from_bytes(b"bad-\xff.gg"),
            OsStr::new("bad\\name.gg"),
        ] {
            let path = root.join("src").join(name);
            assert!(matches!(
                super::project_logical_path(root, &path),
                Err(super::LoadInputError::Snapshot(
                    super::SourceError::InvalidPath { .. }
                ))
            ));
        }
    }

    #[cfg(windows)]
    #[test]
    fn project_logical_paths_reject_windows_invalid_components() {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};

        let path = PathBuf::from("src").join(OsString::from_wide(&[0xd800]));
        for path in [path, PathBuf::from("C:main.gg")] {
            assert!(matches!(
                super::project_logical_path(Path::new(""), &path),
                Err(super::LoadInputError::Snapshot(
                    super::SourceError::InvalidPath { .. }
                ))
            ));
        }
    }
}
