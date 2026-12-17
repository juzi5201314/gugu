//! 测试/bench harness：扫描 `#[test]`/`#[bench]` 项、校验签名与身份、收集 doctest、
//! 生成 `__gugu_harness` 入口模块并把入口改写到生成的 `fn main`。

use std::collections::{BTreeMap, BTreeSet};

use gugu_base::{
    diagnostics::{Diagnostic, DiagnosticCode},
    source::{
        ExpansionId, ExpansionInput, SourceFileId, SourceMap, SourceSlot, SourceSnapshot, Span,
        target_owns_module,
    },
};
use gugu_sema::{
    ParsedModule,
    ast::{
        AstRange, AttrKind, Attribute, FnDecl, Item, ItemKind, StructBody, TyId, TyKind,
        UseTreeKind, VariantKind, Visibility,
    },
    cfg::CfgContext,
    docs::{CodeFence, active_fields, active_use_items, active_variants, attribute_doc_line},
    modules::{parse_module, parse_module_in_expansion},
    token::TokenKind,
};

/// 生成的 runner 模块逻辑文件名（模块路径即去掉扩展名）。
const MANIFEST_PATH: &str = "__gugu_harness.gg";

const FLAG_IGNORE: u64 = 1;
const FLAG_SHOULD_PANIC: u64 = 2;
const FLAG_EXPECT: u64 = 4;
const FLAG_ANCHOR: u64 = 8;

struct Case {
    module: String,
    name: String,
    identity: String,
    origin: Span,
    flags: u64,
    expected_literal: Option<String>,
    returns_result: bool,
}

struct Doctest {
    module: usize,
    /// 1-based 围栏起始行。
    line: u32,
    index: u32,
    code: String,
    /// 围栏起始 ` ``` ` 文档行 span；诊断重锚定的调用点。
    fence: Span,
}

/// 收集标记项与 doctest，生成 manifest 与 doctest 模块；返回入口应指向的文件 ID。
///
/// 仅在 `cfg.harness()` 域生成入口；自定义 main 的 test/bench 不收集用例。
pub fn apply(
    modules: &mut Vec<ParsedModule>,
    source_map: &mut SourceMap,
    cfg: &CfgContext,
    entry: &str,
) -> Result<Option<SourceFileId>, Vec<Diagnostic>> {
    if !cfg.harness() {
        return Ok(None);
    }
    let mut cases = Vec::new();
    let mut benches = Vec::new();
    let mut doctests = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, module) in modules.iter_mut().enumerate() {
        if !module.configured.module_active()
            || module.builtin
            || module
                .package
                .as_ref()
                .is_some_and(|package| !package.namespace.is_empty())
        {
            continue;
        }
        let Some(source) = source_map.snapshot(module.file.source) else {
            continue;
        };
        if cfg.isolated_harness() && !target_owns_module(entry, source.logical_path()) {
            continue;
        }
        collect_module(
            module,
            index,
            source_map,
            &mut cases,
            &mut benches,
            &mut doctests,
            &mut diagnostics,
        );
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    // bench 域的 #[test] 项会被裁除，不能让 manifest 引用它们。
    if cfg.test() {
        for (index, doctest) in doctests.iter().enumerate() {
            let (module, case) =
                build_doctest(&modules[doctest.module], source_map, cfg, doctest, index)?;
            cases.push(case);
            modules.push(module);
        }
    }
    // 收集顺序确定：按身份排序后生成表。
    cases.sort_by(|left, right| left.identity.cmp(&right.identity));
    benches.sort_by(|left, right| left.identity.cmp(&right.identity));
    let manifest = manifest_source(&cases, &benches, cfg.test(), source_map);
    let module = push_generated(source_map, MANIFEST_PATH, &manifest, cfg)?;
    let entry = module.file.source;
    modules.push(module);
    Ok(Some(entry))
}

/// doctest 模块按展开注册：span 携带展开记录，诊断经 `reanchor_errors`
/// 回锚到文档围栏所在行，附注给出展开链。
fn push_doctest(
    source_map: &mut SourceMap,
    path: &str,
    source: &str,
    cfg: &CfgContext,
    doctest: &Doctest,
) -> Result<ParsedModule, Vec<Diagnostic>> {
    let snapshot = SourceSnapshot::from_str(path, source).map_err(|error| {
        vec![Diagnostic::error(
            DiagnosticCode::InvalidDeclaration,
            format!("harness 生成模块 `{path}` 无效：{error}"),
            None,
        )]
    })?;
    let file = source_map.push_snapshot(snapshot).map_err(|error| {
        vec![Diagnostic::error(
            DiagnosticCode::InvalidDeclaration,
            format!("harness 生成模块 `{path}` 登记失败：{error}"),
            None,
        )]
    })?;
    let expansion = source_map
        .register_expansion(ExpansionInput {
            parent: doctest.fence.expansion(),
            macro_call: doctest.fence.clone(),
            macro_definition: doctest.fence.clone(),
            generated_source: file,
            fragment_kind: SourceSlot::Item,
            round: 0,
            fragment_order: doctest.index,
        })
        .map_err(|error| {
            vec![Diagnostic::error(
                DiagnosticCode::InvalidDeclaration,
                format!("harness 生成模块 `{path}` 展开登记失败：{error}"),
                Some(doctest.fence.clone()),
            )]
        })?;
    parse_module_in_expansion(
        source_map.snapshot(file).expect("生成模块快照已登记"),
        source_map,
        file,
        expansion,
        path.strip_suffix(".gg").unwrap_or(path).to_owned(),
        cfg,
        false,
    )
}

fn push_generated(
    source_map: &mut SourceMap,
    path: &str,
    source: &str,
    cfg: &CfgContext,
) -> Result<ParsedModule, Vec<Diagnostic>> {
    let snapshot = SourceSnapshot::from_str(path, source).map_err(|error| {
        vec![Diagnostic::error(
            DiagnosticCode::InvalidDeclaration,
            format!("harness 生成模块 `{path}` 无效：{error}"),
            None,
        )]
    })?;
    let file = source_map.push_snapshot(snapshot).map_err(|error| {
        vec![Diagnostic::error(
            DiagnosticCode::InvalidDeclaration,
            format!("harness 生成模块 `{path}` 登记失败：{error}"),
            None,
        )]
    })?;
    parse_module(
        source_map.snapshot(file).expect("生成模块快照已登记"),
        source_map,
        file,
        path.strip_suffix(".gg").unwrap_or(path).to_owned(),
        cfg,
        false,
    )
}

/// 扫描一个模块：标记项收集+校验+提权，doc 围栏收集。
fn collect_module(
    module: &mut ParsedModule,
    module_index: usize,
    sources: &SourceMap,
    cases: &mut Vec<Case>,
    benches: &mut Vec<Case>,
    doctests: &mut Vec<Doctest>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let items = module.file.items.as_slice(&module.arena.item_ids).to_vec();
    let mut identities = BTreeMap::new();
    let mut doc_index = 0_u32;
    collect_doctests(
        module,
        module_index,
        sources,
        module.file.inner_attributes,
        &mut doc_index,
        doctests,
    );
    for item_id in items {
        if !module.configured.item_active(item_id) {
            continue;
        }
        let item = &module.arena.items[item_id.0 as usize];
        visit_item_docs(module, item, |attributes| {
            collect_doctests(
                module,
                module_index,
                sources,
                attributes,
                &mut doc_index,
                doctests,
            );
        });
        let marks = marks(module, sources, item.attributes);
        if marks.test.is_none() && marks.bench.is_none() {
            continue;
        }
        let item = &mut module.arena.items[item_id.0 as usize];
        item.visibility = Visibility::Pub;
        let ItemKind::Function(function) = item.kind else {
            diagnostics.push(Diagnostic::error(
                DiagnosticCode::InvalidDeclaration,
                "#[test]/#[bench] 只能标在函数项上",
                Some(item.span.clone()),
            ));
            continue;
        };
        let origin = item.name_span.as_ref().unwrap_or(&item.span).clone();
        let declaration = &module.arena.fns[function.0 as usize];
        let name = declaration
            .name
            .map(|symbol| module.tokens.intern.get_str(symbol).to_owned())
            .unwrap_or_default();
        let identity = format!("{}.{}", module.path, name);
        if identities.insert(identity.clone(), ()).is_some() {
            diagnostics.push(Diagnostic::error(
                DiagnosticCode::InvalidDeclaration,
                format!("重复的测试/benchmark 身份 `{identity}`"),
                Some(item.span.clone()),
            ));
            continue;
        }
        if marks.test.is_some() && marks.bench.is_some() {
            diagnostics.push(invalid("#[test] 与 #[bench] 不能同标一项", &item.span));
            continue;
        }
        if marks.test.is_some()
            && let Some((flags, expected_literal, returns_result)) =
                validate_test(module, declaration, &marks, &name, diagnostics)
        {
            cases.push(Case {
                module: module.path.clone(),
                name: name.clone(),
                identity: identity.clone(),
                origin: origin.clone(),
                flags,
                expected_literal,
                returns_result,
            });
        }
        if marks.bench.is_some()
            && validate_bench(module, declaration, &marks, diagnostics).is_some()
        {
            benches.push(Case {
                module: module.path.clone(),
                name,
                identity,
                origin,
                flags: 0,
                expected_literal: None,
                returns_result: false,
            });
        }
    }
}

#[derive(Default)]
struct Marks {
    test: Option<usize>,
    bench: Option<usize>,
    ignore: bool,
    should_panic: Option<Option<String>>,
    naked: bool,
}

/// 读 item 上的 harness 相关属性名；`should_panic` 带 eq 载荷。
fn marks(module: &ParsedModule, sources: &SourceMap, attributes: AstRange<Attribute>) -> Marks {
    let mut marks = Marks::default();
    for attribute in attributes.as_slice(&module.arena.attrs) {
        let (open, close) = match attribute.kind {
            AttrKind::Outer {
                token_open,
                token_close,
            }
            | AttrKind::Inner {
                token_open,
                token_close,
            } => (token_open as usize + 1, token_close as usize),
            AttrKind::Doc { .. } | AttrKind::InnerDoc { .. } => continue,
        };
        let source = sources
            .snapshot(attribute.span.file())
            .expect("测试属性源码快照")
            .content();
        let body = &module.tokens.tokens[open..close];
        let Some(first) = body.first() else { continue };
        let name = first.text(source);
        match name {
            "test" => marks.test = Some(open),
            "bench" => marks.bench = Some(open),
            "ignore" => marks.ignore = true,
            "naked" => marks.naked = true,
            "should_panic" => {
                // 属性校验已限定 eq 载荷为一个字符串记号。连同引号保留原拼写，
                // 在生成的期望表中按普通字符串解码一次，避免对反斜杠二次转义。
                let literal = body
                    .iter()
                    .find(|token| token.kind == TokenKind::String)
                    .map(|token| token.text(source).to_owned());
                marks.should_panic = Some(literal);
            }
            _ => {}
        }
    }
    marks
}

/// `#[test]` 签名校验：无参、无泛型、非 unsafe/naked/extern，返回 `()` 或 `Result[_, E]`。
/// 返回（flags, expected_literal, returns_result）。
fn validate_test(
    module: &ParsedModule,
    declaration: &FnDecl,
    marks: &Marks,
    name: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(u64, Option<String>, bool)> {
    if name.is_empty() {
        diagnostics.push(invalid("测试函数必须有名字", &declaration.span));
        return None;
    }
    if declaration.generics.len != 0
        || declaration.unsafety
        || declaration.extern_abi.is_some()
        || declaration.extern_import
        || marks.naked
    {
        diagnostics.push(invalid(
            "#[test] 函数不能是泛型、unsafe、extern 或 naked",
            &declaration.span,
        ));
        return None;
    }
    if active_params(module, declaration) != 0 {
        diagnostics.push(invalid("#[test] 函数必须无参数", &declaration.span));
        return None;
    }
    let returns_result = match declaration.return_ty {
        None => false,
        Some(ty) => {
            let ty = &module.arena.tys[ty.0 as usize];
            match &ty.kind {
                TyKind::Tuple(range) if range.len == 0 => false,
                TyKind::Path(path) => {
                    let last = module.arena.paths[path.0 as usize]
                        .segments
                        .as_slice(&module.arena.segments)
                        .last()
                        .map(|segment| module.tokens.intern.get_str(segment.name));
                    if last == Some("Result") {
                        true
                    } else {
                        diagnostics.push(invalid("#[test] 只能返回 () 或 Result[(), E]", &ty.span));
                        return None;
                    }
                }
                _ => {
                    diagnostics.push(invalid("#[test] 只能返回 () 或 Result[(), E]", &ty.span));
                    return None;
                }
            }
        }
    };
    let mut flags = 0_u64;
    if marks.ignore {
        flags |= FLAG_IGNORE;
    }
    let mut expected_literal = None;
    if let Some(eq) = &marks.should_panic {
        flags |= FLAG_SHOULD_PANIC;
        if let Some(eq) = eq {
            flags |= FLAG_EXPECT;
            expected_literal = Some(eq.clone());
        }
    }
    Some((flags, expected_literal, returns_result))
}

/// `#[bench]` 签名校验：恰好 `fn name(b: &std.test.Bencher)`，无 test/should_panic/ignore。
fn validate_bench(
    module: &ParsedModule,
    declaration: &FnDecl,
    marks: &Marks,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<()> {
    if declaration.generics.len != 0
        || declaration.unsafety
        || declaration.extern_abi.is_some()
        || declaration.extern_import
        || marks.naked
    {
        diagnostics.push(invalid(
            "#[bench] 函数不能是泛型、unsafe、extern 或 naked",
            &declaration.span,
        ));
        return None;
    }
    if marks.test.is_some() || marks.ignore || marks.should_panic.is_some() {
        diagnostics.push(invalid(
            "#[bench] 不能与 test/should_panic/ignore 同标",
            &declaration.span,
        ));
        return None;
    }
    if matches!(declaration.return_ty, Some(ty) if !unit_ty(module, ty)) {
        diagnostics.push(invalid("#[bench] 函数不能带返回值", &declaration.span));
        return None;
    }
    let params = active_params(module, declaration);
    if params != 1 {
        diagnostics.push(invalid(
            "#[bench] 签名必须是 fn name(b: &std.test.Bencher)",
            &declaration.span,
        ));
        return None;
    }
    let bencher = declaration
        .params
        .as_slice(&module.arena.params)
        .iter()
        .filter(|param| param.ty.is_some())
        .any(
            |param| match module.arena.tys[param.ty.unwrap().0 as usize].kind {
                TyKind::Ref(inner) => match &module.arena.tys[inner.0 as usize].kind {
                    TyKind::Path(path) => module.arena.paths[path.0 as usize]
                        .segments
                        .as_slice(&module.arena.segments)
                        .last()
                        .is_some_and(|segment| {
                            module.tokens.intern.get_str(segment.name) == "Bencher"
                        }),
                    _ => false,
                },
                _ => false,
            },
        );
    if !bencher {
        diagnostics.push(invalid(
            "#[bench] 签名必须是 fn name(b: &std.test.Bencher)",
            &declaration.span,
        ));
        return None;
    }
    Some(())
}

fn unit_ty(module: &ParsedModule, ty: TyId) -> bool {
    matches!(
        module.arena.tys[ty.0 as usize].kind,
        TyKind::Tuple(range) if range.len == 0
    )
}

fn active_params(module: &ParsedModule, declaration: &FnDecl) -> usize {
    (0..declaration.params.len as usize)
        .filter(|index| {
            module
                .configured
                .param_active(declaration.params.start as usize + index)
        })
        .count()
}

fn invalid(message: &str, span: &Span) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::InvalidDeclaration,
        message.to_owned(),
        Some(span.clone()),
    )
}

/// 成员与所属项共用文件内序号，先访问声明本身，再按源码顺序访问启用的成员。
fn visit_item_docs(module: &ParsedModule, item: &Item, mut visit: impl FnMut(AstRange<Attribute>)) {
    visit(item.attributes);
    match &item.kind {
        ItemKind::Use(UseTreeKind::Brace { items, .. }) => {
            for member in active_use_items(module, *items) {
                visit(member.attributes);
            }
        }
        ItemKind::Struct {
            body: StructBody::Newtype(field),
            ..
        } => visit(field.attributes),
        ItemKind::Struct {
            body: StructBody::Record(fields),
            ..
        }
        | ItemKind::Union { fields, .. } => {
            for field in active_fields(module, *fields) {
                visit(field.attributes);
            }
        }
        ItemKind::Enum { variants, .. } => {
            for variant in active_variants(module, *variants) {
                visit(variant.attributes);
                if let VariantKind::Tuple(fields) | VariantKind::Struct(fields) = variant.kind {
                    for field in active_fields(module, fields) {
                        visit(field.attributes);
                    }
                }
            }
        }
        ItemKind::Trait { items, .. }
        | ItemKind::Impl { items, .. }
        | ItemKind::ExternBlock { items, .. } => {
            for &member in items.as_slice(&module.arena.item_ids) {
                if module.configured.item_active(member) {
                    visit(module.arena.items[member.0 as usize].attributes);
                }
            }
        }
        _ => {}
    }
}

/// 同步消费每个围栏的全部行。非 Gugu 块的内部标记和闭栏都不能变成新测试。
fn collect_doctests(
    module: &ParsedModule,
    module_index: usize,
    sources: &SourceMap,
    attributes: AstRange<Attribute>,
    doc_index: &mut u32,
    doctests: &mut Vec<Doctest>,
) {
    let mut lines = attributes
        .as_slice(&module.arena.attrs)
        .iter()
        .filter_map(|attr| Some((attribute_doc_line(sources, attr)?, &attr.span)));
    while let Some((line, span)) = lines.next() {
        let Some((fence, info)) = CodeFence::open(line) else {
            continue;
        };
        let runnable = matches!(info, "" | "gugu");
        let mut code = String::new();
        for (body, _) in lines.by_ref() {
            if fence.closes(body) {
                break;
            }
            if runnable {
                code.push_str(body);
                code.push('\n');
            }
        }
        if runnable {
            doctests.push(Doctest {
                module: module_index,
                line: span.line(),
                index: *doc_index,
                code,
                fence: span.clone(),
            });
            *doc_index += 1;
        }
    }
}

/// 仅在可能有入口时按普通模块预解析；注释、字面量和同名前缀不能改变包装方式。
fn doctest_program(code: &str, cfg: &CfgContext) -> Option<ParsedModule> {
    if !code.contains("fn") || !code.contains("main") {
        return None;
    }
    let snapshot = SourceSnapshot::from_str("doctest.gg", code).ok()?;
    let sources = SourceMap::new(vec![snapshot]).expect("单个文档片段的路径唯一");
    let file = sources.file_id("doctest.gg").expect("文档片段已登记");
    let parsed = parse_module(
        sources.snapshot(file).expect("文档片段已登记"),
        &sources,
        file,
        "doctest".to_owned(),
        cfg,
        false,
    )
    .ok()?;
    crate::active_main(&parsed)?;
    Some(parsed)
}

/// 独立程序直接从生成模块导入 main，保留程序内对它的引用。复用普通测试的
/// 签名校验和 Result 适配器，错误仍经该模块的展开记录锚定到围栏。
fn build_doctest(
    owner: &ParsedModule,
    source_map: &mut SourceMap,
    cfg: &CfgContext,
    doctest: &Doctest,
    index: usize,
) -> Result<(ParsedModule, Case), Vec<Diagnostic>> {
    let path = format!("__gugu_doctest_{index}");
    let source = doctest_source(owner, doctest, cfg);
    let mut module = push_doctest(source_map, &path, &source, cfg, doctest)?;
    let (name, returns_result) = if let Some((item, function)) = crate::active_main(&module) {
        let attributes = module.arena.items[item.0 as usize].attributes;
        let mut diagnostics = Vec::new();
        let Some((_, _, result)) = validate_test(
            &module,
            &module.arena.fns[function.0 as usize],
            &marks(&module, source_map, attributes),
            "main",
            &mut diagnostics,
        ) else {
            return Err(diagnostics);
        };
        module.arena.items[item.0 as usize].visibility = Visibility::Pub;
        ("main", result)
    } else {
        ("__gugu_dt_case", false)
    };
    let case = Case {
        module: path,
        name: name.to_owned(),
        identity: format!("doctest:{}:{}:{}", owner.path, doctest.line, doctest.index),
        origin: doctest.fence.clone(),
        flags: FLAG_ANCHOR,
        expected_literal: None,
        returns_result,
    };
    Ok((module, case))
}

// 只收集模块实际引入的名字。导入的最终目标和可见性仍由正常名称解析检查。
fn visit_doctest_bindings<'a>(module: &'a ParsedModule, mut visit: impl FnMut(&Item, &'a str)) {
    for &id in module.file.items.as_slice(&module.arena.item_ids) {
        if !module.configured.item_active(id) {
            continue;
        }
        let item = &module.arena.items[id.0 as usize];
        let mut add = |symbol| visit(item, module.tokens.intern.get_str(symbol));
        match item.kind {
            ItemKind::Use(UseTreeKind::Path { path, alias }) => {
                let segments = module.arena.paths[path.0 as usize]
                    .segments
                    .as_slice(&module.arena.segments);
                if let Some(last) = segments.last() {
                    add(alias.unwrap_or(last.name));
                }
            }
            ItemKind::Use(UseTreeKind::Brace { items, .. }) => {
                for member in active_use_items(module, items) {
                    add(member.alias.unwrap_or(member.name));
                }
            }
            _ => {
                if let Some(name) = item.name {
                    add(name);
                }
            }
        }
    }
}

/// 文档测试共享当前模块的公开项；独立程序使用自身的 main。
fn doctest_source(module: &ParsedModule, doctest: &Doctest, cfg: &CfgContext) -> String {
    let program = doctest_program(&doctest.code, cfg);
    let mut out = String::from("//! doctest 生成模块\n#![allow(missing_docs)]\n");
    let mut explicit = BTreeSet::new();
    if let Some(parsed) = &program {
        visit_doctest_bindings(parsed, |_, name| {
            explicit.insert(name);
        });
    }
    let mut seen = BTreeSet::new();
    let mut pubs = Vec::new();
    visit_doctest_bindings(module, |item, name| {
        if item.visibility != Visibility::Pub
            || (program.is_some() && name == "main")
            || (matches!(item.kind, ItemKind::Use(_)) && explicit.contains(name))
        {
            return;
        }
        if seen.insert(name) {
            pubs.push(name);
        }
    });
    if !pubs.is_empty() {
        out.push_str(&format!(
            "#[allow(unused)]\nuse {}.{{{}}}\n",
            module.path,
            pubs.join(", ")
        ));
    }
    if program.is_some() {
        out.push_str(&doctest.code);
    } else {
        out.push_str("#[test]\npub fn __gugu_dt_case() {\n");
        out.push_str(&doctest.code);
        out.push_str("}\n");
    }
    out
}

fn gugu_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// 生成源码中的用例应回到用户可见的宏调用处。文档测试已记录开栏注释。
fn case_origin(case: &Case, sources: &SourceMap) -> String {
    let origin = sources.outermost_call(&case.origin);
    gugu_string(&format!(
        "{}:{}:{}",
        origin.path().display(),
        origin.line(),
        origin.column(),
    ))
}

/// `__gugu_harness` 模块：use 别名 + per-case 包装 + 调度表 + `fn main`。
fn manifest_source(cases: &[Case], benches: &[Case], test: bool, sources: &SourceMap) -> String {
    let mut out = String::from(
        "//! 测试/bench harness 入口（生成）。\n#![allow(missing_docs)]\nuse std.test.{__run_tests, __run_bench, __bench_run, BenchSample}\n",
    );
    for (index, case) in cases.iter().enumerate() {
        out.push_str(&format!(
            "use {}.{{{} as __gugu_t_{index}}}\n",
            case.module, case.name
        ));
    }
    for (index, case) in benches.iter().enumerate() {
        out.push_str(&format!(
            "use {}.{{{} as __gugu_b_{index}}}\n",
            case.module, case.name
        ));
    }
    for (index, case) in cases.iter().enumerate() {
        if case.returns_result {
            out.push_str(&format!(
                "fn __gugu_wrap_{index}() Option[&string] {{\n    match __gugu_t_{index}() {{\n        Ok(()) => None,\n        Err(e) => {{\n            let detail = f\"{{e}}\"\n            Some(&detail)\n        }},\n    }}\n}}\n"
            ));
        } else {
            out.push_str(&format!(
                "fn __gugu_wrap_{index}() Option[&string] {{\n    __gugu_t_{index}()\n    None\n}}\n"
            ));
        }
    }
    for index in 0..benches.len() {
        out.push_str(&format!(
            "fn __gugu_bwrap_{index}() &BenchSample {{\n    let sample = __bench_run(__gugu_b_{index})\n    &sample\n}}\n"
        ));
    }
    out.push_str(&format!(
        "pub fn __gugu_test_count() uint = {}\n",
        cases.len()
    ));
    out.push_str(
        "pub fn __gugu_test_spawn(index: uint) Join[Option[&string]] {\n    match index {\n",
    );
    for index in 0..cases.len() {
        out.push_str(&format!(
            "        {index} => async {{ __gugu_wrap_{index}() }},\n"
        ));
    }
    out.push_str(
        "        _ => async { let detail = \"invalid test index\"; Some(&detail) },\n    }\n}\n",
    );
    emit_table(
        &mut out,
        "__gugu_test_name",
        cases.iter().map(|case| gugu_string(&case.identity)),
    );
    emit_table(
        &mut out,
        "__gugu_test_flags",
        cases.iter().map(|case| {
            let flags = if case.origin.expansion() == ExpansionId::ROOT {
                case.flags
            } else {
                case.flags | FLAG_ANCHOR
            };
            format!("uint({flags})")
        }),
    );
    emit_table(
        &mut out,
        "__gugu_test_origin",
        cases.iter().map(|case| case_origin(case, sources)),
    );
    emit_table(
        &mut out,
        "__gugu_test_expect",
        cases.iter().map(|case| {
            case.expected_literal
                .clone()
                .unwrap_or_else(|| "\"\"".to_owned())
        }),
    );
    out.push_str(&format!(
        "pub fn __gugu_bench_count() uint = {}\n",
        benches.len()
    ));
    out.push_str(
        "pub fn __gugu_bench_spawn(index: uint) Join[&BenchSample] {\n    match index {\n",
    );
    for index in 0..benches.len() {
        out.push_str(&format!(
            "        {index} => async {{ __gugu_bwrap_{index}() }},\n"
        ));
    }
    out.push_str("        _ => panic(\"不存在的 benchmark 索引\"),\n    }\n}\n");
    emit_table(
        &mut out,
        "__gugu_bench_name",
        benches.iter().map(|case| gugu_string(&case.identity)),
    );
    out.push_str("fn main() Result[(), uint] {\n    let failed = ");
    out.push_str(if test {
        "__run_tests(__gugu_test_count(), __gugu_test_spawn, __gugu_test_name, __gugu_test_flags, __gugu_test_expect, __gugu_test_origin)"
    } else {
        "__run_bench(__gugu_bench_count(), __gugu_bench_spawn, __gugu_bench_name)"
    });
    out.push_str("\n    if failed == 0 { Ok(()) } else { Err(failed) }\n}\n");
    out
}

/// `pub fn name(index: uint) string/uint { match ... }` 查表。
fn emit_table(out: &mut String, name: &str, values: impl Iterator<Item = String>) {
    let ty = if name.contains("flags") {
        "uint"
    } else {
        "string"
    };
    let fallback = if ty == "uint" { "uint(0)" } else { "\"\"" };
    out.push_str(&format!(
        "pub fn {name}(index: uint) {ty} {{\n    match index {{\n"
    ));
    // 调用方传入已编码的完整字面量，无需根据首字符猜测是否已转义。
    for (index, value) in values.enumerate() {
        out.push_str(&format!("        {index} => {value},\n"));
    }
    out.push_str(&format!("        _ => {fallback},\n    }}\n}}\n"));
}
