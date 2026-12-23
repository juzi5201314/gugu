use super::Model;
use crate::{Diagnostic, DiagnosticCode, SourceMap, TargetName, source::SourceSnapshot};

#[test]
fn const_parameter_occurrence_index_matches_full_arena_lookup() {
    use super::{ArrayLength, Ty};
    use crate::ast::{ExprId, ExprKind};
    use std::collections::BTreeMap;

    let source = include_str!("fixtures/const_parameter_occurrences.gg");
    let sources =
        SourceMap::new(vec![SourceSnapshot::from_str("main.gg", source).unwrap()]).unwrap();
    let cfg = crate::cfg::CfgContext::target_only(TargetName::X86_64Linux);
    let modules = crate::modules::parse_modules(&sources, "", &cfg, &Default::default()).unwrap();
    let names = crate::names::analyze_with_prefix(
        "tests/const-parameter-occurrences@1",
        &Default::default(),
        &modules,
        None,
    )
    .unwrap();
    let model = Model::new(&modules, &names, &Default::default()).unwrap();
    let arena = &modules[0].arena;
    let constant = Ty::Const(ArrayLength::Known(1));
    let maps = [
        BTreeMap::new(),
        BTreeMap::from([("n".to_owned(), Ty::Param("T".into()))]),
        BTreeMap::from([
            ("n".to_owned(), constant.clone()),
            ("m".to_owned(), Ty::Param("T".into())),
        ]),
        BTreeMap::from([
            ("m".to_owned(), constant.clone()),
            ("n".to_owned(), Ty::Param("T".into())),
        ]),
        BTreeMap::from([
            ("n".to_owned(), constant.clone()),
            ("m".to_owned(), constant.clone()),
        ]),
        BTreeMap::from([("ordinary".to_owned(), constant.clone())]),
        BTreeMap::from([("nonmatching".to_owned(), constant)]),
    ];
    assert!(model.const_path_occurrences[0].get().is_none());
    for (map_index, params) in maps.iter().enumerate() {
        for (index, expr) in arena.exprs.iter().enumerate() {
            let expected = arena.exprs.iter().any(|candidate| {
                expr.span.contains(&candidate.span)
                    && matches!(candidate.kind, ExprKind::Path(path)
                        if matches!(model.path(0, path).as_slice(), [name]
                            if matches!(params.get(*name), Some(Ty::Const(_)))))
            });
            assert_eq!(
                model.has_const_parameter(0, ExprId(index as u32), params),
                expected,
                "map {map_index}, expression {index}"
            );
        }
        assert_eq!(
            model.const_path_occurrences[0].get().is_some(),
            map_index >= 2
        );
    }
}

#[test]
fn const_parameter_occurrence_index_preserves_expansion_and_span_boundaries() {
    use super::const_generics::SinglePathOccurrences;
    use crate::{ExpansionId, SourceFileId, Span, ast::ExprKind};

    let source = include_str!("fixtures/const_parameter_occurrences.gg");
    let sources =
        SourceMap::new(vec![SourceSnapshot::from_str("main.gg", source).unwrap()]).unwrap();
    let cfg = crate::cfg::CfgContext::target_only(TargetName::X86_64Linux);
    let mut modules =
        crate::modules::parse_modules(&sources, "", &cfg, &Default::default()).unwrap();
    let arena = &mut modules[0].arena;
    let paths: Vec<_> = arena
        .exprs
        .iter()
        .enumerate()
        .filter_map(|(index, expr)| {
            let ExprKind::Path(path) = expr.kind else {
                return None;
            };
            let [segment] = arena.paths[path.0 as usize]
                .segments
                .as_slice(&arena.segments)
            else {
                return None;
            };
            Some((index, segment.name))
        })
        .collect();
    let synthetic = |file, expansion, start, end| {
        Span::from_persistent(
            SourceFileId::new(file),
            start,
            end,
            ExpansionId::new(expansion),
        )
    };
    let boundaries = [
        synthetic(1, 1, 10, 20),
        synthetic(1, 1, 10, 20),
        synthetic(1, 2, 10, 20),
        synthetic(2, 1, 10, 20),
        synthetic(1, 1, 20, 20),
        synthetic(1, 1, 19, 30),
        synthetic(1, 1, u32::MAX, u32::MAX),
    ];
    assert!(paths.len() >= boundaries.len());
    // 只向纯位置索引提供合成范围，不把它们送入 Model 或编译器的源码校验。
    for ((id, _), span) in paths.iter().zip(boundaries) {
        arena.exprs[*id].span = span;
    }
    let lookup = SinglePathOccurrences::new(arena);
    for query in [
        synthetic(1, 1, 10, 20),
        synthetic(1, 1, 11, 19),
        synthetic(1, 1, 20, 20),
        synthetic(1, 1, 19, 20),
        synthetic(1, 1, 19, 30),
        synthetic(1, 2, 10, 20),
        synthetic(2, 1, 10, 20),
        synthetic(2, 2, 10, 20),
        synthetic(1, 1, u32::MAX, u32::MAX),
        synthetic(0, 0, 0, u32::MAX),
    ] {
        for (_, symbol) in &paths {
            let expected = paths
                .iter()
                .any(|(id, name)| name == symbol && query.contains(&arena.exprs[*id].span));
            assert_eq!(
                lookup.contains(arena, &query, |name| name == *symbol),
                expected,
                "{query:?}, {symbol:?}"
            );
        }
    }
}

fn diagnostics(source: &str) -> Vec<Diagnostic> {
    let sources =
        SourceMap::new(vec![SourceSnapshot::from_str("main.gg", source).unwrap()]).unwrap();
    let cfg = crate::cfg::CfgContext::target_only(TargetName::X86_64Linux);
    let modules = crate::modules::parse_modules(&sources, "", &cfg, &Default::default()).unwrap();
    let names = crate::names::analyze_with_prefix(
        "tests/diagnostic-spans@1",
        &Default::default(),
        &modules,
        None,
    )
    .unwrap();
    let paths = Default::default();
    let mut model = match Model::new(&modules, &names, &paths) {
        Ok(model) => model,
        Err(errors) => return errors,
    };
    super::super::checker::check(&mut model, &sources, None, cfg.target())
        .err()
        .unwrap_or_default()
}

#[test]
fn nested_projections_still_require_the_intermediate_implementation() {
    let source = include_str!("fixtures/nested_projection_missing.gg");
    let errors = diagnostics(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), DiagnosticCode::InvalidType);
    assert_eq!(errors[0].message(), "bool 不满足 trait Source");
}

#[test]
fn projection_search_preserves_inference_order_and_short_circuiting() {
    use super::{ArrayLength, Ty};
    use crate::semantics::traits::TraitRef;

    let element = Ty::Array(Box::new(Ty::Var(3)), ArrayLength::inferred(5));
    assert!(!element.contains_projection());
    let item = Ty::Projection(
        Box::new(element),
        TraitRef {
            id: 0,
            arguments: vec![Ty::Const(ArrayLength::inferred(7))],
        },
        "Item".into(),
    );
    let ty = Ty::Named(0, vec![Ty::Tuple(vec![item, Ty::Var(11)])]);
    assert!(ty.contains_projection());
    let mut seen = Vec::new();
    assert!(ty.any_inference(&mut |id| {
        seen.push(id);
        id == 7
    }));
    assert_eq!(seen, [3, 5, 7]);
}

#[test]
fn record_fields_use_declaration_slots_for_dense_and_sparse_inputs() {
    let mut fields: Vec<_> = (0..65)
        .map(|i| super::FieldInfo {
            name: format!("part_{i}"),
            ty: super::Ty::int(),
            public: i % 3 != 0,
        })
        .collect();
    // 在错误恢复中若有重名，仍和顺序查找一样取最先声明的位置。
    fields.push(fields[17].clone());
    let record = super::Constructor {
        index: 0,
        name: "Packet".into(),
        fields,
        record: true,
    };
    for count in [1, 32, 33, 66] {
        let lookup = record.field_lookup(count);
        assert!(lookup.find("missing").is_none());
        for index in (0..65).rev() {
            let expected = &record.fields[index];
            let (slot, field) = lookup.find(&expected.name).unwrap();
            assert_eq!(slot, index);
            assert!(std::ptr::eq(field, expected));
        }
    }
}

#[test]
fn type_diagnostics_point_to_the_innermost_invalid_source() {
    let cases = [
        ("泛型实参数量不符", "Cell"),
        ("别名实参数量不符", "Alias[int, bool]"),
        ("类型与 comptime 泛型实参种类不符", "Cell[3]"),
        ("未解析名称 `Missing`", "Missing"),
        ("comptime 泛型实参或数组长度必须非负且在 int 范围内", "-1"),
        ("comptime 泛型参数目前必须声明为 int", "bool"),
        ("`Missing` 不是 trait", "Missing"),
        ("trait 实参数量不符", "Mark"),
        ("关联路径的类型实参数量不符", "Cell::Item"),
        ("类型别名实参数量不符", "Alias[int, bool]::Item"),
        ("关联路径的 trait 实参数量不符", "Mark::Item"),
        ("trait Mark 不满足对象安全条件", "Mark"),
        ("无法推断空数组常量元素类型", "[]"),
        ("常量数组元素类型不一致", "true"),
        ("声明不是值", "Mark"),
    ];
    let lf = include_str!("fixtures/diagnostic_spans.gg").replace("\r\n", "\n");
    let crlf = lf.replace('\n', "\r\n");
    for fixture in [&lf, &crlf] {
        // 分隔符不消费换行，保留每段源码的 LF/CRLF 字节及其诊断偏移。
        let sources: Vec<_> = fixture.split("// ---").collect();
        assert_eq!(sources.len(), cases.len(), "每个 fixture 必须声明期望诊断");
        for (source, (message, selected)) in sources.into_iter().zip(cases) {
            let errors = diagnostics(source);
            let error = errors
                .iter()
                .find(|error| error.message() == message)
                .unwrap_or_else(|| panic!("应产生 `{message}`：{errors:?}"));
            assert_eq!(error.code(), DiagnosticCode::InvalidType);
            let span = error.span().expect("源码错误必须有主范围");
            let start = source.rfind(selected).unwrap();
            assert_eq!(span.start() as usize, start, "{source}\n{errors:?}");
            assert_eq!(
                span.end() as usize,
                start + selected.len(),
                "{source}\n{errors:?}"
            );
        }
    }
}

#[test]
fn enum_discriminants_reject_missing_repr_duplicates_and_overflow() {
    let fixture = include_str!("fixtures/enum_discriminants_invalid.gg");
    let expected = [
        "显式枚举判别值需要整数 repr",
        "显式枚举判别值需要整数 repr",
        "枚举判别值不能重复",
        "枚举判别值超出整数 repr 范围",
        "枚举判别值超出整数 repr 范围",
        "枚举判别值超出整数 repr 范围",
        "枚举判别值超出整数 repr 范围",
        "枚举判别值超出整数 repr 范围",
        "整数",
        "枚举判别值必须是合法 int 值",
        "隐式枚举判别值溢出",
    ];
    let cases: Vec<_> = fixture.split("// ---").collect();
    assert_eq!(cases.len(), expected.len());
    for (source, message) in cases.into_iter().zip(expected) {
        let errors = diagnostics(source);
        assert!(
            errors.iter().any(|error| error.message().contains(message)),
            "{source}\n{errors:?}"
        );
        assert!(errors.iter().all(|error| error.span().is_some()));
    }
}
