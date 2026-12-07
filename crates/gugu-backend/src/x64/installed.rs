//! 内建函数表的 x64 层：录制 absorb 之前的片段 payload，安装时跳过 `CodegenFragment` query。
//!
//! 片段是 body、目标、encoder 与 runtime 布局常量的函数：runtime raw 契约里 lowering 读取的
//! processor/协程偏移由 verifier 钉在 `offset_of!` 常量上，与本 world 的需求无关；
//! `TypeDescriptor`、常量数据与调用目标都以符号重定位留到 world 级解析。唯一读本 world 的是
//! `GcAlloc` / `RegionAlloc` 的 TypeId 立即数（类型宇宙稠密编号），这类 body 不录制本层。
//!
//! 只有 LIR 层同样安装的 body 才安装本层：安装 body 与录制时 codegen 消费的 body 逐字节相同，
//! 压缩策略不同而现算 LIR 的实例照常现算片段，这是确定的分区而不是回退。

use std::sync::{Arc, Mutex, OnceLock};

use super::codegen::{FRAGMENT_DOMAIN, FragmentPayload, invalid_metadata as invalid};
use super::contract;
use super::glue::RuntimeGlueBindings;
use super::inst::RelocTarget;
use super::unwind::Landing;
use crate::Diagnostic;
use crate::lir::body::{Body, Op, Symbol};
use crate::runtime::{RuntimeFunctionArtifactV1, RuntimePrebuiltV1};
use gugu_gir::functions::InstalledFunctions;

/// 层名前缀：`function_revisions` 里属于本层的条目。
const LAYER: &str = "x64.";

/// 进程内仅驻留 1 份当前活跃目标的不可变 x64 分区缓存：
/// 同目标热编译 100% 命中，跨目标编译（如 Linux → Windows）先释放旧分区再分配新分区，避免双份 ~18 MiB 常驻推高 RSS。
const X64_PARTITION_CACHE_CAPACITY: usize = 1;

/// 预编码并已校验的规范 x64 stackmap map 记录，分区内按字节去重共享 `Arc`。
pub(super) struct InternedMapRecord {
    pub bytes: Box<[u8]>,
    pub max_slot: Option<u32>,
    pub max_init_word: Option<u32>,
    pub has_registers: bool,
    pub has_compressed: bool,
    /// 分区池内的稠密唯一编号（非池化记录为 `u32::MAX`），供栈图编码 O(1) 数组查表去重。
    pub pool_id: u32,
}

/// 紧凑的已校验安全点记录（无 5×`Vec<u64>` 堆分配），可直接流式写出 `GUGUSM01`。
#[derive(Clone)]
pub(super) struct CompactSafepoint {
    pub pc_offset: u32,
    pub kind: u8,
    pub flags: u8,
    pub map: Arc<InternedMapRecord>,
}

/// 已解析的单条源码站点记录；`source == u32::MAX` 表示 `<synthetic>` 虚拟源。
#[derive(Clone, Copy)]
pub(super) struct CachedSourceSite {
    pub pc_start: u32,
    pub pc_end: u32,
    pub source: u32,
    pub line: u32,
    pub column: u32,
    pub flags: u8,
}

/// 单源文件函数的预编码 `GUGUSRC2` 块头：块内除首条游程 `file_id` 外的全部 ULEB/zigzag 字节在热编译间恒定不变。
#[derive(Clone, Copy)]
pub(super) struct PreEncodedSourceBlock {
    pub pc_start: u32,
    pub max_end: u32,
    pub prefix_end: u32,
    /// 首游程不含 `file_id` 变更位（bit 2）的 tag 值。
    pub first_tag_no_file: u64,
    pub rest_start: u32,
    pub rest_end: u32,
}

/// 已安装片段缓存的源码数据：绝大多数单源文件函数直接存预编码块，仅多文件或非法站点回退到原始站点表。
pub(super) enum CachedSourceData {
    Empty,
    PreEncoded {
        source: u32,
        record_count: u32,
        blocks: Box<[PreEncodedSourceBlock]>,
        rest_bytes: Box<[u8]>,
    },
    Sites(Box<[CachedSourceSite]>),
}

/// 已安装片段的纯静态摘要统计（首次解码时算一次，热路径免扫全部站点与重定位）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct FragmentFacts {
    pub instruction_count: u32,
    pub cold_edge_count: u32,
    pub decode_sequence_bytes: u32,
    pub abs64_reloc_count: u32,
    pub fs_native_mask: u8,
    pub has_type_records: bool,
    pub has_type_names: bool,
    pub has_world_reloc_tables: bool,
    pub has_bcrypt_iat: bool,
    /// `fragment.symbol == mangle_instance(&fragment.instance)` 的静态缓存结果，免除热路径重复 hex 展开比对。
    pub is_instance_symbol: bool,
    /// `fragment.symbols` 中 `__gugu_runtime_*` 符号的紧凑闭开区间 `(start, end)`；
    /// `end == u16::MAX` 表示超出紧凑表示范围，需回退全表扫描。
    pub runtime_symbols_range: (u16, u16),
}

impl FragmentFacts {
    pub(super) fn compute(fragment: &FragmentPayload) -> Self {
        let mut instruction_count = 0_u32;
        let mut cold_edge_count = 0_u32;
        let mut decode_sequence_bytes = 0_u32;
        for site in &fragment.sites {
            instruction_count = instruction_count.saturating_add(site.instructions);
            cold_edge_count =
                cold_edge_count.saturating_add(site.cold_edges.1.saturating_sub(site.cold_edges.0));
            if site.op == "DecodeCompressedRef" {
                decode_sequence_bytes =
                    decode_sequence_bytes.saturating_add(site.bytes.1 - site.bytes.0);
            }
        }
        let mut abs64_reloc_count = 0_u32;
        let mut fs_native_mask = 0_u8;
        let mut has_type_records = false;
        let mut has_type_names = false;
        let mut has_world_reloc_tables = false;
        let mut has_bcrypt_iat = false;
        for relocation in &fragment.relocations {
            if relocation.kind == super::inst::RelocKind::Abs64 {
                abs64_reloc_count = abs64_reloc_count.saturating_add(1);
            }
            match &relocation.target {
                RelocTarget::Lir(Symbol::TypeRecords) => has_type_records = true,
                RelocTarget::Lir(Symbol::TypeNames) => has_type_names = true,
                RelocTarget::Lir(
                    Symbol::TypeDescriptor(_) | Symbol::Global { .. } | Symbol::Vtable { .. },
                ) => has_world_reloc_tables = true,
                RelocTarget::Lir(Symbol::External { key, name }) => {
                    if name == "__gugu_iat_BCryptGenRandom" {
                        has_bcrypt_iat = true;
                    } else if name.starts_with("__gugu_runtime_") {
                        fs_native_mask |= super::fs_native::optional_target_bit(key, name);
                    }
                }
                _ => {}
            }
        }
        let runtime_symbols_range = compute_runtime_symbols_range(&fragment.symbols);
        Self {
            instruction_count,
            cold_edge_count,
            decode_sequence_bytes,
            abs64_reloc_count,
            fs_native_mask,
            has_type_records,
            has_type_names,
            has_world_reloc_tables,
            has_bcrypt_iat,
            is_instance_symbol: super::mangle::matches_instance(
                &fragment.symbol,
                &fragment.instance,
            ),
            runtime_symbols_range,
        }
    }
}

pub(super) fn compute_runtime_symbols_range(symbols: &[String]) -> (u16, u16) {
    if symbols.len() >= usize::from(u16::MAX) {
        return (0, u16::MAX);
    }
    let mut first: Option<u16> = None;
    let mut last_end: u16 = 0;
    for (idx, sym) in symbols.iter().enumerate() {
        if sym.starts_with("__gugu_runtime_") {
            let idx_u16 = idx as u16;
            if first.is_none() {
                first = Some(idx_u16);
            }
            last_end = idx_u16 + 1;
        }
    }
    match first {
        Some(start) => (start, last_end),
        None => (0, 0),
    }
}

/// 源码缓存依赖项：`(SourceFileId, Option<content_hash>)`。
pub(super) type SourceDep = (u32, Option<[u8; 32]>);

/// 已缓存的 `body.data` 摘要：`([body_fingerprint], 各只读常量块摘要)`。
type CachedDataHashes = ([u8; 32], Box<[[u8; 32]]>);

/// 已安装片段中仅依赖 `(body, fragment, target)`、与镜像 RVA 无关的纯函数体元数据。
#[derive(Clone)]
pub(super) struct CachedFragmentMetadata {
    pub safepoints: Arc<[CompactSafepoint]>,
    pub landings: Arc<[Landing]>,
    pub source_data: Arc<CachedSourceData>,
    /// `(SourceFileId, Option<content_hash>)`：校验 `source_data` 与当前 `SourceMap` 一致。
    pub source_deps: Arc<[SourceDep]>,
    pub has_stack_interior: bool,
    pub runtime_bridge: bool,
}

struct CachedX64Slot {
    fragment: Arc<FragmentPayload>,
    facts: FragmentFacts,
    /// 已通过完整结构与指纹校验时的 `(encoder_fingerprint, body_fingerprint)`。
    validated: OnceLock<([u8; 32], [u8; 32])>,
    /// 已生成且通过 `check_landings` 的紧凑函数体元数据，绑定 `body_fingerprint`。
    metadata: OnceLock<([u8; 32], CachedFragmentMetadata)>,
    /// 已计算的 `body.data` 内容摘要（绑定 `body_fingerprint`），免热路径重复 BLAKE3。
    data_hashes: OnceLock<CachedDataHashes>,
}

pub(super) struct X64PartitionSlots {
    slots: Box<[OnceLock<CachedX64Slot>]>,
    /// 分区内去重后的规范 stackmap map 记录池：同字节记录全分区共享同一 `Arc` 与稠密 `pool_id`。
    map_pool: Mutex<foldhash::HashMap<Box<[u8]>, Arc<InternedMapRecord>>>,
    /// 当前池内已分配的最大 `pool_id` 计数，供 `encode_stackmap_direct` 预估稠密查表长度。
    map_pool_len: std::sync::atomic::AtomicU32,
}

impl X64PartitionSlots {
    pub(super) fn intern_map_bytes(
        &self,
        bytes: &[u8],
        max_slot: Option<u32>,
        max_init_word: Option<u32>,
        has_registers: bool,
        has_compressed: bool,
    ) -> Arc<InternedMapRecord> {
        let mut pool = self.map_pool.lock().expect("x64 map 池锁中毒");
        if let Some(existing) = pool.get(bytes) {
            return Arc::clone(existing);
        }
        let id = u32::try_from(pool.len()).unwrap_or(u32::MAX);
        let boxed: Box<[u8]> = bytes.into();
        let key = boxed.clone();
        let arc = Arc::new(InternedMapRecord {
            bytes: boxed,
            max_slot,
            max_init_word,
            has_registers,
            has_compressed,
            pool_id: id,
        });
        pool.insert(key, Arc::clone(&arc));
        if id != u32::MAX {
            self.map_pool_len
                .store(id + 1, std::sync::atomic::Ordering::Release);
        }
        arc
    }

    #[inline]
    pub(super) fn map_pool_len(&self) -> usize {
        self.map_pool_len.load(std::sync::atomic::Ordering::Acquire) as usize
    }
}

/// 轻量表项元数据：记录优化取向、摘要与底层切片地址，避免克隆上千条 `stable_mono_key` 字符串。
struct PinnedMeta {
    goal: gugu_base::OptimizationGoal,
    fingerprint: [u8; 32],
    x64_ptr: usize,
    x64_len: usize,
    lir_ptr: usize,
    lir_len: usize,
}

struct CachedX64Partition {
    target: String,
    entries: Vec<PinnedMeta>,
    /// 持有所有表项 `x64`/`lir` 底层 `Bytes` 引用计数以防地址复用（ABA）。
    _pin: Box<dyn std::any::Any + Send + Sync>,
    slots: Arc<X64PartitionSlots>,
}

fn same_pinned_partition(pinned: &[PinnedMeta], entries: &[RuntimeFunctionArtifactV1]) -> bool {
    pinned.len() == entries.len()
        && pinned.iter().zip(entries).all(|(a, b)| {
            a.goal == b.optimization_goal
                && a.fingerprint == b.fingerprint
                && a.x64_len == b.x64.len()
                && a.x64_ptr == b.x64.as_ptr() as usize
                && a.lir_len == b.lir.len()
                && a.lir_ptr == b.lir.as_ptr() as usize
        })
}

fn x64_partition_cache() -> &'static Mutex<Vec<CachedX64Partition>> {
    static CACHE: OnceLock<Mutex<Vec<CachedX64Partition>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// 取得不可变函数表分区对应的进程内 x64 片段/元数据缓存槽表（每轮编译只加锁一次）。
pub(super) fn partition_cache(
    entries: &[RuntimeFunctionArtifactV1],
    target: &str,
) -> Option<Arc<X64PartitionSlots>> {
    if entries.is_empty() {
        return None;
    }
    let mut cache = x64_partition_cache().lock().expect("x64 函数表缓存锁中毒");
    if let Some(existing) = cache
        .iter()
        .find(|entry| entry.target == target && same_pinned_partition(&entry.entries, entries))
    {
        return Some(Arc::clone(&existing.slots));
    }
    // 切换目标/分区时先释放旧槽表再分配新槽表，防止跨目标峰值堆叠。
    while cache.len() >= X64_PARTITION_CACHE_CAPACITY {
        cache.remove(0);
    }
    let slots = Arc::new(X64PartitionSlots {
        slots: (0..entries.len())
            .map(|_| OnceLock::new())
            .collect::<Vec<_>>()
            .into_boxed_slice(),
        map_pool: Mutex::new(foldhash::HashMap::default()),
        map_pool_len: std::sync::atomic::AtomicU32::new(0),
    });
    let pinned_bytes: Vec<_> = entries
        .iter()
        .map(|entry| (entry.x64.clone(), entry.lir.clone()))
        .collect();
    let pinned_meta = entries
        .iter()
        .map(|entry| PinnedMeta {
            goal: entry.optimization_goal,
            fingerprint: entry.fingerprint,
            x64_ptr: entry.x64.as_ptr() as usize,
            x64_len: entry.x64.len(),
            lir_ptr: entry.lir.as_ptr() as usize,
            lir_len: entry.lir.len(),
        })
        .collect();
    cache.push(CachedX64Partition {
        target: target.to_owned(),
        entries: pinned_meta,
        _pin: Box::new(pinned_bytes),
        slots: Arc::clone(&slots),
    });
    Some(slots)
}

/// 在已验证 `canonical::from_slice::<FragmentPayload>(raw)` 成功的前提下，直接对原始规范字节求指纹，
/// 省去冷路径对整份 `FragmentPayload` 的二次 serde 重编码。
///
/// `FragmentPayload` 仅包含定长标量、布尔、字符串、序列与枚举（无 map/浮点），且尾字段
/// `fingerprint: [u8; 32]` 按规范编码为 `[32_u64.to_le_bytes()][32 raw bytes]`。
/// 先核对尾部 40 字节确为长度前缀 `32` 与 `expected`，再将末尾 32 字节替换为全零做域隔离哈希，
/// 与 `FragmentPayload::compute_fingerprint` 逐字节等价。
pub(super) fn raw_fingerprint(raw: &[u8], expected: &[u8; 32]) -> Option<[u8; 32]> {
    if raw.len() < 40 {
        return None;
    }
    let prefix_start = raw.len() - 40;
    let fp_start = raw.len() - 32;
    if raw[prefix_start..fp_start] != 32_u64.to_le_bytes() || &raw[fp_start..] != expected {
        return None;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(FRAGMENT_DOMAIN.as_bytes());
    hasher.update(&[0]);
    hasher.update(&raw[..fp_start]);
    hasher.update(&[0_u8; 32]);
    Some(*hasher.finalize().as_bytes())
}

/// 本层的 revision，按层名排序；安装端要求与物化表里 `x64.` 前缀的条目完全一致。
pub fn revisions() -> Vec<(String, u32)> {
    vec![
        ("x64.allocation".to_owned(), contract::ALLOCATION_REVISION),
        ("x64.codegen".to_owned(), super::codegen::CODEGEN_SCHEMA),
        ("x64.lowering".to_owned(), contract::LOWERING_REVISION),
        ("x64.metadata".to_owned(), contract::METADATA_REVISION),
    ]
}

/// 该 body 的片段是否与 world 无关：分配 lowering 把类型宇宙编号写进立即数。
pub fn recordable(body: &Body) -> bool {
    !body
        .instructions
        .iter()
        .any(|instruction| matches!(instruction.op, Op::GcAlloc { .. } | Op::RegionAlloc { .. }))
}

/// 录制：absorb 之前片段的规范编码。
pub fn encode(fragment: &FragmentPayload) -> Vec<u8> {
    crate::canonical::to_vec(fragment).expect("机器片段编码")
}

/// 本次编译的函数表项；层 revision 与当前编译器不符是 compiler invariant。
pub(super) fn entries(
    prebuilt: Option<&RuntimePrebuiltV1>,
    goal: gugu_base::OptimizationGoal,
) -> Result<&[RuntimeFunctionArtifactV1], Diagnostic> {
    let Some(prebuilt) = prebuilt.filter(|prebuilt| !prebuilt.functions.is_empty()) else {
        return Ok(&[]);
    };
    let declared: Vec<(String, u32)> = prebuilt
        .function_revisions
        .iter()
        .filter(|(layer, _)| layer.starts_with(LAYER))
        .cloned()
        .collect();
    if declared != revisions() {
        return Err(invalid("内建函数表的 x64 层 revision 与当前编译器不符"));
    }
    Ok(prebuilt.functions_for(goal))
}

/// 解码结果：片段共享句柄、静态事实摘要、表项槽位，以及是否已完成指纹或整段校验。
pub(super) struct DecodedInstalled {
    pub fragment: Arc<FragmentPayload>,
    pub facts: FragmentFacts,
    pub slot_index: usize,
    pub prevalidated: bool,
    pub fingerprint_verified: bool,
}

/// 零 hex 展开核对已缓存/刚解码片段符号是否与当前 `glues` 下的函数体符号一致。
#[inline]
fn matches_cached_symbol(
    fragment: &FragmentPayload,
    is_instance_symbol: bool,
    body: &Body,
    glues: &RuntimeGlueBindings,
) -> bool {
    match glues.glue_of_instance(&body.instance) {
        Some(glue) => fragment.symbol == super::mangle::runtime_cached(glue),
        None if fragment.instance == body.instance => is_instance_symbol,
        None => super::mangle::matches_instance(&fragment.symbol, &body.instance),
    }
}

/// 安装：解码或命中进程缓存取得 LIR 层已安装 body 的 x64 片段；未录制本层返回 `None`。
///
/// 首次解码通过直读规范二进制解码器单遍产出片段与 `FragmentFacts`，并对原始规范字节验证指纹；
/// 热路径复用 `Arc<FragmentPayload>`、`FragmentFacts` 与预校验标记，零 hex 展开核对当前 `glues` 符号。
pub(super) fn decode_cached(
    installed: &InstalledFunctions,
    entries: &[RuntimeFunctionArtifactV1],
    cache: Option<&X64PartitionSlots>,
    body: &Body,
    body_fingerprint: [u8; 32],
    encoder: [u8; 32],
    glues: &RuntimeGlueBindings,
) -> Result<Option<DecodedInstalled>, Diagnostic> {
    let slot_index = installed
        .entry_index(&body.instance)
        .ok_or_else(|| invalid("LIR 层已安装的实例不在内建函数表的可安装集"))?;
    let entry = &entries[slot_index];
    if entry.x64.is_empty() {
        return Ok(None);
    }
    if let Some(slot) = cache
        .and_then(|cache| cache.slots.get(slot_index))
        .and_then(OnceLock::get)
    {
        if !matches_cached_symbol(&slot.fragment, slot.facts.is_instance_symbol, body, glues) {
            return Err(invalid("内建函数表的 x64 层符号与当前 glue 绑定不符"));
        }
        let prevalidated = slot.validated.get() == Some(&(encoder, body_fingerprint));
        return Ok(Some(DecodedInstalled {
            fragment: Arc::clone(&slot.fragment),
            facts: slot.facts,
            slot_index,
            prevalidated,
            fingerprint_verified: true,
        }));
    }
    let (fragment, facts) = super::installed_decode::decode_fragment_with_facts(&entry.x64)
        .map_err(|()| invalid("内建函数表的 x64 层不能解码"))?;
    if !matches_cached_symbol(&fragment, facts.is_instance_symbol, body, glues) {
        return Err(invalid("内建函数表的 x64 层符号与当前 glue 绑定不符"));
    }
    let verified = raw_fingerprint(&entry.x64, &fragment.fingerprint)
        .is_some_and(|computed| computed == fragment.fingerprint);
    if !verified {
        return Err(invalid("机器片段指纹与内容不一致"));
    }
    let fragment = Arc::new(fragment);
    if let Some(cell) = cache.and_then(|cache| cache.slots.get(slot_index)) {
        let _ = cell.set(CachedX64Slot {
            fragment: Arc::clone(&fragment),
            facts,
            validated: OnceLock::new(),
            metadata: OnceLock::new(),
            data_hashes: OnceLock::new(),
        });
    }
    Ok(Some(DecodedInstalled {
        fragment,
        facts,
        slot_index,
        prevalidated: false,
        fingerprint_verified: true,
    }))
}

/// 标记指定槽位已对给定 `(encoder, body_fingerprint)` 通过完整 `validate_fragment`。
pub(super) fn mark_validated(
    cache: Option<&X64PartitionSlots>,
    slot_index: usize,
    encoder: [u8; 32],
    body_fingerprint: [u8; 32],
) {
    if let Some(slot) = cache
        .and_then(|cache| cache.slots.get(slot_index))
        .and_then(OnceLock::get)
    {
        let _ = slot.validated.set((encoder, body_fingerprint));
    }
}

/// 查询槽位中与 `body_fingerprint` 匹配的已缓存纯函数体元数据。
pub(super) fn cached_metadata(
    cache: &X64PartitionSlots,
    slot_index: usize,
    body_fingerprint: [u8; 32],
) -> Option<CachedFragmentMetadata> {
    let slot = cache.slots.get(slot_index)?.get()?;
    let (fp, metadata) = slot.metadata.get()?;
    (*fp == body_fingerprint).then(|| metadata.clone())
}

/// 写入槽位中已通过 `check_landings` 校验的纯函数体元数据。
pub(super) fn store_metadata(
    cache: &X64PartitionSlots,
    slot_index: usize,
    body_fingerprint: [u8; 32],
    metadata: CachedFragmentMetadata,
) {
    if let Some(slot) = cache.slots.get(slot_index).and_then(OnceLock::get) {
        let _ = slot.metadata.set((body_fingerprint, metadata));
    }
}

/// 查询槽位中与 `body_fingerprint` 匹配的已缓存 `body.data` 内容摘要切片。
#[inline]
pub(super) fn cached_data_hashes(
    cache: &X64PartitionSlots,
    slot_index: usize,
    body_fingerprint: [u8; 32],
) -> Option<&[[u8; 32]]> {
    let slot = cache.slots.get(slot_index)?.get()?;
    let (fp, hashes) = slot.data_hashes.get()?;
    (*fp == body_fingerprint).then_some(hashes.as_ref())
}

/// 写入槽位中 `body.data` 的内容摘要表，热编译 `DataPool::absorb` 免重复 BLAKE3。
#[inline]
pub(super) fn store_data_hashes(
    cache: &X64PartitionSlots,
    slot_index: usize,
    body_fingerprint: [u8; 32],
    hashes: Box<[[u8; 32]]>,
) {
    if let Some(slot) = cache.slots.get(slot_index).and_then(OnceLock::get) {
        let _ = slot.data_hashes.set((body_fingerprint, hashes));
    }
}

#[cfg(test)]
mod tests {
    use super::super::codegen::{
        CODEGEN_SCHEMA, FramePayload, PointPayload, SitePayload, SmallU32, StatsPayload,
        ValuePayload,
    };
    use super::super::inst::{RelocKind, RelocTarget, Relocation};
    use super::*;

    fn sample_fragment() -> FragmentPayload {
        let mut fragment = FragmentPayload {
            schema: CODEGEN_SCHEMA,
            target: "x86_64-linux".to_owned(),
            instance: [0x11; 32],
            encoder_fingerprint: [0x22; 32],
            symbol: "__gugu_fn_".to_owned() + &"11".repeat(32),
            symbols: vec!["__gugu_runtime_".to_owned() + &"aa".repeat(32)],
            rel8_count: 1,
            hot_block_count: 2,
            cold_block_count: 0,
            abi_integer_args: 1,
            abi_float_args: 0,
            abi_stack_slots: 0,
            sret: false,
            frame: FramePayload {
                frame_size: 24,
                payload_bytes: 16,
                outgoing_bytes: 0,
                required_frame: 24,
                entry_required_frame: 32,
                max_leaf_reserve: 0,
                locals: vec![(0, 8, 8)],
                init_bases: vec![None],
                spill_slots: vec![(8, 8, 8, 1)],
                scratch_offset: None,
                save_offsets: vec![(5, 16)],
                checked: true,
            },
            points: vec![PointPayload {
                site: 0,
                kind: 1,
                use_slot: 2,
                def_slot: 3,
                clobber_gpr: 7,
                clobber_xmm: 0,
                pointer_spill: true,
                outgoing_roots: (0, 1),
            }],
            values: vec![ValuePayload {
                value: 0,
                class: 0,
                root: 1,
                range: (0, 4),
                segments: (0, 1),
            }],
            stats: StatsPayload::default(),
            sites: vec![SitePayload {
                block: 0,
                instruction: 0,
                op: "Return".to_owned(),
                operands: (0, 1),
                results: (1, 1),
                line: "ret".into(),
                bytes: (0, 1),
                relocations: (0, 1),
                instructions: 1,
                constraints: (0, 0),
                cold_edges: (0, 0),
                clobbers: (0, 0),
                points: (0, 1),
                call_return_pcs: SmallU32::empty(),
                morestack_pc: None,
            }],
            bytes: vec![0xc3],
            relocations: vec![Relocation {
                offset: 0,
                kind: RelocKind::PcRel32,
                target: RelocTarget::CageControl,
                addend: -4,
            }],
            fingerprint: [0; 32],
            point_outgoing_roots: Box::from([(0, 1, 0)]),
            value_segments: Box::from([(0, 4, -1)]),
            site_u32_pool: Box::from([0]),
            site_constraints: Box::from([]),
            site_cold_edges: Box::from([]),
        };
        fragment.fingerprint = fragment.compute_fingerprint();
        fragment
    }

    #[test]
    fn raw_fingerprint_matches_compute_fingerprint_and_rejects_tampering() {
        let fragment = sample_fragment();
        let encoded = encode(&fragment);
        assert_eq!(
            raw_fingerprint(&encoded, &fragment.fingerprint),
            Some(fragment.fingerprint)
        );
        let mut tampered = encoded.clone();
        tampered[0] ^= 1;
        assert_ne!(
            raw_fingerprint(&tampered, &fragment.fingerprint),
            Some(fragment.fingerprint)
        );
    }
}
