//! 公共 API 文档模型与 `missing_docs` lint。
//!
//! `DocWorld` 是 `gugu doc` 的结构化输出：模块、公共项、成员、签名与文档文本，
//! 源位置保留文件 ID 与行号，供渲染层生成源位置链接。`missing_docs` lint
//! 按 `format-style` 规范对缺少有意义 `///` 文档的对外可见项发出诊断。

use std::collections::{BTreeMap, BTreeSet};

use crate::ParsedModule;
use crate::ast::{
    AstRange, AttrKind, Attribute, Field, Item, ItemId, ItemKind, StructBody, TyKind, UseItem,
    UseTreeKind, Variant, VariantKind, Visibility,
};
use crate::attr::{self, LintLevel};
use crate::diagnostics::{Diagnostic, DiagnosticCode, Severity};
use crate::intern::Symbol;
use crate::source::Span;
use crate::source::{SourceFileId, SourceMap};
use crate::token::{Token, TokenKind};

/// 一个 package 的公共 API 文档表；模块按模块路径稳定排序。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DocWorld {
    pub modules: Vec<DocModule>,
}

/// 一个模块的文档页。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocModule {
    /// 模块路径（如 `std.text`）。
    pub path: String,
    /// `//!` 模块级文档文本。
    pub docs: String,
    /// 该模块的源码逻辑路径（用于源位置链接）。
    pub source_path: String,
    /// 公共项列表，保持源码顺序。
    pub items: Vec<DocItem>,
}

/// 一个对外可见 item 的文档条目。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocItem {
    /// item 名（impl 块等无名项不出现）。
    pub name: String,
    /// item 类别：`function`、`struct`、`enum`、`union`、`trait`、`type`、`const`、`static`、`reexport`。
    pub kind: &'static str,
    /// 声明签名文本（不含函数体与初始值）。
    pub signature: String,
    /// `///` 文档文本。
    pub docs: String,
    /// 源码逻辑路径。
    pub source_path: String,
    /// 1-based 行号，源位置链接的锚点。
    pub line: u32,
    /// 公共成员：字段、变体、trait 声明与固有关联项。具名变体下列出公共字段。
    pub members: Vec<DocItem>,
}

/// 由 `///` 行抽取的文档文本；无文档行时返回 `None`（空白行不算「有意义」）。
pub fn doc_text(
    source_map: &SourceMap,
    attributes: AstRange<Attribute>,
    arena_attrs: &[Attribute],
) -> Option<String> {
    let mut text = String::new();
    for attribute in attributes.as_slice(arena_attrs) {
        if let Some(line) = attribute_doc_line(source_map, attribute) {
            text.push_str(line);
            text.push('\n');
        }
    }
    let text = text.trim_end().to_owned();
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 展开的注释使用自己的快照；API 文档和测试清单均不能用宿主文件解释其偏移。
pub fn attribute_doc_line<'a>(source_map: &'a SourceMap, attribute: &Attribute) -> Option<&'a str> {
    if !matches!(
        attribute.kind,
        AttrKind::Doc { .. } | AttrKind::InnerDoc { .. }
    ) {
        return None;
    }
    let span = &attribute.span;
    let source = source_map.snapshot(span.file())?.content();
    Some(doc_line(
        source.get(span.start() as usize..span.end() as usize)?,
    ))
}

/// `///`/`//!` 注释行去掉前缀后的正文。
pub fn doc_line(raw: &str) -> &str {
    let trimmed = raw.trim_start();
    trimmed
        .strip_prefix("///")
        .or_else(|| trimmed.strip_prefix("//!"))
        .map(|rest| rest.strip_prefix(' ').unwrap_or(rest))
        .unwrap_or(trimmed)
}

/// API 页面和文档测试共用同一套反引号围栏边界。
#[derive(Clone, Copy, Debug)]
pub struct CodeFence(usize);

impl CodeFence {
    fn marker(line: &str) -> (usize, &str) {
        let trimmed = line.trim_start();
        let rest = trimmed.trim_start_matches('`');
        (trimmed.len() - rest.len(), rest.trim())
    }

    /// 开栏返回标记长度和信息串；行内代码不是开栏。
    pub fn open(line: &str) -> Option<(Self, &str)> {
        let (width, info) = Self::marker(line);
        (width >= 3 && !info.contains('`')).then_some((Self(width), info))
    }

    /// 闭栏只可含空白和一段至少与开栏等长的反引号。
    pub fn closes(self, line: &str) -> bool {
        let (width, info) = Self::marker(line);
        width >= self.0 && info.is_empty()
    }
}

/// TokenBuffer 依次保存宿主文件和每个宏展开片段，偏移只在各自的文件内有序。
struct DocSource<'a> {
    map: &'a SourceMap,
    path: &'a str,
    tokens: BTreeMap<SourceFileId, &'a [Token]>,
}

impl<'a> DocSource<'a> {
    fn new(
        module: &'a ParsedModule,
        map: &'a SourceMap,
        path: &'a str,
        fragments: Vec<SourceFileId>,
    ) -> Self {
        let mut tokens = BTreeMap::new();
        if fragments.is_empty() {
            tokens.insert(module.file.source, module.tokens.tokens.as_slice());
        } else {
            let files = std::iter::once(module.file.source).chain(fragments);
            let groups = module
                .tokens
                .tokens
                .split_inclusive(|token| token.kind == TokenKind::Eof);
            tokens.extend(files.zip(groups));
        }
        Self { map, path, tokens }
    }

    // 只看声明的词法记号：注释中的括号不参与配对，字面量内的空白不折叠。
    fn signature(&self, span: &Span) -> String {
        self.signature_to(span, span.end())
    }

    fn signature_to(&self, span: &Span, end: u32) -> String {
        self.signature_part(span.file(), span.start()..end, 0)
    }

    fn signature_part(
        &self,
        file: SourceFileId,
        range: std::ops::Range<u32>,
        mut depth: u32,
    ) -> String {
        let Some(snapshot) = self.map.snapshot(file) else {
            return String::new();
        };
        let Some(tokens) = self.tokens.get(&file) else {
            return String::new();
        };
        let start = tokens.partition_point(|token| token.start < range.start);
        let mut text = String::new();
        let mut previous = range.start;
        for token in &tokens[start..] {
            if token.start >= range.end || token.end > range.end {
                break;
            }
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RParen | TokenKind::RBracket => depth = depth.saturating_sub(1),
                TokenKind::LBrace | TokenKind::Eq | TokenKind::Semi | TokenKind::Comma
                    if depth == 0 =>
                {
                    break;
                }
                _ => {}
            }
            if previous < token.start && !text.is_empty() {
                text.push(' ');
            }
            text.push_str(token.text(snapshot.content()));
            previous = token.end;
        }
        text
    }
}

// 只在实际删去了参数时重组形参表。各段都从左括号内开始扫描，
// 不能把解构模式中的逗号、花括号或函数类型中的括号误当成声明边界。
fn configured_function_signature(
    module: &ParsedModule,
    source: &DocSource<'_>,
    item: &Item,
) -> Option<String> {
    let ItemKind::Function(id) = item.kind else {
        return None;
    };
    let range = module.arena.fns[id.0 as usize].params;
    let params = range.as_slice(&module.arena.params);
    let active = module.active_params(range);
    if active.clone().count() == params.len() {
        return None;
    }

    let mut signature = source.signature_to(&item.span, params.first()?.span.start());
    let mut separator = "";
    for param in active {
        let span = &param.span;
        signature.push_str(separator);
        signature.push_str(&source.signature_part(span.file(), span.start()..span.end(), 1));
        separator = ", ";
    }
    let suffix = source.signature_part(
        item.span.file(),
        params.last()?.span.end()..item.span.end(),
        1,
    );
    // 最后一个参数的范围不含可选尾逗号；空表也必须保留右括号。
    signature.push_str(suffix.trim_start_matches([',', ' ']));
    Some(signature)
}

/// 类型别名和关联类型的右侧也是签名；函数体和常量初值仍不展示。
fn item_signature(module: &ParsedModule, source: &DocSource<'_>, item: &Item) -> String {
    if let Some(signature) = configured_function_signature(module, source, item) {
        return signature;
    }
    let mut signature = source.signature(&item.span);
    if let ItemKind::TypeAlias { ty: Some(ty), .. } = item.kind {
        let target = &module.arena.tys[ty.0 as usize];
        signature.push_str(" = ");
        signature.push_str(&source.signature(&target.span));
    }
    signature
}

fn is_doc_source(module: &ParsedModule) -> bool {
    // `generated.` 是 build task `emit_module` 的保留根。
    module.configured.module_active()
        && !module.builtin
        && !module.path.starts_with("__gugu_")
        && !module.path.starts_with("generated.")
}

/// 收集一个 package 的公共 API 文档表；内建与生成模块不进入文档。
pub fn world(modules: &[ParsedModule], source_map: &SourceMap) -> DocWorld {
    let mut result = DocWorld::default();
    // 每次 parse_fragment 都保留一个独立的 EOF；派生和嵌套宏也按注册顺序追加。
    let mut fragments = BTreeMap::<_, Vec<_>>::new();
    for expansion in source_map.expansions() {
        let owner = source_map.outermost_call(expansion.macro_call()).file();
        fragments
            .entry(owner)
            .or_default()
            .push(expansion.generated_source());
    }
    for module in modules {
        if !is_doc_source(module)
            || module
                .package
                .as_ref()
                .is_some_and(|package| !package.namespace.is_empty())
        {
            continue;
        }
        let Some(snapshot) = source_map.snapshot(module.file.source) else {
            continue;
        };
        let source = DocSource::new(
            module,
            source_map,
            snapshot.logical_path(),
            fragments.remove(&module.file.source).unwrap_or_default(),
        );
        let docs = doc_text(
            source_map,
            module.file.inner_attributes,
            &module.arena.attrs,
        )
        .unwrap_or_default();
        let mut items = Vec::new();
        for item_id in module.file.items.as_slice(&module.arena.item_ids) {
            if !module.configured.item_active(*item_id) {
                continue;
            }
            let item = &module.arena.items[item_id.0 as usize];
            if let ItemKind::Use(tree) = item.kind
                && item.visibility == Visibility::Pub
            {
                append_reexports(module, &source, item, tree, &mut items);
            } else if let Some(doc_item) = item_doc(module, &source, item) {
                items.push(doc_item);
            }
        }
        append_inherent_members(module, &source, &mut items);
        result.modules.push(DocModule {
            path: module.path.clone(),
            docs,
            source_path: source.path.to_owned(),
            items,
        });
    }
    result
        .modules
        .sort_by(|left, right| left.path.cmp(&right.path));
    result
}

// 再导出描述本模块提供的名字，而不是复制来源模块的整个声明。
// 组内每个有效绑定各有一条签名和源码位置，避免列出未启用的相邻名字。
fn append_reexports(
    module: &ParsedModule,
    source: &DocSource<'_>,
    item: &Item,
    tree: UseTreeKind,
    entries: &mut Vec<DocItem>,
) {
    let text = |name| module.tokens.intern.get_str(name);
    let docs = doc_text(source.map, item.attributes, &module.arena.attrs).unwrap_or_default();
    let mut add = |name: &str, signature: String, span: &Span, docs: String| {
        entries.push(DocItem {
            name: name.to_owned(),
            kind: "reexport",
            signature,
            docs,
            source_path: source.path.to_owned(),
            line: source.map.outermost_call(span).line(),
            members: Vec::new(),
        });
    };
    match tree {
        UseTreeKind::Path { path, alias } => {
            let path = &module.arena.paths[path.0 as usize];
            if let Some(last) = path.segments.as_slice(&module.arena.segments).last() {
                add(
                    text(alias.unwrap_or(last.name)),
                    source.signature(&item.span),
                    &last.span,
                    docs,
                );
            }
        }
        UseTreeKind::Brace { path, items } => {
            let prefix = source.signature(&module.arena.paths[path.0 as usize].span);
            for member in active_use_items(module, items) {
                let original = text(member.name);
                let name = text(member.alias.unwrap_or(member.name));
                let signature = if member.alias.is_some() {
                    format!("pub use {prefix}.{{{original} as {name}}}")
                } else {
                    format!("pub use {prefix}.{{{original}}}")
                };
                let docs = doc_text(source.map, member.attributes, &module.arena.attrs)
                    .unwrap_or_else(|| docs.clone());
                add(name, signature, &member.span, docs);
            }
        }
    }
}

fn item_doc(module: &ParsedModule, source: &DocSource<'_>, item: &Item) -> Option<DocItem> {
    if item.visibility != Visibility::Pub {
        return None;
    }
    let (kind, members) = match &item.kind {
        ItemKind::Function(_) => ("function", Vec::new()),
        ItemKind::Struct { body, .. } => (
            "struct",
            match body {
                StructBody::Newtype(field) => {
                    field_doc(module, source, field).into_iter().collect()
                }
                StructBody::Record(fields) => field_members(module, source, *fields),
            },
        ),
        ItemKind::Enum { variants, .. } => (
            "enum",
            active_variants(module, *variants)
                .map(|variant| variant_doc(module, source, variant))
                .collect(),
        ),
        ItemKind::Union { fields, .. } => ("union", field_members(module, source, *fields)),
        ItemKind::TypeAlias { .. } => ("type", Vec::new()),
        ItemKind::Const { .. } => ("const", Vec::new()),
        ItemKind::Static { .. } => ("static", Vec::new()),
        ItemKind::Trait { items, .. } => (
            "trait",
            items
                .as_slice(&module.arena.item_ids)
                .iter()
                .filter(|id| module.configured.item_active(**id))
                .map(|id| &module.arena.items[id.0 as usize])
                .filter_map(|member| associated_doc(module, source, member))
                .collect(),
        ),
        _ => return None,
    };
    let name = item.name?;
    Some(DocItem {
        name: module.tokens.intern.get_str(name).to_owned(),
        kind,
        signature: item_signature(module, source, item),
        docs: doc_text(source.map, item.attributes, &module.arena.attrs).unwrap_or_default(),
        source_path: source.path.to_owned(),
        line: source
            .map
            .outermost_call(item.name_span.as_ref().unwrap_or(&item.span))
            .line(),
        members,
    })
}

fn variant_doc(module: &ParsedModule, source: &DocSource<'_>, variant: &Variant) -> DocItem {
    // 变体头可含属性；位置载荷只展示本次构造真正接收的类型。
    let mut signature = source.signature_to(&variant.span, variant.name_span.end());
    let members = match variant.kind {
        VariantKind::Unit => Vec::new(),
        VariantKind::Tuple(fields) => {
            signature.push('(');
            for (index, field) in active_fields(module, fields).enumerate() {
                if index != 0 {
                    signature.push_str(", ");
                }
                let ty = &module.arena.tys[field.ty.0 as usize];
                signature.push_str(&source.signature(&ty.span));
            }
            signature.push(')');
            Vec::new()
        }
        VariantKind::Struct(fields) => field_members(module, source, fields),
    };
    if let Some(id) = variant.discriminant {
        let span = &module.arena.exprs[id.0 as usize].span;
        // 范围已限定在表达式内；其中的块、逗号等不是声明结束标记。
        signature.push_str(" = ");
        signature.push_str(&source.signature_part(span.file(), span.start()..span.end(), 1));
    }
    DocItem {
        name: module.tokens.intern.get_str(variant.name).to_owned(),
        kind: "variant",
        signature,
        docs: doc_text(source.map, variant.attributes, &module.arena.attrs).unwrap_or_default(),
        source_path: source.path.to_owned(),
        line: source.map.outermost_call(&variant.name_span).line(),
        members,
    }
}

fn field_label<'a>(module: &'a ParsedModule, field: &'a Field) -> (&'a str, &'a Span) {
    if let Some(name) = field.name {
        (
            module.tokens.intern.get_str(name),
            field.name_span.as_ref().unwrap_or(&field.span),
        )
    } else {
        // 此处无名字段只来自 newtype。链接指向类型，而不是前面的属性。
        ("0", &module.arena.tys[field.ty.0 as usize].span)
    }
}

fn field_doc(module: &ParsedModule, source: &DocSource<'_>, field: &Field) -> Option<DocItem> {
    if field.visibility != Visibility::Pub {
        return None;
    }
    let (name, span) = field_label(module, field);
    Some(DocItem {
        name: name.to_owned(),
        kind: "field",
        signature: source.signature(&field.span),
        docs: doc_text(source.map, field.attributes, &module.arena.attrs).unwrap_or_default(),
        source_path: source.path.to_owned(),
        line: source.map.outermost_call(span).line(),
        members: Vec::new(),
    })
}

/// API 文档、文档测试与其隐式导入按相同顺序取分组内启用的成员。
pub fn active_use_items(
    module: &ParsedModule,
    items: AstRange<UseItem>,
) -> impl Iterator<Item = &UseItem> {
    items
        .as_slice(&module.arena.use_items)
        .iter()
        .enumerate()
        .filter_map(move |(offset, member)| {
            module
                .configured
                .use_item_active(items.start as usize + offset)
                .then_some(member)
        })
}

/// 字段的 cfg 位以整个 arena 的下标登记，不能从当前声明的第一个字段重新计数。
pub fn active_fields(
    module: &ParsedModule,
    fields: AstRange<Field>,
) -> impl Iterator<Item = &Field> {
    fields
        .as_slice(&module.arena.fields)
        .iter()
        .enumerate()
        .filter_map(move |(offset, field)| {
            module
                .configured
                .field_active(fields.start as usize + offset)
                .then_some(field)
        })
}

/// 只遍历当前配置保留的变体，维持声明顺序。
pub fn active_variants(
    module: &ParsedModule,
    variants: AstRange<Variant>,
) -> impl Iterator<Item = &Variant> {
    variants
        .as_slice(&module.arena.variants)
        .iter()
        .enumerate()
        .filter_map(move |(offset, variant)| {
            module
                .configured
                .variant_active(variants.start as usize + offset)
                .then_some(variant)
        })
}

fn field_members(
    module: &ParsedModule,
    source: &DocSource<'_>,
    fields: AstRange<Field>,
) -> Vec<DocItem> {
    active_fields(module, fields)
        .filter_map(|field| field_doc(module, source, field))
        .collect()
}

// 文档与 missing_docs 只遍历类型自身的实现，不重复处理 trait 实现的成员。
fn inherent_impl(module: &ParsedModule, item: &Item) -> Option<(Symbol, AstRange<ItemId>)> {
    let ItemKind::Impl {
        self_ty,
        trait_ty: None,
        negative: false,
        items,
        ..
    } = item.kind
    else {
        return None;
    };
    let TyKind::Path(path) = module.arena.tys[self_ty.0 as usize].kind else {
        return None;
    };
    let path = &module.arena.paths[path.0 as usize];
    let target = path.segments.as_slice(&module.arena.segments).last()?;
    Some((target.name, items))
}

// 固有 impl 本身没有名字和 pub 可见性。先收齐公共类型，再按实现块顺序追加公开成员，
// 这样 impl 可以先于类型声明，字段/变体的顺序也不会改变。
fn append_inherent_members(module: &ParsedModule, source: &DocSource<'_>, entries: &mut [DocItem]) {
    let mut owners: BTreeMap<_, _> = entries
        .iter_mut()
        .filter(|entry| matches!(entry.kind, "struct" | "enum" | "union" | "type"))
        .map(|entry| (entry.name.as_str(), &mut entry.members))
        .collect();
    if owners.is_empty() {
        return;
    }
    for id in module.file.items.as_slice(&module.arena.item_ids) {
        if !module.configured.item_active(*id) {
            continue;
        }
        let item = &module.arena.items[id.0 as usize];
        let Some((target, items)) = inherent_impl(module, item) else {
            continue;
        };
        let Some(members) = owners.get_mut(module.tokens.intern.get_str(target)) else {
            continue;
        };
        // 只在第一个可展示成员出现时提取头部，后续成员复用。
        let mut header = None;
        for id in items.as_slice(&module.arena.item_ids) {
            let member = &module.arena.items[id.0 as usize];
            if module.configured.item_active(*id)
                && member.visibility == Visibility::Pub
                && let Some(mut doc) = associated_doc(module, source, member)
            {
                let header = header.get_or_insert_with(|| item_signature(module, source, item));
                doc.signature = format!("{header} {{ {} }}", doc.signature);
                members.push(doc);
            }
        }
    }
}

fn associated_doc(module: &ParsedModule, source: &DocSource<'_>, member: &Item) -> Option<DocItem> {
    let kind = match &member.kind {
        ItemKind::Function(_) => "method",
        ItemKind::Const { .. } => "const",
        ItemKind::TypeAlias { .. } => "type",
        _ => return None,
    };
    Some(DocItem {
        name: module.tokens.intern.get_str(member.name?).to_owned(),
        kind,
        signature: item_signature(module, source, member),
        docs: doc_text(source.map, member.attributes, &module.arena.attrs).unwrap_or_default(),
        source_path: source.path.to_owned(),
        line: source
            .map
            .outermost_call(member.name_span.as_ref().unwrap_or(&member.span))
            .line(),
        members: Vec::new(),
    })
}

/// `missing_docs`：当前配置的模块缺少 `//!` 或公开项缺少 `///` 文档时发出诊断。
///
/// 级别按 `allow`/`warn`/`deny`/`forbid` 属性的词法嵌套作用域解析；内建与生成
/// 模块豁免——生成模块已在头部声明 `#![allow(missing_docs)]`，这里仍以路径前缀
/// 兜底，避免任何生成路径回归为诊断。
pub fn missing_docs_lints(modules: &[ParsedModule], source_map: &SourceMap) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for module in modules {
        if !is_doc_source(module) {
            continue;
        }
        lint_module_docs(module, source_map, &mut diagnostics);
        let items = module.file.items.as_slice(&module.arena.item_ids);
        // impl 可以出现在类型定义之前；私有类型的 pub 成员不属于对外 API。
        let public_types: BTreeSet<_> = items
            .iter()
            .filter(|&&id| module.configured.item_active(id))
            .map(|id| &module.arena.items[id.0 as usize])
            .filter(|item| {
                item.visibility == Visibility::Pub
                    && matches!(
                        item.kind,
                        ItemKind::Struct { .. }
                            | ItemKind::Enum { .. }
                            | ItemKind::Union { .. }
                            | ItemKind::TypeAlias { .. }
                    )
            })
            .filter_map(|item| item.name)
            .collect();
        for &id in items {
            if !module.configured.item_active(id) {
                continue;
            }
            let item = &module.arena.items[id.0 as usize];
            if let Some((owner, members)) = inherent_impl(module, item) {
                if public_types.contains(&owner) {
                    for &member in members.as_slice(&module.arena.item_ids) {
                        if module.configured.item_active(member) {
                            lint_item(module, source_map, member, &mut diagnostics);
                        }
                    }
                }
            } else {
                lint_item(module, source_map, id, &mut diagnostics);
            }
        }
    }
    diagnostics
}

fn lint_module_docs(
    module: &ParsedModule,
    source_map: &SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if doc_text(
        source_map,
        module.file.inner_attributes,
        &module.arena.attrs,
    )
    .is_some()
    {
        return;
    }
    // 锚点同时决定词法 lint 级别，不能从被 cfg 裁掉的项继承 allow 或 deny。
    let Some(first) = module
        .file
        .items
        .as_slice(&module.arena.item_ids)
        .iter()
        .find(|&&item| module.configured.item_active(item))
    else {
        return;
    };
    let span = module.arena.items[first.0 as usize].span.clone();
    emit_doc_lint(
        module,
        source_map,
        &span,
        &format!("公共模块 `{}` 缺少 `//!` 模块文档", module.path),
        diagnostics,
    );
}

fn lint_item(
    module: &ParsedModule,
    source_map: &SourceMap,
    item_id: ItemId,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let item = &module.arena.items[item_id.0 as usize];
    if item.visibility != Visibility::Pub {
        return;
    }
    let kind: &str = match &item.kind {
        ItemKind::Function(_) => "函数",
        ItemKind::Struct { body, .. } => {
            match body {
                StructBody::Newtype(field) => lint_field(module, source_map, field, diagnostics),
                StructBody::Record(fields) => {
                    lint_field_range(module, source_map, *fields, diagnostics)
                }
            }
            "类型"
        }
        ItemKind::Enum { variants, .. } => {
            for variant in active_variants(module, *variants) {
                if let VariantKind::Struct(fields) = variant.kind {
                    lint_field_range(module, source_map, fields, diagnostics);
                }
            }
            "类型"
        }
        ItemKind::Union { fields, .. } => {
            lint_field_range(module, source_map, *fields, diagnostics);
            "类型"
        }
        ItemKind::TypeAlias { .. } => "类型",
        ItemKind::Const { .. } => "常量",
        ItemKind::Static { .. } => "常量",
        ItemKind::Trait { items, .. } => {
            for member_id in items.as_slice(&module.arena.item_ids) {
                if !module.configured.item_active(*member_id) {
                    continue;
                }
                let member = &module.arena.items[member_id.0 as usize];
                let kind = match member.kind {
                    ItemKind::Function(_) => "方法",
                    ItemKind::TypeAlias { .. } => "关联类型",
                    ItemKind::Const { .. } => "关联常量",
                    _ => continue,
                };
                if doc_text(source_map, member.attributes, &module.arena.attrs).is_some() {
                    continue;
                }
                let name = member
                    .name
                    .map(|symbol| module.tokens.intern.get_str(symbol).to_owned())
                    .unwrap_or_default();
                let span = member
                    .name_span
                    .clone()
                    .unwrap_or_else(|| member.span.clone());
                emit_doc_lint(
                    module,
                    source_map,
                    &span,
                    &format!("公共 trait {kind} `{name}` 缺少 `///` 文档"),
                    diagnostics,
                );
            }
            "trait"
        }
        _ => return,
    };
    if doc_text(source_map, item.attributes, &module.arena.attrs).is_some() {
        return;
    }
    let name = item
        .name
        .map(|symbol| module.tokens.intern.get_str(symbol).to_owned());
    let Some(name) = name else { return };
    let span = item.name_span.clone().unwrap_or_else(|| item.span.clone());
    emit_doc_lint(
        module,
        source_map,
        &span,
        &format!("公共{kind} `{name}` 缺少 `///` 文档"),
        diagnostics,
    );
}

fn lint_field_range(
    module: &ParsedModule,
    source_map: &SourceMap,
    fields: AstRange<Field>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for field in active_fields(module, fields) {
        lint_field(module, source_map, field, diagnostics);
    }
}

fn lint_field(
    module: &ParsedModule,
    source_map: &SourceMap,
    field: &Field,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if field.visibility != Visibility::Pub {
        return;
    }
    if doc_text(source_map, field.attributes, &module.arena.attrs).is_some() {
        return;
    }
    let (name, span) = field_label(module, field);
    emit_doc_lint(
        module,
        source_map,
        span,
        &format!("公共字段 `{name}` 缺少 `///` 文档"),
        diagnostics,
    );
}

fn emit_doc_lint(
    module: &ParsedModule,
    sources: &SourceMap,
    span: &Span,
    message: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let level = attr::lint_level(module, sources, span, attr::MISSING_DOCS);
    let Some(severity) = (match level {
        LintLevel::Allow => None,
        LintLevel::Warn => Some(Severity::Warning),
        LintLevel::Deny | LintLevel::Forbid => Some(Severity::Error),
    }) else {
        return;
    };
    diagnostics.push(Diagnostic::new(
        severity,
        DiagnosticCode::MissingDocs,
        message.to_owned(),
        Some(span.clone()),
        0,
    ));
}
