use super::*;
use crate::ast::{ExprId, ItemId, ItemKind, StmtId};
use crate::hir::Location;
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
    for (id, module) in model
        .modules
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.builtin && m.configured.module_active())
    {
        module_paths(model, id, module, checked, &mut used);
    }
    method_traits(model, names, checked, &mut used);
    used
}

fn public_imports(model: &Model<'_>, names: &NameResolution, used: &mut References) {
    for import in names.imports.iter().filter(|import| import.public) {
        if let crate::names::ResolvedTarget::Def(id) = import.target {
            let definition = &names.definitions[id.index()];
            let module = definition.module.index();
            if let Some(item) = model.modules[module]
                .arena
                .items
                .iter()
                .position(|item| &item.span == names.definition_span(id.index()))
            {
                used.definitions[module][item] = true;
            }
        }
    }
}

fn module_paths(
    model: &Model<'_>,
    id: usize,
    module: &ParsedModule,
    checked: &CheckedSemantics,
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
    locals.sort_unstable();
    let excluded = excluded_ranges(module);
    for path in &module.arena.paths {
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
        for end in (1..=names.len()).rev() {
            if let Ok(definition) = model.resolve(id, &names[..end]) {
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
                !module.configured.item_active(ItemId(*i as u32))
                    || matches!(item.kind, ItemKind::Use(_))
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
            .filter(|(i, _)| !module.configured.stmt_active(StmtId(*i as u32)))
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
