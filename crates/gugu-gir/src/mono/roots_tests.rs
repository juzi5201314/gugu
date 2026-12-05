use super::*;

const RUNTIME_SOURCE: &str = "std/runtime/entry.gg";
const RUNTIME_ENTRY: &[(&str, &str)] = &[(RUNTIME_SOURCE, "retained")];

#[test]
fn explicit_runtime_entries_isolate_cached_roots_and_reject_invalid_sources() {
    with_context(|context, queries| {
        let mut interner = MonoInterner::default();
        let default_identity = super::super::collect::input_fingerprint(context);
        let (default_roots, _) = collect(context, &mut interner, queries).unwrap();
        assert!(default_roots.keys.is_empty());

        context.runtime_entries = RUNTIME_ENTRY;
        assert_ne!(
            default_identity,
            super::super::collect::input_fingerprint(context),
            "显式入口不得复用默认根的缓存身份"
        );
        let (roots, seeds) = collect(context, &mut interner, queries).unwrap();
        assert_eq!(roots.categories, [RootCategoryV1::Used]);
        assert_eq!(seeds.len(), 1);
        assert_eq!(
            runtime_entry(context, RUNTIME_SOURCE, "retained").unwrap(),
            seeds[0].entry.definition
        );
        context.runtime_entries = &[];
        assert_eq!(
            collect(context, &mut interner, queries).unwrap().0,
            default_roots,
            "显式入口不得污染默认根缓存"
        );

        for (entries, message) in [
            (&[(RUNTIME_SOURCE, "missing")][..], "缺少执行定义"),
            (&[("user.gg", "retained")][..], "不属于 runtime 源"),
        ] {
            context.runtime_entries = entries;
            let errors = collect(context, &mut interner, queries)
                .err()
                .expect("非法入口必须失败");
            assert_eq!(errors.len(), 1);
            assert!(errors[0].message().contains(message));
        }
    });
}

fn with_context(test: impl FnOnce(&mut MonoContext<'_>, &QueryEngine)) {
    let source = include_str!("fixtures/runtime_entries.gg");
    let sources = crate::SourceMap::new(
        [
            (RUNTIME_SOURCE, source),
            ("user.gg", source),
            (
                "std/hash.gg",
                include_str!("fixtures/runtime_entries_hash.gg"),
            ),
        ]
        .map(|(path, source)| crate::SourceSnapshot::from_str(path, source).unwrap())
        .to_vec(),
    )
    .unwrap();
    let cfg = crate::cfg::CfgContext::target_only(crate::TargetName::X86_64Linux);
    let paths = [RUNTIME_SOURCE.to_owned()].into_iter().collect();
    // 内建 Hash trait 的方法签名依赖 std.hash.Hasher；根测试只需它的名义声明。
    let builtin_paths = [RUNTIME_SOURCE.to_owned(), "std/hash.gg".to_owned()]
        .into_iter()
        .collect();
    let modules = crate::parse_modules(&sources, "", &cfg, &builtin_paths).unwrap();
    let names = crate::names::analyze_with_prefix(
        "tests/runtime-roots@1",
        &Default::default(),
        &modules,
        None,
    )
    .unwrap();
    let queries = QueryEngine::new();
    let sema = crate::semantics::check(
        &modules, &names, &sources, &cfg, None, &queries, &paths, None, None,
    )
    .unwrap();
    let mut context = MonoContext::new(
        &sema.model,
        &sema.checked,
        &sema.identities,
        sema.hir.module(),
        &sources,
        cfg.target(),
        false,
    );
    test(&mut context, &queries);
}
