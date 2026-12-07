//! 内建函数表的 LIR 层：录制 poll 之后的 body，安装时跳过 lowering 与逐 body pass。
//!
//! 表项按 GIR 层判定的可安装集选中（单实例 owner、callee 闭合、与类型宇宙编号无关）。录制
//! 固定用 [`RECORDED_COMPRESSION`]：压缩策略改变 lowering，策略不同的编译不安装本层，这是确定
//! 的分区而不是回退。安装的 body 在 world 级 poll 中按 `poll_interface` 播种，最终 verifier
//! 与现算 body 一样完整运行。

use crate::body::{self, Body};
use crate::hir;
use crate::runtime::{CompressionPolicyV1, RuntimeFunctionArtifactV1, RuntimePrebuiltV1};
use crate::{Diagnostic, invalid};
use gugu_gir::functions::{InstalledFunctions, same_function_partition};
use std::sync::{Arc, Mutex, OnceLock};

/// 最多缓存 8 份不可变 LIR 函数表分区；按 Bytes 所有权与地址身份复用，篡改缓冲必然未命中。
const LIR_PARTITION_CACHE_CAPACITY: usize = 8;

/// 单个已解码安装表项的缓存：记录 body、内容指纹、`verify::structure` 读取的源码边界、
/// 已验证的 oracle 以及按需衍生的纯栈图需求摘要。
struct CachedLirSlot {
    body: Body,
    fingerprint: [u8; 32],
    bounds_valid: bool,
    max_expansion: u32,
    source_bounds: Vec<(u32, u32)>,
    verified_oracle: OnceLock<&'static str>,
    stackmap_demand: OnceLock<crate::stackmap::BodyStackMapDemand>,
}

pub(crate) struct LirPartitionSlots {
    slots: Box<[OnceLock<CachedLirSlot>]>,
}

struct CachedLirPartition {
    target: String,
    /// 持有 `Bytes` 所有权以钉住底层内存地址。
    entries: Vec<RuntimeFunctionArtifactV1>,
    slots: Arc<LirPartitionSlots>,
}

fn lir_partition_cache() -> &'static Mutex<Vec<CachedLirPartition>> {
    static CACHE: OnceLock<Mutex<Vec<CachedLirPartition>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// 取得不可变函数表分区对应的进程内解码/校验槽表（每轮编译只加锁一次）。
pub(crate) fn partition_cache(
    entries: &[RuntimeFunctionArtifactV1],
    target: &str,
) -> Option<Arc<LirPartitionSlots>> {
    if entries.is_empty() {
        return None;
    }
    let mut cache = lir_partition_cache().lock().expect("LIR 函数表缓存锁中毒");
    if let Some(existing) = cache
        .iter()
        .find(|entry| entry.target == target && same_function_partition(&entry.entries, entries))
    {
        return Some(Arc::clone(&existing.slots));
    }
    let slots = Arc::new(LirPartitionSlots {
        slots: (0..entries.len())
            .map(|_| OnceLock::new())
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    });
    if cache.len() == LIR_PARTITION_CACHE_CAPACITY {
        cache.remove(0);
    }
    cache.push(CachedLirPartition {
        target: target.to_owned(),
        entries: entries.to_vec(),
        slots: Arc::clone(&slots),
    });
    Some(slots)
}

fn collect_source_bounds(body: &Body) -> (bool, u32, Vec<(u32, u32)>) {
    let mut bounds_valid = true;
    let mut max_expansion = 0u32;
    let mut bounds: Vec<(u32, u32)> = Vec::new();
    let mut record = |loc: &hir::Location| {
        if loc.start > loc.end {
            bounds_valid = false;
            return;
        }
        max_expansion = max_expansion.max(loc.expansion);
        if let Some((_, max_end)) = bounds.iter_mut().find(|(src, _)| *src == loc.source) {
            *max_end = (*max_end).max(loc.end);
        } else {
            bounds.push((loc.source, loc.end));
        }
    };
    for scope in &body.source_scopes {
        record(&scope.location);
    }
    for block in &body.blocks {
        record(&block.source.location);
    }
    for instruction in &body.instructions {
        record(&instruction.source.location);
    }
    (bounds_valid, max_expansion, bounds)
}

/// 检查已缓存的安装表项是否已对同一标准 `TargetOracle` 通过完整 `verify::verify` 且满足当前 `module` 的源码边界。
pub(crate) fn is_preverified(
    cache: &LirPartitionSlots,
    slot_index: usize,
    module: &hir::Module,
    oracle_id: Option<&'static str>,
) -> bool {
    let Some(oracle_id) = oracle_id else {
        return false;
    };
    let Some(slot) = cache.slots.get(slot_index).and_then(OnceLock::get) else {
        return false;
    };
    slot.verified_oracle.get().copied() == Some(oracle_id)
        && slot.bounds_valid
        && usize::try_from(slot.max_expansion).is_ok_and(|exp| exp <= module.expansions.len())
        && slot.source_bounds.iter().all(|&(src, max_end)| {
            module
                .sources
                .get(src as usize)
                .is_some_and(|source| max_end <= source.length)
        })
}

/// 在完整 `verify::verify` 通过后标记该槽位已对该标准 oracle 验证通过。
pub(crate) fn mark_verified(cache: &LirPartitionSlots, slot_index: usize, oracle_id: &'static str) {
    if let Some(slot) = cache.slots.get(slot_index).and_then(OnceLock::get) {
        let _ = slot.verified_oracle.set(oracle_id);
    }
}

/// 读取或懒计算已安装槽位对应的单体栈图需求摘要。
pub(crate) fn stackmap_demand<'a>(
    cache: &'a LirPartitionSlots,
    slot_index: usize,
    body: &Body,
) -> Result<Option<&'a crate::stackmap::BodyStackMapDemand>, Diagnostic> {
    let Some(slot) = cache.slots.get(slot_index).and_then(OnceLock::get) else {
        return Ok(None);
    };
    debug_assert_eq!(slot.body.instance, body.instance);
    if let Some(demand) = slot.stackmap_demand.get() {
        return Ok(Some(demand));
    }
    let computed = crate::stackmap::derive_body_demand(body)?;
    let _ = slot.stackmap_demand.set(computed);
    Ok(slot.stackmap_demand.get())
}

/// 层名前缀：`function_revisions` 里属于本层的条目。
const LAYER: &str = "lir.";

/// 录制函数表时使用的压缩策略。
pub const RECORDED_COMPRESSION: CompressionPolicyV1 = CompressionPolicyV1::disabled();

/// 本层的 revision，按层名排序；安装端要求与物化表里 `lir.` 前缀的条目完全一致。
pub fn revisions() -> Vec<(String, u32)> {
    vec![
        ("lir.body".to_owned(), body::REVISION),
        (
            "lir.passes".to_owned(),
            crate::pass::policy::PASS_PIPELINE_REVISION,
        ),
        (
            "lir.poll_cost".to_owned(),
            crate::pass::policy::POLL_COST_REVISION,
        ),
        ("lir.schema".to_owned(), crate::SCHEMA),
    ]
}

/// 录制：poll 之后 body 的规范编码。
pub fn encode(body: &Body) -> Vec<u8> {
    crate::canonical::to_vec(body).expect("LIR body 编码")
}

/// 本次编译可安装的 LIR 表项；压缩策略与录制不同则为空。
///
/// 层 revision 与当前编译器不符是 compiler invariant：同一编译器构建的物化表必须一致。
pub(crate) fn entries(
    prebuilt: Option<&RuntimePrebuiltV1>,
    compression: CompressionPolicyV1,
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
        return Err(invalid("内建函数表的 LIR 层 revision 与当前编译器不符"));
    }
    Ok(if compression == RECORDED_COMPRESSION {
        prebuilt.functions_for(goal)
    } else {
        &[]
    })
}

/// 安装：解码表项的 LIR 层，并核对 revision、实例与目标，同时直接从规范字节求 body 指纹。
///
/// `Body` 仅含定长标量、字符串、序列与枚举且 `canonical::from_slice` 严格校验布尔判别与尾随字节，
/// 因此解码成功时 `&entry.lir` 与 `canonical::to_vec(&body)` 逐字节相同；直接哈希原字节并按不可变
/// 分区缓存已解码结果，省去热编译对上千个未修改安装 body 的重复反序列化与哈希。
pub(crate) fn decode_cached(
    installed: &InstalledFunctions,
    entries: &[RuntimeFunctionArtifactV1],
    cache: Option<&LirPartitionSlots>,
    instance: &[u8; 32],
    target: &str,
) -> Result<Option<(Body, [u8; 32], usize)>, Diagnostic> {
    if entries.is_empty() {
        return Ok(None);
    }
    let Some(slot_index) = installed.entry_index(instance) else {
        return Ok(None);
    };
    if let Some(slot) = cache
        .and_then(|cache| cache.slots.get(slot_index))
        .and_then(OnceLock::get)
    {
        if slot.body.revision != body::REVISION
            || slot.body.instance != *instance
            || slot.body.target != target
        {
            return Err(invalid("内建函数表的 LIR 层没有绑定当前实例或目标"));
        }
        return Ok(Some((slot.body.clone(), slot.fingerprint, slot_index)));
    }
    let entry = &entries[slot_index];
    let body: Body = crate::canonical::from_slice(&entry.lir)
        .map_err(|_| invalid("内建函数表的 LIR 层不能解码"))?;
    if body.revision != body::REVISION || body.instance != *instance || body.target != target {
        return Err(invalid("内建函数表的 LIR 层没有绑定当前实例或目标"));
    }
    let fingerprint = gugu_base::hash::hash_domain("gugu-lir-body-v1", &entry.lir);
    if let Some(cell) = cache.and_then(|cache| cache.slots.get(slot_index)) {
        let (bounds_valid, max_expansion, source_bounds) = collect_source_bounds(&body);
        let _ = cell.set(CachedLirSlot {
            body: body.clone(),
            fingerprint,
            bounds_valid,
            max_expansion,
            source_bounds,
            verified_oracle: OnceLock::new(),
            stackmap_demand: OnceLock::new(),
        });
    }
    Ok(Some((body, fingerprint, slot_index)))
}
