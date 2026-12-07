use super::super::output::CheckedBody;
use super::*;
use crate::Span;
mod cleanup;
mod expressions;
mod patterns;
mod plans;
mod statements;

struct Facts<'m> {
    body: &'m CheckedBody,
    bindings: BTreeMap<(&'m str, hir::Location), Vec<usize>>,
    dispatch_order: Vec<usize>,
    plan_order: Vec<PlanIndexEntry>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum PlanKind {
    EmbedLiteral,
    SourceLiteral,
    MemoryOperation,
    RuntimeOperation,
    PlatformOperation,
    RuntimeMachineOperation,
    Reflection,
    ForeignCall,
    Assembly,
    Pattern,
    Adjustment,
    Formatting,
}

#[derive(Clone, Copy)]
struct PlanIndexEntry {
    key: u32,
    kind: PlanKind,
    index: usize,
}

fn append_plan_index<T>(
    output: &mut Vec<PlanIndexEntry>,
    kind: PlanKind,
    plans: &[T],
    key: impl Fn(&T) -> u32,
) {
    output.extend(
        plans
            .iter()
            .enumerate()
            .map(|(index, plan)| PlanIndexEntry {
                key: key(plan),
                kind,
                index,
            }),
    );
}

impl<'m> Facts<'m> {
    fn new(body: &'m CheckedBody) -> Self {
        let mut bindings: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (slot, origin) in body.slot_origins.iter().enumerate() {
            bindings
                .entry((origin.name.as_str(), origin.location))
                .or_default()
                .push(slot);
        }
        let mut dispatch_order: Vec<_> = (0..body.dispatches.len()).collect();
        dispatch_order.sort_by_key(|&index| body.dispatches[index].expression.0);
        let mut plan_order = Vec::new();
        append_plan_index(
            &mut plan_order,
            PlanKind::EmbedLiteral,
            &body.embed_literals,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::SourceLiteral,
            &body.source_literals,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::MemoryOperation,
            &body.memory_operations,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::RuntimeOperation,
            &body.runtime_operations,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::PlatformOperation,
            &body.platform_operations,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::RuntimeMachineOperation,
            &body.runtime_machine_operations,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::Reflection,
            &body.reflections,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::ForeignCall,
            &body.foreign_calls,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::Assembly,
            &body.assembly,
            |plan| plan.expression.0,
        );
        append_plan_index(&mut plan_order, PlanKind::Pattern, &body.patterns, |plan| {
            plan.pattern.0
        });
        append_plan_index(
            &mut plan_order,
            PlanKind::Adjustment,
            &body.adjustments,
            |plan| plan.expression.0,
        );
        append_plan_index(
            &mut plan_order,
            PlanKind::Formatting,
            &body.formatting,
            |plan| plan.part,
        );
        plan_order.sort_unstable_by_key(|entry| (entry.key, entry.kind, entry.index));
        Self {
            body,
            bindings,
            dispatch_order,
            plan_order,
        }
    }

    fn plan<'a, T>(&self, plans: &'a [T], kind: PlanKind, key: u32) -> Option<&'a T> {
        let position = self
            .plan_order
            .partition_point(|entry| (entry.key, entry.kind) < (key, kind));
        let entry = self.plan_order.get(position)?;
        if entry.key == key && entry.kind == kind {
            Some(&plans[entry.index])
        } else {
            None
        }
    }

    fn ty(&self, expression: ast::ExprId) -> Option<&'m Ty> {
        self.body
            .expressions
            .binary_search_by_key(&expression.0, |(id, _)| id.0)
            .ok()
            .map(|index| &self.body.expressions[index].1)
    }
}

struct Inherited {
    slot: usize,
    owner: hir::DefId,
    local: hir::LocalId,
    read: bool,
    written: bool,
    coroutine: bool,
}

struct BodyBuilder<'b, 'f, 'm, 'a> {
    compiler: &'b mut Builder<'m, 'a>,
    facts: &'f Facts<'m>,
    module: usize,
    output: hir::Owner,
    expressions: Vec<Option<hir::Expression>>,
    statements: Vec<Option<hir::Statement>>,
    patterns: Vec<Option<hir::Pattern>>,
    adjustments: Vec<Vec<hir::Adjustment>>,
    expression_map: Vec<Option<hir::ExprId>>,
    statement_map: Vec<Option<hir::StmtId>>,
    dispatch_map: Vec<Option<u32>>,
    slots: Vec<Option<hir::LocalId>>,
    // 与 output.locals 等长；源码 local 保存 checker 槽，合成 local 为 None。
    local_sources: Vec<Option<usize>>,
    names: BTreeMap<&'m str, hir::LocalId>,
    scope: hir::ScopeId,
    loops: Vec<hir::ScopeId>,
    tries: Vec<hir::ScopeId>,
    unsafe_depth: usize,
    pending_plans: Vec<cleanup::PendingPlan>,
    /// 每个 scope 的最近 `(已注册数, unwind 计划)`；scope 编号稠密。
    unwind_plans: Vec<Option<(usize, u32)>>,
}

impl<'m, 'a> Builder<'m, 'a> {
    pub(super) fn lower_owners(&mut self, range: std::ops::Range<usize>) -> Result<(), Diagnostic> {
        for checked in &self.checked.bodies {
            let module = checked.definition.module;
            let item = &self.model.modules[module].arena.items[checked.definition.item.0 as usize];
            let (function, expression) = match item.kind {
                ast::ItemKind::Function(function) => (
                    Some(function),
                    body_expression(self.model.modules[module].arena.fns[function.0 as usize].body),
                ),
                ast::ItemKind::Const { value, .. } => (None, value),
                ast::ItemKind::Static { value, .. } => (None, Some(value)),
                ast::ItemKind::GlobalAsm { template } => (None, Some(template)),
                _ => continue,
            };
            let Some(expression) = expression else {
                continue;
            };
            let definition = self.identities.item(checked.definition);
            // 物化片段已带内建 owner 的完整 HIR 体，只对用户 owner 做 lowering。
            if !range.contains(&definition.index()) {
                continue;
            }
            let facts = Facts::new(checked);
            self.lower_owner(&facts, definition, module, function, expression, Vec::new())?;
        }
        Ok(())
    }

    fn lower_owner(
        &mut self,
        facts: &Facts<'m>,
        definition: hir::DefId,
        module: usize,
        function: Option<ast::FnId>,
        expression: ast::ExprId,
        inherited: Vec<Inherited>,
    ) -> Result<(), Diagnostic> {
        if self.owner_index[definition.index()].is_some() {
            return Ok(());
        }
        let span = function.map_or_else(
            || {
                self.model.modules[module].arena.exprs[expression.0 as usize]
                    .span
                    .clone()
            },
            |function| {
                self.model.modules[module].arena.fns[function.0 as usize]
                    .span
                    .clone()
            },
        );
        let mut body = BodyBuilder::new(self, facts, definition, module, &span)?;
        for capture in inherited {
            body.capture(capture)?;
        }
        if let Some(function) = function {
            body.parameters(function)?;
        }
        body.output.body = if body.compiler.output.definitions[definition.index()].kind
            == hir::DefinitionKind::GlobalAsm
        {
            let id = body.reserve(&Ty::Unit)?;
            body.expression_map[expression.0 as usize] = Some(id);
            let kind = body.assembly(expression)?;
            body.set_expression(id, kind, hir::ScopeId(0), &span, hir::Effects::UNSAFE)?;
            id
        } else {
            body.expression(expression)?
        };
        let owner = body.finish()?;
        let position = self.output.owners.len();
        self.output.owners.push(owner);
        self.owner_index[definition.index()] = Some(position);
        Ok(())
    }
}

impl<'b, 'f, 'm, 'a> BodyBuilder<'b, 'f, 'm, 'a> {
    fn new(
        compiler: &'b mut Builder<'m, 'a>,
        facts: &'f Facts<'m>,
        definition: hir::DefId,
        module: usize,
        span: &Span,
    ) -> Result<Self, Diagnostic> {
        let location = identity::location(compiler.sources, span)?;
        let output = hir::Owner {
            definition,
            parameters: Vec::new().into(),
            body: hir::ExprId(0),
            expressions: Vec::new().into(),
            expression_types: Vec::new().into(),
            statements: Vec::new().into(),
            patterns: Vec::new().into(),
            locals: Vec::new().into(),
            scopes: vec![hir::Scope {
                parent: None,
                kind: hir::ScopeKind::Function,
                location,
                unwind_plan: 0,
            }]
            .into(),
            expression_ids: Vec::new().into(),
            statement_ids: Vec::new().into(),
            pattern_ids: Vec::new().into(),
            scope_ids: Vec::new().into(),
            arms: Vec::new().into(),
            select_arms: Vec::new().into(),
            fields: Vec::new().into(),
            pattern_fields: Vec::new().into(),
            string_parts: Vec::new().into(),
            dispatches: Vec::new().into(),
            adjustments: Vec::new().into(),
            checks: Vec::new().into(),
            captures: Vec::new().into(),
            cleanup: Vec::new().into(),
            cleanup_plans: Vec::new().into(),
            cleanup_actions: Vec::new().into(),
            return_plan: 0,
            assembly: Vec::new().into(),
            variadic_calls: Vec::new().into(),
            borrow_constraints: Vec::new().into(),
            input_fingerprint: compiler.checked.input_fingerprint,
            foreign_calls: Vec::new().into(),
            expression_inputs: Vec::new().into(),
        };
        let expression_map = vec![None; compiler.model.modules[module].arena.exprs.len()];
        let statement_map = vec![None; compiler.model.modules[module].arena.stmts.len()];
        let slots = vec![None; facts.body.slots.len()];
        let dispatch_map = vec![None; facts.body.dispatches.len()];
        let mut builder = Self {
            compiler,
            facts,
            module,
            output,
            expressions: Vec::new(),
            statements: Vec::new(),
            patterns: Vec::new(),
            adjustments: Vec::new(),
            expression_map,
            statement_map,
            dispatch_map,
            slots,
            local_sources: Vec::new(),
            names: BTreeMap::new(),
            scope: hir::ScopeId(0),
            loops: Vec::new(),
            tries: Vec::new(),
            unsafe_depth: 0,
            pending_plans: Vec::new(),
            unwind_plans: Vec::new(),
        };
        // 函数作用域的入口 Unwind 计划固定占用编号 0。
        builder.request_plan(hir::ExitKind::Unwind(hir::ScopeId(0)), hir::ScopeId(0))?;
        Ok(builder)
    }

    fn finish(mut self) -> Result<hir::Owner, Diagnostic> {
        debug_assert_eq!(self.local_sources.len(), self.output.locals.len());
        self.lower_plans()?;
        self.output.return_plan = self.request_plan(hir::ExitKind::Return, hir::ScopeId(0))?;
        self.materialize_plans()?;
        for (expression, adjustments) in self.expressions.iter_mut().zip(self.adjustments) {
            let start = checked_id(self.output.adjustments.len())?;
            self.output.adjustments.extend(adjustments);
            expression
                .as_mut()
                .ok_or_else(|| {
                    Diagnostic::error(DiagnosticCode::InvalidType, "HIR 表达式尚未完成形成", None)
                })?
                .adjustments = start..checked_id(self.output.adjustments.len())?;
        }
        self.output.expressions = completed(self.expressions, "表达式")?.into();
        self.output.statements = completed(self.statements, "语句")?.into();
        self.output.patterns = completed(self.patterns, "模式")?.into();
        self.output.input_fingerprint = owner_input_fingerprint(
            &self.compiler.output.definitions[self.output.definition.index()].key,
            &self.compiler.checked.input_fingerprint,
        );
        Ok(self.output)
    }

    fn arena(&self) -> &'a ast::AstArena {
        &self.compiler.model.modules[self.module].arena
    }
    fn error(&self, message: &str) -> Diagnostic {
        self.compiler.error(self.output.definition, message)
    }
    fn ty(&self, expression: ast::ExprId) -> Result<&'m Ty, Diagnostic> {
        self.facts
            .ty(expression)
            .ok_or_else(|| self.error("HIR 表达式缺少已检查类型"))
    }
    fn type_id(&mut self, ty: &Ty) -> Result<hir::TypeId, Diagnostic> {
        self.compiler.type_id(ty, self.output.definition)
    }
    fn reserve(&mut self, ty: &Ty) -> Result<hir::ExprId, Diagnostic> {
        let id = hir::ExprId(checked_id(self.expressions.len())?);
        self.expressions.push(None);
        self.adjustments.push(Vec::new());
        let ty = self.type_id(ty)?;
        self.output.expression_types.push(ty);
        self.output.expression_inputs.push(ty);
        Ok(id)
    }
    fn set_expression(
        &mut self,
        id: hir::ExprId,
        kind: hir::ExprKind,
        scope: hir::ScopeId,
        span: &Span,
        effects: u32,
    ) -> Result<(), Diagnostic> {
        let unwind_plan = self.request_plan(hir::ExitKind::Unwind(scope), scope)?;
        self.expressions[id.index()] = Some(hir::Expression {
            kind,
            scope,
            unwind_plan,
            location: identity::location(self.compiler.sources, span)?,
            adjustments: 0..0,
            effects: hir::Effects::new(effects),
        });
        Ok(())
    }
    fn new_scope(&mut self, kind: hir::ScopeKind, span: &Span) -> Result<hir::ScopeId, Diagnostic> {
        let id = hir::ScopeId(checked_id(self.output.scopes.len())?);
        let unwind_plan = self.request_plan(hir::ExitKind::Unwind(id), id)?;
        self.output.scopes.push(hir::Scope {
            parent: Some(self.scope),
            kind,
            location: identity::location(self.compiler.sources, span)?,
            unwind_plan,
        });
        self.scope = id;
        Ok(id)
    }
    fn expression_list(
        &mut self,
        expressions: impl IntoIterator<Item = hir::ExprId>,
    ) -> Result<std::ops::Range<u32>, Diagnostic> {
        let start = checked_id(self.output.expression_ids.len())?;
        self.output.expression_ids.extend(expressions);
        Ok(start..checked_id(self.output.expression_ids.len())?)
    }
    fn local(&mut self, slot: usize) -> Result<hir::LocalId, Diagnostic> {
        if let Some(local) = self.slots[slot] {
            return Ok(local);
        }
        let origin = &self.facts.body.slot_origins[slot];
        let group = &self.facts.bindings[&(origin.name.as_str(), origin.location)];
        let id = hir::LocalId(checked_id(self.output.locals.len())?);
        let ty = self.type_id(&self.facts.body.slots[slot])?;
        let mut storage = 0;
        for &slot in group {
            self.slots[slot] = Some(id);
            storage |= self.facts.body.slot_storage[slot];
        }
        self.output.locals.push(hir::Local {
            name: origin.name.clone(),
            ty,
            location: origin.location,
            storage,
        });
        self.local_sources.push(Some(slot));
        self.names.insert(origin.name.as_str(), id);
        Ok(id)
    }
    fn source_slot(&self, name: &str, span: &Span) -> Result<usize, Diagnostic> {
        self.facts
            .bindings
            .get(&(name, hir::Location::from_span(span)))
            .and_then(|slots| slots.first())
            .copied()
            .ok_or_else(|| self.error("源码绑定没有已检查槽身份"))
    }
    fn capture(&mut self, capture: Inherited) -> Result<(), Diagnostic> {
        let local = self.local(capture.slot)?;
        if let Some(existing) = self
            .output
            .captures
            .iter_mut()
            .find(|entry| entry.local == local)
        {
            existing.read_before_write |= capture.read;
            existing.written |= capture.written;
            existing.coroutine |= capture.coroutine;
        } else {
            self.output.captures.push(hir::Capture {
                local,
                owner: capture.owner,
                source: capture.local,
                read_before_write: capture.read,
                written: capture.written,
                coroutine: capture.coroutine,
            });
        }
        Ok(())
    }
    fn parameters(&mut self, function: ast::FnId) -> Result<(), Diagnostic> {
        let function = &self.arena().fns[function.0 as usize];
        self.unsafe_depth = usize::from(function.unsafety);
        for (offset, parameter) in function
            .params
            .as_slice(&self.arena().params)
            .iter()
            .enumerate()
        {
            if !self.compiler.model.modules[self.module]
                .configured
                .param_active(function.params.start as usize + offset)
            {
                continue;
            }
            if let Some(pattern) = parameter.pat {
                let pattern = self.bind_pattern(pattern)?;
                self.output.parameters.push(pattern);
            } else if let Some(name) = parameter.variadic_name {
                let name = self.compiler.model.name(self.module, name);
                let slot = self.source_slot(name, &parameter.span)?;
                let local = self.local(slot)?;
                let id = hir::PatternId(checked_id(self.patterns.len())?);
                self.patterns.push(Some(hir::Pattern {
                    location: identity::location(self.compiler.sources, &parameter.span)?,
                    ty: self.output.locals[local.index()].ty,
                    kind: hir::PatternKind::Bind(local),
                }));
                self.output.parameters.push(id);
            }
        }
        if self.compiler.output.definitions[self.output.definition.index()].track_caller {
            self.caller_params(&function.span)?;
        }
        Ok(())
    }

    /// `#[track_caller]` 函数追加三个隐藏形参（file/line/column），调用方在
    /// 实参尾部压入调用点位置；取址或 fn 指针调用时无处可传，规范判错。
    fn caller_params(&mut self, span: &Span) -> Result<(), Diagnostic> {
        for (name, ty) in [
            ("__caller_location_file", Ty::String),
            ("__caller_location_line", Ty::int()),
            ("__caller_location_column", Ty::int()),
        ] {
            let ty = self.type_id(&ty)?;
            let location = identity::location(self.compiler.sources, span)?;
            let local = hir::LocalId(checked_id(self.output.locals.len())?);
            self.output.locals.push(hir::Local {
                name: name.to_string(),
                ty,
                location,
                storage: 0,
            });
            self.local_sources.push(None);
            let pattern = hir::PatternId(checked_id(self.patterns.len())?);
            self.patterns.push(Some(hir::Pattern {
                location,
                ty,
                kind: hir::PatternKind::Bind(local),
            }));
            self.output.parameters.push(pattern);
        }
        Ok(())
    }

    /// owner 是 `#[track_caller]` 时返回其隐藏位置形参（file/line/column）。
    pub(super) fn caller_params_locals(&self) -> Option<[hir::LocalId; 3]> {
        if !self.compiler.output.definitions[self.output.definition.index()].track_caller {
            return None;
        }
        let mut locals = Vec::with_capacity(3);
        for &pattern in self.output.parameters.iter().rev() {
            let Some(hir::Pattern {
                kind: hir::PatternKind::Bind(local),
                ..
            }) = self.patterns[pattern.index()]
            else {
                continue;
            };
            locals.push(local);
            if locals.len() == 3 {
                break;
            }
        }
        locals.reverse();
        <[hir::LocalId; 3]>::try_from(locals).ok()
    }

    /// 合成一个 HIR 表达式（隐藏实参/`caller()` 字段），不走 AST 映射。
    pub(super) fn caller_arg(
        &mut self,
        ty: hir::TypeId,
        kind: hir::ExprKind,
        span: &Span,
    ) -> Result<hir::ExprId, Diagnostic> {
        let id = hir::ExprId(checked_id(self.expressions.len())?);
        self.expressions.push(None);
        self.adjustments.push(Vec::new());
        self.output.expression_types.push(ty);
        self.output.expression_inputs.push(ty);
        self.set_expression(id, kind, self.scope, span, 0)?;
        Ok(id)
    }
}

fn completed<T>(nodes: Vec<Option<T>>, kind: &str) -> Result<Vec<T>, Diagnostic> {
    nodes
        .into_iter()
        .map(|node| {
            node.ok_or_else(|| {
                Diagnostic::error(
                    DiagnosticCode::InvalidType,
                    format!("HIR {kind}尚未完成形成"),
                    None,
                )
            })
        })
        .collect()
}

fn body_expression(body: ast::FnBody) -> Option<ast::ExprId> {
    match body {
        ast::FnBody::Block(expression) | ast::FnBody::Eq(expression) => Some(expression),
        ast::FnBody::None => None,
    }
}
