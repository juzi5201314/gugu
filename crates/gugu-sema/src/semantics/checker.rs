//! 局部槽按声明分配，名称环境仅保存当前可见槽；分支按可达前驱交集合流。
use super::super::{ast::*, intern::Symbol};
use super::{
    model::{DefRef, Model, Ty},
    patterns,
};
use crate::{Diagnostic, DiagnosticCode, Span, TargetName};
use std::collections::{BTreeMap, BTreeSet};
mod array_init;
mod assembly;
mod atomic;
mod borrow;
mod calls;
mod captures;
pub(super) mod constant_types;
mod construct;
mod conversion;
mod defer;
mod expr;
mod fields;
mod flow;
mod foreign;
mod formatting;
mod generics;
mod inference;
mod machine;
mod memory;
mod methods;
pub(super) mod must_use;
mod opaque;
mod operations;
mod packs;
mod platform;
mod reflection;
mod runtime;
mod source;
mod spelling;
pub(super) use spelling::unique as unique_spelling;

#[derive(Clone)]
struct State {
    names: BTreeMap<Symbol, usize>,
    initialized: Vec<bool>,
    maybe_initialized: Vec<bool>,
    callables: Vec<Vec<super::model::CallableId>>,
    cleanup_paths: BTreeMap<usize, CleanupPath>,
    reachable: bool,
}
#[derive(Clone)]
struct CleanupPath {
    initialized: Vec<bool>,
    maybe_initialized: Vec<bool>,
    callables: Vec<Vec<super::model::CallableId>>,
    mandatory: bool,
}
struct Slot {
    ty: Ty,
    must_use_result: bool,
    storage: u8,
    name: Symbol,
    location: crate::hir::Location,
}
struct LoopState {
    entry_slots: usize,
    back_edges: Vec<State>,
    pack: bool,
    values: Vec<Ty>,
    exits: Vec<State>,
    value_allowed: bool,
    cleanup_floor: usize,
}
struct TryState {
    ty: Ty,
    failures: Vec<State>,
    cleanup_floor: usize,
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum RelationPhase {
    BeforeArguments,
    Check,
}
struct Checker<'m, 'a> {
    model: &'m Model<'a>,
    module: usize,
    target: TargetName,
    slots: Vec<Slot>,
    state: State,
    errors: Vec<Diagnostic>,
    return_ty: Ty,
    loops: Vec<LoopState>,
    pack_elements: BTreeMap<String, String>,
    tries: Vec<TryState>,
    vars: Vec<Option<Ty>>,
    failed_inputs: Vec<u32>,
    number_kinds: Vec<inference::NumberKind>,
    literals: Vec<(Ty, LitKind, bool, Span)>,
    unsafe_depth: usize,
    dependencies: Vec<DefRef>,
    expressions: Vec<(ExprId, Ty)>,
    local_statics: Vec<super::output::LocalStatic>,
    defers: Vec<defer::Deferred>,
    cleanup_plan: Vec<super::output::CleanupRegistration>,
    cleanup_phase: Option<defer::Phase>,
    discarded_expression: Option<ExprId>,
    runtime_checks: Vec<super::output::RuntimeCheck>,
    capture_frames: Vec<captures::CaptureFrame>,
    capture_plans: Vec<super::output::CapturePlan>,
    pattern_plans: Vec<super::output::PatternPlan>,
    variadic_calls: Vec<super::output::VariadicCall>,
    callable_bounds: BTreeMap<String, Ty>,
    callable_constraints: Vec<(Ty, Ty, Span)>,
    expression_callables: BTreeMap<u32, Vec<super::model::CallableId>>,
    trait_constraints: Vec<(super::traits::Obligation, Vec<super::traits::Obligation>)>,
    dispatches: Vec<super::output::Dispatch>,
    hidden_candidates: Vec<(u32, Vec<Ty>, Ty)>,
    adjustments: Vec<super::output::TypeAdjustment>,
    reflections: Vec<super::output::Reflection>,
    formatting: Vec<super::output::FormattingPart>,
    memory_operations: Vec<super::output::MemoryOperation>,
    runtime_operations: Vec<super::output::RuntimeOperation>,
    platform_operations: Vec<super::output::PlatformOperation>,
    runtime_machine_operations: Vec<super::output::RuntimeMachineOperation>,
    foreign_calls: Vec<super::foreign::ForeignCall>,
    call_site: Option<ExprId>,
    current_function: Option<FnId>,
    assembly: Vec<super::assembly::AssemblyPlan>,
    borrow_checks: Vec<super::borrow::BorrowCheck>,
    slot_reads: Vec<bool>,
    local_uses: Vec<crate::hir::Location>,
    must_use_calls: BTreeSet<u32>,
    must_use_sites: Vec<super::output::MustUseSite>,
    source_literals: Vec<super::output::SourceLiteral>,
    embed_literals: Vec<super::output::EmbedLiteral>,
    format_traits: Vec<formatting::PendingFormat>,
    array_init_loops: Vec<super::output::ArrayInitLoop>,
    cleanup_array_writes: BTreeMap<u32, BTreeSet<u32>>,
    active_array_inits: Vec<array_init::ActiveInit>,
}

pub(super) fn check(
    model: &mut Model<'_>,
    sources: &crate::SourceMap,
    installed: Option<&crate::sema_prefix::SemaPrefix>,
    target: TargetName,
) -> Result<super::output::CheckedSemantics, Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut bodies = Vec::new();
    let mut hidden_types = vec![None; model.opaques.definitions.len()];
    // 内建隐藏类型必须先就位：用户 body 的推断会读到它们。
    if let Some(prefix) = installed {
        for (slot, value) in hidden_types
            .iter_mut()
            .zip(prefix.checked().hidden_types.iter())
        {
            slot.clone_from(value);
        }
    }
    let mut dependencies: Vec<Vec<Vec<DefRef>>> = model
        .modules
        .iter()
        .map(|m| vec![Vec::new(); m.arena.items.len()])
        .collect();
    for (module, parsed) in model.modules.iter().enumerate() {
        // 物化覆盖的内建模块的 body 结果直取前缀，只对用户模块做类型检查。
        if installed.is_some_and(|prefix| prefix.covers_module(&parsed.path)) {
            continue;
        }
        for (index, item) in parsed.arena.items.iter().enumerate() {
            if !parsed.configured.item_active(ItemId(index as u32)) {
                continue;
            }
            let mut checker = Checker::new(model, module, target);
            checker.check_item(&item.kind);
            checker.finish_inference();
            checker.finish_hidden(&mut hidden_types);
            if checker.vars.iter().any(Option::is_none) {
                checker.error(
                    DiagnosticCode::InvalidType,
                    "声明中的类型变量未能唯一收敛",
                    item.span.clone(),
                );
            }
            checker.expressions.sort_by_key(|(id, _)| id.0);
            checker.expressions.dedup_by_key(|(id, _)| id.0);
            if let ItemKind::Function(function) = item.kind {
                checker.finish_native_checks(function);
            }
            checker.finish_must_use();
            checker.finish_cleanup_diagnostics();
            checker.local_uses.sort_unstable();
            checker.local_uses.dedup();
            let expressions = checker.expressions;
            let mut slots = Vec::with_capacity(checker.slots.len());
            let mut slot_storage = Vec::with_capacity(checker.slots.len());
            let mut slot_origins = Vec::with_capacity(checker.slots.len());
            for slot in checker.slots {
                slots.push(slot.ty);
                slot_storage.push(slot.storage);
                slot_origins.push(super::output::SlotOrigin {
                    name: model.name(module, slot.name).to_owned(),
                    location: slot.location,
                });
            }
            bodies.push(super::output::CheckedBody {
                definition: DefRef {
                    module,
                    item: ItemId(u32::try_from(index).expect("arena 项编号")),
                },
                expressions,
                slots,
                local_statics: checker.local_statics,
                cleanup: checker.cleanup_plan,
                runtime_checks: checker.runtime_checks,
                patterns: checker.pattern_plans,
                captures: checker.capture_plans,
                slot_storage,
                slot_origins,
                slot_reads: checker.slot_reads,
                local_uses: checker.local_uses,
                variadic_calls: checker.variadic_calls,
                dispatches: checker.dispatches,
                adjustments: checker.adjustments,
                reflections: checker.reflections,
                formatting: checker.formatting,
                memory_operations: checker.memory_operations,
                runtime_operations: checker.runtime_operations,
                platform_operations: checker.platform_operations,
                runtime_machine_operations: checker.runtime_machine_operations,
                foreign_calls: checker.foreign_calls,
                assembly: checker.assembly,
                borrow_checks: checker.borrow_checks,
                must_use: checker.must_use_sites,
                source_literals: checker.source_literals,
                embed_literals: checker.embed_literals,
                array_init_loops: checker.array_init_loops,
            });
            dependencies[module][index] = checker.dependencies;
            errors.extend(checker.errors);
        }
    }
    for (id, hidden) in hidden_types.iter().enumerate() {
        if hidden.is_none() && model.opaque_requires_definition(id as u32) {
            errors.push(Diagnostic::error(
                DiagnosticCode::InvalidType,
                "隐藏类型未能唯一形成",
                Some(model.opaque_span(id as u32).clone()),
            ));
        }
    }
    let mut initialization = match super::initialization::plan(model, &dependencies) {
        Ok(plan) => plan,
        Err(found) => {
            errors.extend(found);
            Vec::new()
        }
    };
    let initialization = if let Some(prefix) = installed {
        // 内建模块未参与检查：初始化计划与 body 结果按前缀补齐，用户部分按定义序追加。
        let materialized = |definition: super::DefRef| {
            prefix.covers_module(&model.modules[definition.module].path)
        };
        initialization.retain(|entry| !materialized(entry.definition));
        let mut merged = prefix.checked().initialization.clone();
        merged.extend(initialization);
        merged
    } else {
        initialization.into()
    };
    if errors.is_empty() {
        let bodies = if let Some(prefix) = installed {
            let mut merged = prefix.checked().bodies.clone();
            merged.extend(bodies);
            merged
        } else {
            bodies.into()
        };
        let output = super::output::CheckedSemantics {
            early_constants: Default::default(),
            bodies,
            initialization,
            input_fingerprint: [0; 32],
            hidden_types,
            foreign_definitions: model.foreign.definitions.clone(),
            linkage: model.foreign.linkage.clone(),
        };
        output.verify(model, sources).map_err(|error| vec![error])?;
        Ok(output)
    } else {
        model.constant_types.finish(&bodies);
        let diagnostics = super::comptime::call_diagnostics(model, &bodies);
        Err(if diagnostics.is_empty() {
            errors
        } else {
            diagnostics
        })
    }
}

impl<'m, 'a> Checker<'m, 'a> {
    fn check_item(&mut self, kind: &ItemKind) {
        match *kind {
            ItemKind::Function(id) => {
                self.function(id, None);
            }
            ItemKind::Const {
                ty,
                value: Some(value),
            } => {
                let expected = ty.map(|ty| self.form(ty));
                self.expression(value, expected.as_ref());
            }
            ItemKind::Static { ty, value } => {
                let expected = self.form(ty);
                self.expression(value, Some(&expected));
            }
            ItemKind::GlobalAsm { template } => self.global_asm(template),
            _ => {}
        }
    }

    fn new(model: &'m Model<'a>, module: usize, target: TargetName) -> Self {
        Self {
            model,
            module,
            target,
            slots: Vec::new(),
            state: State {
                names: BTreeMap::new(),
                cleanup_paths: BTreeMap::new(),
                initialized: Vec::new(),
                maybe_initialized: Vec::new(),
                callables: Vec::new(),
                reachable: true,
            },
            errors: Vec::new(),
            return_ty: Ty::Unit,
            loops: Vec::new(),
            tries: Vec::new(),
            vars: Vec::new(),
            failed_inputs: Vec::new(),
            number_kinds: Vec::new(),
            literals: Vec::new(),
            unsafe_depth: 0,
            dependencies: Vec::new(),
            expressions: Vec::new(),
            local_statics: Vec::new(),
            defers: Vec::new(),
            cleanup_plan: Vec::new(),
            cleanup_phase: None,
            discarded_expression: None,
            runtime_checks: Vec::new(),
            pattern_plans: Vec::new(),
            capture_frames: Vec::new(),
            capture_plans: Vec::new(),
            variadic_calls: Vec::new(),
            callable_bounds: BTreeMap::new(),
            callable_constraints: Vec::new(),
            expression_callables: BTreeMap::new(),
            trait_constraints: Vec::new(),
            dispatches: Vec::new(),
            hidden_candidates: Vec::new(),
            adjustments: Vec::new(),
            reflections: Vec::new(),
            formatting: Vec::new(),
            memory_operations: Vec::new(),
            runtime_operations: Vec::new(),
            platform_operations: Vec::new(),
            runtime_machine_operations: Vec::new(),
            foreign_calls: Vec::new(),
            call_site: None,
            current_function: None,
            assembly: Vec::new(),
            borrow_checks: Vec::new(),
            slot_reads: Vec::new(),
            local_uses: Vec::new(),
            must_use_calls: BTreeSet::new(),
            must_use_sites: Vec::new(),
            source_literals: Vec::new(),
            embed_literals: Vec::new(),
            format_traits: Vec::new(),
            pack_elements: BTreeMap::new(),
            array_init_loops: Vec::new(),
            cleanup_array_writes: BTreeMap::new(),
            active_array_inits: Vec::new(),
        }
    }
    fn arena(&self) -> &'a AstArena {
        &self.model.modules[self.module].arena
    }
    fn error(&mut self, code: DiagnosticCode, message: impl Into<String>, span: Span) {
        self.errors
            .push(Diagnostic::error(code, message, Some(span)));
    }
    fn form(&mut self, id: TyId) -> Ty {
        if self.arena().tys[usize::try_from(id.0).expect("类型下标")].kind == TyKind::Infer {
            return self.fresh();
        }
        match self.model.form(self.module, id) {
            Ok(ty) => ty,
            Err(error) => {
                self.errors.push(error);
                Ty::Error
            }
        }
    }
    fn fresh(&mut self) -> Ty {
        let id = self.vars.len();
        debug_assert!(id < u32::MAX as usize);
        self.vars.push(None);
        self.number_kinds.push(inference::NumberKind::Any);
        Ty::Var(id as u32)
    }
    fn resolve(&self, ty: &Ty) -> Ty {
        match ty {
            Ty::Var(id) => self
                .vars
                .get(*id as usize)
                .and_then(Option::as_ref)
                .map_or_else(|| ty.clone(), |ty| self.resolve(ty)),
            Ty::Ref(t) => Ty::Ref(Box::new(self.resolve(t))),
            Ty::Ptr(t) => Ty::Ptr(Box::new(self.resolve(t))),
            Ty::Slice(t) => Ty::Slice(Box::new(self.resolve(t))),
            Ty::Array(t, n) => Ty::Array(Box::new(self.resolve(t)), self.resolve_length(n)),
            Ty::Const(n) => Ty::Const(self.resolve_length(n)),
            Ty::Option(t) => Ty::Option(Box::new(self.resolve(t))),
            Ty::Result(t, e) => Ty::Result(Box::new(self.resolve(t)), Box::new(self.resolve(e))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| self.resolve(t)).collect()),
            Ty::Named(i, args) => Ty::Named(*i, args.iter().map(|t| self.resolve(t)).collect()),
            Ty::Opaque(id, arguments) => {
                Ty::Opaque(*id, arguments.iter().map(|ty| self.resolve(ty)).collect())
            }
            Ty::Dyn(interfaces) => Ty::Dyn(
                interfaces
                    .iter()
                    .map(|interface| super::traits::TraitRef {
                        id: interface.id,
                        arguments: interface
                            .arguments
                            .iter()
                            .map(|ty| self.resolve(ty))
                            .collect(),
                    })
                    .collect(),
            ),
            Ty::Function(args, ret) => Ty::Function(
                args.iter().map(|t| self.resolve(t)).collect(),
                Box::new(self.resolve(ret)),
            ),
            Ty::Callable(id, arguments, signature) => Ty::Callable(
                *id,
                arguments.iter().map(|ty| self.resolve(ty)).collect(),
                Box::new(self.resolve(signature)),
            ),
            Ty::Projection(base, interface, name) => Ty::Projection(
                Box::new(self.resolve(base)),
                super::traits::TraitRef {
                    id: interface.id,
                    arguments: interface
                        .arguments
                        .iter()
                        .map(|ty| self.resolve(ty))
                        .collect(),
                },
                name.clone(),
            ),
            Ty::Chan(t) => Ty::Chan(Box::new(self.resolve(t))),
            Ty::Join(t) => Ty::Join(Box::new(self.resolve(t))),
            Ty::MaybeUninit(t) => Ty::MaybeUninit(Box::new(self.resolve(t))),
            _ => ty.clone(),
        }
    }
    fn normalized(&mut self, ty: &Ty) -> Ty {
        self.normalized_in(ty, None)
    }

    fn normalized_in(&mut self, ty: &Ty, scope: Option<&Span>) -> Ty {
        let resolved = self.resolve(ty);
        // 比较类型时会递归检查聚合的各个实参。只在比较投影时读取作用域约束，
        // 例如 Take[I] 的 Iter 实现依赖外层函数声明的 I: Iter。
        let result = if let Some(span) = scope
            && matches!(resolved, Ty::Projection(..))
        {
            self.assumptions(span)
                .and_then(|bounds| self.model.normalize(&resolved, &bounds))
        } else {
            self.model.normalize(&resolved, &[])
        };
        match result {
            Ok(ty) => ty,
            Err(error) => {
                self.errors.push(error);
                Ty::Error
            }
        }
    }
    fn unify(&mut self, actual: &Ty, expected: &Ty, span: &Span) -> Ty {
        self.relate(actual, expected, span, true)
    }

    fn join(&mut self, left: &Ty, right: &Ty, span: &Span) -> Ty {
        if self.resolve(right) == Ty::Never {
            self.resolve(left)
        } else {
            self.unify(left, right, span)
        }
    }

    // 选择方法时，待定的常量仍要按常量形参匹配。只在两个实参槽
    // 真正建立约束时，将常量占位符解开成与数组长度共用的推断变量。
    fn relation_input(&mut self, ty: &Ty, span: &Span) -> Ty {
        match self.normalized_in(ty, Some(span)) {
            Ty::Const(length) => self.length_type(&length),
            ty => ty,
        }
    }

    fn relate(&mut self, actual: &Ty, expected: &Ty, span: &Span, coercion: bool) -> Ty {
        self.relate_in(actual, expected, span, coercion, RelationPhase::Check)
    }

    fn relate_in(
        &mut self,
        actual: &Ty,
        expected: &Ty,
        span: &Span,
        coercion: bool,
        phase: RelationPhase,
    ) -> Ty {
        let a = self.relation_input(actual, span);
        let b = self.relation_input(expected, span);
        if a == Ty::Error || b == Ty::Error {
            // 暂不绑定错误类型：后续实参或返回位置仍能确定该变量。
            if let (Ty::Error, Ty::Var(id)) = (&a, &b) {
                self.failed_inputs.push(*id);
            }
            return Ty::Error;
        }
        if a == b || coercion && a == Ty::Never {
            return b;
        }
        // 不能由 I::Item = int 反推出唯一的 I。只延后这个投影，
        // 让同一返回值的其它位置继续为实参提供类型上下文。
        if phase == RelationPhase::BeforeArguments
            && matches!(a, Ty::Projection(..))
            && a.contains_inference()
        {
            return b;
        }
        if let Some(ty) = self.opaque_relation(&a, &b, span, coercion) {
            return ty;
        }
        match (&a, &b) {
            (Ty::Var(id), ty) | (ty, Ty::Var(id)) => {
                if ty.any_inference(&mut |candidate| candidate == *id) {
                    self.error(
                        DiagnosticCode::InvalidType,
                        "类型变量不能包含自身",
                        span.clone(),
                    );
                    return Ty::Error;
                }
                if !self.constrain_number(*id, ty, span) {
                    return Ty::Error;
                }
                self.vars[usize::try_from(*id).expect("推断下标")] = Some(ty.clone());
                return ty.clone();
            }
            (Ty::Ref(x), Ty::Ref(y))
                if coercion && matches!((&**x, &**y), (Ty::Array(..), Ty::Slice(_))) =>
            {
                let (Ty::Array(t, _), Ty::Slice(u)) = (&**x, &**y) else {
                    unreachable!()
                };
                self.relate_in(t, u, span, false, phase);
                return b;
            }
            (Ty::Ref(x), Ty::Ref(y))
            | (Ty::Ptr(x), Ty::Ptr(y))
            | (Ty::Slice(x), Ty::Slice(y))
            | (Ty::Option(x), Ty::Option(y))
            | (Ty::Chan(x), Ty::Chan(y))
            | (Ty::Join(x), Ty::Join(y))
            | (Ty::MaybeUninit(x), Ty::MaybeUninit(y)) => {
                self.relate_in(x, y, span, false, phase);
                return self.resolve(&b);
            }
            (Ty::Result(x, e), Ty::Result(y, f)) => {
                self.relate_in(x, y, span, false, phase);
                self.relate_in(e, f, span, false, phase);
                return self.resolve(&b);
            }
            (Ty::Array(x, n), Ty::Array(y, m)) => {
                self.relate_in(
                    &self.length_type(n),
                    &self.length_type(m),
                    span,
                    false,
                    phase,
                );
                self.relate_in(x, y, span, false, phase);
                return self.resolve(&b);
            }
            (Ty::Tuple(xs), Ty::Tuple(ys)) if xs.len() == ys.len() => {
                for (x, y) in xs.iter().zip(ys) {
                    self.relate_in(x, y, span, false, phase);
                }
                return self.resolve(&b);
            }
            (Ty::Named(i, xs), Ty::Named(j, ys)) if i == j && xs.len() == ys.len() => {
                for (x, y) in xs.iter().zip(ys) {
                    self.relate_in(x, y, span, false, phase);
                }
                return self.resolve(&b);
            }
            (Ty::Callable(left, args, signature), Ty::Callable(right, wanted, expected))
                if left == right && args.len() == wanted.len() =>
            {
                for (argument, expected) in args.iter().zip(wanted) {
                    self.relate_in(argument, expected, span, false, phase);
                }
                self.relate_in(signature, expected, span, false, phase);
                return self.resolve(&b);
            }
            (Ty::Callable(_, _, signature), Ty::Function(_, _)) if coercion => {
                if self.model.callable_is_unsafe(&a) {
                    self.error(
                        DiagnosticCode::InvalidType,
                        "unsafe 函数项不能擦除成安全 fn 签名",
                        span.clone(),
                    );
                    return Ty::Error;
                }
                self.relate_in(signature, &b, span, true, phase);
                return self.resolve(&b);
            }
            (Ty::Function(xs, x), Ty::Function(ys, y)) if xs.len() == ys.len() => {
                for (x, y) in xs.iter().zip(ys) {
                    self.relate_in(x, y, span, false, phase);
                }
                self.relate_in(x, y, span, coercion, phase);
                return self.resolve(&b);
            }
            _ => {}
        }
        self.error(
            DiagnosticCode::InvalidExpression,
            format!(
                "类型不一致：{} 与 {}",
                self.model.diagnostic_type(&a),
                self.model.diagnostic_type(&b)
            ),
            span.clone(),
        );
        Ty::Error
    }
    fn function(&mut self, id: FnId, expected: Option<&Ty>) -> Ty {
        let outer_function = self.current_function.replace(id);
        self.register_callable_bounds(id);
        self.register_apits(id);
        let f = &self.arena().fns[id.0 as usize];
        let opaque_hint = match expected
            .map(|ty| self.model.opaque_function(ty))
            .transpose()
        {
            Ok(signature) => signature.flatten(),
            Err(error) => {
                self.errors.push(error);
                None
            }
        };
        let expected = opaque_hint.as_ref().or(expected).and_then(Ty::signature);
        self.return_ty = if let Some(ty) = f.return_ty {
            self.form(ty)
        } else if f.name.is_none() {
            expected.map_or_else(
                || {
                    if matches!(f.body, FnBody::Eq(_)) {
                        self.fresh()
                    } else {
                        Ty::Unit
                    }
                },
                |(_, ret)| ret.clone(),
            )
        } else {
            Ty::Unit
        };
        // 无函数体的签名仍检查模式并记录参数名，但不接收实际值，因而也没有丢弃。
        let has_body = f.body != FnBody::None;
        let mut parameters = Vec::new();
        for (offset, param) in f.params.as_slice(&self.arena().params).iter().enumerate() {
            if !self.model.modules[self.module]
                .configured
                .param_active(f.params.start as usize + offset)
            {
                continue;
            }
            let ty = match param.ty {
                Some(id) => self.form(id),
                None if self.model.is_receiver(self.module, param) => self
                    .model
                    .parameters_at(self.module, &f.span)
                    .get("Self")
                    .cloned()
                    .unwrap_or_else(|| {
                        self.error(
                            DiagnosticCode::InvalidDeclaration,
                            "self 只能用于关联方法",
                            param.span.clone(),
                        );
                        Ty::Error
                    }),
                None => expected
                    .and_then(|(params, _)| params.get(parameters.len()))
                    .cloned()
                    .unwrap_or_else(|| self.fresh()),
            };
            if param.variadic {
                let trailing = f
                    .params
                    .as_slice(&self.arena().params)
                    .iter()
                    .enumerate()
                    .skip(offset + 1)
                    .any(|(next, _)| {
                        self.model.modules[self.module]
                            .configured
                            .param_active(f.params.start as usize + next)
                    });
                if trailing
                    || !matches!(&ty, Ty::Ref(inner) if matches!(**inner, Ty::Slice(_)))
                        && !self.is_parameter_pack(id, &ty)
                {
                    self.error(
                        DiagnosticCode::InvalidDeclaration,
                        "变参必须是最后一个参数，类型为切片或类型参数包",
                        param.span.clone(),
                    );
                }
            }
            if !param.variadic && self.is_parameter_pack(id, &ty) {
                self.error(
                    DiagnosticCode::InvalidDeclaration,
                    "类型参数包只能作为变参包使用",
                    param.span.clone(),
                );
            }
            parameters.push(ty.clone());
            if let Some(pat) = param.pat {
                let span = param.span.clone();
                let before = self.slots.len();
                self.bind(pat, &ty, has_body, Some(false));
                if has_body {
                    self.note_unbound_must_use(before, &ty, &span);
                }
            }
            if let Some(name) = param.variadic_name {
                self.slot(name, ty, has_body, &param.span);
            }
        }
        if f.name
            .is_some_and(|name| self.model.name(self.module, name) == "main")
        {
            let valid_ret = self.return_ty == Ty::Unit
                || matches!(&self.return_ty,Ty::Result(t,_) if **t==Ty::Unit);
            if f.params
                .as_slice(&self.arena().params)
                .iter()
                .enumerate()
                .any(|(i, _)| {
                    self.model.modules[self.module]
                        .configured
                        .param_active(usize::try_from(f.params.start).expect("参数下标") + i)
                })
                || !valid_ret
                || f.generics.len != 0
            {
                self.error(
                    DiagnosticCode::InvalidMainSignature,
                    "main 必须无参数、无泛型并返回 () 或 Result[(), E]",
                    f.span.clone(),
                );
            }
        }
        if let FnBody::Block(body) | FnBody::Eq(body) = f.body {
            let expected = self.return_ty.clone();
            let actual = self.expression(body, Some(&expected));
            if f.name.is_none()
                && f.return_ty.is_none()
                && actual == Ty::Never
                && matches!(self.resolve(&self.return_ty), Ty::Var(_) | Ty::Never)
            {
                self.error(
                    DiagnosticCode::InvalidDeclaration,
                    "never 闭包必须显式写出返回类型 !",
                    f.span.clone(),
                );
            }
            self.run_cleanups(0, true);
            self.defers.clear();
            if self.state.reachable {
                self.require_value_captures(body);
            }
        }
        self.current_function = outer_function;
        Ty::Function(parameters, Box::new(self.return_ty.clone()))
    }
    fn slot(&mut self, name: Symbol, ty: Ty, initialized: bool, span: &Span) {
        self.array_init_binding(name);
        let id = self.slots.len();
        self.slots.push(Slot {
            ty,
            must_use_result: false,
            storage: 0,
            name,
            location: crate::hir::Location::from_span(span),
        });
        self.state.initialized.resize(id + 1, false);
        self.state.maybe_initialized.resize(id + 1, false);
        self.state.callables.resize_with(id + 1, Vec::new);
        self.initialize(id, initialized);
        self.state.names.insert(name, id);
        self.slot_reads.push(false);
    }
    fn initialize(&mut self, slot: usize, value: bool) {
        if value {
            self.capture_slot(slot, false);
        }
        self.state.initialized[slot] = value;
        self.state.maybe_initialized[slot] = value;
        for path in self.state.cleanup_paths.values_mut() {
            path.initialized.resize(self.slots.len(), false);
            path.initialized[slot] = value;
            path.maybe_initialized.resize(self.slots.len(), false);
            path.maybe_initialized[slot] = value;
        }
    }
    fn assign_callables(&mut self, slot: usize, origins: Vec<super::model::CallableId>) {
        for path in self.state.cleanup_paths.values_mut() {
            path.callables.resize_with(self.slots.len(), Vec::new);
            path.callables[slot].clone_from(&origins);
        }
        self.state.callables[slot] = origins;
    }
    fn bind(&mut self, pat: PatId, ty: &Ty, initialized: bool, refutable: Option<bool>) -> bool {
        let ty = if refutable == Some(true) {
            self.pattern_type(ty)
        } else {
            self.resolve(ty)
        };
        let recovering = ty == Ty::Error && self.has_errors();
        match patterns::check(self.model, self.module, pat, &ty, recovering) {
            Ok(result) => {
                if !recovering && refutable.is_some_and(|required| required == result.irrefutable) {
                    self.error(
                        DiagnosticCode::InvalidPattern,
                        if result.irrefutable {
                            "此处必须使用可驳模式"
                        } else {
                            "此处必须使用不可驳模式"
                        },
                        self.arena().pats[pat.0 as usize].span.clone(),
                    );
                }
                let start = self.slots.len();
                for binding in result.bindings {
                    debug_assert!(binding.span.start() <= binding.span.end());
                    self.slot(binding.name, binding.ty, initialized, &binding.span);
                }
                self.pattern_plans.push(super::output::PatternPlan {
                    pattern: pat,
                    ty,
                    bound_slots: start..self.slots.len(),
                    irrefutable: result.irrefutable,
                });
                result.irrefutable
            }
            Err(invalid) => {
                self.errors.extend(invalid.errors);
                // 只保留模式检查已经识别的名字，不为无效模式建立匹配计划。
                // 后续读到的是错误占位，而不是同名的外层槽。
                for binding in invalid.bindings {
                    self.slot(binding.name, Ty::Error, initialized, &binding.span);
                }
                false
            }
        }
    }
    fn registering_cleanup(&self) -> bool {
        matches!(self.cleanup_phase, Some(defer::Phase::Register))
    }

    fn reads_uninitialized(&self, slot: usize) -> bool {
        // 注册时只定型；实际读取及闭包的先读后写要求在各条退出路径上检查。
        self.state.reachable
            && !self.registering_cleanup()
            && self.state.initialized.get(slot) != Some(&true)
    }

    fn local(&mut self, name: Symbol, read: bool, span: &Span) -> Option<Ty> {
        let id = *self.state.names.get(&name)?;
        self.local_uses.push(crate::hir::Location::from_span(span));
        if read {
            self.slot_reads[id] = true;
        }
        let read = read && !matches!(self.resolve(&self.slots[id].ty), Ty::MaybeUninit(_));
        let captured = self.capture_slot(id, read);
        if read && !captured && self.reads_uninitialized(id) {
            self.error(
                DiagnosticCode::InvalidDeclaration,
                "读取未初始化的局部槽",
                span.clone(),
            );
        }
        Some(self.resolve(&self.slots[id].ty))
    }
}
