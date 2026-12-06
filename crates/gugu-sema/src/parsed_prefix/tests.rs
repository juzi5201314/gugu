use super::*;
use crate::cfg::{CfgContext, CfgRoots};
use crate::parse::{FragmentAst, FragmentKind};
use crate::target::TargetName;
use std::collections::BTreeSet;

fn fixture() -> (Vec<ParsedModule>, SourceMap, ExpansionInputs) {
    let mut sources = SourceMap::new(vec![
        SourceSnapshot::from_str("std/example.gg", include_str!("fixtures/example.gg")).unwrap(),
    ])
    .unwrap();
    let cfg = CfgContext::target_only(TargetName::X86_64Linux);
    let paths = BTreeSet::from(["std/example.gg".to_owned()]);
    let mut modules = crate::modules::parse_modules(&sources, "", &cfg, &paths).unwrap();
    let call = modules[0].arena.items[0].span.clone();
    append_fragment(
        &mut modules[0],
        &mut sources,
        &cfg,
        &call,
        "std/example.gg::macro0",
        include_str!("fixtures/generated.gg"),
    );
    let call = modules[0].arena.items.last().unwrap().span.clone();
    append_fragment(
        &mut modules[0],
        &mut sources,
        &cfg,
        &call,
        "std/example.gg::macro0::macro1",
        include_str!("fixtures/nested.gg"),
    );
    let inputs = ExpansionInputs {
        budget: vec![1, 2, 3],
        macros: sources.snapshots()[1..]
            .iter()
            .map(|source| (source.logical_path().to_owned(), source.content_hash()))
            .collect(),
    };
    (modules, sources, inputs)
}

fn append_fragment(
    module: &mut ParsedModule,
    sources: &mut SourceMap,
    cfg: &CfgContext,
    call: &Span,
    path: &str,
    text: &str,
) {
    let file = sources
        .push_snapshot(SourceSnapshot::from_str(path, text).unwrap())
        .unwrap();
    let expansion = sources
        .register_expansion(ExpansionInput {
            parent: call.expansion(),
            macro_call: call.clone(),
            macro_definition: call.clone(),
            generated_source: file,
            fragment_kind: SourceSlot::Item,
            round: 1,
            fragment_order: 0,
        })
        .unwrap();
    let before = module.arena.lens();
    let (fragment, arena, errors) = crate::parse::parse_fragment(
        text,
        sources,
        file,
        expansion,
        FragmentKind::Items,
        std::mem::take(&mut module.arena),
        &mut module.tokens,
    );
    assert!(errors.is_empty());
    module.arena = arena;
    let FragmentAst::Items {
        items,
        inner_attributes,
    } = fragment
    else {
        panic!("声明片段")
    };
    let configured = crate::cfg::configure_fragment(
        sources.snapshot(file).unwrap(),
        sources,
        file,
        &module.arena,
        &module.tokens,
        cfg,
        expansion,
        CfgRoots::Items {
            inner_attributes,
            items: &items,
        },
    )
    .unwrap();
    module.configured.merge_fragment(&configured, before);
    let mut roots = module.file.items.as_slice(&module.arena.item_ids).to_vec();
    roots.extend(items);
    module.file.items =
        crate::ast::AstRange::from_indices(module.arena.item_ids.len(), roots.len());
    module.arena.item_ids.extend(roots);
}

fn install_sources(original: &SourceMap, marker: &str) -> SourceMap {
    let mut sources =
        SourceMap::new(vec![SourceSnapshot::from_str("main.gg", marker).unwrap()]).unwrap();
    sources.take_unexpanded_snapshots();
    sources
        .push_snapshot(original.snapshots()[0].clone())
        .unwrap();
    sources
}

fn assert_restored_span(span: &Span, sources: &SourceMap) {
    assert_eq!(
        *span,
        sources
            .span(
                span.file(),
                span.start() as usize,
                span.end() as usize,
                span.expansion(),
            )
            .unwrap()
    );
}

#[test]
fn parsed_prefix_round_trips_nested_expansions_and_rebinds_each_session() {
    let (modules, sources, inputs) = fixture();
    let encoded = record(&modules, &sources, &inputs).unwrap();
    let decoded = DecodedParsedPrefix::decode(&encoded, &["std.example".to_owned()]).unwrap();
    let persisted = &decoded.encoded.modules[0].arena.items[0].span;
    assert!(persisted.path().as_os_str().is_empty());
    assert_eq!((persisted.line(), persisted.column()), (0, 0));
    assert!(
        decoded.encoded.expansions[0]
            .call
            .path()
            .as_os_str()
            .is_empty()
    );
    for marker in [
        include_str!("fixtures/main.gg"),
        include_str!("fixtures/other.gg"),
    ] {
        let mut installed_sources = install_sources(&sources, marker);
        assert_ne!(installed_sources.table(), sources.table());
        let (installed, restored) = decoded.install(&mut installed_sources).unwrap();
        assert_eq!(
            record(&installed, &installed_sources, &restored).unwrap(),
            encoded
        );
        assert_eq!(restored.budget, inputs.budget);
        assert_eq!(restored.macros, inputs.macros);
        assert_eq!(
            installed_sources.expansions()[1].parent(),
            ExpansionId::new(1)
        );
        assert_restored_span(&installed[0].file.eof_span, &installed_sources);
        for item in &installed[0].arena.items {
            assert_restored_span(&item.span, &installed_sources);
            if let Some(span) = &item.name_span {
                assert_restored_span(span, &installed_sources);
            }
        }
        for expression in &installed[0].arena.exprs {
            assert_restored_span(&expression.span, &installed_sources);
        }
        for expansion in installed_sources.expansions() {
            assert_restored_span(expansion.macro_call(), &installed_sources);
            assert_restored_span(expansion.macro_definition(), &installed_sources);
        }
        let mut intern = installed[0].tokens.intern.clone();
        let symbol = intern.lookup_str("generated").unwrap();
        assert_eq!(intern.intern_str("generated"), symbol);
    }
}

#[test]
fn parsed_prefix_preserves_trailing_trivia_in_original_and_generated_segments() {
    let (mut modules, mut sources, mut inputs) = fixture();
    let cfg = CfgContext::target_only(TargetName::X86_64Linux);
    let call = modules[0].arena.items.last().unwrap().span.clone();
    append_fragment(
        &mut modules[0],
        &mut sources,
        &cfg,
        &call,
        "std/example.gg::tail",
        include_str!("fixtures/tail.gg"),
    );
    let tail = sources.snapshots().last().unwrap();
    inputs
        .macros
        .insert(tail.logical_path().to_owned(), tail.content_hash());
    let tokens = &modules[0].tokens;
    let eof: Vec<_> = tokens
        .tokens
        .iter()
        .filter(|token| token.kind == TokenKind::Eof)
        .collect();
    assert_eq!(eof.len(), 4);
    assert!(eof.iter().all(|token| token.trivia_len > 0));
    assert!(
        tokens
            .leading_trivia(eof[3])
            .iter()
            .any(|trivia| trivia.kind == crate::token::TriviaKind::LineComment)
    );
    let encoded = record(&modules, &sources, &inputs).unwrap();
    let decoded = DecodedParsedPrefix::decode(&encoded, &["std.example".to_owned()]).unwrap();
    let mut installed = install_sources(&sources, include_str!("fixtures/main.gg"));
    decoded.install(&mut installed).unwrap();

    let mut broken: EncodedParsedPrefix = canonical::from_slice(&encoded).unwrap();
    let eof = broken.modules[0].tokens.tokens.last_mut().unwrap();
    eof.trivia_start += eof.trivia_len;
    eof.trivia_len = 0;
    let broken = canonical::to_vec(&broken).unwrap();
    assert!(
        DecodedParsedPrefix::decode(&broken, &["std.example".to_owned()])
            .unwrap()
            .install(&mut install_sources(
                &sources,
                include_str!("fixtures/main.gg"),
            ))
            .is_err()
    );
}

#[test]
fn parsed_prefix_rejects_changed_source_order_and_invalid_references() {
    let (modules, sources, inputs) = fixture();
    let encoded = record(&modules, &sources, &inputs).unwrap();
    assert!(DecodedParsedPrefix::decode(&encoded, &["std.other".to_owned()]).is_err());
    let decoded = DecodedParsedPrefix::decode(&encoded, &["std.example".to_owned()]).unwrap();
    let mut changed = SourceMap::new(vec![
        SourceSnapshot::from_str("std/example.gg", include_str!("fixtures/changed.gg")).unwrap(),
    ])
    .unwrap();
    assert!(decoded.install(&mut changed).is_err());
    for corrupt in 0..7 {
        let mut payload: EncodedParsedPrefix = canonical::from_slice(&encoded).unwrap();
        match corrupt {
            0 => payload.modules[0].file.items.len = u32::MAX,
            1 => payload.modules[0].tokens.tokens[0].end = u32::MAX,
            2 => payload.modules[0].arena.items[0].id.local = u32::MAX,
            3 => payload.expansions[0].generated = SourceFileId::new(100),
            4 => payload.modules[0]
                .derived_impls
                .push((ItemId(0), ItemId(0))),
            index => {
                payload.modules[0].arena.items[0].span = Span::from_persistent(
                    SourceFileId::new(0),
                    0,
                    if index == 5 { u32::MAX } else { 0 },
                    if index == 6 {
                        ExpansionId::new(100)
                    } else {
                        ExpansionId::ROOT
                    },
                );
            }
        }
        let payload = canonical::to_vec(&payload).unwrap();
        assert!(
            DecodedParsedPrefix::decode(&payload, &["std.example".to_owned()])
                .and_then(|decoded| {
                    decoded.install(&mut install_sources(
                        &sources,
                        include_str!("fixtures/main.gg"),
                    ))
                })
                .is_err()
        );
    }
}

#[test]
fn parsed_prefix_rejects_cycles_and_empty_path_or_attribute_bodies() {
    use crate::ast::{AstRange, AttrKind, ExprId, ExprKind, TyId, TyKind};
    let (modules, sources, inputs) = fixture();
    let encoded = record(&modules, &sources, &inputs).unwrap();
    for corrupt in 0..5 {
        let mut payload: EncodedParsedPrefix = canonical::from_slice(&encoded).unwrap();
        let arena = &mut payload.modules[0].arena;
        match corrupt {
            0 => arena.tys[0].kind = TyKind::Ref(TyId(0)),
            1 => {
                arena.tys[0].kind = TyKind::Array {
                    elem: TyId(1),
                    len: ExprId(0),
                };
                arena.exprs[0].kind = ExprKind::TypeCallee(TyId(0));
            }
            2 => {
                let list = AstRange::from_indices(arena.expr_ids.len(), 1);
                arena.expr_ids.push(ExprId(0));
                arena.exprs[0].kind = ExprKind::Tuple(list);
            }
            3 => arena.paths[0].segments.len = 0,
            _ => {
                let AttrKind::Outer {
                    token_open,
                    token_close,
                } = &mut arena.attrs[0].kind
                else {
                    panic!("样例包含 cfg 属性");
                };
                *token_close = *token_open + 1;
            }
        }
        let payload = canonical::to_vec(&payload).unwrap();
        assert!(
            DecodedParsedPrefix::decode(&payload, &["std.example".to_owned()]).is_err(),
            "必须在解码时拒绝损坏情况 {corrupt}"
        );
    }
}
