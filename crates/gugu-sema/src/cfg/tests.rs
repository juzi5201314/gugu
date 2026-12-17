use super::*;

fn module(source: &str) -> Result<crate::ParsedModule, Vec<Diagnostic>> {
    let sources =
        SourceMap::new(vec![SourceSnapshot::from_str("main.gg", source).unwrap()]).unwrap();
    let file = sources.file_id("main.gg").unwrap();
    crate::modules::parse_module(
        sources.snapshot(file).unwrap(),
        &sources,
        file,
        "main".to_owned(),
        &CfgContext::target_only(TargetName::X86_64Linux),
        false,
    )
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
