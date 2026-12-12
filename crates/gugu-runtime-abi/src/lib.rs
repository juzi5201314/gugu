#![forbid(unsafe_code)]

//! runtime 源树登记、raw 平面契约常量与 owner-directed return 模型。
//!
//! 本 crate 固定 runtime raw 平面的内部契约：owner 身份与路由、slab 描述符、dense size
//! class、本地分配与回收路径、remote return message、owner inbox、exactly-once return
//! 与 queue-page grace。契约、verifier 与确定性参照行为由 compiler 持有；Gugu runtime
//! 的源实现随 runtime/调度/GC 阶段落地，本 crate 不进入镜像执行路径，也不复制正常执行
//! 路径。只依赖 `gugu-base`；需要冻结 HIR/GIR 或 backend 编码器的跨层校验在上层。

use diagnostics::{Diagnostic, DiagnosticCode};
use gugu_base::{canonical, diagnostics, hash, target, tuning};
use target::{Rt0Kind, TargetName};

pub use gugu_compiler_core::RuntimeSourceRecordV1 as RuntimeSource;
pub use gugu_compiler_core::RuntimeSourceRole;
pub use gugu_compiler_core::{OptimizationGoal, function_partition};
pub use gugu_compiler_core::{
    RuntimeArtifactError, RuntimeArtifactManifestV1, RuntimeArtifactPayloadV1, RuntimeArtifactV1,
    RuntimeContractRecordV1, RuntimeFunctionArtifactV1, RuntimeGenericTemplateV1,
    RuntimeModuleInterfaceV1, RuntimePrebuiltV1, RuntimeSourceBlobV1, RuntimeSourceRecordV1,
};

/// 目标 → 已验证 runtime artifact 的解析器。
///
/// 前端不嵌入 artifact 字节，也不从目标名推断字节来源：build.rs 产出的静态字节留在 façade，
/// 前端只按目标取用；取不到或校验失败即失败，没有源码回退。
pub trait RuntimeArtifactProvider: std::fmt::Debug + Send + Sync {
    /// 返回目标的已验证 artifact。
    fn artifact(
        &self,
        target: TargetName,
    ) -> Result<&'static RuntimeArtifactV1, RuntimeArtifactError>;
}
#[allow(dead_code, reason = "屏障契约段由 runtime raw、LIR 与 ImagePlan 消费")]
pub mod barrier_schema;
pub mod block_return_schema;
#[allow(
    dead_code,
    reason = "cage 预留、checked 解码与 FFI 交接由 world、栈图 walker 与确定性测试消费"
)]
pub mod cage;
pub mod cage_control;
pub mod callback;
pub mod collect_layout;
#[allow(
    dead_code,
    reason = "typed combining 契约段由 runtime raw、ImagePlan 与 CLI 消费"
)]
pub mod combining_schema;
#[allow(
    dead_code,
    reason = "压缩契约段由 runtime raw、world、栈图 walker 与 ImagePlan 消费"
)]
pub mod compression_schema;
pub mod context;
#[allow(dead_code, reason = "协程布局与生命周期的确定性参照实现")]
pub mod coroutine;
pub mod coroutine_pack;
pub mod coroutine_schema;
#[allow(dead_code, reason = "GC schema 由 metadata 编码与镜像探针契约消费")]
pub mod edge_schema;
/// rt0 与镜像 runtime 的启动边界：参数块 word 目录与启动载荷布局。
pub mod entry;
pub mod fragment_code;
pub mod gc_config;
pub mod gc_metadata_contract;
pub mod gc_metadata_schema;
pub mod gc_metadata_section;
pub mod harness;
/// managed block 身份与 object header 编码；分配和回收算法在镜像 runtime 中。
#[allow(dead_code, reason = "LocalHeap 执行体已下沉，宿主仅保留稳定编码类型")]
pub mod local_heap;
#[allow(
    dead_code,
    reason = "LocalHeap 契约段由 runtime raw、world 与 ImagePlan 消费"
)]
pub mod local_heap_schema;
#[allow(dead_code, reason = "GC schema 由 metadata 编码与镜像探针契约消费")]
pub mod mark_schema;
pub mod model;
/// 结局/状态名字目录、credit 诊断访问器与 `PacingPlane::dump` 构成 pacing 诊断面，
/// 唯一消费入口是 runtime dump 与确定性测试套件；真正无人消费的项（分类名目录、
/// 未使用的重导出）已经删除，这里只为仍被 dump 引用的诊断面开例外。
#[allow(dead_code, reason = "GC schema 由 metadata 编码与镜像探针契约消费")]
pub mod pacing_schema;
pub mod platform_schema;
pub mod process_schema;
pub mod processor;
pub mod provenance_schema;
#[allow(dead_code, reason = "GC schema 由 metadata 编码与镜像探针契约消费")]
pub mod region_schema;
pub mod routing_schema;
#[allow(
    dead_code,
    reason = "UTF-8/UTF-16 与 COW 参照模型由确定性测试消费，版本常量进入工具链身份"
)]
pub mod text;

pub mod a64_binding;
pub mod cstring;
pub mod foreign_packet;
pub mod foreign_schema;
pub mod scheduler_schema;
#[allow(
    dead_code,
    reason = "shared heap 契约段由 runtime raw、世界与 ImagePlan 消费"
)]
pub mod shared_heap_schema;
pub mod source_map;
#[allow(dead_code, reason = "栈尺寸与精确复制协议的确定性参照实现")]
pub mod stack;
#[allow(
    dead_code,
    reason = "栈图编解码与 walker 由确定性测试与后端联合验证消费"
)]
pub mod stackmap;
#[allow(dead_code, reason = "栈图 section 编解码由确定性测试消费")]
pub mod stackmap_codec;
pub mod stackmap_schema;
pub mod startup_kinds;
pub mod startup_schema;
pub mod sync_schema;
pub mod wait_schema;

pub use barrier_schema::{BarrierDemand, BarrierRuntimeContract};
pub use combining_schema::{
    CombiningDemand, CombiningMode, CombiningPolicyV1, CombiningRuntimeContract,
};
pub use context::ContextSwitchCode;
pub use coroutine::CoroutineContext;
pub use coroutine_schema::{
    CoroutineDemand, CoroutineFieldLayout, CoroutineRecordLayout, CoroutineRuntimeContract,
    StackPolicy,
};
pub use fragment_code::{FragmentPatch, MainReturnCode, MorestackEntryCode};

pub use block_return_schema::{BlockReturnDemand, BlockReturnRuntimeContract};
pub use compression_schema::{CompressionDemand, CompressionPolicyV1, CompressionRuntimeContract};
pub use coroutine_pack::{
    COROUTINE_PACK_ALIGN, COROUTINE_PACK_BYTES, COROUTINE_PACK_FLOAT_LANES,
    COROUTINE_PACK_INTEGER_LANES, COROUTINE_PACK_TRACE_NONE, COROUTINE_RESULT_BYTES,
    COROUTINE_RESULT_FLOAT, COROUTINE_RESULT_SECOND_SHIFT, COROUTINE_RESULT_SRET,
    coroutine_pack_float_offset, coroutine_pack_integer_offset, coroutine_pack_trace_code,
    coroutine_pack_trace_shift,
};
pub use edge_schema::{EdgeDemand, EdgeRuntimeContract};
pub use foreign_schema::{ForeignDemand, ForeignRuntimeContract};
pub use gc_config::GcImageConfig;
pub use gc_metadata_schema::GcMetadataDemand;
pub use local_heap_schema::{HeapTriggerProfile, LocalHeapDemand, LocalHeapRuntimeContract};
pub use mark_schema::{MarkDemand, MarkRuntimeContract};
pub use pacing_schema::{GcPacingDemand, GcPacingRuntimeContract};
pub use provenance_schema::{
    ProvenanceDemand, ProvenancePolicyV1, ProvenanceRuntimeContract, SafetyProfile,
};
pub use region_schema::{TurnRegionDemand, TurnRegionRuntimeContract};
pub use routing_schema::{RouteMode, RoutingDemand, RoutingPolicyV1, RoutingRuntimeContract};
pub use scheduler_schema::{SchedulerDemand, SchedulerRuntimeContract};
pub use shared_heap_schema::{SharedHeapDemand, SharedHeapRuntimeContract};
pub use stackmap::{LandingRecord as StackLanding, check_landings, consume_metadata};
pub use stackmap_codec::{
    CodeLayout, DecodedSection, SafepointLayout, TypedRoot, decode_tables,
    encode as encode_stackmap,
};
pub use stackmap_schema::StackMapDemand;
pub use sync_schema::{SyncDemand, SyncRuntimeContract};
pub use wait_schema::{WaitDemand, WaitRuntimeContract};
// raw plane 的参照实现：lib 构建只调用契约对象与 bench facade，确定性验证套件与 bench
// 直接消费这些状态机与账本。
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod extent;
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod inbox;
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod ledger;
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod message;
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod platform;
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod provider;
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod resource;
pub mod resource_schema;
#[cfg(test)]
mod scheduler_tests;
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod size_class;
#[allow(dead_code, reason = "raw plane 参照实现由确定性测试与 bench 消费")]
pub mod slab;
#[cfg(test)]
mod stackmap_tests;
pub use harness::DecodeReferenceFixture;

#[cfg(any(test, feature = "test-support"))]
pub use extent::EXTENT_CLASS_LADDER;
pub use platform_schema::{PlatformOp, PlatformRangeDemand};

pub use model::{
    RAW_MODEL_SCHEMA, RawModelError, RawPlaneDemand, RawPlanePolicyV1, RawResourceDemand,
    RuntimeRawContractV1,
};
pub use platform::PlatformProfile;
pub use startup_schema::Rt0Demand;

/// owner inbox 的 shard 数量；与 scheduler 的 remote inbox 保持一致。
pub const OWNER_INBOX_SHARDS: u32 = 8;
/// 单个 batch 的 item 上限。
pub const BATCH_MAX: u32 = 128;
/// scheduler raw 记录使用的分段 slab page 字节数。
pub const RAW_SLAB_PAGE_BYTES: u64 = 65536;
/// raw slab 的 dense size class 阶梯。
pub const RAW_CLASS_LADDER: [u32; 7] = [64, 128, 256, 512, 1024, 2048, 4096];
/// ResourceCell slab 的 dense size class 阶梯；class 尺寸包含 64-byte header。
pub const RESOURCE_CLASS_LADDER: [u32; 7] = [64, 128, 256, 512, 1024, 2048, 4096];
/// 超过该对齐或 class 上界时改用独立 non-moving 整页 mapping。
pub const RESOURCE_DEDICATED_ALIGN_LIMIT: u32 = 64;
/// consumer-side source slab 聚合 cache 的 set 数量。
pub const RETURN_SLAB_CACHE_SETS: u32 = 8;
/// 每个 set 的关联 way 数量。
pub const RETURN_SLAB_CACHE_WAYS: u32 = 2;
/// direct mode 下的 temporal target cache 项数。
pub const TARGET_CACHE_ENTRIES: u32 = 4;

/// 测试用：`runtime/core.gg` 源镜像，供布局交叉校验读取。
#[cfg(any(test, feature = "test-support"))]
pub const RUNTIME_CORE_SOURCE: &str = include_str!("../../gugu-frontend/resources/runtime/core.gg");
/// 测试用：`runtime/barrier.gg` 源镜像，供布局交叉校验读取。
#[cfg(any(test, feature = "test-support"))]
pub const RUNTIME_BARRIER_SOURCE: &str =
    include_str!("../../gugu-frontend/resources/runtime/barrier.gg");
/// 测试用：`runtime/heap.gg` 源镜像，供布局交叉校验读取。
#[cfg(any(test, feature = "test-support"))]
pub const RUNTIME_HEAP_SOURCE: &str = include_str!("../../gugu-frontend/resources/runtime/heap.gg");
/// 测试用：`runtime/roots.gg` 源镜像，供布局交叉校验读取。
#[cfg(any(test, feature = "test-support"))]
pub const RUNTIME_ROOTS_SOURCE: &str =
    include_str!("../../gugu-frontend/resources/runtime/roots.gg");
/// 测试用：`runtime/gc_probes.gg` 源镜像，供 GC 探针用例读取。
#[cfg(any(test, feature = "test-support"))]
pub const RUNTIME_GC_PROBES_SOURCE: &str =
    include_str!("../../gugu-frontend/resources/runtime/gc_probes.gg");
/// 测试用：`runtime/scheduler.gg` 源镜像，供布局交叉校验读取。
#[cfg(any(test, feature = "test-support"))]
pub const RUNTIME_SCHEDULER_SOURCE: &str =
    include_str!("../../gugu-frontend/resources/runtime/scheduler.gg");

/// runtime 所需的 compiler-owned intrinsic 边界。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntrinsicBoundary {
    /// 原子操作。
    Atomic,
    /// 平台内存映射。
    MemoryMapping,
    /// 协程上下文切换。
    StackSwitch,
    /// safepoint 轮询。
    SafepointPoll,
    /// GC 写屏障。
    GcWriteBarrier,
    /// 外部函数交接。
    ForeignBridge,
}

/// 平台入口 rt0 的边界说明。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rt0Boundary {
    /// Linux syscall 入口。
    LinuxSyscall,
    /// Windows 薄 IAT 入口。
    WindowsThinImport,
    /// macOS libSystem/dyld 入口。
    MacosLibSystem,
}
impl std::fmt::Display for Rt0Boundary {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::LinuxSyscall => "linux-syscall",
            Self::WindowsThinImport => "windows-thin-import",
            Self::MacosLibSystem => "macos-libsystem",
        })
    }
}

impl From<Rt0Kind> for Rt0Boundary {
    fn from(value: Rt0Kind) -> Self {
        match value {
            Rt0Kind::LinuxSyscall => Self::LinuxSyscall,
            Rt0Kind::WindowsThinImport => Self::WindowsThinImport,
            Rt0Kind::MacosLibSystem => Self::MacosLibSystem,
        }
    }
}

/// runtime 机器 intrinsic 的固定操作集合；glue 名与 `mangle::mangle_runtime` 的输入一一对应，
/// 登记机器片段按同一名字放置符号，`backend` 以 `runtime_named(name)` 生成调用。
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum RuntimeMachineOp {
    ContextSwitch,
    ContextRestore,
    CurrentSlot,
    ProcessExit,
    ReportWrite,
    /// GC 控制原语：只由 runtime 注入源调用（checker 按注入身份授权）。
    GcConfig,
    /// GC 入口：只由 runtime 注入源调用；保存发起者上下文、切 system stack、
    /// 调用 dispatcher 后恢复，返回值是 dispatcher 的状态字。
    GcEnter,
    /// 在有界 native worker 上提交 raw 文件系统请求。
    FsStart,
    /// 只在 OS 确认 worker 退出之后报告完成。
    FsPoll,
    /// 非阻塞 socket/poller 操作；请求仅含 raw 地址与标量。
    NetCall,
    /// 目标系统 resolver 函数地址；不读取编译宿主。
    ResolverSymbol,
    /// 不依赖 worker 或 libc 的启动平台操作。
    StartupCall,
    /// 宿主环境函数或 environ 数据变量地址。
    EnvironmentSymbol,
    ProcessCall,
    ProcessWorker,
    /// 单调纳秒，供 GC 暂停和 native 逻辑时间观察。
    MonotonicNanos,
    /// 宿主当前可用并行度（CPU 数量）；失败返回 0 由调用方回落到 1。
    ParallelismProbe,
    /// UTC 墙钟纳秒（Unix epoch 起），供 `SystemTime` 观察；可因校时跳变。
    WallNanos,
    /// Windows 控制台信号登记：(ctl 页, 事件句柄) → BOOL。
    /// handler 是纯机器片段，只写 ctl 请求槽并 SetEvent，绝不运行托管代码。
    SignalInstall,
    /// 以当前 stack_high 相对深度读取机器字，不增长栈。
    StackReadWord,
    /// 在可移动协程栈与非移动 raw 缓冲之间精确复制字节。
    StackCopyRaw,
    CageControl,
    CallbackControl,
    CallbackQueue,
    ThreadId,
    /// 从进程入口 envp 扫 auxv 取 AT_PAGESZ；缺失返回 0。当前仅 aarch64-linux 登记实现。
    PageSize,
    /// 没有 runnable 时短暂让出 OS 线程，避免 scheduler 忙轮询。
    SchedulerIdle,
}

impl RuntimeMachineOp {
    /// glue 名（`mangle::mangle_runtime` 的输入）；诊断与 dump 也使用它。
    pub const fn name(self) -> &'static str {
        match self {
            Self::ContextSwitch => "context_switch",
            Self::ContextRestore => "context_restore",
            Self::CurrentSlot => "current_slot",
            Self::ProcessExit => "process_exit",
            Self::ReportWrite => "report_write",
            Self::GcConfig => "gc_config",
            Self::GcEnter => "gc_enter",
            Self::FsStart => "fs_start",
            Self::FsPoll => "fs_poll",
            Self::NetCall => "net_call",
            Self::ResolverSymbol => "resolver_symbol",
            Self::StartupCall => "startup_call",
            Self::EnvironmentSymbol => "environment_symbol",
            Self::ProcessCall => "process_call",
            Self::ProcessWorker => "process_worker",
            Self::MonotonicNanos => "monotonic_nanos",
            Self::ParallelismProbe => "parallelism_probe",
            Self::WallNanos => "wall_nanos",
            Self::SignalInstall => "signal_install",
            Self::StackReadWord => "stack_read_word",
            Self::StackCopyRaw => "stack_copy_raw",
            Self::CageControl => "cage_control",
            Self::CallbackControl => "callback_control",
            Self::CallbackQueue => "callback_queue",
            Self::ThreadId => "thread_id",
            Self::PageSize => "page_size",
            Self::SchedulerIdle => "scheduler_idle",
        }
    }
}

impl std::fmt::Display for RuntimeMachineOp {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.name())
    }
}

/// 一个 runtime glue 的镜像内定义。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GlueDef {
    /// `mangle::mangle_runtime` 的输入名。
    pub glue: &'static str,
    pub def: GlueDefKind,
}

/// glue 定义的两种来源。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GlueDefKind {
    /// Gugu 源项定义：绑定该源文件内 `item` 指定的非泛型 `fn`；`item` 与 `glue` 同名时
    /// 也显式写出，绑定关系不依赖重命名推断。
    Item {
        source: &'static str,
        item: &'static str,
    },
    /// 镜像 writer 放置的登记机器片段（`runtime/fragments.rs`）。
    Fragment,
}

/// 本变更登记的 runtime glue 绑定表；后续阶段只增不改语义。
///
/// glue 名与 `RuntimeCall` 目录、`RuntimeMachineOp` 目录及平台原语的 `platform_<name>`
/// 命名一致，绑定表因此是「镜像里哪些 runtime 入口由 Gugu 实现或登记片段接管」的唯一清单。
pub const GLUE_DEFS: &[GlueDef] = &[
    GlueDef {
        glue: "process_call",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "process_worker",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "process_native_worker",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "startup_call",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "environment_symbol",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "resolver_symbol",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "net_close",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "net_call",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "runtime_poll_defer",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "thread_id",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "page_size",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "scheduler_idle",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "callback_file_worker",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "callback_poll",
        def: GlueDefKind::Item {
            source: "std/runtime/scheduler.gg",
            item: "callback_poll",
        },
    },
    GlueDef {
        glue: "callback_control",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "callback_queue",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "cage_control",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "stack_read_word",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "stack_copy_raw",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "foreign_dirty_dispatch",
        def: GlueDefKind::Item {
            source: "std/runtime/foreign.gg",
            item: "foreign_dirty_dispatch",
        },
    },
    GlueDef {
        glue: "foreign_dispatch",
        def: GlueDefKind::Item {
            source: "std/runtime/foreign.gg",
            item: "foreign_dispatch",
        },
    },
    GlueDef {
        glue: "foreign_native_worker",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "monotonic_nanos",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "wall_nanos",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "parallelism_probe",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "signal_install",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "signal_handler",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "fs_start",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "fs_poll",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "fs_native_worker",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "resource_acquire",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "resource_acquire",
        },
    },
    GlueDef {
        glue: "resource_release",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "resource_release",
        },
    },
    GlueDef {
        glue: "resource_transfer",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "resource_transfer",
        },
    },
    GlueDef {
        glue: "resource_finalize",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "resource_finalize",
        },
    },
    GlueDef {
        glue: "concat",
        def: GlueDefKind::Item {
            source: "std/text.gg",
            item: "concat",
        },
    },
    GlueDef {
        glue: "string_compare",
        def: GlueDefKind::Item {
            source: "std/text.gg",
            item: "string_compare",
        },
    },
    GlueDef {
        glue: "utf8_boundary",
        def: GlueDefKind::Item {
            source: "std/text.gg",
            item: "utf8_boundary",
        },
    },
    GlueDef {
        glue: "value_copy",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "value_copy",
        },
    },
    GlueDef {
        glue: "value_publish",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "value_publish",
        },
    },
    GlueDef {
        glue: "value_drop",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "value_drop",
        },
    },
    GlueDef {
        glue: "value_forget",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "value_forget",
        },
    },
    GlueDef {
        glue: "foreign_copy",
        def: GlueDefKind::Item {
            source: "std/runtime/foreign.gg",
            item: "foreign_copy",
        },
    },
    GlueDef {
        glue: "value_transfer",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "value_transfer",
        },
    },
    GlueDef {
        glue: "cow_snapshot",
        def: GlueDefKind::Item {
            source: "std/runtime/value.gg",
            item: "cow_snapshot",
        },
    },
    GlueDef {
        glue: "rt0_start",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "rt0_start",
        },
    },
    GlueDef {
        glue: "panic",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "panic_dispatch",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "panic_dispatch",
        },
    },
    GlueDef {
        glue: "panic_unwind",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "panic_unwind",
        },
    },
    GlueDef {
        glue: "panic_resume",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "panic_continue",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "panic_continue",
        },
    },
    GlueDef {
        glue: "panic_take",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "panic_take",
        },
    },
    GlueDef {
        glue: "defer_push",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "defer_push",
        },
    },
    GlueDef {
        glue: "coroutine_local",
        def: GlueDefKind::Item {
            source: "std/runtime/scheduler.gg",
            item: "coroutine_local",
        },
    },
    GlueDef {
        glue: "static_root_register",
        def: GlueDefKind::Item {
            source: "std/runtime/scheduler.gg",
            item: "static_root_register",
        },
    },
    GlueDef {
        glue: "defer_action",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "defer_action",
        },
    },
    GlueDef {
        glue: "defer_environment",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "defer_environment",
        },
    },
    GlueDef {
        glue: "defer_pop",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "defer_pop",
        },
    },
    GlueDef {
        glue: "morestack_handle",
        def: GlueDefKind::Item {
            source: "std/runtime/core.gg",
            item: "morestack_handle",
        },
    },
    GlueDef {
        glue: "morestack_or_poll",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "safepoint_slow",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "context_switch",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "context_restore",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "current_slot",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "process_exit",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "main_return",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "report_write",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "platform_reserve_aligned",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "platform_commit",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "platform_decommit",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "platform_release",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "spawn",
        def: GlueDefKind::Item {
            source: "std/runtime/scheduler.gg",
            item: "spawn",
        },
    },
    GlueDef {
        glue: "yield",
        def: GlueDefKind::Item {
            source: "std/runtime/scheduler.gg",
            item: "yield_now",
        },
    },
    GlueDef {
        glue: "channel_new",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "channel_new",
        },
    },
    GlueDef {
        glue: "channel_close",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "channel_close",
        },
    },
    GlueDef {
        glue: "channel_send",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "channel_send",
        },
    },
    GlueDef {
        glue: "channel_receive",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "channel_receive",
        },
    },
    GlueDef {
        glue: "channel_try_send",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "channel_try_send",
        },
    },
    GlueDef {
        glue: "channel_try_recv",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "channel_try_recv",
        },
    },
    GlueDef {
        glue: "join_wait",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "join_wait",
        },
    },
    GlueDef {
        glue: "join_panic",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "join_panic",
        },
    },
    GlueDef {
        glue: "select_commit",
        def: GlueDefKind::Item {
            source: "std/runtime/channel.gg",
            item: "select_commit",
        },
    },
    GlueDef {
        glue: "gc_config",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "gc_enter",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "gc_dispatch",
        def: GlueDefKind::Item {
            source: "std/runtime/collect.gg",
            item: "gc_dispatch",
        },
    },
    GlueDef {
        glue: "gc_config_record",
        def: GlueDefKind::Fragment,
    },
    GlueDef {
        glue: "gc_alloc_slow",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_alloc_slow",
        },
    },
    GlueDef {
        glue: "gc_arena_new",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_arena_new",
        },
    },
    GlueDef {
        glue: "gc_arena_alloc",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_arena_alloc",
        },
    },
    GlueDef {
        glue: "gc_arena_alloc_sync",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_arena_alloc_sync",
        },
    },
    GlueDef {
        glue: "gc_shared_alloc",
        def: GlueDefKind::Item {
            source: "std/runtime/shared.gg",
            item: "gc_shared_alloc",
        },
    },
    GlueDef {
        glue: "gc_resolve_shared_handle",
        def: GlueDefKind::Item {
            source: "std/runtime/shared.gg",
            item: "gc_resolve_shared_handle",
        },
    },
    GlueDef {
        glue: "gc_shared_access_begin",
        def: GlueDefKind::Item {
            source: "std/runtime/shared.gg",
            item: "gc_shared_access_begin",
        },
    },
    GlueDef {
        glue: "gc_shared_access_end",
        def: GlueDefKind::Item {
            source: "std/runtime/shared.gg",
            item: "gc_shared_access_end",
        },
    },
    GlueDef {
        glue: "gc_shared_field_barrier",
        def: GlueDefKind::Item {
            source: "std/runtime/shared.gg",
            item: "gc_shared_field_barrier",
        },
    },
    GlueDef {
        glue: "gc_write_barrier",
        def: GlueDefKind::Item {
            source: "std/runtime/barrier.gg",
            item: "gc_write_barrier",
        },
    },
    GlueDef {
        glue: "gc_write_barrier_reserved",
        def: GlueDefKind::Item {
            source: "std/runtime/barrier.gg",
            item: "gc_write_barrier_reserved",
        },
    },
    GlueDef {
        glue: "value_repeat",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "value_repeat",
        },
    },
    GlueDef {
        glue: "gc_region_slow",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_region_slow",
        },
    },
    GlueDef {
        glue: "gc_region_publish",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_region_publish",
        },
    },
    GlueDef {
        glue: "gc_region_reset",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_region_reset",
        },
    },
    GlueDef {
        glue: "gc_region_promote",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_region_promote",
        },
    },
    GlueDef {
        glue: "gc_region_transfer",
        def: GlueDefKind::Item {
            source: "std/runtime/heap.gg",
            item: "gc_region_transfer",
        },
    },
];

/// compiler 携带的 runtime source manifest、intrinsic 边界与 artifact 身份视图。
///
/// 视图不持有字节：artifact 由建造 session 的一方按目标注入，前端既不嵌入也不回退。
#[derive(Clone, Copy, Debug)]
pub struct RuntimeResources<'a> {
    artifact: &'a RuntimeArtifactV1,
    optimization_goal: OptimizationGoal,
    retain_runtime_roots: bool,
    runtime_entries: &'a [(&'a str, &'a str)],
    intrinsics: &'static [IntrinsicBoundary],
}

const INTRINSICS: &[IntrinsicBoundary] = &[
    IntrinsicBoundary::Atomic,
    IntrinsicBoundary::MemoryMapping,
    IntrinsicBoundary::StackSwitch,
    IntrinsicBoundary::SafepointPoll,
    IntrinsicBoundary::GcWriteBarrier,
    IntrinsicBoundary::ForeignBridge,
];

impl<'a> RuntimeResources<'a> {
    /// 构造 artifact 视图；可执行内建实例只经物化表的函数表进入会话。
    pub fn new(artifact: &'a RuntimeArtifactV1) -> Self {
        Self {
            artifact,
            optimization_goal: OptimizationGoal::default(),
            retain_runtime_roots: false,
            runtime_entries: &[],
            intrinsics: INTRINSICS,
        }
    }

    /// 设置用户代码与内建函数表共同使用的优化取向。
    pub fn with_optimization_goal(mut self, goal: OptimizationGoal) -> Self {
        self.optimization_goal = goal;
        self
    }

    /// 保留 runtime 标记入口及其依赖，供构建期函数表录制与进程内解释使用。
    pub fn with_runtime_roots(mut self) -> Self {
        self.retain_runtime_roots = true;
        self
    }

    /// 是否保留 runtime 标记入口；普通用户编译仍按实际需求收集运行时。
    pub fn retains_runtime_roots(self) -> bool {
        self.retain_runtime_roots
    }

    /// 显式保留指定源路径中的 runtime 函数，依赖仍由原单态化闭包收集。
    pub fn with_runtime_entries(mut self, entries: &'a [(&'a str, &'a str)]) -> Self {
        self.runtime_entries = entries;
        self
    }

    /// 当前编译额外声明的 runtime 执行入口；普通编译与函数录制默认为空。
    pub fn runtime_entries(self) -> &'a [(&'a str, &'a str)] {
        self.runtime_entries
    }

    /// 当前函数表分区。
    pub fn optimization_goal(self) -> OptimizationGoal {
        self.optimization_goal
    }

    /// 返回本变更登记的 runtime glue 绑定表。
    pub fn glue_defs(&self) -> &'static [GlueDef] {
        GLUE_DEFS
    }

    /// runtime 角色源文件的逻辑路径。
    pub fn runtime_paths(&self) -> impl Iterator<Item = &str> + '_ {
        self.artifact
            .manifest
            .sources
            .iter()
            .filter(|source| source.role == RuntimeSourceRole::Runtime)
            .map(|source| source.logical_path.as_str())
    }

    /// 返回已登记的 source manifest 项。
    pub fn sources(&self) -> &'a [RuntimeSource] {
        &self.artifact.manifest.sources
    }

    /// 返回 compiler/runtime 之间允许的 intrinsic 边界。
    pub fn intrinsic_boundaries(&self) -> &[IntrinsicBoundary] {
        self.intrinsics
    }

    /// 返回 build-time artifact 固化的 source blob；仅供 artifact frontend adapter 使用。
    pub fn source_blobs(&self) -> &'a [RuntimeSourceBlobV1] {
        &self.artifact.payload.sources
    }

    /// 返回构建期物化的内建块派生表；源码 artifact 没有这一层，加载端必须失败而不是回退。
    pub fn prebuilt(&self) -> Option<&'a RuntimePrebuiltV1> {
        self.artifact.payload.prebuilt.as_ref()
    }

    /// artifact 的目标名；物化表按 target 派生，加载端必须核对它与本次编译目标一致。
    pub fn target_name(&self) -> &'a str {
        &self.artifact.manifest.target
    }

    /// 返回 manifest 摘要，用于 action identity。
    pub fn manifest_digest(&self) -> [u8; 32] {
        let bytes = gugu_compiler_core::canonical_manifest_bytes(&self.artifact.manifest);
        let mut hasher = blake3::Hasher::new_derive_key("gugu-runtime-manifest-v1");
        hasher.update(&bytes);
        *hasher.finalize().as_bytes()
    }

    pub fn attach(&self, target: TargetName) -> RuntimeAttachment {
        RuntimeAttachment {
            source_count: u32::try_from(self.artifact.manifest.sources.len())
                .expect("内建源数量必须落在 u32"),
            rt0: target.descriptor().rt0.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuntimeAttachment {
    pub source_count: u32,
    pub rt0: Rt0Boundary,
}
