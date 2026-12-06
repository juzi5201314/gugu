//! 闭世界闭合 driver：根 -> 实例 -> 边迭代收敛，`MonoId` 分配与实例图 SCC。
//!
//! pending 集合按 `MonoKey` 摘要字节序 `BTreeSet` 稳定 pop；迭代式 driver 不
//! 形成嵌套 query 环。预算沿实例化 ancestry 检查：链上不同 key 超过 256，或
//! 同一 definition 以严格增长的类型结构重复 128 次，报 `E0052`；总实例达
//! `u32::MAX` 报 `E0053`。

use super::instantiate::{
    self, AncestryLink, InstanceRecordV1, WalkEntry, arguments_structure, check_ancestry,
    walk_entry,
};
use super::keys::{MonoContext, MonoInterner, MonoKind};
use super::roots::{self, RootCategoryV1, RootSeed};
use crate::Diagnostic;
use crate::hash::hash_domain;
use crate::query::QueryEngine;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// `MonoWorldV1` schema。
pub const MONO_SCHEMA: u32 = 9;

/// 闭合后的实例图：实例按 key 摘要排序，`MonoId` 为排序后下标。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MonoWorldV1 {
    pub schema: u32,
    pub input_fingerprint: [u8; 32],
    /// 根 `MonoKey` 摘要（排序）。
    pub roots: Vec<[u8; 32]>,
    pub root_categories: Vec<RootCategoryV1>,
    /// contract record 根的稳定定义 key；不生成实例。
    pub record_roots: Vec<Vec<u8>>,
    /// 签名类型证据，不携带可执行函数体。
    pub contracts: Vec<crate::gir::concrete::RecordTypes>,
    /// 闭合实例摘要（按 key 摘要排序，下标即 `MonoId`）。
    pub instances: Vec<InstanceSummaryV1>,
    /// 闭世界 vtable/metadata 类型根（规范字节，排序去重）。
    pub metadata_roots: Vec<Vec<u8>>,
    /// 外部导入符号（排序去重）。
    pub externals: Vec<String>,
    /// 实例图指纹（全部实例 key + 边摘要）。
    pub graph_fingerprint: [u8; 32],
    /// 公共摘要：实例 key 摘要 hex -> 对象 key（summary 投影阶段填充）。
    pub public_summaries: BTreeMap<String, [u8; 32]>,
    pub universe: crate::late::universe::TypeUniverse,
    pub late: crate::late::LateTable,
}

/// 闭合实例的规范摘要投影。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InstanceSummaryV1 {
    /// `MonoKey` 规范字节。
    pub mono_key: Vec<u8>,
    /// HIR 定义编号；generic GIR fragment 用它映射到 owner body。
    pub definition: u32,
    pub kind: MonoKind,
    pub symbol: String,
    pub public: bool,
    pub parameter_count: u32,
    pub signature_and_abi_fingerprint: [u8; 32],
    pub call_targets: Vec<(super::instantiate::CallSite, [u8; 32])>,
    /// callee `MonoKey` 摘要（排序去重）。
    pub callees: Vec<[u8; 32]>,
    pub selected_impls: Vec<[u8; 32]>,
    pub vtable_roots: Vec<super::instantiate::VtableRootV1>,
    pub metadata_roots: Vec<Vec<u8>>,
    pub uses_late_comptime: bool,
    pub fragment_input_fingerprint: [u8; 32],
    pub types: Vec<crate::late::universe::TypeRecord>,
    pub type_bindings: Vec<(u32, super::keys::StableTypeKey)>,
    pub substitutions: BTreeMap<String, crate::semantics::Ty>,
    pub const_arguments: Vec<Vec<u8>>,
    pub functions: Vec<FunctionBinding>,
}

/// 函数值的具体代码身份，不让 LIR 重新选择 impl 或解码 MonoKey。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FunctionBinding {
    pub definition: u32,
    pub type_arguments: Vec<[u8; 32]>,
    pub instance: [u8; 32],
}

/// 收集根并闭合可达实例图。
pub fn close(
    context: &MonoContext<'_>,
    interner: &mut MonoInterner,
    queries: &QueryEngine,
    gir: &crate::gir::GirWorldV1,
) -> Result<MonoWorldV1, Vec<Diagnostic>> {
    let (roots, seeds) = roots::collect(context, interner, queries)?;
    let record_roots = roots.record_keys;
    let body_indices = body_indices(gir, context.module.definitions.len());
    let mut driver = Driver::new(context, interner, queries, record_roots, body_indices);
    for seed in seeds {
        driver.enqueue_root(&seed)?;
    }
    driver.run(gir)?;
    let mut world = driver.world(input_fingerprint(context));
    world.contracts =
        crate::contract::contract_view::collect(context).map_err(|error| vec![error])?;
    Ok(world)
}

/// `DefId` 在本次 HIR definition 表中稠密；按定义下标索引可避免每个实例线性扫描 GIR bodies。
fn body_indices(gir: &crate::gir::GirWorldV1, definition_count: usize) -> Vec<Option<usize>> {
    let mut indices = vec![None; definition_count];
    for (body_index, body) in gir.bodies.iter().enumerate() {
        let definition = body.owner.index();
        debug_assert!(definition < indices.len());
        debug_assert!(
            indices[definition].is_none(),
            "每个 DefId 至多有一个 GIR body"
        );
        indices[definition].get_or_insert(body_index);
    }
    indices
}

/// 闭合输入指纹：模块、目标、harness 与 runtime 根策略。
pub fn input_fingerprint(context: &MonoContext<'_>) -> [u8; 32] {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&context.module.input_fingerprint);
    bytes.extend_from_slice(context.target.to_string().as_bytes());

    bytes.extend_from_slice(&MONO_SCHEMA.to_le_bytes());
    bytes.extend_from_slice(
        &crate::canonical::to_vec(crate::contract::demand::IMAGE_ENTRIES).expect("镜像执行根编码"),
    );
    bytes.push(u8::from(context.harness));
    bytes.push(u8::from(context.retain_runtime_roots));
    if !context.runtime_entries.is_empty() {
        bytes.extend_from_slice(
            &crate::canonical::to_vec(context.runtime_entries).expect("额外 runtime 入口编码"),
        );
    }
    hash_domain("gugu-mono-close-input-v1", &bytes)
}

/// 空 package 的空实例图。
pub fn empty_world() -> MonoWorldV1 {
    MonoWorldV1 {
        schema: MONO_SCHEMA,
        input_fingerprint: [0; 32],
        roots: Vec::new(),
        root_categories: Vec::new(),
        record_roots: Vec::new(),
        contracts: Vec::new(),
        instances: Vec::new(),
        metadata_roots: Vec::new(),
        externals: Vec::new(),
        graph_fingerprint: [0; 32],
        public_summaries: BTreeMap::new(),
        universe: Default::default(),
        late: Default::default(),
    }
}

struct Driver<'a, 'b> {
    context: &'a MonoContext<'b>,
    interner: &'a mut MonoInterner,
    queries: &'a QueryEngine,
    record_roots: Vec<Vec<u8>>,
    pending: BTreeSet<[u8; 32]>,
    /// 已入队 key -> 工作条目 + ancestry。
    queued: BTreeMap<[u8; 32], (WalkEntry, Vec<AncestryLink>)>,
    /// 已完成实例：按摘要排序（即最终 MonoId 顺序）。
    done: BTreeMap<[u8; 32], InstanceRecordV1>,
    root_digests: BTreeSet<[u8; 32]>,
    root_categories: BTreeMap<[u8; 32], RootCategoryV1>,
    body_indices: Vec<Option<usize>>,
}

impl<'a, 'b> Driver<'a, 'b> {
    fn new(
        context: &'a MonoContext<'b>,
        interner: &'a mut MonoInterner,
        queries: &'a QueryEngine,
        record_roots: Vec<Vec<u8>>,
        body_indices: Vec<Option<usize>>,
    ) -> Self {
        Self {
            context,
            interner,
            queries,
            record_roots,
            pending: BTreeSet::new(),
            queued: BTreeMap::new(),
            done: BTreeMap::new(),
            root_digests: BTreeSet::new(),
            root_categories: BTreeMap::new(),
            body_indices,
        }
    }

    fn enqueue_root(&mut self, seed: &RootSeed) -> Result<(), Vec<Diagnostic>> {
        let digest = seed.key.digest();
        self.root_digests.insert(digest);
        self.root_categories
            .entry(digest)
            .and_modify(|existing| {
                if seed.category < *existing {
                    *existing = seed.category;
                }
            })
            .or_insert(seed.category);
        if self.done.contains_key(&digest) || self.queued.contains_key(&digest) {
            return Ok(());
        }
        self.pending.insert(digest);
        self.queued.insert(digest, (seed.entry.clone(), Vec::new()));
        Ok(())
    }

    /// 迭代 driver：按稳定摘要顺序取出实例并登记尚未发现的 callee。
    ///
    /// 同 key 递归复用相同实例节点（`queued`/`done` 判定），只形成图边；
    /// 新 key 的 ancestry = 发现者 ancestry + 发现者链接。
    fn run(&mut self, gir: &crate::gir::GirWorldV1) -> Result<(), Vec<Diagnostic>> {
        while let Some(digest) = self.pending.pop_first() {
            let (entry, ancestry) = self
                .queued
                .remove(&digest)
                .ok_or_else(|| vec![missing_entry()])?;
            let cached = super::builtin::load(self.context, self.interner, &entry)
                .map_err(|error| vec![error])?;
            let record = match &cached {
                Some(cached) => cached.record(),
                None => {
                    instantiate::instantiate(self.context, self.interner, self.queries, &entry)?
                }
            };
            let arguments: Vec<_> = entry.bindings.values().cloned().collect();
            let link = AncestryLink {
                definition: entry.key.definition,
                type_structure: arguments_structure(&arguments),
            };
            for callee in &record.callees {
                self.enqueue_callee(&digest, &ancestry, &link, callee)
                    .map_err(|errors| {
                        let owner = entry.body.map(|index| &self.context.module.owners[index]);
                        let location = owner
                            .and_then(|owner| {
                                record
                                    .call_targets
                                    .iter()
                                    .find(|(_, key)| *key == callee.key.digest())
                                    .map(|(site, _)| instantiate::call_location(owner, *site))
                            })
                            .or(self.context.module.definitions[entry.definition.index()]
                                .location
                                .as_ref());
                        errors
                            .into_iter()
                            .map(|error| match location {
                                Some(location) => {
                                    error.with_span(location.span(self.context.sources))
                                }
                                None => error,
                            })
                            .collect::<Vec<_>>()
                    })?;
            }
            let glue = match &cached {
                Some(cached) => Cow::Borrowed(cached.glue()),
                None => Cow::Owned(self.body_indices[entry.definition.index()].map_or_else(
                    Vec::new,
                    |index| {
                        crate::contract::demand::referenced(
                            self.context,
                            &gir.bodies[index],
                            &entry.bindings,
                        )
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                    },
                )),
            };
            if cached.is_none() {
                super::builtin::store(self.context, &entry, &record, &glue)
                    .map_err(|error| vec![error])?;
            }
            for glue in glue.iter() {
                if let Some(definition) = crate::contract::demand::definition(self.context, glue) {
                    let entry = instantiate::root_entry(
                        self.context,
                        self.interner,
                        definition,
                        BTreeMap::new(),
                    )
                    .map_err(|error| vec![error])?;
                    self.enqueue_root(&RootSeed {
                        key: entry.key.clone(),
                        entry,
                        category: RootCategoryV1::RuntimeCandidate,
                    })?;
                }
            }
            if self.done.len() >= u32::MAX as usize {
                return Err(vec![instance_limit()]);
            }
            self.done.insert(digest, record);
        }
        Ok(())
    }

    fn enqueue_callee(
        &mut self,
        parent: &[u8; 32],
        ancestry: &[AncestryLink],
        link: &AncestryLink,
        callee: &super::instantiate::CalleeSeed,
    ) -> Result<(), Vec<Diagnostic>> {
        let digest = callee.key.digest();
        if digest == *parent || self.done.contains_key(&digest) || self.queued.contains_key(&digest)
        {
            return Ok(());
        }
        let mut chain = ancestry.to_vec();
        chain.push(link.clone());
        check_ancestry(&chain, &callee.key, arguments_structure(&callee.arguments))
            .map_err(|error| vec![error])?;
        let entry = walk_entry(
            self.context,
            callee.key.clone(),
            callee.definition,
            &callee.arguments,
        )
        .map_err(|error| vec![error])?;
        self.pending.insert(digest);
        self.queued.insert(digest, (entry, chain));
        Ok(())
    }

    fn world(self, input_fingerprint: [u8; 32]) -> MonoWorldV1 {
        let digests: Vec<[u8; 32]> = self.done.keys().copied().collect();
        let mut externals: BTreeSet<String> = BTreeSet::new();
        let instances: Vec<_> = self
            .done
            .into_values()
            .map(|record| {
                externals.extend(record.externals.iter().cloned());
                summary_of(record)
            })
            .collect();
        let mut metadata_roots: BTreeSet<Vec<u8>> = BTreeSet::new();
        for instance in &instances {
            metadata_roots.extend(instance.metadata_roots.iter().cloned());
            metadata_roots.extend(
                instance
                    .vtable_roots
                    .iter()
                    .map(|root| root.self_type.clone()),
            );
        }
        let roots: Vec<[u8; 32]> = digests
            .iter()
            .filter(|digest| self.root_digests.contains(*digest))
            .copied()
            .collect();
        let root_categories: Vec<_> = roots
            .iter()
            .map(|digest| {
                self.root_categories
                    .get(digest)
                    .copied()
                    .expect("每个 root digest 都已登记类别")
            })
            .collect();
        let mut hash = blake3::Hasher::new_derive_key("gugu-mono-graph-v2");
        let bytes = crate::canonical::to_vec(&(
            &roots,
            &root_categories,
            &self.record_roots,
            &instances,
            &metadata_roots,
            &externals,
        ))
        .expect("闭世界图编码");
        hash.update(&bytes);
        MonoWorldV1 {
            schema: MONO_SCHEMA,
            input_fingerprint,
            roots,
            root_categories,
            record_roots: self.record_roots,
            contracts: Vec::new(),
            instances,
            metadata_roots: metadata_roots.into_iter().collect(),
            externals: externals.into_iter().collect(),
            graph_fingerprint: *hash.finalize().as_bytes(),
            public_summaries: BTreeMap::new(),
            universe: Default::default(),
            late: Default::default(),
        }
    }
}

fn summary_of(record: InstanceRecordV1) -> InstanceSummaryV1 {
    let fragment_input_fingerprint = record.fragment_input_fingerprint();
    let mut callees: Vec<[u8; 32]> = record
        .callees
        .iter()
        .map(|seed| seed.key.digest())
        .collect();
    callees.sort_unstable();
    callees.dedup();
    let mut vtable_roots = record.vtable_roots;
    vtable_roots.sort();
    vtable_roots.dedup();
    let mut metadata_roots = record.metadata_roots;
    metadata_roots.sort();
    metadata_roots.dedup();
    InstanceSummaryV1 {
        mono_key: record.mono_key,
        definition: record.definition,
        kind: record.kind,
        symbol: record.symbol,
        public: record.public,
        parameter_count: record.parameter_count,
        signature_and_abi_fingerprint: record.signature_and_abi_fingerprint,
        call_targets: record.call_targets,
        callees,
        selected_impls: record.selected_impls,
        vtable_roots,
        metadata_roots,
        uses_late_comptime: record.uses_late_comptime,
        fragment_input_fingerprint,
        types: record.types,
        type_bindings: record.type_bindings,
        substitutions: record.substitutions,
        const_arguments: record.const_arguments,
        functions: record
            .callees
            .iter()
            .map(|callee| FunctionBinding {
                definition: callee.definition.0,
                type_arguments: callee.key.type_arguments.clone(),
                instance: callee.key.digest(),
            })
            .collect(),
    }
}

fn missing_entry() -> Diagnostic {
    Diagnostic::error(
        crate::DiagnosticCode::MonoDivergence,
        "闭合驱动缺少实例工作条目",
        None,
    )
}

fn instance_limit() -> Diagnostic {
    Diagnostic::error(
        crate::DiagnosticCode::MonoInstanceLimit,
        "单态化实例总数超过 u32 上界",
        None,
    )
}
