//! x64 codegen：按 LIR 实例产出机器码片段，每个实例一次 `CodegenFragment` query。
//!
//! # 决策记录
//!
//! - 输入身份：query key 覆盖 LIR world 指纹、实例稳定键、body 指纹、目标名与 encoder
//!   指纹，因此片段只在本实例内容或编码规则变化时失效。
//! - 依赖记录：登记全部源码快照与 LIR world。cage profile 与类型布局已折进 LIR 输入
//!   指纹（`lir::build` 把 `compression` 与类型冻结结果编入身份），因此片段不再单独
//!   依赖 runtime raw 契约与类型宇宙；控制记录字段表是编译期常量，由 lowering revision 覆盖。
//! - 恢复校验：payload 只存字节与重定位，恢复时重算 payload 指纹，并核对站点顺序、
//!   字节范围、重定位范围与寄存器约束偏移都落在站点内。
//! - 站点文本 `line` 是稳定渲染（助记符 + 操作数），供 dump 与人工核对，不参与身份。

use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use super::glue::RuntimeGlueBindings;
use crate::Diagnostic;
use crate::SourceMap;
use crate::diagnostics::DiagnosticCode;
use crate::hash::hash_domain;
use crate::late::universe::TypeUniverse;
use crate::lir;
use crate::lir::body::Body;
use crate::query::{QueryEngine, QueryKey, QueryKind};
use crate::runtime::{RAW_MODEL_SCHEMA, RuntimePrebuiltV1, RuntimeRawContractV1};
use crate::semantics::query::{restore_errors, store_errors};
use crate::target::TargetName;
use crate::x64::mangle;
use gugu_gir::functions::InstalledFunctions;

use super::alloc;
use super::contract::{self, EncoderContract};
use super::encode::assemble;
use super::inst::{
    ColdEdge, ColdEdgeKind, Operand, RegisterConstraint, RelocKind, RelocTarget, Relocation,
    Sequence,
};
use super::lower::Lowered;
use super::reg::Reg;
use super::select;
use super::table;
use super::verify;

/// 片段 payload schema 版本。
///
/// 版本 5 在每个站点记录调用返回 PC 与 morestack 返回 PC，供分配后的栈图按指令边界回填；
/// 版本 6 把「最后一条 call 的返回点」改成「站点内全部 call 的返回点」，让同一 LIR 点上
/// 的多条收集 slow call 各自命中同一语义 map，而不是只有最后一条被登记；
/// 版本 8 去掉 payload 里的 LIR world 指纹：输入身份只由 query key 绑定，
/// 同一 body 在任何 world 里产出同一份 payload。
/// 版本 9 在缓存失败诊断前绑定 body 源码位置，失效旧的无来源诊断。
pub const CODEGEN_SCHEMA: u32 = 10;

/// 片段 query key 的域。
const FRAGMENT_KEY_DOMAIN: &str = "gugu-x64-fragment-key-v1";
/// 片段 payload 指纹的域。
pub(super) const FRAGMENT_DOMAIN: &str = "gugu-x64-fragment-v1";
/// 片段世界指纹的域。
const WORLD_DOMAIN: &str = "gugu-x64-fragments-v1";

/// 最多内联 3 个 `u32` 的紧凑切片（24 字节，与 `Vec<u32>` 等宽），
/// 零堆分配覆盖 99.99% 站点调用返回 PC 列表，同时对外提供切片透明访问与迭代。
#[derive(Clone, Debug)]
pub enum SmallU32 {
    Inline { len: u8, data: [u32; 3] },
    Heap(Box<[u32]>),
}

impl SmallU32 {
    pub const fn empty() -> Self {
        Self::Inline {
            len: 0,
            data: [0; 3],
        }
    }

    #[inline]
    pub fn from_slice(slice: &[u32]) -> Self {
        match slice {
            [] => Self::empty(),
            [a] => Self::Inline {
                len: 1,
                data: [*a, 0, 0],
            },
            [a, b] => Self::Inline {
                len: 2,
                data: [*a, *b, 0],
            },
            [a, b, c] => Self::Inline {
                len: 3,
                data: [*a, *b, *c],
            },
            many => Self::Heap(many.into()),
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[u32] {
        match self {
            Self::Inline { len, data } => &data[..usize::from(*len)],
            Self::Heap(boxed) => boxed,
        }
    }
}

impl Default for SmallU32 {
    fn default() -> Self {
        Self::empty()
    }
}

impl PartialEq for SmallU32 {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for SmallU32 {}

impl std::ops::Deref for SmallU32 {
    type Target = [u32];

    #[inline]
    fn deref(&self) -> &[u32] {
        self.as_slice()
    }
}

impl AsRef<[u32]> for SmallU32 {
    #[inline]
    fn as_ref(&self) -> &[u32] {
        self.as_slice()
    }
}

impl From<Vec<u32>> for SmallU32 {
    #[inline]
    fn from(vec: Vec<u32>) -> Self {
        if vec.len() <= 3 {
            Self::from_slice(&vec)
        } else {
            Self::Heap(vec.into_boxed_slice())
        }
    }
}

impl<'a> IntoIterator for &'a SmallU32 {
    type Item = &'a u32;
    type IntoIter = std::slice::Iter<'a, u32>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

/// 一个 lowered 站点的字节、重定位与元数据（144 字节，变长附属列表统一归入片段扁平池）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SitePayload {
    /// LIR block 下标。
    pub block: u32,
    /// block 内指令下标。
    pub instruction: u32,
    /// lowering 域内的 op 名。
    pub op: String,
    /// 操作数值编号在 `FragmentPayload.site_u32_pool` 中的范围 `(start, end)`。
    pub operands: (u32, u32),
    /// 结果值编号在 `FragmentPayload.site_u32_pool` 中的范围 `(start, end)`。
    pub results: (u32, u32),
    /// 稳定文本渲染。
    pub line: Box<str>,
    /// 片段内的字节范围。
    pub bytes: (u32, u32),
    /// 片段重定位表内的下标范围。
    pub relocations: (u32, u32),
    /// 站点机器指令数。
    pub instructions: u32,
    /// 物理分配约束在 `FragmentPayload.site_constraints` 中的范围 `(start, end)`。
    pub constraints: (u32, u32),
    /// 站点冷边在 `FragmentPayload.site_cold_edges` 中的范围 `(start, end)`。
    pub cold_edges: (u32, u32),
    /// 被破坏的物理寄存器位图 `(gpr, xmm)`。
    pub clobbers: (u32, u32),
    /// 该站点的点位下标范围。
    pub points: (u32, u32),
    /// 站点内每条 `call` 的下一条指令偏移，升序去重；落在片段末尾的调用不入列。
    ///
    /// 同一 LIR 点可能有多个收集 slow call（也就有多个返回 PC），它们都必须指向同一语义 map，
    /// 因此这里保留全部返回点，而不是只记最后一条。
    pub call_return_pcs: SmallU32,
    /// `morestack_or_poll` 返回后的指令偏移。
    pub morestack_pc: Option<u32>,
}

/// frame 布局：prologue/epilogue 与 stack map 的公共输入。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct FramePayload {
    /// 函数完成的 prologue 之后的 `rsp` 位移。
    pub frame_size: u32,
    /// outgoing、locals、spill、scratch 与 save slot 组成的负载字节数。
    pub payload_bytes: u32,
    /// 调用者的 outgoing 区字节数。
    pub outgoing_bytes: u32,
    /// 栈检查与动态 alloca 检查使用的上限。
    pub required_frame: u32,
    /// `required_frame` 加上入口返回地址。协程按这个数选初始栈。
    pub entry_required_frame: u32,
    /// 直接 leaf 调用声明预留的最大额外栈。
    pub max_leaf_reserve: u32,
    /// 局部槽 `(与 body.stack_slots 同序)`：`(offset, bytes, align)`。
    pub locals: Vec<(u32, u32, u32)>,
    /// 逐根初始化字节基址，与 `locals` 同序；没有根字的槽为 `None`。
    pub init_bases: Vec<Option<u32>>,
    /// spill slot：`(offset, size, align, root-class)`。
    pub spill_slots: Vec<(u32, u32, u32, u8)>,
    /// 16 字节 copy scratch 的偏移；未预留为 `None`。
    pub scratch_offset: Option<u32>,
    /// 实际保存的 callee-saved GPR 编码，按 `rbp,r12,r13` 顺序。
    pub save_offsets: Vec<(u8, u32)>,
    /// 是否发射入口容量检查。
    pub checked: bool,
}

impl FramePayload {
    fn of(allocated: &alloc::Allocated) -> Self {
        let frame = &allocated.frame;
        Self {
            frame_size: frame.frame_size,
            payload_bytes: frame.payload_bytes,
            outgoing_bytes: frame.outgoing_bytes,
            required_frame: frame.required_frame,
            entry_required_frame: frame.entry_required_frame,
            max_leaf_reserve: frame.max_leaf_reserve,
            locals: frame
                .locals
                .iter()
                .map(|local| (local.offset, local.bytes, local.align))
                .collect(),
            init_bases: frame.init_bases.clone(),
            spill_slots: frame.spill_slots.clone(),
            scratch_offset: frame.scratch_offset(),
            save_offsets: frame.save_offsets.clone(),
            checked: frame.checked(),
        }
    }
}

/// 一个点位的 payload：stack map 的 PC 区间归属（32 字节）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PointPayload {
    /// 片段 sites 下标。
    pub site: u32,
    /// 点位种类：0 Normal / 1 Call / 2 Bridge / 3 Prologue。
    pub kind: u8,
    pub use_slot: u32,
    pub def_slot: u32,
    /// 跨该点位存活的值必须回避的 GPR 位图。
    pub clobber_gpr: u32,
    /// 跨该点位存活的值必须回避的 XMM 位图。
    pub clobber_xmm: u32,
    /// managed/stack 指针必须落 frame slot。
    pub pointer_spill: bool,
    /// 调用点 outgoing 指针字在 `FragmentPayload.point_outgoing_roots` 中的范围 `(start, end)`。
    pub outgoing_roots: (u32, u32),
}

/// 一个值的分配结果（24 字节）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValuePayload {
    /// 值编号。
    pub value: u32,
    /// 0 GPR / 1 XMM。
    pub class: u8,
    /// 0 非指针 / 1 heap pointer / 2 stack pointer。
    pub root: u8,
    /// 区间 `(start, end)`；已死的值为 `(0, 0)`。
    pub range: (u32, u32),
    /// `(start, end, location)` 段列表在 `FragmentPayload.value_segments` 中的范围 `(start, end)`。
    pub segments: (u32, u32),
}

impl ValuePayload {
    fn of(value: &alloc::ValueAllocation, pool: &mut Vec<(u32, u32, i64)>) -> Self {
        let start = to_u32(pool.len());
        match value.placement {
            alloc::Placement::Location(location) => {
                let home = match location {
                    alloc::Location::Gpr(reg) => {
                        crate::regalloc::Location::Reg(crate::regalloc::PhysReg(reg.code()))
                    }
                    alloc::Location::Xmm(reg) => {
                        crate::regalloc::Location::Reg(crate::regalloc::PhysReg(16 + reg.code()))
                    }
                    alloc::Location::Slot(slot) => crate::regalloc::Location::Slot(slot),
                };
                pool.extend(
                    crate::regalloc::located_segments(&value.segments, &value.registers, home)
                        .into_iter()
                        .map(|(s, e, location)| {
                            (
                                s,
                                e,
                                match location {
                                    crate::regalloc::Location::Reg(reg) => i64::from(reg.0),
                                    crate::regalloc::Location::Slot(slot) => -i64::from(slot) - 1,
                                },
                            )
                        }),
                );
            }
            alloc::Placement::Rematerialize | alloc::Placement::Dead => {}
        }
        let end = to_u32(pool.len());
        Self {
            value: value.value,
            class: value.class.code(),
            root: value.root.code(),
            range: if value.is_live() { value.range } else { (0, 0) },
            segments: (start, end),
        }
    }
}

/// 分配统计。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct StatsPayload {
    pub peak_live_gpr: u32,
    pub peak_live_xmm: u32,
    pub spill_slot_count: u32,
    pub spill_bytes: u32,
    pub spill_stores: u32,
    pub reloads: u32,
    pub rematerializations: u32,
    pub copy_moves: u32,
    pub copy_cycles: u32,
    pub call_sites: u32,
    pub safepoint_spills: u32,
    pub allocated_values: u32,
    pub frame_size_max: u32,
}

impl StatsPayload {
    fn of(allocated: &alloc::Allocated) -> Self {
        let stats = &allocated.stats;
        Self {
            peak_live_gpr: stats.peak_live_gpr,
            peak_live_xmm: stats.peak_live_xmm,
            spill_slot_count: stats.spill_slot_count,
            spill_bytes: stats.spill_bytes,
            spill_stores: stats.spill_stores,
            reloads: stats.reloads,
            rematerializations: stats.rematerializations,
            copy_moves: stats.copy_moves,
            copy_cycles: stats.copy_cycles,
            call_sites: stats.call_sites,
            safepoint_spills: stats.safepoint_spills,
            allocated_values: stats.allocated_values,
            frame_size_max: stats.frame_size_max,
        }
    }
}

/// 一个 LIR 实例的机器码片段。
///
/// 附属变长表（`point_outgoing_roots`、`value_segments`、`site_u32_pool`、`site_constraints`、
/// `site_cold_edges`）按片段扁平化为单块连续切片存储，消除上万次小对象堆分配与指针追踪，
/// 序列化/反序列化维持与历史规范线格式 100% 逐字节等价。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FragmentPayload {
    /// payload schema 版本。
    pub schema: u32,
    /// 目标名。
    pub target: String,
    /// 实例稳定键。
    pub instance: [u8; 32],
    /// 生成时刻的 encoder 契约指纹。
    pub encoder_fingerprint: [u8; 32],
    /// 内部 mangled 符号。
    pub symbol: String,
    /// 重定位引用的内部符号名，按文本升序去重。
    pub symbols: Vec<String>,
    /// 收缩后的 rel8 条数。
    pub rel8_count: u32,
    /// 热块数。
    pub hot_block_count: u32,
    /// 冷块数。
    pub cold_block_count: u32,
    /// 整数参数槽数。
    pub abi_integer_args: u32,
    /// 浮点参数槽数。
    pub abi_float_args: u32,
    /// 栈参数 piece 数。
    pub abi_stack_slots: u32,
    /// 隐藏 sret。
    pub sret: bool,
    /// frame 布局。
    pub frame: FramePayload,
    /// 点位，按函数布局顺序。
    pub points: Vec<PointPayload>,
    /// 逐值分配结果，按值编号升序。
    pub values: Vec<ValuePayload>,
    /// 分配统计。
    pub stats: StatsPayload,
    /// 站点，按 `(block, instruction)` 升序，terminator 紧随块内指令。
    pub sites: Vec<SitePayload>,
    /// 片段字节。
    pub bytes: Vec<u8>,
    /// 重定位，按 `(站点, 字段偏移)` 升序。
    pub relocations: Vec<Relocation>,
    /// payload 指纹。
    pub fingerprint: [u8; 32],
    /// 全部点位的 outgoing_roots 扁平存储池。
    pub(crate) point_outgoing_roots: Box<[(u32, u8, u32)]>,
    /// 全部值的分配段扁平存储池。
    pub(crate) value_segments: Box<[(u32, u32, i64)]>,
    /// 全部站点的 operands/results 扁平存储池。
    pub(crate) site_u32_pool: Box<[u32]>,
    /// 全部站点的寄存器约束扁平存储池。
    pub(crate) site_constraints: Box<[RegisterConstraint]>,
    /// 全部站点的冷边扁平存储池。
    pub(crate) site_cold_edges: Box<[ColdEdge]>,
}

impl FragmentPayload {
    #[inline]
    pub(crate) fn point_outgoing_roots(&self, point: &PointPayload) -> &[(u32, u8, u32)] {
        &self.point_outgoing_roots[point.outgoing_roots.0 as usize..point.outgoing_roots.1 as usize]
    }

    #[inline]
    pub(crate) fn value_segments(&self, value: &ValuePayload) -> &[(u32, u32, i64)] {
        &self.value_segments[value.segments.0 as usize..value.segments.1 as usize]
    }

    #[inline]
    pub(crate) fn site_operands(&self, site: &SitePayload) -> &[u32] {
        &self.site_u32_pool[site.operands.0 as usize..site.operands.1 as usize]
    }

    #[inline]
    pub(crate) fn site_results(&self, site: &SitePayload) -> &[u32] {
        &self.site_u32_pool[site.results.0 as usize..site.results.1 as usize]
    }

    #[inline]
    pub(crate) fn site_constraints(&self, site: &SitePayload) -> &[RegisterConstraint] {
        &self.site_constraints[site.constraints.0 as usize..site.constraints.1 as usize]
    }

    #[inline]
    pub(crate) fn site_cold_edges(&self, site: &SitePayload) -> &[ColdEdge] {
        &self.site_cold_edges[site.cold_edges.0 as usize..site.cold_edges.1 as usize]
    }

    fn wire_view(&self, fingerprint: [u8; 32]) -> FragmentWireRef<'_> {
        FragmentWireRef {
            schema: self.schema,
            target: &self.target,
            instance: self.instance,
            encoder_fingerprint: self.encoder_fingerprint,
            symbol: &self.symbol,
            symbols: &self.symbols,
            rel8_count: self.rel8_count,
            hot_block_count: self.hot_block_count,
            cold_block_count: self.cold_block_count,
            abi_integer_args: self.abi_integer_args,
            abi_float_args: self.abi_float_args,
            abi_stack_slots: self.abi_stack_slots,
            sret: self.sret,
            frame: &self.frame,
            points: PointsWireRef(self),
            values: ValuesWireRef(self),
            stats: &self.stats,
            sites: SitesWireRef(self),
            bytes: &self.bytes,
            relocations: &self.relocations,
            fingerprint,
        }
    }

    /// 重算 payload 指纹；`fingerprint` 字段参与规范字节时按全零编码，不克隆整份片段。
    pub fn compute_fingerprint(&self) -> [u8; 32] {
        let view = self.wire_view([0; 32]);
        crate::canonical::hash_domain(FRAGMENT_DOMAIN, &view).expect("机器片段编码")
    }
}

struct PointsWireRef<'a>(&'a FragmentPayload);
struct ValuesWireRef<'a>(&'a FragmentPayload);
struct SitesWireRef<'a>(&'a FragmentPayload);

impl Serialize for PointsWireRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq as _;
        #[derive(Serialize)]
        #[serde(rename_all = "kebab-case")]
        struct PointWire<'a> {
            site: u32,
            kind: u8,
            use_slot: u32,
            def_slot: u32,
            clobber_gpr: u32,
            clobber_xmm: u32,
            pointer_spill: bool,
            outgoing_roots: &'a [(u32, u8, u32)],
        }
        let mut seq = serializer.serialize_seq(Some(self.0.points.len()))?;
        for point in &self.0.points {
            seq.serialize_element(&PointWire {
                site: point.site,
                kind: point.kind,
                use_slot: point.use_slot,
                def_slot: point.def_slot,
                clobber_gpr: point.clobber_gpr,
                clobber_xmm: point.clobber_xmm,
                pointer_spill: point.pointer_spill,
                outgoing_roots: self.0.point_outgoing_roots(point),
            })?;
        }
        seq.end()
    }
}

impl Serialize for ValuesWireRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq as _;
        #[derive(Serialize)]
        #[serde(rename_all = "kebab-case")]
        struct ValueWire<'a> {
            value: u32,
            class: u8,
            root: u8,
            range: (u32, u32),
            segments: &'a [(u32, u32, i64)],
        }
        let mut seq = serializer.serialize_seq(Some(self.0.values.len()))?;
        for value in &self.0.values {
            seq.serialize_element(&ValueWire {
                value: value.value,
                class: value.class,
                root: value.root,
                range: value.range,
                segments: self.0.value_segments(value),
            })?;
        }
        seq.end()
    }
}

impl Serialize for SitesWireRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq as _;
        #[derive(Serialize)]
        #[serde(rename_all = "kebab-case")]
        struct SiteWire<'a> {
            block: u32,
            instruction: u32,
            op: &'a str,
            operands: &'a [u32],
            results: &'a [u32],
            line: &'a str,
            bytes: (u32, u32),
            relocations: (u32, u32),
            instructions: u32,
            constraints: &'a [RegisterConstraint],
            cold_edges: &'a [ColdEdge],
            clobbers: (u32, u32),
            points: (u32, u32),
            call_return_pcs: &'a [u32],
            morestack_pc: Option<u32>,
        }
        let mut seq = serializer.serialize_seq(Some(self.0.sites.len()))?;
        for site in &self.0.sites {
            seq.serialize_element(&SiteWire {
                block: site.block,
                instruction: site.instruction,
                op: &site.op,
                operands: self.0.site_operands(site),
                results: self.0.site_results(site),
                line: &site.line,
                bytes: site.bytes,
                relocations: site.relocations,
                instructions: site.instructions,
                constraints: self.0.site_constraints(site),
                cold_edges: self.0.site_cold_edges(site),
                clobbers: site.clobbers,
                points: site.points,
                call_return_pcs: site.call_return_pcs.as_slice(),
                morestack_pc: site.morestack_pc,
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct FragmentWireRef<'a> {
    schema: u32,
    target: &'a String,
    instance: [u8; 32],
    encoder_fingerprint: [u8; 32],
    symbol: &'a String,
    symbols: &'a Vec<String>,
    rel8_count: u32,
    hot_block_count: u32,
    cold_block_count: u32,
    abi_integer_args: u32,
    abi_float_args: u32,
    abi_stack_slots: u32,
    sret: bool,
    frame: &'a FramePayload,
    points: PointsWireRef<'a>,
    values: ValuesWireRef<'a>,
    stats: &'a StatsPayload,
    sites: SitesWireRef<'a>,
    bytes: &'a Vec<u8>,
    relocations: &'a Vec<Relocation>,
    fingerprint: [u8; 32],
}

impl Serialize for FragmentPayload {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.wire_view(self.fingerprint).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FragmentPayload {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct PointWireOwned {
            site: u32,
            kind: u8,
            use_slot: u32,
            def_slot: u32,
            clobber_gpr: u32,
            clobber_xmm: u32,
            pointer_spill: bool,
            outgoing_roots: Vec<(u32, u8, u32)>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct ValueWireOwned {
            value: u32,
            class: u8,
            root: u8,
            range: (u32, u32),
            segments: Vec<(u32, u32, i64)>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct SiteWireOwned {
            block: u32,
            instruction: u32,
            op: String,
            operands: Vec<u32>,
            results: Vec<u32>,
            line: String,
            bytes: (u32, u32),
            relocations: (u32, u32),
            instructions: u32,
            constraints: Vec<RegisterConstraint>,
            cold_edges: Vec<ColdEdge>,
            clobbers: (u32, u32),
            points: (u32, u32),
            call_return_pcs: Vec<u32>,
            morestack_pc: Option<u32>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct FragmentWireOwned {
            schema: u32,
            target: String,
            instance: [u8; 32],
            encoder_fingerprint: [u8; 32],
            symbol: String,
            symbols: Vec<String>,
            rel8_count: u32,
            hot_block_count: u32,
            cold_block_count: u32,
            abi_integer_args: u32,
            abi_float_args: u32,
            abi_stack_slots: u32,
            sret: bool,
            frame: FramePayload,
            points: Vec<PointWireOwned>,
            values: Vec<ValueWireOwned>,
            stats: StatsPayload,
            sites: Vec<SiteWireOwned>,
            bytes: Vec<u8>,
            relocations: Vec<Relocation>,
            fingerprint: [u8; 32],
        }
        let wire = FragmentWireOwned::deserialize(deserializer)?;
        let mut point_outgoing_roots = Vec::new();
        let mut points = Vec::with_capacity(wire.points.len());
        for p in wire.points {
            let start = to_u32(point_outgoing_roots.len());
            point_outgoing_roots.extend(p.outgoing_roots);
            let end = to_u32(point_outgoing_roots.len());
            points.push(PointPayload {
                site: p.site,
                kind: p.kind,
                use_slot: p.use_slot,
                def_slot: p.def_slot,
                clobber_gpr: p.clobber_gpr,
                clobber_xmm: p.clobber_xmm,
                pointer_spill: p.pointer_spill,
                outgoing_roots: (start, end),
            });
        }
        let mut value_segments = Vec::new();
        let mut values = Vec::with_capacity(wire.values.len());
        for v in wire.values {
            let start = to_u32(value_segments.len());
            value_segments.extend(v.segments);
            let end = to_u32(value_segments.len());
            values.push(ValuePayload {
                value: v.value,
                class: v.class,
                root: v.root,
                range: v.range,
                segments: (start, end),
            });
        }
        let mut site_u32_pool = Vec::new();
        let mut site_constraints = Vec::new();
        let mut site_cold_edges = Vec::new();
        let mut sites = Vec::with_capacity(wire.sites.len());
        for s in wire.sites {
            let op_start = to_u32(site_u32_pool.len());
            site_u32_pool.extend(s.operands);
            let op_end = to_u32(site_u32_pool.len());
            let res_start = op_end;
            site_u32_pool.extend(s.results);
            let res_end = to_u32(site_u32_pool.len());
            let c_start = to_u32(site_constraints.len());
            site_constraints.extend(s.constraints);
            let c_end = to_u32(site_constraints.len());
            let ce_start = to_u32(site_cold_edges.len());
            site_cold_edges.extend(s.cold_edges);
            let ce_end = to_u32(site_cold_edges.len());
            sites.push(SitePayload {
                block: s.block,
                instruction: s.instruction,
                op: s.op,
                operands: (op_start, op_end),
                results: (res_start, res_end),
                line: s.line.into_boxed_str(),
                bytes: s.bytes,
                relocations: s.relocations,
                instructions: s.instructions,
                constraints: (c_start, c_end),
                cold_edges: (ce_start, ce_end),
                clobbers: s.clobbers,
                points: s.points,
                call_return_pcs: SmallU32::from(s.call_return_pcs),
                morestack_pc: s.morestack_pc,
            });
        }
        Ok(Self {
            schema: wire.schema,
            target: wire.target,
            instance: wire.instance,
            encoder_fingerprint: wire.encoder_fingerprint,
            symbol: wire.symbol,
            symbols: wire.symbols,
            rel8_count: wire.rel8_count,
            hot_block_count: wire.hot_block_count,
            cold_block_count: wire.cold_block_count,
            abi_integer_args: wire.abi_integer_args,
            abi_float_args: wire.abi_float_args,
            abi_stack_slots: wire.abi_stack_slots,
            sret: wire.sret,
            frame: wire.frame,
            points,
            values,
            stats: wire.stats,
            sites,
            bytes: wire.bytes,
            relocations: wire.relocations,
            fingerprint: wire.fingerprint,
            point_outgoing_roots: point_outgoing_roots.into_boxed_slice(),
            value_segments: value_segments.into_boxed_slice(),
            site_u32_pool: site_u32_pool.into_boxed_slice(),
            site_constraints: site_constraints.into_boxed_slice(),
            site_cold_edges: site_cold_edges.into_boxed_slice(),
        })
    }
}

/// 需要宿主修正的一条重定位。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct X64FragmentRelocation {
    /// 字段在片段字节内的偏移。
    pub offset: u32,
    /// `pc-rel32` / `abs64` / `rva32`。
    pub kind: &'static str,
    /// 目标：内部符号名、`cage-control` 或 `cold:<站点>`。
    pub target: String,
    /// 目标内加数。
    pub addend: i64,
}

/// 片段的 frame 布局视图。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct X64FragmentFrame {
    /// 函数完成的 prologue 之后的 `rsp` 位移。
    pub frame_size: u32,
    /// 负载字节数：outgoing、locals、spill、scratch 与 save slot。
    pub payload_bytes: u32,
    /// 调用者 outgoing 区字节数。
    pub outgoing_bytes: u32,
    /// 栈检查与动态 alloca 检查使用的上限。
    pub required_frame: u32,
    /// `required_frame` 加上入口返回地址。
    pub entry_required_frame: u32,
    /// 16 字节 copy scratch 的偏移；未预留为 `None`。
    pub scratch_offset: Option<u32>,
    /// 溢出槽数量。
    pub spill_slot_count: u32,
    /// 保存的 callee-saved GPR 数量。
    pub saved_gpr_count: u32,
    /// 是否发射入口容量检查。
    pub checked: bool,
    /// `[r14 + 该偏移]` 是协程栈上限；`checked` 为假时无意义。
    pub stack_check_offset: u32,
}

/// 一个编译产物的公开视图：宿主据此映射、修正重定位并执行。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct X64Fragment {
    /// 内部 mangled 符号。
    pub symbol: String,
    /// 机器字节。
    pub bytes: Vec<u8>,
    /// 需要宿主修正的重定位。
    pub relocations: Vec<X64FragmentRelocation>,
    /// frame 布局。
    pub frame: X64FragmentFrame,
}

#[inline]
pub(crate) fn remap_data(rewrite: &[u32], local: u32) -> u32 {
    rewrite.get(local as usize).copied().unwrap_or(local)
}

impl X64Fragment {
    /// 从内部 payload 生成公开视图。
    fn of(fragment: &FragmentPayload, stack_check_offset: u32, data_rewrite: &[u32]) -> Self {
        let relocations = fragment
            .relocations
            .iter()
            .map(|relocation| X64FragmentRelocation {
                offset: relocation.offset,
                kind: match relocation.kind {
                    RelocKind::PcRel32 => "pc-rel32",
                    RelocKind::Abs64 => "abs64",
                    RelocKind::Rva32 => "rva32",
                },
                target: match &relocation.target {
                    RelocTarget::Lir(lir::body::Symbol::Data(local)) => {
                        super::mangle::const_symbol(remap_data(data_rewrite, *local))
                    }
                    RelocTarget::Lir(symbol) => super::mangle::mangle_symbol(symbol),
                    RelocTarget::CageControl => "cage-control".to_owned(),
                    RelocTarget::Cold(edge) => format!("cold:{}", edge.site),
                },
                addend: relocation.addend,
            })
            .collect();
        let frame = &fragment.frame;
        Self {
            symbol: fragment.symbol.clone(),
            bytes: fragment.bytes.clone(),
            relocations,
            frame: X64FragmentFrame {
                frame_size: frame.frame_size,
                payload_bytes: frame.payload_bytes,
                outgoing_bytes: frame.outgoing_bytes,
                required_frame: frame.required_frame,
                entry_required_frame: frame.entry_required_frame,
                scratch_offset: frame.scratch_offset,
                spill_slot_count: u32::try_from(frame.spill_slots.len())
                    .expect("溢出槽数量适配 u32"),
                saved_gpr_count: u32::try_from(frame.save_offsets.len())
                    .expect("保存寄存器数量适配 u32"),
                checked: frame.checked,
                stack_check_offset,
            },
        }
    }
}

/// 全部片段的公开视图，按内部稳定键升序。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct X64Fragments {
    /// 入口函数符号。
    pub entry_symbol: String,
    /// 片段列表。
    pub fragments: Vec<X64Fragment>,
}

impl X64Fragments {
    /// 按符号查找片段。
    pub fn find(&self, symbol: &str) -> Option<&X64Fragment> {
        self.fragments
            .iter()
            .find(|fragment| fragment.symbol == symbol)
    }
}

/// blob 内符号引用的链接语义。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlobRelocationKind {
    /// 写符号的镜像 RVA；`.gugu.meta` 元数据使用这种目标无关表示。
    Rva,
    /// 写重定位后的镜像虚拟地址；vtable 入口会被机器间接调用直接解引用。
    Absolute,
}

/// 只读 blob 内的链接期重定位：把符号的链接地址写进 blob 的指定字节偏移。
///
/// 编译器产出稳定符号名，由 writer 在布局之后回填，action key 因此不含运行地址。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobRelocation {
    /// 目标只读 blob 名；常量、vtable 与 `.gugu.meta` 共用同一回填机制。
    pub blob: String,
    /// blob 内字节偏移，必须 8 字节对齐且留足 8 字节。
    pub offset: u64,
    /// 已登记符号名（与代码重定位同一命名空间）。
    pub symbol: String,
    /// 写入 RVA 还是可执行镜像虚拟地址。
    pub kind: BlobRelocationKind,
}

/// C 导出入口没有 managed 栈图，用户代码通过另一个受管适配器执行。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NativeExport {
    pub name: String,
    pub bytes: Vec<u8>,
    pub relocations: Vec<Relocation>,
    pub unwind: Vec<u8>,
}

/// 全部实例的机器码片段世界。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct X64World {
    pub schema: u32,
    pub target: TargetName,
    pub contract: &'static EncoderContract,
    /// 片段，按实例稳定键升序（LIR world 已强制该顺序），不可变片段可经进程缓存零拷贝共享。
    pub fragments: Vec<Arc<FragmentPayload>>,
    pub native_exports: Vec<NativeExport>,
    /// 显式 cage profile 的 reservation 容量；零表示关闭。
    pub cage_bytes: u64,
    /// 入口函数 mangled 符号：`RootCategoryV1::Entry` 实例对应的片段。
    pub entry_symbol: String,
    /// 分配并编码之后的栈图、展开记录与源码记录。
    pub metadata: super::metadata::MachineMetadata,
    /// runtime glue 绑定表：绑定实例的符号名与登记片段名在镜像里唯一确定。
    pub glues: RuntimeGlueBindings,
    /// 全局常量数据块：`(符号名, 字节)`，按全局下标升序，供 writer 放进只读区。
    pub constants: Vec<(String, Vec<u8>)>,
    /// 静态存储块：`(mangled 符号, 块字节数)`，按符号名升序。
    ///
    /// 每块布局是 `[initialized 字 8 字节][值槽]`，符号地址指向块首；`StaticRef` 返回值槽
    /// 地址，读点守卫读块首位字。这里只登记尺寸，镜像里的字节由 writer 预留并在链接期清零。
    pub globals: Vec<(String, u64)>,
    /// 元数据 blob 内待回填的符号地址，按 blob 内偏移升序。
    pub blob_relocations: Vec<BlobRelocation>,
    /// 类型描述符符号 → type section 内偏移，按符号名升序。
    ///
    /// `Symbol::TypeDescriptor(key)` 直接落在真实 `.gugu.types`/`.gugutyp` 记录上，不再为
    /// 每个类型复制一份只写 size/align 的 blob：记录只存在一处，运行期读到的就是冻结表。
    pub type_descriptors: Vec<(String, u64)>,
    /// 与 `fragments` 同长的局部常量数据下标改写表；无需改写时为空 `Vec`（零堆分配），
    /// 避免 `DataPool::absorb` 对共享 `Arc<FragmentPayload>` 触发 `Arc::make_mut` 深拷贝。
    pub(crate) data_rewrites: Vec<Vec<u32>>,
    /// 全局常量池下标 → `constants` 中的排序位置，供 ELF/PE 链接期 O(1) 解析 `Symbol::Data`。
    pub(crate) const_blob_index: Vec<u32>,
    /// 与 `type_descriptors` 同序升序排列的 32 字节原始键，供链接期二分查找免 hex 格式化。
    pub(crate) type_descriptor_keys: Vec<[u8; 32]>,
    /// 入口函数实例稳定键，供链接期直查 `defined_instances`。
    pub(crate) entry_instance: [u8; 32],
    /// 与 `globals` 同序升序排列的 32 字节原始键，供链接期二分查找免 hex 格式化。
    pub(crate) global_keys: Vec<[u8; 32]>,
    /// 升序排列的 `(interface, concrete)` vtable 原始键与对应 `constants` 下标，免链接期哈希与格式化。
    pub(crate) vtable_keys: Vec<([u8; 32], [u8; 32])>,
    pub(crate) vtable_blob_index: Vec<u32>,
    /// 全部片段的 `fs_native` 需求掩码按位或，免链接期重扫。
    pub(crate) fs_native_mask: u8,
    /// 全部片段是否引用 `TypeRecords` / `TypeNames` / `BCryptGenRandom` IAT。
    pub(crate) has_type_records: bool,
    pub(crate) has_type_names: bool,
    pub(crate) has_bcrypt_iat: bool,
    /// 全部片段中 `Abs64` 重定位总数，供 ELF 链接期 O(1) 计算重定位表尺寸。
    pub(crate) fragment_abs64_relocs: u64,
    /// 按符号名升序排列的 `fragments` 下标，供 ELF/PE 直接 O(N) 归并布局。
    pub(crate) sorted_fragment_order: Vec<u32>,
    /// 与 `fragments` 同序的静态摘要事实（首次解码计算并缓存，热路径免扫站点）。
    pub(super) fragment_facts: Vec<super::installed::FragmentFacts>,
    pub fingerprint: [u8; 32],
}

pub(crate) struct X64SummaryStats {
    pub runtime_glue_bound: u32,
    pub runtime_glue_stubbed: u32,
    pub site_count: u32,
    pub instruction_count: u32,
    pub encoded_bytes: u32,
    pub relocation_count: u32,
    pub cold_edge_count: u32,
    pub decode_sequence_bytes: u32,
    pub rel8_count: u32,
    pub hot_block_count: u32,
    pub cold_block_count: u32,
    pub frame_size_max: u32,
    pub spill_slot_count: u32,
    pub spill_bytes: u32,
    pub saved_gpr_count: u32,
    pub reload_count: u32,
    pub spill_store_count: u32,
    pub copy_move_count: u32,
    pub copy_cycle_count: u32,
    pub peak_live_gpr: u32,
    pub peak_live_xmm: u32,
    pub allocated_values: u32,
}

impl X64World {
    /// 取得第 `index` 个片段的常量数据下标改写表；无需改写时返回空切片。
    #[inline]
    pub(crate) fn data_rewrite(&self, index: usize) -> &[u32] {
        self.data_rewrites.get(index).map_or(&[], Vec::as_slice)
    }

    /// 按 32 字节原始键零分配二分查找类型描述符在 type section 内的偏移。
    #[inline]
    pub(crate) fn type_descriptor_offset(&self, key: &[u8; 32]) -> Option<u64> {
        self.type_descriptor_keys
            .binary_search(key)
            .ok()
            .map(|idx| self.type_descriptors[idx].1)
    }

    /// 按 32 字节原始键零分配二分查找静态块在 `globals` 中的下标。
    #[inline]
    pub(crate) fn global_index(&self, key: &[u8; 32]) -> Option<usize> {
        self.global_keys.binary_search(key).ok()
    }

    /// 按 `(interface, concrete)` 原始键零分配二分查找 vtable 在 `constants` 中的下标。
    #[inline]
    pub(crate) fn vtable_const_index(
        &self,
        interface: &[u8; 32],
        concrete: &[u8; 32],
    ) -> Option<usize> {
        self.vtable_keys
            .binary_search(&(*interface, *concrete))
            .ok()
            .map(|idx| self.vtable_blob_index[idx] as usize)
    }

    /// 零分配解析并校验类型池符号（`TypeRecords`、`TypeNames`）在 type section 内的偏移。
    pub(crate) fn type_pool_offsets(
        &self,
        types: &[u8],
    ) -> Result<(Option<u64>, Option<u64>), String> {
        let extract = |needed: bool,
                       symbol: lir::body::Symbol,
                       header_offset: usize|
         -> Result<Option<u64>, String> {
            if !needed {
                return Ok(None);
            }
            let offset = types
                .get(header_offset..header_offset + 8)
                .ok_or_else(|| format!("类型池 {symbol:?} 缺少类型段头"))?;
            let offset = u64::from_le_bytes(offset.try_into().expect("类型池偏移为 u64"));
            if offset > types.len() as u64 {
                return Err(format!("类型池 {symbol:?} 超出类型段"));
            }
            Ok(Some(offset))
        };
        let records = extract(self.has_type_records, lir::body::Symbol::TypeRecords, 24)?;
        let names = extract(self.has_type_names, lir::body::Symbol::TypeNames, 64)?;
        Ok((records, names))
    }

    /// 将类型描述符和被引用的类型池符号绑定到同一份镜像类型段。
    pub fn type_symbols(
        &self,
        types: &[u8],
    ) -> Result<std::collections::BTreeMap<String, u64>, String> {
        let mut symbols: std::collections::BTreeMap<_, _> =
            self.type_descriptors.iter().cloned().collect();
        let (records, names) = self.type_pool_offsets(types)?;
        if let Some(offset) = records {
            symbols.insert(super::mangle::type_records_symbol().to_owned(), offset);
        }
        if let Some(offset) = names {
            symbols.insert(super::mangle::type_names_symbol().to_owned(), offset);
        }
        Ok(symbols)
    }

    /// 世界指纹。
    pub const fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// encoder 契约指纹。
    pub fn encoder_fingerprint(&self) -> [u8; 32] {
        self.contract.fingerprint()
    }

    /// runtime glue 绑定表。
    pub fn glues(&self) -> &RuntimeGlueBindings {
        &self.glues
    }

    /// 引用到的 runtime glue 符号统计：绑定数与仍走 stub 兜底的数量。
    ///
    /// 绑定数是绑定表全量条目；兜底数按片段 relocation 实际引用到的 `__gugu_runtime_*`
    /// 符号去重统计，不把未引用条目算进来。
    pub fn runtime_glue_counts(&self) -> (u32, u32) {
        let mut stubbed: foldhash::HashSet<&str> = foldhash::HashSet::default();
        for fragment in &self.fragments {
            for symbol in &fragment.symbols {
                if symbol.starts_with("__gugu_runtime_") && !self.glues.is_bound_symbol(symbol) {
                    stubbed.insert(symbol.as_str());
                }
            }
        }
        (
            self.glues.bound(),
            u32::try_from(stubbed.len()).expect("stub 符号数适配 u32"),
        )
    }

    /// 单遍汇总全部片段与站点统计，复用预计算的 `FragmentFacts` 免扫上万条站点与非 runtime 符号。
    pub(crate) fn collect_summary_stats(&self) -> X64SummaryStats {
        let mut stubbed: super::fast_key::FastSymSet<&str> = Default::default();
        let mut site_count = 0_usize;
        let mut instruction_count = 0_usize;
        let mut encoded_bytes = 0_usize;
        let mut relocation_count = 0_usize;
        let mut cold_edge_count = 0_usize;
        let mut decode_sequence_bytes = 0_usize;
        let mut rel8_count = 0_u32;
        let mut hot_block_count = 0_u32;
        let mut cold_block_count = 0_u32;
        let mut frame_size_max = 0_u32;
        let mut spill_slot_count = 0_u32;
        let mut spill_bytes = 0_u32;
        let mut saved_gpr_count = 0_u32;
        let mut reload_count = 0_u32;
        let mut spill_store_count = 0_u32;
        let mut copy_move_count = 0_u32;
        let mut copy_cycle_count = 0_u32;
        let mut peak_live_gpr = 0_u32;
        let mut peak_live_xmm = 0_u32;
        let mut allocated_values = 0_u32;
        for (fragment, facts) in self.fragments.iter().zip(&self.fragment_facts) {
            let (rt_start, rt_end) = facts.runtime_symbols_range;
            if rt_start < rt_end {
                let slice = if rt_end == u16::MAX {
                    fragment.symbols.as_slice()
                } else {
                    &fragment.symbols[usize::from(rt_start)..usize::from(rt_end)]
                };
                for symbol in slice {
                    if symbol.starts_with("__gugu_runtime_") && !self.glues.is_bound_symbol(symbol)
                    {
                        stubbed.insert(symbol.as_str());
                    }
                }
            }
            site_count += fragment.sites.len();
            encoded_bytes += fragment.bytes.len();
            relocation_count += fragment.relocations.len();
            rel8_count += fragment.rel8_count;
            hot_block_count += fragment.hot_block_count;
            cold_block_count += fragment.cold_block_count;
            frame_size_max = frame_size_max.max(fragment.frame.frame_size);
            spill_slot_count += fragment.frame.spill_slots.len() as u32;
            spill_bytes += fragment.stats.spill_bytes;
            saved_gpr_count += fragment.frame.save_offsets.len() as u32;
            reload_count += fragment.stats.reloads;
            spill_store_count += fragment.stats.spill_stores;
            copy_move_count += fragment.stats.copy_moves;
            copy_cycle_count += fragment.stats.copy_cycles;
            peak_live_gpr = peak_live_gpr.max(fragment.stats.peak_live_gpr);
            peak_live_xmm = peak_live_xmm.max(fragment.stats.peak_live_xmm);
            allocated_values += fragment.stats.allocated_values;
            instruction_count +=
                usize::try_from(facts.instruction_count).expect("指令数适配 usize");
            cold_edge_count += usize::try_from(facts.cold_edge_count).expect("冷边数适配 usize");
            decode_sequence_bytes +=
                usize::try_from(facts.decode_sequence_bytes).expect("解码字节数适配 usize");
        }
        X64SummaryStats {
            runtime_glue_bound: self.glues.bound(),
            runtime_glue_stubbed: u32::try_from(stubbed.len()).expect("stub 符号数适配 u32"),
            site_count: to_u32(site_count),
            instruction_count: to_u32(instruction_count),
            encoded_bytes: to_u32(encoded_bytes),
            relocation_count: to_u32(relocation_count),
            cold_edge_count: to_u32(cold_edge_count),
            decode_sequence_bytes: to_u32(decode_sequence_bytes),
            rel8_count,
            hot_block_count,
            cold_block_count,
            frame_size_max,
            spill_slot_count,
            spill_bytes,
            saved_gpr_count,
            reload_count,
            spill_store_count,
            copy_move_count,
            copy_cycle_count,
            peak_live_gpr,
            peak_live_xmm,
            allocated_values,
        }
    }

    /// 引用了未绑定 runtime glue 的片段清单：片段序号、该片段的全部符号、其中会解析到
    /// `__gugu_stub_exit` 的符号。
    ///
    /// 关闭退出桩需要按**来源**定位这些引用：绑定表只能证明已登记入口有真实定义，片段自带的
    /// 修补点若引用了没登记的入口，镜像仍会静默走到兜底退出。这里给出片段自己的符号集合，
    /// 用它就能把引用人（哪个片段）与目标符号对上。
    pub fn stubbed_glue_sites(&self) -> Vec<String> {
        let mut sites = Vec::new();
        for (index, fragment) in self.fragments.iter().enumerate() {
            let stubbed: Vec<&str> = fragment
                .symbols
                .iter()
                .filter(|symbol| {
                    symbol.starts_with("__gugu_runtime_") && !self.glues.is_bound_symbol(symbol)
                })
                .map(String::as_str)
                .collect();
            if stubbed.is_empty() {
                continue;
            }
            sites.push(format!(
                "fragment#{index} symbols=[{}] stubbed=[{}]",
                fragment.symbols.join(","),
                stubbed.join(",")
            ));
        }
        sites
    }

    /// 闭世界 glue 目录里「被引用但没有真实定义」的入口名。
    ///
    /// 符号是哈希，无法直接对上入口；这里用同一份声明目录反查哈希，把未闭合的入口按名字
    /// 报出来。返回 `(入口名, 被引用, 已绑定)`，供 `dump_runtime` 打印状态行。
    pub fn glue_status(&self) -> Vec<(&'static str, bool, bool)> {
        let referenced: std::collections::BTreeSet<&str> = self
            .fragments
            .iter()
            .flat_map(|fragment| fragment.symbols.iter().map(String::as_str))
            .collect();
        crate::x64::glue::declared_glue_names()
            .map(|name| {
                let symbol = mangle::mangle_runtime(name);
                (
                    name,
                    referenced.contains(symbol.as_str()),
                    self.glues.is_bound_symbol(&symbol),
                )
            })
            .collect()
    }

    /// lowered 站点总数。
    pub fn site_count(&self) -> u32 {
        to_u32(
            self.fragments
                .iter()
                .map(|fragment| fragment.sites.len())
                .sum(),
        )
    }

    /// 全部站点机器指令数。
    pub fn instruction_count(&self) -> u32 {
        self.fragment_facts
            .iter()
            .map(|facts| facts.instruction_count)
            .sum()
    }

    /// 全部片段字节数。
    pub fn encoded_bytes(&self) -> u32 {
        to_u32(
            self.fragments
                .iter()
                .map(|fragment| fragment.bytes.len())
                .sum(),
        )
    }

    /// 重定位总数。
    pub fn relocation_count(&self) -> u32 {
        to_u32(
            self.fragments
                .iter()
                .map(|fragment| fragment.relocations.len())
                .sum(),
        )
    }

    /// 冷边站点数。
    pub fn cold_edge_count(&self) -> u32 {
        self.fragment_facts
            .iter()
            .map(|facts| facts.cold_edge_count)
            .sum()
    }

    /// 压缩引用解码序列的字节数。
    pub fn decode_sequence_bytes(&self) -> u32 {
        self.fragment_facts
            .iter()
            .map(|facts| facts.decode_sequence_bytes)
            .sum()
    }

    /// 全部片段收缩后的 rel8 条数。
    pub fn rel8_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.rel8_count)
            .sum()
    }

    /// 全部片段热块数。
    pub fn hot_block_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.hot_block_count)
            .sum()
    }

    /// 全部片段冷块数。
    pub fn cold_block_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.cold_block_count)
            .sum()
    }

    /// 入口函数 mangled 符号：`RootCategoryV1::Entry` 实例对应的片段。
    pub fn entry_symbol(&self) -> &str {
        &self.entry_symbol
    }

    /// 全部片段里最大的 `frame_size`。
    pub fn frame_size_max(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.frame.frame_size)
            .max()
            .unwrap_or(0)
    }

    /// 全部片段峰值活跃 GPR 数的最大值。
    pub fn peak_live_gpr(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.stats.peak_live_gpr)
            .max()
            .unwrap_or(0)
    }

    /// 全部片段峰值活跃 XMM 数的最大值。
    pub fn peak_live_xmm(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.stats.peak_live_xmm)
            .max()
            .unwrap_or(0)
    }

    /// 全部片段的溢出重载次数之和。
    pub fn reload_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.stats.reloads)
            .sum()
    }

    /// 全部片段的溢出写回次数之和。
    pub fn spill_store_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.stats.spill_stores)
            .sum()
    }

    /// 全部片段的并行拷贝移动总数。
    pub fn copy_move_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.stats.copy_moves)
            .sum()
    }

    /// 全部片段破环次数之和。
    pub fn copy_cycle_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.stats.copy_cycles)
            .sum()
    }

    /// 全部片段分配器处理的值总数。
    pub fn allocated_values(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.stats.allocated_values)
            .sum()
    }

    /// 全部片段的溢出槽总数。
    pub fn spill_slot_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.frame.spill_slots.len() as u32)
            .sum()
    }

    /// 全部片段的溢出区字节数。
    pub fn spill_bytes(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.stats.spill_bytes)
            .sum()
    }

    /// 全部片段保存的 callee-saved GPR 总数。
    pub fn saved_gpr_count(&self) -> u32 {
        self.fragments
            .iter()
            .map(|fragment| fragment.frame.save_offsets.len() as u32)
            .sum()
    }

    /// 内存里的机器片段数。
    pub fn fragment_count(&self) -> u32 {
        to_u32(self.fragments.len())
    }

    /// 全部片段的公开视图。
    pub fn view(&self, stack_check_offset: u32) -> X64Fragments {
        X64Fragments {
            entry_symbol: self.entry_symbol.clone(),
            fragments: self
                .fragments
                .iter()
                .enumerate()
                .map(|(index, fragment)| {
                    X64Fragment::of(fragment, stack_check_offset, self.data_rewrite(index))
                })
                .collect(),
        }
    }

    /// 返回人类可读的世界 dump：摘要、逐片段与逐站点三行式。
    pub fn dump(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "x64 schema={} target={} fragments={} sites={} instructions={} bytes={} relocations={} cold-edges={} decode-bytes={} forms={} encoder={} fingerprint={}",
            self.schema,
            self.target.name(),
            self.fragment_count(),
            self.site_count(),
            self.instruction_count(),
            self.encoded_bytes(),
            self.relocation_count(),
            self.cold_edge_count(),
            self.decode_sequence_bytes(),
            self.contract.forms.len(),
            hex_lower(self.contract.fingerprint()),
            hex_lower(self.fingerprint)
        );
        let metadata = &self.metadata;
        let _ = writeln!(
            out,
            "x64-metadata stackmap={} unwind={} source={} functions={} safepoints={} maps={} unwind-functions={} landings={} sources={} fingerprint={}",
            metadata.stackmap_name,
            metadata.unwind_name,
            metadata.source_name,
            metadata.function_count,
            metadata.safepoint_count,
            metadata.map_count,
            metadata.unwind_function_count,
            metadata.landing_count,
            metadata.source_record_count,
            hex_lower(metadata.fingerprint)
        );
        out.push_str(&self.contract.dump());
        for fragment in &self.fragments {
            let _ = writeln!(
                out,
                "x64-fragment {} symbol={} symbols={} rel8={} hot={} cold={} bytes={} sites={} relocations={} fingerprint={}",
                hex_lower(fragment.instance),
                fragment.symbol,
                fragment.symbols.len(),
                fragment.rel8_count,
                fragment.hot_block_count,
                fragment.cold_block_count,
                fragment.bytes.len(),
                fragment.sites.len(),
                fragment.relocations.len(),
                hex_lower(fragment.fingerprint)
            );
            for site in &fragment.sites {
                let _ = writeln!(
                    out,
                    "x64-site {} {}.{} {} [{}] bytes={}..{} relocations={}..{} points={}..{}",
                    hex_lower(fragment.instance),
                    site.block,
                    site.instruction,
                    site.op,
                    site.line,
                    site.bytes.0,
                    site.bytes.1,
                    site.relocations.0,
                    site.relocations.1,
                    site.points.0,
                    site.points.1
                );
            }
            let frame = &fragment.frame;
            let _ = writeln!(
                out,
                "x64-frame {} size={} payload={} outgoing={} required={} entry={} leaf={} locals={} spills={} scratch={} saves={} checked={}",
                hex_lower(fragment.instance),
                frame.frame_size,
                frame.payload_bytes,
                frame.outgoing_bytes,
                frame.required_frame,
                frame.entry_required_frame,
                frame.max_leaf_reserve,
                frame.locals.len(),
                frame.spill_slots.len(),
                frame
                    .scratch_offset
                    .map_or_else(|| "none".to_owned(), |offset| offset.to_string()),
                frame.save_offsets.len(),
                frame.checked
            );
            let stats = &fragment.stats;
            let _ = writeln!(
                out,
                "x64-stats {} peak-gpr={} peak-xmm={} spill-slots={} spill-bytes={} spill-stores={} reloads={} rematerializations={} copy-moves={} copy-cycles={} call-sites={} safepoint-spills={} values={}",
                hex_lower(fragment.instance),
                stats.peak_live_gpr,
                stats.peak_live_xmm,
                stats.spill_slot_count,
                stats.spill_bytes,
                stats.spill_stores,
                stats.reloads,
                stats.rematerializations,
                stats.copy_moves,
                stats.copy_cycles,
                stats.call_sites,
                stats.safepoint_spills,
                stats.allocated_values
            );
            for value in &fragment.values {
                if value.root == 0 {
                    continue;
                }
                let place =
                    fragment
                        .value_segments(value)
                        .first()
                        .map_or(
                            "none",
                            |(_, _, location)| {
                                if *location < 0 { "slot" } else { "reg" }
                            },
                        );
                let _ = writeln!(
                    out,
                    "x64-root {} v={} root={} place={}",
                    hex_lower(fragment.instance),
                    value.value,
                    value.root,
                    place
                );
            }
            let outgoing = fragment.point_outgoing_roots.len();
            if outgoing > 0 {
                let _ = writeln!(
                    out,
                    "x64-outgoing {} n={outgoing}",
                    hex_lower(fragment.instance)
                );
            }
        }
        out
    }
}
/// 构建机器片段世界；`entry` 是 `MonoRoots` 里 `RootCategoryV1::Entry` 类别实例的键。
/// 常量数据池：把各 body 的局部数据块重新编号为**全局**下标并按内容去重。
///
/// `Symbol::Data` 的镜像符号名只由全局下标决定（`mangle::const_symbol`），所以下标必须全局唯一；
/// 而 `Body.data` 是每个 body 各自的局部表。组装 world 时统一重编号，并把被引用的字节登记成只读
/// blob（名字即 `const_symbol(全局下标)`）交给 writer 放进 `defined`。
///
/// 去重键取内容哈希：数据块是常量字节串，按内容寻址既能去重又不比逐字节比较，且与下标分配顺序
/// 解耦（同一内容在任意 body 里都落到同一下标）。
#[derive(Default)]
struct DataPool {
    /// 内容哈希 → 全局下标。
    interned: super::fast_key::HashMap32<u32>,
    /// 全局下标 → 字节。
    entries: Vec<Vec<u8>>,
}

impl DataPool {
    /// 吸收一个 body 的局部数据表并返回局部→全局下标改写表；无需改写时返回空 `Vec`（零堆分配），
    /// 彻底避免对共享 `Arc<FragmentPayload>` 触发 `Arc::make_mut` 深拷贝。
    /// 已安装片段在分区槽内缓存 `body.data` 的内容哈希，热编译免重复 BLAKE3。
    fn absorb(
        &mut self,
        body: &Body,
        body_fingerprint: [u8; 32],
        fragment: &FragmentPayload,
        cache: Option<&super::installed::X64PartitionSlots>,
        slot_index: Option<usize>,
    ) -> Result<Vec<u32>, Vec<Diagnostic>> {
        if body.data.is_empty() {
            return Ok(Vec::new());
        }
        let cached = cache
            .zip(slot_index)
            .and_then(|(c, idx)| super::installed::cached_data_hashes(c, idx, body_fingerprint))
            .filter(|hashes| hashes.len() == body.data.len());
        let mut computed_hashes = if cached.is_none() && cache.is_some() && slot_index.is_some() {
            Some(Vec::with_capacity(body.data.len()))
        } else {
            None
        };
        let mut rewrite = Vec::with_capacity(body.data.len());
        for (i, data) in body.data.iter().enumerate() {
            let key = match cached {
                Some(hashes) => hashes[i],
                None => {
                    let h = hash_domain(CONST_DATA_DOMAIN, &data.bytes);
                    if let Some(ref mut out) = computed_hashes {
                        out.push(h);
                    }
                    h
                }
            };
            let global = match self.interned.get(&key) {
                Some(global) => *global,
                None => {
                    let global = u32::try_from(self.entries.len())
                        .map_err(|_| vec![invalid("常量数据数量溢出")])?;
                    self.interned.insert(key, global);
                    self.entries.push(data.bytes.clone());
                    global
                }
            };
            rewrite.push(global);
        }
        if let (Some(cache), Some(slot), Some(hashes)) = (cache, slot_index, computed_hashes) {
            super::installed::store_data_hashes(
                cache,
                slot,
                body_fingerprint,
                hashes.into_boxed_slice(),
            );
        }
        let mut needs_rewrite = false;
        for relocation in &fragment.relocations {
            let RelocTarget::Lir(crate::lir::body::Symbol::Data(local)) = &relocation.target else {
                continue;
            };
            let global = usize::try_from(*local)
                .ok()
                .and_then(|local| rewrite.get(local).copied())
                .ok_or_else(|| vec![invalid("常量数据下标越界")])?;
            if global != *local {
                needs_rewrite = true;
            }
        }
        if !needs_rewrite {
            return Ok(Vec::new());
        }
        Ok(rewrite)
    }

    /// 全局数据池的镜像 blob 清单（附带原始全局下标供排序后建立 O(1) 索引）。
    fn into_tagged_blobs(self) -> Vec<(String, Vec<u8>, u32)> {
        self.entries
            .into_iter()
            .enumerate()
            .map(|(index, bytes)| {
                let index = u32::try_from(index).expect("常量数据下标适配 u32");
                (super::mangle::const_symbol(index), bytes, index)
            })
            .collect()
    }
}

/// 常量数据去重域；与 `mangle::data_key` 的输入（下标）不同，两者不会互相碰撞。
const CONST_DATA_DOMAIN: &str = "gugu-const-data-v1";

struct WorldRelocTables {
    type_descriptors: Vec<(String, u64)>,
    type_descriptor_keys: Vec<[u8; 32]>,
    globals: Vec<(String, u64)>,
    global_keys: Vec<[u8; 32]>,
    vtables: Vec<(String, Vec<u8>)>,
    vtable_keys: Vec<([u8; 32], [u8; 32])>,
    blob_relocations: Vec<BlobRelocation>,
}

/// 单遍扫描含世界级重定位的片段，同时收集类型描述符偏移、静态存储块尺寸与 vtable 只读 blob，
/// 保持各输出表与原三遍扫描完全一致的规范顺序。
fn collect_world_reloc_tables(
    fragments: &[Arc<FragmentPayload>],
    facts: &[super::installed::FragmentFacts],
    universe: &TypeUniverse,
) -> Result<WorldRelocTables, Vec<Diagnostic>> {
    let mut type_keys_set: super::fast_key::HashSet32 = Default::default();
    let mut global_blocks: super::fast_key::HashMap32<u64> = Default::default();
    let mut vtable_refs = std::collections::BTreeSet::<([u8; 32], [u8; 32])>::new();

    for (fragment, fact) in fragments.iter().zip(facts) {
        if !fact.has_world_reloc_tables {
            continue;
        }
        for relocation in &fragment.relocations {
            match &relocation.target {
                RelocTarget::Lir(lir::body::Symbol::TypeDescriptor(key)) => {
                    type_keys_set.insert(*key);
                }
                RelocTarget::Lir(lir::body::Symbol::Global { key, bytes, .. }) => {
                    let block = 8 + bytes;
                    if let Some(&previous) = global_blocks.get(key) {
                        if previous != block {
                            return Err(vec![invalid("同一个静态符号出现两种块尺寸")]);
                        }
                    } else {
                        global_blocks.insert(*key, block);
                    }
                }
                RelocTarget::Lir(lir::body::Symbol::Vtable {
                    interface,
                    concrete,
                }) => {
                    vtable_refs.insert((*interface, *concrete));
                }
                _ => {}
            }
        }
    }

    let mut type_descriptor_keys: Vec<[u8; 32]> = type_keys_set.into_iter().collect();
    // 32 字节原始键字典序与小写 64 hex 常量符号 `__gugu_const_<hex>` 字典序严格一致。
    type_descriptor_keys.sort_unstable_by(super::fast_key::cmp_bytes32);
    let mut type_descriptors = Vec::with_capacity(type_descriptor_keys.len());
    for &key in &type_descriptor_keys {
        let type_id = universe
            .type_id(&key)
            .ok_or_else(|| vec![invalid("类型描述符不在冻结类型表")])?;
        let name = super::mangle::mangle_symbol(&lir::body::Symbol::TypeDescriptor(key));
        type_descriptors.push((
            name,
            crate::runtime::gc_metadata_section::descriptor_offset(type_id),
        ));
    }

    let mut global_entries: Vec<([u8; 32], u64)> = global_blocks.into_iter().collect();
    // 32 字节原始键字典序与小写 64 hex 静态符号 `__gugu_static_<hex>` 字典序严格一致。
    global_entries.sort_unstable_by(|a, b| super::fast_key::cmp_bytes32(&a.0, &b.0));
    let mut globals = Vec::with_capacity(global_entries.len());
    let mut global_keys = Vec::with_capacity(global_entries.len());
    for (key, block) in global_entries {
        let name = super::mangle::mangle_symbol(&lir::body::Symbol::Global {
            key,
            thread_local: false,
            bytes: 0,
        });
        globals.push((name, block));
        global_keys.push(key);
    }

    let mut vtables = Vec::with_capacity(vtable_refs.len());
    let mut vtable_keys = Vec::with_capacity(vtable_refs.len());
    let mut blob_relocations = Vec::new();
    if !vtable_refs.is_empty() {
        let mut vtable_index = foldhash::HashMap::with_capacity_and_hasher(
            universe.vtables.len(),
            foldhash::fast::RandomState::default(),
        );
        for vtable in &universe.vtables {
            if let Some(record) = universe.records.get(vtable.concrete as usize) {
                vtable_index
                    .entry((vtable.interface, record.key))
                    .or_insert(vtable);
            }
        }
        for (interface, concrete) in vtable_refs {
            let vtable = *vtable_index
                .get(&(interface, concrete))
                .ok_or_else(|| vec![invalid("vtable 引用不在冻结类型表")])?;
            let name = super::mangle::mangle_symbol(&crate::lir::body::Symbol::Vtable {
                interface,
                concrete,
            });
            let bytes = vtable
                .methods
                .len()
                .checked_mul(8)
                .and_then(|bytes| bytes.checked_add(8))
                .ok_or_else(|| vec![invalid("vtable 尺寸溢出")])?;
            for (slot, method) in vtable.methods.iter().enumerate() {
                let instance =
                    crate::lir::vtable_shim::key(&interface, &concrete, &method.instance);
                blob_relocations.push(BlobRelocation {
                    blob: name.clone(),
                    offset: (8 + slot * 8) as u64,
                    symbol: super::mangle::mangle_instance(&instance),
                    kind: BlobRelocationKind::Absolute,
                });
            }
            let mut content = vec![0; bytes];
            content[..4].copy_from_slice(&vtable.concrete.to_le_bytes());
            vtables.push((name, content));
            vtable_keys.push((interface, concrete));
        }
    }

    Ok(WorldRelocTables {
        type_descriptors,
        type_descriptor_keys,
        globals,
        global_keys,
        vtables,
        vtable_keys,
        blob_relocations,
    })
}

enum TaggedBlobKind {
    Data(u32),
    Vtable(u32),
}

#[expect(
    clippy::too_many_arguments,
    reason = "代码生成需要 LIR、类型宇宙、运行时契约与 query 上下文"
)]
pub fn build(
    lir: &lir::Validated,
    universe: &TypeUniverse,
    raw: &RuntimeRawContractV1,
    target: TargetName,
    queries: &QueryEngine,
    sources: &SourceMap,
    entry: &[u8; 32],
    glues: RuntimeGlueBindings,
    functions: (&InstalledFunctions, Option<&RuntimePrebuiltV1>),
) -> Result<X64World, Vec<Diagnostic>> {
    let (contract, fragments, fragment_facts, cache, slot_indices) = fragments_with_slots(
        lir, universe, raw, target, queries, sources, &glues, functions,
    )?;
    let mut constants = DataPool::default();
    let mut data_rewrites = Vec::with_capacity(fragments.len());
    let mut entry_symbol = None;
    for (idx, (body, fragment)) in lir.bodies().iter().zip(&fragments).enumerate() {
        data_rewrites.push(constants.absorb(
            body,
            lir.body_fingerprint(idx),
            fragment,
            cache.as_deref(),
            slot_indices[idx],
        )?);
        if body.instance == *entry {
            entry_symbol = Some(fragment.symbol.clone());
        }
    }
    // 入口实例必然有 LIR body（它是闭世界根之一）；缺失说明入口没有走到选指。
    let entry_symbol = entry_symbol.ok_or_else(|| vec![invalid("入口实例没有机器片段")])?;
    let mut fs_native_mask = 0_u8;
    let mut has_type_records = false;
    let mut has_type_names = false;
    let mut has_bcrypt_iat = false;
    let mut fragment_abs64_relocs = 0_u64;
    for fact in &fragment_facts {
        fs_native_mask |= fact.fs_native_mask;
        has_type_records |= fact.has_type_records;
        has_type_names |= fact.has_type_names;
        has_bcrypt_iat |= fact.has_bcrypt_iat;
        fragment_abs64_relocs += u64::from(fact.abs64_reloc_count);
    }
    let (metadata, sorted_fragment_order) = super::metadata::build_with_cache(
        lir,
        &fragments,
        sources,
        target,
        raw,
        cache.as_deref(),
        &slot_indices,
        fs_native_mask,
    )?;
    let reloc_tables = collect_world_reloc_tables(&fragments, &fragment_facts, universe)?;
    let data_pool_len = constants.entries.len();
    let vtable_count = reloc_tables.vtables.len();
    let mut tagged_blobs: Vec<(String, Vec<u8>, TaggedBlobKind)> =
        Vec::with_capacity(data_pool_len + vtable_count);
    for (name, bytes, index) in constants.into_tagged_blobs() {
        tagged_blobs.push((name, bytes, TaggedBlobKind::Data(index)));
    }
    for (idx, (name, bytes)) in reloc_tables.vtables.into_iter().enumerate() {
        tagged_blobs.push((name, bytes, TaggedBlobKind::Vtable(to_u32(idx))));
    }
    tagged_blobs.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let mut constant_blobs = Vec::with_capacity(tagged_blobs.len());
    let mut const_blob_index = vec![0_u32; data_pool_len];
    let mut vtable_blob_index = vec![0_u32; vtable_count];
    for (pos, (name, bytes, tag)) in tagged_blobs.into_iter().enumerate() {
        match tag {
            TaggedBlobKind::Data(index) => const_blob_index[index as usize] = to_u32(pos),
            TaggedBlobKind::Vtable(index) => vtable_blob_index[index as usize] = to_u32(pos),
        }
        constant_blobs.push((name, bytes));
    }
    let native_exports = lir
        .exports()
        .iter()
        .map(|export| super::fs_native::exports::build(export, target))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| vec![invalid(&error)])?;
    let mut world = X64World {
        schema: CODEGEN_SCHEMA,
        target,
        contract,
        fragments,
        native_exports,
        cage_bytes: raw.compression().cage_bytes(),
        entry_symbol,
        metadata,
        glues,
        constants: constant_blobs,
        globals: reloc_tables.globals,
        blob_relocations: reloc_tables.blob_relocations,
        type_descriptors: reloc_tables.type_descriptors,
        data_rewrites,
        const_blob_index,
        type_descriptor_keys: reloc_tables.type_descriptor_keys,
        entry_instance: *entry,
        global_keys: reloc_tables.global_keys,
        vtable_keys: reloc_tables.vtable_keys,
        vtable_blob_index,
        fs_native_mask,
        has_type_records,
        has_type_names,
        has_bcrypt_iat,
        fragment_abs64_relocs,
        sorted_fragment_order,
        fragment_facts,
        fingerprint: [0; 32],
    };
    world.fingerprint = world_fingerprint(&world);
    Ok(world)
}

/// 逐 body 产出 absorb 之前的机器片段，与 `lir.bodies()` 同序；同时返回生成它们的 encoder 契约。
///
/// LIR 层从内建函数表安装的 body 安装录制的片段并跳过 `CodegenFragment` query；未录制本层的
/// 安装 body 与现算 body 一样走 query。两条路径的片段都经同一个 verifier 校验。
#[expect(
    clippy::too_many_arguments,
    reason = "片段生成需要 LIR、类型宇宙、运行时契约与 query 上下文"
)]
pub fn fragments(
    lir: &lir::Validated,
    universe: &TypeUniverse,
    raw: &RuntimeRawContractV1,
    target: TargetName,
    queries: &QueryEngine,
    sources: &SourceMap,
    glues: &RuntimeGlueBindings,
    functions: (&InstalledFunctions, Option<&RuntimePrebuiltV1>),
) -> Result<(EncoderContract, Vec<Arc<FragmentPayload>>), Vec<Diagnostic>> {
    let (contract, fragments, _, _, _) = fragments_with_slots(
        lir, universe, raw, target, queries, sources, glues, functions,
    )?;
    Ok((contract.clone(), fragments))
}

type FragmentsWithSlots = (
    &'static EncoderContract,
    Vec<Arc<FragmentPayload>>,
    Vec<super::installed::FragmentFacts>,
    Option<Arc<super::installed::X64PartitionSlots>>,
    Vec<Option<usize>>,
);

#[expect(
    clippy::too_many_arguments,
    reason = "片段生成需要 LIR、类型宇宙、运行时契约与 query 上下文"
)]
fn fragments_with_slots(
    lir: &lir::Validated,
    universe: &TypeUniverse,
    raw: &RuntimeRawContractV1,
    target: TargetName,
    queries: &QueryEngine,
    sources: &SourceMap,
    glues: &RuntimeGlueBindings,
    (installed, prebuilt): (&InstalledFunctions, Option<&RuntimePrebuiltV1>),
) -> Result<FragmentsWithSlots, Vec<Diagnostic>> {
    let contract = EncoderContract::cached(target.descriptor().cpu_baseline)
        .map_err(|error| vec![invalid(error.message())])?;
    let encoder = contract.fingerprint();
    let lir_fingerprint = lir.fingerprint();
    let entries = super::installed::entries(prebuilt, lir.optimization_goal())
        .map_err(|error| vec![error])?;
    let cache = super::installed::partition_cache(entries, target.name());
    let count = lir.bodies().len();
    let mut fragments = Vec::with_capacity(count);
    let mut fragment_facts = Vec::with_capacity(count);
    let mut slot_indices = Vec::with_capacity(count);
    for (index, (body, &from_table)) in lir.bodies().iter().zip(lir.installed()).enumerate() {
        let body_fingerprint = lir.body_fingerprint(index);
        let recorded = if from_table {
            super::installed::decode_cached(
                installed,
                entries,
                cache.as_deref(),
                body,
                body_fingerprint,
                encoder,
                glues,
            )
            .map_err(|error| locate_fragment_errors(vec![error], body, sources))?
        } else {
            None
        };
        if let Some(decoded) = recorded {
            if !decoded.prevalidated {
                validate_fragment(
                    &decoded.fragment,
                    body,
                    target,
                    encoder,
                    !decoded.fingerprint_verified,
                )
                .map_err(|errors| locate_fragment_errors(errors, body, sources))?;
                super::installed::mark_validated(
                    cache.as_deref(),
                    decoded.slot_index,
                    encoder,
                    body_fingerprint,
                );
            }
            fragments.push(decoded.fragment);
            fragment_facts.push(decoded.facts);
            slot_indices.push(Some(decoded.slot_index));
            continue;
        }
        let (fragment, fused_facts, fingerprint_verified) = fragment_query(
            lir_fingerprint,
            body,
            body_fingerprint,
            universe,
            raw,
            target,
            (encoder, contract),
            queries,
            sources,
            glues,
        )?;
        validate_fragment(&fragment, body, target, encoder, !fingerprint_verified)
            .map_err(|errors| locate_fragment_errors(errors, body, sources))?;
        let facts =
            fused_facts.unwrap_or_else(|| super::installed::FragmentFacts::compute(&fragment));
        fragments.push(Arc::new(fragment));
        fragment_facts.push(facts);
        slot_indices.push(None);
    }
    Ok((contract, fragments, fragment_facts, cache, slot_indices))
}

/// 按需录制一个已选中的函数；共用镜像编码和片段 verifier，不建立临时 query 缓存。
pub fn record_fragment(
    body: &Body,
    universe: &TypeUniverse,
    raw: &RuntimeRawContractV1,
    target: TargetName,
    contract: &EncoderContract,
    glues: &RuntimeGlueBindings,
) -> Result<FragmentPayload, Vec<Diagnostic>> {
    let encoder = contract.fingerprint();
    let fragment = assemble_fragment(body, universe, raw, target, encoder, contract, glues)?;
    validate_fragment(&fragment, body, target, encoder, false)?;
    Ok(fragment)
}

/// 经 `CodegenFragment` query 现算或取缓存的单个片段；返回 `(片段, 直读融合事实, 指纹是否已验证)`。
#[expect(
    clippy::too_many_arguments,
    reason = "query 键由 LIR 指纹、编码器契约与运行时契约共同组成"
)]
fn fragment_query(
    lir_fingerprint: [u8; 32],
    body: &Body,
    body_fingerprint: [u8; 32],
    universe: &TypeUniverse,
    raw: &RuntimeRawContractV1,
    target: TargetName,
    (encoder, contract): ([u8; 32], &EncoderContract),
    queries: &QueryEngine,
    sources: &SourceMap,
    glues: &RuntimeGlueBindings,
) -> Result<
    (
        FragmentPayload,
        Option<super::installed::FragmentFacts>,
        bool,
    ),
    Vec<Diagnostic>,
> {
    let key = QueryKey::new(
        QueryKind::CodegenFragment,
        CODEGEN_SCHEMA,
        fragment_key(
            lir_fingerprint,
            body,
            body_fingerprint,
            target,
            encoder,
            raw,
            universe,
            glues.defers_automatic_poll(&body.owner),
        ),
    );
    let mut fresh = None;
    let computed = queries.compute(key, |context| {
        for source in sources.snapshots() {
            context.record_dependency(
                QueryKey::new(QueryKind::SourceSnapshot, 1, source.logical_path()),
                source.content_hash(),
            );
        }
        context.record_dependency(
            QueryKey::new(QueryKind::BuildLir, lir::SCHEMA, lir_fingerprint),
            lir_fingerprint,
        );
        context.record_dependency(
            QueryKey::new(
                QueryKind::RuntimeRawModel,
                RAW_MODEL_SCHEMA,
                raw.fingerprint(),
            ),
            raw.fingerprint(),
        );
        let fragment = assemble_fragment(body, universe, raw, target, encoder, contract, glues)
            .map_err(|errors| store_errors(&locate_fragment_errors(errors, body, sources)))?;
        let bytes = crate::canonical::to_vec(&fragment).expect("机器片段编码");
        fresh = Some(fragment);
        Ok((bytes, Vec::new()))
    });
    let computed = computed
        .map_err(|error| locate_fragment_errors(restore_errors(error, sources), body, sources))?;
    match fresh {
        Some(fragment) => Ok((fragment, None, true)),
        None => {
            let payload = computed.payload();
            let (fragment, facts) = super::installed_decode::decode_fragment_with_facts(payload)
                .map_err(|()| {
                    locate_fragment_errors(
                        vec![invalid("缓存机器片段不是合法 schema")],
                        body,
                        sources,
                    )
                })?;
            let verified = super::installed::raw_fingerprint(payload, &fragment.fingerprint)
                .is_some_and(|computed_fp| computed_fp == fragment.fingerprint);
            if !verified {
                return Err(locate_fragment_errors(
                    vec![invalid("机器片段指纹与内容不一致")],
                    body,
                    sources,
                ));
            }
            Ok((fragment, Some(facts), true))
        }
    }
}

fn locate_fragment_errors(
    errors: Vec<Diagnostic>,
    body: &Body,
    sources: &SourceMap,
) -> Vec<Diagnostic> {
    let location = body
        .source_scopes
        .first()
        .map(|scope| &scope.location)
        .or_else(|| {
            body.blocks
                .get(body.entry.index())
                .map(|block| &block.source.location)
        });
    errors
        .into_iter()
        .map(|error| match location.filter(|_| error.span().is_none()) {
            Some(location) => error.with_span(location.span(sources)),
            None => error,
        })
        .collect()
}

/// 单个实例的片段 query key。
#[expect(
    clippy::too_many_arguments,
    reason = "片段键覆盖 LIR 指纹、body 身份、目标、编码器与运行时契约"
)]
fn fragment_key(
    lir_fingerprint: [u8; 32],
    body: &Body,
    body_fingerprint: [u8; 32],
    target: TargetName,
    encoder: [u8; 32],
    raw: &RuntimeRawContractV1,
    universe: &TypeUniverse,
    defer_poll: bool,
) -> [u8; 32] {
    let mut canonical = Vec::with_capacity(32 * 8 + 16);
    canonical.push(u8::from(defer_poll));
    canonical.extend_from_slice(&lir_fingerprint);
    canonical.extend_from_slice(&body.instance);
    canonical.extend_from_slice(&body_fingerprint);
    canonical.extend_from_slice(target.name().as_bytes());
    canonical.extend_from_slice(&encoder);
    canonical.extend_from_slice(&raw.scheduler().fingerprint());
    canonical.extend_from_slice(&raw.coroutine().fingerprint());
    canonical.extend_from_slice(&universe.fingerprint);
    canonical.extend_from_slice(&contract::LOWERING_REVISION.to_le_bytes());
    canonical.extend_from_slice(&contract::ALLOCATION_REVISION.to_le_bytes());
    canonical.extend_from_slice(&contract::METADATA_REVISION.to_le_bytes());
    hash_domain(FRAGMENT_KEY_DOMAIN, &canonical)
}

/// 绑定实例的函数体符号改为 runtime glue 名；其余维持实例 mangling。
pub(super) fn fragment_symbol(body: &Body, allocated: &str, glues: &RuntimeGlueBindings) -> String {
    match glues.glue_of_instance(&body.instance) {
        Some(glue) => super::mangle::runtime_cached(glue).to_owned(),
        None => allocated.to_owned(),
    }
}

fn world_fingerprint(world: &X64World) -> [u8; 32] {
    struct BufHasher {
        buf: [u8; 4096],
        pos: usize,
        hasher: blake3::Hasher,
    }
    impl BufHasher {
        #[inline(always)]
        fn push(&mut self, bytes: &[u8]) {
            if self.pos + bytes.len() > self.buf.len() {
                self.flush_slow(bytes);
                return;
            }
            self.buf[self.pos..self.pos + bytes.len()].copy_from_slice(bytes);
            self.pos += bytes.len();
        }

        #[cold]
        #[inline(never)]
        fn flush_slow(&mut self, bytes: &[u8]) {
            self.hasher.update(&self.buf[..self.pos]);
            self.pos = 0;
            if bytes.len() >= self.buf.len() {
                self.hasher.update(bytes);
                return;
            }
            self.buf[..bytes.len()].copy_from_slice(bytes);
            self.pos = bytes.len();
        }
    }

    let mut out = BufHasher {
        buf: [0_u8; 4096],
        pos: 0,
        hasher: blake3::Hasher::new_derive_key(WORLD_DOMAIN),
    };
    out.push(&world.schema.to_le_bytes());
    out.push(world.target.name().as_bytes());
    out.push(&world.cage_bytes.to_le_bytes());
    if world.native_exports.is_empty() {
        out.push(&0_u64.to_le_bytes());
    } else {
        let encoded = crate::canonical::to_vec(&world.native_exports).expect("原生导出编码");
        out.push(&encoded);
    }
    for (name, bytes) in &world.constants {
        out.push(name.as_bytes());
        out.push(bytes);
    }
    for (name, offset) in &world.type_descriptors {
        out.push(name.as_bytes());
        out.push(&offset.to_le_bytes());
    }
    for (name, bytes) in &world.globals {
        out.push(name.as_bytes());
        out.push(&bytes.to_le_bytes());
    }
    for relocation in &world.blob_relocations {
        out.push(relocation.blob.as_bytes());
        out.push(&relocation.offset.to_le_bytes());
        out.push(relocation.symbol.as_bytes());
        out.push(&[relocation.kind as u8]);
    }
    out.push(&world.contract.fingerprint());
    for fragment in &world.fragments {
        out.push(&fragment.instance);
        out.push(&fragment.fingerprint);
    }
    out.push(&world.glues.fingerprint());
    out.push(&world.metadata.fingerprint);
    if out.pos > 0 {
        out.hasher.update(&out.buf[..out.pos]);
    }
    *out.hasher.finalize().as_bytes()
}

/// select → layout → encode 整函数片段。
fn assemble_fragment(
    body: &Body,
    universe: &TypeUniverse,
    raw: &RuntimeRawContractV1,
    target: TargetName,
    encoder: [u8; 32],
    contract: &EncoderContract,
    glues: &RuntimeGlueBindings,
) -> Result<FragmentPayload, Vec<Diagnostic>> {
    let selected = select::select_body_with_poll(
        body,
        universe,
        raw,
        target,
        glues.defers_automatic_poll(&body.owner),
    )
    .map_err(|error| vec![invalid(&format!("{} 的指令选择失败：{error}", body.name))])?;
    verify::verify_function_sequence(&selected.sequence, contract.baseline)
        .map_err(|error| vec![invalid(&format!("{} 的选指序列非法：{error}", body.name))])?;
    let allocated = alloc::allocate(body, selected, target, raw)?;
    let assembled = assemble(&allocated.sequence)
        .map_err(|error| vec![invalid(&format!("{} 的片段编码失败：{error}", body.name))])?;
    let mut sites = Vec::new();
    let mut site_u32_pool = Vec::new();
    let mut site_cold_edges = Vec::new();
    let mut inst_cursor = 0_usize;
    let mut site_ordinal = 0_usize;
    for block in &allocated.blocks {
        for site in &block.sites {
            sites.push(site_payload(
                body,
                block.id.0,
                site.instruction,
                site.op,
                &site.lowered,
                allocated.sites.get(site_ordinal),
                &assembled,
                &mut inst_cursor,
                &mut site_u32_pool,
                &mut site_cold_edges,
            ));
            site_ordinal += 1;
        }
        let term_index = body.blocks[block.id.index()].instructions.end;
        sites.push(site_payload(
            body,
            block.id.0,
            term_index,
            terminator_name(&body.blocks[block.id.index()].terminator),
            &block.terminator,
            allocated.sites.get(site_ordinal),
            &assembled,
            &mut inst_cursor,
            &mut site_u32_pool,
            &mut site_cold_edges,
        ));
        site_ordinal += 1;
    }
    fill_relocation_ranges(&mut sites, &assembled.relocations);
    let mut point_outgoing_roots = Vec::new();
    let points: Vec<PointPayload> = allocated
        .points
        .iter()
        .map(|point| {
            let start = to_u32(point_outgoing_roots.len());
            point_outgoing_roots.extend(
                point
                    .outgoing_roots
                    .iter()
                    .map(|root| (root.value, root.root, root.offset)),
            );
            let end = to_u32(point_outgoing_roots.len());
            PointPayload {
                site: point.site,
                kind: point.kind.code(),
                use_slot: point.use_slot,
                def_slot: point.def_slot,
                clobber_gpr: point.mask.gpr,
                clobber_xmm: point.mask.xmm,
                pointer_spill: point.pointer_spill,
                outgoing_roots: (start, end),
            }
        })
        .collect();
    let mut value_segments = Vec::with_capacity(allocated.values.len().saturating_mul(2));
    let values: Vec<ValuePayload> = allocated
        .values
        .iter()
        .map(|v| ValuePayload::of(v, &mut value_segments))
        .collect();
    let mut fragment = FragmentPayload {
        schema: CODEGEN_SCHEMA,
        target: target.name().to_owned(),
        instance: body.instance,
        encoder_fingerprint: encoder,
        symbol: fragment_symbol(body, &allocated.symbol, glues),
        symbols: reference_symbols(&assembled.relocations),
        rel8_count: allocated.rel8_count,
        hot_block_count: to_u32(
            allocated
                .layout
                .blocks
                .iter()
                .filter(|block| block.hot)
                .count(),
        ),
        cold_block_count: to_u32(
            allocated
                .layout
                .blocks
                .iter()
                .filter(|block| !block.hot)
                .count(),
        ),
        abi_integer_args: allocated.abi.integer_args,
        abi_float_args: allocated.abi.float_args,
        abi_stack_slots: allocated.abi.stack_slots,
        sret: allocated.abi.sret,
        frame: FramePayload::of(&allocated),
        points,
        values,
        stats: StatsPayload::of(&allocated),
        sites,
        bytes: assembled.bytes,
        relocations: assembled.relocations,
        fingerprint: [0; 32],
        point_outgoing_roots: point_outgoing_roots.into_boxed_slice(),
        value_segments: value_segments.into_boxed_slice(),
        site_u32_pool: site_u32_pool.into_boxed_slice(),
        site_constraints: Box::from([]),
        site_cold_edges: site_cold_edges.into_boxed_slice(),
    };
    fragment.fingerprint = fragment.compute_fingerprint();
    Ok(fragment)
}

fn terminator_name(terminator: &lir::body::Terminator) -> &'static str {
    match terminator {
        lir::body::Terminator::Jump(_) => "Jump",
        lir::body::Terminator::Branch { .. } => "Branch",
        lir::body::Terminator::Switch { .. } => "Switch",
        lir::body::Terminator::Invoke { .. } => "Invoke",
        lir::body::Terminator::Return { .. } => "Return",
        lir::body::Terminator::ResumePanic { .. } => "ResumePanic",
        lir::body::Terminator::TailCall { .. } => "TailCall",
        lir::body::Terminator::Trap { .. } => "Trap",
        lir::body::Terminator::Unreachable { .. } => "Unreachable",
    }
}

/// 片段引用的内部符号名：按 mangled 文本升序去重。镜像规划按这份集合检查内部符号冲突，
/// 不必再从重定位现场二次推导符号文本。
fn reference_symbols(relocations: &[Relocation]) -> Vec<String> {
    let mut symbols: Vec<String> = relocations
        .iter()
        .filter_map(|relocation| match &relocation.target {
            RelocTarget::Lir(symbol) => Some(super::mangle::mangle_symbol(symbol)),
            RelocTarget::Cold(_) | RelocTarget::CageControl => None,
        })
        .collect();
    symbols.sort_unstable();
    symbols.dedup();
    symbols
}

/// 内部符号形状：`__gugu_<kind>_<64 lowercase hex>`；C 名不加该前缀，不参与检查。
fn internal_symbol_shape(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("__gugu_") else {
        return false;
    };
    let Some((kind, hex)) = rest.rsplit_once('_') else {
        return false;
    };
    matches!(
        kind,
        "fn" | "static" | "vtable" | "glue" | "runtime" | "const" | "veneer"
    ) && hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[expect(
    clippy::too_many_arguments,
    reason = "站点 payload 需要来源、位置、点位、已编码字节与片段级扁平池"
)]
fn site_payload(
    body: &Body,
    block: u32,
    instruction: u32,
    op: &str,
    lowered: &Lowered,
    points: Option<&alloc::SitePoints>,
    assembled: &super::inst::Assembled,
    inst_cursor: &mut usize,
    u32_pool: &mut Vec<u32>,
    cold_edges_pool: &mut Vec<ColdEdge>,
) -> SitePayload {
    let code_len = to_u32(assembled.bytes.len());
    let (call_return_pcs, morestack_pc) = call_pcs(lowered, assembled, *inst_cursor, code_len);
    let start_off = assembled
        .instruction_offsets
        .get(*inst_cursor)
        .map(|(_, offset)| *offset)
        .unwrap_or(code_len);
    let count = lowered.sequence.instructions.len();
    *inst_cursor = inst_cursor.saturating_add(count);
    let end_off = assembled
        .instruction_offsets
        .get(*inst_cursor)
        .map(|(_, offset)| *offset)
        .unwrap_or_else(|| to_u32(assembled.bytes.len()));
    let inst = body
        .instructions
        .get(usize::try_from(instruction).expect("指令编号适配 usize"));
    let op_start = to_u32(u32_pool.len());
    if let Some(inst) = inst {
        u32_pool.extend(body.args(&inst.arguments).iter().map(|value| value.0));
    }
    let op_end = to_u32(u32_pool.len());
    let res_start = op_end;
    if let Some(inst) = inst {
        u32_pool.extend(inst.results.start..inst.results.end);
    }
    let res_end = to_u32(u32_pool.len());
    let ce_start = to_u32(cold_edges_pool.len());
    for inst in &lowered.sequence.instructions {
        for operand in &inst.operands {
            if let Operand::Reloc(RelocTarget::Cold(edge), _) = operand {
                cold_edges_pool.push(edge.clone());
            }
        }
    }
    let ce_end = to_u32(cold_edges_pool.len());
    let points = points
        .map(|points| (points.points.start, points.points.end))
        .unwrap_or((0, 0));
    SitePayload {
        block,
        instruction,
        op: op.to_owned(),
        operands: (op_start, op_end),
        results: (res_start, res_end),
        line: site_line(&lowered.sequence).into_boxed_str(),
        bytes: (start_off, end_off),
        relocations: (0, 0),
        instructions: to_u32(count),
        constraints: (0, 0),
        cold_edges: (ce_start, ce_end),
        clobbers: (lowered.clobbers.gpr, lowered.clobbers.xmm),
        points,
        call_return_pcs: SmallU32::from(call_return_pcs),
        morestack_pc,
    }
}

/// 站点内调用的返回 PC 集合。`morestack_or_poll` 单独记下，供入口检查使用。
fn call_pcs(
    lowered: &Lowered,
    assembled: &super::inst::Assembled,
    inst_cursor: usize,
    code_len: u32,
) -> (Vec<u32>, Option<u32>) {
    static MORESTACK: OnceLock<lir::body::Symbol> = OnceLock::new();
    let morestack = MORESTACK.get_or_init(|| super::mangle::runtime_symbol("morestack_or_poll"));
    let mut call_returns = Vec::new();
    let mut morestack_pc = None;
    for (offset, instruction) in lowered.sequence.instructions.iter().enumerate() {
        if table::form(instruction.form).mnemonic != "call" {
            continue;
        }
        let next_index = inst_cursor + offset + 1;
        let next = assembled
            .instruction_offsets
            .get(next_index)
            .map(|(_, byte)| *byte)
            .unwrap_or(code_len);
        if next >= code_len {
            continue;
        }
        if call_returns.last() != Some(&next) {
            call_returns.push(next);
        }
        let targets_morestack = instruction.operands.iter().any(|operand| match operand {
            Operand::Reloc(RelocTarget::Lir(symbol), _)
            | Operand::Rip(RelocTarget::Lir(symbol), _) => symbol == morestack,
            _ => false,
        });
        if targets_morestack {
            morestack_pc = Some(next);
        }
    }
    (call_returns, morestack_pc)
}

fn fill_relocation_ranges(sites: &mut [SitePayload], relocations: &[Relocation]) {
    let mut index = 0_usize;
    for site in sites {
        let start = index;
        while index < relocations.len()
            && relocations[index].offset >= site.bytes.0
            && relocations[index].offset < site.bytes.1
        {
            index += 1;
        }
        site.relocations = (to_u32(start), to_u32(index));
    }
}

/// 校验片段与当前输入、站点结构与指纹自洽。
fn validate_fragment(
    fragment: &FragmentPayload,
    body: &Body,
    target: TargetName,
    encoder: [u8; 32],
    verify_fingerprint: bool,
) -> Result<(), Vec<Diagnostic>> {
    if fragment.schema != CODEGEN_SCHEMA
        || fragment.target != target.name()
        || fragment.instance != body.instance
        || fragment.encoder_fingerprint != encoder
    {
        return Err(vec![invalid("机器片段没有绑定当前输入、目标或编码规则")]);
    }
    if verify_fingerprint && fragment.fingerprint != fragment.compute_fingerprint() {
        return Err(vec![invalid("机器片段指纹与内容不一致")]);
    }
    let block_order = super::layout::schedule_block_ids(body);
    let expected_len: usize = block_order
        .iter()
        .map(|block_id| {
            let data = &body.blocks[block_id.index()];
            (data.instructions.end - data.instructions.start) as usize + 1
        })
        .sum();
    if fragment.sites.len() != expected_len {
        return Err(vec![invalid("机器片段站点数与 LIR 不匹配")]);
    }
    let mut cursor = 0_u32;
    let mut relocation_cursor = 0_u32;
    let mut site_iter = fragment.sites.iter();
    for block_id in block_order {
        let data = &body.blocks[block_id.index()];
        for instruction in data.instructions.start..=data.instructions.end {
            let site = site_iter.next().expect("站点数已前置校验");
            if site.block != block_id.0 || site.instruction != instruction {
                return Err(vec![invalid("机器片段站点顺序与 LIR 不匹配")]);
            }
            if site.bytes.0 != cursor || site.bytes.1 < site.bytes.0 {
                return Err(vec![invalid("机器片段站点字节范围不连续")]);
            }
            cursor = site.bytes.1;
            if site.relocations.0 != relocation_cursor || site.relocations.1 < site.relocations.0 {
                return Err(vec![invalid("机器片段站点重定位范围不连续")]);
            }
            relocation_cursor = site.relocations.1;
            if fragment.site_constraints(site).iter().any(|constraint| {
                constraint.offset < site.bytes.0 || constraint.offset >= site.bytes.1
            }) {
                return Err(vec![invalid("机器片段的寄存器约束偏移越过站点范围")]);
            }
        }
    }
    if cursor != to_u32(fragment.bytes.len())
        || relocation_cursor != to_u32(fragment.relocations.len())
    {
        return Err(vec![invalid("机器片段字节或重定位总数与站点范围不一致")]);
    }
    if !fragment
        .relocations
        .windows(2)
        .all(|pair| pair[0].offset <= pair[1].offset)
    {
        return Err(vec![invalid("机器片段重定位没有按字段偏移升序")]);
    }
    match verify_fragment_symbols(&fragment.symbols, &fragment.relocations) {
        SymbolVerifyResult::Ok => Ok(()),
        SymbolVerifyResult::Mismatch => Err(vec![invalid("机器片段符号集合与重定位不一致")]),
        SymbolVerifyResult::BadInternalShape => {
            Err(vec![invalid("机器片段内部符号不是 __gugu_<kind>_<64 hex>")])
        }
    }
}

enum SymbolVerifyResult {
    Ok,
    Mismatch,
    BadInternalShape,
}

/// 零逐条分配核对 `symbols` 是否严格等于 `relocations` 引用的去重升序 LIR 符号集合，
/// 并同步校验所有 `__gugu_` 内部符号形态（非 `External` 变体由 `mangle_symbol` 恒定生成合法形态）。
fn verify_fragment_symbols(symbols: &[String], relocations: &[Relocation]) -> SymbolVerifyResult {
    if !symbols.windows(2).all(|pair| pair[0] < pair[1]) {
        return SymbolVerifyResult::Mismatch;
    }
    let count = symbols.len();
    let mut mask = 0_u64;
    let mut seen_vec = if count > 64 {
        vec![false; count]
    } else {
        Vec::new()
    };
    let mut bad_internal_shape = false;
    let mut scratch = String::new();
    let mut prev_target: Option<(&crate::lir::body::Symbol, usize)> = None;
    for relocation in relocations {
        let RelocTarget::Lir(symbol) = &relocation.target else {
            continue;
        };
        let index = if let Some((prev_sym, prev_idx)) = prev_target
            && prev_sym == symbol
        {
            prev_idx
        } else {
            let name = super::mangle::mangle_symbol_into(symbol, &mut scratch);
            let Ok(index) = symbols.binary_search_by(|candidate| candidate.as_str().cmp(name))
            else {
                return SymbolVerifyResult::Mismatch;
            };
            if matches!(symbol, crate::lir::body::Symbol::External { .. })
                && name.starts_with("__gugu_")
                && !internal_symbol_shape(name)
            {
                bad_internal_shape = true;
            }
            prev_target = Some((symbol, index));
            index
        };
        if count <= 64 {
            mask |= 1_u64 << index;
        } else {
            seen_vec[index] = true;
        }
    }
    let matched = if count <= 64 {
        let full = if count == 64 {
            u64::MAX
        } else {
            (1_u64 << count) - 1
        };
        mask == full
    } else {
        seen_vec.into_iter().all(|seen| seen)
    };
    if !matched {
        return SymbolVerifyResult::Mismatch;
    }
    if bad_internal_shape {
        return SymbolVerifyResult::BadInternalShape;
    }
    SymbolVerifyResult::Ok
}

/// 稳定文本渲染：`L0:` 标签前缀、`; ` 分隔、`lock ` 前缀与操作数记忆。
fn site_line(sequence: &Sequence) -> String {
    let mut out = String::new();
    for (index, instruction) in sequence.instructions.iter().enumerate() {
        if !out.is_empty() {
            out.push_str("; ");
        }
        let position = to_u32(index);
        for label in sequence
            .labels
            .iter()
            .filter(|definition| definition.at == position)
        {
            let _ = write!(out, "L{}: ", label.label.0);
        }
        if instruction.lock {
            out.push_str("lock ");
        }
        let form = table::form(instruction.form);
        out.push_str(form.mnemonic);
        for (position, operand) in instruction.operands.iter().enumerate() {
            out.push(if position == 0 { ' ' } else { ',' });
            render_operand(&mut out, operand);
        }
    }
    out
}

/// 渲染一个操作数。
fn render_operand(out: &mut String, operand: &Operand) {
    match operand {
        Operand::Reg(Reg::Gpr(gpr)) => out.push_str(gpr.name()),
        Operand::Reg(Reg::Xmm(xmm)) => out.push_str(xmm.name()),
        Operand::Reg(Reg::Virtual(id)) => {
            let _ = write!(out, "v{id}");
        }
        Operand::Imm(value) => {
            let _ = write!(out, "0x{value:x}");
        }
        Operand::Mem(mem) => {
            out.push('[');
            let mut separator = "";
            if let Some(base) = mem.base {
                render_register(out, base);
                separator = " + ";
            }
            if let Some(index) = mem.index {
                out.push_str(separator);
                render_register(out, index);
                if mem.scale != super::inst::Scale::One {
                    let _ = write!(out, " * {}", 1_u8 << mem.scale.shift());
                }
                separator = " + ";
            }
            if mem.disp != 0 || separator.is_empty() {
                if separator.is_empty() {
                    let _ = write!(out, "{}", mem.disp);
                } else {
                    let _ = write!(out, "{:+}", mem.disp);
                }
            }
            out.push(']');
        }
        Operand::Rip(target, addend) => {
            let _ = write!(out, "[rip+");
            render_target(out, target);
            let _ = write!(out, "{addend:+}]");
        }
        Operand::Reloc(target, kind) => {
            out.push_str("reloc(");
            render_target(out, target);
            out.push(':');
            out.push_str(match kind {
                RelocKind::PcRel32 => "pc-rel32",
                RelocKind::Abs64 => "abs64",
                RelocKind::Rva32 => "rva32",
            });
            out.push(')');
        }
        Operand::Label(label) => {
            let _ = write!(out, "L{}", label.0);
        }
    }
}

fn render_register(out: &mut String, reg: Reg) {
    match reg {
        Reg::Gpr(gpr) => out.push_str(gpr.name()),
        Reg::Xmm(xmm) => out.push_str(xmm.name()),
        Reg::Virtual(id) => {
            let _ = write!(out, "v{id}");
        }
    }
}

fn render_target(out: &mut String, target: &RelocTarget) {
    match target {
        RelocTarget::CageControl => out.push_str("ctl"),
        RelocTarget::Cold(edge) => {
            out.push_str("cold:");
            out.push_str(match edge.kind {
                ColdEdgeKind::CompressionDecodeRejected => "compression-decode-rejected",
                ColdEdgeKind::Trap => "trap",
            });
        }
        RelocTarget::Lir(symbol) => render_symbol(out, symbol),
    }
}

fn render_symbol(out: &mut String, symbol: &lir::body::Symbol) {
    match symbol {
        lir::body::Symbol::Instance(key) => {
            let _ = write!(out, "instance:{}", short(key));
        }
        lir::body::Symbol::FunctionAdapter { target, .. } => {
            let _ = write!(out, "function-adapter:{}", short(target));
        }
        lir::body::Symbol::External { name, .. } => {
            let _ = write!(out, "extern:{name}");
        }
        lir::body::Symbol::Global { thread_local, .. } => {
            out.push_str(if *thread_local {
                "global:tls"
            } else {
                "global:data"
            });
        }
        lir::body::Symbol::TypeDescriptor(key) => {
            let _ = write!(out, "type-descriptor:{}", short(key));
        }
        lir::body::Symbol::TypeRecords => out.push_str("type-records"),
        lir::body::Symbol::TypeNames => out.push_str("type-names"),
        lir::body::Symbol::Vtable { interface, .. } => {
            let _ = write!(out, "vtable:{}", short(interface));
        }
        lir::body::Symbol::Data(index) => {
            let _ = write!(out, "data:{index}");
        }
    }
}

/// 片段里的站点数、字节数等都需要 `u32`；超出上界说明片段规模非法。
fn to_u32(value: usize) -> u32 {
    u32::try_from(value).expect("机器片段规模适配 u32")
}

fn hex_lower(bytes: [u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn short(bytes: &[u8; 32]) -> String {
    hex_lower(*bytes)[..8].to_owned()
}

fn invalid(message: &str) -> Diagnostic {
    invalid_metadata(message)
}

pub fn invalid_metadata(message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::BackendInvariant, message, None)
}
