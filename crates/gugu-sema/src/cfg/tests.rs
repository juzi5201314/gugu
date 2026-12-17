use super::*;

fn module(source: &str) -> Result<crate::ParsedModule, Vec<Diagnostic>> {
    configured_module(source, &CfgContext::target_only(TargetName::X86_64Linux))
}

fn configured_module(
    source: &str,
    context: &CfgContext,
) -> Result<crate::ParsedModule, Vec<Diagnostic>> {
    let sources =
        SourceMap::new(vec![SourceSnapshot::from_str("main.gg", source).unwrap()]).unwrap();
    let file = sources.file_id("main.gg").unwrap();
    crate::modules::parse_module(
        sources.snapshot(file).unwrap(),
        &sources,
        file,
        "main".to_owned(),
        context,
        false,
    )
}

#[test]
fn only_disabled_optional_tails_are_detached() {
    let source = "fn f() { #[cfg(false)] missing() }\nfn g() int { #[cfg(true)] 42 }";
    let parsed = module(source).unwrap();
    let bodies = parsed.arena.fns.iter().map(|f| {
        let FnBody::Block(id) = f.body else {
            panic!("预期函数块")
        };
        let ExprKind::Block { tail, .. } = parsed.arena.exprs[id.0 as usize].kind else {
            panic!("预期块表达式")
        };
        tail.is_some()
    });
    assert_eq!(bodies.collect::<Vec<_>>(), [false, true]);
}

#[test]
fn nested_predicates_compare_decoded_feature_and_custom_values() {
    let context = CfgContext::new(
        TargetName::X86_64Linux,
        ["json".to_owned()],
        ["json".to_owned()],
        false,
        false,
        BTreeMap::from([("message".to_owned(), Some("茶\n\t\r\0\\\"'🍊".to_owned()))]),
    );
    let source = r#"#![cfg(all(
        os = "lin\u{75}x",
        any(arch = "aarch64", arch = "x86_64"),
        feature = "j\u{73}on",
        message = "茶\n\t\r\0\\\"\'\u{1f34a}",
        not(any(test, bench)),
    ))]
    fn present() {}"#;
    let parsed = configured_module(source, &context).unwrap();
    assert!(parsed.configured.module_active());
    let changed = source.replace("茶", "水");
    assert!(
        !configured_module(&changed, &context)
            .unwrap()
            .configured
            .module_active()
    );
}

#[test]
fn decisive_group_values_still_check_later_operands() {
    for group in [
        "all(false, missing)",
        "any(true, missing)",
        "not(any(true, missing))",
    ] {
        let source = format!("#[cfg({group})] fn f() {{}}");
        let diagnostics = module(&source).unwrap_err();
        assert_eq!(diagnostics.len(), 1);
        let span = diagnostics[0].span().unwrap();
        assert_eq!(diagnostics[0].code(), DiagnosticCode::CfgInvalidPredicate);
        assert_eq!(
            &source[span.start() as usize..span.end() as usize],
            "missing"
        );
    }
}

#[test]
fn trailing_commas_preserve_active_items_and_group_arity() {
    let parsed = module(
        r#"#![cfg(os = "linux",)]
#[cfg(true,)]
fn yes() {}
#[cfg(true, false,)]
fn no() {}
#[cfg(
    all(true, not(false,),),
    any(false, true,), // 末尾注释
)]
fn nested() {}
"#,
    )
    .unwrap();
    assert!(parsed.configured.module_active());
    let active: Vec<_> = parsed
        .file
        .items
        .as_slice(&parsed.arena.item_ids)
        .iter()
        .map(|&item| parsed.configured.item_active(item))
        .collect();
    assert_eq!(active, [true, false, true]);
    let inactive = module("#![cfg(false,)]\nfn hidden() {}").unwrap();
    assert!(!inactive.configured.module_active());
}

#[test]
fn trailing_commas_do_not_hide_missing_or_invalid_predicates() {
    for (predicate, code, marked) in [
        ("true,,", DiagnosticCode::LexInvalidAttributeArg, ","),
        (",", DiagnosticCode::LexInvalidAttributeArg, ","),
        ("any(),", DiagnosticCode::LexInvalidAttributeArg, "("),
        (
            "false, unknown,",
            DiagnosticCode::CfgInvalidPredicate,
            "unknown",
        ),
        (
            "not(true, false,),",
            DiagnosticCode::CfgInvalidPredicate,
            "not",
        ),
    ] {
        let source = format!("#[cfg({predicate})] fn f() {{}}");
        let diagnostics = module(&source).unwrap_err();
        assert_eq!(diagnostics.len(), 1, "{source}");
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic.code(), code, "{source}");
        let span = diagnostic.span().unwrap();
        assert_eq!(
            &source[span.start() as usize..span.end() as usize],
            marked,
            "{source}"
        );
    }
}
