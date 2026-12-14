use super::{
    LateKey, LateResult, LateTable,
    eval::Evaluator,
    graph::Program,
    universe::{TypeUniverse, VtableReference, invalid},
};
use crate::hash::hash_domain;
use crate::query::{QueryKey, QueryKind};
use crate::semantics::{
    comptime::registry,
    query::{restore_errors, store_errors},
};
use crate::{Diagnostic, QueryEngine, SourceMap};
use crate::{
    hir,
    mono::{MonoWorldV1, digest_of},
};
use std::collections::BTreeMap;

pub(super) fn run(
    module: &hir::Module,
    world: &mut MonoWorldV1,
    queries: &QueryEngine,
    sources: &SourceMap,
) -> Result<(), Vec<Diagnostic>> {
    let freeze_key = QueryKey::new(QueryKind::FreezeTypeUniverse, 2, world.graph_fingerprint);
    let mut fresh_universe = None;
    let frozen = queries
        .compute(freeze_key.clone(), |query| {
            query.record_dependency(
                QueryKey::new(
                    QueryKind::CollectMonoRoots,
                    crate::mono::roots::ROOTS_SCHEMA,
                    world.input_fingerprint,
                ),
                world.graph_fingerprint,
            );
            let universe = freeze(world).map_err(|error| store_errors(&[error]))?;
            let payload = crate::canonical::to_vec(&universe).expect("类型表编码");
            fresh_universe = Some(universe);
            Ok((payload, Vec::new()))
        })
        .map_err(|error| restore_errors(error, sources))?;
    world.universe = match fresh_universe {
        Some(universe) => universe,
        None => crate::canonical::from_slice(frozen.payload())
            .map_err(|_| vec![invalid("类型冻结缓存 schema 不合法")])?,
    };
    world.universe.verify().map_err(|e| vec![e])?;
    let program = Program::new(module, world);
    let mut requests = BTreeMap::new();
    for (instance, summary) in world.instances.iter().enumerate() {
        let Ok(owner) = program.owner(instance) else {
            continue;
        };
        let definition = &module.definitions[owner.definition.index()];
        for (index, expression) in owner.expressions.iter().enumerate() {
            let id = hir::ExprId(index as u32);
            let mandatory = matches!(
                expression.kind,
                hir::ExprKind::Intrinsic {
                    operation: hir::Builtin::TypeId | hir::Builtin::TypeIdCount,
                    ..
                }
            );
            let requested = matches!(expression.kind, hir::ExprKind::Comptime { .. })
                || (id == owner.body
                    && matches!(
                        definition.kind,
                        hir::DefinitionKind::Constant
                            | hir::DefinitionKind::Static
                            | hir::DefinitionKind::LocalStatic
                    ));
            if !mandatory && !(requested && program.late[instance][index]) {
                continue;
            }
            let (closure, locations) = program.closure(instance, id).map_err(|e| vec![e])?;
            let key = LateKey {
                instance: digest_of(&summary.mono_key),
                expression: id.0,
                ty: program
                    .ty(instance, owner.expression_types[index])
                    .map_err(|e| vec![e])?,
                closure,
            };
            requests.insert(key, (instance, id, locations));
        }
    }
    let mut results = Vec::with_capacity(requests.len());
    for (key, (instance, id, locations)) in requests {
        let input = crate::canonical::to_vec(&(
            &key,
            locations,
            world.universe.fingerprint,
            registry::summary(),
        ))
        .expect("late query 身份编码");
        let query_key = QueryKey::new(QueryKind::EvaluateLateComptime, 15, input);
        let mut fresh_value = None;
        let outcome = queries
            .compute(query_key, |query| {
                query.record_dependency(freeze_key.clone(), frozen.fingerprint());
                let mut evaluator = Evaluator::new(&program, sources);
                let value = evaluator
                    .evaluate(instance, id)
                    .and_then(|value| {
                        super::validate_value(&value, &key.ty, &world.universe)?;
                        Ok(value)
                    })
                    .map_err(|mut error| {
                        if error.span().is_none()
                            && let Some(span) = evaluator.span(
                                program.owner(instance).expect("已选择的 owner").expressions
                                    [id.index()]
                                .location,
                            )
                        {
                            error = error.with_span(span);
                        }
                        store_errors(&[error])
                    })?;
                let payload = crate::canonical::to_vec(&value).expect("late 值编码");
                fresh_value = Some(value);
                Ok((payload, Vec::new()))
            })
            .map_err(|error| restore_errors(error, sources))?;
        let value = match fresh_value {
            Some(value) => value,
            None => crate::canonical::from_slice(outcome.payload())
                .map_err(|_| vec![invalid("late 缓存 schema 不合法")])?,
        };
        results.push(LateResult { key, value });
    }
    let mut table = LateTable {
        universe: world.universe.fingerprint,
        results,
        fingerprint: [0; 32],
    };
    table.fingerprint = table.fingerprint();
    table.verify(world).map_err(|error| vec![error])?;
    world.late = table;
    Ok(())
}

fn freeze(world: &MonoWorldV1) -> Result<TypeUniverse, Diagnostic> {
    let mut types = BTreeMap::new();
    for record in world.instances.iter().flat_map(|i| &i.types) {
        match types.entry(record.key) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(record.clone());
            }
            std::collections::btree_map::Entry::Occupied(slot) => {
                if *slot.get() != *record {
                    return Err(invalid("相同 StableTypeKey 的类型记录不一致"));
                }
            }
        }
    }
    let mut universe = TypeUniverse {
        records: types.into_values().collect(),
        vtables: Vec::new(),
        fingerprint: [0; 32],
    };
    let mut vtables = std::collections::BTreeMap::new();
    for root in world.instances.iter().flat_map(|i| &i.vtable_roots) {
        let key = hash_domain("gugu-mono-v1", &root.self_type);
        let concrete = universe
            .type_id(&key)
            .ok_or_else(|| invalid("vtable payload 类型没有进入冻结集合"))?;
        let object = universe
            .type_id(&root.dyn_type)
            .ok_or_else(|| invalid("vtable dyn 类型没有进入冻结集合"))?;
        let reference = VtableReference {
            interface: root.interface,
            concrete,
            object,
            methods: root.methods.clone(),
        };
        if let Some(previous) = vtables.insert((root.interface, concrete), reference.clone())
            && previous != reference
        {
            return Err(invalid("相同 vtable 的方法实例不一致"));
        }
    }
    universe.vtables = vtables.into_values().collect();
    universe.vtables.sort_unstable();
    universe.fingerprint = universe.fingerprint();
    universe.verify()?;
    Ok(universe)
}
