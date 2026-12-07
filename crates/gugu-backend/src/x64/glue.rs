//! runtime glue 绑定：把 glue 名解析为镜像内的唯一定义。
//!
//! 绑定表在 `BuildIr` 内、LIR 冻结之后解析：`Item` 条目在内建源里找到唯一的非泛型 `fn`
//! 定义与唯一实例；`Fragment` 条目由登记机器片段提供（放置与符号登记在镜像写出阶段）。
//! 被 LIR 引用的 glue 缺失定义、定义重复、实例不唯一或调用点 ABI 形状不一致都在写出镜像
//! 前失败（`E0062`），不再静默兜底到 stub；未被引用的条目留给后续阶段补齐定义。

use crate::hir;
use crate::lir;
use crate::lir::body::{Body, CallTarget, Op, Terminator, Value, ValueType};
use crate::runtime::{GLUE_DEFS, GlueDef, GlueDefKind, RuntimeResources};
use crate::x64::fast_key::{FastSymSet, HashMap32, fold_body_fingerprints};
use crate::x64::{abi, mangle};
use crate::{Diagnostic, diagnostics::DiagnosticCode};
use foldhash::{HashMap, HashSet};
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// op 形式隐含调用的 glue 目录：这些 op 没有 `Call` 节点，lowering 时才发出对 runtime 的
/// 调用。引用判定、glue 闭合检查与 lowering 必须共用这一份目录，否则某个 op 的入口缺失会
/// 绕过 E0062 直达镜像。返回 `None` 表示该 op 不隐含 runtime 调用（`Call`/`ForeignCall` 走
/// 各自的调用点判定；`PlatformCall`/`RuntimeMachineCall` 的 glue 名来自 op 自身）。
pub fn implied_glue(op: &Op) -> Option<&'static str> {
    Some(match op {
        Op::RegionPublish { .. } => "gc_region_publish",
        Op::RegionReset { .. } => "gc_region_reset",
        Op::PromoteManaged { .. } => "gc_region_promote",
        Op::RegionTransfer { .. } => "gc_region_transfer",
        Op::MarkTicketBatch => "gc_mark_ticket_batch",
        Op::EdgeDeltaBatch => "gc_edge_delta_batch",
        Op::ResolveSharedHandle => "gc_resolve_shared_handle",
        Op::SharedAccessBegin { .. } => "gc_shared_access_begin",
        Op::SharedAccessEnd { .. } => "gc_shared_access_end",
        Op::SharedFieldBarrier { .. } | Op::SharedFieldBarrierReserved { .. } => {
            "gc_shared_field_barrier"
        }
        Op::ForwardSharedHandle => "gc_forward_shared_handle",
        Op::GcWriteBarrierReserved { .. } => "gc_write_barrier_reserved",
        Op::GcWriteBarrier { .. } => "gc_write_barrier",
        Op::GcAlloc { placement, .. } => match placement {
            crate::gir::placement::PlacementKind::SharedHeap => "gc_shared_alloc",
            crate::gir::placement::PlacementKind::TurnRegion => "gc_region_slow",
            _ => "gc_alloc_slow",
        },
        Op::RegionAlloc { .. } => "gc_region_slow",
        // 机器原语同样是对 runtime 的直接调用：它们的入口名由 op 自身决定。
        Op::RuntimeMachineCall(machine) => machine.name(),
        _ => return None,
    })
}

/// 分配 ABI 的传出车道数：`rax/rbx/rcx/rdx` 四参、结果在 `rax`。
///
/// 与 `backend/x64/lower/alloc.rs::slow_alloc` 的寄存器落位是同一契约，由
/// `allocation_slow_abi_moves_bytes_before_immediates` 在 machine 级钉住。
pub const ALLOCATION_ABI_LANES: usize = 4;

/// region 生命周期入口的车道数：`publish` 收计划编号与 export 声明两参，其余三个只收计划编号；
/// 结果都为空。与 `backend/x64/lower/alloc.rs::region_end` 的寄存器落位是同一契约。
pub const REGION_END_LANES_PUBLISH: usize = 2;
pub const REGION_END_LANES_SIMPLE: usize = 1;

/// 该 op 的隐含调用由 lowering 合成传出参数时所应满足的 ABI 形状：`(参数车道数, 结果车道数)`。
///
/// 分配族（`GcAlloc`/`RegionAlloc`）由 `slow_alloc` 合成四整数参 + 单整数结果：bytes 取自
/// 操作数，type_id/align/flags 是立即数。region 生命周期入口（`RegionPublish` 的 plan 与
/// export、其余三个的 plan）由 `region_end` 合成立即数实参、结果为空。这些 op 的操作数车道数
/// 与 ABI 车道数无关，逐条车道比对不成立，只能校验形状。
///
/// 返回 `None` 的 op 走 `runtime_named`：操作数即 ABI 车道，逐条比对成立。
pub fn implied_glue_synthesized_shape(op: &Op) -> Option<(usize, usize)> {
    match op {
        Op::GcAlloc { .. } | Op::RegionAlloc { .. } => Some((ALLOCATION_ABI_LANES, 1)),
        Op::RegionPublish { .. } => Some((REGION_END_LANES_PUBLISH, 0)),
        Op::RegionReset { .. } | Op::PromoteManaged { .. } | Op::RegionTransfer { .. } => {
            Some((REGION_END_LANES_SIMPLE, 0))
        }
        _ => None,
    }
}

/// glue 的最终定义目标。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingTarget {
    /// Gugu 源项定义：绑定实例的函数体符号改为 `mangle_runtime(glue)`。
    Instance([u8; 32]),
    /// 镜像 writer 放置的登记机器片段。
    Fragment,
}

#[derive(Debug, Eq, PartialEq)]
struct ResolvedGlueInner {
    map: BTreeMap<&'static str, BindingTarget>,
    /// 实例键 → glue 名，按实例键升序，供遍历稳定输出。
    instance_to_glue: Vec<([u8; 32], &'static str)>,
    /// 实例键 → glue 名 O(1) 恒等哈希直查表，免除上千次二分查找。
    instance_map: HashMap32<&'static str>,
    /// 构造时从进程只读符号表借用；热路径点查 O(1) 且零堆字符串分配。
    symbols: FastSymSet<&'static str>,
}

/// 已验证的 runtime glue 绑定表；按 glue 名稳定排序。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeGlueBindings {
    inner: Arc<ResolvedGlueInner>,
    /// 升序去重的 runtime owner 键表，跨同 HIR 热编译共享 `Arc` 切片，免重复收集、排序与大块哈希。
    runtime_owners: Arc<[[u8; 32]]>,
    /// 本次 LIR 是否包含 `ForeignBridge` / `ForeignBridgeDirtyCpu` 调用点，供 `plan` 按需跳过整表扫描。
    has_foreign_bridge: bool,
    fingerprint: [u8; 32],
}

enum FoundDef<'a> {
    Single(&'a hir::Definition),
    Duplicate,
}

enum OwnerBody {
    Single(usize),
    Duplicate,
}

const GLUE_OWNERS_CACHE_CAPACITY: usize = 2;
const GLUE_RESOLVE_CACHE_CAPACITY: usize = 4;

type UnsealedCacheKey = ([u8; 32], [u8; 32], usize, (u64, u64));
type SealedCacheKey = ([u8; 32], [u8; 32], usize, (u64, u64), [u8; 32]);

struct CachedUnsealedGlues {
    key: UnsealedCacheKey,
    inner: Arc<ResolvedGlueInner>,
    has_foreign_bridge: bool,
}

struct CachedSealedGlues {
    key: SealedCacheKey,
    bindings: RuntimeGlueBindings,
}

struct CachedRuntimeOwners {
    key: ([u8; 32], [u8; 32]),
    owners: Arc<[[u8; 32]]>,
    last_sealed: Option<([u8; 32], [u8; 32])>,
}

fn glue_unsealed_cache() -> &'static std::sync::Mutex<Vec<CachedUnsealedGlues>> {
    static CACHE: OnceLock<std::sync::Mutex<Vec<CachedUnsealedGlues>>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn glue_sealed_cache() -> &'static std::sync::Mutex<Vec<CachedSealedGlues>> {
    static CACHE: OnceLock<std::sync::Mutex<Vec<CachedSealedGlues>>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn glue_owners_cache() -> &'static std::sync::Mutex<Vec<CachedRuntimeOwners>> {
    static CACHE: OnceLock<std::sync::Mutex<Vec<CachedRuntimeOwners>>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

#[inline]
fn is_standard_glue_defs(defs: &[GlueDef]) -> bool {
    (std::ptr::eq(defs.as_ptr(), GLUE_DEFS.as_ptr()) && defs.len() == GLUE_DEFS.len())
        || defs == GLUE_DEFS
}

fn runtime_sources_digest(resources: &RuntimeResources<'_>) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    for path in resources.runtime_paths() {
        hasher.update(path.as_bytes());
        hasher.update(&[0]);
    }
    hasher.update(&[1]);
    for blob in resources.source_blobs() {
        hasher.update(blob.logical_path.as_bytes());
        hasher.update(&[0]);
        hasher.update(&blob.content_digest);
    }
    *hasher.finalize().as_bytes()
}

fn hash_binding_map(map: &BTreeMap<&'static str, BindingTarget>) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    for (&glue, &target) in map {
        hasher.update(glue.as_bytes());
        match target {
            BindingTarget::Instance(instance) => {
                hasher.update(&[1]);
                hasher.update(&instance);
            }
            BindingTarget::Fragment => {
                hasher.update(&[0]);
            }
        }
    }
    *hasher.finalize().as_bytes()
}

impl RuntimeGlueBindings {
    /// 解析登记表：被引用的 `Item` glue 必须有唯一的非泛型定义与唯一实例。
    pub fn resolve(
        resources: &RuntimeResources<'_>,
        hir: &hir::Validated,
        lir: &lir::Validated,
    ) -> Result<Self, Diagnostic> {
        let defs = resources.glue_defs();
        let sources_digest = runtime_sources_digest(resources);
        let standard_defs = is_standard_glue_defs(defs);
        let body_fold = if standard_defs {
            fold_body_fingerprints(lir)
        } else {
            (0, 0)
        };
        let sealed_key = (
            hir.fingerprint(),
            lir.fingerprint(),
            lir.body_count(),
            body_fold,
            sources_digest,
        );
        if standard_defs {
            let cache = glue_sealed_cache().lock().expect("runtime glue 缓存锁中毒");
            if let Some(entry) = cache.iter().find(|entry| entry.key == sealed_key) {
                return Ok(entry.bindings.clone());
            }
        }

        let mut bindings =
            Self::resolve_defs_unsealed_cached(defs, hir, lir, standard_defs, body_fold)?;
        let owners_key = (hir.fingerprint(), sources_digest);
        let map_digest = hash_binding_map(&bindings.inner.map);
        let mut owners_hit = false;
        {
            let cache = glue_owners_cache()
                .lock()
                .expect("runtime owners 缓存锁中毒");
            if let Some(entry) = cache.iter().find(|entry| entry.key == owners_key) {
                bindings.runtime_owners = Arc::clone(&entry.owners);
                owners_hit = true;
                if let Some((cached_map, cached_fp)) = entry.last_sealed
                    && cached_map == map_digest
                {
                    bindings.fingerprint = cached_fp;
                    if standard_defs {
                        let mut scache =
                            glue_sealed_cache().lock().expect("runtime glue 缓存锁中毒");
                        if !scache.iter().any(|e| e.key == sealed_key) {
                            while scache.len() >= GLUE_RESOLVE_CACHE_CAPACITY {
                                scache.remove(0);
                            }
                            scache.push(CachedSealedGlues {
                                key: sealed_key,
                                bindings: bindings.clone(),
                            });
                        }
                    }
                    return Ok(bindings);
                }
            }
        }
        if !owners_hit {
            let module = hir.module();
            let is_runtime_source = runtime_source_mask(resources, module);
            let mut owners = Vec::new();
            for definition in &module.definitions {
                if let Some(location) = &definition.location
                    && is_runtime_source
                        .get(location.source as usize)
                        .copied()
                        .unwrap_or(false)
                {
                    owners.push(definition.key);
                }
            }
            owners.sort_unstable_by(crate::x64::fast_key::cmp_bytes32);
            owners.dedup();
            bindings.runtime_owners = Arc::from(owners);
        }
        let bindings = bindings.sealed();
        {
            let mut cache = glue_owners_cache()
                .lock()
                .expect("runtime owners 缓存锁中毒");
            if let Some(entry) = cache.iter_mut().find(|entry| entry.key == owners_key) {
                entry.last_sealed = Some((map_digest, bindings.fingerprint));
            } else {
                while cache.len() >= GLUE_OWNERS_CACHE_CAPACITY {
                    cache.remove(0);
                }
                cache.push(CachedRuntimeOwners {
                    key: owners_key,
                    owners: Arc::clone(&bindings.runtime_owners),
                    last_sealed: Some((map_digest, bindings.fingerprint)),
                });
            }
        }
        if standard_defs {
            let mut scache = glue_sealed_cache().lock().expect("runtime glue 缓存锁中毒");
            if !scache.iter().any(|e| e.key == sealed_key) {
                while scache.len() >= GLUE_RESOLVE_CACHE_CAPACITY {
                    scache.remove(0);
                }
                scache.push(CachedSealedGlues {
                    key: sealed_key,
                    bindings: bindings.clone(),
                });
            }
        }
        Ok(bindings)
    }

    /// 供可达性分析使用的轻量解析入口：校验全部定义、ABI 与闭合约束，跳过 `runtime_owners` 与 `sealed()` 指纹。
    pub(crate) fn resolve_for_reachability(
        resources: &RuntimeResources<'_>,
        hir: &hir::Validated,
        lir: &lir::Validated,
    ) -> Result<Self, Diagnostic> {
        let defs = resources.glue_defs();
        let standard_defs = is_standard_glue_defs(defs);
        let body_fold = if standard_defs {
            fold_body_fingerprints(lir)
        } else {
            (0, 0)
        };
        Self::resolve_defs_unsealed_cached(defs, hir, lir, standard_defs, body_fold)
    }

    /// 按给定定义表解析；确定性测试用合成表覆盖缺失、重复与签名不一致。
    pub fn resolve_defs(
        defs: &[GlueDef],
        hir: &hir::Validated,
        lir: &lir::Validated,
    ) -> Result<Self, Diagnostic> {
        let standard_defs = is_standard_glue_defs(defs);
        let body_fold = if standard_defs {
            fold_body_fingerprints(lir)
        } else {
            (0, 0)
        };
        Ok(Self::resolve_defs_unsealed_cached(defs, hir, lir, standard_defs, body_fold)?.sealed())
    }

    fn resolve_defs_unsealed_cached(
        defs: &[GlueDef],
        hir: &hir::Validated,
        lir: &lir::Validated,
        standard_defs: bool,
        body_fold: (u64, u64),
    ) -> Result<Self, Diagnostic> {
        let cache_key = (
            hir.fingerprint(),
            lir.fingerprint(),
            lir.body_count(),
            body_fold,
        );
        if standard_defs {
            let cache = glue_unsealed_cache()
                .lock()
                .expect("runtime glue 轻量缓存锁中毒");
            if let Some(entry) = cache.iter().find(|entry| entry.key == cache_key) {
                return Ok(Self {
                    inner: Arc::clone(&entry.inner),
                    runtime_owners: Arc::from([]),
                    has_foreign_bridge: entry.has_foreign_bridge,
                    fingerprint: [0; 32],
                });
            }
        }
        let resolved = Self::resolve_defs_unsealed(defs, hir, lir)?;
        if standard_defs {
            let mut cache = glue_unsealed_cache()
                .lock()
                .expect("runtime glue 轻量缓存锁中毒");
            if !cache.iter().any(|entry| entry.key == cache_key) {
                while cache.len() >= GLUE_RESOLVE_CACHE_CAPACITY {
                    cache.remove(0);
                }
                cache.push(CachedUnsealedGlues {
                    key: cache_key,
                    inner: Arc::clone(&resolved.inner),
                    has_foreign_bridge: resolved.has_foreign_bridge,
                });
            }
        }
        Ok(resolved)
    }

    fn resolve_defs_unsealed(
        defs: &[GlueDef],
        hir: &hir::Validated,
        lir: &lir::Validated,
    ) -> Result<Self, Diagnostic> {
        let module = hir.module();
        let bodies = lir.bodies();
        // 第一步：只索引 defs 里实际提及的 (source, item)，单遍扫描 module.definitions。
        let mut wanted_sources: HashSet<&str> = HashSet::default();
        let mut wanted_items: HashMap<(&str, &str), Option<FoundDef<'_>>> =
            HashMap::with_capacity_and_hasher(defs.len(), Default::default());
        for def in defs {
            if let GlueDefKind::Item { source, item } = &def.def {
                wanted_sources.insert(*source);
                wanted_items.insert((*source, *item), None);
            }
        }
        if !wanted_items.is_empty() {
            let source_paths: Vec<Option<&str>> = module
                .sources
                .iter()
                .map(|source| {
                    let path = source.path.as_str();
                    wanted_sources.contains(path).then_some(path)
                })
                .collect();
            for candidate in &module.definitions {
                if candidate.kind != hir::DefinitionKind::Function {
                    continue;
                }
                let Some(location) = &candidate.location else {
                    continue;
                };
                let Some(src_path) =
                    source_paths[usize::try_from(location.source).expect("source 下标")]
                else {
                    continue;
                };
                if let Some(slot) = wanted_items.get_mut(&(src_path, candidate.name.as_str())) {
                    *slot = Some(match slot {
                        None => FoundDef::Single(candidate),
                        Some(_) => FoundDef::Duplicate,
                    });
                }
            }
        }

        // 第二步：仅对候选 glue 的 ~50 个 owner 键建小表并单遍匹配 LIR bodies，省去全量双 HashMap 插入。
        let mut wanted_owners: HashMap<[u8; 32], Option<OwnerBody>> =
            HashMap::with_capacity_and_hasher(wanted_items.len(), Default::default());
        for found in wanted_items.values().flatten() {
            if let FoundDef::Single(definition) = found
                && definition.parameters.is_empty()
                && definition.obligations.is_empty()
            {
                wanted_owners.insert(definition.key, None);
            }
        }
        if !wanted_owners.is_empty() {
            for (idx, body) in bodies.iter().enumerate() {
                if let Some(slot) = wanted_owners.get_mut(&body.owner) {
                    *slot = Some(match slot {
                        None => OwnerBody::Single(idx),
                        Some(_) => OwnerBody::Duplicate,
                    });
                }
            }
        }

        // 第三步：按 defs 顺序组装绑定表并直接保留命中的 body 下标，免去 `instance_bodies` 反查表。
        let mut map = BTreeMap::new();
        let mut item_body_by_glue: HashMap<&'static str, &Body> =
            HashMap::with_capacity_and_hasher(wanted_owners.len(), Default::default());
        let mut missing_items: Vec<(&'static str, &'static str, &'static str)> = Vec::new();
        for def in defs {
            let target = match &def.def {
                GlueDefKind::Fragment => BindingTarget::Fragment,
                GlueDefKind::Item { source, item } => {
                    match wanted_items.get(&(*source, *item)).and_then(|s| s.as_ref()) {
                        Some(FoundDef::Duplicate) => {
                            return Err(binding_error(format!(
                                "runtime glue `{}` 在 {source} 中重复定义 `{item}`",
                                def.glue
                            )));
                        }
                        None => {
                            missing_items.push((def.glue, source, item));
                            continue;
                        }
                        Some(FoundDef::Single(definition)) => {
                            if !definition.parameters.is_empty()
                                || !definition.obligations.is_empty()
                            {
                                return Err(binding_error(format!(
                                    "runtime glue `{}` 的绑定函数 `{item}` 必须是泛型无关的",
                                    def.glue
                                )));
                            }
                            match wanted_owners.get(&definition.key).and_then(|s| s.as_ref()) {
                                Some(OwnerBody::Duplicate) => {
                                    return Err(binding_error(format!(
                                        "runtime glue `{}` 的绑定函数 `{item}` 有多个实例",
                                        def.glue
                                    )));
                                }
                                None => {
                                    missing_items.push((def.glue, source, item));
                                    continue;
                                }
                                Some(OwnerBody::Single(body_idx)) => {
                                    let body = &bodies[*body_idx];
                                    item_body_by_glue.insert(def.glue, body);
                                    BindingTarget::Instance(body.instance)
                                }
                            }
                        }
                    }
                }
            };
            if map.insert(def.glue, target).is_some() {
                return Err(binding_error(format!(
                    "runtime glue `{}` 重复登记",
                    def.glue
                )));
            }
        }

        // 第四步：按规范序检查特殊 glue 签名、构造 O(1) 符号集并完成单遍 ABI + 闭合 + 缺席引用检查。
        let mut instance_to_glue = Vec::with_capacity(item_body_by_glue.len());
        let mut instance_map: HashMap32<&'static str> =
            HashMap32::with_capacity_and_hasher(item_body_by_glue.len(), Default::default());
        let mut symbols: FastSymSet<&'static str> =
            FastSymSet::with_capacity_and_hasher(map.len(), Default::default());
        let mut defined_glues: HashSet<&'static str> =
            HashSet::with_capacity_and_hasher(map.len(), Default::default());
        let mut pre_abi_error: Option<Diagnostic> = None;
        for (&glue, &target) in &map {
            symbols.insert(mangle::runtime_cached(glue));
            defined_glues.insert(glue);
            if let BindingTarget::Instance(instance) = target {
                instance_to_glue.push((instance, glue));
                instance_map.insert(instance, glue);
                if pre_abi_error.is_none()
                    && matches!(glue, "foreign_dispatch" | "foreign_dirty_dispatch")
                    && let Some(&body) = item_body_by_glue.get(glue)
                    && (body.signature.parameters.len() != 4
                        || !body
                            .signature
                            .parameters
                            .iter()
                            .all(|ty| *ty == ValueType::scalar(crate::lir::body::Type::I64))
                        || !body.signature.results.is_empty())
                {
                    pre_abi_error = Some(binding_error(
                        "foreign_dispatch 必须是四个机器字参数且无返回车道",
                    ));
                }
            }
        }
        instance_to_glue.sort_unstable_by_key(|(key, _)| *key);

        let check_missing = !missing_items.is_empty();
        let mut missing_set: HashSet<&str> = HashSet::default();
        let mut check_foreign_missing = false;
        if check_missing {
            missing_set.reserve(missing_items.len());
            for &(glue, _, _) in &missing_items {
                missing_set.insert(glue);
                if matches!(glue, "foreign_dispatch" | "foreign_dirty_dispatch") {
                    check_foreign_missing = true;
                }
            }
        }
        let mut referenced_missing: HashSet<&str> = HashSet::default();
        let mut site_abi_error: Option<(&'static str, Diagnostic)> = None;
        let mut closure_error: Option<Diagnostic> = None;
        let mut has_foreign_bridge = false;

        let is_defined = |glue: &str| defined_glues.contains(glue) || Self::is_pending_glue(glue);

        for site in bodies {
            for (index, instruction) in site.instructions.iter().enumerate() {
                if let Some(glue) = implied_glue(&instruction.op) {
                    if check_missing && missing_set.contains(glue) {
                        referenced_missing.insert(glue);
                    }
                    if closure_error.is_none() && !is_defined(glue) {
                        closure_error = Some(binding_error(format!(
                            "runtime glue `{glue}` 被 `{}` 引用但没有任何定义",
                            site.name
                        )));
                    }
                    if pre_abi_error.is_none()
                        && let Some(&body) = item_body_by_glue.get(glue)
                        && site_abi_error.as_ref().is_none_or(|(prev, _)| glue < *prev)
                        && !implied_abi_matches(site, instruction, body)
                    {
                        site_abi_error = Some((
                            glue,
                            binding_error(format!(
                                "runtime glue `{glue}` 在 `{}` 第 {index} 条指令的隐含调用车道形状与绑定函数不一致",
                                site.name
                            )),
                        ));
                    }
                }
                if let Op::Call(call) | Op::ForeignCall(call) = &instruction.op {
                    if let Some(dispatcher) = super::lower::foreign::dispatcher(call.kind) {
                        has_foreign_bridge = true;
                        if check_foreign_missing && missing_set.contains(dispatcher) {
                            referenced_missing.insert(dispatcher);
                        }
                    }
                    if let CallTarget::Runtime(runtime) = &call.target {
                        let glue = mangle::runtime_call_name(*runtime);
                        if check_missing && missing_set.contains(glue) {
                            referenced_missing.insert(glue);
                        }
                        if pre_abi_error.is_none()
                            && let Some(&body) = item_body_by_glue.get(glue)
                            && site_abi_error.as_ref().is_none_or(|(prev, _)| glue < *prev)
                            && (!runtime_abi_types_match(
                                &call.parameters,
                                &body.signature.parameters,
                            ) || !runtime_abi_types_match(
                                &call.results,
                                &body.signature.results,
                            ))
                        {
                            site_abi_error = Some((
                                glue,
                                binding_error(format!(
                                    "runtime glue `{glue}` 在 `{}` 的调用点 ABI 形状与绑定函数不一致：call={:?}/{:?} bound={:?}/{:?}",
                                    site.name,
                                    call.parameters,
                                    call.results,
                                    body.signature.parameters,
                                    body.signature.results
                                )),
                            ));
                        }
                    }
                }
            }
            for block in &site.blocks {
                match &block.terminator {
                    Terminator::TailCall { call, .. } => {
                        if super::lower::foreign::dispatcher(call.kind).is_some() {
                            has_foreign_bridge = true;
                        }
                    }
                    Terminator::Invoke { call, .. } => {
                        if let Some(dispatcher) = super::lower::foreign::dispatcher(call.kind) {
                            has_foreign_bridge = true;
                            if check_foreign_missing && missing_set.contains(dispatcher) {
                                referenced_missing.insert(dispatcher);
                            }
                        }
                        let CallTarget::Runtime(runtime) = &call.target else {
                            continue;
                        };
                        let glue = mangle::runtime_call_name(*runtime);
                        if check_missing && missing_set.contains(glue) {
                            referenced_missing.insert(glue);
                        }
                        if closure_error.is_none() && !is_defined(glue) {
                            closure_error = Some(binding_error(format!(
                                "runtime glue `{glue}` 被 `{}` 的 invoke 引用但没有任何定义",
                                site.name
                            )));
                        }
                        if pre_abi_error.is_none()
                            && let Some(&body) = item_body_by_glue.get(glue)
                            && site_abi_error.as_ref().is_none_or(|(prev, _)| glue < *prev)
                            && (!runtime_abi_types_match(
                                &call.parameters,
                                &body.signature.parameters,
                            ) || !runtime_abi_types_match(
                                &call.results,
                                &body.signature.results,
                            ))
                        {
                            site_abi_error = Some((
                                glue,
                                binding_error(format!(
                                    "runtime glue `{glue}` 在 `{}` 的调用点 ABI 形状与绑定函数不一致：call={:?}/{:?} bound={:?}/{:?}",
                                    site.name,
                                    call.parameters,
                                    call.results,
                                    body.signature.parameters,
                                    body.signature.results
                                )),
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }

        // 保持原有诊断优先级：先报 defs 顺序下被引用的缺失源项，再报 ABI 不一致，最后报闭合缺口。
        if check_missing {
            for (glue, source, item) in missing_items {
                if referenced_missing.contains(glue) {
                    return Err(binding_error(format!(
                        "runtime glue `{glue}` 引用的源项 `{item}` 不在 {source} 中"
                    )));
                }
            }
        }
        if let Some(err) = pre_abi_error {
            return Err(err);
        }
        if let Some((_, err)) = site_abi_error {
            return Err(err);
        }
        if let Some(err) = closure_error {
            return Err(err);
        }

        Ok(Self {
            inner: Arc::new(ResolvedGlueInner {
                map,
                instance_to_glue,
                instance_map,
                symbols,
            }),
            runtime_owners: Arc::from([]),
            has_foreign_bridge,
            fingerprint: [0; 32],
        })
    }

    /// 尚未提供 Gugu 执行体的 GC 算法入口；由计划步骤 6–8 交付。
    ///
    /// 计划第 3.6 条只允许「相邻条目尚未实现的入口」走编译期拒绝；这些条目属于本切片后续
    /// 步骤，因此闭合检查对它们放行，其余任何被可达代码引用却无定义的入口都必须阻断。清单
    /// 清空即代表本切片的 GC 执行体全部就位。
    const PENDING_GLUE_IMPL: &'static [&'static str] = &[
        "gc_mark_ticket_batch",
        "gc_edge_delta_batch",
        "gc_forward_shared_handle",
        // 平台范围原语只实现了 reserve/commit/decommit/release 四个（`fragments.rs` 的
        // `PLATFORM_OPS_WITH_CODE`）：guard 页、显式清零、字上等待/唤醒与 entropy 属步骤 6 的
        // arena 与步骤 8 的并发协议，两个 hint 是可选能力。缺口在此登记，绝不静默落桩。
        "platform_protect_guard",
        "platform_unprotect",
        "platform_wait",
        "platform_wake",
        "platform_entropy",
        "platform_zero",
        "platform_set_dump_policy",
        "platform_low_memory_hint",
        "platform_huge_page_hint",
        // `blocking_io` 是遗留 trait 接缝（gir-lir.md：文件 I/O 已迁到 `fs_start`/`fs_poll`），
        // 无源码路径发射它；登记以保持目录完整。
        "blocking_io",
    ];

    #[inline]
    fn is_pending_glue(glue: &str) -> bool {
        matches!(
            glue,
            "gc_mark_ticket_batch"
                | "gc_edge_delta_batch"
                | "gc_forward_shared_handle"
                | "platform_protect_guard"
                | "platform_unprotect"
                | "platform_wait"
                | "platform_wake"
                | "platform_entropy"
                | "platform_zero"
                | "platform_set_dump_policy"
                | "platform_low_memory_hint"
                | "platform_huge_page_hint"
                | "blocking_io"
        )
    }

    /// 本次 LIR 是否包含需要校验显式导入的 `ForeignBridge` 调用点。
    #[inline]
    pub(crate) fn has_foreign_bridge(&self) -> bool {
        self.has_foreign_bridge
    }

    /// 绑定表指纹；glue 名与目标实例的规范编码。
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// 绑定表的规范编码；action key 与 dump 消费同一份字节。
    pub fn summary(&self) -> Vec<u8> {
        self.canonical()
    }

    /// 已绑定的 glue 数量。
    pub fn bound(&self) -> u32 {
        u32::try_from(self.inner.map.len()).expect("glue 数量适配 u32")
    }

    /// 绑定实例的 glue 名；该实例没有被绑定返回 `None`。
    #[inline]
    pub fn glue_of_instance(&self, instance: &[u8; 32]) -> Option<&'static str> {
        self.inner.instance_map.get(instance).copied()
    }

    /// 遍历全部 `(实例键, glue 名)` 绑定对，供可达性分析与保护集构造直接迭代。
    pub(crate) fn bound_instances(&self) -> impl Iterator<Item = ([u8; 32], &'static str)> + '_ {
        self.inner.instance_to_glue.iter().copied()
    }

    /// 该 mangled 符号是否属于已绑定 glue。
    #[inline]
    pub fn is_bound_symbol(&self, symbol: &str) -> bool {
        self.inner.symbols.contains(symbol)
    }

    /// 已绑定 glue 的 mangled 符号名集合；镜像 writer 用它判定「绑定但缺失定义」。
    pub fn bound_symbols(&self) -> std::collections::BTreeSet<String> {
        self.inner.symbols.iter().map(|s| (*s).to_owned()).collect()
    }

    /// dump 用的逐条清单：`runtime-glue <名> -> instance <hex>|fragment`，按 glue 名排序。
    pub fn dump_lines(&self) -> Vec<String> {
        self.inner
            .map
            .iter()
            .map(|(glue, target)| match target {
                BindingTarget::Instance(instance) => {
                    let hex = mangle::hex_bytes(instance);
                    format!(
                        "runtime-glue {glue} -> instance {}",
                        std::str::from_utf8(&hex).expect("十六进制字符恒为 ASCII")
                    )
                }
                BindingTarget::Fragment => format!("runtime-glue {glue} -> fragment"),
            })
            .collect()
    }

    pub(crate) fn defers_automatic_poll(&self, owner: &[u8; 32]) -> bool {
        self.runtime_owners.binary_search(owner).is_ok()
    }

    fn sealed(mut self) -> Self {
        // 用 4 KiB 栈缓冲聚合写入 BLAKE3，避免上万次 14/32 字节碎片 update 调用，同时零堆分配。
        const BUF_LEN: usize = 4096;
        let mut buf = [0_u8; BUF_LEN];
        let mut pos = 0_usize;
        let mut hasher = blake3::Hasher::new();
        let mut push = |bytes: &[u8]| {
            if pos + bytes.len() > BUF_LEN {
                hasher.update(&buf[..pos]);
                pos = 0;
                if bytes.len() >= BUF_LEN {
                    hasher.update(bytes);
                    return;
                }
            }
            buf[pos..pos + bytes.len()].copy_from_slice(bytes);
            pos += bytes.len();
        };
        push(b"gugu-runtime-glue-bindings-v1");
        push(&[0]);
        for (glue, target) in &self.inner.map {
            push(glue.as_bytes());
            push(b"=");
            match target {
                BindingTarget::Instance(instance) => {
                    let hex = mangle::hex_bytes(instance);
                    push(&hex);
                }
                BindingTarget::Fragment => {
                    push(b"fragment");
                }
            }
            push(b"\n");
        }
        for owner in self.runtime_owners.iter() {
            push(b"runtime-owner=");
            push(owner);
        }
        if pos > 0 {
            hasher.update(&buf[..pos]);
        }
        self.fingerprint = *hasher.finalize().as_bytes();
        self
    }

    fn canonical(&self) -> Vec<u8> {
        let mut bytes =
            Vec::with_capacity(self.inner.map.len() * 88 + self.runtime_owners.len() * 46);
        for (glue, target) in &self.inner.map {
            bytes.extend_from_slice(glue.as_bytes());
            bytes.push(b'=');
            match target {
                BindingTarget::Instance(instance) => {
                    let hex = mangle::hex_bytes(instance);
                    bytes.extend_from_slice(&hex);
                }
                BindingTarget::Fragment => bytes.extend_from_slice(b"fragment"),
            }
            bytes.push(b'\n');
        }
        for owner in self.runtime_owners.iter() {
            bytes.extend_from_slice(b"runtime-owner=");
            bytes.extend_from_slice(owner);
        }
        bytes
    }
}

/// 按 `RuntimeSourceBlobV1::content_digest`（已校验的 256 位 BLAKE3 内容摘要）缓存裸 `blake3::hash(source)`，
/// 消除热编译反复对数百 KiB 内建 runtime 源码重算 BLAKE3，且绝无指针复用误命中风险。
fn cached_runtime_source_hash(content_digest: [u8; 32], source: &str) -> [u8; 32] {
    static CACHE: OnceLock<std::sync::Mutex<HashMap<[u8; 32], [u8; 32]>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::default()));
    if let Some(&hash) = cache
        .lock()
        .expect("runtime 源哈希缓存锁中毒")
        .get(&content_digest)
    {
        return hash;
    }
    let hash = *blake3::hash(source.as_bytes()).as_bytes();
    cache
        .lock()
        .expect("runtime 源哈希缓存锁中毒")
        .insert(content_digest, hash);
    hash
}

fn runtime_source_mask(resources: &RuntimeResources<'_>, module: &hir::Module) -> Vec<bool> {
    let paths: HashSet<&str> = resources.runtime_paths().collect();
    let mut hashes: HashMap<&str, [u8; 32]> =
        HashMap::with_capacity_and_hasher(paths.len(), Default::default());
    for source in resources.source_blobs() {
        if paths.contains(source.logical_path.as_str()) {
            let hash = cached_runtime_source_hash(source.content_digest, &source.source);
            hashes.insert(source.logical_path.as_str(), hash);
        }
    }
    module
        .sources
        .iter()
        .map(|source| hashes.get(source.path.as_str()) == Some(&source.hash))
        .collect()
}

fn implied_abi_matches(
    site: &Body,
    instruction: &crate::lir::body::Instruction,
    body: &Body,
) -> bool {
    if let Some((params, results)) = implied_glue_synthesized_shape(&instruction.op) {
        return body.signature.parameters.len() == params
            && body
                .signature
                .parameters
                .iter()
                .all(|ty| !abi::is_float(*ty))
            && body.signature.results.len() == results
            && body.signature.results.iter().all(|ty| !abi::is_float(*ty));
    }
    let arguments = site
        .args(&instruction.arguments)
        .iter()
        .map(|id| &site.values[id.index()]);
    let results = lanes(&site.values, &instruction.results);
    lanes_are_integer(arguments, &body.signature.parameters)
        && lanes_are_integer(results.iter(), &body.signature.results)
}

/// runtime glue 的机器 ABI 只携带指针宽度；Stack/GcHeap/Metadata/Raw provenance 在边界处
/// 不改变寄存器或栈车道，不能把来源标签误当成不同的物理签名。
pub(crate) fn runtime_abi_types_match(actual: &[ValueType], expected: &[ValueType]) -> bool {
    actual.len() == expected.len()
        && actual.iter().zip(expected).all(|(actual, expected)| {
            actual == expected
                || (actual.ty == expected.ty && actual.ty == crate::lir::body::Type::Ptr)
        })
}

fn binding_error(message: impl Into<String>) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::RuntimeGlueBinding, message, None)
}

/// 指令实参/结果的值区间切片；LIR 结构校验已保证区间落在值表之内，越界按空车道处理以免
/// 把结构错误伪装成车道匹配。
fn lanes<'a>(operands: &'a [Value], range: &Range<u32>) -> &'a [Value] {
    let start = usize::try_from(range.start).unwrap_or(usize::MAX);
    let end = usize::try_from(range.end).unwrap_or(usize::MAX);
    operands.get(start..end).unwrap_or(&[])
}

/// op 形式的隐含调用只走整数车道：车道数与签名一致，且两侧都不得出现浮点车道。
fn lanes_are_integer<'a>(
    mut values: impl ExactSizeIterator<Item = &'a Value>,
    expected: &[ValueType],
) -> bool {
    values.len() == expected.len()
        && values.all(|value| !abi::is_float(value.kind))
        && expected.iter().all(|ty| !abi::is_float(*ty))
}

/// 判断 runtime glue 是否已经登记定义，或是否被显式列为当前迁移切片的缺口。
///
/// lowering 只在真正发出 runtime 符号调用时调用本查询；由 lowering 内联的 runtime 内建不会
/// 经过这里，因此不会因为名字存在于 `RuntimeCall` 目录而误报。
pub fn glue_is_declared(name: &str) -> bool {
    static DECLARED: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let set = DECLARED.get_or_init(|| declared_glue_names().collect());
    set.contains(name)
}

/// 闭世界 glue 目录里的全部入口名：真实定义与显式缺口记录的并集。
///
/// 诊断按名字反查符号哈希时必须遍历同一份闭世界目录，否则「引用但未实现」的入口会退化成
/// 一堆无法辨认的哈希。
pub fn declared_glue_names() -> impl Iterator<Item = &'static str> {
    GLUE_DEFS
        .iter()
        .map(|definition| definition.glue)
        .chain(RuntimeGlueBindings::PENDING_GLUE_IMPL.iter().copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lir::body::{Definition, Origin, Type, id};

    fn value(ty: Type) -> Value {
        Value {
            definition: Definition::Parameter {
                block: crate::lir::body::BlockId(id(0)),
                index: 0,
            },
            kind: ValueType::scalar(ty),
            origin: Origin::None,
            uses: 0..0,
        }
    }

    /// op 形式的隐含调用只走整数车道：车道数必须与签名一致，任一侧出现浮点车道都拒绝
    /// （`runtime_named` 按 `INTERNAL_INTEGER` 落位，整数寄存器装不下 SSE 值）。
    #[test]
    fn implied_lanes_require_integer_lanes_of_matching_arity() {
        let ints = [value(Type::I64), value(Type::Ptr)];
        let floats = [value(Type::F64)];
        let expected = [ValueType::scalar(Type::I64), ValueType::scalar(Type::Ptr)];
        assert!(
            lanes_are_integer(ints.iter(), &expected),
            "同宽整数车道必须通过"
        );
        assert!(
            !lanes_are_integer(ints[..1].iter(), &expected),
            "车道数不足必须拒绝"
        );
        assert!(
            !lanes_are_integer(floats.iter(), &[ValueType::scalar(Type::I64)]),
            "实参浮点车道必须拒绝"
        );
        assert!(
            !lanes_are_integer(ints[..1].iter(), &[ValueType::scalar(Type::F64)]),
            "签名浮点车道必须拒绝"
        );
    }

    /// 值区间越界按空车道处理，不把结构错误伪装成车道匹配。
    #[test]
    fn lane_slices_stop_at_the_value_table_end() {
        let values = [value(Type::I64)];
        assert_eq!(lanes(&values, &(0..1)).len(), 1);
        assert_eq!(lanes(&values, &(0..4)).len(), 0, "越界必须退化为空车道");
        assert_eq!(lanes(&values, &(2..3)).len(), 0);
    }
}
