use super::super::super::ast::{AstRange, BinOp, ExprId, ExprKind, GenericArg, ItemKind, PathId};
use super::super::model::Ty;
use super::super::traits::{MemberKind, Method, Obligation, TraitRef};
use super::Checker;
use crate::{Diagnostic, DiagnosticCode, Span};

#[cfg(test)]
mod tests;

impl Checker<'_, '_> {
    // 正常调用和拼写候选共用同一套逐层查找及约束错误优先级。
    pub(super) fn probe_receiver<'t>(
        &self,
        mut target: &'t Ty,
        interface: Option<&TraitRef>,
        name: &str,
        assumptions: &[Obligation],
    ) -> (&'t Ty, u32, Result<Option<Method>, Diagnostic>) {
        let mut dereferences = 0;
        let mut missing_bound = None;
        let selected = loop {
            let candidate = self.model.probe_method(
                self.module,
                target,
                interface,
                name,
                assumptions,
                &mut missing_bound,
            );
            if !matches!(candidate, Ok(None)) {
                break candidate;
            }
            let Ty::Ref(inner) = target else {
                break missing_bound.map_or(Ok(None), Err);
            };
            target = inner;
            dereferences += 1;
        };
        (target, dereferences, selected)
    }

    pub(super) fn method_call(
        &mut self,
        callee: ExprId,
        type_args: AstRange<GenericArg>,
        args: &[ExprId],
        expected: Option<&Ty>,
        explicit: Option<Ty>,
    ) -> Option<Ty> {
        let expression = &self.arena().exprs[callee.0 as usize];
        let (ty, interface, name, receiver) = match expression.kind {
            ExprKind::Field { base, name } => {
                let ty = self.expression(base, None);
                (
                    ty,
                    None,
                    self.model.name(self.module, name).to_owned(),
                    true,
                )
            }
            ExprKind::Path(path) => {
                let segments = self.arena().paths[path.0 as usize]
                    .segments
                    .as_slice(&self.arena().segments);
                if !self.arena().may_dispatch_method(callee) {
                    return None;
                }
                let last = segments.last().expect("非空路径");
                let name = self.model.name(self.module, last.name).to_owned();
                if !last.colon {
                    let parts = self.model.path(self.module, path);
                    let local = crate::ast::PathSegment::local_root(segments)
                        .and_then(|first| self.local(first.name, true, &expression.span));
                    let local_root = local.is_some();
                    let mut ty = match local {
                        Some(ty) => ty,
                        None => self.value_receiver(
                            path,
                            &parts[..parts.len() - 1],
                            &segments[..segments.len() - 1],
                        )?,
                    };
                    if local_root {
                        for segment in &segments[1..segments.len() - 1] {
                            ty = self.field(
                                &ty,
                                self.model.name(self.module, segment.name),
                                &segment.span,
                            );
                        }
                    }
                    (ty, None, name, true)
                } else {
                    let parts = self.model.path(self.module, path);
                    let prefix = &parts[..parts.len() - 1];
                    let definition = self.model.resolve_type(self.module, prefix).ok();
                    let interface =
                        self.model
                            .traits
                            .interfaces
                            .iter()
                            .enumerate()
                            .find(|(_, t)| match t.definition {
                                Some(def) => Some(def) == definition,
                                None => prefix.len() == 1 && t.name == prefix[0],
                            });
                    if let Some((id, _)) = interface {
                        // 构造器探测已经检查过类型前缀。保留原错误，不重复形成同一批类型实参。
                        if explicit == Some(Ty::Error) {
                            self.unmatched_arguments(args);
                            return Some(Ty::Error);
                        }
                        let arguments = segments[segments.len() - 2]
                            .args
                            .as_slice(&self.arena().generic_args)
                            .iter()
                            .map(|arg| self.model.form_argument(self.module, *arg))
                            .collect::<Result<Vec<_>, _>>();
                        let arguments = match arguments {
                            Ok(args) => args,
                            Err(error) => {
                                self.errors.push(error);
                                self.unmatched_arguments(args);
                                return Some(Ty::Error);
                            }
                        };
                        if arguments.len() != self.model.traits.interfaces[id].parameters.len() {
                            self.error(
                                DiagnosticCode::InvalidExpression,
                                "UFCS trait 实参数量不符",
                                expression.span.clone(),
                            );
                            self.unmatched_arguments(args);
                            return Some(Ty::Error);
                        }
                        let interface = TraitRef { id, arguments };
                        let receiver = self.model.traits.interfaces[id]
                            .members
                            .get(&name)
                            .is_some_and(|member| {
                                matches!(member.kind, MemberKind::Method { receiver: true, .. })
                            });
                        let self_ty = if receiver {
                            args.first().map(|&first| self.expression(first, None))
                        } else {
                            expected.cloned().or_else(|| {
                                let mut candidates =
                                    self.model.traits.implementations.iter().filter(
                                        |implementation| {
                                            implementation.interface.as_ref() == Some(&interface)
                                                && implementation.parameters.is_empty()
                                                && !implementation.negative
                                        },
                                    );
                                let first = candidates.next()?;
                                candidates.next().is_none().then(|| first.self_ty.clone())
                            })
                        };
                        let Some(self_ty) = self_ty else {
                            self.error(
                                DiagnosticCode::InvalidExpression,
                                "trait 关联调用缺少可唯一推断的 Self",
                                expression.span.clone(),
                            );
                            self.unmatched_arguments(args);
                            return Some(Ty::Error);
                        };
                        return Some(self.invoke_method(
                            callee,
                            self_ty,
                            Some(interface),
                            &name,
                            type_args,
                            args,
                            receiver,
                            expected,
                        ));
                    }
                    // 构造器候选已经形成过显式前缀，复用其结果，避免重复推断和重复报错。
                    let ty = explicit.or_else(|| self.type_head(path, &expression.span))?;
                    (ty, None, name, false)
                }
            }
            _ => return None,
        };
        Some(self.invoke_method(
            callee, ty, interface, &name, type_args, args, receiver, expected,
        ))
    }

    fn value_receiver(
        &mut self,
        path: PathId,
        parts: &[&str],
        segments: &[crate::ast::PathSegment],
    ) -> Option<Ty> {
        match self.model.unit_receiver(self.module, path, parts) {
            Ok(Some((ty, _))) => return Some(ty),
            Err(error) => {
                self.errors.push(error);
                return Some(Ty::Error);
            }
            Ok(None) => {}
        }
        let (definition, root_len) = self
            .model
            .value_path_at(self.module, parts, segments)
            .ok()?;
        if !matches!(
            self.model.modules[definition.module].arena.items[definition.item.0 as usize].kind,
            ItemKind::Static { .. } | ItemKind::Const { .. }
        ) {
            return None;
        }
        if !self.dependencies.contains(&definition) {
            self.dependencies.push(definition);
        }
        let mut ty = self.model.value_type(definition).ok()?;
        for segment in &segments[root_len..] {
            ty = self.field(
                &ty,
                self.model.name(self.module, segment.name),
                &segment.span,
            );
        }
        Some(ty)
    }

    fn concurrency_method(
        &mut self,
        callee: ExprId,
        self_ty: &Ty,
        name: &str,
        args: &[ExprId],
    ) -> Option<Ty> {
        let span = self.arena().exprs[callee.0 as usize].span.clone();
        match (self_ty, name) {
            (Ty::Chan(element), "send") => {
                if args.len() == 1 {
                    self.expression(args[0], Some(element));
                } else {
                    self.error(DiagnosticCode::InvalidExpression, "send 需要一个实参", span);
                }
                Some(Ty::Unit)
            }
            (Ty::Chan(element), "recv") if args.is_empty() => {
                Some(Ty::Result(element.clone(), Box::new(Ty::ChanClosed)))
            }
            (Ty::Chan(element), "try_send") => {
                if args.len() == 1 {
                    self.expression(args[0], Some(element));
                } else {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "try_send 需要一个实参",
                        span,
                    );
                }
                Some(Ty::Result(Box::new(Ty::Unit), Box::new(Ty::TrySendErr)))
            }
            (Ty::Chan(element), "try_recv") if args.is_empty() => {
                Some(Ty::Result(element.clone(), Box::new(Ty::TryRecvErr)))
            }
            (Ty::Chan(_), "close") if args.is_empty() => Some(Ty::Unit),
            (Ty::Join(value), "wait") if args.is_empty() => {
                Some(Ty::Result(value.clone(), Box::new(Ty::Panic)))
            }
            (Ty::Chan(_), "recv")
            | (Ty::Chan(_), "try_recv")
            | (Ty::Chan(_), "close")
            | (Ty::Join(_), "wait") => {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "并发方法实参数量不符",
                    span,
                );
                Some(Ty::Error)
            }
            _ => None,
        }
    }

    fn array_slice_len(
        &mut self,
        callee: ExprId,
        self_ty: &Ty,
        name: &str,
        type_args: AstRange<GenericArg>,
        args: &[ExprId],
        receiver: bool,
    ) -> Option<Ty> {
        if name != "len" || !matches!(self_ty.strip_refs(), Ty::Array(_, _) | Ty::Slice(_)) {
            return None;
        }
        let span = &self.arena().exprs[callee.0 as usize].span;
        if type_args.len != 0 {
            self.error(
                DiagnosticCode::InvalidExpression,
                "len 没有类型实参",
                span.clone(),
            );
            return Some(Ty::Error);
        }
        if receiver {
            if !args.is_empty() {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "len 没有值实参",
                    span.clone(),
                );
                return Some(Ty::Error);
            }
        } else if args.len() != 1 {
            self.error(
                DiagnosticCode::InvalidExpression,
                "len 需要一个接收者实参",
                span.clone(),
            );
            return Some(Ty::Error);
        } else {
            let actual = self.expression(args[0], Some(self_ty));
            self.unify(&actual, self_ty, span);
        }
        let param = if matches!(self_ty, Ty::Ref(_)) {
            self_ty.clone()
        } else {
            Ty::Ref(Box::new(self_ty.clone()))
        };
        self.expressions
            .push((callee, Ty::Function(vec![param], Box::new(Ty::int()))));
        Some(Ty::int())
    }

    fn type_head(&mut self, path: PathId, span: &Span) -> Option<Ty> {
        let params = self.model.parameters_at(self.module, span);
        let model = self.model;
        let parts = model.path(self.module, path);
        match model.type_prefix(
            self.module,
            path,
            &parts,
            &params,
            Some(&mut || self.fresh()),
        ) {
            Ok(Some(Ty::Formatter)) => Some(model.formatter_type()),
            Ok(ty) => ty,
            Err(error) => {
                self.errors.push(error);
                Some(Ty::Error)
            }
        }
    }

    pub(super) fn explicit_constructor_type(&mut self, path: PathId, span: &Span) -> Option<Ty> {
        let arena = self.arena();
        let segments = arena.paths[path.0 as usize]
            .segments
            .as_slice(&arena.segments);
        let last = segments.last()?;
        if segments.len() < 2 || !last.colon || segments[segments.len() - 2].args.len == 0 {
            return None;
        }
        self.type_head(path, span)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "方法调用检查需要接收者、trait 接口、类型实参与期望类型"
    )]
    fn invoke_method(
        &mut self,
        callee: ExprId,
        self_ty: Ty,
        interface: Option<TraitRef>,
        name: &str,
        type_args: AstRange<GenericArg>,
        args: &[ExprId],
        receiver: bool,
        expected: Option<&Ty>,
    ) -> Ty {
        // 数值接收者必须先确定机器类型才能查找固有方法；已有宽度约束保持原样。
        let self_ty = if self.is_number(&self_ty) {
            self.pattern_type(&self_ty)
        } else {
            self_ty
        };
        // trait UFCS 的显式接收者已用于推断 Self。即使查找失败也不能再次检查它。
        let trait_ufcs = interface.is_some()
            && matches!(
                self.arena().exprs[callee.0 as usize].kind,
                ExprKind::Path(_)
            );
        let remaining = if trait_ufcs && receiver {
            &args[1..]
        } else {
            args
        };
        if self.resolve(&self_ty) == Ty::Error {
            self.unmatched_arguments(remaining);
            return Ty::Error;
        }
        if interface.is_none() && receiver {
            if let Some(result) =
                self.concurrency_method(callee, &self.resolve(&self_ty), name, args)
            {
                return result;
            }
            if let Some(result) = self.memory_method(
                callee,
                &self.resolve(&self_ty),
                name,
                type_args,
                args,
                expected,
            ) {
                return result;
            }
            if let Some(result) = self.reflection_method(
                callee,
                &self.resolve(&self_ty),
                name,
                type_args,
                args,
                expected,
            ) {
                return result;
            }
        }
        if interface.is_none()
            && let Some(result) = self.array_slice_len(
                callee,
                &self.resolve(&self_ty),
                name,
                type_args,
                args,
                receiver,
            )
        {
            return result;
        }
        if interface.is_none()
            && receiver
            && self
                .model
                .find_field(&self_ty, name)
                .is_some_and(|(_, ty, _)| {
                    ty.signature().is_some()
                        || self
                            .model
                            .opaque_function(&ty)
                            .is_ok_and(|signature| signature.is_some())
                })
        {
            let ty = self.field(&self_ty, name, &self.arena().exprs[callee.0 as usize].span);
            self.expressions.push((callee, ty.clone()));
            return self.invoke(callee, ty, args.to_vec(), None, expected);
        }
        let span = &self.arena().exprs[callee.0 as usize].span;
        let assumptions = match self.assumptions(span) {
            Ok(assumptions) => assumptions,
            Err(error) => {
                self.errors.push(error);
                return Ty::Error;
            }
        };
        let self_ty = self.resolve(&self_ty);
        let (target, dereferences, selected) =
            self.probe_receiver(&self_ty, interface.as_ref(), name, &assumptions);
        // 约束或方法选择已经有结果时不改写调用；只有无候选的省略前缀才补查元组变体。
        if !receiver
            && interface.is_none()
            && type_args.len == 0
            && matches!(selected, Ok(None))
            && let Ty::Named(index, _) = target
            && let ExprKind::Path(path) = self.arena().exprs[callee.0 as usize].kind
            && self
                .model
                .implicit_variant_owner(self.module, path)
                .is_some_and(|(owner, v)| owner == *index && !v.fields.is_empty())
            && let Ok(Some((ty, constructor))) = self.model.constructor_at(
                self.module,
                path,
                &self.model.path(self.module, path),
                Some(target),
            )
        {
            return self.positional_constructor(ty, &constructor, args, span);
        }
        // 省略类型路径的泛型实参时，type_head 才会在这里引入新变量。
        // 查找失败后没有签名可约束它们；值接收者与 trait UFCS 则可能带有独立的未知类型。
        if !receiver && interface.is_none() && !matches!(selected, Ok(Some(_))) {
            self.remember_failed_inputs(target, 0);
        }
        let method = match selected {
            Ok(Some(method)) => method,
            Ok(None) => {
                let mut message = format!(
                    "{} 没有适用的方法 `{name}`",
                    self.model.diagnostic_type(target)
                );
                if receiver
                    && interface.is_none()
                    && type_args.len == 0
                    && let Some(candidate) =
                        self.method_suggestion(&self_ty, name, args.len(), &assumptions)
                {
                    message.push_str(&format!("；是否想写 `{candidate}`？"));
                }
                self.error(DiagnosticCode::InvalidType, message, span.clone());
                self.unmatched_arguments(remaining);
                return Ty::Error;
            }
            Err(error) => {
                self.error(error.code(), error.message(), span.clone());
                self.unmatched_arguments(remaining);
                return Ty::Error;
            }
        };
        if receiver && !method.receiver {
            self.error(
                DiagnosticCode::InvalidExpression,
                "无 self 的关联函数只能通过类型或 trait 的 :: 调用",
                span.clone(),
            );
            self.unmatched_arguments(remaining);
            return Ty::Error;
        }
        if method.callable.is_none() && method.unsafety && self.unsafe_depth == 0 {
            self.error(
                DiagnosticCode::InvalidExpression,
                "调用 unsafe 方法必须处于显式 unsafe 块中",
                span.clone(),
            );
        }
        let bounds_start = self.trait_constraints.len();
        if let Some(interface) = &method.interface
            && let Some(definition) = self.model.traits.interfaces[interface.id]
                .members
                .get(name)
                .and_then(|member| member.definition)
        {
            self.record_must_use_call(definition);
        }
        let callable = match method.callable {
            Some(id) => self.instantiate_callable(
                callee,
                Ty::Callable(id, method.arguments, Box::new(method.signature)),
                type_args,
                span,
            ),
            None => method.signature,
        };
        // 实例化具体函数时已经记录了声明上的约束。只在本次调用新增的
        // 约束内比对完整请求；相同名字的不同 trait 实参和其它调用点都要保留。
        for mut obligation in method.obligations {
            obligation.span = span.clone();
            let request = (obligation, assumptions.clone());
            if !self.trait_constraints[bounds_start..].contains(&request) {
                self.trait_constraints.push(request);
            }
        }
        let (parameters, _) = callable.signature().expect("方法具有签名");
        let borrow = receiver
            && matches!(parameters.first(), Some(Ty::Ref(inner)) if inner.as_ref() == target);
        let actual = if receiver {
            Some(if borrow {
                Ty::Ref(Box::new(target.clone()))
            } else {
                target.clone()
            })
        } else {
            None
        };
        if actual.as_ref().is_some_and(|ty| matches!(ty, Ty::Ref(_))) {
            let receiver_expression = if trait_ufcs {
                args.first().copied()
            } else {
                match self.arena().exprs[callee.0 as usize].kind {
                    ExprKind::Field { base, .. } => Some(base),
                    _ => Some(callee),
                }
            };
            if let Some(expression) = receiver_expression {
                self.address_taken(expression);
                if dereferences == 0 && borrow {
                    self.implicit_borrow_check(callee, expression, target);
                }
            }
        }
        let args = remaining;
        self.expressions.push((callee, callable.clone()));
        let signature = callable
            .signature()
            .map(|(params, ret)| Ty::Function(params.to_vec(), Box::new(ret.clone())))
            .expect("方法签名");
        self.dispatches.push(super::super::output::Dispatch {
            expression: callee,
            callable: method.callable,
            implementation: method.implementation,
            interface: method.interface,
            member: method.member,
            self_ty: target.clone(),
            signature,
            dereferences,
            borrow,
            implicit_receiver: receiver && !trait_ufcs,
            dynamic: method.dynamic,
        });
        let result = self.invoke(callee, callable, args.to_vec(), actual, expected);
        if method.callable.is_none() && !method.dynamic {
            self.check_integer_method(callee, target, name, args);
        }
        self.check_atomic_method(callee, target, name, args);
        result
    }
    pub(super) fn associated_constant(&mut self, path: PathId) -> Option<Ty> {
        match self.model.constant_member(self.module, path) {
            Ok(Some(member)) => match member.kind {
                MemberKind::Const { ty, .. } => Some(ty),
                _ => None,
            },
            Ok(None) => None,
            Err(error) => {
                self.errors.push(error);
                Some(Ty::Error)
            }
        }
    }
    pub(super) fn trait_operator(
        &mut self,
        id: ExprId,
        op: BinOp,
        left: &Ty,
        right: &Ty,
        span: &Span,
    ) -> Ty {
        let (interface, method, comparison) =
            super::super::traits::binary_operator_trait(op).expect("短路操作不进入 trait 分发");
        let interface_id = self
            .model
            .traits
            .interfaces
            .iter()
            .position(|t| t.definition.is_none() && t.name == interface)
            .expect("语言操作符 trait 已注册");
        // Eq / Ord 两侧共用 Self；过早默认化右侧会把 Some(7) 固定为 Option[int]。
        if comparison && (left.contains_inference() || right.contains_inference()) {
            let errors = self.errors.len();
            if self.relate(right, left, span, false) == Ty::Error || self.errors.len() != errors {
                return Ty::Error;
            }
        }
        let right = self.pattern_type(right);
        let interface = TraitRef {
            id: interface_id,
            arguments: if comparison {
                Vec::new()
            } else {
                vec![right.clone()]
            },
        };
        let assumptions = match self.assumptions(span) {
            Ok(assumptions) => assumptions,
            Err(error) => {
                self.errors.push(error);
                return Ty::Error;
            }
        };
        let selected = match self.model.method(
            self.module,
            &self.resolve(left),
            Some(&interface),
            method,
            &assumptions,
        ) {
            Ok(Some(method)) => method,
            Ok(None) => {
                self.error(
                    DiagnosticCode::InvalidType,
                    "操作符没有匹配的 trait 实现",
                    span.clone(),
                );
                return Ty::Error;
            }
            Err(error) => {
                self.error(error.code(), error.message(), span.clone());
                return Ty::Error;
            }
        };
        self.trait_constraints
            .extend(selected.obligations.iter().cloned().map(|mut obligation| {
                obligation.span = span.clone();
                (obligation, assumptions.clone())
            }));
        let (params, ret) = selected.signature.signature().expect("操作符方法签名");
        for (actual, expected) in [left, &right].into_iter().zip(params) {
            let actual = if matches!(expected, Ty::Ref(_)) {
                Ty::Ref(Box::new(actual.clone()))
            } else {
                actual.clone()
            };
            self.unify(&actual, expected, span);
        }
        if let Some(callable) = selected.callable
            && let Some(definition) = self.model.function_definition(callable)
            && !self.dependencies.contains(&definition)
        {
            self.dependencies.push(definition);
        }
        self.dispatches.push(super::super::output::Dispatch {
            expression: id,
            callable: selected.callable,
            implementation: selected.implementation,
            interface: selected.interface.clone(),
            member: selected.member,
            self_ty: self.resolve(left),
            signature: selected.signature.clone(),
            dereferences: 0,
            borrow: matches!(params.first(), Some(Ty::Ref(_))),
            implicit_receiver: true,
            dynamic: selected.dynamic,
        });
        if comparison { Ty::Bool } else { ret.clone() }
    }
}
