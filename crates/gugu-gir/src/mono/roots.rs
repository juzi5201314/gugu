//! `CollectMonoRoots`（query 12）：闭世界根的收集与缓存。
//!
//! 根类别按 [单态化与编译缓存](../../../docs/src/internals/monomorphization-cache.md)
//! §根与可达性：入口、导出/`used`、static/const 初始化器、global asm、
//! harness 测试项、lang item（当前 bootstrap 空源树为空集）、comptime 显式
//! 引用与 late comptime 依赖实例。`cfg` 删除项不在定义表内，天然不入根。

use super::instantiate::WalkEntry;
use super::keys::{MonoContext, MonoInterner, MonoKey};
use crate::Diagnostic;
use crate::hir;
use crate::query::{QueryEngine, QueryKey, QueryKind};
use crate::semantics::DefRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "roots_tests.rs"]
mod tests;

/// `CollectMonoRoots` 结果 schema。
pub const ROOTS_SCHEMA: u32 = 6;

/// 一个根实例种子：key、工作条目与类别。
#[derive(Clone)]
pub struct RootSeed {
    pub key: MonoKey,
    pub entry: WalkEntry,
    pub category: RootCategoryV1,
}

/// 根类别；序数越小优先级越高，重复根保留更高优先级。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum RootCategoryV1 {
    Entry,
    Export,
    Used,
    StaticInit,
    GlobalAsm,
    Harness,
    LangItem,
    ComptimeReference,
    LateClosure,
    RuntimeGlue,
    /// lowering 前的候选需求；最终可达性必须由实际操作和机器引用决定。
    RuntimeCandidate,
}

/// 根集合：executable 根按 key 摘要输出，record 根只保存稳定定义 key。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MonoRootsV1 {
    pub schema: u32,
    /// 根 `MonoKey` 规范字节（按摘要排序）。
    pub keys: Vec<Vec<u8>>,
    /// 与 `keys` 一一对应的根类别。
    pub categories: Vec<RootCategoryV1>,
    /// contract record 根的稳定定义 key；不生成 executable seed。
    pub record_keys: Vec<Vec<u8>>,
}

/// 收集闭世界根并缓存；返回根集合与驱动用的种子。
///
/// 载荷保存 (DefId, 类别)；根 `MonoKey` 由定义确定性重建，缓存命中后与
/// fresh 路径同构。
pub fn collect(
    context: &MonoContext<'_>,
    interner: &mut MonoInterner,
    queries: &QueryEngine,
) -> Result<(MonoRootsV1, Vec<RootSeed>), Vec<Diagnostic>> {
    let key = QueryKey::new(
        QueryKind::CollectMonoRoots,
        ROOTS_SCHEMA,
        super::collect::input_fingerprint(context),
    );
    let mut fresh = None;
    let result = queries.compute(key, |_| {
        let seeds = compute_roots(context, interner)
            .map_err(|error| crate::semantics::query::store_errors(&[error]))?;
        let payload = (
            seeds
                .iter()
                .map(|seed| (seed.entry.definition.0, seed.category))
                .collect::<Vec<_>>(),
            record_keys(context),
        );
        let bytes = crate::canonical::to_vec(&payload).expect("根集合编码");
        fresh = Some((seeds, payload.1));
        Ok((bytes, Vec::new()))
    });
    let result =
        result.map_err(|error| crate::semantics::query::restore_errors(error, context.sources))?;
    if let Some((seeds, record_keys)) = fresh {
        return Ok((roots_v1(&seeds, record_keys), seeds));
    }
    let payload: (Vec<(u32, RootCategoryV1)>, Vec<Vec<u8>>) =
        crate::canonical::from_slice(result.payload())
            .map_err(|_| vec![restore_error("CollectMonoRoots 缓存 schema 不合法")])?;
    let seeds = compute_roots(context, interner).map_err(|error| vec![error])?;
    if !seeds
        .iter()
        .map(|seed| (seed.entry.definition.0, seed.category))
        .eq(payload.0)
    {
        return Err(vec![restore_error("executable 根与当前定义或排序不一致")]);
    }
    validate_record_keys(context, &payload.1).map_err(|error| vec![error])?;
    Ok((roots_v1(&seeds, payload.1), seeds))
}

fn roots_v1(seeds: &[RootSeed], record_keys: Vec<Vec<u8>>) -> MonoRootsV1 {
    MonoRootsV1 {
        schema: ROOTS_SCHEMA,
        keys: seeds
            .iter()
            .map(|seed| seed.key.canonical_bytes())
            .collect(),
        categories: seeds.iter().map(|seed| seed.category).collect(),
        record_keys,
    }
}

/// 计算当前模块的根种子集合（按 key 摘要排序）。
fn compute_roots(
    context: &MonoContext<'_>,
    interner: &mut MonoInterner,
) -> Result<Vec<RootSeed>, Diagnostic> {
    let mut seeds: BTreeMap<[u8; 32], RootSeed> = BTreeMap::new();
    // 入口：可执行 `main`。
    if let Some(entry) = context.module.entry {
        let module = context.module.definitions[entry.index()].module;
        let entry = context
            .module
            .definitions
            .iter()
            .enumerate()
            .find(|(_, definition)| {
                definition.module == module && definition.name == crate::entry::ADAPTER_NAME
            })
            .map_or(entry, |(index, _)| hir::DefId(index as u32));
        push(context, interner, &mut seeds, entry, RootCategoryV1::Entry)?;
    }
    if context.module.entry.is_some() {
        for glue in crate::contract::demand::IMAGE_ENTRIES {
            let definition =
                crate::contract::demand::definition(context, glue).ok_or_else(|| {
                    restore_error(format!("镜像必需的 runtime 入口 `{glue}` 缺少执行定义"))
                })?;
            push(
                context,
                interner,
                &mut seeds,
                definition,
                RootCategoryV1::RuntimeGlue,
            )?;
        }
    }
    for linkage in &context.module.linkage {
        if linkage.root_kind == super::super::semantics::linkage::RootLinkageKind::ContractRecord {
            continue;
        }
        let category = if linkage.export_name.is_some() {
            RootCategoryV1::Export
        } else if linkage.used
            && (context.retain_runtime_roots
                || !context.definition_ref[linkage.definition.index()]
                    .is_some_and(|reference| context.model.is_runtime_source(reference.module)))
        {
            RootCategoryV1::Used
        } else {
            continue;
        };
        push(context, interner, &mut seeds, linkage.definition, category)?;
    }
    for &(source, name) in context.runtime_entries {
        let definition = runtime_entry(context, source, name)?;
        push(
            context,
            interner,
            &mut seeds,
            definition,
            RootCategoryV1::Used,
        )?;
    }
    // static/const 初始化器：有 owner 的初始化条目。
    for initialization in &context.module.initialization {
        push(
            context,
            interner,
            &mut seeds,
            initialization.definition,
            RootCategoryV1::StaticInit,
        )?;
    }
    // global asm owner。
    for owner in &context.module.owners {
        if context.module.definitions[owner.definition.index()].kind
            == hir::DefinitionKind::GlobalAsm
        {
            push(
                context,
                interner,
                &mut seeds,
                owner.definition,
                RootCategoryV1::GlobalAsm,
            )?;
        }
    }
    // harness 测试/基准项：harness 域内带 `#[test]`/`#[bench]` 属性的函数。
    if context.harness {
        for (index, reference) in context.definition_ref.iter().enumerate() {
            let Some(reference) = reference else {
                continue;
            };
            if test_bench_marked(context, *reference) {
                push(
                    context,
                    interner,
                    &mut seeds,
                    hir::DefId(index as u32),
                    RootCategoryV1::Harness,
                )?;
            }
        }
    }
    // late 依赖随可达的具体 owner 收集，不能把泛型声明当作空实参根。
    // runtime/std 源树当前为 bootstrap 空单元，lang item 根集合为空。
    Ok(seeds.into_values().collect())
}

fn runtime_entry(
    context: &MonoContext<'_>,
    source: &str,
    name: &str,
) -> Result<hir::DefId, Diagnostic> {
    let (index, _) = context
        .module
        .definitions
        .iter()
        .enumerate()
        .find(|(index, definition)| {
            definition.kind == hir::DefinitionKind::Function
                && context.owner_of[*index].is_some()
                && definition.name == name
                && definition.location.as_ref().is_some_and(|location| {
                    context.module.sources
                        [usize::try_from(location.source).expect("源编号适配宿主")]
                    .path
                        == source
                })
        })
        .ok_or_else(|| {
            restore_error(format!("额外 runtime 入口 `{source}::{name}` 缺少执行定义"))
        })?;
    if !context.definition_ref[index]
        .is_some_and(|reference| context.model.is_runtime_source(reference.module))
    {
        return Err(restore_error(format!(
            "额外 runtime 入口 `{source}::{name}` 不属于 runtime 源"
        )));
    }
    Ok(hir::DefId(u32::try_from(index).expect("定义编号适配 u32")))
}

fn record_keys(context: &MonoContext<'_>) -> Vec<Vec<u8>> {
    let mut keys = context
        .module
        .linkage
        .iter()
        .filter(|linkage| {
            linkage.root_kind == super::super::semantics::linkage::RootLinkageKind::ContractRecord
        })
        .map(|linkage| {
            context.module.definitions[linkage.definition.index()]
                .key
                .to_vec()
        })
        .collect::<Vec<_>>();
    keys.sort();
    keys.dedup();
    keys
}

fn validate_record_keys(context: &MonoContext<'_>, keys: &[Vec<u8>]) -> Result<(), Diagnostic> {
    if keys.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(restore_error("contract record 根未按稳定 key 严格排序"));
    }
    if record_keys(context) != keys {
        return Err(restore_error("contract record 根与当前定义不一致"));
    }
    Ok(())
}

/// 推入根种子；同 key 重复时保留类别优先级更高的记录。
fn push(
    context: &MonoContext<'_>,
    interner: &mut MonoInterner,
    seeds: &mut BTreeMap<[u8; 32], RootSeed>,
    definition: hir::DefId,
    category: RootCategoryV1,
) -> Result<(), Diagnostic> {
    let entry = super::instantiate::root_entry(context, interner, definition, BTreeMap::new())?;
    interner.intern_key(&entry.key)?;
    let digest = entry.key.digest();
    match seeds.get_mut(&digest) {
        Some(existing) => {
            if category < existing.category {
                existing.category = category;
            }
        }
        None => {
            seeds.insert(
                digest,
                RootSeed {
                    key: entry.key.clone(),
                    entry,
                    category,
                },
            );
        }
    }
    Ok(())
}

/// 判定测试/基准标记属性。
fn test_bench_marked(context: &MonoContext<'_>, reference: DefRef) -> bool {
    let module = &context.model.modules[reference.module];
    let Some(item) = module.arena.items.get(reference.item.0 as usize) else {
        return false;
    };
    context
        .model
        .attributes(reference.module, item.attributes)
        .any(|(name, _)| name == "test" || name == "bench")
}

fn restore_error(message: impl Into<String>) -> Diagnostic {
    Diagnostic::error(crate::DiagnosticCode::MonoDivergence, message.into(), None)
}
