//! 在收集实例边之前折叠仅依赖 comptime 参数的分支，保留运行时条件。
use super::*;
use crate::ast::{BinOp, UnOp};
use crate::semantics::comptime::eval::{ConstantValue, evaluate, in_type, shift};

impl Expander<'_, '_> {
    pub(super) fn specialize_branch(
        &mut self,
        source: hir::ExprId,
        map: &Map,
        bindings: &BTreeMap<String, Ty>,
    ) -> Result<bool, Diagnostic> {
        let output = (source.0 + map.expressions) as usize;
        match self.source.expressions[source.index()].kind.clone() {
            hir::ExprKind::If {
                condition,
                then_value,
                else_value,
            } => {
                let Some(ConstantValue::Bool(condition)) =
                    constant(self.context, self.source, condition, bindings)
                else {
                    return Ok(false);
                };
                let selected = if condition {
                    Some(then_value)
                } else {
                    else_value
                };
                if let Some(selected) = selected {
                    self.visit(selected, map, bindings)?;
                }
                self.output.expressions[output].kind = hir::ExprKind::Block {
                    statements: 0..0,
                    tail: selected.map(|id| hir::ExprId(id.0 + map.expressions)),
                    end_plan: None,
                };
            }
            hir::ExprKind::Block {
                statements, tail, ..
            } => {
                for (index, &statement) in self.source.statement_ids
                    [statements.start as usize..statements.end as usize]
                    .iter()
                    .enumerate()
                {
                    let children = rebase::statement_children(self.source, statement);
                    for child in children {
                        self.visit(child, map, bindings)?;
                    }
                    let statement = hir::StmtId(statement.0 + map.statements);
                    if self.statement_diverges(statement) {
                        if let hir::ExprKind::Block {
                            statements, tail, ..
                        } = &mut self.output.expressions[output].kind
                        {
                            statements.end = statements.start + index as u32 + 1;
                            *tail = None;
                        }
                        return Ok(true);
                    }
                }
                if let Some(tail) = tail {
                    self.visit(tail, map, bindings)?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn statement_diverges(&self, statement: hir::StmtId) -> bool {
        match self.output.statements[statement.index()].kind {
            hir::StatementKind::Expression(value)
            | hir::StatementKind::Let {
                value: Some(value), ..
            } => self.diverges(value),
            hir::StatementKind::Assign { place, value, .. } => {
                self.diverges(place) || self.diverges(value)
            }
            _ => false,
        }
    }
    fn diverges(&self, id: hir::ExprId) -> bool {
        match &self.output.expressions[id.index()].kind {
            hir::ExprKind::Exit { .. } => true,
            hir::ExprKind::Block {
                statements, tail, ..
            } => {
                self.output.statement_ids[statements.start as usize..statements.end as usize]
                    .iter()
                    .any(|&statement| self.statement_diverges(statement))
                    || tail.is_some_and(|tail| self.diverges(tail))
            }
            _ => matches!(
                self.module.types[self.output.expression_types[id.index()].index()],
                hir::Type::Never
            ),
        }
    }
}

pub(super) fn constant(
    context: &MonoContext<'_>,
    source: &hir::Owner,
    id: hir::ExprId,
    bindings: &BTreeMap<String, Ty>,
) -> Option<ConstantValue> {
    let recur = |id| constant(context, source, id, bindings);
    let value = match &source.expressions[id.index()].kind {
        hir::ExprKind::Literal(hir::Literal::Integer(value)) => ConstantValue::Int(*value as i128),
        hir::ExprKind::Literal(hir::Literal::Bool(value)) => ConstantValue::Bool(*value),
        hir::ExprKind::Resolved(hir::Res::ConstParameter(ty)) => {
            let Ty::Const(value) = context.type_at(*ty, bindings).ok()? else {
                return None;
            };
            ConstantValue::Int(i128::from(value.known()?))
        }
        hir::ExprKind::Unary { operation, value } => match (operation, recur(*value)?) {
            (UnOp::Neg, ConstantValue::Int(value)) => ConstantValue::Int(value.checked_neg()?),
            (UnOp::BitNot, ConstantValue::Int(value)) => ConstantValue::Int(!value),
            (UnOp::Not, ConstantValue::Bool(value)) => ConstantValue::Bool(!value),
            _ => return None,
        },
        hir::ExprKind::Binary {
            operation,
            left,
            right,
            dispatch: None,
        } => {
            let value = recur(*left)?;
            match (operation, &value) {
                (BinOp::And, ConstantValue::Bool(false))
                | (BinOp::Or, ConstantValue::Bool(true)) => value,
                (BinOp::Shl | BinOp::Shr, _) => {
                    let [lhs, rhs] = [left, right].map(|expr| {
                        context
                            .type_at(source.expression_types[expr.index()], bindings)
                            .ok()
                    });
                    shift::constant(*operation, [value, recur(*right)?], [&lhs?, &rhs?])?
                }
                _ => evaluate(*operation, value, recur(*right)?)?,
            }
        }
        _ => return None,
    };
    let ty = context
        .type_at(source.expression_types[id.index()], bindings)
        .ok()?;
    Some(in_type(value, &ty))
}
