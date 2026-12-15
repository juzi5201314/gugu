//! 赋值、下标读取与固定数组遍历共用局部槽和投影；跨越右侧或循环体求值时不能持有帧内引用。
use super::*;
use crate::ast::PathId;

#[derive(Clone, Copy)]
enum Projection<'m> {
    Field(&'m str),
    Tuple(usize),
    Index(i128, &'m crate::Span),
}

#[derive(Clone, Copy)]
pub(super) enum PlaceUse {
    Write,
    Read,
    Iterate,
}

impl PlaceUse {
    fn index_error(self) -> &'static str {
        match self {
            Self::Write => "comptime 数组赋值要求有效的局部数组和下标",
            Self::Read => "comptime 数组读取要求有效的局部数组和下标",
            Self::Iterate => "comptime 数组遍历要求有效的局部数组和下标",
        }
    }
}

pub(super) struct LocalPlace<'m> {
    usage: PlaceUse,
    frame: usize,
    slot: usize,
    path: Vec<Projection<'m>>,
}

impl LocalPlace<'_> {
    // 右侧可以替换任意一层聚合；写回时从原槽出发，不能覆盖其它字段或元素。
    pub(super) fn target<'a>(
        &self,
        state: &'a mut EvalState,
        span: &crate::Span,
    ) -> EvalResult<&'a mut ConstantValue> {
        let mut value = &mut state.frames[self.frame][self.slot].1;
        for &step in &self.path {
            value = match (step, value) {
                (Projection::Field(name), ConstantValue::Struct(fields)) => fields.get_mut(name),
                (Projection::Tuple(index), ConstantValue::Tuple(fields)) => fields.get_mut(index),
                (Projection::Index(raw, site), ConstantValue::Array(elements)) => {
                    let index = checked_array_index(raw, elements.len(), || Some(site.clone()))?;
                    Some(&mut elements[index])
                }
                (Projection::Index(index, _), ConstantValue::Tuple(elements))
                    if matches!(self.usage, PlaceUse::Read) =>
                {
                    usize::try_from(index)
                        .ok()
                        .and_then(|index| elements.get_mut(index))
                }
                _ => None,
            }
            .ok_or_else(|| {
                let message = match step {
                    Projection::Index(..) => self.usage.index_error(),
                    Projection::Field(_) | Projection::Tuple(_) => match self.usage {
                        PlaceUse::Write => "comptime 字段赋值要求有效的局部聚合和字段",
                        PlaceUse::Read => "comptime 字段读取要求有效的局部聚合和字段",
                        PlaceUse::Iterate => "comptime 数组遍历要求有效的局部聚合和字段",
                    },
                };
                Diagnostic::error(
                    DiagnosticCode::InvalidExpression,
                    message,
                    Some(span.clone()),
                )
            })?;
        }
        Ok(value)
    }
}

impl Model<'_> {
    pub(super) fn assign(
        &self,
        module: usize,
        place: ExprId,
        op: AssignOp,
        rhs: ExprId,
        state: &mut EvalState,
    ) -> EvalResult<()> {
        let span = &self.modules[module].arena.exprs[place.0 as usize].span;
        let Some(destination) = self.local_place(module, place, state, PlaceUse::Write)? else {
            if op != AssignOp::Assign {
                return Err(self.fail(module, place, "丢弃赋值只允许使用 `=`"));
            }
            self.value(module, rhs, state)?;
            return Ok(());
        };
        // 普通赋值也必须先检查最终投影。复合赋值只复制目标值，不复制整个聚合。
        let original = destination.target(state, span)?;
        let previous = if let Some(binary) = compound_operator(op) {
            let bytes = original.heap_bytes();
            state.alloc(bytes, span)?;
            Some((binary, destination.target(state, span)?.clone()))
        } else {
            None
        };
        let hint = if matches!(op, AssignOp::Shl | AssignOp::Shr) {
            Hint::None
        } else {
            Hint::Operand(place)
        };
        let value = self.hinted_value(module, rhs, state, hint)?;
        let result = if let Some((binary, left)) = previous {
            charge_concat(binary, &left, &value, state, span)?;
            self.checked_binary_value(
                module,
                [place, rhs],
                binary,
                [left, value],
                state,
                Hint::None,
            )?
            .ok_or_else(|| self.fail(module, place, "comptime 复合赋值操作数类型不符"))?
        } else {
            value
        };
        *destination.target(state, span)? = result;
        Ok(())
    }

    pub(super) fn local_place(
        &self,
        module: usize,
        place: ExprId,
        state: &mut EvalState,
        usage: PlaceUse,
    ) -> EvalResult<Option<LocalPlace<'_>>> {
        let arena = &self.modules[module].arena;
        let Some((root, chain)) = self.projection_root(module, place, state, usage)? else {
            return Ok(None);
        };
        let names = self.path(module, root);
        let [name, fields @ ..] = names.as_slice() else {
            return Err(self.fail(module, place, "comptime 赋值目标必须是局部绑定"));
        };
        if fields.is_empty() && chain.is_empty() && *name == "_" {
            return Ok(None);
        }
        let Some((frame, slot)) = state.slot(name) else {
            if !matches!(usage, PlaceUse::Write) {
                // 模块常量和临时值交回普通求值路径，不提前执行任何下标。
                return Ok(None);
            }
            return Err(self.fail(module, place, "comptime 赋值只能写入局部绑定"));
        };
        if !matches!(usage, PlaceUse::Write) {
            let span = &arena.exprs[place.0 as usize].span;
            // 普通下标读取已在 hinted_value 中计过最外层一步。
            if matches!(usage, PlaceUse::Iterate) {
                state.step(span)?;
            }
            if !fields.is_empty() {
                self.check_capability(module, &names, span, state)?;
            }
        }
        let mut destination = LocalPlace {
            usage,
            frame,
            slot,
            path: Vec::with_capacity(fields.len() + chain.len()),
        };
        // 点分路径附带的字段总在外层括号、下标或元组投影之前。
        for &field in fields {
            state.step(&arena.exprs[place.0 as usize].span)?;
            destination.path.push(Projection::Field(field));
        }
        for part in chain.into_iter().rev() {
            let expression = &arena.exprs[part.0 as usize];
            let step = match expression.kind {
                ExprKind::Field { name, .. } => Projection::Field(self.name(module, name)),
                ExprKind::TupleField { index, .. } => Projection::Tuple(index as usize),
                ExprKind::Index {
                    index: IndexKind::Expr(index),
                    ..
                } => {
                    // 先检查已有投影，不能在第一层越界后执行下一层下标的副作用。
                    destination.target(state, &expression.span)?;
                    let value = self.int_operand(module, index, state)?;
                    Projection::Index(value, &arena.exprs[index.0 as usize].span)
                }
                _ => unreachable!("只保存字段和下标"),
            };
            destination.path.push(step);
        }
        Ok(Some(destination))
    }

    fn projection_root(
        &self,
        module: usize,
        mut base: ExprId,
        state: &mut EvalState,
        usage: PlaceUse,
    ) -> EvalResult<Option<(PathId, Vec<ExprId>)>> {
        let arena = &self.modules[module].arena;
        let mut chain = Vec::new();
        loop {
            let expression = &arena.exprs[base.0 as usize];
            match expression.kind {
                ExprKind::Path(path) if self.plain_root_name(module, path).is_some() => {
                    return Ok(Some((path, chain)));
                }
                ExprKind::Paren(inner) => base = inner,
                ExprKind::Field { base: parent, .. }
                | ExprKind::TupleField { base: parent, .. }
                | ExprKind::Index {
                    base: parent,
                    index: IndexKind::Expr(_),
                } => {
                    chain.push(base);
                    base = parent;
                }
                _ if !matches!(usage, PlaceUse::Write) => return Ok(None),
                _ => return Err(self.fail(module, base, "comptime 赋值目标必须是局部绑定")),
            }
            state.step(&expression.span)?;
        }
    }
}

fn compound_operator(op: AssignOp) -> Option<BinOp> {
    Some(match op {
        AssignOp::Assign => return None,
        AssignOp::Add => BinOp::Add,
        AssignOp::Sub => BinOp::Sub,
        AssignOp::Mul => BinOp::Mul,
        AssignOp::Div => BinOp::Div,
        AssignOp::Rem => BinOp::Rem,
        AssignOp::BitAnd => BinOp::BitAnd,
        AssignOp::BitOr => BinOp::BitOr,
        AssignOp::BitXor => BinOp::BitXor,
        AssignOp::Shl => BinOp::Shl,
        AssignOp::Shr => BinOp::Shr,
    })
}
