//! LIR 逻辑栈图：函数、安全点与五类根集合的确定性推导。
//!
//! 本模块产出函数记录、安全点记录（规范 kind 编号 0..4）、五类逻辑根集合与落地
//! 摘要。真实 `code_rva`、`pc_offset`、`frame_size` 与寄存器掩码由后端在分配后
//! 填充；本模块的掩码一律按零规则断言，不伪造分配结果。
//!
//! 安全点映射以 `effects.rs` 的 `safepoint_kind` 分类为准：
//!
//! - 入口 `StackCheck` → `MorestackEntry(4)`，`slot_count` 为 0，寄存器映射源自
//!   ABI 参数表；
//! - 直接或间接 Managed 调用点（含 `Allocation` 种类）→ `CallReturn(0)`，覆盖传出
//!   受管或栈参数字；按值聚合副本只展开本帧副本槽上已有 provenance 的根字，位字不登记，
//!   sret 排除；
//! - `poll_free_leaf` 调用点与 `ForeignLeaf` 无记录；
//! - `Suspend`（切换、park、yield、channel、Join、阻塞平台调用、无 default 的
//!   select）→ `SuspendResume(2)`，全零掩码；
//! - 有 default 的非挂起 select → `CallReturn(0)`；
//! - `ForeignBridge` 与 `DirtyCpuBridge` → `ForeignBridge(3)`（dirty 置 bit3），
//!   全零掩码；
//! - `SafepointPoll` → `PollResume(1)`，全零掩码；
//! - 纯分配操作无独立记录，只进入函数级 `alloc_sites` 计数，供后端核对
//!   `entry_stack_check` 与调用点记录；**裸**屏障（`GcWriteBarrier` /
//!   `SharedFieldBarrier`，无 permit）在 lowering 里落成 runtime 调用，slow path 会
//!   shade，因此**必须**留下 `CallReturn(0)` 记录，同时仍然计数进 `barrier_sites`；
//!   带 permit 的预留屏障由 `BarrierReserve` 额度保证不进入 slow path、且只出现在
//!   no-safepoint region 内，与不产出指令的 `BarrierReserve` 标记一样只计数；
//! - `ResolveSharedHandle` 与 `ForwardSharedHandle` 调用 → `CallReturn(0)`；
//!   `DecodeCompressedRef` 为纯解码，无记录。

use super::body::{
    Body, CallTarget, Provenance, RuntimeCall, SafepointKind, Type, ValueId, id, range,
};
use super::liveness::{LiveSet, LiveSlots, LiveValues};
use super::pass::graph::Graph;
use super::{invalid, verify};
use crate::gir::body::CallKind;
use crate::hir;
use serde::{Deserialize, Serialize};

/// 逻辑栈图世界的 schema 版本；推导规则变化必须递增。
///
/// 4：裸屏障（无 permit）的 runtime 调用成为强制 `CallReturn` 记录（v3 只计数、不产记录），
/// 预留屏障仍只计数。
/// 5：`CallReturn` 额外登记本帧在该点仍活跃的槽根字——被调方执行期间调用方帧仍按该 map
/// 扫描，借出地址的槽（`&value`）没有活跃值、只有活跃地址，槽根表是它唯一的登记来源。
/// 6：分配 op（`GcAlloc`/`RegionAlloc`/`PromoteManaged`）的返回 PC 成为强制 `CallReturn`
/// 记录——同一站点发射的 slow call 可以启动回收，必须能在该返回 PC 上按本帧 map 扫根。
/// 7：根枚举改为 SSA 逆向活跃（`LiveValues`）：跨点存活但并非本指令操作数、也不在 LIR
/// 栈槽的受管值同样登记 `Value` 根——分配器把它们强制落 spill slot，而槽的分类只能来自这里。
/// 8：普通和 dirty bridge 同时登记 caller 参数包的地址车道。
/// 9：共享访问 begin/end 建立 CallReturn，并登记 handle 实参。
pub const STACKMAP_SCHEMA: u32 = 9;

/// 规范 safepoint kind 编号：与栈图契约的 kind 数值一一对应。
pub const KIND_CALL_RETURN: u8 = 0;
pub const KIND_POLL_RESUME: u8 = 1;
pub const KIND_SUSPEND_RESUME: u8 = 2;
pub const KIND_FOREIGN_BRIDGE: u8 = 3;
pub const KIND_MORESTACK_ENTRY: u8 = 4;

/// 逻辑根种类判别值：0=Direct、1=Interior、2=Handle、3=Compressed、4=StackInterior。
///
/// 与 `Provenance::root_kind` 的返回值冻结对应。
pub const ROOT_DIRECT: u32 = 0;
pub const ROOT_INTERIOR: u32 = 1;
pub const ROOT_HANDLE: u32 = 2;
pub const ROOT_COMPRESSED: u32 = 3;
pub const ROOT_STACK_INTERIOR: u32 = 4;

/// 栈图记录允许越过的最大槽字节；超过该上界的聚合已经走间接 ABI，不进入出区记录。
const MAX_ROOT_OFFSET: u64 = 1 << 20;

/// 一个逻辑根的稳定身份。
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum LogicalRoot {
    /// 栈槽根：slot 编号与槽内 8 字节对齐偏移。
    Slot { slot: u32, offset: u64 },
    /// 值根：实例键、值编号与来源种类。
    Value { instance: [u8; 32], value: u32 },
    /// ABI 参数根：参数序号（`MorestackEntry` 的寄存器映射来源）。
    Argument { index: u32 },
}

/// 按种类分组的逻辑根集合；五类互斥。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogicalRoots {
    pub direct: Vec<LogicalRoot>,
    pub interior: Vec<LogicalRoot>,
    pub handle: Vec<LogicalRoot>,
    pub compressed: Vec<LogicalRoot>,
    pub stack: Vec<LogicalRoot>,
}

impl LogicalRoots {
    fn push(&mut self, kind: u32, root: LogicalRoot) {
        match kind {
            ROOT_DIRECT => self.direct.push(root),
            ROOT_INTERIOR => self.interior.push(root),
            ROOT_HANDLE => self.handle.push(root),
            ROOT_COMPRESSED => self.compressed.push(root),
            ROOT_STACK_INTERIOR => self.stack.push(root),
            _ => unreachable!("逻辑根种类已冻结"),
        }
    }

    fn sort(&mut self) {
        self.direct.sort();
        self.direct.dedup();
        self.interior.sort();
        self.interior.dedup();
        self.handle.sort();
        self.handle.dedup();
        self.compressed.sort();
        self.compressed.dedup();
        self.stack.sort();
        self.stack.dedup();
    }

    /// 返回五类根的字数合计。
    pub fn words(&self) -> u32 {
        u32::try_from(
            self.direct
                .len()
                .saturating_add(self.interior.len())
                .saturating_add(self.handle.len())
                .saturating_add(self.compressed.len())
                .saturating_add(self.stack.len()),
        )
        .expect("根数量适配 u32")
    }
}

/// 一个逻辑安全点记录。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogicalSafepoint {
    /// 规范 kind 编号 0..4。
    pub kind: u8,
    /// 规范 flags：bit0 允许栈复制，bit1 允许 GC 扫描，bit2 掩码有效，
    /// bit3 为 dirty bridge（只能与 kind 3 同时出现）。
    pub flags: u8,
    /// 是否为 dirty bridge。
    pub dirty: bool,
    /// body 内的指令位置（确定性排序用，不进入契约编码）。
    pub position: u32,
    /// 安全点所在块；与机器站点的 `block` 对齐，不进入契约编码。
    pub block: u32,
    /// 安全点所在指令；终结符使用块指令范围的终点，不进入契约编码。
    pub instruction: u32,
    pub roots: LogicalRoots,
}

/// 一个逻辑函数记录。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogicalFunction {
    pub instance: [u8; 32],
    pub name: String,
    /// 入口是否保留 `StackCheck`。
    pub entry_stack_check: bool,
    /// 是否存在需要慢速路径的分配操作。
    pub has_alloc_slow: bool,
    /// 是否存在 unwind 边（落地摘要非空的必要条件）。
    pub has_landing: bool,
    /// 纯分配操作站点的数量（无独立记录，供后端核对）。
    pub alloc_sites: u32,
    /// 屏障操作站点的数量（无独立记录，供后端核对）。
    pub barrier_sites: u32,
    /// 该函数的安全点在全局表中的起始下标与数量。
    pub safepoint_start: u32,
    pub safepoint_count: u32,
}

/// LIR 逻辑栈图世界：按实例键排序的函数与按（函数序、站点序）排序的安全点。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogicalStackMap {
    pub schema: u32,
    pub functions: Vec<LogicalFunction>,
    pub safepoints: Vec<LogicalSafepoint>,
    /// 全局去重后的 map 记录数（按规范字节字典序）。
    pub map_count: u32,
    pub fingerprint: [u8; 32],
}

impl LogicalStackMap {
    /// 返回规范编码；指纹字段不参与编码。
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&self.schema.to_le_bytes());
        bytes.extend_from_slice(&(self.functions.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(self.safepoints.len() as u32).to_le_bytes());
        for function in &self.functions {
            bytes.extend_from_slice(&function.instance);
            bytes.extend_from_slice(function.name.as_bytes());
            bytes.push(0);
            bytes.push(u8::from(function.entry_stack_check));
            bytes.push(u8::from(function.has_alloc_slow));
            bytes.push(u8::from(function.has_landing));
            bytes.extend_from_slice(&function.alloc_sites.to_le_bytes());
            bytes.extend_from_slice(&function.barrier_sites.to_le_bytes());
            bytes.extend_from_slice(&function.safepoint_start.to_le_bytes());
            bytes.extend_from_slice(&function.safepoint_count.to_le_bytes());
        }
        for safepoint in &self.safepoints {
            bytes.push(safepoint.kind);
            bytes.push(safepoint.flags);
            bytes.push(u8::from(safepoint.dirty));
            encode_roots(&mut bytes, &safepoint.roots.direct);
            encode_roots(&mut bytes, &safepoint.roots.interior);
            encode_roots(&mut bytes, &safepoint.roots.handle);
            encode_roots(&mut bytes, &safepoint.roots.compressed);
            encode_roots(&mut bytes, &safepoint.roots.stack);
        }
        bytes.extend_from_slice(&self.map_count.to_le_bytes());
        bytes
    }

    pub fn fingerprint_of(&self) -> [u8; 32] {
        let mut hash = blake3::Hasher::new_derive_key("gugu-lir-stackmap-v1");
        hash.update(&self.schema.to_le_bytes());
        hash.update(&(self.functions.len() as u32).to_le_bytes());
        hash.update(&(self.safepoints.len() as u32).to_le_bytes());
        for function in &self.functions {
            hash.update(&function.instance);
            hash.update(function.name.as_bytes());
            hash.update(&[
                0,
                u8::from(function.entry_stack_check),
                u8::from(function.has_alloc_slow),
                u8::from(function.has_landing),
            ]);
            hash.update(&function.alloc_sites.to_le_bytes());
            hash.update(&function.barrier_sites.to_le_bytes());
            hash.update(&function.safepoint_start.to_le_bytes());
            hash.update(&function.safepoint_count.to_le_bytes());
        }
        for safepoint in &self.safepoints {
            hash.update(&[safepoint.kind, safepoint.flags, u8::from(safepoint.dirty)]);
            hash_roots(&mut hash, &safepoint.roots.direct);
            hash_roots(&mut hash, &safepoint.roots.interior);
            hash_roots(&mut hash, &safepoint.roots.handle);
            hash_roots(&mut hash, &safepoint.roots.compressed);
            hash_roots(&mut hash, &safepoint.roots.stack);
        }
        hash.update(&self.map_count.to_le_bytes());
        *hash.finalize().as_bytes()
    }
}

fn hash_roots(hash: &mut blake3::Hasher, roots: &[LogicalRoot]) {
    hash.update(&(roots.len() as u32).to_le_bytes());
    for root in roots {
        match root {
            LogicalRoot::Slot { slot, offset } => {
                hash.update(&[0]);
                hash.update(&slot.to_le_bytes());
                hash.update(&offset.to_le_bytes());
            }
            LogicalRoot::Value { instance, value } => {
                hash.update(&[1]);
                hash.update(instance);
                hash.update(&value.to_le_bytes());
            }
            LogicalRoot::Argument { index } => {
                hash.update(&[2]);
                hash.update(&index.to_le_bytes());
            }
        }
    }
}

fn encode_safepoint(output: &mut Vec<u8>, safepoint: &LogicalSafepoint) {
    output.push(safepoint.kind);
    output.push(safepoint.flags);
    output.push(u8::from(safepoint.dirty));
    encode_roots(output, &safepoint.roots.direct);
    encode_roots(output, &safepoint.roots.interior);
    encode_roots(output, &safepoint.roots.handle);
    encode_roots(output, &safepoint.roots.compressed);
    encode_roots(output, &safepoint.roots.stack);
}

fn encode_roots(output: &mut Vec<u8>, roots: &[LogicalRoot]) {
    output.extend_from_slice(&(roots.len() as u32).to_le_bytes());
    for root in roots {
        match root {
            LogicalRoot::Slot { slot, offset } => {
                output.push(0);
                output.extend_from_slice(&slot.to_le_bytes());
                output.extend_from_slice(&offset.to_le_bytes());
            }
            LogicalRoot::Value { instance, value } => {
                output.push(1);
                output.extend_from_slice(instance);
                output.extend_from_slice(&value.to_le_bytes());
            }
            LogicalRoot::Argument { index } => {
                output.push(2);
                output.extend_from_slice(&index.to_le_bytes());
            }
        }
    }
}

/// 从优化后的 body 推导逻辑栈图；失败进入 `E0057`。
pub fn derive(bodies: &[Body], module: &hir::Module) -> Result<LogicalStackMap, crate::Diagnostic> {
    let mut ordered: Vec<&Body> = bodies.iter().collect();
    ordered.sort_by_key(|body| body.instance);
    let mut functions = Vec::with_capacity(ordered.len());
    let mut safepoints = Vec::new();
    for body in ordered {
        verify::verify_structure(body, module).map_err(|_| invalid("栈图推导要求合法 LIR"))?;
        let mut function = LogicalFunction {
            instance: body.instance,
            name: body.name.clone(),
            entry_stack_check: body.poll_summary.entry_stack_check,
            has_alloc_slow: false,
            has_landing: body.edges.iter().any(|edge| edge.unwind),
            alloc_sites: 0,
            barrier_sites: 0,
            safepoint_start: safepoints.len() as u32,
            safepoint_count: 0,
        };
        let mut derived = derive_body(body, &mut function)?;
        function.safepoint_count = derived.len() as u32;
        // 同一函数内按位置严格递增。
        derived.sort_by_key(|safepoint: &LogicalSafepoint| safepoint.position);
        safepoints.extend(derived);
        functions.push(function);
    }
    let mut world = LogicalStackMap {
        schema: STACKMAP_SCHEMA,
        functions,
        safepoints,
        map_count: 0,
        fingerprint: [0; 32],
    };
    world.map_count = dedup_count(&world.safepoints);
    world.fingerprint = world.fingerprint_of();
    verify_world_structure(&world)?;
    Ok(world)
}

/// 单体栈图需求的不可变缓存片段：所有字段均纯函数于 `&Body`，可跨热编译直接复用。
pub(crate) struct BodyStackMapDemand {
    pub(crate) alloc_sites: u32,
    pub(crate) barrier_sites: u32,
    pub(crate) has_landing: bool,
    pub(crate) safepoints: u32,
    pub(crate) call_return: u32,
    pub(crate) poll_resume: u32,
    pub(crate) suspend_resume: u32,
    pub(crate) foreign_bridge: u32,
    pub(crate) morestack_entry: u32,
    pub(crate) root_words: u32,
    pub(crate) compressed_root_slots: usize,
    pub(crate) decode_sites: u32,
    pub(crate) distinct_encoded: Box<[Box<[u8]>]>,
}

/// 推导单个已校验 body 的栈图与解码点需求摘要，供内建安装槽跨编译缓存。
pub(crate) fn derive_body_demand(body: &Body) -> Result<BodyStackMapDemand, crate::Diagnostic> {
    use std::collections::HashSet;
    let decode_sites = body
        .instructions
        .iter()
        .filter(|instruction| matches!(instruction.op, super::body::Op::DecodeCompressedRef))
        .count() as u32;
    let mut function = LogicalFunction {
        instance: body.instance,
        name: String::new(),
        entry_stack_check: body.poll_summary.entry_stack_check,
        has_alloc_slow: false,
        has_landing: body.edges.iter().any(|edge| edge.unwind),
        alloc_sites: 0,
        barrier_sites: 0,
        safepoint_start: 0,
        safepoint_count: 0,
    };
    let derived = derive_body(body, &mut function)?;
    let mut call_return = 0u32;
    let mut poll_resume = 0u32;
    let mut suspend_resume = 0u32;
    let mut foreign_bridge = 0u32;
    let mut morestack_entry = 0u32;
    let mut root_words = 0u32;
    let mut compressed_root_slots = 0usize;
    let mut distinct: HashSet<Box<[u8]>> = HashSet::new();
    let mut encoded = Vec::with_capacity(64);
    let mut seen_roots: Vec<LogicalRoot> = Vec::new();
    for safepoint in &derived {
        verify_safepoint_owned(safepoint, &mut seen_roots)?;
        match safepoint.kind {
            KIND_CALL_RETURN => call_return += 1,
            KIND_POLL_RESUME => poll_resume += 1,
            KIND_SUSPEND_RESUME => suspend_resume += 1,
            KIND_FOREIGN_BRIDGE => foreign_bridge += 1,
            KIND_MORESTACK_ENTRY => morestack_entry += 1,
            _ => {}
        }
        root_words += safepoint.roots.words();
        compressed_root_slots += safepoint.roots.compressed.len();
        encoded.clear();
        encode_safepoint(&mut encoded, safepoint);
        if !distinct.contains(encoded.as_slice()) {
            distinct.insert(encoded.as_slice().into());
        }
    }
    Ok(BodyStackMapDemand {
        alloc_sites: function.alloc_sites,
        barrier_sites: function.barrier_sites,
        has_landing: function.has_landing,
        safepoints: derived.len() as u32,
        call_return,
        poll_resume,
        suspend_resume,
        foreign_bridge,
        morestack_entry,
        root_words,
        compressed_root_slots,
        decode_sites,
        distinct_encoded: distinct.into_iter().collect::<Vec<_>>().into_boxed_slice(),
    })
}

/// 仅推导栈图需求、压缩根槽数与解码点数，避免在 raw-model 阶段物化整张 `LogicalStackMap` 与指纹。
///
/// `preverified` 为真表示调用方已按同一 `hir::Module` 对 `bodies` 完成全量 `verify::verify`
/// 且已按实例键严格升序，不再重复逐函数结构校验；对未修改的内建安装 body 复用不可变槽缓存的
/// [`BodyStackMapDemand`]，仍完整执行全局去重与未缓存 body 的契约校验。
pub(crate) fn derive_demands(
    bodies: &[Body],
    module: &hir::Module,
    preverified: bool,
    partition: Option<&crate::installed::LirPartitionSlots>,
    installed_slots: &[Option<usize>],
) -> Result<(crate::runtime::StackMapDemand, u32, u32), crate::Diagnostic> {
    use std::collections::HashSet;
    let mut ordered: Vec<(usize, &Body)> = bodies.iter().enumerate().collect();
    if preverified {
        debug_assert!(
            ordered
                .windows(2)
                .all(|pair| pair[0].1.instance < pair[1].1.instance)
        );
    } else {
        ordered.sort_by_key(|(_, body)| body.instance);
        if !ordered
            .windows(2)
            .all(|pair| pair[0].1.instance < pair[1].1.instance)
        {
            return Err(invalid("逻辑栈图函数没有按实例键排序"));
        }
    }
    let mut demand = crate::runtime::StackMapDemand {
        functions: ordered.len() as u32,
        ..crate::runtime::StackMapDemand::default()
    };
    let mut compressed_root_slots = 0usize;
    let mut decode_sites = 0u32;
    // 只统计不同安全点编码数，不需要有序遍历；复用单块编码缓冲避免重复安全点产生堆分配。
    let mut distinct: HashSet<Box<[u8]>> = HashSet::with_capacity(ordered.len());
    let mut encoded = Vec::with_capacity(128);
    let mut seen_roots: Vec<LogicalRoot> = Vec::new();
    for (body_index, body) in ordered {
        if preverified
            && let Some(cache) = partition
            && let Some(slot_index) = installed_slots.get(body_index).copied().flatten()
            && let Some(cached) = crate::installed::stackmap_demand(cache, slot_index, body)?
        {
            demand.alloc_sites += cached.alloc_sites;
            demand.barrier_sites += cached.barrier_sites;
            demand.functions_with_landing += u32::from(cached.has_landing);
            demand.safepoints += cached.safepoints;
            demand.call_return += cached.call_return;
            demand.poll_resume += cached.poll_resume;
            demand.suspend_resume += cached.suspend_resume;
            demand.foreign_bridge += cached.foreign_bridge;
            demand.morestack_entry += cached.morestack_entry;
            demand.root_words += cached.root_words;
            compressed_root_slots += cached.compressed_root_slots;
            decode_sites += cached.decode_sites;
            for bytes in cached.distinct_encoded.iter() {
                if !distinct.contains(bytes.as_ref()) {
                    distinct.insert(bytes.clone());
                }
            }
            continue;
        }
        if !preverified {
            verify::verify_structure(body, module).map_err(|_| invalid("栈图推导要求合法 LIR"))?;
        }
        for instruction in &body.instructions {
            if matches!(instruction.op, super::body::Op::DecodeCompressedRef) {
                decode_sites += 1;
            }
        }
        let mut function = LogicalFunction {
            instance: body.instance,
            name: String::new(),
            entry_stack_check: body.poll_summary.entry_stack_check,
            has_alloc_slow: false,
            has_landing: body.edges.iter().any(|edge| edge.unwind),
            alloc_sites: 0,
            barrier_sites: 0,
            safepoint_start: 0,
            safepoint_count: 0,
        };
        let derived = derive_body(body, &mut function)?;
        demand.alloc_sites += function.alloc_sites;
        demand.barrier_sites += function.barrier_sites;
        demand.functions_with_landing += u32::from(function.has_landing);
        demand.safepoints += derived.len() as u32;
        for safepoint in &derived {
            verify_safepoint_owned(safepoint, &mut seen_roots)?;
            match safepoint.kind {
                KIND_CALL_RETURN => demand.call_return += 1,
                KIND_POLL_RESUME => demand.poll_resume += 1,
                KIND_SUSPEND_RESUME => demand.suspend_resume += 1,
                KIND_FOREIGN_BRIDGE => demand.foreign_bridge += 1,
                KIND_MORESTACK_ENTRY => demand.morestack_entry += 1,
                _ => {}
            }
            demand.root_words += safepoint.roots.words();
            compressed_root_slots += safepoint.roots.compressed.len();
            encoded.clear();
            encode_safepoint(&mut encoded, safepoint);
            if !distinct.contains(encoded.as_slice()) {
                distinct.insert(encoded.as_slice().into());
            }
        }
    }
    demand.maps = distinct.len() as u32;
    let compressed_root_slots = u32::try_from(compressed_root_slots).expect("压缩根槽数适配 u32");
    Ok((demand, compressed_root_slots, decode_sites))
}

/// 单个 body 的逻辑安全点，带块与指令锚点。
///
/// 调用方已经持有通过结构校验的 LIR；这里不再重复整世界校验。
pub fn anchors(body: &Body) -> Result<Vec<LogicalSafepoint>, crate::Diagnostic> {
    let mut function = LogicalFunction {
        instance: body.instance,
        name: body.name.clone(),
        entry_stack_check: body.poll_summary.entry_stack_check,
        has_alloc_slow: false,
        has_landing: body.edges.iter().any(|edge| edge.unwind),
        alloc_sites: 0,
        barrier_sites: 0,
        safepoint_start: 0,
        safepoint_count: 0,
    };
    let mut derived = derive_body(body, &mut function)?;
    derived.sort_by_key(|safepoint| (safepoint.position, safepoint.instruction));
    Ok(derived)
}

/// 延迟按需构建的单函数栈图分析状态：无非入口安全点的叶函数跳过全部图与活跃性计算；
/// 无槽根或无值根的函数跳过对应活跃性不动点。
struct BodyAnalysis {
    region_members: Vec<bool>,
    live_slots: Option<LiveSlots>,
    live_values: Option<LiveValues>,
    root_slots: Vec<usize>,
    root_value_mask: LiveSet,
}

impl BodyAnalysis {
    fn new(body: &Body) -> Result<Self, crate::Diagnostic> {
        let region_members = region_membership(body);
        let root_slots: Vec<usize> = body
            .stack_slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| (!slot.roots.is_empty()).then_some(index))
            .collect();
        let mut root_value_mask = LiveSet::empty(body.values.len());
        let mut has_root_values = false;
        for (index, value) in body.values.iter().enumerate() {
            if value.kind.ty == Type::Ptr
                && value
                    .kind
                    .provenance
                    .and_then(Provenance::root_kind)
                    .is_some()
            {
                root_value_mask.set(index, true);
                has_root_values = true;
            }
        }
        let (live_slots, live_values) = if root_slots.is_empty() && !has_root_values {
            (None, None)
        } else {
            let graph = Graph::new(body)?;
            let live_slots = (!root_slots.is_empty()).then(|| LiveSlots::new(body, &graph));
            let live_values = has_root_values.then(|| LiveValues::new(body, &graph));
            (live_slots, live_values)
        };
        Ok(Self {
            region_members,
            live_slots,
            live_values,
            root_slots,
            root_value_mask,
        })
    }

    fn slots_at(&self, block: super::body::BlockId, position: u32) -> Option<LiveSet> {
        self.live_slots
            .as_ref()
            .map(|live| live.at(block, position))
    }

    fn values_after(&self, block: super::body::BlockId, position: u32) -> Option<LiveSet> {
        self.live_values
            .as_ref()
            .map(|values| values.after(block, position))
    }
}

fn derive_body(
    body: &Body,
    function: &mut LogicalFunction,
) -> Result<Vec<LogicalSafepoint>, crate::Diagnostic> {
    let mut safepoints = Vec::new();
    // 入口 `StackCheck` → `MorestackEntry`：寄存器映射源自 ABI 参数表。
    for index in range(&body.blocks[body.entry.index()].instructions) {
        if matches!(body.instructions[index].op, super::body::Op::StackCheck) {
            let mut roots = LogicalRoots::default();
            for (position, parameter) in body.signature.parameters.iter().enumerate() {
                if let Some(kind) = parameter.provenance.and_then(Provenance::root_kind) {
                    roots.push(
                        kind,
                        LogicalRoot::Argument {
                            index: position as u32,
                        },
                    );
                }
            }
            roots.sort();
            safepoints.push(LogicalSafepoint {
                kind: KIND_MORESTACK_ENTRY,
                // 入口检查覆盖 poll 与增长：允许扫描，frame 尚未建立故不允许复制。
                flags: 0b010,
                dirty: false,
                position: position_of(body, body.entry, Some(super::body::InstId(id(index)))),
                block: body.entry.0,
                instruction: id(index),
                roots,
            });
            break;
        }
    }
    if body.poll_summary.entry_stack_check && safepoints.is_empty() {
        return Err(invalid("入口 StackCheck 摘要与实际指令不一致"));
    }
    if !body.poll_summary.entry_stack_check
        && safepoints
            .iter()
            .any(|safepoint| safepoint.kind == KIND_MORESTACK_ENTRY)
    {
        return Err(invalid("poll-free 叶函数不得保留 MorestackEntry"));
    }
    let mut analysis: Option<BodyAnalysis> = None;
    for (block_index, block) in body.blocks.iter().enumerate() {
        let block_id = super::body::BlockId(id(block_index));
        for index in range(&block.instructions) {
            let instruction = &body.instructions[index];
            let Some(point) = instruction.safepoint else {
                continue;
            };
            let mut kind = body.safepoints[point.index()].kind;
            // 纯分配与屏障只计数。调用上的 Allocation 仍要 CallReturn：被调函数可能在建帧前进入 morestack。
            if matches!(kind, SafepointKind::Allocation | SafepointKind::Barrier) {
                if matches!(kind, SafepointKind::Allocation) {
                    function.has_alloc_slow = true;
                    function.alloc_sites += 1;
                } else {
                    function.barrier_sites += 1;
                }
                let leaf = match &instruction.op {
                    super::body::Op::Call(call) | super::body::Op::ForeignCall(call) => {
                        call.poll_free_leaf || matches!(call.kind, CallKind::ForeignLeaf { .. })
                    }
                    op => !barrier_slow_path(op) && !allocation_slow_path(op),
                };
                if leaf {
                    continue;
                }
                kind = SafepointKind::CallReturn;
            }
            if matches!(kind, SafepointKind::StackCheck) {
                continue;
            }
            let analysis = match analysis.as_ref() {
                Some(ready) => ready,
                None => analysis.insert(BodyAnalysis::new(body)?),
            };
            let Some(mapped) = map_instruction(body, block_id, index, kind, analysis)? else {
                continue;
            };
            safepoints.push(mapped);
        }
        if let super::body::Terminator::Invoke {
            call,
            safepoint,
            arguments,
            ..
        } = &block.terminator
        {
            let Some(point) = safepoint else {
                // 叶调用没有安全点记录；unwind 边仍由落地链单独登记。
                if call.poll_free_leaf || matches!(call.kind, CallKind::ForeignLeaf { .. }) {
                    continue;
                }
                return Err(invalid("可能 unwind 的调用缺少安全点记录"));
            };
            let mut kind = body.safepoints[point.index()].kind;
            if matches!(kind, SafepointKind::Allocation | SafepointKind::Barrier) {
                if matches!(kind, SafepointKind::Allocation) {
                    function.has_alloc_slow = true;
                    function.alloc_sites += 1;
                } else {
                    function.barrier_sites += 1;
                }
                if kind != SafepointKind::Allocation {
                    continue;
                }
                kind = SafepointKind::CallReturn;
            }
            if call.poll_free_leaf || matches!(call.kind, CallKind::ForeignLeaf { .. }) {
                continue;
            }
            let analysis = match analysis.as_ref() {
                Some(ready) => ready,
                None => analysis.insert(BodyAnalysis::new(body)?),
            };
            let args = &body.operands[range(arguments)];
            let Some(mapped) = map_invoke(body, block_id, call, kind, args, analysis)? else {
                continue;
            };
            safepoints.push(mapped);
        }
    }
    Ok(safepoints)
}

/// 屏障 op 是否可能进入 slow path（因此返回 PC 必须是强制安全点）。
///
/// 裸屏障没有 permit：额度不足时 slow path 会 shade，返回 PC 必须能找到根。带 permit 的
/// `*Reserved` 变体由 `BarrierReserve` 预留的额度保证不进入 slow path，并且只出现在
/// no-safepoint region 内，因此不留记录；不产出指令的 `BarrierReserve` 标记同上。
fn barrier_slow_path(op: &super::body::Op) -> bool {
    matches!(
        op,
        super::body::Op::GcWriteBarrier { .. } | super::body::Op::SharedFieldBarrier { .. }
    )
}

/// 分配 op 的慢路径是否可能启动回收。
///
/// bump 快路径本身不回收，但同一站点发射的 slow call 会：额度不足时分配器可以启动一次
/// 回收，并在该返回 PC 上按本帧的 map 扫描根。因此分配的返回 PC 同样是强制安全点
/// （计划第 2.4 条），与裸屏障同理。
fn allocation_slow_path(op: &super::body::Op) -> bool {
    matches!(
        op,
        super::body::Op::GcAlloc { .. }
            | super::body::Op::RegionAlloc { .. }
            | super::body::Op::PromoteManaged { .. }
    )
}

/// 把一条指令级安全点映射为逻辑记录；返回 `None` 表示该点无记录。
fn map_instruction(
    body: &Body,
    block: super::body::BlockId,
    index: usize,
    kind: SafepointKind,
    analysis: &BodyAnalysis,
) -> Result<Option<LogicalSafepoint>, crate::Diagnostic> {
    let instruction = &body.instructions[index];
    let after = analysis.values_after(block, local_position(body, block, index));
    match kind {
        SafepointKind::StackCheck => Ok(None),
        SafepointKind::Poll => {
            if analysis.region_members.get(index).copied().unwrap_or(false) {
                return Err(invalid("NoSafepointRegion 内不得存在 poll 记录"));
            }
            let mut safepoint = LogicalSafepoint {
                kind: KIND_POLL_RESUME,
                flags: 0b011,
                dirty: false,
                position: position_of(body, block, Some(super::body::InstId(id(index)))),
                block: block.0,
                instruction: id(index),
                roots: collect_live(body, block, index, analysis, after.as_ref())?,
            };
            safepoint.roots.sort();
            Ok(Some(safepoint))
        }
        SafepointKind::Suspend => {
            let mut safepoint = LogicalSafepoint {
                kind: KIND_SUSPEND_RESUME,
                flags: 0b011,
                dirty: false,
                position: position_of(body, block, Some(super::body::InstId(id(index)))),
                block: block.0,
                instruction: id(index),
                roots: collect_live(body, block, index, analysis, after.as_ref())?,
            };
            safepoint.roots.sort();
            Ok(Some(safepoint))
        }
        SafepointKind::Select => {
            // 无 default 的 select 经挂起路径提交；有 default 的为普通调用返回点。
            let suspending = matches!(
                &instruction.op,
                super::body::Op::Call(call) | super::body::Op::ForeignCall(call)
                    if matches!(
                        call.target,
                        CallTarget::Runtime(RuntimeCall::SelectCommit { has_default: false, .. })
                    )
            );
            let mut safepoint = LogicalSafepoint {
                kind: if suspending {
                    KIND_SUSPEND_RESUME
                } else {
                    KIND_CALL_RETURN
                },
                flags: 0b011,
                dirty: false,
                position: position_of(body, block, Some(super::body::InstId(id(index)))),
                block: block.0,
                instruction: id(index),
                roots: collect_live(body, block, index, analysis, after.as_ref())?,
            };
            safepoint.roots.sort();
            Ok(Some(safepoint))
        }
        SafepointKind::CallReturn => {
            let roots = match &instruction.op {
                super::body::Op::Call(_) | super::body::Op::ForeignCall(_) => {
                    collect_call(body, block, index, analysis, after.as_ref())?
                }
                super::body::Op::SharedAccessBegin { .. }
                | super::body::Op::SharedAccessEnd { .. } => {
                    let mut roots = collect_live(body, block, index, analysis, after.as_ref())?;
                    collect_operands(body, index, &mut roots)?;
                    roots
                }
                super::body::Op::PlatformCall(_)
                | super::body::Op::RuntimeMachineCall(_)
                | super::body::Op::ResolveSharedHandle
                | super::body::Op::ForwardSharedHandle => {
                    collect_live(body, block, index, analysis, after.as_ref())?
                }
                op if barrier_slow_path(op) || allocation_slow_path(op) => {
                    collect_live(body, block, index, analysis, after.as_ref())?
                }
                _ => return Err(invalid("CallReturn 记录缺少调用操作")),
            };
            let mut safepoint = LogicalSafepoint {
                kind: KIND_CALL_RETURN,
                flags: 0b011,
                dirty: false,
                position: position_of(body, block, Some(super::body::InstId(id(index)))),
                block: block.0,
                instruction: id(index),
                roots,
            };
            safepoint.roots.sort();
            Ok(Some(safepoint))
        }
        SafepointKind::ForeignBridge | SafepointKind::DirtyCpuBridge => {
            let mut roots = collect_call(body, block, index, analysis, after.as_ref())?;
            collect_operands(body, index, &mut roots)?;
            let mut safepoint = LogicalSafepoint {
                kind: KIND_FOREIGN_BRIDGE,
                flags: 0b011,
                dirty: matches!(kind, SafepointKind::DirtyCpuBridge),
                position: position_of(body, block, Some(super::body::InstId(id(index)))),
                block: block.0,
                instruction: id(index),
                roots,
            };
            if safepoint.dirty {
                safepoint.flags |= 0b1000;
            }
            safepoint.roots.sort();
            Ok(Some(safepoint))
        }
        SafepointKind::Allocation | SafepointKind::Barrier => unreachable!("调用方已过滤"),
    }
}

fn map_invoke(
    body: &Body,
    block: super::body::BlockId,
    call: &super::body::Call,
    kind: SafepointKind,
    arguments: &[ValueId],
    analysis: &BodyAnalysis,
) -> Result<Option<LogicalSafepoint>, crate::Diagnostic> {
    // `poll_free_leaf` 与 `ForeignLeaf` 不建立记录。
    if call.poll_free_leaf || matches!(call.kind, CallKind::ForeignLeaf { .. }) {
        return Ok(None);
    }
    let instructions = &body.blocks[block.index()].instructions;
    let local_end = instructions.end - instructions.start;
    let (kind_number, flags, dirty) = match kind {
        SafepointKind::CallReturn | SafepointKind::Allocation => (KIND_CALL_RETURN, 0b011, false),
        SafepointKind::Suspend | SafepointKind::Select => (KIND_SUSPEND_RESUME, 0b011, false),
        SafepointKind::ForeignBridge => (KIND_FOREIGN_BRIDGE, 0b011, false),
        SafepointKind::DirtyCpuBridge => (KIND_FOREIGN_BRIDGE, 0b1011, true),
        SafepointKind::Poll => (KIND_POLL_RESUME, 0b011, false),
        SafepointKind::StackCheck | SafepointKind::Barrier => {
            return Err(invalid("终结符安全点种类非法"));
        }
    };
    let alive = analysis.slots_at(block, local_end);
    let after = analysis.values_after(block, local_end);
    let mut safepoint = LogicalSafepoint {
        kind: kind_number,
        flags,
        dirty,
        position: position_of(body, block, None),
        block: block.0,
        instruction: body.blocks[block.index()].instructions.end,
        roots: collect_invoke(
            body,
            call,
            arguments,
            analysis,
            alive.as_ref(),
            after.as_ref(),
        )?,
    };
    safepoint.roots.sort();
    Ok(Some(safepoint))
}

/// 块内相对位置：与 `LiveSlots` 事件、`LiveValues` 使用事件共用同一坐标。
fn local_position(body: &Body, block: super::body::BlockId, index: usize) -> u32 {
    id(index) - body.blocks[block.index()].instructions.start
}

/// 收集挂起与 poll 点的跨点活跃根：栈槽根表、指令操作数值根与跨点活跃值根三类来源。
///
/// 跨挂起点活跃的用户受管或栈指针在 lowering 时已物化到栈槽；槽根表是其权威
/// 登记。值根覆盖指令操作数与跨点存活但本指令并不使用的受管值：分配器把跨调用、
/// 分配、挂起与 bridge 点位的受管指针强制落 spill slot，而槽的分类只能由值根提供。
fn collect_live(
    body: &Body,
    block: super::body::BlockId,
    index: usize,
    analysis: &BodyAnalysis,
    after: Option<&LiveSet>,
) -> Result<LogicalRoots, crate::Diagnostic> {
    let mut roots = LogicalRoots::default();
    let alive = analysis.slots_at(block, local_position(body, block, index));
    push_live_slot_roots(body, alive.as_ref(), &analysis.root_slots, &mut roots)?;
    collect_operands(body, index, &mut roots)?;
    push_live_value_roots(body, after, &analysis.root_value_mask, &mut roots);
    Ok(roots)
}

/// 登记该点仍活跃的槽根字。
///
/// 调用点同样需要这份登记：被调方执行期间调用方帧仍在栈上、仍会被收集器按调用返回 PC 的
/// map 扫描，而借出地址的槽（`&value`）在调用点没有对应的活跃值，只有槽根表能覆盖它。
/// 尚未写入的根字由逐根初始化字节在下游门控，登记本身不会引入假根。
fn push_live_slot_roots(
    body: &Body,
    alive: Option<&LiveSet>,
    root_slots: &[usize],
    roots: &mut LogicalRoots,
) -> Result<(), crate::Diagnostic> {
    let Some(alive) = alive else {
        return Ok(());
    };
    for &slot_index in root_slots {
        // 只登记该点仍活跃的槽：死槽里的指针不是根，登记它会让对象被无谓保留。
        if !alive.is_live(slot_index) {
            continue;
        }
        let slot = &body.stack_slots[slot_index];
        for (offset, provenance) in &slot.roots {
            let Some(kind) = provenance.root_kind() else {
                continue;
            };
            if offset.checked_add(8).is_none_or(|end| end > slot.bytes) {
                return Err(invalid("栈槽根偏移越过槽布局"));
            }
            if !offset.is_multiple_of(8) {
                return Err(invalid("栈槽根偏移未对齐到机器字"));
            }
            roots.push(
                kind,
                LogicalRoot::Slot {
                    slot: slot_index as u32,
                    offset: *offset,
                },
            );
        }
    }
    Ok(())
}

/// 收集调用点的传出根：调用实参中的受管或栈指针字与按值聚合副本展开。
///
/// sret 目标中的未初始化字节不是根；bridge 参数包里的目标地址仍须随栈迁移更新。
fn collect_call(
    body: &Body,
    block: super::body::BlockId,
    index: usize,
    analysis: &BodyAnalysis,
    after: Option<&LiveSet>,
) -> Result<LogicalRoots, crate::Diagnostic> {
    let instruction = &body.instructions[index];
    let (super::body::Op::Call(call) | super::body::Op::ForeignCall(call)) = &instruction.op else {
        return Err(invalid("CallReturn 记录缺少调用操作"));
    };
    if call.poll_free_leaf || matches!(call.kind, CallKind::ForeignLeaf { .. }) {
        return Err(invalid("叶调用不得建立调用返回记录"));
    }
    let arguments = &body.operands[range(&body.instructions[index].arguments)];
    let alive = analysis.slots_at(block, local_position(body, block, index));
    collect_invoke(body, call, arguments, analysis, alive.as_ref(), after)
}

/// 收集终结符或指令调用的传出根。
fn collect_invoke(
    body: &Body,
    call: &super::body::Call,
    arguments: &[ValueId],
    analysis: &BodyAnalysis,
    alive: Option<&LiveSet>,
    after: Option<&LiveSet>,
) -> Result<LogicalRoots, crate::Diagnostic> {
    let mut roots = LogicalRoots::default();
    let sret_parameter = call.sret.map(|(index, _, _)| index);
    // 调用实参的权威来源是 `Call.parameters` 的机器类型：逐个按来源种类登记。
    for (position, parameter) in call.parameters.iter().enumerate() {
        if Some(position as u32) == sret_parameter
            && !matches!(
                call.kind,
                CallKind::ForeignBridge | CallKind::ForeignBridgeDirtyCpu
            )
        {
            continue;
        }
        let Some(kind) = parameter.provenance.and_then(Provenance::root_kind) else {
            continue;
        };
        roots.push(
            kind,
            LogicalRoot::Argument {
                index: position as u32,
            },
        );
    }
    // 调用返回期间调用方帧仍会被扫描：调用点的 map 必须包含本帧活跃的槽根字，
    // 否则借出地址的槽（没有活跃值、只有活跃地址）在被调方执行期间完全没有根覆盖。
    push_live_slot_roots(body, alive, &analysis.root_slots, &mut roots)?;
    // 跨调用仍存活的受管值同样必须在场：被调方可能分配并触发回收。
    push_live_value_roots(body, after, &analysis.root_value_mask, &mut roots);
    // 按值聚合副本只展开本帧栈槽上已有 provenance 的根字。位字不是根。
    for (parameter, _, bytes) in &call.by_value {
        if Some(*parameter) == sret_parameter {
            continue;
        }
        if *bytes == 0 || *bytes > MAX_ROOT_OFFSET {
            return Err(invalid("按值聚合副本字节数越界"));
        }
        push_copy_roots(body, arguments, *parameter, *bytes, alive, &mut roots)?;
    }
    Ok(roots)
}

/// 把按值副本槽里、落在副本字节范围内的 provenance 根登记到调用点。
///
/// 地址不属于本帧栈槽时，字根由持有副本的外层帧登记，这里不伪造直接根。
fn push_copy_roots(
    body: &Body,
    arguments: &[ValueId],
    parameter: u32,
    bytes: u64,
    alive: Option<&LiveSet>,
    roots: &mut LogicalRoots,
) -> Result<(), crate::Diagnostic> {
    let Some(address) = arguments.get(parameter as usize).copied() else {
        return Err(invalid("按值聚合副本缺少地址"));
    };
    let Some(slot) = copy_slot(body, address) else {
        return Ok(());
    };
    let Some(alive) = alive else {
        return Ok(());
    };
    // 副本槽已死时其中的字不是根：副本的作用域结束后收集器不必再更新它。
    if !alive.is_live(slot as usize) {
        return Ok(());
    }
    let data = body
        .stack_slots
        .get(slot as usize)
        .ok_or_else(|| invalid("按值聚合副本槽越界"))?;
    for (offset, provenance) in &data.roots {
        if *offset >= bytes || offset.checked_add(8).is_none_or(|end| end > bytes) {
            continue;
        }
        if !offset.is_multiple_of(8) {
            return Err(invalid("栈槽根偏移未对齐到机器字"));
        }
        let Some(kind) = provenance.root_kind() else {
            continue;
        };
        roots.push(
            kind,
            LogicalRoot::Slot {
                slot,
                offset: *offset,
            },
        );
    }
    Ok(())
}

fn copy_slot(body: &Body, value: ValueId) -> Option<u32> {
    let mut current = value;
    for _ in 0..8 {
        match body.values.get(current.index())?.origin {
            super::body::Origin::Stack(slot) => return Some(slot.0),
            super::body::Origin::Derived(inner) => current = inner,
            _ => return None,
        }
    }
    None
}

fn collect_operands(
    body: &Body,
    index: usize,
    roots: &mut LogicalRoots,
) -> Result<(), crate::Diagnostic> {
    let instruction = &body.instructions[index];
    for value in body.args(&instruction.arguments) {
        push_value(body, *value, roots)?;
    }
    Ok(())
}

/// 登记跨点存活但本指令不使用的受管指针值根。
///
/// 这类值在物理层的落点由分配器决定：跨调用、分配、挂起与 bridge 点位的受管指针必须
/// 落 spill slot，而该槽是否被扫描只能来自这里登记的逻辑值根（`place_roots` 逐根解析
/// 出它在该点的物理位置）。只登记跨点**之后**仍活跃的值：安全点执行期间的结果尚未写入，
/// 把点位自身的定义登记成根会伪造根。
fn push_live_value_roots(
    body: &Body,
    live: Option<&LiveSet>,
    root_value_mask: &LiveSet,
    roots: &mut LogicalRoots,
) {
    let Some(live) = live else {
        return;
    };
    // 只按位遍历 `live & root_value_mask` 的置位受管值，跳过标量与非根指针。
    live.for_each_live_and(root_value_mask, |index| {
        let root = body.values[index]
            .kind
            .provenance
            .and_then(Provenance::root_kind)
            .expect("根掩码已过滤");
        roots.push(
            root,
            LogicalRoot::Value {
                instance: body.instance,
                value: id(index),
            },
        );
    });
}

fn push_value(
    body: &Body,
    value: ValueId,
    roots: &mut LogicalRoots,
) -> Result<(), crate::Diagnostic> {
    let kind = body.values[value.index()].kind;
    if kind.ty != Type::Ptr {
        return Ok(());
    }
    let Some(provenance) = kind.provenance else {
        return Ok(());
    };
    let Some(root) = provenance.root_kind() else {
        return Ok(());
    };
    // 空值（`IConst(0)` 定义的指针）在扫描时容忍，此处仍登记：decoder 按空值跳过。
    roots.push(
        root,
        LogicalRoot::Value {
            instance: body.instance,
            value: value.0,
        },
    );
    Ok(())
}

/// 计算指令在 body 内的确定性位置：block 序左移 32 位加块内偏移。
fn position_of(
    body: &Body,
    block: super::body::BlockId,
    instruction: Option<super::body::InstId>,
) -> u32 {
    let base = block.0 << 16;
    match instruction {
        Some(instruction) => {
            let start = body.blocks[block.index()].instructions.start;
            base.saturating_add(instruction.0.saturating_sub(start))
        }
        None => base,
    }
}

/// 计算每条指令是否落在 `NoSafepointRegion` 内；无区域边界时避免分配。
fn region_membership(body: &Body) -> Vec<bool> {
    let mut members = Vec::new();
    let mut depth = 0u32;
    for (index, instruction) in body.instructions.iter().enumerate() {
        match instruction.op {
            super::body::Op::NoSafepointBegin(_) => {
                if members.is_empty() {
                    members.resize(body.instructions.len(), false);
                }
                depth += 1;
            }
            super::body::Op::NoSafepointEnd(_) => {
                depth = depth.saturating_sub(1);
            }
            _ => {
                if depth != 0 {
                    members[index] = true;
                }
            }
        }
    }
    members
}

/// 基于逻辑记录规范字节的全局去重计数。
fn dedup_count(safepoints: &[LogicalSafepoint]) -> u32 {
    use std::collections::HashSet;
    // 仅统计去重计数，不要求有序；复用编码缓冲避免重复安全点产生额外堆分配。
    let mut distinct: HashSet<Box<[u8]>> = HashSet::with_capacity(safepoints.len() / 2 + 1);
    let mut bytes = Vec::with_capacity(128);
    for safepoint in safepoints {
        bytes.clear();
        encode_safepoint(&mut bytes, safepoint);
        if !distinct.contains(bytes.as_slice()) {
            distinct.insert(bytes.as_slice().into());
        }
    }
    distinct.len() as u32
}

/// 逻辑世界的结构 verifier：记录完备性、零掩码规则与根互斥。
pub fn verify_world(world: &LogicalStackMap) -> Result<(), crate::Diagnostic> {
    verify_world_structure(world)?;
    if world.map_count != dedup_count(&world.safepoints) {
        return Err(invalid("逻辑栈图去重计数与记录字节不一致"));
    }
    if world.fingerprint != world.fingerprint_of() {
        return Err(invalid("逻辑栈图指纹与内容不一致"));
    }
    Ok(())
}

fn verify_world_structure(world: &LogicalStackMap) -> Result<(), crate::Diagnostic> {
    if world.schema != STACKMAP_SCHEMA {
        return Err(invalid("逻辑栈图 schema 不匹配"));
    }
    if !world
        .functions
        .windows(2)
        .all(|pair| pair[0].instance < pair[1].instance)
    {
        return Err(invalid("逻辑栈图函数没有按实例键排序"));
    }
    let mut start = 0u32;
    for function in &world.functions {
        if function.safepoint_start != start {
            return Err(invalid("逻辑栈图函数的安全点范围不连续"));
        }
        start += function.safepoint_count;
    }
    if start as usize != world.safepoints.len() {
        return Err(invalid("逻辑栈图安全点数量与函数范围不一致"));
    }
    let mut seen: Vec<&LogicalRoot> = Vec::new();
    for safepoint in &world.safepoints {
        verify_safepoint_refs(safepoint, &mut seen)?;
    }
    Ok(())
}

fn verify_safepoint_header(safepoint: &LogicalSafepoint) -> Result<(), crate::Diagnostic> {
    if !matches!(
        safepoint.kind,
        KIND_CALL_RETURN
            | KIND_POLL_RESUME
            | KIND_SUSPEND_RESUME
            | KIND_FOREIGN_BRIDGE
            | KIND_MORESTACK_ENTRY
    ) {
        return Err(invalid("逻辑安全点 kind 未登记"));
    }
    // bit3 只能与 kind 3 同时出现；其它未定义位必须为 0。
    if safepoint.flags & !0b1111 != 0 {
        return Err(invalid("逻辑安全点 flags 含未定义位"));
    }
    if safepoint.flags & 0b1000 != 0 && (safepoint.kind != KIND_FOREIGN_BRIDGE || !safepoint.dirty)
    {
        return Err(invalid("dirty 标志只能与 ForeignBridge 同时出现"));
    }
    if safepoint.dirty && safepoint.kind != KIND_FOREIGN_BRIDGE {
        return Err(invalid("dirty 标记与安全点 kind 不一致"));
    }
    // `SuspendResume` 与 `ForeignBridge` 点的寄存器掩码为 0：逻辑世界不携带掩码，
    // 该规则由后端在填充掩码时复验；此处断言种类约束已满足（掩码字段不存在即为零）。
    if safepoint.kind == KIND_MORESTACK_ENTRY {
        for root in safepoint
            .roots
            .direct
            .iter()
            .chain(&safepoint.roots.interior)
            .chain(&safepoint.roots.handle)
            .chain(&safepoint.roots.compressed)
            .chain(&safepoint.roots.stack)
        {
            if !matches!(root, LogicalRoot::Argument { .. }) {
                return Err(invalid("MorestackEntry 只允许 ABI 参数根"));
            }
        }
    }
    Ok(())
}

fn single_category_disjoint(roots: &LogicalRoots) -> Option<bool> {
    let buckets: [&[LogicalRoot]; 5] = [
        &roots.direct,
        &roots.interior,
        &roots.handle,
        &roots.compressed,
        &roots.stack,
    ];
    let mut only: Option<&[LogicalRoot]> = None;
    for bucket in buckets {
        if bucket.is_empty() {
            continue;
        }
        if only.is_some() {
            return None;
        }
        only = Some(bucket);
    }
    let Some(bucket) = only else {
        return Some(true);
    };
    if bucket.len() <= 1 || bucket.windows(2).all(|pair| pair[0] < pair[1]) {
        Some(true)
    } else {
        None
    }
}

fn verify_safepoint_refs<'a>(
    safepoint: &'a LogicalSafepoint,
    seen: &mut Vec<&'a LogicalRoot>,
) -> Result<(), crate::Diagnostic> {
    verify_safepoint_header(safepoint)?;
    if single_category_disjoint(&safepoint.roots) == Some(true) {
        return Ok(());
    }
    // 五类根互斥：同一身份不得同时出现在两类中。
    seen.clear();
    seen.extend(safepoint.roots.direct.iter());
    seen.extend(safepoint.roots.interior.iter());
    seen.extend(safepoint.roots.handle.iter());
    seen.extend(safepoint.roots.compressed.iter());
    seen.extend(safepoint.roots.stack.iter());
    seen.sort_unstable();
    if seen.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(invalid("同一根在两类位图中重复出现"));
    }
    Ok(())
}

fn verify_safepoint_owned(
    safepoint: &LogicalSafepoint,
    seen: &mut Vec<LogicalRoot>,
) -> Result<(), crate::Diagnostic> {
    verify_safepoint_header(safepoint)?;
    if single_category_disjoint(&safepoint.roots) == Some(true) {
        return Ok(());
    }
    seen.clear();
    seen.extend(safepoint.roots.direct.iter().cloned());
    seen.extend(safepoint.roots.interior.iter().cloned());
    seen.extend(safepoint.roots.handle.iter().cloned());
    seen.extend(safepoint.roots.compressed.iter().cloned());
    seen.extend(safepoint.roots.stack.iter().cloned());
    seen.sort_unstable();
    if seen.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(invalid("同一根在两类位图中重复出现"));
    }
    Ok(())
}
