//! 逃逸分析与 TurnRegion / LocalHeap / SharedHeap placement。
//!
//! 分析未知时只选择能保留值、引用、身份和 resource 语义的路径，禁止 TurnRegion。
use super::body::{
    AggregateKind, BlockId, CallKind, Callee, IntrinsicOp, LocalId, LocalKind, Operand, Place,
    Rvalue, SelectOperation, StatementKind, SuspendReason, Terminator,
};
use super::liveness::{Liveness, TurnBoundaryKind, turn_boundaries};
use super::passing::{PassingClass, PassingTable};
use super::{GirBody, GirWorldV1, WORLD_SCHEMA, world_fingerprint_cached};
use crate::analysis::{AnalysisWorldV1, ProofStatus};
use crate::hir::{self, TypeId};
use crate::query::{QueryEngine, QueryKey, QueryKind};
use crate::semantics::query::restore_errors;
use crate::{Diagnostic, SourceMap};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// 已验证的内建前缀 placement 快照与预编码裸元素字节，供同前缀热编译跳过 3,500+ 内建 body 逃逸计算与重复序列化。
pub(crate) struct PrefixPlacementCache {
    body_count: usize,
    records: Vec<PlacementRecord>,
    allocs: Vec<AllocPlacement>,
    regions: Vec<RegionPlan>,
    records_raw: Vec<u8>,
    allocs_raw: Vec<u8>,
    regions_raw: Vec<u8>,
}

fn encode_elements_raw<T: Serialize>(items: &[T]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        crate::canonical::encode_into(&mut out, item).expect("placement 条目编码");
    }
    out
}

/// 单遍生成 `PlacementWorldV1` 的规范字节与 `fingerprint`，消除 `fingerprint()` + `canonical::to_vec` 双遍序列化；
/// 命中前缀缓存时直接拼接预编码前缀字节，只编码会话后缀新增条目。
fn finalize_world_and_payload(
    records: Vec<PlacementRecord>,
    allocs: Vec<AllocPlacement>,
    regions: Vec<RegionPlan>,
    prefix_cache: Option<&PrefixPlacementCache>,
) -> (PlacementWorldV1, Vec<u8>) {
    let estimated = prefix_cache.map_or(
        records.len() * 16 + allocs.len() * 24 + regions.len() * 32,
        |c| c.records_raw.len() + c.allocs_raw.len() + c.regions_raw.len() + 4096,
    );
    let mut payload = Vec::with_capacity(4 + 24 + estimated + 32);
    payload.extend_from_slice(&PLACEMENT_SCHEMA.to_le_bytes());
    let body_start = payload.len();
    match prefix_cache {
        Some(cache) => {
            debug_assert!(records.len() >= cache.records.len());
            debug_assert!(allocs.len() >= cache.allocs.len());
            debug_assert!(regions.len() >= cache.regions.len());
            payload.extend_from_slice(&(records.len() as u64).to_le_bytes());
            payload.extend_from_slice(&cache.records_raw);
            for record in &records[cache.records.len()..] {
                crate::canonical::encode_into(&mut payload, record).expect("placement 记录编码");
            }
            payload.extend_from_slice(&(allocs.len() as u64).to_le_bytes());
            payload.extend_from_slice(&cache.allocs_raw);
            for alloc in &allocs[cache.allocs.len()..] {
                crate::canonical::encode_into(&mut payload, alloc).expect("placement 分配编码");
            }
            payload.extend_from_slice(&(regions.len() as u64).to_le_bytes());
            payload.extend_from_slice(&cache.regions_raw);
            for region in &regions[cache.regions.len()..] {
                crate::canonical::encode_into(&mut payload, region).expect("placement region 编码");
            }
        }
        None => {
            crate::canonical::encode_into(&mut payload, &records).expect("placement 记录编码");
            crate::canonical::encode_into(&mut payload, &allocs).expect("placement 分配编码");
            crate::canonical::encode_into(&mut payload, &regions).expect("placement region 编码");
        }
    }
    // GBC1 对 3-tuple `&(records, allocs, regions)` 会先写 `3u64` 长度前缀，结构体不写。
    let mut hasher = blake3::Hasher::new_derive_key("gugu-placement-v1");
    hasher.update(&3u64.to_le_bytes());
    hasher.update(&payload[body_start..]);
    let digest = *hasher.finalize().as_bytes();
    crate::canonical::encode_into(&mut payload, &digest).expect("placement 指纹编码");
    let world = PlacementWorldV1 {
        schema: PLACEMENT_SCHEMA,
        records,
        allocs,
        regions,
        fingerprint: digest,
    };
    (world, payload)
}

pub const PLACEMENT_SCHEMA: u32 = 5;

/// export summary 位：逃逸、别名、资源、FFI、发布、未知、可转移与被 send 读取。上界 8 位。
pub struct ExportFlags;
impl ExportFlags {
    pub const ESCAPE: u8 = 1;
    pub const ALIAS: u8 = 2;
    pub const RESOURCE: u8 = 4;
    pub const FOREIGN: u8 = 8;
    pub const PUBLISH: u8 = 16;
    pub const UNKNOWN: u8 = 32;
    /// 私有 region 只在一个 channel send 处按「sender 之后不再使用」整体移交所有权。
    pub const TRANSFER: u8 = 64;
    /// 该值被 channel send 读取。
    ///
    /// 这是使用点事实，不是所有权事实：它单独出现时仍允许选 TurnRegion（由 region 判定进一步
    /// 决定「移交」还是退回 stable storage），因此不能像 `PUBLISH` 那样直接封死 region。
    pub const CHANNEL_SEND: u8 = 128;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum PlacementKind {
    Stack,
    TurnRegion,
    LocalHeap,
    SharedHeap,
    Pinned,
    Resource,
    RuntimeRaw,
    Foreign,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlacementRecord {
    pub body: u32,
    pub local: u32,
    pub kind: PlacementKind,
    pub proof: ProofStatus,
    pub export: u8,
}

/// 一个分配点的 placement 决策；`region` 指向该站点所属的 TurnRegion 计划。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AllocPlacement {
    pub body: u32,
    pub statement: u32,
    pub kind: PlacementKind,
    pub proof: ProofStatus,
    pub export: u8,
    /// 仅 `TurnRegion` 站点拥有；其余为 `None`。
    pub region: Option<u32>,
}

/// 一个 region 的出口边界；`transfer` 为真表示在该边界上整体移交所有权。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RegionExit {
    pub block: u32,
    pub transfer: bool,
}

/// 一个 turn segment 的 region 计划。
///
/// `exits` 是该 segment 的出口边界块；每条到达出口的路径上恰好经过一个出口，因此
/// `RegionPublish` 与 `RegionReset`/`RegionTransfer` 在每条路径上各出现一次。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RegionPlan {
    pub body: u32,
    pub region: u32,
    pub allocations: u32,
    /// 该 region 在 publish 时登记的 export summary 位。
    pub export: u8,
    pub exits: Vec<RegionExit>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlacementWorldV1 {
    pub schema: u32,
    pub records: Vec<PlacementRecord>,
    pub allocs: Vec<AllocPlacement>,
    /// 按 `(body, region)` 规范排序的 region 计划。
    pub regions: Vec<RegionPlan>,
    pub fingerprint: [u8; 32],
}

impl PlacementWorldV1 {
    pub fn empty() -> Self {
        Self {
            schema: PLACEMENT_SCHEMA,
            records: Vec::new(),
            allocs: Vec::new(),
            regions: Vec::new(),
            fingerprint: fingerprint(&[], &[], &[]),
        }
    }

    /// 按 `(body, region)` 点查 region 计划；`regions` 按 `(body, region)` 规范升序。
    pub fn region(&self, body: u32, region: u32) -> Option<&RegionPlan> {
        self.regions
            .binary_search_by_key(&(body, region), |plan| (plan.body, plan.region))
            .ok()
            .map(|index| &self.regions[index])
    }

    pub fn counts(&self) -> PlacementCounts {
        let mut counts = PlacementCounts::default();
        for record in &self.records {
            tally(&mut counts, record.kind);
        }
        for alloc in &self.allocs {
            tally(&mut counts, alloc.kind);
        }
        counts.turn_regions = self.regions.len() as u32;
        counts
    }
}

fn tally(counts: &mut PlacementCounts, kind: PlacementKind) {
    counts.total += 1;
    match kind {
        PlacementKind::TurnRegion => counts.turn_region += 1,
        PlacementKind::LocalHeap => counts.local_heap += 1,
        PlacementKind::SharedHeap => counts.shared_heap += 1,
        PlacementKind::Resource => counts.resource += 1,
        PlacementKind::RuntimeRaw => counts.runtime_raw += 1,
        PlacementKind::Stack | PlacementKind::Pinned | PlacementKind::Foreign => {}
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlacementCounts {
    pub total: u32,
    pub turn_region: u32,
    /// 已建立的 region 计划数量。
    pub turn_regions: u32,
    pub local_heap: u32,
    pub shared_heap: u32,
    /// placement 判定为 `Resource` 的记录数量。
    pub resource: u32,
    /// placement 判定为 `RuntimeRaw` 的记录数量。
    pub runtime_raw: u32,
}

fn fingerprint(
    records: &[PlacementRecord],
    allocs: &[AllocPlacement],
    regions: &[RegionPlan],
) -> [u8; 32] {
    crate::canonical::hash_derive_key("gugu-placement-v1", &(records, allocs, regions))
        .expect("placement 编码")
}

pub fn attach(mut world: GirWorldV1, placement: PlacementWorldV1) -> GirWorldV1 {
    world.placement = placement;
    world.schema = WORLD_SCHEMA;
    world.fingerprint = world_fingerprint_cached(
        &world.bodies,
        &world.body_fingerprints,
        &world.fragments,
        world.hir_fingerprint,
        &world.placement,
        &world.concrete,
        world.optimization_goal,
    );
    world
}

pub fn run(
    hir: &hir::Validated,
    world: GirWorldV1,
    analysis: &AnalysisWorldV1,
    queries: &QueryEngine,
    sources: &SourceMap,
) -> Result<GirWorldV1, Vec<Diagnostic>> {
    run_with_prefix(hir, world, analysis, queries, sources, None)
}

pub(crate) fn run_with_prefix(
    hir: &hir::Validated,
    world: GirWorldV1,
    analysis: &AnalysisWorldV1,
    queries: &QueryEngine,
    sources: &SourceMap,
    prefix: Option<&crate::prefix::BuiltinPrefix<'_>>,
) -> Result<GirWorldV1, Vec<Diagnostic>> {
    let mut hash = blake3::Hasher::new_derive_key("gugu-escape-placement-v1");
    hash.update(&world.fingerprint);
    hash.update(&analysis.input_fingerprint);
    hash.update(&hir.fingerprint());
    let key = QueryKey::new(
        QueryKind::EscapeAndPlacement,
        PLACEMENT_SCHEMA,
        *hash.finalize().as_bytes(),
    );
    let mut fresh = None;
    let result = queries
        .compute(key, |context| {
            context.record_dependency(
                QueryKey::new(
                    QueryKind::BuildGenericGir,
                    super::BUILD_SCHEMA,
                    world.hir_fingerprint,
                ),
                world.fingerprint,
            );
            context.record_dependency(
                QueryKey::new(
                    QueryKind::WholeProgramAnalysis,
                    analysis.schema,
                    analysis.input_fingerprint,
                ),
                analysis.input_fingerprint,
            );
            let (placement, payload) = compute_with_prefix(hir.module(), &world, analysis, prefix);
            fresh = Some(placement);
            Ok((payload, Vec::new()))
        })
        .map_err(|error| restore_errors(error, sources))?;
    let placement = match fresh {
        Some(placement) => placement,
        None => crate::canonical::from_slice(result.payload())
            .map_err(|_| vec![super::gir_error("placement query 缓存 schema 不合法")])?,
    };
    if placement.schema != PLACEMENT_SCHEMA {
        return Err(vec![super::gir_error("placement schema 不匹配")]);
    }
    verify(&placement).map_err(|error| vec![error])?;
    Ok(attach(world, placement))
}

fn can_use_prefix_placement(
    module: &hir::Module,
    world: &GirWorldV1,
    analysis: &AnalysisWorldV1,
    prefix: &crate::prefix::BuiltinPrefix<'_>,
) -> bool {
    let prefix_bodies = prefix.gir_bodies().len();
    if world.bodies.len() < prefix_bodies
        || !world.bodies.shares_prefix_with(prefix.gir_bodies())
        || !module
            .definitions
            .shares_prefix_with(&prefix.sema().hir().module().definitions)
    {
        return false;
    }
    // 任一前缀 body 预算耗尽都会影响其逃逸证明位，此时退回完整计算。
    !(0..prefix_bodies).any(|body_index| {
        analysis.owner_exhausted(u32::try_from(body_index).expect("owner 下标适配 u32"))
    })
}

fn compute_with_prefix(
    module: &hir::Module,
    world: &GirWorldV1,
    analysis: &AnalysisWorldV1,
    prefix: Option<&crate::prefix::BuiltinPrefix<'_>>,
) -> (PlacementWorldV1, Vec<u8>) {
    if let Some(prefix) = prefix
        && can_use_prefix_placement(module, world, analysis, prefix)
    {
        let prefix_bodies = prefix.gir_bodies().len();
        let cached = prefix.placement_cache(|| {
            let prefix_module = prefix.sema().hir().module();
            let table = PassingTable::new(prefix_module);
            let (has_environment, owner_by_def) = owner_tables(prefix_module);
            let total_locals: usize = world.bodies.prefix().iter().map(|b| b.locals.len()).sum();
            let mut records = Vec::with_capacity(total_locals);
            let mut allocs = Vec::new();
            let mut regions = Vec::new();
            let mut edges = Vec::new();
            let mut flags = Vec::new();
            compute_body_range(
                prefix_module,
                world,
                0..prefix_bodies,
                &table,
                &has_environment,
                &owner_by_def,
                |_| false,
                &mut records,
                &mut allocs,
                &mut regions,
                &mut edges,
                &mut flags,
            );
            let records_raw = encode_elements_raw(&records);
            let allocs_raw = encode_elements_raw(&allocs);
            let regions_raw = encode_elements_raw(&regions);
            Arc::new(PrefixPlacementCache {
                body_count: prefix_bodies,
                records,
                allocs,
                regions,
                records_raw,
                allocs_raw,
                regions_raw,
            })
        });
        if cached.body_count == prefix_bodies {
            let suffix_locals: usize = world.bodies.suffix().iter().map(|b| b.locals.len()).sum();
            let mut records = Vec::with_capacity(cached.records.len() + suffix_locals);
            records.extend_from_slice(&cached.records);
            let mut allocs = cached.allocs.clone();
            let mut regions = cached.regions.clone();
            if prefix_bodies < world.bodies.len() {
                let table = PassingTable::new(module);
                let (has_environment, owner_by_def) = owner_tables(module);
                let mut edges = Vec::new();
                let mut flags = Vec::new();
                compute_body_range(
                    module,
                    world,
                    prefix_bodies..world.bodies.len(),
                    &table,
                    &has_environment,
                    &owner_by_def,
                    |body_index| {
                        analysis
                            .owner_exhausted(u32::try_from(body_index).expect("owner 下标适配 u32"))
                    },
                    &mut records,
                    &mut allocs,
                    &mut regions,
                    &mut edges,
                    &mut flags,
                );
            }
            return finalize_world_and_payload(records, allocs, regions, Some(&cached));
        }
    }
    let table = PassingTable::new(module);
    let (has_environment, owner_by_def) = owner_tables(module);
    let total_locals: usize = world.bodies.iter().map(|b| b.locals.len()).sum();
    let mut records = Vec::with_capacity(total_locals);
    let mut allocs = Vec::new();
    let mut regions = Vec::new();
    let mut edges = Vec::new();
    let mut flags = Vec::new();
    compute_body_range(
        module,
        world,
        0..world.bodies.len(),
        &table,
        &has_environment,
        &owner_by_def,
        |body_index| {
            analysis.owner_exhausted(u32::try_from(body_index).expect("owner 下标适配 u32"))
        },
        &mut records,
        &mut allocs,
        &mut regions,
        &mut edges,
        &mut flags,
    );
    finalize_world_and_payload(records, allocs, regions, None)
}

fn owner_tables(module: &hir::Module) -> (Vec<Option<bool>>, Vec<Option<u32>>) {
    let mut has_environment = vec![None; module.definitions.len()];
    let mut owner_by_def = vec![None; module.definitions.len()];
    for (index, owner) in module.owners.iter().enumerate() {
        let def = owner.definition.index();
        has_environment[def].get_or_insert(!owner.captures.is_empty());
        owner_by_def[def].get_or_insert(index as u32);
    }
    (has_environment, owner_by_def)
}

#[expect(
    clippy::too_many_arguments,
    reason = "按 body 区间批量计算 placement 共享工作缓冲与索引"
)]
fn compute_body_range(
    module: &hir::Module,
    world: &GirWorldV1,
    range: std::ops::Range<usize>,
    table: &PassingTable,
    has_environment: &[Option<bool>],
    owner_by_def: &[Option<u32>],
    exhausted: impl Fn(usize) -> bool,
    records: &mut Vec<PlacementRecord>,
    allocs: &mut Vec<AllocPlacement>,
    regions: &mut Vec<RegionPlan>,
    edges: &mut Vec<(u32, u32, bool)>,
    flags: &mut Vec<u8>,
) {
    for body_index in range {
        let body = &world.bodies[body_index];
        edges.clear();
        escape(module, body, table, owner_by_def, flags, edges);
        let body_unknown =
            exhausted(body_index) || flags.iter().any(|flag| flag & ExportFlags::UNKNOWN != 0);
        for (local_index, local) in body.locals.iter().enumerate() {
            let class = table.class(local.ty);
            let export = flags.get(local_index).copied().unwrap_or(0) | class_export(class);
            let (kind, proof) = place_local(local.address_taken, class, export, body_unknown);
            records.push(PlacementRecord {
                body: body_index as u32,
                local: local_index as u32,
                kind,
                proof,
                export,
            });
        }
        let decisions = region_decisions(
            body_index as u32,
            body,
            table,
            has_environment,
            flags,
            edges,
            body_unknown,
            allocs,
        );
        regions.extend(decisions.plans);
    }
    // 严格按 body_index 升序、体内部按 local/statement/region 升序产出，已天然有序。
    debug_assert!(
        records
            .windows(2)
            .all(|pair| (pair[0].body, pair[0].local) <= (pair[1].body, pair[1].local))
    );
    debug_assert!(
        allocs
            .windows(2)
            .all(|pair| (pair[0].body, pair[0].statement) <= (pair[1].body, pair[1].statement))
    );
    debug_assert!(
        regions
            .windows(2)
            .all(|pair| (pair[0].body, pair[0].region) <= (pair[1].body, pair[1].region))
    );
}

fn class_export(class: PassingClass) -> u8 {
    let mut export = 0;
    if class.has_resource() {
        export |= ExportFlags::RESOURCE;
    }
    if class.is_unknown() {
        export |= ExportFlags::UNKNOWN;
    }
    export
}

fn place_local(
    address_taken: bool,
    class: PassingClass,
    export: u8,
    body_unknown: bool,
) -> (PlacementKind, ProofStatus) {
    if class.has_resource() && address_taken && export & ExportFlags::ESCAPE != 0 {
        return (PlacementKind::Resource, ProofStatus::Proved);
    }
    let unknown = body_unknown || export & ExportFlags::UNKNOWN != 0;
    let published = export & ExportFlags::PUBLISH != 0;
    let foreign = export & ExportFlags::FOREIGN != 0;
    let ref_out = export & ExportFlags::ESCAPE != 0;
    if address_taken && ref_out {
        return escaping_slot(published, foreign, unknown);
    }
    if class.is_unknown() {
        return (PlacementKind::LocalHeap, ProofStatus::Unknown);
    }
    (PlacementKind::Stack, ProofStatus::Proved)
}

fn escaping_slot(published: bool, foreign: bool, unknown: bool) -> (PlacementKind, ProofStatus) {
    let proof = if unknown {
        ProofStatus::Unknown
    } else {
        ProofStatus::Proved
    };
    if published {
        (PlacementKind::SharedHeap, proof)
    } else if foreign {
        (PlacementKind::Pinned, proof)
    } else {
        (PlacementKind::LocalHeap, proof)
    }
}

/// 分配点表只收录 managed 分配：对象/数组装箱与真正带环境的闭包。
///
/// 通道与协程控制的存储由 runtime raw 平面持有（LIR 走 `RuntimeCall::ChannelNew`/`Spawn`），
/// 不经过 `RegionAlloc`/`GcAlloc`，因此它们既不是 region 候选，也不产生分配点记录；普通
/// channel 因而永远不会获得 region 的 transfer 语义。
///
/// 无捕获槽的函数项引用同样不产生环境分配——LIR 的 `capture_environment` 直接返回空指针，
/// 因此这里不能为它建立分配点，否则会出现没有 `RegionAlloc` 的 publish。
fn is_alloc(has_environment: &[Option<bool>], rvalue: &Rvalue) -> bool {
    match rvalue {
        Rvalue::AllocObject { .. } | Rvalue::AllocArray { .. } => true,
        Rvalue::FunctionValue(candidate) => has_environment
            .get(candidate.definition.index())
            .copied()
            .flatten()
            .unwrap_or(false),
        Rvalue::Aggregate {
            kind: AggregateKind::Closure(definition) | AggregateKind::Coroutine(definition),
            ..
        } => has_environment
            .get(definition.index())
            .copied()
            .flatten()
            .unwrap_or(false),
        _ => false,
    }
}

fn place_alloc(
    class: PassingClass,
    export: u8,
    body_unknown: bool,
) -> (PlacementKind, ProofStatus) {
    if class.has_resource() {
        return (PlacementKind::Resource, ProofStatus::Proved);
    }
    let unknown = body_unknown || export & ExportFlags::UNKNOWN != 0 || class.is_unknown();
    let published = export & ExportFlags::PUBLISH != 0;
    let foreign = export & ExportFlags::FOREIGN != 0;
    let aliased = export & ExportFlags::ALIAS != 0;
    let resource = export & ExportFlags::RESOURCE != 0;
    if published {
        return (
            PlacementKind::SharedHeap,
            if unknown {
                ProofStatus::Unknown
            } else {
                ProofStatus::Proved
            },
        );
    }
    let escaped = export & ExportFlags::ESCAPE != 0;
    if unknown || aliased || resource || foreign || escaped {
        return (
            PlacementKind::LocalHeap,
            if unknown {
                ProofStatus::Unknown
            } else {
                ProofStatus::Proved
            },
        );
    }
    (PlacementKind::TurnRegion, ProofStatus::Proved)
}

fn place_ty(body: &GirBody, place: Place) -> TypeId {
    let mut ty = body.locals[place.local.index()].ty;
    for projection in body.projections_of(place) {
        ty = match projection {
            super::body::Projection::Field { field_ty, .. }
            | super::body::Projection::TupleField { field_ty, .. }
            | super::body::Projection::OpaqueCast(field_ty) => *field_ty,
            _ => ty,
        };
    }
    ty
}

/// 每 local 一个 `u8` 导出位；local 数量等于 body.locals，稠密下标访问。
///
/// `edges` 回传同一份传播图，供 region 判定的指针可达性复用：by-ref 边与 by-value 边都会
/// 被 push，region 对象指针在 local 之间的任何移动都必须经过它。
fn escape(
    module: &hir::Module,
    body: &GirBody,
    table: &PassingTable,
    owner_by_def: &[Option<u32>],
    flags: &mut Vec<u8>,
    edges: &mut Vec<(u32, u32, bool)>,
) {
    flags.clear();
    flags.resize(body.locals.len(), 0);
    seed(module, body, table, owner_by_def, flags, edges);
    propagate(flags, edges);
    for (index, local) in body.locals.iter().enumerate() {
        if table.class(local.ty).has_resource() {
            flags[index] |= ExportFlags::RESOURCE;
        }
        if local.kind == LocalKind::Argument && table.class(local.ty).has_identity() {
            flags[index] |= ExportFlags::ALIAS;
        }
    }
}

fn seed(
    module: &hir::Module,
    body: &GirBody,
    table: &PassingTable,
    owner_by_def: &[Option<u32>],
    flags: &mut [u8],
    edges: &mut Vec<(u32, u32, bool)>,
) {
    mark(flags, 0, ExportFlags::ESCAPE);
    for statement in &body.statements {
        match &statement.kind {
            StatementKind::Assign(dest, rvalue) => {
                seed_assign(
                    module,
                    body,
                    table,
                    owner_by_def,
                    dest,
                    rvalue,
                    flags,
                    edges,
                );
            }
            StatementKind::GcWrite { value, .. } => mark_operand(flags, value, ExportFlags::ALIAS),
            StatementKind::ResourceAction { place, .. } => {
                mark_place(flags, *place, ExportFlags::RESOURCE);
            }
            _ => {}
        }
    }
    seed_terminators(body, flags);
}

#[expect(
    clippy::too_many_arguments,
    reason = "赋值逃逸种子需要模块、体、分类表、owner 索引与输出边表"
)]
fn seed_assign(
    module: &hir::Module,
    body: &GirBody,
    table: &PassingTable,
    owner_by_def: &[Option<u32>],
    dest: &Place,
    rvalue: &Rvalue,
    flags: &mut [u8],
    edges: &mut Vec<(u32, u32, bool)>,
) {
    if let Some(src) = rvalue.borrowed_place() {
        connect_places(body, table, dest, &src, true, edges);
        return;
    }
    match rvalue {
        Rvalue::Use(operand) | Rvalue::Cast { operand, .. } | Rvalue::DynErase { operand, .. } => {
            connect(body, table, dest, operand, false, edges);
        }
        Rvalue::ValueCopy(src) | Rvalue::CowSnapshot(src) => {
            connect_places(body, table, dest, src, false, edges);
        }
        // 已有切片再切片转发 backing 的引用，不取切片头本身的地址。
        Rvalue::Intrinsic {
            op: IntrinsicOp::Subslice { slice: true },
            operands,
            ..
        } => {
            // 起点与终点是普通整数，不属于被转发的值。
            if let Some(base) = operands.first() {
                connect(body, table, dest, base, false, edges);
            }
        }
        // 闭包值的环境持有被捕获槽的地址：捕获源槽因此按逃逸处理，不能选 TurnRegion。
        Rvalue::FunctionValue(candidate) => {
            mark_captures(module, body, owner_by_def, candidate.definition, flags);
        }
        Rvalue::Aggregate {
            kind: AggregateKind::Closure(definition) | AggregateKind::Coroutine(definition),
            ..
        } => mark_captures(module, body, owner_by_def, *definition, flags),
        Rvalue::Aggregate { operands, .. }
        | Rvalue::Intrinsic {
            op: IntrinsicOp::PackSlice,
            operands,
            ..
        } => {
            for operand in operands {
                connect(body, table, dest, operand, false, edges);
            }
        }
        Rvalue::Intrinsic { op, operands, .. } => seed_retained(op, operands, *dest, flags),
        _ => {}
    }
}

fn seed_retained(op: &IntrinsicOp, operands: &[Operand], dest: Place, flags: &mut [u8]) {
    match op {
        IntrinsicOp::ChanNew | IntrinsicOp::Spawn(_) => {
            mark_place(flags, dest, ExportFlags::PUBLISH | ExportFlags::ESCAPE);
            // 任务可以晚于启动方返回；实参中的引用保留原槽，而非发布槽的副本。
            if matches!(op, IntrinsicOp::Spawn(_)) {
                for operand in operands {
                    mark_operand(flags, operand, ExportFlags::ESCAPE);
                }
            }
        }
        IntrinsicOp::ChanTrySend => {
            // 尝试发送没有可供 region 移交的挂起边，成功时载荷仍可由队列保留。
            if let Some(value) = operands.get(1) {
                mark_operand(flags, value, ExportFlags::ESCAPE);
            }
        }
        _ => {}
    }
}

/// 标记 `definition` 的 owner 在本 body 中捕获的源槽。
///
/// 闭包环境持有被捕获槽的地址，而捕获关系不在本 body 的语句中，因此只能由 HIR owner 的捕获
/// 表回查；这些局部必须按逃逸处理。
fn mark_captures(
    module: &hir::Module,
    body: &GirBody,
    owner_by_def: &[Option<u32>],
    definition: hir::DefId,
    flags: &mut [u8],
) {
    let Some(index) = owner_by_def.get(definition.index()).copied().flatten() else {
        return;
    };
    let owner = &module.owners[index as usize];
    for capture in &owner.captures {
        if capture.owner != body.owner {
            continue;
        }
        if let Some(local) = body
            .locals
            .iter()
            .position(|local| local.hir_local == Some(capture.source))
        {
            mark(
                flags,
                local as u32,
                ExportFlags::ESCAPE | ExportFlags::ALIAS,
            );
        }
    }
}

fn seed_terminators(body: &GirBody, flags: &mut [u8]) {
    for block in &body.blocks {
        match &block.terminator {
            Terminator::Return => mark(flags, 0, ExportFlags::ESCAPE),
            Terminator::Call {
                callee,
                args,
                call_kind,
                ..
            } => seed_call(callee, args, *call_kind, flags),
            Terminator::Suspend { reason, .. } => seed_suspend(reason, flags),
            Terminator::SelectCommit { cases, .. } => {
                for case in &body.select_cases[cases.start as usize..cases.end as usize] {
                    seed_select(&case.operation, flags);
                }
            }
            _ => {}
        }
    }
}

fn seed_call(callee: &Callee, args: &[Operand], kind: CallKind, flags: &mut [u8]) {
    let flag = match kind {
        CallKind::ForeignBridge
        | CallKind::ForeignBridgeDirtyCpu
        | CallKind::ForeignLeaf { .. } => ExportFlags::FOREIGN,
        CallKind::Managed => match callee {
            Callee::Value(_) | Callee::Dynamic(_) => ExportFlags::UNKNOWN,
            Callee::Builtin(_) => 0,
            Callee::Dispatch(_) => 0,
            // 静态初始化器没有实参；它只写自己的静态块，不把调用者状态带出去。
            Callee::StaticInit(_) => 0,
        },
    };
    for arg in args {
        mark_operand(flags, arg, flag | ExportFlags::ESCAPE);
    }
}

fn seed_suspend(reason: &SuspendReason, flags: &mut [u8]) {
    match reason {
        SuspendReason::ChanSend { value, .. } => {
            mark_operand(flags, value, ExportFlags::CHANNEL_SEND);
        }
        SuspendReason::ChanRecv { .. } | SuspendReason::JoinWait { .. } | SuspendReason::Yield => {}
    }
}

fn seed_select(operation: &super::body::SelectOperation, flags: &mut [u8]) {
    match operation {
        super::body::SelectOperation::Send { value, .. } => {
            mark_operand(flags, value, ExportFlags::CHANNEL_SEND);
        }
        super::body::SelectOperation::Recv { .. } | super::body::SelectOperation::Wait { .. } => {}
    }
}

fn connect(
    body: &GirBody,
    table: &PassingTable,
    dest: &Place,
    operand: &Operand,
    by_ref: bool,
    edges: &mut Vec<(u32, u32, bool)>,
) {
    let (Operand::Copy(src) | Operand::MoveInternal(src)) = operand else {
        return;
    };
    connect_places(body, table, dest, src, by_ref, edges);
}

fn connect_places(
    body: &GirBody,
    table: &PassingTable,
    dest: &Place,
    src: &Place,
    by_ref: bool,
    edges: &mut Vec<(u32, u32, bool)>,
) {
    let class = table.class(body.locals[src.local.index()].ty);
    if by_ref || class.heap_effect() || class.has_identity() {
        edges.push((src.local.0, dest.local.0, by_ref));
    }
}

fn propagate(flags: &mut [u8], edges: &[(u32, u32, bool)]) {
    let mut changed = true;
    while changed {
        changed = false;
        for &(src, dest, by_ref) in edges {
            let dest_flags = flags[dest as usize];
            let add = if by_ref {
                ref_export(dest_flags)
            } else {
                dest_flags
            };
            let old = flags[src as usize];
            let next = old | add;
            if next != old {
                flags[src as usize] = next;
                changed = true;
            }
            if !by_ref {
                let src_flags = flags[src as usize];
                let old = flags[dest as usize];
                let next = old | src_flags;
                if next != old {
                    flags[dest as usize] = next;
                    changed = true;
                }
            }
        }
    }
}

fn ref_export(dest: u8) -> u8 {
    let mut out = 0;
    // send 可整体移交私有 region，但不能移交发送者自己的栈槽。
    if dest
        & (ExportFlags::ESCAPE
            | ExportFlags::PUBLISH
            | ExportFlags::FOREIGN
            | ExportFlags::UNKNOWN
            | ExportFlags::CHANNEL_SEND)
        != 0
    {
        out |= ExportFlags::ESCAPE;
    }
    if dest & ExportFlags::PUBLISH != 0 {
        out |= ExportFlags::PUBLISH;
    }
    if dest & ExportFlags::FOREIGN != 0 {
        out |= ExportFlags::FOREIGN;
    }
    if dest & ExportFlags::UNKNOWN != 0 {
        out |= ExportFlags::UNKNOWN;
    }
    out
}

fn mark(flags: &mut [u8], local: u32, bit: u8) {
    if let Some(slot) = flags.get_mut(local as usize) {
        *slot |= bit;
    }
}

fn mark_place(flags: &mut [u8], place: Place, bit: u8) {
    mark(flags, place.local.0, bit);
}

fn mark_operand(flags: &mut [u8], operand: &Operand, bit: u8) {
    match operand {
        Operand::Copy(place) | Operand::MoveInternal(place) => mark_place(flags, *place, bit),
        _ => {}
    }
}

pub fn verify(world: &PlacementWorldV1) -> Result<(), Diagnostic> {
    for record in &world.records {
        check_turn(record.kind, record.proof, record.export)?;
    }
    for alloc in &world.allocs {
        check_turn(alloc.kind, alloc.proof, alloc.export)?;
    }
    verify_regions(world)?;
    Ok(())
}

/// 校验 region 计划的内部一致性：编号稠密、站点归属一致、出口排序去重。
fn verify_regions(world: &PlacementWorldV1) -> Result<(), Diagnostic> {
    let mut declared_by_body: std::collections::HashMap<u32, u32> =
        std::collections::HashMap::new();
    let mut current_body: Option<u32> = None;
    let mut expected_region = 0u32;
    for plan in &world.regions {
        match current_body {
            Some(body) if body == plan.body => {}
            Some(body) if body < plan.body => {
                current_body = Some(plan.body);
                expected_region = 0;
            }
            Some(_) => return Err(super::gir_error("region 编号必须按 body 稠密")),
            None => {
                current_body = Some(plan.body);
                expected_region = 0;
            }
        }
        if plan.region != expected_region {
            return Err(super::gir_error("region 编号必须按 body 稠密"));
        }
        expected_region += 1;
        if plan.allocations == 0 {
            return Err(super::gir_error("region 必须至少有一个分配点"));
        }
        if plan.exits.is_empty() {
            return Err(super::gir_error("region 必须有出口边界，否则无法结束 turn"));
        }
        if plan
            .exits
            .windows(2)
            .any(|pair| pair[0].block >= pair[1].block)
        {
            return Err(super::gir_error("region 出口边界必须严格升序"));
        }
        *declared_by_body.entry(plan.body).or_default() += plan.allocations;
    }
    let mut actual_by_body: std::collections::HashMap<u32, u32> =
        std::collections::HashMap::with_capacity(declared_by_body.len());
    for alloc in &world.allocs {
        if alloc.kind != PlacementKind::TurnRegion {
            if alloc.region.is_some() {
                return Err(super::gir_error("非 TurnRegion 站点不得携带 region"));
            }
            continue;
        }
        let Some(region) = alloc.region else {
            return Err(super::gir_error("TurnRegion 站点必须归属 region"));
        };
        if world.region(alloc.body, region).is_none() {
            return Err(super::gir_error("TurnRegion 站点引用了不存在的 region"));
        }
        *actual_by_body.entry(alloc.body).or_default() += 1;
    }
    for (body, declared) in declared_by_body {
        if actual_by_body.get(&body).copied().unwrap_or(0) != declared {
            return Err(super::gir_error(
                "TurnRegion 分配点数量与 region 计划不一致",
            ));
        }
    }
    Ok(())
}

fn check_turn(kind: PlacementKind, proof: ProofStatus, export: u8) -> Result<(), Diagnostic> {
    if kind != PlacementKind::TurnRegion {
        return Ok(());
    }
    let forbidden = ExportFlags::UNKNOWN
        | ExportFlags::PUBLISH
        | ExportFlags::FOREIGN
        | ExportFlags::RESOURCE
        | ExportFlags::ALIAS;
    if proof != ProofStatus::Proved || export & forbidden != 0 {
        return Err(super::gir_error(
            "TurnRegion 只能在已证明私有、无 alias/resource/FFI 时选择",
        ));
    }
    Ok(())
}

/// records 已按 `(body, local)` 排序；取最左侧记录，保留首次命中语义。
pub fn record_of(world: &PlacementWorldV1, body: u32, local: LocalId) -> Option<&PlacementRecord> {
    let key = (body, local.0);
    let index = world
        .records
        .partition_point(|record| (record.body, record.local) < key);
    debug_assert!(
        index == 0
            || (
                world.records[index - 1].body,
                world.records[index - 1].local
            ) < key
    );
    world
        .records
        .get(index)
        .filter(|record| (record.body, record.local) == key)
}

/// 一个 body 的 region 决策结果。
struct RegionDecisions {
    plans: Vec<RegionPlan>,
}

/// region 判定所需的 CFG 事实。
///
/// `segment` 是「去掉 turn 边界块之后的弱连通分量」：同一 segment 内的 region 值不会跨过任何
/// 边界，因此该 segment 的出口边界就是 region 必须结束的位置，每条路径恰好经过其中一个。
struct RegionFacts {
    /// block → segment 编号；边界 block 为 `None`。
    segment: Vec<Option<u32>>,
    /// segment → 出口边界 block（严格升序）。
    exits: Vec<Vec<u32>>,
    /// 每个 block 的支配者位集，按 `words` 分列。
    dominators: Vec<u64>,
    words: usize,
    /// 每个 block 是否从入口可达。
    reachable: Vec<bool>,
    /// 语句下标 → 所属 block。
    statement_block: Vec<u32>,
}

impl RegionFacts {
    fn analyze(body: &GirBody) -> Self {
        let blocks = body.blocks.len();
        let boundaries = turn_boundaries(body);
        let mut boundary: Vec<Option<TurnBoundaryKind>> = vec![None; blocks];
        for entry in &boundaries {
            boundary[entry.block.index()] = Some(entry.kind);
        }
        let mut parent: Vec<u32> = (0..blocks as u32).collect();
        for (index, block) in body.blocks.iter().enumerate() {
            if boundary[index].is_some() {
                continue;
            }
            for successor in block.terminator.successors() {
                if boundary[successor.index()].is_some() {
                    continue;
                }
                union(&mut parent, index as u32, successor.index() as u32);
            }
        }
        let mut id_of_root: Vec<Option<u32>> = vec![None; blocks];
        let mut segment = vec![None; blocks];
        let mut segment_count = 0_u32;
        for index in 0..blocks {
            if boundary[index].is_some() {
                // 边界 block 自成一段：入口处的分配只在本 block 内使用，出口就是它自己。
                segment[index] = Some(segment_count);
                segment_count += 1;
                continue;
            }
            let root = find(&mut parent, index as u32);
            let id = match id_of_root[root as usize] {
                Some(id) => id,
                None => {
                    let id = segment_count;
                    segment_count += 1;
                    id_of_root[root as usize] = Some(id);
                    id
                }
            };
            segment[index] = Some(id);
        }
        let count = segment_count as usize;
        let mut exits = vec![Vec::new(); count];
        for (index, block) in body.blocks.iter().enumerate() {
            if boundary[index].is_none() {
                continue;
            }
            // 边界 block 既是自身段的出口，也是每个以非边界前驱进入它的段的出口。
            exits[segment[index].expect("边界 block 自成一段") as usize].push(index as u32);
            let range = block.predecessors.start as usize..block.predecessors.end as usize;
            for predecessor in &body.predecessors[range] {
                let source = predecessor.index();
                if boundary[source].is_some() {
                    continue;
                }
                if let Some(id) = segment.get(source).copied().flatten() {
                    exits[id as usize].push(index as u32);
                }
            }
        }
        for entry in exits.iter_mut() {
            entry.sort_unstable();
            entry.dedup();
        }
        let words = blocks.div_ceil(64).max(1);
        let reachable = reachable_blocks(body);
        let mut dominators = vec![u64::MAX; blocks * words];
        for index in 0..blocks {
            if !reachable[index] {
                dominators[index * words + index / 64] = 1 << (index % 64);
            }
        }
        let entry = body.entry.index();
        if reachable[entry] {
            for word in 0..words {
                dominators[entry * words + word] = 0;
            }
            dominators[entry * words + entry / 64] = 1 << (entry % 64);
            let mut next = vec![0u64; words];
            let mut changed = true;
            while changed {
                changed = false;
                for index in 0..blocks {
                    if index == entry || !reachable[index] {
                        continue;
                    }
                    let block = &body.blocks[index];
                    let range = block.predecessors.start as usize..block.predecessors.end as usize;
                    if range.is_empty() {
                        continue;
                    }
                    next.fill(u64::MAX);
                    for predecessor in &body.predecessors[range] {
                        for word in 0..words {
                            next[word] &= dominators[predecessor.index() * words + word];
                        }
                    }
                    next[index / 64] |= 1 << (index % 64);
                    for word in 0..words {
                        if dominators[index * words + word] != next[word] {
                            dominators[index * words + word] = next[word];
                            changed = true;
                        }
                    }
                }
            }
        }
        let mut statement_block = vec![0_u32; body.statements.len()];
        for (index, block) in body.blocks.iter().enumerate() {
            for offset in block.statements.start..block.statements.end {
                statement_block[offset as usize] = index as u32;
            }
        }
        Self {
            segment,
            exits,
            dominators,
            words,
            reachable,
            statement_block,
        }
    }

    fn dominates(&self, dominator: u32, block: u32) -> bool {
        let dominator = dominator as usize;
        let block = block as usize;
        if !self.reachable[block] || !self.reachable[dominator] {
            return false;
        }
        self.dominators[block * self.words + dominator / 64] >> (dominator % 64) & 1 == 1
    }
}

fn find(parent: &mut [u32], mut node: u32) -> u32 {
    while parent[node as usize] != node {
        parent[node as usize] = parent[parent[node as usize] as usize];
        node = parent[node as usize];
    }
    node
}

fn union(parent: &mut [u32], left: u32, right: u32) {
    let left = find(parent, left);
    let right = find(parent, right);
    if left != right {
        parent[right as usize] = left;
    }
}

/// 从入口块出发的可达块。
fn reachable_blocks(body: &GirBody) -> Vec<bool> {
    let mut reachable = vec![false; body.blocks.len()];
    let mut stack = vec![body.entry];
    while let Some(block) = stack.pop() {
        if std::mem::replace(&mut reachable[block.index()], true) {
            continue;
        }
        for successor in body.blocks[block.index()].terminator.successors() {
            if !reachable[successor.index()] {
                stack.push(successor);
            }
        }
    }
    reachable
}

/// 计算一个 body 的 region 计划与站点归属。
///
#[expect(
    clippy::too_many_arguments,
    reason = "region 判定需要 body、分类表、导出位与传播图共同参与"
)]
fn region_decisions(
    body_index: u32,
    body: &GirBody,
    table: &PassingTable,
    has_environment: &[Option<bool>],
    flags: &[u8],
    edges: &[(u32, u32, bool)],
    body_unknown: bool,
    allocs: &mut Vec<AllocPlacement>,
) -> RegionDecisions {
    // 无任何受管分配点的 body 不会产生 AllocPlacement 或 RegionPlan，跳过 RegionFacts 支配树与边界分析。
    let alloc_sites: Vec<_> = body
        .statements
        .iter()
        .enumerate()
        .filter_map(|(index, statement)| {
            matches!(
                &statement.kind,
                StatementKind::Assign(_, rvalue) if is_alloc(has_environment, rvalue)
            )
            .then_some(index)
        })
        .collect();
    if alloc_sites.is_empty() {
        return RegionDecisions { plans: Vec::new() };
    }
    let mut site_region = vec![None; body.statements.len()];
    let mut plans = Vec::new();
    let facts = RegionFacts::analyze(body);
    if facts.exits.is_empty() {
        // 无 region 出口：仍为分配点建立记录，但全部回退到 LocalHeap/SharedHeap。
        for &index in &alloc_sites {
            let statement = &body.statements[index];
            let StatementKind::Assign(place, _) = &statement.kind else {
                unreachable!("分配站点索引必须指向赋值语句");
            };
            let class = table.class(place_ty(body, *place));
            let export = flags.get(place.local.index()).copied().unwrap_or(0) | class_export(class);
            let (kind, proof) = place_alloc(class, export, body_unknown);
            let (kind, proof) = if kind == PlacementKind::TurnRegion {
                let kind = if export & ExportFlags::CHANNEL_SEND != 0 {
                    PlacementKind::SharedHeap
                } else {
                    PlacementKind::LocalHeap
                };
                (kind, ProofStatus::Proved)
            } else {
                (kind, proof)
            };
            allocs.push(AllocPlacement {
                body: body_index,
                statement: index as u32,
                kind,
                proof,
                export,
                region: None,
            });
        }
        return RegionDecisions { plans };
    }
    let adjacency = adjacency(body.locals.len(), edges);
    let words = body.locals.len().div_ceil(64).max(1);
    let mut per_segment: Vec<Vec<(u32, u32, u32)>> = vec![Vec::new(); facts.exits.len()];
    for &index in &alloc_sites {
        let statement = &body.statements[index];
        let StatementKind::Assign(place, _) = &statement.kind else {
            unreachable!("分配站点索引必须指向赋值语句");
        };
        let block = facts.statement_block[index];
        let Some(segment) = facts.segment[block as usize] else {
            continue;
        };
        let class = table.class(place_ty(body, *place));
        let export = flags.get(place.local.index()).copied().unwrap_or(0) | class_export(class);
        let (kind, _) = place_alloc(class, export, body_unknown);
        if kind != PlacementKind::TurnRegion {
            continue;
        }
        per_segment[segment as usize].push((index as u32, place.local.0, block));
    }
    // 只有候选通过支配检查后才需要活跃性；无 region 候选的 body 不构造整张表。
    let liveness = std::cell::OnceCell::new();
    for (segment, sites) in per_segment.iter().enumerate() {
        if sites.is_empty() {
            continue;
        }
        let exits = &facts.exits[segment];
        if exits.is_empty() {
            continue;
        }
        // 每个站点必须支配全部出口，否则某些到达出口的路径上没有 RegionAlloc 却要 publish。
        if sites
            .iter()
            .any(|(_, _, block)| exits.iter().any(|exit| !facts.dominates(*block, *exit)))
        {
            continue;
        }
        let liveness = liveness.get_or_init(|| Liveness::analyze(body));
        let mut reachable = vec![0_u64; words];
        for (_, local, _) in sites {
            reachable_from(&adjacency, *local, &mut reachable);
        }
        let mut plan_exits = Vec::with_capacity(exits.len());
        let mut conflict = false;
        for exit in exits {
            let terminator = &body.blocks[*exit as usize].terminator;
            let mut reads = vec![0_u64; words];
            terminator_reads_into(body, terminator, &mut reads);
            and_with(&mut reads, &reachable);
            let mut sends = vec![0_u64; words];
            send_values_into(body, terminator, &mut sends);
            and_with(&mut sends, &reachable);
            let live_after = (0..body.locals.len()).any(|local| {
                live_at(&reachable, local)
                    && liveness.live_out(BlockId(*exit), LocalId(local as u32))
            });
            let nonempty = reads.iter().any(|word| *word != 0);
            if nonempty && is_subset(&reads, &sends) && !live_after {
                plan_exits.push(RegionExit {
                    block: *exit,
                    transfer: true,
                });
            } else if nonempty || live_after {
                conflict = true;
                break;
            } else {
                plan_exits.push(RegionExit {
                    block: *exit,
                    transfer: false,
                });
            }
        }
        if conflict {
            continue;
        }
        let gate = ExportFlags::UNKNOWN
            | ExportFlags::PUBLISH
            | ExportFlags::FOREIGN
            | ExportFlags::RESOURCE
            | ExportFlags::ALIAS;
        let mut export = 0;
        for (_, local, _) in sites {
            export |= flags.get(*local as usize).copied().unwrap_or(0) & gate;
        }
        let region = plans.len() as u32;
        for (statement, _, _) in sites {
            site_region[*statement as usize] = Some(region);
        }
        plans.push(RegionPlan {
            body: body_index,
            region,
            allocations: sites.len() as u32,
            export,
            exits: plan_exits,
        });
    }
    // 收集所有分配点记录（TurnRegion 以外的分配在此处写入，TurnRegion 站点已写入 site_region）。
    for &index in &alloc_sites {
        let statement = &body.statements[index];
        let StatementKind::Assign(place, _) = &statement.kind else {
            unreachable!("分配站点索引必须指向赋值语句");
        };
        let class = table.class(place_ty(body, *place));
        let export = flags.get(place.local.index()).copied().unwrap_or(0) | class_export(class);
        let (kind, proof) = place_alloc(class, export, body_unknown);
        let region = site_region[index];
        // 出口整体移交所有权时，分配点带上 TRANSFER：dump 与契约需求据此区分「turn 结束时
        // 整区 reset」与「移交下一个 owner」两种生命周期。
        let export = match region {
            Some(region) => {
                let plan = &plans[region as usize];
                debug_assert_eq!(plan.body, body_index);
                let transfer = plan.exits.iter().any(|exit| exit.transfer);
                if transfer {
                    export | ExportFlags::TRANSFER
                } else {
                    export
                }
            }
            None => export,
        };
        // 没有 region 计划时不得留下 TurnRegion：私有性成立但无法证明 turn 边界安全。
        // channel send 读取过的值跨 owner 且保留身份，退回 SharedHeap；其余退回 LocalHeap。
        let (kind, proof) = if kind == PlacementKind::TurnRegion && region.is_none() {
            let kind = if export & ExportFlags::CHANNEL_SEND != 0 {
                PlacementKind::SharedHeap
            } else {
                PlacementKind::LocalHeap
            };
            (kind, ProofStatus::Proved)
        } else {
            (kind, proof)
        };
        allocs.push(AllocPlacement {
            body: body_index,
            statement: index as u32,
            kind,
            proof,
            export,
            region: region.filter(|_| kind == PlacementKind::TurnRegion),
        });
    }
    RegionDecisions { plans }
}

/// region 派生指针在 local 之间的正向传播图；by-ref 与 by-value 边都跟随。
struct Adjacency {
    offsets: Vec<u32>,
    targets: Vec<u32>,
}

fn adjacency(locals: usize, edges: &[(u32, u32, bool)]) -> Adjacency {
    let mut offsets = vec![0_u32; locals + 1];
    for &(source, _, _) in edges {
        if (source as usize) < locals {
            offsets[source as usize + 1] += 1;
        }
    }
    for index in 0..locals {
        offsets[index + 1] += offsets[index];
    }
    let mut cursor = offsets.clone();
    let mut targets = vec![0_u32; edges.len()];
    for &(source, destination, _) in edges {
        if (source as usize) < locals {
            let slot = &mut cursor[source as usize];
            targets[*slot as usize] = destination;
            *slot += 1;
        }
    }
    Adjacency { offsets, targets }
}

/// 从 `root` 出发标记全部可达 local。
fn reachable_from(adjacency: &Adjacency, root: u32, out: &mut [u64]) {
    let mut stack = vec![root];
    set_bit(out, root as usize);
    while let Some(node) = stack.pop() {
        let start = adjacency.offsets[node as usize] as usize;
        let end = adjacency.offsets[node as usize + 1] as usize;
        for &target in &adjacency.targets[start..end] {
            if !get_bit(out, target as usize) {
                set_bit(out, target as usize);
                stack.push(target);
            }
        }
    }
}

fn get_bit(table: &[u64], index: usize) -> bool {
    table
        .get(index / 64)
        .is_some_and(|word| word >> (index % 64) & 1 == 1)
}

fn set_bit(table: &mut [u64], index: usize) {
    if let Some(word) = table.get_mut(index / 64) {
        *word |= 1 << (index % 64);
    }
}

fn live_at(table: &[u64], index: usize) -> bool {
    get_bit(table, index)
}

fn and_with(table: &mut [u64], mask: &[u64]) {
    for (word, mask) in table.iter_mut().zip(mask) {
        *word &= *mask;
    }
}

fn is_subset(left: &[u64], right: &[u64]) -> bool {
    left.iter()
        .zip(right)
        .all(|(left, right)| left & !right == 0)
}

/// terminator 读取的全部 local。
fn terminator_reads_into(body: &GirBody, terminator: &Terminator, out: &mut [u64]) {
    let operand = |operand: &Operand, out: &mut [u64]| {
        if let Operand::Copy(place) | Operand::MoveInternal(place) = operand {
            set_bit(out, place.local.index());
        }
    };
    match terminator {
        Terminator::SwitchInt { value, .. } => operand(value, out),
        Terminator::Call { callee, args, .. } => {
            if let Callee::Value(value) = callee {
                operand(value, out);
            }
            for argument in args {
                operand(argument, out);
            }
        }
        Terminator::Panic { payload, .. } => operand(payload, out),
        Terminator::Suspend { reason, .. } => match reason {
            SuspendReason::ChanSend { channel, value } => {
                operand(channel, out);
                operand(value, out);
            }
            SuspendReason::ChanRecv { channel } => operand(channel, out),
            SuspendReason::JoinWait { join } => operand(join, out),
            SuspendReason::Yield => {}
        },
        Terminator::SelectCommit { cases, index, .. } => {
            set_bit(out, index.index());
            for case in &body.select_cases[cases.start as usize..cases.end as usize] {
                match &case.operation {
                    SelectOperation::Send { channel, value } => {
                        operand(channel, out);
                        operand(value, out);
                    }
                    SelectOperation::Recv { channel } => operand(channel, out),
                    SelectOperation::Wait { join } => operand(join, out),
                }
            }
        }
        Terminator::Goto { .. }
        | Terminator::Return
        | Terminator::ResumePanic
        | Terminator::Abort
        | Terminator::Unreachable => {}
    }
}

/// terminator 在 channel send 中传递的值 local。
fn send_values_into(body: &GirBody, terminator: &Terminator, out: &mut [u64]) {
    let operand = |operand: &Operand, out: &mut [u64]| {
        if let Operand::Copy(place) | Operand::MoveInternal(place) = operand {
            set_bit(out, place.local.index());
        }
    };
    match terminator {
        Terminator::Suspend {
            reason: SuspendReason::ChanSend { value, .. },
            ..
        } => operand(value, out),
        Terminator::SelectCommit { cases, .. } => {
            for case in &body.select_cases[cases.start as usize..cases.end as usize] {
                if let SelectOperation::Send { value, .. } = &case.operation {
                    operand(value, out);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod encode_tests {
    use super::*;

    #[test]
    fn finalize_world_and_payload_matches_canonical_to_vec_byte_for_byte() {
        let prefix_records = vec![
            PlacementRecord {
                body: 0,
                local: 0,
                kind: PlacementKind::Stack,
                proof: ProofStatus::Proved,
                export: 0,
            },
            PlacementRecord {
                body: 0,
                local: 1,
                kind: PlacementKind::LocalHeap,
                proof: ProofStatus::Unknown,
                export: ExportFlags::ESCAPE | ExportFlags::UNKNOWN,
            },
        ];
        let prefix_allocs = vec![AllocPlacement {
            body: 0,
            statement: 2,
            kind: PlacementKind::TurnRegion,
            proof: ProofStatus::Proved,
            export: ExportFlags::TRANSFER,
            region: Some(0),
        }];
        let prefix_regions = vec![RegionPlan {
            body: 0,
            region: 0,
            allocations: 1,
            export: 0,
            exits: vec![RegionExit {
                block: 3,
                transfer: true,
            }],
        }];
        let cache = PrefixPlacementCache {
            body_count: 1,
            records_raw: encode_elements_raw(&prefix_records),
            allocs_raw: encode_elements_raw(&prefix_allocs),
            regions_raw: encode_elements_raw(&prefix_regions),
            records: prefix_records.clone(),
            allocs: prefix_allocs.clone(),
            regions: prefix_regions.clone(),
        };

        let mut all_records = prefix_records;
        all_records.push(PlacementRecord {
            body: 1,
            local: 0,
            kind: PlacementKind::SharedHeap,
            proof: ProofStatus::Proved,
            export: ExportFlags::PUBLISH,
        });
        let mut all_allocs = prefix_allocs;
        all_allocs.push(AllocPlacement {
            body: 1,
            statement: 0,
            kind: PlacementKind::LocalHeap,
            proof: ProofStatus::Proved,
            export: ExportFlags::ESCAPE,
            region: None,
        });
        let mut all_regions = prefix_regions;
        all_regions.push(RegionPlan {
            body: 1,
            region: 0,
            allocations: 1,
            export: 0,
            exits: vec![RegionExit {
                block: 1,
                transfer: false,
            }],
        });

        let expected_digest = fingerprint(&all_records, &all_allocs, &all_regions);
        let expected_world = PlacementWorldV1 {
            schema: PLACEMENT_SCHEMA,
            records: all_records.clone(),
            allocs: all_allocs.clone(),
            regions: all_regions.clone(),
            fingerprint: expected_digest,
        };
        let expected_bytes = crate::canonical::to_vec(&expected_world).unwrap();

        let (direct_world, direct_bytes) = finalize_world_and_payload(
            all_records.clone(),
            all_allocs.clone(),
            all_regions.clone(),
            None,
        );
        assert_eq!(direct_world, expected_world);
        assert_eq!(direct_bytes, expected_bytes);

        let (spliced_world, spliced_bytes) =
            finalize_world_and_payload(all_records, all_allocs, all_regions, Some(&cache));
        assert_eq!(spliced_world, expected_world);
        assert_eq!(spliced_bytes, expected_bytes);
    }
}
