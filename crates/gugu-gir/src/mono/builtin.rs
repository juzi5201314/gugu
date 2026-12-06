//! 内建实例的冻结派生：固定编号前缀、完整 MonoKey 与无外部 impl 的语义环境共同限定复用。

use super::instantiate::{CallSite, INSTANCE_SCHEMA, InstanceRecordV1, WalkEntry};
use super::keys::{MonoContext, MonoInterner, MonoKey};
use crate::semantics::{Identities, Ty};
use crate::{Diagnostic, DiagnosticCode, hir};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

pub const SCHEMA: u32 = 1;

#[cfg(test)]
#[path = "builtin_tests.rs"]
mod tests;

/// 不含 Span、会话源映射或用户编号的内建实例记录。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BuiltinInstance {
    key: MonoKey,
    record: InstanceRecordV1,
    /// callee 实参的规范类型字节，命中时回放摘要碰撞检查，不重复选择 impl。
    argument_types: Vec<Vec<u8>>,
    glue: Vec<String>,
}

/// 由同一已校验内建前缀持有；实例数量由实际泛型实参决定，只需要按摘要点查。
#[derive(Default)]
pub struct BuiltinMonoCache {
    entries: RwLock<HashMap<[u8; 32], Arc<BuiltinInstance>>>,
}

pub(super) struct InstalledBuiltin<'a> {
    cache: &'a BuiltinMonoCache,
    limits: Limits<'a>,
}

#[derive(Clone, Copy)]
struct Limits<'a> {
    definitions: usize,
    types: usize,
    modules: usize,
    nominal: usize,
    identities: &'a Identities,
}

impl<'a> Limits<'a> {
    fn new(module: &hir::Module, identities: &'a Identities) -> Self {
        Self {
            definitions: module.definitions.len(),
            types: module.types.len(),
            modules: identities.items.len(),
            nominal: module
                .definitions
                .iter()
                .filter(|definition| {
                    matches!(
                        definition.kind,
                        hir::DefinitionKind::Struct
                            | hir::DefinitionKind::Enum
                            | hir::DefinitionKind::Union
                    )
                })
                .count(),
            identities,
        }
    }

    fn ty(self, ty: &Ty) -> bool {
        match ty {
            Ty::Error | Ty::Var(_) | Ty::Param(_) | Ty::Projection(..) => false,
            Ty::Named(index, arguments) => *index < self.nominal && self.types(arguments),
            Ty::Opaque(index, arguments) => {
                (*index as usize) < self.identities.opaques.len() && self.types(arguments)
            }
            Ty::Callable(callable, arguments, result) => {
                callable.module < self.modules
                    && self
                        .identities
                        .functions
                        .get(callable.module)
                        .and_then(|functions| functions.get(callable.function as usize))
                        .is_some_and(Option::is_some)
                    && self.types(arguments)
                    && self.ty(result)
            }
            Ty::Dyn(interfaces) => interfaces.iter().all(|interface| {
                interface.id < self.identities.interfaces.len() && self.types(&interface.arguments)
            }),
            Ty::Ref(inner)
            | Ty::Ptr(inner)
            | Ty::Slice(inner)
            | Ty::Option(inner)
            | Ty::Chan(inner)
            | Ty::Join(inner)
            | Ty::MaybeUninit(inner) => self.ty(inner),
            Ty::Array(inner, length) => self.ty(inner) && length.known().is_some(),
            Ty::Const(length) => length.known().is_some(),
            Ty::Tuple(fields) => self.types(fields),
            Ty::Function(parameters, result) => self.types(parameters) && self.ty(result),
            Ty::Result(value, error) => self.ty(value) && self.ty(error),
            Ty::Never
            | Ty::Unit
            | Ty::Bool
            | Ty::Int { .. }
            | Ty::Float(_)
            | Ty::Char
            | Ty::String
            | Ty::TypeId
            | Ty::Formatter
            | Ty::Range
            | Ty::ChanClosed
            | Ty::TrySendErr
            | Ty::TryRecvErr
            | Ty::Panic => true,
        }
    }

    fn types(self, types: &[Ty]) -> bool {
        types.iter().all(|ty| self.ty(ty))
    }

    fn record(self, record: &InstanceRecordV1) -> bool {
        (record.definition as usize) < self.definitions
            && record.substitutions.values().all(|ty| self.ty(ty))
            && record.callees.iter().all(|callee| {
                callee.definition.index() < self.definitions && self.types(&callee.arguments)
            })
            && record
                .type_bindings
                .iter()
                .all(|(id, _)| (*id as usize) < self.types)
            && record.call_targets.iter().all(|(site, _)| match site {
                CallSite::StaticInit(definition) => (*definition as usize) < self.definitions,
                _ => true,
            })
    }
}

impl BuiltinMonoCache {
    /// 物化表已经校验摘要后，再检查记录与固定 HIR/身份前缀一致。
    pub fn from_records(
        records: Vec<BuiltinInstance>,
        module: &hir::Module,
        identities: &Identities,
    ) -> Result<Self, Vec<Diagnostic>> {
        let limits = Limits::new(module, identities);
        // HIR DefId 在前缀内连续；解码时建一次 owner 直索引，不为每条记录遍历 owner 表。
        let mut owners = vec![None; limits.definitions];
        for owner in &module.owners {
            debug_assert!(owner.definition.index() < owners.len());
            owners[owner.definition.index()] = Some(owner);
        }
        let implementations: HashSet<_> = module
            .definitions
            .iter()
            .filter(|definition| definition.kind == hir::DefinitionKind::Impl)
            .map(|definition| definition.key)
            .collect();
        let mut entries = HashMap::with_capacity(records.len());
        let mut interner = MonoInterner::default();
        for record in records {
            validate(&record, module, limits).map_err(|error| vec![error])?;
            validate_references(
                &record,
                owners[record.record.definition as usize],
                &implementations,
            )
            .map_err(|error| vec![error])?;
            intern_record(&record, &mut interner).map_err(|error| vec![error])?;
            if entries
                .insert(record.key.digest(), Arc::new(record))
                .is_some()
            {
                return Err(vec![invalid("内建实例表包含重复 MonoKey")]);
            }
        }
        Ok(Self {
            entries: RwLock::new(entries),
        })
    }

    /// 规范输出按实例摘要排序；同一 artifact 的录制不依赖哈希表迭代顺序。
    pub fn records(&self) -> Vec<BuiltinInstance> {
        let entries = self.entries.read().expect("内建实例缓存锁未中毒");
        let mut records: Vec<_> = entries.iter().collect();
        records.sort_unstable_by_key(|(digest, _)| **digest);
        records
            .into_iter()
            .map(|(_, record)| (**record).clone())
            .collect()
    }
}

impl<'a> MonoContext<'a> {
    /// 安装只覆盖内建编号前缀；用户 impl 可改变具体性选择，必须留在完整 world query 中。
    pub fn install_builtin(
        &mut self,
        prefix: &'a crate::sema_prefix::SemaPrefix,
        cache: &'a BuiltinMonoCache,
    ) {
        let limits = Limits::new(prefix.hir().module(), prefix.identities());
        // Model 按模块顺序收集名义类型；已验证的内建模块固定占据同一连续前缀。
        debug_assert_eq!(
            self.model
                .nominal
                .iter()
                .take_while(|nominal| nominal.definition.module < limits.modules)
                .count(),
            limits.nominal
        );
        debug_assert!(limits.definitions <= self.module.definitions.len());
        self.set_builtin(cache, limits);
    }

    /// 构建期纯内建 world 录制同一路径的派生，供新进程直接安装。
    pub fn record_builtin(&mut self, cache: &'a BuiltinMonoCache) {
        assert!(self.model.modules.iter().all(|module| module.builtin));
        self.set_builtin(cache, Limits::new(self.module, self.identities));
    }

    fn set_builtin(&mut self, cache: &'a BuiltinMonoCache, limits: Limits<'a>) {
        self.builtin = self
            .module
            .definitions
            .iter()
            .skip(limits.definitions)
            .all(|definition| definition.kind != hir::DefinitionKind::Impl)
            .then_some(InstalledBuiltin { cache, limits });
    }
}

/// 构建期补录 runtime 候选闭包；已返回的正常 world 不受额外录制根影响。
pub fn record_all_roots(
    context: &mut MonoContext<'_>,
    queries: &crate::QueryEngine,
    gir: &crate::gir::GirWorldV1,
) -> Result<(), Vec<Diagnostic>> {
    let retain_runtime_roots = context.retain_runtime_roots;
    context.retain_runtime_roots = true;
    let result = crate::mono::close(context, queries, gir).map(|_| ());
    context.retain_runtime_roots = retain_runtime_roots;
    result
}

pub(super) fn load(
    context: &MonoContext<'_>,
    interner: &mut MonoInterner,
    entry: &WalkEntry,
) -> Result<Option<Arc<BuiltinInstance>>, Diagnostic> {
    let Some(installed) = &context.builtin else {
        return Ok(None);
    };
    if entry.definition.index() >= installed.limits.definitions
        || !entry.bindings.values().all(|ty| installed.limits.ty(ty))
    {
        return Ok(None);
    }
    let cached = installed
        .cache
        .entries
        .read()
        .expect("内建实例缓存锁未中毒")
        .get(&entry.key.digest())
        .cloned();
    let Some(cached) = cached else {
        return Ok(None);
    };
    if cached.key != entry.key || cached.record.definition != entry.definition.0 {
        return Err(invalid("内建实例缓存的 MonoKey 摘要冲突"));
    }
    intern_record(&cached, interner)?;
    Ok(Some(cached))
}

impl BuiltinInstance {
    pub(super) fn record(&self) -> InstanceRecordV1 {
        self.record.clone()
    }
    pub(super) fn glue(&self) -> &[String] {
        &self.glue
    }
}

pub(super) fn store(
    context: &MonoContext<'_>,
    entry: &WalkEntry,
    record: &InstanceRecordV1,
    glue: &[String],
) -> Result<(), Diagnostic> {
    let Some(installed) = &context.builtin else {
        return Ok(());
    };
    if !entry.bindings.values().all(|ty| installed.limits.ty(ty))
        || !installed.limits.record(record)
        || entry.body.is_some_and(|body| {
            let owner = &context.module.owners[body];
            // pack 展开会追加 owner 局部编号；它们不属于冻结 HIR 前缀，不能直接安装。
            owner.expressions.iter().any(|expression| matches!(expression.kind,
                hir::ExprKind::For { pattern, .. }
                    if super::packs::element(context.module, owner.patterns[pattern.index()].ty).is_some()))
        }) {
        return Ok(());
    }
    let argument_types = record
        .callees
        .iter()
        .flat_map(|seed| &seed.arguments)
        .filter(|ty| !matches!(ty, Ty::Const(_)))
        .map(|ty| context.encode_type(ty))
        .collect::<Result<_, _>>()?;
    let cached = BuiltinInstance {
        key: entry.key.clone(),
        record: record.clone(),
        argument_types,
        glue: glue.to_vec(),
    };
    installed
        .cache
        .entries
        .write()
        .expect("内建实例缓存锁未中毒")
        .entry(entry.key.digest())
        .or_insert_with(|| Arc::new(cached));
    Ok(())
}

fn validate(
    record: &BuiltinInstance,
    module: &hir::Module,
    limits: Limits<'_>,
) -> Result<(), Diagnostic> {
    let instance = &record.record;
    if instance.schema != INSTANCE_SCHEMA
        || !limits.record(instance)
        || instance.mono_key != record.key.canonical_bytes()
        || instance.const_arguments != record.key.const_arguments
        || module.definitions[instance.definition as usize].key != record.key.definition
        || instance.callees.iter().any(|callee| {
            module.definitions[callee.definition.index()].key != callee.key.definition
                || callee.key.target != record.key.target
                || callee.key.harness_mode != record.key.harness_mode
                || callee.key.instrumentation_mode != record.key.instrumentation_mode
                || !callee
                    .key
                    .const_arguments
                    .starts_with(&callee.value_arguments)
        })
        || record.glue.iter().any(|glue| {
            !crate::runtime::GLUE_DEFS
                .iter()
                .any(|entry| entry.glue == glue)
        })
    {
        return Err(invalid("内建实例记录与固定 HIR 前缀不一致"));
    }
    let argument_keys: Vec<_> = record
        .argument_types
        .iter()
        .map(|ty| crate::hash::hash_domain("gugu-mono-v1", ty))
        .collect();
    if !argument_keys.iter().copied().eq(instance
        .callees
        .iter()
        .flat_map(|callee| callee.key.type_arguments.iter().copied()))
    {
        return Err(invalid("内建实例记录的 callee 类型参数与稳定键不一致"));
    }
    Ok(())
}

fn intern_record(record: &BuiltinInstance, interner: &mut MonoInterner) -> Result<(), Diagnostic> {
    interner.intern_key(&record.key)?;
    for seed in &record.record.callees {
        interner.intern_key(&seed.key)?;
    }
    for ty in record
        .argument_types
        .iter()
        .chain(&record.record.metadata_roots)
        .chain(record.record.types.iter().map(|record| &record.canonical))
    {
        interner.intern_type(ty.clone())?;
    }
    Ok(())
}

fn validate_references(
    cached: &BuiltinInstance,
    owner: Option<&hir::Owner>,
    implementations: &HashSet<[u8; 32]>,
) -> Result<(), Diagnostic> {
    let record = &cached.record;
    let callees: HashMap<_, _> = record
        .callees
        .iter()
        .map(|callee| (callee.key.digest(), callee))
        .collect();
    if record.parameter_count as usize != owner.map_or(0, |owner| owner.parameters.len())
        || callees.len() != record.callees.len()
        || !record
            .call_targets
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0)
        || record.call_targets.iter().any(|(site, digest)| {
            callees
                .get(digest)
                .is_none_or(|callee| !valid_site(owner, *site, callee.definition))
        })
        || record.vtable_roots.iter().any(|root| {
            !record.metadata_roots.contains(&root.self_type)
                || !record
                    .metadata_roots
                    .iter()
                    .any(|ty| crate::hash::hash_domain("gugu-mono-v1", ty) == root.dyn_type)
                || root
                    .methods
                    .iter()
                    .any(|method| !callees.contains_key(&method.instance))
        })
        || record
            .selected_impls
            .iter()
            .chain(&cached.key.selected_impls)
            .chain(
                record
                    .callees
                    .iter()
                    .flat_map(|callee| &callee.key.selected_impls),
            )
            .any(|key| !implementations.contains(key))
    {
        return Err(invalid("内建实例的调用位点、vtable 或 impl 引用不合法"));
    }
    validate_types(record)
}

fn valid_site(owner: Option<&hir::Owner>, site: CallSite, callee: hir::DefId) -> bool {
    let Some(owner) = owner else { return false };
    match site {
        CallSite::Expression(index) => owner.expressions.get(index as usize).is_some_and(|expression| {
            matches!(expression.kind, hir::ExprKind::Call { .. } | hir::ExprKind::SpawnCall { .. })
        }),
        CallSite::Dispatch(index) => (index as usize) < owner.dispatches.len(),
        CallSite::Initializer(index) => owner.statements.get(index as usize).is_some_and(|statement| {
            matches!(statement.kind, hir::StatementKind::Static { definition, .. } if definition == callee)
        }),
        CallSite::StaticInit(definition) => definition == callee.0,
    }
}

fn validate_types(record: &InstanceRecordV1) -> Result<(), Diagnostic> {
    let mut universe = crate::late::universe::TypeUniverse {
        records: record.types.clone(),
        ..Default::default()
    };
    universe.fingerprint = universe.fingerprint();
    universe.verify()?;
    if !record
        .type_bindings
        .windows(2)
        .all(|pair| pair[0].0 < pair[1].0)
        || record
            .type_bindings
            .iter()
            .any(|(_, key)| universe.type_id(key).is_none())
    {
        return Err(invalid("内建实例的类型绑定没有对应类型记录"));
    }
    Ok(())
}

fn invalid(message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::BackendInvariant, message, None)
}
