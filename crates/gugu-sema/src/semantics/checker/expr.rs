use super::*;
impl Checker<'_, '_> {
    pub(super) fn expression(&mut self, id: ExprId, expected: Option<&Ty>) -> Ty {
        self.array_init_expression(id);
        let expr = &self.arena().exprs[id.0 as usize];
        if self.native_definition().is_some()
            && matches!(
                expr.kind,
                ExprKind::Async(_) | ExprKind::Select { .. } | ExprKind::FString { .. }
            )
        {
            self.error(
                DiagnosticCode::InvalidExpression,
                "opaque native definition 不能分配或执行协程调度操作",
                expr.span.clone(),
            );
        }
        let ty = match expr.kind {
            ExprKind::Literal(lit) => match lit {
                LitKind::Int { .. } | LitKind::Float { .. } => {
                    self.number_literal(lit, false, expected, &expr.span)
                }
                LitKind::Bool(_) => Ty::Bool,
                LitKind::Char { .. } => Ty::Char,
                LitKind::ByteChar { .. } => Ty::Int {
                    signed: false,
                    bits: 8,
                },
                LitKind::String { .. } | LitKind::RawString { .. } => Ty::String,
                // N 是转义解码后的字节数；LIR 把字节 blob 直接当作数组存储，与 embed_file 同一约定。
                LitKind::ByteString { text } => Ty::Array(
                    Box::new(Ty::Int {
                        signed: false,
                        bits: 8,
                    }),
                    super::super::model::ArrayLength::Known(
                        crate::string::decode_bytes(self.model.name(self.module, text)).len()
                            as u64,
                    ),
                ),
                LitKind::CString { .. } => Ty::Ptr(Box::new(Ty::Int {
                    signed: false,
                    bits: 8,
                })),
            },
            ExprKind::Path(path) => self.path_value(id, path, None, expected, AstRange::empty()),
            ExprKind::TypeCallee(ty) => self.type_as_value(id, ty),
            ExprKind::Paren(inner) => self.expression(inner, expected),
            ExprKind::Block { stmts, tail } => {
                self.block(stmts, tail, expected, self.discarded_expression == Some(id))
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.branch(
                cond,
                then_block,
                else_branch,
                expected,
                self.discarded_expression != Some(id),
            ),
            ExprKind::Match { scrutinee, arms } => self.matching(
                scrutinee,
                arms,
                expected,
                self.discarded_expression == Some(id),
            ),
            ExprKind::Loop(body) => self.looping(body, None, None),
            ExprKind::While { cond, body } => self.looping(body, Some(cond), None),
            ExprKind::For { pat, iter, body } => self.array_init_for(id, pat, iter, body),
            ExprKind::Tuple(items) => {
                let mut ts = Vec::new();
                for &id in items.as_slice(&self.arena().expr_ids) {
                    if !self.model.modules[self.module].configured.expr_active(id) {
                        continue;
                    }
                    let t = self.expression(
                        id,
                        match expected {
                            Some(Ty::Tuple(expected)) => expected.get(ts.len()),
                            _ => None,
                        },
                    );
                    ts.push(t);
                }
                if ts.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(ts)
                }
            }
            ExprKind::Array(items) => {
                let mut element = match expected {
                    Some(Ty::Array(t, _)) => Some((**t).clone()),
                    _ => None,
                };
                let mut n = 0;
                for &id in items.as_slice(&self.arena().expr_ids) {
                    if !self.model.modules[self.module].configured.expr_active(id) {
                        continue;
                    }
                    let ty = self.expression(id, element.as_ref());
                    element = Some(ty);
                    n += 1;
                }
                Ty::Array(
                    Box::new(element.unwrap_or_else(|| self.fresh())),
                    super::super::model::ArrayLength::Known(n),
                )
            }
            ExprKind::Repeat { elem, count } => {
                let ty = self.expression(
                    elem,
                    match expected {
                        Some(Ty::Array(t, _)) => Some(t),
                        _ => None,
                    },
                );
                let length = match self.early_int(count) {
                    Some(value) => u64::try_from(value)
                        .map(super::super::model::ArrayLength::Known)
                        .map_err(|_| {
                            Diagnostic::error(
                                DiagnosticCode::InvalidType,
                                "重复次数必须非负",
                                Some(expr.span.clone()),
                            )
                        }),
                    None => self.model.array_length(
                        self.module,
                        count,
                        &self.model.parameters_at(self.module, &expr.span),
                    ),
                };
                match length {
                    Ok(n) => Ty::Array(Box::new(ty), n),
                    Err(e) => {
                        self.errors.push(e);
                        Ty::Error
                    }
                }
            }
            ExprKind::Binary { op, lhs, rhs } => self.binary(id, op, lhs, rhs, expected),
            ExprKind::Unary {
                op: UnOp::Neg,
                expr: inner,
            } if matches!(
                self.arena().exprs[inner.0 as usize].kind,
                ExprKind::Literal(LitKind::Int { .. })
            ) =>
            {
                let ExprKind::Literal(lit) = self.arena().exprs[inner.0 as usize].kind else {
                    unreachable!()
                };
                let ty = self.number_literal(lit, true, expected, &expr.span);
                self.expressions.push((inner, ty.clone()));
                ty
            }
            ExprKind::Unary {
                op: UnOp::Ref,
                expr: inner,
            } => {
                let ty = self.place(inner, true);
                self.address_taken(inner);
                self.borrow_check(id, inner, &ty);
                Ty::Ref(Box::new(ty))
            }
            ExprKind::Unary {
                op: UnOp::Deref,
                expr: inner,
            } => {
                let ty = self.expression(inner, None);
                self.dereference(ty, &expr.span)
            }
            ExprKind::Unary { op, expr: inner } => {
                let expected = expected.filter(|ty| !matches!(self.resolve(ty), Ty::Dyn(_)));
                let ty = self.expression(inner, expected);
                let valid = match op {
                    UnOp::Not => ty == Ty::Bool,
                    UnOp::Neg => self.require_signed(&ty, &expr.span),
                    UnOp::BitNot => self.is_integer(&ty),
                    _ => false,
                };
                if !valid {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "一元运算符与操作数类型不兼容",
                        expr.span.clone(),
                    );
                }
                ty
            }
            ExprKind::Range { start, end } => {
                self.expression(start, Some(&Ty::int()));
                self.expression(end, Some(&Ty::int()));
                Ty::Range
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => self.call(id, callee, type_args, args, expected),
            ExprKind::Field { base, name } => {
                let ty = self.expression(base, None);
                self.field(&ty, self.model.name(self.module, name), &expr.span)
            }
            ExprKind::TupleField { base, index } => {
                let ty = self.expression(base, None);
                self.field(&ty, &index.to_string(), &expr.span)
            }
            ExprKind::Index { base, index } => {
                let ty = self.expression(base, None);
                self.index(id, &ty, index, false, &expr.span)
            }
            ExprKind::Struct { path, fields } => self.construct(path, fields, expected, &expr.span),
            ExprKind::Return(value) => {
                if self.in_cleanup {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "defer 体不能 return",
                        expr.span.clone(),
                    );
                }
                let expected = self.return_ty.clone();
                let ty = value.map_or(Ty::Unit, |v| self.expression(v, Some(&expected)));
                self.capture_return(&ty);
                self.unify(&ty, &expected, &expr.span);
                self.run_cleanups(0, true);
                if let Some(value) = value {
                    self.require_value_captures(value);
                }
                self.state.reachable = false;
                Ty::Never
            }
            ExprKind::Break(value) => {
                if self.loops.last().is_some_and(|state| state.pack) {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "break cannot target a heterogeneous pack loop",
                        expr.span.clone(),
                    );
                }
                let ty = value.map_or(Ty::Unit, |v| self.expression(v, None));
                if let Some(context) = self.loops.last() {
                    self.run_cleanups(context.cleanup_floor, false);
                }
                if let Some(loop_state) = self.loops.last_mut() {
                    if value.is_some() && !loop_state.value_allowed {
                        self.error(
                            DiagnosticCode::InvalidExpression,
                            "while/for 不能 break 值",
                            expr.span.clone(),
                        );
                    } else {
                        loop_state.values.push(ty);
                        if self.state.reachable {
                            loop_state.exits.push(self.state.clone());
                        }
                    }
                } else {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "break 不在循环内",
                        expr.span.clone(),
                    );
                }
                self.state.reachable = false;
                Ty::Never
            }
            ExprKind::Continue => {
                if self.loops.last().is_some_and(|state| state.pack) {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "continue cannot target a heterogeneous pack loop",
                        expr.span.clone(),
                    );
                }
                if self.loops.is_empty() {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "continue 不在循环内",
                        expr.span.clone(),
                    );
                }
                if let Some(context) = self.loops.last() {
                    self.run_cleanups(context.cleanup_floor, false);
                }
                if self.state.reachable
                    && let Some(context) = self.loops.last_mut()
                {
                    context.back_edges.push(self.state.clone());
                }
                self.state.reachable = false;
                Ty::Never
            }
            ExprKind::Try(body) => {
                let target = expected.cloned().unwrap_or_else(|| self.fresh());
                let value = match self.resolve(&target) {
                    Ty::Option(t) | Ty::Result(t, _) => *t,
                    Ty::Var(_) => self.fresh(),
                    ty => self.try_parts(&ty, &expr.span).0,
                };
                let base = self.state.clone();
                self.tries.push(TryState {
                    ty: target.clone(),
                    failures: Vec::new(),
                    cleanup_floor: self.defers.len(),
                });
                let body_ty = self.expression(body, Some(&value));
                let mut context = self.tries.pop().expect("try 上下文");
                let result = self.resolve(&target);
                match &result {
                    Ty::Option(t) | Ty::Result(t, _) => {
                        self.unify(&value, t, &expr.span);
                    }
                    Ty::Var(_) => self.error(
                        DiagnosticCode::InvalidType,
                        "try 的出口类型无法唯一确定",
                        expr.span.clone(),
                    ),
                    ty => {
                        let result_value = self.try_parts(ty, &expr.span).0;
                        self.unify(&value, &result_value, &expr.span);
                        self.language_method(id, ty, "Try", Vec::new(), "from_value", &expr.span);
                    }
                }
                let success = self.state.clone();
                if success.reachable {
                    context.failures.push(success);
                }
                self.merge(&base, &context.failures);
                if body_ty == Ty::Never && !self.state.reachable {
                    Ty::Never
                } else {
                    self.resolve(&target)
                }
            }
            ExprKind::TryOp(inner) => {
                let ty = self.expression(inner, None);
                let target = self
                    .tries
                    .last()
                    .map_or_else(|| self.return_ty.clone(), |context| context.ty.clone());
                if matches!(self.resolve(&target), Ty::Var(_)) {
                    let wrapper = match &ty {
                        Ty::Option(_) => Ty::Option(Box::new(self.fresh())),
                        Ty::Result(_, error) => Ty::Result(Box::new(self.fresh()), error.clone()),
                        _ => ty.clone(),
                    };
                    self.unify(&wrapper, &target, &expr.span);
                }
                let success = self.state.clone();
                let floor = self.tries.last().map_or(0, |context| context.cleanup_floor);
                self.run_cleanups(floor, self.tries.is_empty());
                if self.state.reachable
                    && let Some(context) = self.tries.last_mut()
                {
                    context.failures.push(self.state.clone());
                }
                self.state = success;
                if self.in_cleanup {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "defer 体不能使用 ? 离开当前作用域",
                        expr.span.clone(),
                    );
                }
                let target = self.resolve(&target);
                let (value, error) = self.try_parts(&ty, &expr.span);
                let (_, target_error) = self.try_parts(&target, &expr.span);
                self.relate(&error, &target_error, &expr.span, false);
                if !matches!(ty, Ty::Option(_) | Ty::Result(_, _) | Ty::Error) {
                    self.language_method(id, &ty, "Try", Vec::new(), "branch", &expr.span);
                }
                if !matches!(target, Ty::Option(_) | Ty::Result(_, _) | Ty::Error) {
                    self.language_method(id, &target, "Try", Vec::new(), "from_error", &expr.span);
                }
                value
            }
            ExprKind::Unsafe(body) => {
                self.unsafe_depth += 1;
                let ty = self.expression(body, expected);
                self.unsafe_depth -= 1;
                ty
            }
            ExprKind::Comptime(body) => {
                let ty = self.expression(body, expected);
                if !matches!(ty, Ty::Error) && !self.model.depends_on_late(self.module, body) {
                    // `comptime` 块强制“现在求值”；不可求值是编译错误，不推迟到运行时。
                    if let Err(error) = self.model.constant_value(self.module, body, &ty) {
                        self.errors.push(error);
                    }
                }
                ty
            }
            ExprKind::Async(body) => self.launch(id, body, expected),
            ExprKind::FString { parts } => {
                self.formatted_parts(parts);
                Ty::String
            }
            ExprKind::Intrinsic {
                kind, tys, args, ..
            } => {
                for &arg in args.as_slice(&self.arena().expr_ids) {
                    self.expression(arg, Some(&Ty::int()));
                }
                match kind {
                    IntrinsicKind::Chan => {
                        let ty = match tys.as_slice(&self.arena().generic_args) {
                            [GenericArg::Type(t)] => self.form(*t),
                            [argument] => match self.model.form_argument(self.module, *argument) {
                                Ok(ty) => ty,
                                Err(error) => {
                                    self.errors.push(error);
                                    Ty::Error
                                }
                            },
                            _ => Ty::Error,
                        };
                        let args = args.as_slice(&self.arena().expr_ids);
                        if args.len() != 1 {
                            self.error(
                                DiagnosticCode::InvalidExpression,
                                "chan 构造需要一个缓冲长度",
                                expr.span.clone(),
                            );
                        } else if let Some(capacity) = self
                            .early_int(args[0])
                            .or_else(|| self.model.constant_int(self.module, args[0]).ok())
                            && capacity < 0
                        {
                            self.error(
                                DiagnosticCode::InvalidExpression,
                                "channel 缓冲长度不能为负",
                                expr.span.clone(),
                            );
                        }
                        Ty::Chan(Box::new(ty))
                    }
                    IntrinsicKind::TypeId => {
                        let ty = match tys.as_slice(&self.arena().generic_args) {
                            [argument] => match self.model.form_argument(self.module, *argument) {
                                Ok(ty) => ty,
                                Err(error) => {
                                    self.errors.push(error);
                                    Ty::Error
                                }
                            },
                            _ => {
                                self.error(
                                    DiagnosticCode::InvalidExpression,
                                    "type_id 需要一个目标类型",
                                    expr.span.clone(),
                                );
                                Ty::Error
                            }
                        };
                        if matches!(ty, Ty::Never | Ty::MaybeUninit(_)) {
                            self.error(
                                DiagnosticCode::InvalidType,
                                "! 与 MaybeUninit 没有 TypeId",
                                expr.span.clone(),
                            );
                        }
                        self.reflections.push(super::super::output::Reflection {
                            expression: id,
                            kind: super::super::output::ReflectionKind::TypeId(ty),
                        });
                        Ty::TypeId
                    }
                    IntrinsicKind::TypeIdCount => {
                        self.reflections.push(super::super::output::Reflection {
                            expression: id,
                            kind: super::super::output::ReflectionKind::TypeIdCount,
                        });
                        Ty::int()
                    }
                    _ => Ty::int(),
                }
            }
            ExprKind::TypeApp { base, args } => self.typed_callable(base, args, expected),
            ExprKind::Select { arms } => {
                let base = self.state.clone();
                let mut states = Vec::new();
                let mut result = Ty::Never;
                for (i, arm) in arms.as_slice(&self.arena().select_arms).iter().enumerate() {
                    if !self.model.modules[self.module]
                        .configured
                        .select_arm_active(arms.start as usize + i)
                    {
                        continue;
                    }
                    self.state = base.clone();
                    let body = match arm.kind {
                        SelectArmKind::Default { body } => body,
                        SelectArmKind::Send {
                            chan,
                            payload,
                            body,
                        } => {
                            let ty = self.expression(chan, None);
                            if let Ty::Chan(t) = ty {
                                self.expression(payload, Some(&t));
                            } else {
                                self.error(
                                    DiagnosticCode::InvalidExpression,
                                    "send 要求 channel",
                                    arm.span.clone(),
                                );
                            }
                            body
                        }
                        SelectArmKind::Recv { pat, chan, body } => {
                            let ty = self.expression(chan, None);
                            if let Ty::Chan(t) = ty {
                                self.bind(
                                    pat,
                                    &Ty::Result(t, Box::new(Ty::ChanClosed)),
                                    true,
                                    Some(false),
                                );
                            } else {
                                self.error(
                                    DiagnosticCode::InvalidExpression,
                                    "recv 要求 channel",
                                    arm.span.clone(),
                                );
                            }
                            body
                        }
                        SelectArmKind::Wait { pat, join, body } => {
                            let ty = self.expression(join, None);
                            if let Ty::Join(t) = ty {
                                self.bind(
                                    pat,
                                    &Ty::Result(t, Box::new(Ty::Panic)),
                                    true,
                                    Some(false),
                                );
                            } else {
                                self.error(
                                    DiagnosticCode::InvalidExpression,
                                    "wait 要求 Join",
                                    arm.span.clone(),
                                );
                            }
                            body
                        }
                        SelectArmKind::Error => {
                            self.error(
                                DiagnosticCode::InvalidExpression,
                                "select 分支只能是 send、recv 或 wait，禁止 try_send/try_recv",
                                arm.span.clone(),
                            );
                            continue;
                        }
                    };
                    let ty = self.expression(body, expected);
                    result = self.join(&ty, &result, &arm.span);
                    states.push(self.state.clone());
                }
                self.merge(&base, &states);
                result
            }
            ExprKind::Closure(function) => self.closure(id, function, expected),
            ExprKind::Asm { template, operands } => self.inline_asm(id, template, operands),
            ExprKind::SourceMacro { .. } | ExprKind::Error => {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "此节点尚未完成对应语义形成",
                    expr.span.clone(),
                );
                Ty::Error
            }
        };
        if ty == Ty::Never {
            self.state.reachable = false;
        }
        let checked = if let (Ty::Ref(source), Some(Ty::Ref(target))) = (&ty, expected)
            && let (Ty::Array(element, _), Ty::Slice(wanted)) = (&**source, &**target)
        {
            self.unify(element, wanted, &expr.span);
            Ty::Ref(target.clone())
        } else if let Some(expected) = expected {
            self.unify(&ty, expected, &expr.span)
        } else {
            ty.clone()
        };
        let checked = if ty == Ty::Never {
            Ty::Never
        } else {
            self.normalized(&checked)
        };
        if !matches!(expr.kind, ExprKind::Call { .. })
            && self
                .model
                .has_attribute(self.module, expr.attributes, "ffi")
        {
            self.error(
                DiagnosticCode::InvalidExpression,
                "ffi 表达式属性必须附着在直接 C 调用上",
                expr.span.clone(),
            );
        }
        self.record_adjustment(id, &ty, &checked);
        self.expressions.push((id, checked.clone()));
        self.record_callable_value(id);
        checked
    }
    pub(super) fn binary_type(&mut self, op: BinOp, left: &Ty, right: &Ty, span: &Span) -> Ty {
        let ty = self.unify(left, right, span);
        let valid = match op {
            BinOp::And | BinOp::Or => ty == Ty::Bool,
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr | BinOp::Rem => {
                self.is_integer(&ty)
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.builtin_comparable(&ty)
            }
            BinOp::Add => self.is_number(&ty) || ty == Ty::String,
            _ => self.is_number(&ty),
        };
        if !valid && ty != Ty::Error {
            self.error(
                DiagnosticCode::InvalidExpression,
                "运算符没有匹配的内置操作或 trait 候选",
                span.clone(),
            );
        }
        if matches!(
            op,
            BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or
        ) {
            Ty::Bool
        } else {
            ty
        }
    }
    pub(super) fn path_value(
        &mut self,
        expression: ExprId,
        path: PathId,
        place_read: Option<bool>,
        expected: Option<&Ty>,
        type_args: AstRange<GenericArg>,
    ) -> Ty {
        // 普通表达式只取值；作为槽访问时另需区分首次写入和带读取的操作。
        let read = place_read.unwrap_or(true);
        let a = self.arena();
        let p = &a.paths[path.0 as usize];
        let segs = p.segments.as_slice(&a.segments);
        let path_arguments = segs.last().expect("路径至少有一段").args;
        if let Some(first) = segs.first()
            && let Some(mut ty) = self.local(first.name, read || segs.len() > 1, &p.span)
        {
            if type_args.len != 0 {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "已绑定函数值不能重新指定泛型实参",
                    p.span.clone(),
                );
            }
            for s in &segs[1..] {
                if place_read.is_some() {
                    self.check_field_place(&ty, &s.span);
                }
                ty = self.field(&ty, self.model.name(self.module, s.name), &s.span);
            }
            if path_arguments.len != 0 {
                return self.path_index(expression, &ty, path_arguments, !read, &p.span);
            }
            return ty;
        }
        let parts = self.model.path(self.module, path);
        if parts.len() == 1
            && self
                .model
                .const_parameter_at(self.module, &p.span, parts[0])
                .is_some()
        {
            return Ty::int();
        }
        if let Some(ty) = self.associated_constant(path) {
            return ty;
        }
        if parts == ["None"] {
            return expected
                .filter(|ty| matches!(ty, Ty::Option(_)))
                .cloned()
                .unwrap_or_else(|| Ty::Option(Box::new(self.fresh())));
        }
        let explicit = self.explicit_constructor_type(path, &p.span);
        let constructor_expected = explicit.as_ref().or(expected);
        if let Ok(Some((ty, ctor))) =
            self.model
                .constructor(self.module, &parts, constructor_expected)
            && ctor.fields.is_empty()
        {
            return ty;
        }
        match self.model.value_path_root(self.module, &parts) {
            Ok((def, root_len)) => {
                if matches!(
                    self.model.modules[def.module].arena.items[def.item.0 as usize].kind,
                    ItemKind::Static { .. } | ItemKind::Const { .. }
                ) && !self.dependencies.contains(&def)
                {
                    self.dependencies.push(def);
                }
                match self.model.value_type_at(def, &p.span) {
                    Ok(mut ty) => {
                        for segment in &segs[root_len..] {
                            if place_read.is_some() {
                                self.check_field_place(&ty, &segment.span);
                            }
                            ty = self.field(
                                &ty,
                                self.model.name(self.module, segment.name),
                                &segment.span,
                            );
                        }
                        if path_arguments.len != 0 {
                            self.path_index(expression, &ty, path_arguments, !read, &p.span)
                        } else {
                            self.instantiate_callable(expression, ty, type_args, &p.span)
                        }
                    }
                    Err(error) => {
                        self.errors.push(error);
                        Ty::Error
                    }
                }
            }
            Err(error) => {
                self.error(
                    error.code(),
                    error.message(),
                    a.paths[path.0 as usize].span.clone(),
                );
                Ty::Error
            }
        }
    }

    fn path_index(
        &mut self,
        expression: ExprId,
        ty: &Ty,
        arguments: AstRange<GenericArg>,
        write: bool,
        span: &Span,
    ) -> Ty {
        let [argument] = arguments.as_slice(&self.arena().generic_args) else {
            self.error(
                DiagnosticCode::InvalidExpression,
                "值的方括号下标需要一个参数",
                span.clone(),
            );
            return Ty::Error;
        };
        match *argument {
            GenericArg::Expr(index) => {
                self.index(expression, ty, IndexKind::Expr(index), write, span)
            }
            GenericArg::Type(index) => {
                let TyKind::Path(path) = self.arena().tys[index.0 as usize].kind else {
                    self.error(
                        DiagnosticCode::InvalidExpression,
                        "值下标不能是类型",
                        span.clone(),
                    );
                    return Ty::Error;
                };
                let index_ty =
                    self.path_value(expression, path, None, Some(&Ty::int()), AstRange::empty());
                self.unify(&index_ty, &Ty::int(), span);
                match ty.strip_refs() {
                    Ty::Array(element, _) | Ty::Slice(element) => {
                        if self.unsafe_depth == 0 {
                            self.record_check(
                                expression,
                                super::super::output::CheckKind::Bounds { slice: false },
                            );
                        }
                        (**element).clone()
                    }
                    _ => self.dispatch_index(expression, ty, write, span),
                }
            }
        }
    }
    pub(super) fn place(&mut self, id: ExprId, read: bool) -> Ty {
        let expr = &self.arena().exprs[id.0 as usize];
        let ty = match expr.kind {
            ExprKind::Path(path) => self.path_place(id, path, read),
            ExprKind::Paren(inner) => self.place(inner, read),
            ExprKind::Field { base, name } => {
                let ty = self.place(base, true);
                self.check_field_place(&ty, &expr.span);
                self.field(&ty, self.model.name(self.module, name), &expr.span)
            }
            ExprKind::TupleField { base, index } => {
                let ty = self.place(base, true);
                self.field(&ty, &index.to_string(), &expr.span)
            }
            ExprKind::Index { base, index } => {
                let read_base = !self.array_init_store(id);
                let ty = self.place(base, read_base);
                self.index(id, &ty, index, !read, &expr.span)
            }
            ExprKind::Unary {
                op: UnOp::Deref, ..
            } => self.expression(id, None),
            _ => {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "需要可寻址槽，不能使用临时值",
                    expr.span.clone(),
                );
                Ty::Error
            }
        };
        self.expressions.push((id, ty.clone()));
        ty
    }
    pub(super) fn path_place(&mut self, expression: ExprId, path: PathId, read: bool) -> Ty {
        let segments = self.arena().paths[path.0 as usize]
            .segments
            .as_slice(&self.arena().segments);
        let local = segments
            .first()
            .is_some_and(|segment| self.state.names.contains_key(&segment.name));
        if !local
            && let Ok((def, _)) = self
                .model
                .value_path_root(self.module, &self.model.path(self.module, path))
            && !matches!(
                self.model.modules[def.module].arena.items[def.item.0 as usize].kind,
                ItemKind::Static { .. }
            )
        {
            self.error(
                DiagnosticCode::InvalidExpression,
                "常量、函数与构造器没有可赋值或取引用的槽",
                self.arena().exprs[expression.0 as usize].span.clone(),
            );
            return Ty::Error;
        }
        self.path_value(expression, path, Some(read), None, AstRange::empty())
    }

    fn check_field_place(&mut self, base: &Ty, span: &Span) {
        if matches!(base.strip_refs(), Ty::Panic) {
            self.error(
                DiagnosticCode::InvalidExpression,
                "Panic 字段只读，请先复制字段值",
                span.clone(),
            );
        }
    }
    pub(super) fn dereference(&mut self, ty: Ty, span: &Span) -> Ty {
        match ty {
            Ty::Ref(inner) => *inner,
            Ty::Ptr(inner) if self.unsafe_depth > 0 => *inner,
            _ => {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "解引用需要引用，原始指针还需要 unsafe",
                    span.clone(),
                );
                Ty::Error
            }
        }
    }

    pub(super) fn field(&mut self, ty: &Ty, name: &str, span: &Span) -> Ty {
        if self.model.is_union(ty) && self.unsafe_depth == 0 {
            self.error(
                DiagnosticCode::InvalidExpression,
                "union 字段访问必须处于 unsafe 块中",
                span.clone(),
            );
        }
        if let Ty::Tuple(ts) = ty.strip_refs()
            && let Ok(i) = name.parse::<usize>()
            && let Some(ty) = ts.get(i)
        {
            return ty.clone();
        }
        if let Some((_, field, public)) = self.model.find_field(ty, name) {
            if !public && self.model.def_module(ty) != Some(self.module) {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "不能访问私有字段",
                    span.clone(),
                );
            }
            return field;
        }
        self.error(
            DiagnosticCode::InvalidExpression,
            format!("类型没有字段 `{name}`"),
            span.clone(),
        );
        Ty::Error
    }
    fn index(&mut self, id: ExprId, ty: &Ty, index: IndexKind, write: bool, span: &Span) -> Ty {
        match index {
            IndexKind::Expr(i) => {
                self.expression(i, Some(&Ty::int()));
                match ty.strip_refs() {
                    Ty::Array(t, _) | Ty::Slice(t) => {
                        if self.unsafe_depth == 0 {
                            self.record_check(
                                id,
                                super::super::output::CheckKind::Bounds { slice: false },
                            );
                        }
                        (**t).clone()
                    }
                    _ => self.dispatch_index(id, ty, write, span),
                }
            }
            IndexKind::Range { start, end } => {
                for i in [start, end].into_iter().flatten() {
                    self.expression(i, Some(&Ty::int()));
                }
                match ty.strip_refs() {
                    Ty::Array(t, _) | Ty::Slice(t) => {
                        if self.unsafe_depth == 0 {
                            self.record_check(
                                id,
                                super::super::output::CheckKind::Bounds { slice: true },
                            );
                        }
                        Ty::Ref(Box::new(Ty::Slice(t.clone())))
                    }
                    Ty::String => {
                        if self.unsafe_depth == 0 {
                            self.record_check(
                                id,
                                super::super::output::CheckKind::Bounds { slice: true },
                            );
                            self.record_check(id, super::super::output::CheckKind::Utf8Boundary);
                        }
                        Ty::String
                    }
                    _ => {
                        self.error(
                            DiagnosticCode::InvalidExpression,
                            "此类型不支持切片",
                            span.clone(),
                        );
                        Ty::Error
                    }
                }
            }
        }
    }
}
