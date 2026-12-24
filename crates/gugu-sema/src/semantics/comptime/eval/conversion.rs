//! 早期常量中的标量类型构造，与运行时的位宽和 IEEE 转换规则一致。
use super::*;
use crate::ast::GenericArg;

enum BindingType {
    Declared(crate::ast::TyId),
    Inferred(ExprId),
    ArrayElement(ExprId),
}

impl Model<'_> {
    pub(super) fn constant_conversion_type(
        &self,
        module: usize,
        callee: ExprId,
        stack: &mut Vec<DefRef>,
    ) -> Result<Option<Ty>, Diagnostic> {
        let arena = &self.modules[module].arena;
        match arena.exprs[callee.0 as usize].kind {
            ExprKind::Paren(inner) => self.constant_conversion_type(module, inner, stack),
            ExprKind::TypeCallee(ty) => self.form_with_context(module, ty, stack).map(Some),
            ExprKind::Path(path) => {
                let parts = self.path(module, path);
                if let [name] = parts.as_slice()
                    && let Some(ty) = Ty::primitive(name)
                {
                    return Ok(Some(ty));
                }
                let Ok(definition) = self.resolve(module, &parts) else {
                    return Ok(None);
                };
                if !matches!(
                    self.modules[definition.module].arena.items[definition.item.0 as usize].kind,
                    ItemKind::TypeAlias { .. }
                ) {
                    return Ok(None);
                }
                let ty = self.form_arg(
                    module,
                    GenericArg::Expr(callee),
                    &self.parameters_at(module, &arena.exprs[callee.0 as usize].span),
                    stack,
                )?;
                Ok(matches!(ty, Ty::Int { .. } | Ty::Float(_) | Ty::Char).then_some(ty))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn lexical_constant_type(
        &self,
        module: usize,
        expression: ExprId,
        name: crate::intern::Symbol,
        stack: &mut Vec<DefRef>,
    ) -> Result<Option<Ty>, Diagnostic> {
        let Some((pat, source)) = self.lexical_constant_binding(module, expression, name)? else {
            return Ok(None);
        };
        let ty = match source {
            BindingType::Declared(ty) => self.form_with_context(module, ty, stack)?,
            BindingType::Inferred(init) => {
                self.constant_type_scoped(module, init, stack, &mut Vec::new(), true)?
            }
            BindingType::ArrayElement(iter) => {
                let Ty::Array(element, _) =
                    self.constant_type_scoped(module, iter, stack, &mut Vec::new(), true)?
                else {
                    let span = &self.modules[module].arena.exprs[iter.0 as usize].span;
                    return Err(self.error_at(span, "常量循环要求整数范围或固定数组"));
                };
                *element
            }
        };
        self.constant_pattern_binding_type(module, pat, name, ty)
            .map(Some)
    }

    pub(in super::super) fn shadowed_constant_path(
        &self,
        module: usize,
        expression: ExprId,
        path: crate::ast::PathId,
    ) -> bool {
        self.constant_path_binding(module, expression, path)
            .is_some()
    }

    pub(in crate::semantics) fn constant_path_binding(
        &self,
        module: usize,
        expression: ExprId,
        path: crate::ast::PathId,
    ) -> Option<&crate::Span> {
        let name = self.plain_root_name(module, path)?;
        let (pat, _) = self
            .lexical_constant_binding(module, expression, name)
            .ok()??;
        Some(&self.modules[module].arena.pats[pat.0 as usize].span)
    }

    // 条件链右侧只看已经完成的 let 段；同名绑定按从右到左的顺序查找。
    fn condition_binding_before(
        &self,
        module: usize,
        condition: ExprId,
        name: crate::intern::Symbol,
        use_span: &crate::Span,
    ) -> Option<(PatId, ExprId)> {
        let arena = &self.modules[module].arena;
        match arena.condition_part(condition)? {
            crate::ast::ConditionPart::Let { pat, init } => {
                (arena.exprs[condition.0 as usize].span.end() <= use_span.start()
                    && self.constant_pattern_binds(module, pat, name))
                .then_some((pat, init))
            }
            crate::ast::ConditionPart::And { lhs, rhs } => self
                .condition_binding_before(module, rhs, name, use_span)
                .or_else(|| self.condition_binding_before(module, lhs, name, use_span)),
        }
    }

    // 阶段分析只需知道是否存在局部绑定，不能为此重新求值或推断初始化器。
    fn lexical_constant_binding(
        &self,
        module: usize,
        expression: ExprId,
        name: crate::intern::Symbol,
    ) -> Result<Option<(PatId, BindingType)>, Diagnostic> {
        let arena = &self.modules[module].arena;
        let span = &arena.exprs[expression.0 as usize].span;
        let function = arena
            .fns
            .iter()
            .filter(|function| function.span.contains(span))
            .min_by_key(|function| function.span.end() - function.span.start());
        let mut blocks: Vec<_> = arena
            .exprs
            .iter()
            .filter(|expr| {
                matches!(
                    expr.kind,
                    ExprKind::Block { .. }
                        | ExprKind::For { .. }
                        | ExprKind::Match { .. }
                        | ExprKind::If { .. }
                        | ExprKind::While { .. }
                ) && expr.span.contains(span)
                    && function.is_none_or(|function| function.span.contains(&expr.span))
            })
            .collect();
        blocks.sort_unstable_by_key(|block| std::cmp::Reverse(block.span.start()));
        for block in blocks {
            let binding = match block.kind {
                ExprKind::If {
                    cond,
                    then_block: body,
                    ..
                }
                | ExprKind::While { cond, body }
                    if arena.exprs[cond.0 as usize].span.contains(span)
                        || arena.exprs[body.0 as usize].span.contains(span) =>
                {
                    self.condition_binding_before(module, cond, name, span)
                }
                ExprKind::For { pat, iter, body }
                    if arena.exprs[body.0 as usize].span.contains(span)
                        && self.constant_pattern_binds(module, pat, name) =>
                {
                    let Some((start, _)) = self.range_endpoints(module, iter) else {
                        return Ok(Some((pat, BindingType::ArrayElement(iter))));
                    };
                    Some((pat, start))
                }
                ExprKind::Match { scrutinee, arms } => self.modules[module]
                    .active_match_arms(arms)
                    .find(|arm| {
                        (arena.exprs[arm.body.0 as usize].span.contains(span)
                            || arm.guard.is_some_and(|guard| {
                                arena.exprs[guard.0 as usize].span.contains(span)
                            }))
                            && self.constant_pattern_binds(module, arm.pat, name)
                    })
                    .map(|arm| (arm.pat, scrutinee)),
                _ => None,
            };
            if let Some((pat, value)) = binding {
                return Ok(Some((pat, BindingType::Inferred(value))));
            }
            let ExprKind::Block { stmts, .. } = block.kind else {
                continue;
            };
            for statement in self.modules[module].active_statements(stmts).rev() {
                let statement = &arena.stmts[statement.0 as usize];
                let StmtKind::Let { pat, ty, init, .. } = statement.kind else {
                    continue;
                };
                if statement.span.end() > span.start()
                    || !self.constant_pattern_binds(module, pat, name)
                {
                    continue;
                }
                let ty = match (ty, init) {
                    (Some(ty), _) => BindingType::Declared(ty),
                    (None, Some(init)) => BindingType::Inferred(init),
                    (None, None) => {
                        return Err(self.error_at(&statement.span, "常量局部绑定缺少类型或初始值"));
                    }
                };
                return Ok(Some((pat, ty)));
            }
        }
        if let Some(function) = function {
            for parameter in self.modules[module].active_params(function.params) {
                if let (Some(pat), Some(ty)) = (parameter.pat, parameter.ty)
                    && self.constant_pattern_binds(module, pat, name)
                {
                    return Ok(Some((pat, BindingType::Declared(ty))));
                }
            }
        }
        Ok(None)
    }

    // 形如 `let n = 1; let x = n + 9223372036854775807; x` 的初始化表达式
    // 可能由后面的使用点约束为更宽的整数。不能把字面量的默认 int 当成显式声明。
    pub(super) fn unconstrained_integer(&self, module: usize, mut expr: ExprId) -> bool {
        let arena = &self.modules[module].arena;
        loop {
            match arena.exprs[expr.0 as usize].kind {
                ExprKind::Paren(inner) => expr = inner,
                ExprKind::Path(path) if arena.paths[path.0 as usize].segments.len == 1 => {
                    let Some(name) = self.plain_root_name(module, path) else {
                        return false;
                    };
                    let Ok(Some((pat, BindingType::Inferred(init)))) =
                        self.lexical_constant_binding(module, expr, name)
                    else {
                        return false;
                    };
                    if !matches!(arena.pats[pat.0 as usize].kind, PatKind::Ident(_)) {
                        return false;
                    }
                    expr = init;
                }
                _ => return hint::untyped(self, module, expr),
            }
        }
    }

    fn constant_pattern_binds(
        &self,
        module: usize,
        pattern: PatId,
        name: crate::intern::Symbol,
    ) -> bool {
        let arena = &self.modules[module].arena;
        match arena.pats[pattern.0 as usize].kind {
            PatKind::Ident(binding) => binding == name,
            PatKind::At {
                name: binding, pat, ..
            } => binding == name || self.constant_pattern_binds(module, pat, name),
            PatKind::Array {
                prefix,
                ref rest,
                suffix,
            } => {
                rest.as_ref().and_then(|item| item.name) == Some(name)
                    || prefix
                        .as_slice(&arena.pat_ids)
                        .iter()
                        .chain(suffix.as_slice(&arena.pat_ids))
                        .any(|&part| self.constant_pattern_binds(module, part, name))
            }
            PatKind::Tuple(patterns) | PatKind::Or(patterns) => patterns
                .as_slice(&arena.pat_ids)
                .iter()
                .any(|&pattern| self.constant_pattern_binds(module, pattern, name)),
            _ => false,
        }
    }

    fn constant_pattern_binding_type(
        &self,
        module: usize,
        pattern: PatId,
        name: crate::intern::Symbol,
        ty: Ty,
    ) -> Result<Ty, Diagnostic> {
        let arena = &self.modules[module].arena;
        let pattern = &arena.pats[pattern.0 as usize];
        let missing = || self.error_at(&pattern.span, "常量模式与绑定类型不匹配");
        match (&pattern.kind, ty) {
            (PatKind::Ident(binding) | PatKind::At { name: binding, .. }, ty)
                if *binding == name =>
            {
                Ok(ty)
            }
            (PatKind::At { pat, .. }, ty) => {
                self.constant_pattern_binding_type(module, *pat, name, ty)
            }
            (PatKind::Tuple(parts), Ty::Tuple(types)) if parts.len as usize == types.len() => {
                let (&part, ty) = parts
                    .as_slice(&arena.pat_ids)
                    .iter()
                    .zip(types)
                    .find(|(part, _)| self.constant_pattern_binds(module, **part, name))
                    .ok_or_else(missing)?;
                self.constant_pattern_binding_type(module, part, name, ty)
            }
            (
                PatKind::Array {
                    prefix,
                    rest,
                    suffix,
                },
                Ty::Array(element, length),
            ) => {
                let remaining = length
                    .rest_length(prefix.len, suffix.len, rest.is_some())
                    .ok_or_else(missing)?;
                if rest.as_ref().and_then(|item| item.name) == Some(name) {
                    return Ok(Ty::Array(element, remaining));
                }
                let &part = prefix
                    .as_slice(&arena.pat_ids)
                    .iter()
                    .chain(suffix.as_slice(&arena.pat_ids))
                    .find(|&&part| self.constant_pattern_binds(module, part, name))
                    .ok_or_else(missing)?;
                self.constant_pattern_binding_type(module, part, name, *element)
            }
            (PatKind::Or(parts), ty) => {
                // 各选项必须绑定同名同类型的变量，由模式检查器负责验证。
                let &part = parts.as_slice(&arena.pat_ids).first().ok_or_else(missing)?;
                self.constant_pattern_binding_type(module, part, name, ty)
            }
            _ => Err(missing()),
        }
    }
}

pub(super) fn convert(
    value: ConstantValue,
    target: &Ty,
    unsigned: bool,
) -> Result<ConstantValue, &'static str> {
    match (value, target) {
        (value @ ConstantValue::Int(_), Ty::Int { .. }) => Ok(in_type(value, target)),
        (ConstantValue::Int(value), Ty::Float(32)) => {
            let value = if unsigned {
                (value as u128) as f32
            } else {
                value as f32
            };
            Ok(ConstantValue::Float32(value.to_bits()))
        }
        (ConstantValue::Int(value), Ty::Float(64)) => {
            let value = if unsigned {
                (value as u128) as f64
            } else {
                value as f64
            };
            Ok(ConstantValue::Float(value.to_bits()))
        }
        (value @ (ConstantValue::Float(_) | ConstantValue::Float32(_)), Ty::Float(_)) => {
            Ok(in_type(value, target))
        }
        (
            ConstantValue::Float(bits),
            Ty::Int {
                signed,
                bits: width,
            },
        ) => float_to_int(f64::from_bits(bits), *signed, *width),
        (
            ConstantValue::Float32(bits),
            Ty::Int {
                signed,
                bits: width,
            },
        ) => float_to_int(f64::from(f32::from_bits(bits)), *signed, *width),
        (ConstantValue::Int(value), Ty::Char) => u32::try_from(value)
            .ok()
            .and_then(char::from_u32)
            .map(|value| ConstantValue::Int(i128::from(u32::from(value))))
            .ok_or("comptime char 转换要求 Unicode 标量值"),
        _ => Err("comptime 只支持数值标量之间的显式转换"),
    }
}

fn float_to_int(value: f64, signed: bool, bits: u16) -> Result<ConstantValue, &'static str> {
    debug_assert!((1..=128).contains(&bits), "机器整数的位宽在 1 到 128 之间");
    let value = value.trunc();
    let upper = 2.0_f64.powi(i32::from(bits) - i32::from(signed));
    let lower = if signed { -upper } else { 0.0 };
    if !(lower <= value && value < upper) {
        return Err("comptime 浮点转整数的截断结果超出目标范围");
    }
    Ok(ConstantValue::Int(if signed {
        value as i128
    } else {
        (value as u128) as i128
    }))
}
