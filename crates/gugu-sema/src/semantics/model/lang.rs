//! 标准原语按规范路径识别，导入别名和再导出保留同一身份。
use super::{Model, ResolvedTarget};

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum MemoryIntrinsic {
    AddrOf,
    PtrRead,
    PtrWrite,
    ReadUnaligned,
    WriteUnaligned,
    VolatileLoad,
    VolatileStore,
    Transmute,
    Unreachable,
    Uninit,
    UninitNew,
    UninitAsPtr,
    UninitWrite,
    AssumeInit,
    PointerCast,
    ScalarCast,
    /// `std.mem.LocalArena`/`SyncArena` 的 `new`/`with_capacity`；`sync` 区分两种句柄。
    ArenaNew {
        sync: bool,
    },
    /// 两种 arena 的 `alloc[T]`；结果 `&T` 指向区域槽，T 的资源检查在 GIR 完成。
    ArenaAlloc {
        sync: bool,
    },
}

impl MemoryIntrinsic {
    pub(in super::super) fn from_path(path: &str) -> Option<Self> {
        Some(match path {
            "std.ptr.addr_of" => Self::AddrOf,
            "std.ptr.ptr_read" => Self::PtrRead,
            "std.ptr.ptr_write" => Self::PtrWrite,
            "std.ptr.read_unaligned" => Self::ReadUnaligned,
            "std.ptr.write_unaligned" => Self::WriteUnaligned,
            "std.ptr.volatile_load" => Self::VolatileLoad,
            "std.ptr.volatile_store" => Self::VolatileStore,
            "std.mem.transmute" => Self::Transmute,
            "std.hint.unreachable" => Self::Unreachable,
            "std.mem.MaybeUninit.uninit" => Self::Uninit,
            "std.mem.MaybeUninit.new" => Self::UninitNew,
            "std.mem.MaybeUninit.as_ptr" => Self::UninitAsPtr,
            "std.mem.MaybeUninit.write" => Self::UninitWrite,
            "std.mem.MaybeUninit.assume_init" => Self::AssumeInit,
            "std.mem.LocalArena.new" | "std.mem.LocalArena.with_capacity" => {
                Self::ArenaNew { sync: false }
            }
            "std.mem.SyncArena.new" | "std.mem.SyncArena.with_capacity" => {
                Self::ArenaNew { sync: true }
            }
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum RuntimeIntrinsic {
    OwnershipPublish,
    RootPublish,
}

impl RuntimeIntrinsic {
    pub(in super::super) fn from_path(path: &str) -> Option<Self> {
        Some(match path {
            "std.runtime.ownership_publish" => Self::OwnershipPublish,
            "std.runtime.root_publish" => Self::RootPublish,
            _ => return None,
        })
    }
}

/// runtime 机器 intrinsic：镜像内 Gugu runtime 与登记机器片段之间的固定机器边界。
///
/// 与 publish 原语同一 `std.runtime.` 命名空间，但形状完全不同：每个操作的实参与结果都由
/// 登记机器片段的固定内部边界决定，操作名即 runtime glue 名（`mangle::mangle_runtime` 的
/// 输入）。按规范路径识别，导入别名和再导出保留同一身份，也不能取地址。全部调用都必须在
/// `unsafe` 块内：寄存器边界、栈布局与控制转移的前置条件由调用方维护，编译器不能证明它们。
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum RuntimeMachineIntrinsic {
    ContextSwitch,
    ContextRestore,
    CurrentSlot,
    ProcessExit,
    ReportWrite,
    /// GC 控制原语：除规范路径外还要求调用方来自 runtime 注入源。
    GcConfig,
    /// GC 入口：只由 runtime 注入源调用；保存发起者上下文、切 system stack、
    /// 调用 dispatcher 后再恢复，返回值是 dispatcher 的状态字。
    GcEnter,
    AtomicLoadAcquire,
    AtomicStoreRelease,
    AtomicFetchOrAcqRel,
    AtomicFetchAndAcqRel,
    AtomicCompareExchangeAcqRel,
    AtomicLoad(u8),
    AtomicStore(u8),
    AtomicExchange(u8),
    AtomicCompareExchange(u8, u8),
    AtomicFence(u8),
    /// 标准库字节存储只通过受管分配与保留 provenance 的视图转换形成。
    AllocBytes,
    StringBytes,
    StringFromUtf8Unchecked,
    FsStart,
    FsPoll,
    NetCall,
    ResolverSymbol,
    StartupCall,
    EnvironmentSymbol,
    ProcessCall,
    ProcessWorker,
    MonotonicNanos,
    WallNanos,
    ParallelismProbe,
    /// Windows 控制台信号登记：(ctl 页, 事件句柄) → BOOL；Windows 目标专用。
    SignalInstall,
    StackReadWord,
    StackCopyRaw,
    CageControl,
    CallbackControl,
    CallbackQueue,
    ThreadId,
    /// 从进程入口 envp 扫 auxv 取 AT_PAGESZ；缺失返回 0，调用方不得回退到固定页大小。
    PageSize,
    SchedulerIdle,
}

impl RuntimeMachineIntrinsic {
    /// 全部操作的稠密登记顺序；`from_path` 按 `name()` 匹配（与 `PlatformIntrinsic` 同法）。
    pub const ALL: [Self; 40] = [
        Self::ContextSwitch,
        Self::ContextRestore,
        Self::CurrentSlot,
        Self::ProcessExit,
        Self::ReportWrite,
        Self::GcConfig,
        Self::GcEnter,
        Self::AtomicLoadAcquire,
        Self::AtomicStoreRelease,
        Self::AtomicFetchOrAcqRel,
        Self::AtomicFetchAndAcqRel,
        Self::AtomicCompareExchangeAcqRel,
        Self::AtomicLoad(0),
        Self::AtomicStore(0),
        Self::AtomicExchange(0),
        Self::AtomicCompareExchange(0, 0),
        Self::AtomicFence(0),
        Self::AllocBytes,
        Self::StringBytes,
        Self::StringFromUtf8Unchecked,
        Self::FsStart,
        Self::FsPoll,
        Self::NetCall,
        Self::ResolverSymbol,
        Self::StartupCall,
        Self::EnvironmentSymbol,
        Self::ProcessCall,
        Self::ProcessWorker,
        Self::MonotonicNanos,
        Self::WallNanos,
        Self::ParallelismProbe,
        Self::SignalInstall,
        Self::StackReadWord,
        Self::StackCopyRaw,
        Self::CageControl,
        Self::CallbackControl,
        Self::CallbackQueue,
        Self::ThreadId,
        Self::PageSize,
        Self::SchedulerIdle,
    ];

    /// 按规范路径识别 runtime 机器原语；导入别名与再导出保留同一身份。
    pub(in super::super) fn from_path(path: &str) -> Option<Self> {
        let name = path.strip_prefix("std.runtime.")?;
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// 操作名（即 runtime glue 名）；诊断与 dump 使用它。
    pub const fn name(self) -> &'static str {
        match self {
            Self::ContextSwitch => "context_switch",
            Self::ContextRestore => "context_restore",
            Self::CurrentSlot => "current_slot",
            Self::ProcessExit => "process_exit",
            Self::ReportWrite => "report_write",
            Self::GcConfig => "gc_config",
            Self::GcEnter => "gc_enter",
            Self::AtomicLoadAcquire => "atomic_load_acquire",
            Self::AtomicStoreRelease => "atomic_store_release",
            Self::AtomicFetchOrAcqRel => "atomic_fetch_or_acq_rel",
            Self::AtomicFetchAndAcqRel => "atomic_fetch_and_acq_rel",
            Self::AtomicCompareExchangeAcqRel => "atomic_compare_exchange_acq_rel",
            Self::AtomicLoad(_) => "atomic_load",
            Self::AtomicStore(_) => "atomic_store",
            Self::AtomicExchange(_) => "atomic_exchange",
            Self::AtomicCompareExchange(..) => "atomic_compare_exchange",
            Self::AtomicFence(_) => "atomic_fence",
            Self::AllocBytes => "alloc_bytes",
            Self::StringBytes => "string_bytes",
            Self::StringFromUtf8Unchecked => "string_from_utf8_unchecked",
            Self::FsStart => "fs_start",
            Self::FsPoll => "fs_poll",
            Self::NetCall => "net_call",
            Self::ResolverSymbol => "resolver_symbol",
            Self::StartupCall => "startup_call",
            Self::EnvironmentSymbol => "environment_symbol",
            Self::ProcessCall => "process_call",
            Self::ProcessWorker => "process_worker",
            Self::MonotonicNanos => "monotonic_nanos",
            Self::WallNanos => "wall_nanos",
            Self::ParallelismProbe => "parallelism_probe",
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

    /// 返回该原语的值实参数量。
    pub const fn value_arguments(self) -> usize {
        match self {
            Self::ProcessWorker => 0,
            Self::ContextSwitch | Self::StackCopyRaw => 4,
            Self::ContextRestore | Self::CallbackQueue => 3,
            Self::CurrentSlot
            | Self::MonotonicNanos
            | Self::WallNanos
            | Self::ParallelismProbe
            | Self::CageControl
            | Self::CallbackControl
            | Self::ThreadId
            | Self::SchedulerIdle => 0,
            Self::ProcessExit => 1,
            Self::ReportWrite => 3,
            Self::GcConfig => 0,
            Self::GcEnter => 1,
            Self::AtomicLoadAcquire
            | Self::AllocBytes
            | Self::StringBytes
            | Self::StringFromUtf8Unchecked
            | Self::FsPoll
            | Self::StackReadWord
            | Self::EnvironmentSymbol
            | Self::ResolverSymbol
            | Self::PageSize => 1,
            Self::AtomicStoreRelease
            | Self::AtomicFetchOrAcqRel
            | Self::AtomicFetchAndAcqRel
            | Self::SignalInstall
            | Self::FsStart
            | Self::StartupCall
            | Self::ProcessCall
            | Self::NetCall => 2,
            Self::AtomicCompareExchangeAcqRel => 3,
            Self::AtomicLoad(_) => 2,
            Self::AtomicStore(_) | Self::AtomicExchange(_) => 3,
            Self::AtomicCompareExchange(..) => 5,
            Self::AtomicFence(_) => 1,
        }
    }

    /// checker 把内存序编码到原语身份之后，HIR 只保留实际执行的值实参。
    pub const fn lowered_arguments(self) -> usize {
        match self {
            Self::AtomicLoad(_)
            | Self::AtomicStore(_)
            | Self::AtomicExchange(_)
            | Self::AtomicFence(_) => self.value_arguments() - 1,
            Self::AtomicCompareExchange(..) => self.value_arguments() - 2,
            _ => self.value_arguments(),
        }
    }

    /// 判断该原语的返回类型是否是机器字 `uint`。
    pub const fn yields_word(self) -> bool {
        matches!(
            self,
            Self::CurrentSlot
                | Self::ReportWrite
                | Self::GcConfig
                | Self::GcEnter
                | Self::FsStart
                | Self::FsPoll
                | Self::NetCall
                | Self::ResolverSymbol
                | Self::StartupCall
                | Self::EnvironmentSymbol
                | Self::ProcessCall
                | Self::ProcessWorker
                | Self::MonotonicNanos
                | Self::WallNanos
                | Self::ParallelismProbe
                | Self::SignalInstall
                | Self::StackReadWord
                | Self::CageControl
                | Self::CallbackControl
                | Self::CallbackQueue
                | Self::ThreadId
                | Self::PageSize
        )
    }

    /// 私有原语同时要求 runtime 注入源身份，不能只凭规范路径获取授权。
    pub const fn requires_runtime_source(self) -> bool {
        matches!(
            self,
            Self::GcConfig
                | Self::GcEnter
                | Self::FsStart
                | Self::FsPoll
                | Self::NetCall
                | Self::ResolverSymbol
                | Self::StartupCall
                | Self::EnvironmentSymbol
                | Self::ProcessCall
                | Self::ProcessWorker
                | Self::MonotonicNanos
                | Self::WallNanos
                | Self::ParallelismProbe
                | Self::SignalInstall
                | Self::StackReadWord
                | Self::StackCopyRaw
                | Self::CageControl
                | Self::CallbackControl
                | Self::CallbackQueue
                | Self::ThreadId
                | Self::PageSize
                | Self::SchedulerIdle
        ) || self.is_atomic()
            || self.is_buffer()
    }

    /// 字节存储原语在 GIR/LIR 中展开，不生成同名机器 glue。
    pub const fn is_buffer(self) -> bool {
        matches!(
            self,
            Self::AllocBytes | Self::StringBytes | Self::StringFromUtf8Unchecked
        )
    }

    /// 原子原语直接降到 Atomic，不生成 runtime 调用或 safepoint。
    pub const fn is_atomic(self) -> bool {
        matches!(
            self,
            Self::AtomicLoadAcquire
                | Self::AtomicStoreRelease
                | Self::AtomicFetchOrAcqRel
                | Self::AtomicFetchAndAcqRel
                | Self::AtomicCompareExchangeAcqRel
                | Self::AtomicLoad(_)
                | Self::AtomicStore(_)
                | Self::AtomicExchange(_)
                | Self::AtomicCompareExchange(..)
                | Self::AtomicFence(_)
        )
    }
}

impl std::fmt::Display for RuntimeMachineIntrinsic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.name())
    }
}

/// 平台范围原语的固定操作集合；与 `PlatformRangeSchemaV1` 的操作目录一一对应。
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum PlatformIntrinsic {
    ReserveAligned,
    Commit,
    Decommit,
    Release,
    ProtectGuard,
    Unprotect,
    Wait,
    Wake,
    Entropy,
    Zero,
    SetDumpPolicy,
    LowMemoryHint,
    HugePageHint,
}

impl PlatformIntrinsic {
    /// 全部操作的稠密登记顺序；它同时是路径识别的唯一目录，`from_path` 按 `name()` 匹配。
    pub const ALL: [Self; 13] = [
        Self::ReserveAligned,
        Self::Commit,
        Self::Decommit,
        Self::Release,
        Self::ProtectGuard,
        Self::Unprotect,
        Self::Wait,
        Self::Wake,
        Self::Entropy,
        Self::Zero,
        Self::SetDumpPolicy,
        Self::LowMemoryHint,
        Self::HugePageHint,
    ];

    /// 按规范路径识别平台原语；导入别名与再导出保留同一身份。
    ///
    /// 路径表由 `ALL` 与 `name()` 唯一派生：新增操作只需要登记一处，识别、诊断名与契约目录
    /// 必然同步，不会出现只在某一侧认识的半登记操作。
    pub(in super::super) fn from_path(path: &str) -> Option<Self> {
        let name = path.strip_prefix("std.platform.")?;
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// 返回契约中的操作名；诊断与 dump 使用它。
    pub const fn name(self) -> &'static str {
        match self {
            Self::ReserveAligned => "reserve_aligned",
            Self::Commit => "commit",
            Self::Decommit => "decommit",
            Self::Release => "release",
            Self::ProtectGuard => "protect_guard",
            Self::Unprotect => "unprotect",
            Self::Wait => "wait",
            Self::Wake => "wake",
            Self::Entropy => "entropy",
            Self::Zero => "zero",
            Self::SetDumpPolicy => "set_dump_policy",
            Self::LowMemoryHint => "low_memory_hint",
            Self::HugePageHint => "huge_page_hint",
        }
    }

    /// 返回该原语的值实参数量。
    pub const fn value_arguments(self) -> usize {
        match self {
            Self::ReserveAligned | Self::Wait | Self::Wake | Self::SetDumpPolicy => 2,
            Self::Commit
            | Self::Decommit
            | Self::Release
            | Self::ProtectGuard
            | Self::Unprotect
            | Self::Zero
            | Self::HugePageHint
            | Self::Entropy => 1,
            Self::LowMemoryHint => 0,
        }
    }

    /// 需要向 runtime 返回的机器字：reserve 返回基址、commit/decommit 返回平台状态，wake 返回计数。
    pub const fn yields_range(self) -> bool {
        matches!(self, Self::ReserveAligned)
    }

    pub const fn yields_count(self) -> bool {
        matches!(self, Self::Commit | Self::Decommit | Self::Wake)
    }

    /// 判断该原语的返回类型是否是 `bool`。
    pub const fn yields_bool(self) -> bool {
        matches!(self, Self::LowMemoryHint | Self::Wait)
    }

    /// 判断该原语是否可能阻塞当前协程；只有 `wait` 会睡眠。
    ///
    /// 该判定同时是 HIR 效果位与 LIR safepoint 类别的唯一来源：阻塞原语是挂起点，其余只跨越
    /// syscall/CRT 边界。
    pub const fn blocking(self) -> bool {
        matches!(self, Self::Wait)
    }

    /// 判断该原语是否改变 range 或字状态；只读查询不推进生命周期。
    pub const fn mutating(self) -> bool {
        matches!(
            self,
            Self::ReserveAligned
                | Self::Commit
                | Self::Decommit
                | Self::Release
                | Self::ProtectGuard
                | Self::Unprotect
                | Self::Zero
                | Self::SetDumpPolicy
                | Self::HugePageHint
                | Self::LowMemoryHint
        )
    }

    /// 判断该原语是否取得平台 entropy；它返回平台所有的原始字节指针。
    ///
    /// 返回裸指针而不是切片：entropy 缓冲区由平台持有，不是受管对象，调用方也不得释放它。
    pub const fn yields_raw_bytes(self) -> bool {
        matches!(self, Self::Entropy)
    }
}

impl std::fmt::Display for PlatformIntrinsic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.name())
    }
}

impl Model<'_> {
    /// 规范的项路径身份：编译器拥有项按规范路径还原，源码声明项按定义位置还原。
    /// 调用方仍负责先排除局部绑定遮蔽。
    pub(in super::super) fn canonical_item_path(
        &self,
        module: usize,
        path: &[&str],
    ) -> Option<String> {
        self.external_path(module, path)
            .or_else(|| self.resolved_definition_path(module, path))
    }

    fn resolved_definition_path(&self, module: usize, path: &[&str]) -> Option<String> {
        let definition = self.resolve(module, path).ok()?;
        let item = &self.modules[definition.module].arena.items[definition.item.0 as usize];
        let name = self.name(definition.module, item.name?);
        let module_path = &self.modules[definition.module].path;
        if module_path.is_empty() {
            Some(name.to_owned())
        } else {
            Some(format!("{module_path}.{name}"))
        }
    }

    pub(in super::super) fn external_path(&self, module: usize, path: &[&str]) -> Option<String> {
        self.external_path_inner(module, path, false)
    }

    fn external_path_inner(&self, module: usize, path: &[&str], exported: bool) -> Option<String> {
        if path.first() == Some(&"std") {
            return Some(path.join("."));
        }
        let first = path.first()?;
        let imports = self.imports_by_alias[module].get(first)?;
        for &import_index in imports {
            let import = &self.names.imports[import_index];
            if exported && !import.public {
                continue;
            }
            match &import.target {
                ResolvedTarget::External(prefix) => {
                    let mut result = prefix.clone();
                    for segment in &path[1..] {
                        result.push('.');
                        result.push_str(segment);
                    }
                    return Some(result);
                }
                ResolvedTarget::Module(target) if path.len() > 1 => {
                    return self.external_path_inner(target.index(), &path[1..], true);
                }
                _ => {}
            }
        }
        None
    }
}

/// 编译器拥有、无源码声明的标准项：只按规范路径识别，导入别名与再导出保留同一身份。
/// builtin 模块的条目导入解析用它把 `use std.mem.{transmute}` 这类导入还原为
/// `External(规范路径)`，与经 `ModuleTarget::External` 到达的路径完全一致。
pub(crate) fn compiler_owned_item(path: &str) -> bool {
    // `RuntimeMachineIntrinsic` 不在其中：机器原语只允许由 runtime 注入源
    // 通过限定路径调用，从来不是可导入项；导入解析必须继续报「不存在可导入项」，
    // 调用点再由 checker 报「只能由 runtime 注入源调用」。
    path == "std.mem.MaybeUninit"
        || MemoryIntrinsic::from_path(path).is_some()
        || RuntimeIntrinsic::from_path(path).is_some()
        || PlatformIntrinsic::from_path(path).is_some()
}
