//! 寄存器分配之后的栈图、展开记录与源码记录。
//!
//! 位置只消费分配结果与编码后的指令边界，不重新推导寄存器。section 字节进入镜像
//! 计划；`--strip` 不能删掉这些运行时必需的记录。

use std::borrow::Borrow;
use std::sync::Arc;

use crate::SourceMap;
mod source;
use crate::diagnostics::Diagnostic;
use crate::lir::Graph;
use crate::lir::body::{BlockId, Body, Terminator, Type, id};
use crate::lir::liveness::LiveValues;
use crate::lir::root_init::InitSlots;
use crate::lir::stackmap::{self, LogicalRoot, LogicalSafepoint};
#[cfg(test)]
use crate::metadata::empty_bitmaps;
#[cfg(test)]
use crate::runtime::SafepointLayout;
use crate::runtime::stackmap_codec::{FUNCTION_BYTES, HEADER_BYTES, SAFEPOINT_BYTES, TABLE_ALIGN};
use crate::runtime::stackmap_schema::{
    RESERVED_REGISTER_BITS, STACKMAP_ENDIAN, STACKMAP_MAGIC, STACKMAP_POINTER_SIZE,
    STACKMAP_SECTION_VERSION,
};
use crate::runtime::{self, StackLanding, TypedRoot};
use crate::source::SourceFileId;
use crate::target::TargetName;
use source::{extract_cached_source_data, source_section};

use super::abi::{self, AbiLayout, AbiSlot};
use super::codegen::{FragmentPayload, SitePayload};
use super::installed::{
    self, CachedFragmentMetadata, CachedSourceData, CachedSourceSite, CompactSafepoint,
    InternedMapRecord, PreEncodedSourceBlock, SourceDep, X64PartitionSlots,
};
use super::reg::Gpr;
use super::unwind::{self, Landing, UnwindFunction};

/// 分配后的机器元数据。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineMetadata {
    pub stackmap_name: String,
    pub unwind_name: String,
    pub source_name: String,
    pub stackmap_section: Vec<u8>,
    pub unwind_section: Vec<u8>,
    pub source_section: Vec<u8>,
    pub function_count: u32,
    pub safepoint_count: u32,
    pub map_count: u32,
    pub unwind_function_count: u32,
    pub landing_count: u32,
    pub source_record_count: u32,
    pub fingerprint: [u8; 32],
}

enum PreparedMeta {
    /// 命中进程级分区缓存，落地链与紧凑安全点均已校验过。
    Cached(CachedFragmentMetadata),
    /// 刚计算完成、校验通过后将回填到分区缓存的已安装片段元数据。
    FreshCacheable(CachedFragmentMetadata),
    /// 非缓存片段的自有紧凑元数据。
    Owned {
        safepoints: Vec<CompactSafepoint>,
        landings: Vec<Landing>,
        has_stack_interior: bool,
        runtime_bridge: bool,
    },
}

impl PreparedMeta {
    fn safepoints(&self) -> &[CompactSafepoint] {
        match self {
            Self::Cached(meta) | Self::FreshCacheable(meta) => &meta.safepoints,
            Self::Owned { safepoints, .. } => safepoints,
        }
    }

    fn landings(&self) -> &[Landing] {
        match self {
            Self::Cached(meta) | Self::FreshCacheable(meta) => &meta.landings,
            Self::Owned { landings, .. } => landings,
        }
    }

    fn has_stack_interior(&self) -> bool {
        match self {
            Self::Cached(meta) | Self::FreshCacheable(meta) => meta.has_stack_interior,
            Self::Owned {
                has_stack_interior, ..
            } => *has_stack_interior,
        }
    }

    fn runtime_bridge(&self) -> bool {
        match self {
            Self::Cached(meta) | Self::FreshCacheable(meta) => meta.runtime_bridge,
            Self::Owned { runtime_bridge, .. } => *runtime_bridge,
        }
    }

    fn cached_sources(&self) -> Option<(&CachedSourceData, &[SourceDep])> {
        match self {
            Self::Cached(meta) | Self::FreshCacheable(meta) => {
                Some((&meta.source_data, &meta.source_deps))
            }
            Self::Owned { .. } => None,
        }
    }
}

struct Prepared<'a> {
    rva: u64,
    body: &'a Body,
    body_fingerprint: [u8; 32],
    fragment: &'a FragmentPayload,
    slot_index: Option<usize>,
    meta: PreparedMeta,
    has_safepoints: bool,
    unwind_index: u32,
}

/// 从已编码片段生成三个 section，并校验全部运行时消费不变量。
pub fn build(
    lir: &crate::lir::Validated,
    fragments: &[FragmentPayload],
    sources: &SourceMap,
    target: TargetName,
    raw: &crate::runtime::RuntimeRawContractV1,
) -> Result<MachineMetadata, Vec<Diagnostic>> {
    let required_mask = super::fs_native::required_mask(fragments);
    let (metadata, _) = build_impl(
        lir,
        fragments,
        sources,
        target,
        raw,
        None,
        &[],
        required_mask,
    )?;
    Ok(metadata)
}

/// 附带不可变函数表分区缓存的元数据构建入口：已安装片段复用紧凑 `(safepoints, landings, source_sites)`，
/// 并返回按链接符号名排好的片段下标顺序供 ELF/PE 链接器直接归并复用。
#[expect(
    clippy::too_many_arguments,
    reason = "带缓存的元数据构建需要分区缓存、槽位表与预计算原生掩码"
)]
pub(super) fn build_with_cache(
    lir: &crate::lir::Validated,
    fragments: &[Arc<FragmentPayload>],
    sources: &SourceMap,
    target: TargetName,
    raw: &crate::runtime::RuntimeRawContractV1,
    cache: Option<&X64PartitionSlots>,
    slot_indices: &[Option<usize>],
    required_mask: u8,
) -> Result<(MachineMetadata, Vec<u32>), Vec<Diagnostic>> {
    build_impl(
        lir,
        fragments,
        sources,
        target,
        raw,
        cache,
        slot_indices,
        required_mask,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "带缓存的元数据构建需要分区缓存、槽位表与预计算原生掩码"
)]
fn build_impl<F: Borrow<FragmentPayload>>(
    lir: &crate::lir::Validated,
    fragments: &[F],
    sources: &SourceMap,
    target: TargetName,
    raw: &crate::runtime::RuntimeRawContractV1,
    cache: Option<&X64PartitionSlots>,
    slot_indices: &[Option<usize>],
    required_mask: u8,
) -> Result<(MachineMetadata, Vec<u32>), Vec<Diagnostic>> {
    if lir.bodies().len() != fragments.len() {
        return Err(vec![invalid("机器片段数量与 LIR 函数不一致")]);
    }
    // `assign_rvas` 直接按 `(rva, symbol)` 最终规范顺序返回 `(frag_idx, rva)`，
    // 省去对上千个已排好的 `Prepared` 再做一次完整快排。
    let (sorted_rvas, sorted_fragment_order) = assign_rvas(fragments, target, required_mask)?;
    let bodies = lir.bodies();
    let mut prepared = Vec::with_capacity(fragments.len());
    let mut scratch = SafepointScratch::default();
    for (unwind_index, (index, rva)) in sorted_rvas.into_iter().enumerate() {
        let body = &bodies[index];
        let fragment = fragments[index].borrow();
        let body_fingerprint = lir.body_fingerprint(index);
        let slot_index = slot_indices.get(index).copied().flatten();
        let meta = if let (Some(cache), Some(slot)) = (cache, slot_index)
            && let Some(cached) = installed::cached_metadata(cache, slot, body_fingerprint)
        {
            PreparedMeta::Cached(cached)
        } else {
            let site_index = FragmentIndex::new(body, fragment);
            let anchors = stackmap::anchors(body).map_err(|error| vec![error])?;
            let (safepoints, has_stack_interior, runtime_bridge) = machine_compact_safepoints(
                body,
                fragment,
                &site_index,
                target,
                &anchors,
                cache,
                &mut scratch,
            )?;
            let landings = landings_of(body, fragment, &site_index)?;
            if cache.is_some() && slot_index.is_some() {
                let (source_data, source_deps) = if safepoints.is_empty() {
                    (CachedSourceData::Empty, Vec::new())
                } else {
                    extract_cached_source_data(body, fragment, sources)
                };
                PreparedMeta::FreshCacheable(CachedFragmentMetadata {
                    safepoints: safepoints.into(),
                    landings: landings.into(),
                    source_data: Arc::new(source_data),
                    source_deps: source_deps.into(),
                    has_stack_interior,
                    runtime_bridge,
                })
            } else {
                PreparedMeta::Owned {
                    safepoints,
                    landings,
                    has_stack_interior,
                    runtime_bridge,
                }
            }
        };
        let has_safepoints = !meta.safepoints().is_empty();
        prepared.push(Prepared {
            rva,
            body,
            body_fingerprint,
            fragment,
            slot_index,
            meta,
            has_safepoints,
            unwind_index: u32::try_from(unwind_index).expect("函数数量适配 u32"),
        });
    }

    let (unwind_functions, landings, saves) = unwind_tables(&prepared)?;
    let unwind_section = unwind::encode_slices(target, &unwind_functions, &landings, &saves, true)
        .map_err(|message| vec![invalid(&message)])?;
    let (mut stackmap_section, stack_index, function_count, safepoint_count, map_count) =
        encode_stackmap_direct(&prepared, &unwind_functions, raw, cache)?;
    runtime::stackmap_codec::append_frame_names(
        &mut stackmap_section,
        prepared
            .iter()
            .filter(|item| item.has_safepoints)
            .map(|item| {
                if item.meta.landings().is_empty() {
                    ""
                } else {
                    &item.body.name
                }
            }),
    )
    .map_err(|error| vec![invalid(error.message())])?;
    let (source_section, source_record_count) = source_section(&prepared, &stack_index, sources)?;
    let landing_count = consume_landings(&prepared)?;
    if let Some(cache) = cache {
        for item in &prepared {
            if let (Some(slot), PreparedMeta::FreshCacheable(meta)) = (item.slot_index, &item.meta)
            {
                installed::store_metadata(cache, slot, item.body_fingerprint, meta.clone());
            }
        }
    }
    let mut metadata = MachineMetadata {
        stackmap_name: stackmap_name(target).to_owned(),
        unwind_name: unwind_name(target).to_owned(),
        source_name: source_section_name(target).to_owned(),
        stackmap_section,
        unwind_section,
        source_section,
        function_count,
        safepoint_count,
        map_count,
        unwind_function_count: unwind_functions.len() as u32,
        landing_count,
        source_record_count,
        fingerprint: [0; 32],
    };
    metadata.fingerprint = fingerprint(&metadata);
    if !strip_keeps(&metadata, target) {
        return Err(vec![invalid("strip 会删除运行时必需的栈图或展开记录")]);
    }
    Ok((metadata, sorted_fragment_order))
}

/// 跨函数复用的安全点编码暂存缓冲，消除每个安全点 5 次 `empty_bitmaps` 与临时 `SafepointLayout` 分配。
#[derive(Default)]
struct SafepointScratch {
    slots: [Vec<u64>; 5],
    typed: Vec<TypedRoot>,
    record_buf: Vec<u8>,
}

impl SafepointScratch {
    #[inline]
    fn reset(&mut self, slot_count: u32) {
        let words = slot_count.div_ceil(8) as usize;
        let lanes = words.div_ceil(8).max(1);
        for bitmap in &mut self.slots {
            bitmap.clear();
            bitmap.resize(lanes, 0);
        }
        self.typed.clear();
    }
}

/// 校验并压缩编码单条安全点的规范 x64 map 记录（与 `stackmap_codec` 逐字节一致），
/// 命中分区池时零分配返回共享 `Arc<InternedMapRecord>`。
#[expect(
    clippy::too_many_arguments,
    reason = "安全点压缩编码需要 kind/dirty/槽数、五类寄存器与位图、逐根列表及复用缓冲"
)]
fn compact_safepoint_map(
    kind: u8,
    dirty: bool,
    slot_count: u32,
    registers: &[u16; 5],
    slots: &[Vec<u64>; 5],
    typed: &[TypedRoot],
    cache: Option<&X64PartitionSlots>,
    record_buf: &mut Vec<u8>,
) -> Result<Arc<InternedMapRecord>, Vec<Diagnostic>> {
    if !matches!(kind, 0..=4) {
        return Err(vec![invalid("安全点 kind 未登记")]);
    }
    if dirty && kind != 3 {
        return Err(vec![invalid("dirty 标志只能与 kind 3 同时出现")]);
    }
    if kind == 4 && slot_count != 0 {
        return Err(vec![invalid("MorestackEntry 的 slot_count 必须为 0")]);
    }
    if u64::from(slot_count) * 8 > u64::from(u32::MAX) {
        return Err(vec![invalid("槽数量超过帧上界")]);
    }
    let mut merged_regs = 0_u16;
    for &mask in registers {
        if mask & !0x7fff != 0 {
            return Err(vec![invalid("x86_64 寄存器位掩码越界")]);
        }
        if mask & RESERVED_REGISTER_BITS != 0 {
            return Err(vec![invalid("普通函数占用 runtime 保留寄存器")]);
        }
        if merged_regs & mask != 0 {
            return Err(vec![invalid("五类寄存器掩码不互斥")]);
        }
        merged_regs |= mask;
    }
    let words = slot_count.div_ceil(8) as usize;
    let lanes = words.div_ceil(8).max(1);
    for bitmap in slots {
        if bitmap.len() != lanes {
            return Err(vec![invalid("槽位图长度与 slot_count 不一致")]);
        }
        let excess = bitmap.len() * 64 - words * 8;
        if excess > 0
            && let Some(&last) = bitmap.last()
            && last >> (64 - excess) != 0
        {
            return Err(vec![invalid("槽位图尾 bit 必须为 0")]);
        }
    }
    let mut max_slot: Option<u32> = None;
    for lane in 0..lanes {
        let mut merged = 0_u64;
        for bitmap in slots {
            let word = bitmap[lane];
            if merged & word != 0 {
                return Err(vec![invalid("五类槽位图不互斥")]);
            }
            merged |= word;
        }
        if merged != 0 {
            let hi = (lane as u32) * 64 + (63 - merged.leading_zeros());
            max_slot = Some(hi);
        }
    }
    if max_slot.is_some_and(|slot| slot >= slot_count) {
        return Err(vec![invalid("槽位图尾 bit 必须为 0")]);
    }

    let mut max_init_word: Option<u32> = None;
    let mut prev_typed: Option<(u32, u32)> = None;
    for root in typed {
        if root.root_kind > 4 {
            return Err(vec![invalid("逐根初始化条目根种类越界")]);
        }
        if let Some((pw, pi)) = prev_typed
            && (pw > root.word || (pw == root.word && pi >= root.init_byte))
        {
            return Err(vec![invalid(
                "逐根初始化条目必须按字下标与初始化字节严格递增",
            )]);
        }
        prev_typed = Some((root.word, root.init_byte));
        let lane = (root.word / 64) as usize;
        let bit = 1_u64 << (root.word % 64);
        if lane < lanes && slots.iter().any(|b| b[lane] & bit != 0) {
            return Err(vec![invalid("逐根初始化条目与固定位图重复")]);
        }
        let init_word = root.init_byte / 8;
        max_init_word = Some(max_init_word.map_or(init_word, |prev| prev.max(init_word)));
    }

    // 编码规范 x64 map 记录（头 16 字节 + 5 份 `words` 字节位图 + 4 字节对齐填充 + typed 计数与条目）。
    record_buf.clear();
    let header_and_bitmaps = 16 + words * 5;
    let padded_bitmaps = (header_and_bitmaps + 3) & !3;
    record_buf.reserve(padded_bitmaps + 4 + typed.len() * 12);
    let mut header = [0_u8; 16];
    header[0..4].copy_from_slice(&slot_count.to_le_bytes());
    for (idx, &mask) in registers.iter().enumerate() {
        header[4 + idx * 2..6 + idx * 2].copy_from_slice(&mask.to_le_bytes());
    }
    record_buf.extend_from_slice(&header);
    for bitmap in slots {
        let base = record_buf.len();
        record_buf.resize(base + words, 0);
        let dest = &mut record_buf[base..base + words];
        for (lane, &word) in bitmap.iter().enumerate() {
            let start = lane * 8;
            if start >= words {
                break;
            }
            let chunk = words.min(start + 8) - start;
            dest[start..start + chunk].copy_from_slice(&word.to_le_bytes()[..chunk]);
        }
    }
    if record_buf.len() < padded_bitmaps {
        record_buf.resize(padded_bitmaps, 0);
    }
    record_buf.extend_from_slice(
        &u32::try_from(typed.len())
            .expect("逐根初始化条目数适配 u32")
            .to_le_bytes(),
    );
    for root in typed {
        let mut entry = [0_u8; 12];
        entry[0..4].copy_from_slice(&root.word.to_le_bytes());
        entry[4..8].copy_from_slice(&root.root_kind.to_le_bytes());
        entry[8..12].copy_from_slice(&root.init_byte.to_le_bytes());
        record_buf.extend_from_slice(&entry);
    }

    let has_registers = merged_regs != 0;
    let has_compressed = slots[3].iter().any(|&w| w != 0);
    let map = match cache {
        Some(cache) => cache.intern_map_bytes(
            record_buf.as_slice(),
            max_slot,
            max_init_word,
            has_registers,
            has_compressed,
        ),
        None => Arc::new(InternedMapRecord {
            bytes: record_buf.as_slice().into(),
            max_slot,
            max_init_word,
            has_registers,
            has_compressed,
            pool_id: u32::MAX,
        }),
    };
    Ok(map)
}

#[cfg(test)]
fn compact_safepoint(
    layout: &SafepointLayout,
    cache: Option<&X64PartitionSlots>,
    record_buf: &mut Vec<u8>,
) -> Result<CompactSafepoint, Vec<Diagnostic>> {
    let map = compact_safepoint_map(
        layout.kind,
        layout.dirty,
        layout.slot_count,
        &layout.registers,
        &layout.slots,
        &layout.typed,
        cache,
        record_buf,
    )?;
    let mut flags = 1_u8 << 2;
    if layout.copy_allowed {
        flags |= 1;
    }
    if layout.scan_allowed {
        flags |= 1 << 1;
    }
    if layout.dirty {
        flags |= 1 << 3;
    }
    Ok(CompactSafepoint {
        pc_offset: layout.pc_offset,
        kind: layout.kind,
        flags,
        map,
    })
}

/// 直接从按 `(rva, symbol)` 排好的 `prepared` 流式编码 `GUGUSM01` 并同步校验全部函数/安全点/联合不变量：
/// - 免克隆上万条 `SafepointLayout` 及其 5×`Vec<u64>`；
/// - 分区池化记录按稠密 `pool_id` 做 O(1) 数组查表去重，非池化记录回退 `Arc::as_ptr`/内容去重；
/// - 同步核验 `code_rva`、帧对齐、与 `unwind_functions` 一致性、`pc_offset` 严格递增与槽/初始化字节边界，
///   省去对同一段刚编码字节的二次解码与合成全零帧 `calloc`。
type DirectStackmap = (Vec<u8>, Vec<Option<u32>>, u32, u32, u32);

fn encode_stackmap_direct(
    prepared: &[Prepared<'_>],
    unwinds: &[UnwindFunction],
    raw: &crate::runtime::RuntimeRawContractV1,
    cache: Option<&X64PartitionSlots>,
) -> Result<DirectStackmap, Vec<Diagnostic>> {
    let mut func_count = 0_usize;
    let mut point_count = 0_usize;
    for item in prepared {
        let len = item.meta.safepoints().len();
        if len > 0 {
            func_count += 1;
            point_count += len;
        }
    }
    let mut stack_index = vec![None; prepared.len()];
    let mut raw_ids: Vec<u32> = Vec::with_capacity(point_count);
    let pool_cap = cache.map_or(0, X64PartitionSlots::map_pool_len);
    let mut dense_raw = vec![u32::MAX; pool_cap];
    let mut ptr_to_raw: foldhash::HashMap<usize, u32> = foldhash::HashMap::default();
    // 分区池内不同 `pool_id` 必然对应不同字节串；仅在遇到非池化记录（用户现算函数或无缓存路径）时
    // 才按需回填字节去重表，热路径纯池化场景完全免去 HashMap 分配与数百次字节哈希。
    let mut bytes_to_raw: Option<foldhash::HashMap<&[u8], u32>> = None;
    let mut unique_records: Vec<(&[u8], u32)> = Vec::with_capacity(pool_cap.max(64));

    let mut prev_rva: Option<u64> = None;
    let mut prev_end: Option<u64> = None;
    let mut any_compressed = false;
    let mut fn_ordinal = 0_u32;

    for item in prepared {
        if !item.has_safepoints {
            continue;
        }
        let code_rva = item.rva;
        let code_size = item.fragment.bytes.len() as u32;
        let frame_size = item.fragment.frame.frame_size;
        let unwind_index = item.unwind_index;

        let unwind = unwinds
            .get(unwind_index as usize)
            .ok_or_else(|| vec![invalid("栈图 unwind 下标越界")])?;
        if unwind.code_rva != code_rva
            || unwind.code_size != code_size
            || unwind.frame_size != frame_size
        {
            return Err(vec![invalid("栈图函数与展开记录不一致")]);
        }
        if frame_size != 0 && frame_size % 16 != 8 {
            return Err(vec![invalid("有安全点的函数帧对齐不正确")]);
        }
        let end = code_rva
            .checked_add(u64::from(code_size))
            .ok_or_else(|| vec![invalid("函数代码范围溢出")])?;
        if let (Some(prva), Some(pend)) = (prev_rva, prev_end) {
            if code_rva <= prva {
                return Err(vec![invalid("函数表没有按 code_rva 严格递增")]);
            }
            if code_rva < pend {
                return Err(vec![invalid("函数代码范围重叠")]);
            }
        }
        prev_rva = Some(code_rva);
        prev_end = Some(end);

        stack_index[unwind_index as usize] = Some(fn_ordinal);
        fn_ordinal += 1;

        let frame_words = frame_size / 8;
        let mut prev_pc: Option<u32> = None;
        for sp in item.meta.safepoints() {
            if code_rva.checked_add(u64::from(sp.pc_offset)).is_none() {
                return Err(vec![invalid("安全点绝对地址溢出")]);
            }
            if sp.pc_offset >= code_size {
                return Err(vec![invalid("安全点偏移越过函数代码")]);
            }
            if prev_pc.is_some_and(|prev| sp.pc_offset <= prev) {
                return Err(vec![invalid("同一函数的安全点没有按偏移严格递增")]);
            }
            prev_pc = Some(sp.pc_offset);

            let map = &sp.map;
            if map.max_slot.is_some_and(|slot| slot >= frame_words) {
                return Err(vec![invalid("槽偏移越过已用栈范围")]);
            }
            if map.max_init_word.is_some_and(|word| word >= frame_words) {
                return Err(vec![invalid("初始化字节超出帧范围")]);
            }
            if matches!(sp.kind, 0 | 2 | 3) && map.has_registers {
                return Err(vec![invalid("调用、挂起或 bridge 点不得保留用户寄存器根")]);
            }
            any_compressed |= map.has_compressed;

            let pid = map.pool_id as usize;
            let raw_id = if pid < dense_raw.len() {
                let cached_id = dense_raw[pid];
                if cached_id != u32::MAX {
                    cached_id
                } else {
                    let slice = map.bytes.as_ref();
                    let id = if let Some(ref mut map) = bytes_to_raw {
                        match map.get(slice) {
                            Some(&id) => id,
                            None => {
                                let id = unique_records.len() as u32;
                                map.insert(slice, id);
                                unique_records.push((slice, id));
                                id
                            }
                        }
                    } else {
                        let id = unique_records.len() as u32;
                        unique_records.push((slice, id));
                        id
                    };
                    dense_raw[pid] = id;
                    id
                }
            } else {
                let ptr_key = Arc::as_ptr(map) as usize;
                if let Some(&id) = ptr_to_raw.get(&ptr_key) {
                    id
                } else {
                    let slice = map.bytes.as_ref();
                    let map = bytes_to_raw.get_or_insert_with(|| {
                        let mut m = foldhash::HashMap::with_capacity_and_hasher(
                            unique_records.len().max(64),
                            Default::default(),
                        );
                        for &(rec, id) in &unique_records {
                            m.insert(rec, id);
                        }
                        m
                    });
                    let id = match map.get(slice) {
                        Some(&id) => id,
                        None => {
                            let id = unique_records.len() as u32;
                            map.insert(slice, id);
                            unique_records.push((slice, id));
                            id
                        }
                    };
                    ptr_to_raw.insert(ptr_key, id);
                    id
                }
            };
            raw_ids.push(raw_id);
        }
    }

    unique_records.sort_unstable_by(|a, b| a.0.cmp(b.0));
    let mut remap = vec![0_u32; unique_records.len()];
    let mut total_record_bytes = 0_usize;
    for (sorted_index, &(record, raw_id)) in unique_records.iter().enumerate() {
        remap[raw_id as usize] = sorted_index as u32;
        total_record_bytes += record.len();
    }

    let function_count = func_count as u32;
    let safepoint_count = point_count as u32;
    let map_count = unique_records.len() as u32;
    let functions_offset = HEADER_BYTES as u64;
    let safepoints_offset = functions_offset + u64::from(function_count) * FUNCTION_BYTES as u64;
    let map_index_offset = (safepoints_offset
        + u64::from(safepoint_count) * SAFEPOINT_BYTES as u64)
        .div_ceil(TABLE_ALIGN)
        * TABLE_ALIGN;
    let map_data_offset = map_index_offset + (u64::from(map_count) + 1) * 8;
    let section_len = map_data_offset + total_record_bytes as u64;

    let mut output = Vec::with_capacity(section_len as usize);
    let mut header = [0_u8; HEADER_BYTES];
    header[0..8].copy_from_slice(STACKMAP_MAGIC);
    header[8..10].copy_from_slice(&STACKMAP_SECTION_VERSION.to_le_bytes());
    header[10] = STACKMAP_POINTER_SIZE;
    header[11] = STACKMAP_ENDIAN;
    header[12..16].copy_from_slice(&function_count.to_le_bytes());
    header[16..20].copy_from_slice(&safepoint_count.to_le_bytes());
    header[20..24].copy_from_slice(&map_count.to_le_bytes());
    // header[24..28] = 0 (X86_64 header_tag), header[28..32] = 0 (reserved)
    header[32..40].copy_from_slice(&functions_offset.to_le_bytes());
    header[40..48].copy_from_slice(&safepoints_offset.to_le_bytes());
    header[48..56].copy_from_slice(&map_index_offset.to_le_bytes());
    header[56..64].copy_from_slice(&map_data_offset.to_le_bytes());
    header[64..72].copy_from_slice(&section_len.to_le_bytes());
    output.extend_from_slice(&header);

    let mut sp_cursor = 0_u32;
    for item in prepared {
        if !item.has_safepoints {
            continue;
        }
        let count = item.meta.safepoints().len() as u32;
        let mut flags: u16 = 0;
        if item.meta.runtime_bridge() {
            flags |= 1;
        }
        if !item.meta.landings().is_empty() {
            flags |= 1 << 1;
        }
        if item.meta.has_stack_interior() {
            flags |= 1 << 2;
        }
        let mut rec = [0_u8; FUNCTION_BYTES];
        rec[0..8].copy_from_slice(&item.rva.to_le_bytes());
        rec[8..12].copy_from_slice(&(item.fragment.bytes.len() as u32).to_le_bytes());
        rec[12..16].copy_from_slice(&item.fragment.frame.frame_size.to_le_bytes());
        rec[16..20].copy_from_slice(&sp_cursor.to_le_bytes());
        rec[20..24].copy_from_slice(&count.to_le_bytes());
        rec[24..28].copy_from_slice(&item.unwind_index.to_le_bytes());
        rec[28..30].copy_from_slice(&flags.to_le_bytes());
        output.extend_from_slice(&rec);
        sp_cursor += count;
    }

    let mut raw_iter = raw_ids.iter();
    for item in prepared {
        if !item.has_safepoints {
            continue;
        }
        for sp in item.meta.safepoints() {
            let raw_id = *raw_iter.next().expect("安全点数已对齐");
            let map_index = remap[raw_id as usize];
            let mut rec = [0_u8; SAFEPOINT_BYTES];
            rec[0..4].copy_from_slice(&sp.pc_offset.to_le_bytes());
            rec[4..8].copy_from_slice(&map_index.to_le_bytes());
            rec[8] = sp.kind;
            rec[9] = sp.flags;
            output.extend_from_slice(&rec);
        }
    }
    while !(output.len() as u64).is_multiple_of(TABLE_ALIGN) {
        output.push(0);
    }
    let mut data_cursor = 0_u64;
    for &(record, _) in &unique_records {
        output.extend_from_slice(&(map_data_offset + data_cursor).to_le_bytes());
        data_cursor += record.len() as u64;
    }
    output.extend_from_slice(&(map_data_offset + data_cursor).to_le_bytes());
    for &(record, _) in &unique_records {
        output.extend_from_slice(record);
    }
    if output.len() as u64 != section_len {
        return Err(vec![invalid("栈图 section 长度与实际字节不一致")]);
    }

    // 自定义非零压缩空字时交由完整 runtime walker 复验压缩字行为。
    if any_compressed && raw.compression().null_word() != 0 {
        let consumed = runtime::consume_metadata(&output, &[], raw.compression())
            .map_err(|error| vec![invalid(error.message())])?;
        if consumed.functions != function_count || consumed.safepoints != safepoint_count {
            return Err(vec![invalid("runtime 消费的栈图计数与 section 不一致")]);
        }
    }

    Ok((
        output,
        stack_index,
        function_count,
        safepoint_count,
        map_count,
    ))
}

/// 当前目标必须保留的元数据节。
pub fn required_names(target: TargetName) -> &'static [&'static str] {
    match target {
        TargetName::X86_64Linux => &[".gugu.stackmap", ".eh_frame", ".gugu.src"],
        TargetName::X86_64Macos => &["__gugu_stackmap", "__gugu_unwind", "__gugu_source"],
        TargetName::X86_64Windows => &[".gugustk", ".xdata", ".gugusrc"],
        TargetName::Aarch64Linux | TargetName::Aarch64Macos => {
            unreachable!("aarch64 目标不进入 x64 元数据路径")
        }
    }
}

fn source_section_name(target: TargetName) -> &'static str {
    match target {
        TargetName::X86_64Linux => ".gugu.src",
        TargetName::X86_64Macos => "__gugu_source",
        TargetName::X86_64Windows => ".gugusrc",
        TargetName::Aarch64Linux | TargetName::Aarch64Macos => {
            unreachable!("aarch64 目标不进入 x64 元数据路径")
        }
    }
}

/// 每个函数的落地链单独交给 walker：记录里的 PC 相对函数起点，不能跨函数混查。
/// 命中进程缓存的片段在入缓存前已验证过落地链，热路径直接累加计数。
fn consume_landings(prepared: &[Prepared<'_>]) -> Result<u32, Vec<Diagnostic>> {
    let mut total = 0_u32;
    let mut landings = Vec::new();
    for item in prepared {
        if let PreparedMeta::Cached(meta) = &item.meta {
            let count = u32::try_from(meta.landings.len())
                .map_err(|_| vec![invalid("落地记录数超出 u32")])?;
            total = total.saturating_add(count);
            continue;
        }
        let item_landings = item.meta.landings();
        if item_landings.is_empty() {
            continue;
        }
        landings.clear();
        landings.extend(item_landings.iter().map(|landing| StackLanding {
            pc_start: landing.pc_start,
            pc_end: landing.pc_end,
            landing_pc: landing.landing_pc,
            cleanup: landing.cleanup,
        }));
        let consumed =
            runtime::check_landings(&landings).map_err(|error| vec![invalid(error.message())])?;
        total = total.saturating_add(consumed);
    }
    Ok(total)
}

fn stackmap_name(target: TargetName) -> &'static str {
    match target {
        TargetName::X86_64Linux => ".gugu.stackmap",
        TargetName::X86_64Macos => "__gugu_stackmap",
        TargetName::X86_64Windows => ".gugustk",
        TargetName::Aarch64Linux | TargetName::Aarch64Macos => {
            unreachable!("aarch64 目标不进入 x64 元数据路径")
        }
    }
}

fn unwind_name(target: TargetName) -> &'static str {
    match target {
        TargetName::X86_64Linux => ".eh_frame",
        TargetName::X86_64Macos => "__gugu_unwind",
        TargetName::X86_64Windows => ".xdata",
        TargetName::Aarch64Linux | TargetName::Aarch64Macos => {
            unreachable!("aarch64 目标不进入 x64 元数据路径")
        }
    }
}

type AssignedRvas = (Vec<(usize, u64)>, Vec<u32>);

/// 代码布局：利用 `lir.bodies()` 已按 `instance` 严格升序的性质，将占 90%+ 的 `__gugu_fn_*`
/// 片段直接识别为已有序序列，仅对剩余 ~100 个 glue/登记机器片段做排序并 O(N) 二路归并，
/// 同时直接产出按 `(rva, symbol)` 排序的 `(frag_idx, rva)` 与 `sorted_fragment_order`。
fn assign_rvas<F: Borrow<FragmentPayload>>(
    fragments: &[F],
    target: TargetName,
    required_mask: u8,
) -> Result<AssignedRvas, Vec<Diagnostic>> {
    use std::borrow::Cow;
    let registered = crate::x64::fragments::registered_fragments_ref(target);
    let mut fn_run: Vec<(&str, u64, usize)> = Vec::with_capacity(fragments.len());
    let mut other: Vec<(Cow<'_, str>, u64, Option<usize>)> =
        Vec::with_capacity(registered.len() + 96);
    let mut fn_sorted = true;
    let mut prev_fn: Option<&str> = None;

    for (index, fragment) in fragments.iter().enumerate() {
        let fragment = fragment.borrow();
        let sym = fragment.symbol.as_str();
        let span = (fragment.bytes.len() as u64).max(1);
        if sym.starts_with("__gugu_fn_") {
            if let Some(prev) = prev_fn
                && prev >= sym
            {
                fn_sorted = false;
            }
            prev_fn = Some(sym);
            fn_run.push((sym, span, index));
        } else {
            other.push((Cow::Borrowed(sym), span, Some(index)));
        }
    }
    for blob in registered {
        if !super::fs_native::is_required(blob, required_mask) {
            continue;
        }
        let Some(first) = blob.entries.first() else {
            return Err(vec![invalid("登记机器片段缺少入口符号")]);
        };
        let name = match blob.domain {
            super::fragments::FragmentDomain::Runtime => {
                Cow::Borrowed(super::mangle::runtime_cached(first.glue))
            }
            super::fragments::FragmentDomain::Glue => Cow::Owned(blob.domain.mangle(first.glue)),
        };
        other.push((name, (blob.bytes.len() as u64).max(1), None));
    }

    if !fn_sorted {
        fn_run.sort_unstable_by(|left, right| left.0.cmp(right.0));
    }
    other.sort_unstable_by(|left, right| left.0.cmp(&right.0));

    let mut sorted_rvas = Vec::with_capacity(fragments.len());
    let mut sorted_order = Vec::with_capacity(fragments.len());
    let mut cursor = 0_u64;
    let mut prev_sym: Option<&str> = None;
    let mut i = 0_usize;
    let mut j = 0_usize;

    while i < fn_run.len() || j < other.len() {
        let take_fn = if i < fn_run.len() && j < other.len() {
            fn_run[i].0 <= other[j].0.as_ref()
        } else {
            i < fn_run.len()
        };
        let (sym, span, body) = if take_fn {
            let (s, sp, idx) = fn_run[i];
            i += 1;
            (s, sp, Some(idx))
        } else {
            let (ref s, sp, idx) = other[j];
            j += 1;
            (s.as_ref(), sp, idx)
        };
        if prev_sym == Some(sym) {
            return Err(vec![invalid(&format!("代码符号 {sym} 重复定义"))]);
        }
        prev_sym = Some(sym);
        cursor = cursor.div_ceil(16) * 16;
        if let Some(index) = body {
            sorted_rvas.push((index, cursor));
            sorted_order.push(index as u32);
        }
        cursor = cursor.saturating_add(span);
    }
    Ok((sorted_rvas, sorted_order))
}

/// 按稠密块号/指令号建好的片段站点索引，消除元数据生成中的多次 O(sites) 线性扫描。
struct FragmentIndex {
    /// 指令号 → `fragment.sites` 下标；`u32::MAX` 表示无对应站点。
    inst_site: Vec<u32>,
    /// 块号 → 终结符在 `fragment.sites` 中的下标；`u32::MAX` 表示无对应站点。
    term_site: Vec<u32>,
    /// 块号 → 该块首个站点字节偏移；`u32::MAX` 表示该块无站点。
    block_start: Vec<u32>,
    /// 入口 `morestack_or_poll` 的返回点（首个非 None 站点）。
    morestack_pc: Option<u32>,
}

impl FragmentIndex {
    fn new(body: &Body, fragment: &FragmentPayload) -> Self {
        let mut inst_site = vec![u32::MAX; body.instructions.len()];
        let mut term_site = vec![u32::MAX; body.blocks.len()];
        let mut block_start = vec![u32::MAX; body.blocks.len()];
        let mut morestack_pc = None;
        for (site_idx, site) in fragment.sites.iter().enumerate() {
            let site_idx = u32::try_from(site_idx).expect("站点数适配 u32");
            if morestack_pc.is_none() {
                morestack_pc = site.morestack_pc;
            }
            let block = site.block as usize;
            if let Some(block_data) = body.blocks.get(block) {
                if block_start[block] == u32::MAX {
                    block_start[block] = site.bytes.0;
                }
                if site.instruction == block_data.instructions.end {
                    if term_site[block] == u32::MAX {
                        term_site[block] = site_idx;
                    }
                } else if let Some(slot) = inst_site.get_mut(site.instruction as usize)
                    && *slot == u32::MAX
                {
                    *slot = site_idx;
                }
            }
        }
        Self {
            inst_site,
            term_site,
            block_start,
            morestack_pc,
        }
    }

    fn site<'a>(
        &self,
        body: &Body,
        fragment: &'a FragmentPayload,
        block: u32,
        instruction: u32,
    ) -> Option<&'a SitePayload> {
        let block_data = body.blocks.get(block as usize)?;
        let idx = if instruction == block_data.instructions.end {
            *self.term_site.get(block as usize)?
        } else {
            *self.inst_site.get(instruction as usize)?
        };
        if idx == u32::MAX {
            return None;
        }
        let site = fragment.sites.get(idx as usize)?;
        (site.block == block && site.instruction == instruction).then_some(site)
    }

    fn block_pc(&self, block: u32) -> Option<u32> {
        let pc = *self.block_start.get(block as usize)?;
        (pc != u32::MAX).then_some(pc)
    }
}

/// 在按 `value` 升序排列的 `fragment.values` 中 O(1)/O(log V) 定位值分配项。
fn find_value(fragment: &FragmentPayload, value: u32) -> Option<&super::codegen::ValuePayload> {
    if let Some(item) = fragment.values.get(value as usize)
        && item.value == value
    {
        return Some(item);
    }
    fragment
        .values
        .binary_search_by_key(&value, |item| item.value)
        .ok()
        .map(|index| &fragment.values[index])
}

/// 需要接受跨安全点根完备性门禁检查的受管指针 SSA 值（已过滤掉非指针与可重建值）。
struct TrackedPointer<'a> {
    index: usize,
    kind: u32,
    value: &'a super::codegen::ValuePayload,
}

/// 单函数惰性分析状态：仅在安全点确实涉及局部槽根或受管指针检查时才计算 `InitSlots`/`LiveValues`。
struct BodySafepointState<'a> {
    graph: Option<Graph>,
    init: Option<InitSlots>,
    live: Option<LiveValues>,
    sig_abi: Option<AbiLayout>,
    tracked_pointers: Vec<TrackedPointer<'a>>,
}

impl<'a> BodySafepointState<'a> {
    fn new(body: &Body, fragment: &'a FragmentPayload, need_pointer_check: bool) -> Self {
        let mut tracked_pointers = Vec::new();
        if need_pointer_check {
            for (index, value) in body.values.iter().enumerate() {
                if value.kind.ty != Type::Ptr {
                    continue;
                }
                let Some(kind) = value.kind.provenance.and_then(|it| it.root_kind()) else {
                    continue;
                };
                let Some(found) = find_value(fragment, id(index)) else {
                    continue;
                };
                if fragment.value_segments(found).is_empty() {
                    continue;
                }
                tracked_pointers.push(TrackedPointer {
                    index,
                    kind,
                    value: found,
                });
            }
        }
        Self {
            graph: None,
            init: None,
            live: None,
            sig_abi: None,
            tracked_pointers,
        }
    }

    fn ensure_graph(&mut self, body: &Body) -> Result<&Graph, Vec<Diagnostic>> {
        if self.graph.is_none() {
            self.graph = Some(Graph::new(body).map_err(|error| vec![error])?);
        }
        Ok(self.graph.as_ref().expect("graph 已初始化"))
    }

    fn init(&mut self, body: &Body) -> Result<&InitSlots, Vec<Diagnostic>> {
        if self.init.is_none() {
            let graph = self.ensure_graph(body)?;
            let init = InitSlots::new(body, graph);
            self.init = Some(init);
        }
        Ok(self.init.as_ref().expect("init 已初始化"))
    }

    fn live(&mut self, body: &Body) -> Result<&LiveValues, Vec<Diagnostic>> {
        if self.live.is_none() {
            let graph = self.ensure_graph(body)?;
            let live = LiveValues::new(body, graph);
            self.live = Some(live);
        }
        Ok(self.live.as_ref().expect("live 已初始化"))
    }

    fn signature_abi(&mut self, body: &Body) -> Result<&AbiLayout, Vec<Diagnostic>> {
        if self.sig_abi.is_none() {
            let abi = abi::classify_signature(&body.signature)
                .map_err(|error| vec![invalid(&error.to_string())])?;
            self.sig_abi = Some(abi);
        }
        Ok(self.sig_abi.as_ref().expect("signature abi 已初始化"))
    }
}

enum SafepointPcs<'a> {
    One(u32),
    Slice(&'a [u32]),
}

impl<'a> SafepointPcs<'a> {
    fn as_slice(&self) -> &[u32] {
        match self {
            Self::One(pc) => std::slice::from_ref(pc),
            Self::Slice(slice) => slice,
        }
    }
}

fn machine_compact_safepoints(
    body: &Body,
    fragment: &FragmentPayload,
    site_index: &FragmentIndex,
    target: TargetName,
    anchors: &[LogicalSafepoint],
    cache: Option<&X64PartitionSlots>,
    scratch: &mut SafepointScratch,
) -> Result<(Vec<CompactSafepoint>, bool, bool), Vec<Diagnostic>> {
    if anchors.is_empty() {
        return Ok((Vec::new(), false, false));
    }
    let mut safepoints = Vec::with_capacity(anchors.len());
    let mut has_stack_interior = false;
    let mut runtime_bridge = false;
    let code_size = u32::try_from(fragment.bytes.len()).expect("代码长度适配 u32");
    let need_pointer_check = anchors
        .iter()
        .any(|anchor| matches!(anchor.kind, 0 | 2 | 3));
    let mut state = BodySafepointState::new(body, fragment, need_pointer_check);
    for anchor in anchors {
        let pcs = safepoint_pcs(body, fragment, site_index, anchor)?;
        let pcs = pcs.as_slice();
        // `safepoint_pcs` 直接来自 `site.morestack_pc` 或 `site.call_return_pcs`，
        // 天然位于片段指令边界集合内，只需核对严格小于 `code_size`。
        for &pc in pcs {
            if pc >= code_size {
                return Err(vec![invalid(&format!(
                    "{} 的安全点 PC 不在指令边界",
                    body.name
                ))]);
            }
        }
        let slot_count = if anchor.kind == stackmap::KIND_MORESTACK_ENTRY {
            0
        } else {
            fragment.frame.frame_size / 8
        };
        scratch.reset(slot_count);
        let mut registers = [0_u16; 5];
        let use_slot = safepoint_slot(body, fragment, site_index, anchor);
        place_roots(
            body,
            fragment,
            target,
            anchor,
            use_slot,
            &mut scratch.slots,
            &mut registers,
            &mut scratch.typed,
            &mut state,
            slot_count,
        )?;
        // 条目按五类根分组收集，落地前按帧内字下标排序；同一根在不同变体里可能重复登记，
        // 完全相同的三元组去重一次，同 word 不同 kind 的条目按初始化字节递增（编码契约）。
        if scratch.typed.len() > 1 {
            scratch
                .typed
                .sort_by_key(|root| (root.word, root.init_byte));
            scratch.typed.dedup_by(|next, previous| {
                next.word == previous.word
                    && next.init_byte == previous.init_byte
                    && next.root_kind == previous.root_kind
            });
        }
        if matches!(anchor.kind, 0 | 2 | 3) && registers.iter().any(|mask| *mask != 0) {
            return Err(vec![invalid("调用、挂起或 bridge 点保留了用户寄存器根")]);
        }
        if matches!(anchor.kind, 0 | 2 | 3) {
            verify_live_pointers_are_rooted(
                body,
                fragment,
                anchor,
                use_slot,
                &mut state,
                &scratch.slots,
                &scratch.typed,
            )?;
        }
        if !has_stack_interior
            && (registers[4] != 0 || scratch.slots[4].iter().any(|word| *word != 0))
        {
            has_stack_interior = true;
        }
        if anchor.kind == 3 {
            runtime_bridge = true;
        }
        // 同一锚点的多条调用返回 PC 共享完全相同的逻辑根布局，仅压缩编码并池化一次。
        let map = compact_safepoint_map(
            anchor.kind,
            anchor.dirty,
            slot_count,
            &registers,
            &scratch.slots,
            &scratch.typed,
            cache,
            &mut scratch.record_buf,
        )?;
        let mut flags = 1_u8 << 2;
        if anchor.flags & 1 != 0 {
            flags |= 1;
        }
        if anchor.flags & 2 != 0 {
            flags |= 1 << 1;
        }
        if anchor.dirty {
            flags |= 1 << 3;
        }
        if pcs.len() == 1 {
            safepoints.push(CompactSafepoint {
                pc_offset: pcs[0],
                kind: anchor.kind,
                flags,
                map,
            });
        } else {
            for &pc in &pcs[1..] {
                safepoints.push(CompactSafepoint {
                    pc_offset: pc,
                    kind: anchor.kind,
                    flags,
                    map: Arc::clone(&map),
                });
            }
            safepoints.push(CompactSafepoint {
                pc_offset: pcs[0],
                kind: anchor.kind,
                flags,
                map,
            });
        }
    }
    if safepoints.len() > 1 {
        safepoints.sort_unstable_by_key(|point| point.pc_offset);
        if safepoints
            .windows(2)
            .any(|pair| pair[0].pc_offset >= pair[1].pc_offset)
        {
            return Err(vec![invalid(&format!("{} 的安全点 PC 重叠", body.name))]);
        }
    }
    Ok((safepoints, has_stack_interior, runtime_bridge))
}

/// 锚点对应的全部物理 PC（零分配借用站点内列表）。
///
/// 普通安全点取该站点所有 `call` 的返回点：同一 LIR 点可以发射多条收集 slow call，每条返回
/// PC 都要落进同一语义 map，只登记最后一条会让先返回的那条找不到登记。
fn safepoint_pcs<'a>(
    body: &Body,
    fragment: &'a FragmentPayload,
    site_index: &FragmentIndex,
    anchor: &LogicalSafepoint,
) -> Result<SafepointPcs<'a>, Vec<Diagnostic>> {
    if anchor.kind == stackmap::KIND_MORESTACK_ENTRY {
        return site_index
            .morestack_pc
            .map(SafepointPcs::One)
            .ok_or_else(|| vec![invalid("入口检查没有 morestack 返回点")]);
    }
    let site = site_index
        .site(body, fragment, anchor.block, anchor.instruction)
        .ok_or_else(|| vec![invalid("安全点没有机器站点")])?;
    if site.call_return_pcs.is_empty() {
        return Err(vec![invalid("安全点没有调用返回 PC")]);
    }
    Ok(SafepointPcs::Slice(&site.call_return_pcs))
}

/// 调用、挂起与 bridge 点（kind 0/2/3）的根完备性门禁。
fn verify_live_pointers_are_rooted(
    body: &Body,
    fragment: &FragmentPayload,
    anchor: &LogicalSafepoint,
    use_slot: Option<u32>,
    state: &mut BodySafepointState<'_>,
    slots: &[Vec<u64>; 5],
    typed: &[TypedRoot],
) -> Result<(), Vec<Diagnostic>> {
    let Some(block) = body.blocks.get(anchor.block as usize) else {
        return Err(vec![invalid("根完备性检查引用越界块")]);
    };
    let Some(position) = anchor.instruction.checked_sub(block.instructions.start) else {
        return Err(vec![invalid("根完备性检查的安全点不在所属块指令范围")]);
    };
    if position > block.instructions.end - block.instructions.start {
        return Err(vec![invalid("根完备性检查的安全点越过所属块指令范围")]);
    }
    if state.tracked_pointers.is_empty() {
        return Ok(());
    }
    let _ = state.live(body)?;
    let live = state
        .live
        .as_ref()
        .expect("live 已初始化")
        .after(BlockId(anchor.block), position);
    for tracked in &state.tracked_pointers {
        if !live.is_live(tracked.index) {
            continue;
        }
        let found = tracked.value;
        let code = value_location_at(fragment, found, use_slot)?
            .ok_or_else(|| vec![invalid("跨点存活的受管指针缺少安全点位置")])?;
        if code >= 0 {
            return Err(vec![invalid(&format!(
                "跨点受管的 v{} 停在工作集寄存器而不是 frame slot（root={} range={:?} def={:?}）",
                tracked.index, found.root, found.range, body.values[tracked.index].definition
            ))]);
        }
        let spill = u32::try_from(!code).expect("溢出槽编号适配 u32");
        let Some(offset) = fragment
            .frame
            .spill_slots
            .get(spill as usize)
            .map(|it| it.0)
        else {
            return Err(vec![invalid("溢出槽没有 frame 偏移")]);
        };
        let word = offset / 8;
        let class = usize::try_from(tracked.kind).expect("根种类适配宿主");
        let masked = slots.get(class).is_some_and(|bits| {
            bits.get((word / 64) as usize)
                .is_some_and(|bits| bits >> (word % 64) & 1 == 1)
        });
        let listed = typed
            .iter()
            .any(|root| root.word == word && root.root_kind == tracked.kind);
        if !masked && !listed {
            return Err(vec![invalid(&format!(
                "跨点存活的受管指针 v{} 没有根登记：收集器会漏扫该 frame 槽（root={} kind={} range={:?} word={word}）",
                tracked.index, found.root, tracked.kind, found.range
            ))]);
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "stack map 放置同时写入槽位、寄存器与类型化根"
)]
fn place_roots(
    body: &Body,
    fragment: &FragmentPayload,
    target: TargetName,
    anchor: &LogicalSafepoint,
    use_slot: Option<u32>,
    slots: &mut [Vec<u64>; 5],
    registers: &mut [u16; 5],
    typed: &mut Vec<TypedRoot>,
    state: &mut BodySafepointState<'_>,
    slot_count: u32,
) -> Result<(), Vec<Diagnostic>> {
    let groups = [
        &anchor.roots.direct,
        &anchor.roots.interior,
        &anchor.roots.handle,
        &anchor.roots.compressed,
        &anchor.roots.stack,
    ];
    let mut call_abi: Option<Option<(&crate::lir::body::Call, AbiLayout)>> = None;
    for (class, roots) in groups.iter().enumerate() {
        for root in *roots {
            place_root(
                body,
                fragment,
                target,
                anchor,
                use_slot,
                class,
                root,
                slots,
                registers,
                typed,
                state,
                &mut call_abi,
                slot_count,
            )?;
        }
    }
    Ok(())
}

fn ensure_call_abi<'a, 'b>(
    body: &'a Body,
    target: TargetName,
    anchor: &LogicalSafepoint,
    cache: &'b mut Option<Option<(&'a crate::lir::body::Call, AbiLayout)>>,
) -> Result<Option<(&'a crate::lir::body::Call, &'b AbiLayout)>, Vec<Diagnostic>> {
    if cache.is_none() {
        let computed = match call_of(body, anchor) {
            Some(call) => {
                let abi = abi::classify_call(call, target)
                    .map_err(|error| vec![invalid(&error.to_string())])?;
                Some((call, abi))
            }
            None => None,
        };
        *cache = Some(computed);
    }
    Ok(cache
        .as_ref()
        .expect("call abi 已初始化")
        .as_ref()
        .map(|(call, abi)| (*call, abi)))
}

#[expect(
    clippy::too_many_arguments,
    reason = "stack map 放置同时写入槽位、寄存器与类型化根"
)]
fn place_root<'a>(
    body: &'a Body,
    fragment: &FragmentPayload,
    target: TargetName,
    anchor: &LogicalSafepoint,
    use_slot: Option<u32>,
    class: usize,
    root: &LogicalRoot,
    slots: &mut [Vec<u64>; 5],
    registers: &mut [u16; 5],
    typed: &mut Vec<TypedRoot>,
    state: &mut BodySafepointState<'_>,
    call_abi: &mut Option<Option<(&'a crate::lir::body::Call, AbiLayout)>>,
    slot_count: u32,
) -> Result<(), Vec<Diagnostic>> {
    match root {
        LogicalRoot::Argument { index } => place_argument(
            body, target, anchor, class, *index, registers, slots, state, call_abi, slot_count,
        ),
        LogicalRoot::Slot { slot, offset } if *slot == u32::MAX => place_by_value(
            body, target, anchor, class, *offset, slots, call_abi, slot_count,
        ),
        LogicalRoot::Slot { slot, offset } => place_slot(
            body, fragment, anchor, class, *slot, *offset, slots, typed, state, slot_count,
        ),
        LogicalRoot::Value { value, .. } => place_value(
            fragment, anchor, use_slot, class, *value, slots, registers, slot_count,
        ),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "stack map 放置同时写入槽位、寄存器与类型化根"
)]
fn place_argument<'a>(
    body: &'a Body,
    target: TargetName,
    anchor: &LogicalSafepoint,
    class: usize,
    index: u32,
    registers: &mut [u16; 5],
    slots: &mut [Vec<u64>; 5],
    state: &mut BodySafepointState<'_>,
    call_abi: &mut Option<Option<(&'a crate::lir::body::Call, AbiLayout)>>,
    slot_count: u32,
) -> Result<(), Vec<Diagnostic>> {
    if anchor.kind == stackmap::KIND_MORESTACK_ENTRY {
        let abi = state.signature_abi(body)?;
        if let Some(AbiSlot::Integer(gpr)) = argument_slot(abi, index) {
            set_register(registers, class, gpr)?;
        }
        return Ok(());
    }
    let Some((call, abi)) = ensure_call_abi(body, target, anchor, call_abi)? else {
        return Ok(());
    };
    if let Some(slot) = argument_slot(abi, index)
        && let Some(offset) = super::lower::foreign::outgoing_offset(call.kind, slot, target)
            .map_err(|error| vec![invalid(&error.to_string())])?
    {
        set_slot(slots, class, offset / 8, slot_count)?;
    }
    Ok(())
}

fn argument_slot(abi: &super::abi::AbiLayout, index: u32) -> Option<AbiSlot> {
    abi.arguments
        .iter()
        .find(|argument| argument.index == index)
        .and_then(|argument| argument.slot)
}

#[expect(
    clippy::too_many_arguments,
    reason = "按值聚合槽位放置需复用当前锚点的调用 ABI 分类"
)]
fn place_by_value<'a>(
    body: &'a Body,
    target: TargetName,
    anchor: &LogicalSafepoint,
    class: usize,
    offset: u64,
    slots: &mut [Vec<u64>; 5],
    call_abi: &mut Option<Option<(&'a crate::lir::body::Call, AbiLayout)>>,
    slot_count: u32,
) -> Result<(), Vec<Diagnostic>> {
    let parameter = u32::try_from(offset >> 32).unwrap_or(u32::MAX);
    let word = offset as u32;
    let Some((_, abi)) = ensure_call_abi(body, target, anchor, call_abi)? else {
        return Ok(());
    };
    let Some(AbiSlot::Stack { offset: base }) = argument_slot(abi, parameter) else {
        return Err(vec![invalid("按值聚合副本没有可登记的栈槽")]);
    };
    let byte = base
        .checked_add(word.saturating_mul(8))
        .ok_or_else(|| vec![invalid("按值聚合副本偏移溢出")])?;
    set_slot(slots, class, byte / 8, slot_count)
}

#[expect(
    clippy::too_many_arguments,
    reason = "stack map 放置同时写入槽位、寄存器与类型化根"
)]
fn place_slot(
    body: &Body,
    fragment: &FragmentPayload,
    anchor: &LogicalSafepoint,
    class: usize,
    slot: u32,
    offset: u64,
    slots: &mut [Vec<u64>; 5],
    typed: &mut Vec<TypedRoot>,
    state: &mut BodySafepointState<'_>,
    slot_count: u32,
) -> Result<(), Vec<Diagnostic>> {
    let local = fragment
        .frame
        .locals
        .get(slot as usize)
        .ok_or_else(|| vec![invalid("栈槽根没有对应的 frame 局部")])?;
    let init = state.init(body)?;
    let (word, gate) = crate::metadata::local_root(
        body,
        anchor,
        class,
        slot,
        offset,
        local.0,
        fragment
            .frame
            .init_bases
            .get(slot as usize)
            .copied()
            .flatten(),
        Some(init),
    )
    .map_err(|message| vec![invalid(message)])?;
    if let Some(init_byte) = gate {
        typed.push(TypedRoot {
            word,
            root_kind: u32::try_from(class).expect("根类别适配 u32"),
            init_byte,
        });
        return Ok(());
    }
    set_slot(slots, class, word, slot_count)
}

#[expect(
    clippy::too_many_arguments,
    reason = "值根放置需要片段、锚点、预查槽位与输出表"
)]
fn place_value(
    fragment: &FragmentPayload,
    anchor: &LogicalSafepoint,
    use_slot: Option<u32>,
    class: usize,
    value: u32,
    slots: &mut [Vec<u64>; 5],
    registers: &mut [u16; 5],
    slot_count: u32,
) -> Result<(), Vec<Diagnostic>> {
    let Some(found) = find_value(fragment, value) else {
        return Ok(());
    };
    let Some(code) = value_location_at(fragment, found, use_slot)? else {
        return Ok(());
    };
    if code >= 16 {
        return Err(vec![invalid("受管指针不能放在 XMM")]);
    }
    if code >= 0 {
        if !matches!(anchor.kind, stackmap::KIND_POLL_RESUME) {
            return Err(vec![invalid("该安全点的受管指针必须已经落在栈槽")]);
        }
        let gpr = gpr_from_code(u8::try_from(code).unwrap_or(255))
            .ok_or_else(|| vec![invalid("根寄存器编码非法")])?;
        return set_register(registers, class, gpr);
    }
    let slot = u32::try_from(-code - 1).map_err(|_| vec![invalid("溢出槽编号非法")])?;
    let offset = fragment
        .frame
        .spill_slots
        .get(slot as usize)
        .map(|item| item.0)
        .ok_or_else(|| vec![invalid("溢出槽没有 frame 偏移")])?;
    set_slot(slots, class, offset / 8, slot_count)
}

fn call_of<'a>(body: &'a Body, anchor: &LogicalSafepoint) -> Option<&'a crate::lir::body::Call> {
    let block = body.blocks.get(anchor.block as usize)?;
    if anchor.instruction == block.instructions.end {
        return match &block.terminator {
            Terminator::Invoke { call, .. } => Some(call),
            _ => None,
        };
    }
    match &body.instructions.get(anchor.instruction as usize)?.op {
        crate::lir::body::Op::Call(call) | crate::lir::body::Op::ForeignCall(call) => Some(call),
        _ => None,
    }
}

/// 安全点对应的 `use_slot`：用于判断值根占用的槽区间是否覆盖该点。
fn safepoint_slot(
    body: &Body,
    fragment: &FragmentPayload,
    site_index: &FragmentIndex,
    anchor: &LogicalSafepoint,
) -> Option<u32> {
    let site = site_index.site(body, fragment, anchor.block, anchor.instruction)?;
    let start = site.points.0 as usize;
    let end = site.points.1 as usize;
    let points = fragment.points.get(start..end)?;
    let point = points
        .iter()
        .rev()
        .find(|point| point.kind == 1 || point.kind == 2)
        .or_else(|| points.last())?;
    Some(point.use_slot)
}

fn value_location_at(
    fragment: &FragmentPayload,
    value: &super::codegen::ValuePayload,
    use_slot: Option<u32>,
) -> Result<Option<i64>, Vec<Diagnostic>> {
    let segments = fragment.value_segments(value);
    if segments.is_empty() {
        return Ok(None);
    }
    let slot = use_slot.ok_or_else(|| vec![invalid("值根缺少机器安全点位置")])?;
    let index = segments.partition_point(|segment| segment.1 < slot);
    Ok(segments
        .get(index)
        .filter(|segment| segment.0 <= slot.saturating_add(1))
        .map(|segment| segment.2))
}

fn landings_of(
    body: &Body,
    fragment: &FragmentPayload,
    site_index: &FragmentIndex,
) -> Result<Vec<Landing>, Vec<Diagnostic>> {
    let mut landings = Vec::new();
    for (index, block) in body.blocks.iter().enumerate() {
        let Terminator::Invoke { unwind, .. } = &block.terminator else {
            continue;
        };
        let edge = body
            .edges
            .get(unwind.index())
            .ok_or_else(|| vec![invalid("unwind 边越界")])?;
        let site = site_index
            .site(body, fragment, index as u32, block.instructions.end)
            .ok_or_else(|| vec![invalid("调用终结符没有机器站点")])?;
        let pc_end = site.call_return_pcs.last().copied().unwrap_or(site.bytes.1);
        if pc_end <= site.bytes.0 {
            return Err(vec![invalid("落地范围为空")]);
        }
        let landing_pc = site_index
            .block_pc(edge.to.0)
            .ok_or_else(|| vec![invalid("落地块没有机器字节")])?;
        let cleanup = cleanup_chain(body, edge.to.0);
        landings.push(Landing {
            pc_start: site.bytes.0,
            pc_end,
            landing_pc,
            cleanup,
        });
    }
    if landings.len() > 1 {
        landings.sort_by_key(|landing| landing.pc_start);
    }
    Ok(landings)
}

fn cleanup_chain(body: &Body, block: u32) -> u32 {
    let Some(data) = body.blocks.get(block as usize) else {
        return u32::MAX;
    };
    if data.instructions.start == data.instructions.end
        && matches!(data.terminator, Terminator::ResumePanic { .. })
    {
        return u32::MAX;
    }
    block
}

fn unwind_tables<'a>(prepared: &[Prepared<'a>]) -> Result<UnwindTables<'a>, Vec<Diagnostic>> {
    let landing_cap: usize = prepared.iter().map(|item| item.meta.landings().len()).sum();
    let mut functions = Vec::with_capacity(prepared.len());
    let mut landings = Vec::with_capacity(landing_cap);
    let mut saves = Vec::with_capacity(prepared.len());
    for item in prepared {
        let item_landings = item.meta.landings();
        let start = u32::try_from(landings.len()).expect("落地数量适配 u32");
        let count =
            u16::try_from(item_landings.len()).map_err(|_| vec![invalid("落地记录超过 u16")])?;
        landings.extend_from_slice(item_landings);
        let code_size = u32::try_from(item.fragment.bytes.len()).expect("代码长度适配 u32");
        functions.push(UnwindFunction::new(
            item.rva,
            code_size,
            item.fragment.frame.frame_size,
            &item.fragment.frame.save_offsets,
            start,
            count,
            item.fragment.frame.checked,
        ));
        saves.push(item.fragment.frame.save_offsets.as_slice());
    }
    unwind::verify_records(&functions, &landings).map_err(|message| vec![invalid(&message)])?;
    Ok((functions, landings, saves))
}

/// 每个函数的 unwind 记录、landing 与 callee-saved 保存偏移切片。
type UnwindTables<'a> = (Vec<UnwindFunction>, Vec<Landing>, Vec<&'a [(u8, u32)]>);

fn set_slot(
    slots: &mut [Vec<u64>; 5],
    class: usize,
    index: u32,
    slot_count: u32,
) -> Result<(), Vec<Diagnostic>> {
    if slot_count == 0 || index >= slot_count {
        return Err(vec![invalid("根槽越出 frame")]);
    }
    for (other, bitmap) in slots.iter().enumerate() {
        if other != class && bit_set(bitmap, index) {
            return Err(vec![invalid("同一槽出现在两类根位图")]);
        }
    }
    let lane = (index / 64) as usize;
    slots[class][lane] |= 1_u64 << (index % 64);
    Ok(())
}

fn bit_set(bitmap: &[u64], index: u32) -> bool {
    bitmap
        .get((index / 64) as usize)
        .is_some_and(|word| word & (1_u64 << (index % 64)) != 0)
}

fn set_register(registers: &mut [u16; 5], class: usize, gpr: Gpr) -> Result<(), Vec<Diagnostic>> {
    let bit = gpr_bit(gpr).ok_or_else(|| vec![invalid("rsp 不能作为栈图根")])?;
    if bit & RESERVED_REGISTER_BITS != 0 {
        return Err(vec![invalid("普通函数占用 runtime 保留寄存器")]);
    }
    for (other, mask) in registers.iter().enumerate() {
        if other != class && mask & bit != 0 {
            return Err(vec![invalid("同一寄存器出现在两类根掩码")]);
        }
    }
    registers[class] |= bit;
    Ok(())
}

fn gpr_bit(gpr: Gpr) -> Option<u16> {
    let bit = match gpr {
        Gpr::Rax => 0,
        Gpr::Rbx => 1,
        Gpr::Rcx => 2,
        Gpr::Rdx => 3,
        Gpr::Rsi => 4,
        Gpr::Rdi => 5,
        Gpr::Rbp => 6,
        Gpr::R8 => 7,
        Gpr::R9 => 8,
        Gpr::R10 => 9,
        Gpr::R11 => 10,
        Gpr::R12 => 11,
        Gpr::R13 => 12,
        Gpr::R14 => 13,
        Gpr::R15 => 14,
        Gpr::Rsp => return None,
    };
    Some(1 << bit)
}

fn gpr_from_code(code: u8) -> Option<Gpr> {
    Some(match code {
        0 => Gpr::Rax,
        1 => Gpr::Rcx,
        2 => Gpr::Rdx,
        3 => Gpr::Rbx,
        4 => Gpr::Rsp,
        5 => Gpr::Rbp,
        6 => Gpr::Rsi,
        7 => Gpr::Rdi,
        8 => Gpr::R8,
        9 => Gpr::R9,
        10 => Gpr::R10,
        11 => Gpr::R11,
        12 => Gpr::R12,
        13 => Gpr::R13,
        14 => Gpr::R14,
        15 => Gpr::R15,
        _ => return None,
    })
}

fn fingerprint(metadata: &MachineMetadata) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key("gugu-x64-metadata-v1");
    hasher.update(metadata.stackmap_name.as_bytes());
    hasher.update(metadata.unwind_name.as_bytes());
    hasher.update(metadata.source_name.as_bytes());
    hasher.update(&metadata.stackmap_section);
    hasher.update(&metadata.unwind_section);
    hasher.update(&metadata.source_section);
    *hasher.finalize().as_bytes()
}

fn strip_keeps(metadata: &MachineMetadata, target: TargetName) -> bool {
    let names = [
        metadata.stackmap_name.as_str(),
        metadata.unwind_name.as_str(),
        metadata.source_name.as_str(),
    ];
    required_names(target).iter().all(|required| {
        !required.starts_with(".debug") && *required != ".symtab" && names.contains(required)
    })
}

fn invalid(message: &str) -> Diagnostic {
    super::codegen::invalid_metadata(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::CodeLayout;

    #[test]
    fn compact_safepoint_and_direct_stackmap_match_runtime_codec() {
        let mut slots1 = empty_bitmaps(10);
        slots1[0][0] |= 1_u64 << 0;
        slots1[4][0] |= 1_u64 << 3;
        let layout1 = SafepointLayout {
            pc_offset: 12,
            kind: 0,
            dirty: false,
            copy_allowed: true,
            scan_allowed: true,
            slots: slots1,
            registers: [0; 5],
            typed: vec![TypedRoot {
                word: 5,
                root_kind: 1,
                init_byte: 48,
            }],
            function: 0,
            slot_count: 10,
        };
        let layout2 = SafepointLayout {
            pc_offset: 4,
            kind: 4,
            dirty: false,
            copy_allowed: false,
            scan_allowed: true,
            slots: empty_bitmaps(0),
            registers: [1 << 0, 0, 0, 0, 0],
            typed: vec![],
            function: 0,
            slot_count: 0,
        };
        let code = CodeLayout {
            code_rva: 0x1000,
            code_size: 32,
            frame_size: 88, // 88 % 16 == 8, 11 words
            unwind_index: 0,
            runtime_bridge: false,
            panic_landing: false,
            has_stack_interior: true,
        };
        let expected =
            runtime::encode_stackmap(&[code], &[(0, layout2.clone()), (0, layout1.clone())])
                .expect("参考编码");

        let mut buf = Vec::new();
        let c2 = compact_safepoint(&layout2, None, &mut buf).expect("compact2");
        let c1 = compact_safepoint(&layout1, None, &mut buf).expect("compact1");
        let body = Body {
            revision: crate::lir::body::REVISION,
            instance: [0; 32],
            owner: [0; 32],
            name: "test".to_owned(),
            target: "x86_64-linux".to_owned(),
            signature: crate::lir::body::Signature {
                parameters: vec![],
                results: vec![],
                sret: None,
                by_value: vec![],
            },
            values: vec![],
            blocks: vec![],
            instructions: vec![],
            operands: vec![],
            parameters: vec![],
            edges: vec![],
            predecessors: vec![],
            switch_cases: vec![],
            stack_slots: vec![],
            lifetimes: vec![],
            root_inits: vec![],
            safepoints: vec![],
            barrier_permits: vec![],
            no_safepoint_regions: vec![],
            source_scopes: vec![],
            uses: vec![],
            data: vec![],
            assembly: vec![],
            environments: vec![],
            entry: BlockId(0),
            poll_summary: crate::lir::body::PollSummary::default(),
            poll_interface: crate::lir::body::PollInterface::default(),
        };
        let fragment = FragmentPayload {
            schema: super::super::codegen::CODEGEN_SCHEMA,
            target: "x86_64-linux".to_owned(),
            instance: [0; 32],
            encoder_fingerprint: [0; 32],
            symbol: "__gugu_fn_".to_owned() + &"00".repeat(32),
            symbols: vec![],
            rel8_count: 0,
            hot_block_count: 1,
            cold_block_count: 0,
            abi_integer_args: 0,
            abi_float_args: 0,
            abi_stack_slots: 0,
            sret: false,
            frame: super::super::codegen::FramePayload {
                frame_size: 88,
                payload_bytes: 80,
                outgoing_bytes: 0,
                required_frame: 88,
                entry_required_frame: 96,
                max_leaf_reserve: 0,
                locals: vec![],
                init_bases: vec![],
                spill_slots: vec![],
                scratch_offset: None,
                save_offsets: vec![],
                checked: false,
            },
            points: vec![],
            values: vec![],
            stats: Default::default(),
            sites: vec![],
            bytes: vec![0x90; 32],
            relocations: vec![],
            fingerprint: [0; 32],
            point_outgoing_roots: Box::from([]),
            value_segments: Box::from([]),
            site_u32_pool: Box::from([]),
            site_constraints: Box::from([]),
            site_cold_edges: Box::from([]),
        };
        let prepared = [Prepared {
            rva: 0x1000,
            body: &body,
            body_fingerprint: [0; 32],
            fragment: &fragment,
            slot_index: None,
            meta: PreparedMeta::Owned {
                safepoints: vec![c2, c1],
                landings: vec![],
                has_stack_interior: true,
                runtime_bridge: false,
            },
            has_safepoints: true,
            unwind_index: 0,
        }];
        let unwinds = [UnwindFunction::new(0x1000, 32, 88, &[], 0, 0, false)];
        let raw = crate::runtime::RuntimeRawContractV1::build(
            TargetName::X86_64Linux,
            crate::runtime::RawPlanePolicyV1::default(),
            crate::runtime::RawPlaneDemand::default(),
            crate::runtime::RawResourceDemand::default(),
            crate::runtime::Rt0Demand::default(),
            crate::runtime::SchedulerDemand::default(),
            crate::runtime::WaitDemand::default(),
            crate::runtime::SyncDemand::default(),
            crate::runtime::StackMapDemand::default(),
            crate::runtime::GcMetadataDemand::default(),
            crate::runtime::BarrierDemand::default(),
            crate::runtime::GcPacingDemand::default(),
            crate::runtime::MarkDemand::default(),
            crate::runtime::LocalHeapDemand::default(),
            crate::runtime::CompressionDemand::default(),
            crate::runtime::PlatformProfile::Linux,
        )
        .expect("raw");
        let (actual, _, fc, sc, mc) =
            encode_stackmap_direct(&prepared, &unwinds, &raw, None).expect("直写编码");
        assert_eq!(actual, expected);
        assert_eq!((fc, sc, mc), (1, 2, 2));
        let decoded = runtime::decode_tables(&actual).expect("官方解码器校验通过");
        assert_eq!(decoded.functions.len(), 1);
        assert_eq!(decoded.safepoints.len(), 2);
    }
}
