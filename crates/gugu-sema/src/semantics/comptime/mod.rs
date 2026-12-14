//! EarlyConst 执行域：早期常量表、ConstId interner 与 `EvaluateEarlyComptime` query。
//!
//! 类型形成按需计算局部形状。表达式检查收敛后，本 query 才执行一般初始化器和显式
//! comptime 块；不同位宽证据的求值不能共享缓存。

pub mod embed;
pub mod eval;
mod format;
mod phase;
pub mod registry;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use super::model::Model;
use super::query::{restore_errors, store_errors};
use crate::ast::{ExprKind, ItemKind};
use crate::cfg::CfgContext;
use crate::query::{DependencyFingerprint, QueryEngine, QueryKey, QueryKind};
use crate::{Diagnostic, DiagnosticCode, SourceMap};
use gugu_base::SharedTable;

use super::comptime::eval::ConstantValue;

/// EarlyConst 结果 schema 版本。
pub const EARLY_SCHEMA_VERSION: u32 = 5;

/// 表内条目的规范身份；项级初始化器没有 `expr`，形状表达式没有 `item`，缺位以 `u32::MAX` 表示。
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct ConstKey {
    pub module: u32,
    pub item: u32,
    pub expr: u32,
}

impl ConstKey {
    fn item(module: usize, item: u32) -> Self {
        Self {
            module: module as u32,
            item,
            expr: u32::MAX,
        }
    }

    fn expression(module: usize, expr: u32) -> Self {
        Self {
            module: module as u32,
            item: u32::MAX,
            expr,
        }
    }
}

/// 一条已求值并 interner 归档的早期常量。
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EarlyConstant {
    pub key: ConstKey,
    pub id: u32,
    pub value: ConstantValue,
}

/// EarlyConst query 的确定性结果。
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EarlyConstTable {
    pub registry_revision: u32,
    pub registry_summary: [u8; 32],
    pub constants: SharedTable<EarlyConstant>,
}

impl Default for EarlyConstTable {
    fn default() -> Self {
        Self {
            registry_revision: registry::REGISTRY_REVISION,
            registry_summary: registry::summary(),
            constants: SharedTable::default(),
        }
    }
}

impl EarlyConstTable {
    /// 返回 registry 的 revision 与规范摘要，供 action key 与缓存输入使用。
    pub fn registry_identity(&self) -> (u32, [u8; 32]) {
        (self.registry_revision, self.registry_summary)
    }

    /// 按定义位置查询项级初始化器的值。
    #[inline]
    pub fn item_value(&self, module: usize, item: u32) -> Option<&ConstantValue> {
        self.value(ConstKey::item(module, item))
    }

    /// 按表达式位置查询已求值常量。
    #[inline]
    pub fn expression_value(&self, module: usize, expr: u32) -> Option<&ConstantValue> {
        self.value(ConstKey::expression(module, expr))
    }

    #[inline]
    fn value(&self, key: ConstKey) -> Option<&ConstantValue> {
        // 两段合起来严格递增，比较一次分界键便能排除另一段。
        let prefix = self.constants.prefix();
        let entries = if prefix.last().is_some_and(|entry| key <= entry.key) {
            prefix
        } else {
            self.constants.suffix()
        };
        // 短段直接顺序比较完整键，避免逐层二分的固定开销。
        if entries.len() <= 32 {
            return entries
                .iter()
                .find(|entry| entry.key == key)
                .map(|entry| &entry.value);
        }
        let index = entries.binary_search_by(|entry| entry.key.cmp(&key)).ok()?;
        Some(&entries[index].value)
    }

    /// 校验表的规范顺序与 registry 身份。
    pub fn verify(&self) -> Result<(), Diagnostic> {
        if self.registry_revision != registry::REGISTRY_REVISION
            || self.registry_summary != registry::summary()
        {
            return Err(Diagnostic::error(
                DiagnosticCode::InvalidType,
                "早期常量表 registry 身份不合法",
                None,
            ));
        }
        let mut previous: Option<ConstKey> = None;
        for entry in &self.constants {
            if previous.is_some_and(|previous| previous >= entry.key) {
                return Err(Diagnostic::error(
                    DiagnosticCode::InvalidType,
                    "早期常量表条目顺序不合法",
                    None,
                ));
            }
            previous = Some(entry.key);
        }
        Ok(())
    }
}

/// 确定性 ConstId interner。
#[derive(Debug, Default)]
pub struct ConstInterner {
    values: Vec<ConstantValue>,
    indices: BTreeMap<ConstantValue, u32>,
}

/// interner 分配的早期常量身份。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ConstId(u32);

impl ConstId {
    /// 返回稠密编号。
    pub const fn index(self) -> u32 {
        self.0
    }
}

impl ConstInterner {
    /// interner 归档一个值；相同值得到相同 `ConstId`。
    pub fn intern(&mut self, value: ConstantValue) -> ConstId {
        let next = self.values.len() as u32;
        let id = *self.indices.entry(value.clone()).or_insert(next);
        if id == next {
            self.values.push(value);
        }
        ConstId(id)
    }
}

/// 求值 EarlyConst 域并登记结果；失败诊断经 query 状态机缓存并重绑定源码表。
pub(super) fn evaluate(
    model: &Model<'_>,
    checked: &super::CheckedSemantics,
    sources: &SourceMap,
    cfg: &CfgContext,
    queries: &QueryEngine,
    installed: Option<&crate::sema_prefix::SemaPrefix>,
) -> Result<(EarlyConstTable, DependencyFingerprint), Vec<Diagnostic>> {
    let collected = model
        .reads_embedded_files()
        .then(|| collect(model, checked, installed));
    let mut hash = blake3::Hasher::new_derive_key("gugu-checked-early-values-v1");
    let configuration = format!("{cfg:?}");
    hash.update(configuration.as_bytes());
    for source in sources.snapshots() {
        hash.update(&(source.logical_path().len() as u64).to_le_bytes());
        hash.update(source.logical_path().as_bytes());
        hash.update(&source.content_hash());
    }
    hash.update(&model.name_fingerprint());
    hash.update(&registry::summary());
    model.constant_types.hash(&mut hash);
    if let Some(embed) = &model.embed {
        embed.hash_recorded_inputs(&mut hash);
    }
    // 物化前缀决定哪些定义在本次会话被跳过：身份不同的前缀不能共用同一条缓存记录。
    hash.update(&installed.map_or([0u8; 32], |prefix| prefix.identity()));
    let input_fingerprint = *hash.finalize().as_bytes();
    let key = QueryKey::new(
        QueryKind::EvaluateEarlyComptime,
        EARLY_SCHEMA_VERSION,
        input_fingerprint,
    );
    let result = queries.compute(key.clone(), |context| {
        for source in sources.snapshots() {
            context.record_dependency(
                QueryKey::new(QueryKind::SourceSnapshot, 1, source.logical_path()),
                source.content_hash(),
            );
        }
        context.record_dependency(
            QueryKey::new(QueryKind::Configure, 1, b"cfg"),
            *blake3::hash(configuration.as_bytes()).as_bytes(),
        );
        context.record_dependency(
            QueryKey::new(
                QueryKind::ResolveImports,
                crate::names::IMPORT_SCHEMA,
                b"names",
            ),
            model.name_fingerprint(),
        );
        match collected.unwrap_or_else(|| collect(model, checked, installed)) {
            Ok(table) => Ok((
                serde_json::to_vec(&table).expect("早期常量表 schema 序列化"),
                Vec::new(),
            )),
            Err(errors) => Err(store_errors(&errors)),
        }
    });
    match result {
        Ok(result) => {
            let table: EarlyConstTable =
                serde_json::from_slice(result.payload()).map_err(|_| {
                    vec![Diagnostic::error(
                        DiagnosticCode::InvalidType,
                        "早期常量 query 缓存 schema 不合法",
                        None,
                    )]
                })?;
            table.verify().map_err(|error| vec![error])?;
            Ok((table, DependencyFingerprint::new(key, result.fingerprint())))
        }
        Err(error) => Err(restore_errors(error, sources)),
    }
}

/// 值级初始化器和显式 comptime 块都只在表达式类型收敛后执行。
/// 类型形成只记录实际请求过的数组长度、重复次数和模式端点，不枚举未启用的语法节点。
fn collect(
    model: &Model<'_>,
    checked: &super::CheckedSemantics,
    installed: Option<&crate::sema_prefix::SemaPrefix>,
) -> Result<EarlyConstTable, Vec<Diagnostic>> {
    let covered = |module: usize| {
        installed.is_some_and(|prefix| prefix.covers_module(&model.modules[module].path))
    };
    let mut entries: Vec<_> = model
        .constant_types
        .shapes()
        .into_iter()
        .filter(|((module, _), _)| !covered(*module))
        .map(|((module, expr), value)| {
            (
                ConstKey::expression(module, expr),
                ConstantValue::Int(value),
            )
        })
        .collect();
    let mut errors = Vec::new();
    for body in &checked.bodies {
        let module = body.definition.module;
        if covered(module) {
            continue;
        }
        let item = body.definition.item.0;
        let arena = &model.modules[module].arena;
        match initial_value(model, body.definition) {
            Some(Ok(value)) => entries.push((ConstKey::item(module, item), value)),
            Some(Err(error))
                if matches!(
                    error.code(),
                    DiagnosticCode::ComptimeCapability
                        | DiagnosticCode::ComptimeBudget
                        | DiagnosticCode::ComptimePanic
                ) || is_module_constant(model, body.definition) =>
            {
                // 多个常量依赖同一失败初始化器时，只报告一次相同诊断。
                if !errors.contains(&error) {
                    errors.push(error);
                }
                continue;
            }
            _ => {}
        }
        for (id, ty) in &body.expressions {
            if let ExprKind::Comptime(expr) = arena.exprs[id.0 as usize].kind
                && !model.depends_on_late(module, expr)
                && let Err(error) = model.constant_value(module, expr, ty)
            {
                errors.push(error);
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    entries.sort_by_key(|left| left.0);
    let mut interner = ConstInterner::default();
    let constants = entries
        .into_iter()
        .map(|(key, value)| EarlyConstant {
            key,
            id: interner.intern(value.clone()).index(),
            value,
        })
        .collect();
    Ok(EarlyConstTable {
        registry_revision: registry::REGISTRY_REVISION,
        registry_summary: registry::summary(),
        constants,
    })
}

// 模块 const 没有运行时初始化退路。不能把求值错误吞成一条缺失的表项，
// 让 GIR 再把合法的用户诊断误报为内部错误。static 和关联项保留原有路径。
fn is_module_constant(model: &Model<'_>, def: super::DefRef) -> bool {
    let parsed = &model.modules[def.module];
    matches!(
        parsed.arena.items[def.item.0 as usize].kind,
        ItemKind::Const { .. }
    ) && parsed
        .file
        .items
        .as_slice(&parsed.arena.item_ids)
        .contains(&def.item)
}

fn initial_value(
    model: &Model<'_>,
    def: super::DefRef,
) -> Option<Result<ConstantValue, Diagnostic>> {
    let module = def.module;
    let (ty, value) = match model.modules[module].arena.items[def.item.0 as usize].kind {
        ItemKind::Const {
            ty,
            value: Some(value),
        } => (ty, value),
        ItemKind::Static { ty, value } => (Some(ty), value),
        _ => return None,
    };
    if model.depends_on_late(module, value) {
        return None;
    }
    let declared = match ty {
        Some(ty) => model.form(module, ty),
        None => model.constant_type(module, value),
    };
    Some(declared.and_then(|declared| model.eval_early_const(module, value, &declared)))
}

/// 调用本身不允许在早期执行时，保留原有的执行域诊断，避免被后续返回类型错误遮蔽。
/// 只在推断结束后检查包含调用的用户初始化器；失败路径不建表、不缓存任何值。
pub(super) fn call_diagnostics(
    model: &Model<'_>,
    bodies: &[super::CheckedBody],
) -> Vec<Diagnostic> {
    bodies
        .iter()
        .filter_map(|body| {
            let parsed = &model.modules[body.definition.module];
            if parsed.builtin
                || !matches!(
                    parsed.arena.items[body.definition.item.0 as usize].kind,
                    ItemKind::Const { .. } | ItemKind::Static { .. }
                )
                || !body.expressions.iter().any(|(id, _)| {
                    matches!(
                        parsed.arena.exprs[id.0 as usize].kind,
                        ExprKind::Call { .. }
                    )
                })
            {
                return None;
            }
            initial_value(model, body.definition)?
                .err()
                .filter(|error| error.code() == DiagnosticCode::ComptimeCapability)
        })
        .collect()
}
