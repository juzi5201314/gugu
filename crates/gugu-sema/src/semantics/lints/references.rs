use super::*;
use crate::ast::{
    BoundKind, ExprId, ExprKind, ItemId, ItemKind, PatKind, PathSegment, StmtId, StmtKind, TyKind,
};
use crate::hir::Location;
use crate::names::Namespace;
use std::collections::BTreeSet;

pub(super) struct References {
    pub names: Vec<BTreeSet<String>>,
    pub definitions: Vec<Vec<bool>>,
    pub imports: Vec<bool>,
}

pub(super) fn collect(
    model: &Model<'_>,
    names: &NameResolution,
    checked: &CheckedSemantics,
    sources: &SourceMap,
) -> References {
    // 模块与项编号是稠密 arena 下标，引用位与对应表严格等长。
    let mut used = References {
        names: vec![BTreeSet::new(); model.modules.len()],
        imports: vec![false; names.imports.len()],
        definitions: model
            .modules
            .iter()
            .map(|m| vec![false; m.arena.items.len()])
            .collect(),
    };
    public_imports(model, names, &mut used);
    // 派生实现的调用与定义共用一个位置，不是用户脚本。
    let mut scripts = sources
        .expansions()
        .iter()
        .filter(|record| record.macro_call() != record.macro_definition())
        .map(|record| record.macro_definition())
        .collect::<Vec<_>>();
    scripts.sort_unstable_by_key(|span| source_start(&Location::from_span(span)));
    for (id, module) in model
        .modules
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.builtin && m.configured.module_active())
    {
        module_paths(model, id, module, checked, &scripts, &mut used);
    }
    method_traits(model, names, checked, &mut used);
    used
}

fn public_imports(model: &Model<'_>, names: &NameResolution, used: &mut References) {
    for import in names.imports.iter().filter(|import| import.public) {
        if let crate::names::ResolvedTarget::Def(id) = import.target {
            let definition = &names.definitions[id.index()];
            let module = definition.module.index();
            if let Some(item) = model.item_at_span(module, names.definition_span(id.index())) {
                used.definitions[module][item.0 as usize] = true;
            }
        }
    }
}

// 只给无歧义的位置指定命名空间。调用头也可能是构造器或转换，
// 泛型实参的单个名字也可能是常量；不能只根据它们的 AST 外形推断。
fn path_namespaces(model: &Model<'_>, id: usize) -> Vec<Option<Namespace>> {
    let module = &model.modules[id];
    let arena = &module.arena;
    let mut slots = vec![None; arena.paths.len()];
    for bound in &arena.bounds {
        if let BoundKind::Path(path) = bound.kind {
            slots[path.0 as usize] = Some(Namespace::Type);
        }
    }
    for ty in &arena.tys {
        if let TyKind::Path(path) = ty.kind {
            slots[path.0 as usize] = Some(Namespace::Type);
        }
    }
    for expr in &arena.exprs {
        if let ExprKind::Path(path) = expr.kind {
            slots[path.0 as usize] = Some(Namespace::Value);
        }
    }
    for expr in &arena.exprs {
        if let ExprKind::Call { callee, .. } = expr.kind
            && let ExprKind::Path(path) = arena.exprs[callee.0 as usize].kind
        {
            slots[path.0 as usize] = None;
        }
    }
    let mut has_ambiguous = false;
    for &arg in &arena.generic_args {
        if let Some(path) = model.argument_path(id, arg) {
            slots[path.0 as usize] = None;
            has_ambiguous |= model.ambiguous_argument(id, path);
        }
    }
    if has_ambiguous {
        type_argument_references(model, id, &mut slots);
    }
    slots
}

fn type_argument_references(model: &Model<'_>, id: usize, slots: &mut [Option<Namespace>]) {
    let arena = &model.modules[id].arena;
    for (index, path) in arena.paths.iter().enumerate() {
        let segments = path.segments.as_slice(&arena.segments);
        for (head, segment) in segments.iter().enumerate() {
            // 普通值的 x[i] 是下标，不能按某个同名类型的形参统计。
            if segment.args.len == 0
                || match segments.get(head + 1) {
                    Some(next) => !next.colon,
                    None => slots[index] == Some(Namespace::Value),
                }
            {
                continue;
            }
            let names = segments[..=head]
                .iter()
                .map(|s| model.name(id, s.name))
                .collect::<Vec<_>>();
            for (position, &arg) in segment
                .args
                .as_slice(&arena.generic_args)
                .iter()
                .enumerate()
            {
                if let Some((path, ns)) = model.type_argument_namespace(id, &names, position, arg) {
                    slots[path.0 as usize] = Some(ns);
                }
            }
        }
    }
}

fn module_paths(
    model: &Model<'_>,
    id: usize,
    module: &ParsedModule,
    checked: &CheckedSemantics,
    scripts: &[&Span],
    used: &mut References,
) {
    let mut locals = checked
        .bodies
        .iter()
        .filter(|b| b.definition.module == id)
        .flat_map(|body| {
            body.local_uses
                .iter()
                .chain(body.slot_origins.iter().map(|origin| &origin.location))
                .map(source_start)
        })
        .collect::<Vec<_>>();
    script_locals(model, id, scripts, &mut locals);
    locals.sort_unstable();
    let excluded = excluded_ranges(module);
    for (path, preferred) in module.arena.paths.iter().zip(path_namespaces(model, id)) {
        let location = Location::from_span(&path.span);
        let start = source_start(&location);
        let at = excluded.partition_point(|range| source_start(range) <= start);
        if at > 0
            && excluded[at - 1].source == location.source
            && excluded[at - 1].expansion == location.expansion
            && location.start < excluded[at - 1].end
            || locals.binary_search(&start).is_ok()
        {
            continue;
        }
        let segments = path.segments.as_slice(&module.arena.segments);
        let names = segments
            .iter()
            .map(|s| module.tokens.intern.get_str(s.name))
            .collect::<Vec<_>>();
        let Some(first) = names.first() else { continue };
        // 类型参数与局部值一样会遮蔽模块级导入。
        if model.parameters_at(id, &path.span).contains_key(*first) {
            continue;
        }
        used.names[id].insert((*first).to_owned());
        let preferred = if PathSegment::local_root(segments).is_some() {
            preferred
        } else {
            Some(Namespace::Type)
        };
        for end in (1..=names.len()).rev() {
            if let Ok(definition) = model.resolve_in(id, &names[..end], preferred) {
                debug_assert!(
                    (definition.item.0 as usize) < used.definitions[definition.module].len()
                );
                used.definitions[definition.module][definition.item.0 as usize] = true;
                break;
            }
        }
    }
}

fn method_traits(
    model: &Model<'_>,
    names: &NameResolution,
    checked: &CheckedSemantics,
    used: &mut References,
) {
    // 通过方法语法选中的 trait 同样使用其导入，即使调用点没有显式写 trait 名。
    for body in &checked.bodies {
        let module = body.definition.module;
        if model.modules[module].builtin {
            continue;
        }
        for dispatch in &body.dispatches {
            if let Some(interface) = &dispatch.interface {
                let interface = &model.traits.interfaces[interface.id];
                used.names[module].insert(interface.name.clone());
                if let Some(definition) = interface.definition {
                    used.definitions[definition.module][definition.item.0 as usize] = true;
                    let span = &model.modules[definition.module].arena.items
                        [definition.item.0 as usize]
                        .span;
                    for (index, import) in names.imports.iter().enumerate() {
                        if import.module.index() == module
                            && let crate::names::ResolvedTarget::Def(id) = import.target
                            && names.definition_span(id.index()) == span
                        {
                            used.imports[index] = true;
                        }
                    }
                }
            }
        }
    }
}

// 独立脚本不生成普通函数体的槽位。按展开时记录的脚本范围，仅补齐
// 脚本自身的模式绑定与路径读取，不能把外层运行时局部变量带入脚本。
fn script_locals(
    model: &Model<'_>,
    id: usize,
    scripts: &[&Span],
    locals: &mut Vec<(u32, u32, u32)>,
) {
    let module = &model.modules[id];
    let file = module.file.eof_span.file().as_u32();
    let first = scripts.partition_point(|span| span.file().as_u32() < file);
    if scripts
        .get(first)
        .is_none_or(|span| span.file().as_u32() != file)
    {
        return;
    }

    let start = |span: &Span| source_start(&Location::from_span(span));
    let enclosing = |span: &Span| {
        let key = start(span);
        let at = scripts.partition_point(|body| start(body) <= key);
        scripts[..at]
            .last()
            .copied()
            .filter(|body| body.contains(span))
    };
    // 解析器为单名模式也分配路径，声明点本身不引用同名模块项。
    for pat in &module.arena.pats {
        if matches!(pat.kind, PatKind::Ident(_)) && enclosing(&pat.span).is_some() {
            locals.push(start(&pat.span));
        }
    }
    for (index, expr) in module.arena.exprs.iter().enumerate() {
        let expression = ExprId(index as u32);
        if let ExprKind::Path(path) = expr.kind
            && module.configured.expr_active(expression)
            && let Some(body) = enclosing(&expr.span)
            && let Some(binding) = model.constant_path_binding(id, expression, path)
            && body.contains(binding)
        {
            locals.push(start(&module.arena.paths[path.0 as usize].span));
        }
    }
}

fn source_start(location: &Location) -> (u32, u32, u32) {
    (location.source, location.expansion, location.start)
}

fn excluded_ranges(module: &ParsedModule) -> Vec<Location> {
    let mut ranges = Vec::new();
    ranges.extend(
        module
            .arena
            .items
            .iter()
            .enumerate()
            .filter(|(i, item)| {
                // 列表拼接后只停用宏外壳，实际执行过的脚本仍然贡献引用。
                match item.kind {
                    ItemKind::Use(_) => true,
                    ItemKind::SourceMacro { body } => !module.configured.expr_active(body),
                    _ => !module.configured.item_active(ItemId(*i as u32)),
                }
            })
            .map(|(_, item)| Location::from_span(&item.span)),
    );
    ranges.extend(
        module
            .arena
            .exprs
            .iter()
            .enumerate()
            .filter(|(i, _)| !module.configured.expr_active(ExprId(*i as u32)))
            .map(|(_, expr)| Location::from_span(&expr.span)),
    );
    ranges.extend(
        module
            .arena
            .stmts
            .iter()
            .enumerate()
            .filter(|(i, stmt)| match stmt.kind {
                StmtKind::SourceMacro { body } => !module.configured.expr_active(body),
                _ => !module.configured.stmt_active(StmtId(*i as u32)),
            })
            .map(|(_, stmt)| Location::from_span(&stmt.span)),
    );
    ranges.extend(
        module
            .arena
            .fields
            .iter()
            .enumerate()
            .filter(|(i, _)| !module.configured.field_active(*i))
            .map(|(_, f)| Location::from_span(&f.span)),
    );
    ranges.extend(
        module
            .arena
            .variants
            .iter()
            .enumerate()
            .filter(|(i, _)| !module.configured.variant_active(*i))
            .map(|(_, v)| Location::from_span(&v.span)),
    );
    // 类型和模式中的路径不一定有对应的表达式，须排除参数或分支的完整范围。
    ranges.extend(
        module
            .arena
            .params
            .iter()
            .enumerate()
            .filter(|(i, _)| !module.configured.param_active(*i))
            .map(|(_, node)| Location::from_span(&node.span)),
    );
    ranges.extend(
        module
            .arena
            .match_arms
            .iter()
            .enumerate()
            .filter(|(i, _)| !module.configured.match_arm_active(*i))
            .map(|(_, node)| Location::from_span(&node.span)),
    );
    ranges.extend(
        module
            .arena
            .select_arms
            .iter()
            .enumerate()
            .filter(|(i, _)| !module.configured.select_arm_active(*i))
            .map(|(_, node)| Location::from_span(&node.span)),
    );
    ranges.sort_unstable_by_key(source_start);
    let mut merged: Vec<Location> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.source == last.source
            && range.expansion == last.expansion
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}
