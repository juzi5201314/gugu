//! 仅当未定宽的整数移位需要上下文时才查询类型，不求值另一侧或改变访问顺序。
use super::*;
use crate::ast::TyId;

#[derive(Clone, Copy)]
pub(super) enum Hint<'a> {
    None,
    Known(&'a Ty),
    Declared(Option<TyId>),
    Operand(ExprId),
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
            Self::Operand(id) => model
                .constant_type_scoped(module, id, &mut stack, &mut Vec::new(), true)
                .ok(),
            Self::Argument(def, index) => {
                let parsed = &model.modules[def.module];
                let ItemKind::Function(id) = parsed.arena.items[def.item.0 as usize].kind else {
                    return None;
                };
                let params = parsed.arena.fns[id.0 as usize].params;
                let (_, param) = params
                    .as_slice(&parsed.arena.params)
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| parsed.configured.param_active(params.start as usize + i))
                    .nth(index)?;
                model
                    .form_with_context(def.module, param.ty?, &mut stack)
                    .ok()
            }
            Self::Element(parent, i) => match parent.resolve(model, module, state)? {
                Ty::Tuple(fields) => fields.into_iter().nth(i),
                Ty::Array(element, _) | Ty::Slice(element) => Some(*element),
                _ => None,
            },
            Self::Field(base, name) => {
                let ty = Self::Operand(base).resolve(model, module, state)?;
                model
                    .find_field(&ty, model.name(module, name))
                    .map(|(_, ty, _)| ty)
            }
        }
    }
}

// 字面量及其组合受上下文约束，已声明的变量、调用或转换保持自身的整数位宽。
pub(super) fn untyped(model: &Model<'_>, module: usize, id: ExprId) -> bool {
    match model.modules[module].arena.exprs[id.0 as usize].kind {
        ExprKind::Literal(LitKind::Int { .. }) => true,
        ExprKind::Paren(inner)
        | ExprKind::Comptime(inner)
        | ExprKind::Unsafe(inner)
        | ExprKind::Unary { expr: inner, .. } => untyped(model, module, inner),
        ExprKind::Binary { lhs, rhs, op } => {
            untyped(model, module, lhs)
                && (matches!(op, BinOp::Shl | BinOp::Shr) || untyped(model, module, rhs))
        }
        _ => false,
    }
}
