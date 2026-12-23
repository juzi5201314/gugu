use super::*;

/// 单段路径按来源、展开上下文和起始位置排序。只判断范围内是否存在匹配引用，
/// 不提前改变 cfg、遮蔽或当前参数绑定的含义。
pub(super) struct SinglePathOccurrences(Vec<(ExprId, Symbol)>);

impl SinglePathOccurrences {
    pub(super) fn new(arena: &AstArena) -> Self {
        let mut paths: Vec<_> = arena
            .exprs
            .iter()
            .enumerate()
            .filter_map(|(index, expr)| {
                let ExprKind::Path(path) = expr.kind else {
                    return None;
                };
                let [segment] = arena.paths[path.0 as usize]
                    .segments
                    .as_slice(&arena.segments)
                else {
                    return None;
                };
                Some((
                    ExprId(u32::try_from(index).expect("表达式编号不超过 u32")),
                    segment.name,
                ))
            })
            .collect();
        paths.sort_unstable_by_key(|(id, _)| Self::start(&arena.exprs[id.0 as usize].span));
        Self(paths)
    }

    fn start(span: &crate::Span) -> (crate::SourceFileId, crate::ExpansionId, u32) {
        (span.file(), span.expansion(), span.start())
    }

    pub(super) fn contains(
        &self,
        arena: &AstArena,
        span: &crate::Span,
        mut matches: impl FnMut(Symbol) -> bool,
    ) -> bool {
        let start = Self::start(span);
        let end = (span.file(), span.expansion(), span.end());
        let key = |id: ExprId| Self::start(&arena.exprs[id.0 as usize].span);
        let first = self.0.partition_point(|(id, _)| key(*id) < start);
        self.0[first..]
            .iter()
            .take_while(|(id, _)| key(*id) <= end)
            .any(|(id, name)| span.contains(&arena.exprs[id.0 as usize].span) && matches(*name))
    }
}

impl ArrayLength {
    pub(in super::super) fn inferred(id: u32) -> Self {
        Self::Param(format!("$const-var:{id}"))
    }

    pub(in super::super) fn inference_var(&self) -> Option<u32> {
        let Self::Param(name) = self else {
            return None;
        };
        name.strip_prefix("$const-var:")?.parse().ok()
    }

    pub fn substitute(&self, bindings: &BTreeMap<String, Ty>) -> Self {
        match self {
            Self::Param(name) => match bindings.get(name) {
                Some(Ty::Const(value)) => value.clone(),
                Some(Ty::Var(id)) => Self::inferred(*id),
                _ => self.clone(),
            },
            Self::Known(_) | Self::Constant(_) => self.clone(),
            Self::Arithmetic(op, operands) => {
                let value = Self::Arithmetic(
                    *op,
                    Box::new((
                        operands.0.substitute(bindings),
                        operands.1.substitute(bindings),
                    )),
                );
                value.known().map(Self::Known).unwrap_or(value)
            }
        }
    }
}

impl Model<'_> {
    pub(super) fn const_arithmetic(
        &self,
        module: usize,
        expression: ExprId,
        params: &BTreeMap<String, Ty>,
    ) -> Result<ArrayLength, Diagnostic> {
        self.contextual_const_arithmetic(module, expression, params, None)
    }

    fn contextual_const_arithmetic(
        &self,
        module: usize,
        expression: ExprId,
        params: &BTreeMap<String, Ty>,
        expected: Option<&Ty>,
    ) -> Result<ArrayLength, Diagnostic> {
        use crate::array_length::ConstOp;
        use crate::semantics::comptime::eval::{in_type, shift::Width};
        let expression = self.unparenthesized_expression(module, expression);
        let node = &self.modules[module].arena.exprs[expression.0 as usize];
        let ty = self.contextual_integer_type(module, expression, expected)?;
        let Ty::Int { signed, bits } = ty else {
            unreachable!("已校验整数类型")
        };
        let width = Width { signed, bits };
        let constant = |value| {
            u64::try_from(value)
                .map(ArrayLength::Known)
                .unwrap_or(ArrayLength::Constant(value))
        };
        if !self.has_const_parameter(module, expression, params) {
            let ConstantValue::Int(value) = self.eval_early_const(module, expression, &ty)? else {
                return Err(self.error_at(&node.span, "需要整数常量"));
            };
            return Ok(constant(value));
        }
        match node.kind {
            ExprKind::Path(path) => {
                if let Some(Ty::Const(value)) = params.get(&self.path(module, path).join("::")) {
                    return Ok(value.clone());
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let right_type = (!matches!(op, BinOp::Shl | BinOp::Shr)).then_some(&ty);
                let right_width = if right_type.is_none() {
                    let Ty::Int { signed, bits } =
                        self.contextual_integer_type(module, rhs, None)?
                    else {
                        unreachable!("已校验整数类型")
                    };
                    Width { signed, bits }
                } else {
                    width
                };
                if let Some(op) = ConstOp::from_binary(op, [width, right_width]) {
                    return Ok(ArrayLength::Arithmetic(
                        op,
                        Box::new((
                            self.contextual_const_arithmetic(module, lhs, params, Some(&ty))?,
                            self.contextual_const_arithmetic(module, rhs, params, right_type)?,
                        )),
                    ));
                }
            }
            ExprKind::Unary {
                op: UnOp::Neg,
                expr,
            } => {
                if !signed {
                    return Err(Diagnostic::error(
                        DiagnosticCode::InvalidExpression,
                        "负号要求有符号整数或浮点数",
                        Some(node.span.clone()),
                    ));
                }
                return Ok(ArrayLength::Arithmetic(
                    ConstOp::Sub(width),
                    Box::new((
                        ArrayLength::Known(0),
                        self.contextual_const_arithmetic(module, expr, params, Some(&ty))?,
                    )),
                ));
            }
            ExprKind::Unary {
                op: UnOp::BitNot,
                expr,
            } => {
                // 取反等价于与操作数类型的全 1 位型异或；无需扩展符号运算编码。
                let ConstantValue::Int(mask) = in_type(ConstantValue::Int(-1), &ty) else {
                    unreachable!("已校验整数类型")
                };
                return Ok(ArrayLength::Arithmetic(
                    ConstOp::BitXor,
                    Box::new((
                        self.contextual_const_arithmetic(module, expr, params, Some(&ty))?,
                        constant(mask),
                    )),
                ));
            }
            _ => {}
        }
        Err(self.error_at(&node.span, "comptime 泛型实参中的参数表达式必须是整数算术"))
    }
    pub(in super::super) fn unparenthesized_expression(
        &self,
        module: usize,
        mut expression: ExprId,
    ) -> ExprId {
        while let ExprKind::Paren(inner) =
            self.modules[module].arena.exprs[expression.0 as usize].kind
        {
            expression = inner;
        }
        expression
    }

    pub(in super::super) fn range_endpoints(
        &self,
        module: usize,
        expression: ExprId,
    ) -> Option<(ExprId, ExprId)> {
        let iter = self.unparenthesized_expression(module, expression);
        match self.modules[module].arena.exprs[iter.0 as usize].kind {
            ExprKind::Range { start, end } => Some((start, end)),
            _ => None,
        }
    }

    pub fn scoped_array_length(
        &self,
        module: usize,
        expression: ExprId,
    ) -> Result<ArrayLength, Diagnostic> {
        self.array_length(
            module,
            expression,
            &self.parameters_at(
                module,
                &self.modules[module].arena.exprs[expression.0 as usize].span,
            ),
        )
    }
    /// 按名字查找 `span` 作用域内的 comptime 参数：内层 fn 参数优先，其次外层 fn 与关联作用域。
    /// 与 `parameters_at` 的插入顺序一致（内层覆盖外层），但只为单个名字做定向查找，不建整张表。
    pub(in super::super) fn scoped_comptime_parameter(
        &self,
        module: usize,
        span: &crate::Span,
        name: &str,
    ) -> Option<Ty> {
        let arena = &self.modules[module].arena;
        let file = span.file();
        let expansion = span.expansion();
        let start = span.start();
        let end = span.end();
        // `param_fns` 按逆序存储，`rev()` 恢复 `FnId` 升序（内层在前）；首个命中即胜出项。
        for entry in self.param_fns(module).iter().rev() {
            if entry.file != file
                || entry.expansion != expansion
                || entry.start > start
                || entry.end < end
            {
                continue;
            }
            let index = entry.function as usize;
            let owner = &arena.fns[index];
            // 按名字先过滤：仅当 fn 有同名 comptime 参数才跑 `value_const_parameters`，
            // 避免对每个包含 span 的 owner 都执行 `mentions` 全模块扫描。
            let gated = owner
                .params
                .as_slice(&arena.params)
                .iter()
                .any(|parameter| {
                    parameter.comptime
                        && parameter.pat.is_some_and(|pat| {
                            matches!(arena.pats[pat.0 as usize].kind,
                            PatKind::Ident(symbol) if self.name(module, symbol) == name)
                        })
                });
            if gated {
                for (_, param_name, identity) in self.value_const_parameters(CallableId {
                    module,
                    function: index as u32,
                }) {
                    if param_name == name {
                        return Some(Ty::Const(ArrayLength::Param(identity)));
                    }
                }
            }
            for param in owner.generics.as_slice(&arena.generic_params) {
                let (generic_name, ty) = self.generic_binding(module, &param.kind);
                if generic_name == name && matches!(ty, Ty::Const(_)) {
                    return Some(ty);
                }
            }
        }
        self.associated_scope(module, span)
            .get(name)
            .filter(|ty| matches!(ty, Ty::Const(_)))
            .cloned()
    }

    pub fn value_const_parameters(&self, id: CallableId) -> Vec<(usize, String, String)> {
        let parsed = &self.modules[id.module];
        let arena = &parsed.arena;
        let function = &arena.fns[id.function as usize];
        function.params.as_slice(&arena.params).iter().enumerate().filter_map(|(index, parameter)| {
            if !parameter.comptime || !parsed.configured.param_active(function.params.start as usize + index) {
                return None;
            }
            let PatKind::Ident(symbol) = arena.pats[parameter.pat?.0 as usize].kind else { return None };
            let TyKind::Path(path) = arena.tys[parameter.ty?.0 as usize].kind else { return None };
            if self.path(id.module, path) != ["int"] { return None; }
            let name = self.name(id.module, symbol);
            let mentions = |expression: ExprId| {
                let span = &arena.exprs[expression.0 as usize].span;
                function.span.contains(span)
                    && arena.exprs.iter().any(|expr| span.contains(&expr.span)
                        && matches!(expr.kind, ExprKind::Path(path) if self.path(id.module, path) == [name]))
            };
            let used = arena.tys.iter().any(|ty| matches!(ty.kind, TyKind::Array { len, .. } if mentions(len))
                || function.span.contains(&ty.span)
                    && matches!(ty.kind, TyKind::Path(path) if self.path(id.module, path) == [name]))
                || arena.exprs.iter().any(|expr| matches!(expr.kind, ExprKind::Repeat { count, .. } if mentions(count)));
            used.then(|| (index, name.to_owned(), format!("$value-const:{}:{}:{index}", id.module, id.function)))
        }).collect()
    }

    pub(super) fn const_argument(
        &self,
        module: usize,
        expression: ExprId,
        params: &BTreeMap<String, Ty>,
        error: Diagnostic,
        stack: &[DefRef],
        preferred: Option<Namespace>,
    ) -> Result<Ty, Diagnostic> {
        let ExprKind::Path(path) = self.modules[module].arena.exprs[expression.0 as usize].kind
        else {
            return Err(error);
        };
        let parts = self.path(module, path);
        if let Some(value @ Ty::Const(_)) = params.get(&parts.join("::")) {
            return Ok(value.clone());
        }
        if let Ok(definition) = self.resolve_in(module, &parts, preferred)
            && matches!(
                self.modules[definition.module].arena.items[definition.item.0 as usize].kind,
                ItemKind::Const { .. }
            )
        {
            return self
                .array_length_with_context(module, expression, params, stack)
                .map(Ty::Const);
        }
        Err(error)
    }
    pub(in super::super) fn const_parameter_at(
        &self,
        module: usize,
        span: &crate::Span,
        name: &str,
    ) -> Option<Ty> {
        let names = &self.comptime_param_names[module];
        if names.is_empty() || !names.contains(name) {
            return None;
        }
        self.scoped_comptime_parameter(module, span, name)
            .filter(|ty| matches!(ty, Ty::Const(_)))
    }
    pub(super) fn validate_const_generics(&self) -> Result<(), Diagnostic> {
        for (module, parsed) in self.modules.iter().enumerate() {
            for (index, item) in parsed.arena.items.iter().enumerate() {
                if !parsed.configured.item_active(ItemId(index as u32)) {
                    continue;
                }
                let generics = match item.kind {
                    ItemKind::Struct { generics, .. }
                    | ItemKind::Enum { generics, .. }
                    | ItemKind::Union { generics, .. }
                    | ItemKind::Impl { generics, .. } => generics,
                    ItemKind::Function(id) => parsed.arena.fns[id.0 as usize].generics,
                    _ => continue,
                };
                for parameter in generics.as_slice(&parsed.arena.generic_params) {
                    if let GenericParamKind::Comptime { ty, .. } = parameter.kind
                        && self.form(module, ty)? != Ty::int()
                    {
                        return Err(self.error_at(
                            &parsed.arena.tys[ty.0 as usize].span,
                            "comptime 泛型参数目前必须声明为 int",
                        ));
                    }
                }
            }
        }
        Ok(())
    }
    pub(in super::super) fn argument_path(&self, module: usize, arg: GenericArg) -> Option<PathId> {
        let arena = &self.modules[module].arena;
        match arg {
            GenericArg::Type(id) => match arena.tys[id.0 as usize].kind {
                TyKind::Path(path) => Some(path),
                _ => None,
            },
            GenericArg::Expr(id) => match arena.exprs[id.0 as usize].kind {
                ExprKind::Path(path) => Some(path),
                _ => None,
            },
        }
    }

    pub(in super::super) fn ambiguous_argument(&self, module: usize, path: PathId) -> bool {
        let arena = &self.modules[module].arena;
        let [name] = arena.paths[path.0 as usize]
            .segments
            .as_slice(&arena.segments)
        else {
            return false;
        };
        name.args.len == 0
            && self.local_items_by_name[module]
                .get(self.name(module, name.name))
                .is_some_and(|declarations| declarations.len() > 1)
    }

    // 只有单段实参可能在同一模块同时找到类型和值。其余情况不必再查一次类型头，
    // 也保留旧的种类不匹配诊断。形参绑定仍由 form_kind_in 优先处理。
    pub(in super::super) fn type_argument_namespace(
        &self,
        module: usize,
        owner: &[&str],
        position: usize,
        arg: GenericArg,
    ) -> Option<(PathId, Namespace)> {
        let path = self.argument_path(module, arg)?;
        if !self.ambiguous_argument(module, path) {
            return None;
        }
        let namespace = if matches!(owner, ["Option" | "Result" | "Join"]) {
            Namespace::Type
        } else {
            let definition = self.resolve_type(module, owner).ok()?;
            match self.type_parameters(definition).get(position)?.kind {
                GenericParamKind::Type { .. } => Namespace::Type,
                GenericParamKind::Comptime { .. } => Namespace::Value,
            }
        };
        Some((path, namespace))
    }

    fn type_parameters(&self, definition: DefRef) -> &[GenericParam] {
        let parsed = &self.modules[definition.module];
        let generics = match parsed.arena.items[definition.item.0 as usize].kind {
            ItemKind::Struct { generics, .. }
            | ItemKind::Enum { generics, .. }
            | ItemKind::Union { generics, .. }
            | ItemKind::TypeAlias { generics, .. } => generics,
            _ => return &[],
        };
        generics.as_slice(&parsed.arena.generic_params)
    }

    // 省略的是整个实参列表，不是声明中的种类信息。保持常量槽，
    // 让关联函数和记录构造器能在约束尚未收敛时匹配通用 impl。
    pub(in super::super) fn inferred_nominal(
        &self,
        index: usize,
        mut fresh: impl FnMut() -> Ty,
    ) -> Ty {
        let args = self
            .type_parameters(self.nominal[index].definition)
            .iter()
            .map(|parameter| match (&parameter.kind, fresh()) {
                (GenericParamKind::Comptime { .. }, Ty::Var(id)) => {
                    Ty::Const(ArrayLength::inferred(id))
                }
                (_, ty) => ty,
            })
            .collect();
        Ty::Named(index, args)
    }

    pub(in super::super) fn check_generic_kinds(
        &self,
        definition: DefRef,
        arguments: &[Ty],
        span: &crate::Span,
    ) -> Result<(), Diagnostic> {
        for (parameter, argument) in self.type_parameters(definition).iter().zip(arguments) {
            if matches!(parameter.kind, GenericParamKind::Comptime { .. })
                != matches!(argument, Ty::Const(_))
            {
                return Err(self.error_at(span, "类型与 comptime 泛型实参种类不符"));
            }
        }
        Ok(())
    }
    pub fn array_length(
        &self,
        module: usize,
        expression: ExprId,
        params: &BTreeMap<String, Ty>,
    ) -> Result<ArrayLength, Diagnostic> {
        self.array_length_with_context(module, expression, params, &[])
    }

    pub(in super::super) fn array_length_with_context(
        &self,
        module: usize,
        expression: ExprId,
        params: &BTreeMap<String, Ty>,
        stack: &[DefRef],
    ) -> Result<ArrayLength, Diagnostic> {
        let arena = &self.modules[module].arena;
        let inner = self.unparenthesized_expression(module, expression);
        if let ExprKind::Path(path) = arena.exprs[inner.0 as usize].kind {
            let parts = self.path(module, path);
            if parts.len() == 1
                && let Some(Ty::Const(value)) = params.get(parts[0])
            {
                return Ok(value.clone());
            }
        }
        if let Some(length) = self.pending_parameter_length(module, inner) {
            return Ok(length);
        }
        if self.has_const_parameter(module, expression, params) {
            return Err(Diagnostic::error(
                DiagnosticCode::InvalidType,
                "数组长度暂只支持独立的 comptime 泛型参数，不支持参数算术",
                Some(arena.exprs[expression.0 as usize].span.clone()),
            ));
        }
        let value = match self.constant_types.shape(module, expression) {
            Some(value) => value,
            None => self.constant_int_with_context(module, expression, stack)?,
        };
        crate::semantics::numeric::nonnegative_int(value)
            .map(|length| {
                self.constant_types.remember(module, expression, value);
                ArrayLength::Known(length)
            })
            .ok_or_else(|| {
                self.error_at(
                    &arena.exprs[expression.0 as usize].span,
                    "comptime 泛型实参或数组长度必须非负且在 int 范围内",
                )
            })
    }

    pub(in super::super) fn has_const_parameter(
        &self,
        module: usize,
        expression: ExprId,
        params: &BTreeMap<String, Ty>,
    ) -> bool {
        if !params.values().any(|ty| matches!(ty, Ty::Const(_))) {
            return false;
        }
        let arena = &self.modules[module].arena;
        let span = &arena.exprs[expression.0 as usize].span;
        self.const_path_occurrences[module]
            .get_or_init(|| SinglePathOccurrences::new(arena))
            .contains(arena, span, |name| {
                matches!(params.get(self.name(module, name)), Some(Ty::Const(_)))
            })
    }

    pub(in super::super) fn generic_binding(
        &self,
        module: usize,
        kind: &GenericParamKind,
    ) -> (String, Ty) {
        match *kind {
            GenericParamKind::Type { name, .. } => {
                let name = self.name(module, name).to_owned();
                (name.clone(), Ty::Param(name))
            }
            GenericParamKind::Comptime { name, .. } => {
                let name = self.name(module, name).to_owned();
                (name.clone(), Ty::Const(ArrayLength::Param(name)))
            }
        }
    }
}
