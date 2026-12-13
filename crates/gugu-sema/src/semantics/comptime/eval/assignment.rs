//! 先确定编译期局部槽和数组下标，再求右值。跨越右侧求值时不能持有帧内引用。
use super::*;

#[derive(Clone, Copy)]
struct LocalPlace {
    frame: usize,
    slot: usize,
    index: Option<usize>,
}

impl LocalPlace {
    // 右侧可以替换整个数组；写回时从同一个语义槽重新取得当前数组，不能覆盖其它元素。
    fn target<'a>(
        self,
        state: &'a mut EvalState,
        span: &crate::Span,
    ) -> EvalResult<&'a mut ConstantValue> {
        let value = &mut state.frames[self.frame][self.slot].1;
        let Some(index) = self.index else {
            return Ok(value);
        };
        if let ConstantValue::Array(elements) = value
            && let Some(element) = elements.get_mut(index)
        {
            return Ok(element);
        }
        Err(Diagnostic::error(
            DiagnosticCode::InvalidExpression,
            "comptime 数组赋值要求有效的局部数组和下标",
            Some(span.clone()),
        )
        .into())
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
        let Some(destination) = self.assignment_place(module, place, state)? else {
            if op != AssignOp::Assign {
                return Err(self.fail(module, place, "丢弃赋值只允许使用 `=`"));
            }
            self.value(module, rhs, state)?;
            return Ok(());
        };
        // 普通赋值也必须在右值的副作用前检查下标。复合赋值只复制目标值，不复制整个数组。
        let original = destination.target(state, span)?;
        let previous = if let Some(binary) = compound_operator(op) {
            let bytes = original.heap_bytes();
            state.alloc(bytes, span)?;
            Some((binary, destination.target(state, span)?.clone()))
        } else {
            None
        };
        let value = self.value(module, rhs, state)?;
        let result = if let Some((binary, left)) = previous {
            charge_concat(binary, &left, &value, state, span)?;
            evaluate(binary, left, value)
                .ok_or_else(|| self.fail(module, place, "comptime 复合赋值操作数类型不符"))?
        } else {
            value
        };
        *destination.target(state, span)? = result;
        Ok(())
    }

    fn assignment_place(
        &self,
        module: usize,
        place: ExprId,
        state: &mut EvalState,
    ) -> EvalResult<Option<LocalPlace>> {
        let arena = &self.modules[module].arena;
        let (base, index) = match arena.exprs[place.0 as usize].kind {
            ExprKind::Index {
                base,
                index: IndexKind::Expr(index),
            } => (base, Some(index)),
            _ => (place, None),
        };
        let invalid = || self.fail(module, place, "comptime 赋值目标必须是局部绑定");
        let ExprKind::Path(path) = arena.exprs[base.0 as usize].kind else {
            return Err(invalid());
        };
        let names = self.path(module, path);
        let [name] = names.as_slice() else {
            return Err(invalid());
        };
        if index.is_none() && *name == "_" {
            return Ok(None);
        }
        let (frame, slot) = state
            .slot(name)
            .ok_or_else(|| self.fail(module, place, "comptime 赋值只能写入局部绑定"))?;
        let index = if let Some(expression) = index {
            let value = self.int_operand(module, expression, state)?;
            Some(usize::try_from(value).map_err(|_| {
                self.fail(
                    module,
                    expression,
                    "comptime 数组赋值要求有效的局部数组和下标",
                )
            })?)
        } else {
            None
        };
        Ok(Some(LocalPlace { frame, slot, index }))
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
