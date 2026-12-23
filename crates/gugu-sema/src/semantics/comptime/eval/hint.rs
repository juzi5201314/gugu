//! 按需恢复常量类型，不求值另一侧或改变访问顺序。
use super::group::Evidence;
use super::*;
use crate::ast::TyId;

#[derive(Clone, Copy)]
pub(super) enum Hint<'a> {
    None,
    Known(&'a Ty),
    Declared(Option<TyId>),
    Operand(ExprId),
    Peer(ExprId),
    Group(
        &'a Hint<'a>,
        ExprId,
        &'a std::cell::OnceCell<Option<Evidence>>,
    ),
    Argument(DefRef, usize),
    Element(&'a Hint<'a>, usize),
    Field(ExprId, crate::intern::Symbol),
}

impl Hint<'_> {
    pub(super) fn resolve(self, model: &Model<'_>, module: usize, state: &EvalState) -> Option<Ty> {
        let mut stack = state.const_stack.clone();
        match self {
            Self::None => None,
            Self::Known(ty) => Some(ty.clone()),
            Self::Declared(ty) => model.form_with_context(module, ty?, &mut stack).ok(),
            Self::Operand(id) => model.constant_types.get(module, id).or_else(|| {
                model
                    .constant_type_scoped(module, id, &mut stack, &mut Vec::new(), true)
                    .ok()
            }),
            Self::Peer(id) if untyped(model, module, id) || untyped_float(model, module, id) => {
                None
            }
            Self::Peer(id) => Self::Operand(id).resolve(model, module, state),
            Self::Group(..) | Self::Element(..) => self.evidence(model, module, state)?.concrete(),
            Self::Argument(def, index) => {
                let parsed = &model.modules[def.module];
                let ItemKind::Function(id) = parsed.arena.items[def.item.0 as usize].kind else {
                    return None;
                };
                let params = parsed.arena.fns[id.0 as usize].params;
                let param = parsed.active_params(params).nth(index)?;
                model
                    .form_with_context(def.module, param.ty?, &mut stack)
                    .ok()
            }
            Self::Field(base, name) => {
                let ty = Self::Operand(base).resolve(model, module, state)?;
                model
                    .find_field(&ty, model.name(module, name))
                    .map(|(_, ty, _)| ty)
            }
        }
    }

    /// 未定型的一元操作数继承上下文，已定型的操作数保持自身位宽。
    pub(super) fn unary_operand(
        self,
        model: &Model<'_>,
        module: usize,
        expr: ExprId,
        state: &EvalState,
    ) -> Option<Ty> {
        let hint = if untyped(model, module, expr) {
            self
        } else {
            Self::Operand(expr)
        };
        hint.resolve(model, module, state)
    }

    // 先投影元组或数组，再询问当前元素有没有确定类型。未约束的整数不能
    // 仅因默认值为 int，就被当成有符号上下文拒绝一个合法的 u128 字面量。
    fn evidence(self, model: &Model<'_>, module: usize, state: &EvalState) -> Option<Evidence> {
        match self {
            Self::Group(parent, expr, cached) => cached
                .get_or_init(|| {
                    let mut stack = state.const_stack.clone();
                    if let Self::Peer(other) = parent {
                        return model
                            .common_evidence(module, expr, [expr, *other].into_iter(), &mut stack)
                            .ok();
                    }
                    parent
                        .evidence(model, module, state)
                        .or_else(|| model.type_evidence(module, expr, &mut stack).ok())
                })
                .clone(),
            Self::Element(parent, i) => parent.evidence(model, module, state)?.element(i),
            _ => self.resolve(model, module, state).map(Evidence::fixed),
        }
    }
}

// 字面量及其组合受上下文约束，已声明的变量、调用或转换保持自身的数值类型。
pub(super) fn untyped(model: &Model<'_>, module: usize, id: ExprId) -> bool {
    untyped_number(model, module, id, |lit| matches!(lit, LitKind::Int { .. }))
}

pub(super) fn untyped_float(model: &Model<'_>, module: usize, id: ExprId) -> bool {
    untyped_number(model, module, id, |lit| {
        matches!(lit, LitKind::Float { .. })
    })
}

impl Model<'_> {
    /// 符号整数表达式也继承外层的数值约束；已声明的操作数不因上下文改宽。
    pub(in crate::semantics) fn contextual_integer_type(
        &self,
        module: usize,
        expression: ExprId,
        expected: Option<&Ty>,
    ) -> Result<Ty, Diagnostic> {
        let ty = if untyped(self, module, expression)
            && let Some(ty) = expected
        {
            ty.clone()
        } else {
            self.constant_type(module, expression)?
        };
        if matches!(ty, Ty::Int { .. }) {
            Ok(ty)
        } else {
            Err(self.error_at(
                &self.modules[module].arena.exprs[expression.0 as usize].span,
                "comptime 泛型实参中的参数表达式必须是整数算术",
            ))
        }
    }
}

fn untyped_number(
    model: &Model<'_>,
    module: usize,
    id: ExprId,
    accepts: fn(LitKind) -> bool,
) -> bool {
    let untyped = |inner| untyped_number(model, module, inner, accepts);
    match model.modules[module].arena.exprs[id.0 as usize].kind {
        ExprKind::Literal(lit) => accepts(lit),
        ExprKind::Paren(inner)
        | ExprKind::Comptime(inner)
        | ExprKind::Unsafe(inner)
        | ExprKind::Unary {
            expr: inner,
            op: UnOp::BitNot | UnOp::Neg,
        }
        | ExprKind::Block {
            tail: Some(inner), ..
        } => untyped(inner),
        ExprKind::If {
            then_block,
            else_branch: Some(other),
            ..
        } => untyped(then_block) && untyped(other),
        ExprKind::Match { arms, .. } => {
            let mut active = model.modules[module].active_match_arms(arms).peekable();
            active.peek().is_some() && active.all(|arm| untyped(arm.body))
        }
        ExprKind::Binary { lhs, rhs, op } => {
            !comparison::is_comparison(op)
                && untyped(lhs)
                && (matches!(op, BinOp::Shl | BinOp::Shr) || untyped(rhs))
        }
        _ => false,
    }
}
