use super::*;
use crate::query::{QueryEngine, QueryKind};

const RUNTIME: &str = "std/runtime/entry.gg";
const ENTRIES: &[(&str, &str)] = &[(RUNTIME, "retained")];

#[test]
fn persisted_instances_skip_walks_across_user_worlds() {
    let cache = BuiltinMonoCache::default();
    let (records, module, identities) = with_context(
        &cache,
        "fn first() () {}",
        false,
        |context, gir, queries| {
            let installed = crate::mono::close(context, queries, gir).unwrap();
            assert_eq!(installed.instances.len(), 3);
            assert_eq!(instantiate_count(queries), 3);
            (
                cache.records(),
                context.module.clone(),
                context.identities.clone(),
            )
        },
    );
    let encoded = crate::canonical::to_vec(&records).unwrap();
    let records = crate::canonical::from_slice(&encoded).unwrap();
    let cache = BuiltinMonoCache::from_records(records, &module, &identities).unwrap();
    with_context(
        &cache,
        "fn second() int = 19",
        false,
        |context, gir, queries| {
            let installed = crate::mono::close(context, queries, gir).unwrap();
            assert_eq!(instantiate_count(queries), 0, "持久化命中必须跳过实例 walk");
            context.builtin = None;
            let derived = crate::mono::close(context, queries, gir).unwrap();
            assert_eq!(
                installed, derived,
                "不同用户 world 的冻结输出必须与现算一致"
            );
            assert_eq!(instantiate_count(queries), 3);
        },
    );
}

#[test]
fn user_impl_and_harness_keep_independent_instantiation() {
    let cache = BuiltinMonoCache::default();
    with_context(
        &cache,
        "fn first() () {}",
        false,
        |context, gir, queries| {
            crate::mono::close(context, queries, gir).unwrap();
        },
    );
    for (user, harness) in [
        (include_str!("fixtures/builtin_user_impl.gg"), false),
        ("fn first() () {}", true),
    ] {
        with_context(&cache, user, harness, |context, gir, queries| {
            crate::mono::close(context, queries, gir).unwrap();
            assert_eq!(instantiate_count(queries), 3);
        });
    }
}

#[test]
fn persisted_instances_reject_foreign_numbering_and_schema() {
    let cache = BuiltinMonoCache::default();
    with_context(
        &cache,
        "fn first() () {}",
        false,
        |context, gir, queries| {
            crate::mono::close(context, queries, gir).unwrap();
            let records = cache.records();
            for corrupt in [
                |record: &mut BuiltinInstance| record.record.schema += 1,
                |record: &mut BuiltinInstance| record.record.definition = u32::MAX,
                |record: &mut BuiltinInstance| {
                    record
                        .record
                        .substitutions
                        .insert("T".into(), Ty::Named(usize::MAX, Vec::new()));
                },
            ] {
                let mut broken = records.clone();
                corrupt(&mut broken[0]);
                assert!(
                    BuiltinMonoCache::from_records(broken, context.module, context.identities)
                        .is_err()
                );
            }
        },
    );
}

#[test]
fn persisted_instances_reject_dangling_calls_types_and_constants() {
    let cache = BuiltinMonoCache::default();
    with_context(
        &cache,
        "fn first() () {}",
        false,
        |context, gir, queries| {
            crate::mono::close(context, queries, gir).unwrap();
            let records = cache.records();
            let caller = records
                .iter()
                .position(|cached| cached.record.symbol == "retained")
                .unwrap();
            for corrupt in [
                |cached: &mut BuiltinInstance| {
                    cached.record.call_targets[0].0 = CallSite::Expression(u32::MAX)
                },
                |cached: &mut BuiltinInstance| cached.record.call_targets[0].1 = [0; 32],
                |cached: &mut BuiltinInstance| cached.record.type_bindings[0].1 = [0; 32],
                |cached: &mut BuiltinInstance| cached.record.const_arguments.push(vec![0]),
                |cached: &mut BuiltinInstance| {
                    cached.record.callees[0].value_arguments.push(vec![0])
                },
                |cached: &mut BuiltinInstance| {
                    let ty = cached.record.types[0].canonical.clone();
                    let key = cached.record.types[0].key;
                    cached.record.metadata_roots.push(ty.clone());
                    cached
                        .record
                        .vtable_roots
                        .push(super::super::instantiate::VtableRootV1 {
                            interface: [0; 32],
                            self_type: ty,
                            dyn_type: key,
                            methods: vec![super::super::instantiate::VtableMethodV1 {
                                instance: [0; 32],
                                receiver_by_ref: false,
                            }],
                        });
                },
            ] {
                let mut broken = records.clone();
                corrupt(&mut broken[caller]);
                assert!(
                    BuiltinMonoCache::from_records(broken, context.module, context.identities)
                        .is_err()
                );
            }
            let cached = &records[caller];
            let mut key = cached.key.clone();
            key.type_arguments.push([0; 32]);
            let entry = WalkEntry {
                key,
                definition: hir::DefId(cached.record.definition),
                kind: cached.record.kind,
                body: context.owner_of[cached.record.definition as usize],
                bindings: [("T".to_owned(), Ty::Named(usize::MAX, Vec::new()))]
                    .into_iter()
                    .collect(),
            };
            let digest = entry.key.digest();
            store(context, digest, &entry, &cached.record, &cached.glue).unwrap();
            assert_eq!(cache.records(), records, "用户类型不能写入共享内建缓存");
        },
    );
}

fn instantiate_count(queries: &QueryEngine) -> usize {
    queries
        .completed_by_kind()
        .get(&QueryKind::InstantiateGir)
        .copied()
        .unwrap_or(0)
}

fn with_context<T>(
    cache: &BuiltinMonoCache,
    user: &str,
    harness: bool,
    test: impl FnOnce(&mut MonoContext<'_>, &crate::gir::GirWorldV1, &QueryEngine) -> T,
) -> T {
    let sources = crate::SourceMap::new(
        [
            (
                "std/hash.gg",
                include_str!("fixtures/runtime_entries_hash.gg"),
            ),
            (RUNTIME, include_str!("fixtures/builtin_instances.gg")),
            ("user.gg", user),
        ]
        .map(|(path, source)| crate::SourceSnapshot::from_str(path, source).unwrap())
        .to_vec(),
    )
    .unwrap();
    let cfg = crate::cfg::CfgContext::target_only(crate::TargetName::X86_64Linux);
    let builtin = [RUNTIME.to_owned(), "std/hash.gg".to_owned()]
        .into_iter()
        .collect();
    let runtime = [RUNTIME.to_owned()].into_iter().collect();
    let modules = crate::parse_modules(&sources, "", &cfg, &builtin).unwrap();
    let names = crate::names::analyze_with_prefix(
        "tests/builtin-mono@1",
        &Default::default(),
        &modules,
        None,
    )
    .unwrap();
    let queries = QueryEngine::new();
    let sema = crate::semantics::check(
        &modules, &names, &sources, &cfg, None, &queries, &runtime, None, None,
    )
    .unwrap();
    let gir = crate::gir::build_world(&sema.hir, &queries, &sources, None).unwrap();
    let mut context = MonoContext::new(
        &sema.model,
        &sema.checked,
        &sema.identities,
        sema.hir.module(),
        &sources,
        cfg.target(),
        harness,
    );
    context.runtime_entries = ENTRIES;
    let mut limits = Limits::new(context.module, context.identities);
    limits.modules = modules.iter().take_while(|module| module.builtin).count();
    limits.definitions = context
        .module
        .definitions
        .iter()
        .take_while(|definition| (definition.module as usize) < limits.modules)
        .count();
    limits.nominal = sema
        .model
        .nominal
        .iter()
        .take_while(|nominal| nominal.definition.module < limits.modules)
        .count();
    context.set_builtin(cache, limits);
    test(&mut context, &gir, &queries)
}
