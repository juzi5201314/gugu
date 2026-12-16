//! 诊断消费已完成的名字解析与局部读取事实，不改变类型检查或运行时行为。
mod naming;
mod references;

use super::{CheckedSemantics, Model, model::CallableId};
use crate::attr::{self, LintLevel};
use crate::hir::Location;
use crate::names::{DefinitionKind, NameResolution};
use crate::{Diagnostic, DiagnosticCode, ParsedModule, Severity, SourceMap, Span};

pub(super) fn collect(
    model: &Model<'_>,
    names: &NameResolution,
    checked: &CheckedSemantics,
    sources: &SourceMap,
    entry: Option<CallableId>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    locals(model, checked, sources, &mut diagnostics);
    let references = references::collect(model, names, checked, sources);
    imports(model, names, sources, &references, &mut diagnostics);
    declarations(model, names, sources, &references, entry, &mut diagnostics);
    module_names(model, sources, &mut diagnostics);
    diagnostics
}

// 清理块会在注册和多条退出路径上分配检查槽。按源码绑定合并读取事实，
// 仍以首次出现的顺序发射诊断；同名遮蔽和不同展开不共享读取位。
fn local_bindings(
    body: &super::CheckedBody,
) -> impl Iterator<Item = (&super::output::SlotOrigin, bool)> {
    debug_assert_eq!(body.slot_origins.len(), body.slot_reads.len());
    let slots = body.slot_origins.iter().zip(&body.slot_reads);
    let mut reads = std::collections::BTreeMap::new();
    let repeated = !body.cleanup.is_empty();
    if repeated {
        for (origin, &read) in slots.clone() {
            *reads
                .entry((origin.name.as_str(), origin.location))
                .or_insert(false) |= read;
        }
    }
    slots.filter_map(move |(origin, &read)| {
        let read = if repeated {
            reads.remove(&(origin.name.as_str(), origin.location))?
        } else {
            read
        };
        Some((origin, read))
    })
}

// 槽和 HIR 按完整语句位置对应；只有诊断使用名称的精确范围。
fn static_names(
    module: &ParsedModule,
    body: &super::CheckedBody,
) -> std::collections::BTreeMap<Location, Location> {
    body.local_statics
        .iter()
        .map(|local| {
            let stmt = &module.arena.stmts[local.statement.0 as usize];
            let crate::ast::StmtKind::Static { name_token, .. } = stmt.kind else {
                unreachable!("局部静态槽对应 static 语句")
            };
            let token = &module.tokens.tokens[name_token.0 as usize];
            let location = Location::from_span(&stmt.span);
            let name = Location {
                start: token.start,
                end: token.end,
                ..location
            };
            (location, name)
        })
        .collect()
}

// 变参槽仍按完整参数绑定。一次索引所有用户模块，按文件和展开身份区分同名参数。
fn variadic_names(model: &Model<'_>) -> std::collections::BTreeMap<Location, Location> {
    model
        .modules
        .iter()
        .filter(|module| !module.builtin)
        .flat_map(|module| &module.arena.params)
        .filter_map(|param| {
            let name = param.variadic_name_span.as_ref()?;
            Some((Location::from_span(&param.span), Location::from_span(name)))
        })
        .collect()
}

fn locals(
    model: &Model<'_>,
    checked: &CheckedSemantics,
    sources: &SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let variadics = variadic_names(model);
    for body in &checked.bodies {
        let module = &model.modules[body.definition.module];
        if module.builtin {
            continue;
        }
        let declaration_only = matches!(module.arena.items[body.definition.item.0 as usize].kind,
            crate::ast::ItemKind::Function(id) if matches!(module.arena.fns[id.0 as usize].body, crate::ast::FnBody::None));
        let statics = static_names(module, body);
        for (origin, read) in local_bindings(body) {
            let name = statics.get(&origin.location);
            let span = name
                .or_else(|| variadics.get(&origin.location))
                .unwrap_or(&origin.location)
                .span(sources);
            if !declaration_only && !read && !origin.name.starts_with('_') {
                emit(
                    module,
                    sources,
                    diagnostics,
                    DiagnosticCode::Unused,
                    &origin.name,
                    span.clone(),
                );
            }
            let code = if name.is_some() {
                DiagnosticCode::NonScreamingCase
            } else {
                DiagnosticCode::NonSnakeCase
            };
            naming::check(module, sources, diagnostics, code, &origin.name, || span);
        }
    }
}

fn declarations(
    model: &Model<'_>,
    names: &NameResolution,
    sources: &SourceMap,
    references: &references::References,
    entry: Option<CallableId>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (index, definition) in names.definitions.iter().enumerate() {
        let module = &model.modules[definition.module.index()];
        if module.builtin || !module.configured.module_active() {
            continue;
        }
        let Some(name) = &definition.name else {
            continue;
        };
        let span = names.definition_span(index);
        let declaration_span = || name_span(model, definition.module.index(), name, span);
        if let Some(code) = naming::kind(definition.kind) {
            naming::check(module, sources, diagnostics, code, name, declaration_span);
        }
        if is_dead(model, definition, span, references, entry) {
            emit(
                module,
                sources,
                diagnostics,
                DiagnosticCode::DeadCode,
                name,
                declaration_span(),
            );
        }
    }
}

fn module_names(model: &Model<'_>, sources: &SourceMap, diagnostics: &mut Vec<Diagnostic>) {
    for module in model
        .modules
        .iter()
        .filter(|m| !m.builtin && m.configured.module_active())
    {
        for name in module.local_path().split('.') {
            naming::check(
                module,
                sources,
                diagnostics,
                DiagnosticCode::NonSnakeCase,
                name,
                || module.file.eof_span.clone(),
            );
        }
    }
}

fn imports(
    model: &Model<'_>,
    names: &NameResolution,
    sources: &SourceMap,
    references: &references::References,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // 同一导入可能同时占据类型和值命名空间；按源范围去重，保持诊断确定。
    let mut reported = std::collections::BTreeSet::new();
    for (index, import) in names.imports.iter().enumerate() {
        let module = &model.modules[import.module.index()];
        let span = names.import_span(index);
        if module.builtin
            || import.public
            || import.alias.starts_with('_')
            || span == &module.file.eof_span
            || references.names[import.module.index()].contains(&import.alias)
            || references.imports[index]
            || !reported.insert((import.module.index(), span.start(), import.alias.as_str()))
        {
            continue;
        }
        emit(
            module,
            sources,
            diagnostics,
            DiagnosticCode::Unused,
            &import.alias,
            span.clone(),
        );
    }
}

fn is_dead(
    model: &Model<'_>,
    definition: &crate::names::Definition,
    span: &Span,
    references: &references::References,
    entry: Option<CallableId>,
) -> bool {
    if !definition.module_binding
        || definition.visibility == crate::ast::Visibility::Pub
        || !matches!(
            definition.kind,
            DefinitionKind::Function
                | DefinitionKind::Static
                | DefinitionKind::Struct
                | DefinitionKind::Enum
                | DefinitionKind::Union
                | DefinitionKind::Trait
                | DefinitionKind::TypeAlias
        )
    {
        return false;
    }
    let module_id = definition.module.index();
    let module = &model.modules[module_id];
    let Some(id) = model.item_at_span(module_id, span) else {
        return false;
    };
    let index = id.0 as usize;
    if references.definitions[module_id][index] {
        return false;
    }
    let item = &module.arena.items[index];
    if let crate::ast::ItemKind::Function(function) = item.kind
        && let Some(entry) = entry
        && entry.module == module_id
    {
        // 入口适配器来自独立的非宏源码，使用用户标识符不允许的内部前缀。
        let adapter = span.file() != module.file.source
            && span.expansion() == crate::ExpansionId::ROOT
            && definition
                .name
                .as_deref()
                .is_some_and(|name| name.starts_with('$'));
        if entry.function == function.0 || adapter {
            return false;
        }
    }
    !["test", "bench", "used", "export_name", "lang"]
        .iter()
        .any(|name| model.has_attribute(module_id, item.attributes, name))
}

fn name_span(model: &Model<'_>, module_id: usize, name: &str, span: &Span) -> Span {
    let module = &model.modules[module_id];
    let arena = &module.arena;
    model
        .item_at_span(module_id, span)
        .and_then(|id| {
            // 同范围的首项可能没有名字，仍选择第一个有名称位置的项。
            arena.items[id.0 as usize..]
                .iter()
                .filter(|item| item.span == *span)
                .find_map(|item| item.name_span.clone())
        })
        .or_else(|| {
            arena
                .fields
                .iter()
                .filter(|field| field.span == *span)
                .find_map(|field| field.name_span.clone())
        })
        .or_else(|| {
            arena
                .variants
                .iter()
                .find(|variant| {
                    variant.span == *span && module.tokens.intern.get_str(variant.name) == name
                })
                .map(|v| v.name_span.clone())
        })
        .unwrap_or_else(|| span.clone())
}

fn emit(
    module: &ParsedModule,
    sources: &SourceMap,
    out: &mut Vec<Diagnostic>,
    code: DiagnosticCode,
    name: &str,
    span: Span,
) {
    let (lint, label, reason) = match code {
        DiagnosticCode::Unused => (attr::UNUSED, "unused", "从未被读取"),
        DiagnosticCode::DeadCode => (attr::DEAD_CODE, "dead_code", "私有声明从未被引用"),
        DiagnosticCode::NonSnakeCase => {
            (attr::NON_SNAKE_CASE, "non_snake_case", "应使用 snake_case")
        }
        DiagnosticCode::NonUpperCamelCase => (
            attr::NON_UPPER_CAMEL_CASE,
            "non_upper_camel_case",
            "应使用 UpperCamelCase",
        ),
        DiagnosticCode::NonScreamingCase => (
            attr::NON_SCREAMING_CASE,
            "non_screaming_case",
            "应使用 SCREAMING_SNAKE_CASE",
        ),
        _ => unreachable!("语言 lint 闭集"),
    };
    let level = attr::lint_level(module, sources, &span, lint);
    let severity = match level {
        LintLevel::Allow => return,
        LintLevel::Warn => Severity::Warning,
        LintLevel::Deny | LintLevel::Forbid => Severity::Error,
    };
    out.push(Diagnostic::new(
        severity,
        code,
        format!("{label}：`{name}` {reason}"),
        Some(span),
        u32::MAX,
    ));
}
