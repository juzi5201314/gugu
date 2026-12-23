//! 调用目标、实参物化与参数包共享一条签名检查路径。
use super::*;
use crate::semantics::numeric::nonnegative_int;

impl Checker<'_, '_> {
    // 前置返回约束、实参推断后的复核和外层表达式都要参与推断。
    // 前置约束可延后待定的投影，复核时须检查完整结果。只合并该调用的重复表达式错误。
    pub(super) fn unify_call_result(
        &mut self,
        actual: &Ty,
        expected: &Ty,
        span: &Span,
        first_error: usize,
        phase: RelationPhase,
    ) -> Ty {
        let before = self.errors.len();
        let result = self.relate_in(actual, expected, span, true, phase);
        if self.errors.len() > before && self.errors.len() > first_error + 1 {
            for error in self.errors.split_off(before) {
                if error.code() != DiagnosticCode::InvalidExpression
                    || !self.errors[first_error..].contains(&error)
                {
                    self.errors.push(error);
                }
            }
        }
        result
    }

    // 只标记此形参中直接出现的泛型变量，不追入其它实参已经提供的类型。
    // 到推断结束时仍然未知，才把它视为实参错误的后果。
    fn failed_argument(&mut self, callable: &Ty, parameter: &Ty) {
        if let Ty::Callable(_, bindings, _) = callable {
            for binding in bindings {
                if let Ty::Var(id) = binding
                    && parameter.any_inference(&mut |candidate| candidate == *id)
                {
                    self.failed_inputs.push(*id);
                }
            }
        }
    }

    pub(super) fn call(
        &mut self,
        expression: ExprId,
        callee: ExprId,
        type_args: AstRange<GenericArg>,
        args: AstRange<ExprId>,
        expected: Option<&Ty>,
    ) -> Ty {
        let previous = self.call_site.replace(expression);
        let ty = self.call_inner(callee, type_args, args, expected);
        // 实参已约束 Fn 的输入输出，返回值的后续成员选择必须立即看到这些类型。
        self.resolve_callable_constraints(false);
        if self.model.has_attribute(
            self.module,
            self.arena().exprs[expression.0 as usize].attributes,
            "ffi",
        ) && self
            .foreign_calls
            .last()
            .is_none_or(|call| call.expression != expression)
        {
            self.error(
                DiagnosticCode::InvalidExpression,
                "ffi 调用点属性需要直接 C 调用",
                self.arena().exprs[expression.0 as usize].span.clone(),
            );
        }
        self.call_site = previous;
        ty
    }

    fn call_inner(
        &mut self,
        callee: ExprId,
        type_args: AstRange<GenericArg>,
        args: AstRange<ExprId>,
        expected: Option<&Ty>,
    ) -> Ty {
        let expr = &self.arena().exprs[callee.0 as usize];
        let args: Vec<_> = self.model.modules[self.module].active_exprs(args).collect();
        if let Some(result) = self.conversion(callee, &args) {
            return result;
        }
        let mut explicit = None;
        if let ExprKind::Path(path) = expr.kind {
            if let Some(result) = self.memory_call(callee, path, type_args, &args, expected) {
                return result;
            }
            if let Some(result) = self.runtime_call(callee, path, type_args, &args, expected) {
                return result;
            }
            if let Some(result) =
                self.runtime_machine_call(callee, path, type_args, &args, expected)
            {
                return result;
            }
            if let Some(result) = self.platform_call(callee, path, type_args, &args, expected) {
                return result;
            }
            if let Some(result) = self.src_call(callee, path, &args) {
                return result;
            }
            if let Some(result) = self.embed_call(callee, path, &args) {
                return result;
            }
            let parts = self.model.path(self.module, path);
            if parts == ["panic"] {
                if self.native_definition().is_some() {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "opaque native definition 不能 panic",
                        expr.span.clone(),
                    );
                }
                if args.len() != 1 {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "panic 需要一个 string 实参",
                        expr.span.clone(),
                    );
                } else {
                    self.expression(args[0], Some(&Ty::String));
                }
                return Ty::Never;
            }
            // 单段值路径已经有局部绑定时，调用它（或它的下标），不要再猜同名构造器。
            let segments = self.arena().paths[path.0 as usize]
                .segments
                .as_slice(&self.arena().segments);
            let local = matches!(segments, [only] if self.state.names.contains_key(&only.name));
            explicit = self.explicit_constructor_type(path, &expr.span);
            let builtin_constructor = matches!(
                parts.as_slice(),
                ["Some"]
                    | ["Option", "Some"]
                    | ["Ok"]
                    | ["Err"]
                    | ["Result", "Ok"]
                    | ["Result", "Err"]
            );
            // 只有省略类型头实参时才走快捷推断。写明的 Option / Result
            // 与用户枚举共用下方的构造检查，未激活分支的类型也由实参给定。
            if !local
                && builtin_constructor
                && explicit.is_none()
                && let Some(name) = parts.last()
            {
                let wanted = match (expected, *name) {
                    (Some(Ty::Option(t)), "Some") | (Some(Ty::Result(t, _)), "Ok") => Some(&**t),
                    (Some(Ty::Result(_, e)), "Err") => Some(&**e),
                    _ => None,
                };
                if args.len() != 1 {
                    self.constructor_arity_error(1, args.len(), &expr.span);
                    if let (Some(target), Some((&head, extra))) = (wanted, args.split_first()) {
                        self.expression(head, Some(target));
                        self.unmatched_arguments(extra);
                    } else {
                        // 错误的构造不会产生结果供外层推断；没有已知载荷目标时同样避免级联。
                        self.unmatched_arguments(&args);
                    }
                    return Ty::Error;
                }
                let value = self.expression(args[0], wanted);
                return match *name {
                    "Some" => Ty::Option(Box::new(value)),
                    "Ok" => Ty::Result(
                        Box::new(value),
                        Box::new(match expected {
                            Some(Ty::Result(_, e)) => (**e).clone(),
                            _ => self.fresh(),
                        }),
                    ),
                    _ => Ty::Result(
                        Box::new(match expected {
                            Some(Ty::Result(t, _)) => (**t).clone(),
                            _ => self.fresh(),
                        }),
                        Box::new(value),
                    ),
                };
            }
            let newtype = if local {
                None
            } else {
                self.newtype_target(path, &parts, type_args, expected)
            };
            if newtype == Some(Ty::Error) {
                return Ty::Error;
            }
            let constructor_expected = explicit.as_ref().or(newtype.as_ref()).or(expected);
            if !local
                && let Ok(Some((ty, ctor))) =
                    self.model
                        .constructor_at(self.module, path, &parts, constructor_expected)
            {
                self.check_variant_arguments(path, &ty, &ctor, type_args);
                // 有载荷的变体可直接调用。无载荷变体本身却是一个值；
                // T::Unit[i](x) 要先取出函数，不能按零参数构造吞掉 i。
                if ctor.fields.is_empty()
                    && !ctor.record
                    && let Some(last) = segments.last()
                    && last.colon
                    && last.args.len != 0
                    && !matches!(&ty, Ty::Named(id, _) if self.model.has_associated_name(*id, &ctor.name))
                {
                    let target = self.path_index(callee, &ty, last.args, false, &expr.span);
                    self.expressions.push((callee, target.clone()));
                    return self.invoke_value(callee, target, args, expected);
                }
                return self.positional_constructor(ty, &ctor, &args, &expr.span);
            }
        }
        if let Some(ret) = self.method_call(callee, type_args, &args, expected, explicit) {
            return ret;
        }
        let ty = self.typed_callable(callee, type_args, None);
        self.invoke_value(callee, ty, args, expected)
    }

    fn invoke_value(
        &mut self,
        callee: ExprId,
        ty: Ty,
        args: Vec<ExprId>,
        expected: Option<&Ty>,
    ) -> Ty {
        let ty = match &ty {
            Ty::Param(name) => self.callable_bounds.get(name).cloned().unwrap_or(ty),
            _ => ty,
        };
        self.invoke(callee, ty, args, None, expected)
    }

    fn constructor_arity_error(&mut self, expected: usize, given: usize, span: &Span) {
        self.error(
            DiagnosticCode::InvalidExpression,
            format!("构造器实参数量不符：需要 {expected} 个，实际提供 {given} 个"),
            span.clone(),
        );
    }

    pub(super) fn unmatched_arguments(&mut self, args: &[ExprId]) {
        for &arg in args {
            self.unmatched_argument(arg);
        }
    }

    pub(super) fn positional_constructor(
        &mut self,
        ty: Ty,
        constructor: &super::super::model::Constructor,
        args: &[ExprId],
        span: &Span,
    ) -> Ty {
        if constructor.record {
            self.error(
                DiagnosticCode::InvalidExpression,
                "记录构造器不能按位置传参；请用 `{ 字段名: 值 }` 初始化",
                span.clone(),
            );
            self.unmatched_arguments(args);
            return ty;
        }
        let required = constructor.fields.len();
        if required != args.len() {
            self.constructor_arity_error(required, args.len(), span);
        }
        for (&arg, field) in args.iter().zip(&constructor.fields) {
            if !field.public && self.model.def_module(&ty) != Some(self.module) {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "不能构造私有字段",
                    span.clone(),
                );
            }
            self.expression(arg, Some(&field.ty));
        }
        if args.len() > required {
            self.unmatched_arguments(&args[required..]);
        }
        ty
    }

    // 点号接收者已并入 count，Trait::method(x, ...) 的接收者则是用户写出的实参。
    // count 已过滤 cfg 未启用的实参，不从未裁剪的语法树重新计数。
    fn call_arity_message(
        &self,
        callee: ExprId,
        count: usize,
        required: usize,
        minimum: bool,
    ) -> String {
        let hidden = usize::from(
            self.dispatches
                .iter()
                .rev()
                .find(|dispatch| dispatch.expression == callee)
                .is_some_and(|dispatch| dispatch.implicit_receiver),
        );
        let given = count.saturating_sub(hidden);
        let expected = required.saturating_sub(hidden);
        let qualifier = if minimum { "至少需要" } else { "需要" };
        format!("调用实参数量不符：{qualifier} {expected} 个，实际提供 {given} 个")
    }

    pub(super) fn invoke(
        &mut self,
        callee: ExprId,
        ty: Ty,
        args: Vec<ExprId>,
        receiver: Option<Ty>,
        expected: Option<&Ty>,
    ) -> Ty {
        self.check_atomic_fence(callee, &ty, &args);
        let expr = &self.arena().exprs[callee.0 as usize];
        if self.model.callable_is_unsafe(&ty) && self.unsafe_depth == 0 {
            self.error(
                DiagnosticCode::InvalidExpression,
                "调用 unsafe fn 必须处于显式 unsafe 块中",
                expr.span.clone(),
            );
        }
        let ty = match self.model.opaque_function(&ty) {
            Ok(Some(signature)) => signature,
            Ok(None) => ty,
            Err(error) => {
                self.errors.push(error);
                return Ty::Error;
            }
        };
        let offset = usize::from(receiver.is_some());
        let ty = self.bind_comptime_arguments(ty, &args, offset);
        if let Some((_, recorded)) = self
            .expressions
            .iter_mut()
            .rev()
            .find(|(id, _)| *id == callee)
        {
            *recorded = ty.clone();
        }
        let arena = self.arena();
        if arena.may_dispatch_method(callee)
            && let Some(dispatch) = self
                .dispatches
                .iter_mut()
                .rev()
                .find(|dispatch| dispatch.expression == callee)
            && !(dispatch.implicit_receiver && arena.qualified_call_index(callee).is_some())
            && let Some((parameters, result)) = ty.signature()
        {
            dispatch.signature = Ty::Function(parameters.to_vec(), Box::new(result.clone()));
        }
        if let Some((params, ret)) = ty.signature() {
            let result_span = &self.arena().exprs[self.call_site.unwrap_or(callee).0 as usize].span;
            let first_error = self.errors.len();
            if let Some(expected) = expected
                && !matches!(ret, Ty::Projection(..))
            {
                self.unify_call_result(
                    ret,
                    expected,
                    result_span,
                    first_error,
                    RelationPhase::BeforeArguments,
                );
            }
            let offset = usize::from(receiver.is_some());
            if let Some(receiver) = receiver.as_ref()
                && let Some(parameter) = params.first()
            {
                self.unify(receiver, parameter, &expr.span);
            }
            let count = args.len() + offset;
            let variadic = self.variadic_element(&ty);
            let heterogeneous = self.callable_parameter_pack(&ty);
            let fixed = params.len() - usize::from(variadic.is_some() || heterogeneous);
            let explicit_pack = if heterogeneous {
                if let Some(Ty::Tuple(types)) = params.last() {
                    Some(types.as_slice())
                } else {
                    None
                }
            } else {
                None
            };
            let required = fixed + explicit_pack.map_or(0, <[Ty]>::len);
            let minimum = variadic.is_some() || heterogeneous && explicit_pack.is_none();
            if count < required || !minimum && count > required {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    self.call_arity_message(callee, count, required, minimum),
                    expr.span.clone(),
                );
                for parameter in params.iter().take(fixed).skip(count) {
                    self.failed_argument(&ty, parameter);
                }
            }
            let mut pack_types = Vec::new();
            for (i, &arg) in args.iter().enumerate() {
                let i = i + offset;
                let expected = if i < fixed {
                    params.get(i)
                } else {
                    explicit_pack
                        .and_then(|types| types.get(i - fixed))
                        .or(variadic)
                };
                let argument = if !minimum && i >= required {
                    self.unmatched_argument(arg)
                } else {
                    self.expression(arg, expected)
                };
                if argument == Ty::Error
                    && let Some(parameter) = expected
                {
                    self.failed_argument(&ty, parameter);
                }
                if heterogeneous && i >= fixed {
                    pack_types.push(argument);
                }
            }
            if let Some(expected) = expected {
                self.unify_call_result(
                    ret,
                    expected,
                    result_span,
                    first_error,
                    RelationPhase::Check,
                );
            }
            self.require_value_captures(callee);
            if let Ty::Callable(id, _, _) = &ty
                && let Some(definition) = self.model.function_definition(*id)
            {
                self.record_must_use_call(definition);
                if !self.dependencies.contains(&definition) {
                    self.dependencies.push(definition);
                }
            }
            self.record_call_dependencies(callee);
            for &argument in &args {
                self.require_value_captures(argument);
            }
            if heterogeneous {
                // 已显式实例化的参数包发生数量错误时，各个位置已分别检查过。
                // 用声明的包检查约束，不把多出的表达式当成包元素再报元组长度不匹配。
                let checked = explicit_pack
                    .filter(|types| types.len() != pack_types.len())
                    .unwrap_or(&pack_types);
                self.constrain_parameter_pack(&ty, checked, &expr.span);
                self.variadic_calls
                    .push(super::super::output::VariadicCall {
                        callee,
                        arguments: args,
                        fixed_count: fixed.saturating_sub(offset),
                        element: Ty::Tuple(pack_types),
                        heterogeneous: true,
                    });
            } else if let Some(element) = variadic {
                self.variadic_calls
                    .push(super::super::output::VariadicCall {
                        callee,
                        arguments: args,
                        fixed_count: fixed.saturating_sub(offset),
                        element: element.clone(),
                        heterogeneous: false,
                    });
            }
            self.check_foreign_call(callee, &ty);
            ret.clone()
        } else {
            self.unmatched_arguments(&args);
            if ty != Ty::Error {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    format!("调用目标不是函数：{}", self.model.diagnostic_type(&ty)),
                    expr.span.clone(),
                );
            }
            Ty::Error
        }
    }

    /// comptime 值参数的实参必须是早期常量；未求值立即失败，不推迟到运行时。
    fn bind_comptime_arguments(&mut self, ty: Ty, args: &[ExprId], offset: usize) -> Ty {
        let Ty::Callable(id, ..) = &ty else { return ty };
        let Some(definition) = self.model.function_definition(*id) else {
            return ty;
        };
        let parsed = &self.model.modules[definition.module];
        let ItemKind::Function(function) = parsed.arena.items[definition.item.0 as usize].kind
        else {
            return ty;
        };
        let declaration = &parsed.arena.fns[function.0 as usize];
        let identities = self.model.value_const_parameters(*id);
        let mut bindings = BTreeMap::new();
        let mut active_index: usize = 0;
        for (index, param) in declaration
            .params
            .as_slice(&parsed.arena.params)
            .iter()
            .enumerate()
        {
            if !parsed
                .configured
                .param_active(declaration.params.start as usize + index)
            {
                continue;
            }
            let is_receiver = active_index == 0 && offset == 1;
            let arg_index = active_index.checked_sub(offset);
            active_index += 1;
            if is_receiver || !param.comptime {
                continue;
            }
            let Some(&arg) = arg_index.and_then(|position| args.get(position)) else {
                continue;
            };
            let span = self.arena().exprs[arg.0 as usize].span.clone();
            let name = param
                .pat
                .and_then(|pat| match parsed.arena.pats[pat.0 as usize].kind {
                    PatKind::Ident(name) => {
                        Some(self.model.name(definition.module, name).to_owned())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| "comptime 参数".to_owned());
            let symbolic = self.symbolic_comptime_argument(arg);
            let unavailable = self
                .state
                .names
                .keys()
                .map(|&name| (self.model.name(self.module, name).to_owned(), None))
                .collect();
            let value = symbolic
                .map(|length| Ok(Ty::Const(length)))
                .unwrap_or_else(|| {
                    self.model
                        .eval_early_const_raw_with_context(
                            self.module,
                            arg,
                            &Ty::int(),
                            &unavailable,
                            &[],
                        )
                        .map(|value| match value {
                            super::super::model::ConstantValue::Int(value) => {
                                nonnegative_int(value)
                                    .map(|value| {
                                        Ty::Const(super::super::model::ArrayLength::Known(value))
                                    })
                                    .unwrap_or(Ty::Error)
                            }
                            _ => Ty::Error,
                        })
                });
            if let Err(error) = &value {
                if error.code() == DiagnosticCode::LateComptime {
                    self.errors.push(error.clone());
                } else {
                    self.error(
                        DiagnosticCode::ComptimeCapability,
                        format!("comptime 参数 `{name}` 需要编译期已知值"),
                        span.clone(),
                    );
                }
            }
            if let Some((_, _, identity)) = identities
                .iter()
                .find(|(position, _, _)| *position == index)
            {
                let value = value.unwrap_or(Ty::Error);
                if value == Ty::Error {
                    self.error(
                        DiagnosticCode::InvalidType,
                        "数组长度需要非负 int 编译期常量",
                        span,
                    );
                }
                bindings.insert(identity.clone(), value);
            }
        }
        super::super::model::substitute(&ty, &bindings)
    }

    pub(super) fn symbolic_comptime_argument(
        &self,
        expression: ExprId,
    ) -> Option<super::super::model::ArrayLength> {
        let expression = self
            .model
            .unparenthesized_expression(self.module, expression);
        let ExprKind::Path(path) = self.arena().exprs[expression.0 as usize].kind else {
            return None;
        };
        let segments = self.arena().paths[path.0 as usize]
            .segments
            .as_slice(&self.arena().segments);
        let [segment] = segments else { return None };
        if let Some(&slot) = self.state.names.get(&segment.name)
            && !self.arena().params.iter().any(|param| {
                param.comptime
                    && param.pat.is_some_and(|pat| {
                        let span = &self.arena().pats[pat.0 as usize].span;
                        self.slots[slot].location == crate::hir::Location::from_span(span)
                    })
            })
        {
            return None;
        }
        let name = self.model.name(self.module, segment.name);
        match self.model.scoped_comptime_parameter(
            self.module,
            &self.arena().exprs[expression.0 as usize].span,
            name,
        ) {
            Some(Ty::Const(length)) => Some(length.clone()),
            _ => None,
        }
    }

    fn record_call_dependencies(&mut self, expression: ExprId) {
        for callable in self.value_callables(expression) {
            if let Some(definition) = self.model.function_definition(callable) {
                if !self.dependencies.contains(&definition) {
                    self.dependencies.push(definition);
                }
            } else {
                for plan in &self.capture_plans {
                    if plan.function == Some(callable) {
                        for dependency in &plan.dependencies {
                            if !self.dependencies.contains(dependency) {
                                self.dependencies.push(*dependency);
                            }
                        }
                    }
                }
            }
        }
    }

    fn variadic_element<'ty>(&self, ty: &'ty Ty) -> Option<&'ty Ty> {
        let Ty::Callable(id, _, signature) = ty else {
            return None;
        };
        let module = &self.model.modules[id.module];
        let function = &module.arena.fns[id.function as usize];
        let last = function
            .params
            .as_slice(&module.arena.params)
            .iter()
            .enumerate()
            .rfind(|(offset, _)| {
                module
                    .configured
                    .param_active(function.params.start as usize + offset)
            })?
            .1;
        if !last.variadic {
            return None;
        }
        let (parameters, _) = signature.signature()?;
        if let Some(Ty::Ref(inner)) = parameters.last()
            && let Ty::Slice(element) = &**inner
        {
            Some(element)
        } else {
            None
        }
    }
}
