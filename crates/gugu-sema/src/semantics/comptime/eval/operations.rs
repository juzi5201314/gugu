//! 早期二元表达式和复合赋值共享按需的操作数类型恢复，不重复执行操作数。
use super::*;

/// 只有实际执行且类型成立的整数运算才报告 panic，不能把它当作缺失的常量结果。
pub fn integer_panic(op: BinOp, span: Option<crate::Span>) -> Diagnostic {
    let reason = match op {
        BinOp::Div => "整数除零",
        BinOp::Rem => "整数取余的除数为零",
        BinOp::Shl | BinOp::Shr => "移位量不能为负数",
        _ => unreachable!("此运算不产生整数除零或负移位量"),
    };
    Diagnostic::error(
        DiagnosticCode::ComptimePanic,
        format!("编译期求值 panic：{reason}"),
        span,
    )
}

impl Model<'_> {
    pub(super) fn checked_binary_value(
        &self,
        module: usize,
        operands: [ExprId; 2],
        op: BinOp,
        values: [ConstantValue; 2],
        state: &EvalState,
        hint: Hint<'_>,
    ) -> EvalResult<Option<ConstantValue>> {
        // 先按实际位宽求值，不能把设置了最高位的无符号移位量误判成负数。
        let can_trap = matches!(
            (&values, op),
            (
                [ConstantValue::Int(_), ConstantValue::Int(0)],
                BinOp::Div | BinOp::Rem
            ) | (
                [ConstantValue::Int(_), ConstantValue::Int(_)],
                BinOp::Shl | BinOp::Shr
            )
        );
        let result = self.binary_value(module, operands, op, values, state, hint);
        // char 也用 Int 存储。类型不成立的操作留给类型检查器，不用 panic 掩盖原诊断。
        if result.is_none()
            && can_trap
            && let [Some(lhs @ Ty::Int { .. }), Some(rhs @ Ty::Int { .. })] =
                operands.map(|id| Hint::Operand(id).resolve(self, module, state))
            && (matches!(op, BinOp::Shl | BinOp::Shr)
                || lhs == rhs
                || operands.iter().any(|id| hint::untyped(self, module, *id)))
        {
            let span = &self.modules[module].arena.exprs[operands[1].0 as usize].span;
            return Err(integer_panic(op, Some(span.clone())).into());
        }
        Ok(result)
    }

    fn binary_value(
        &self,
        module: usize,
        operands: [ExprId; 2],
        op: BinOp,
        [left, right]: [ConstantValue; 2],
        state: &EvalState,
        hint: Hint<'_>,
    ) -> Option<ConstantValue> {
        let types = || operands.map(|id| Hint::Operand(id).resolve(self, module, state));
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            let [left_ty, right_ty] = types();
            let contextual = if hint::untyped(self, module, operands[0]) {
                hint.resolve(self, module, state)
                    .filter(|ty| matches!(ty, Ty::Int { .. }))
            } else {
                None
            };
            let int = Ty::int();
            let left_ty = contextual.as_ref().or(left_ty.as_ref()).unwrap_or(&int);
            let right_ty = right_ty.as_ref().unwrap_or(&int);
            return shift::constant(op, [left, right], [left_ty, right_ty]);
        }
        if comparison::needs_type(op, &left, &right) {
            return comparison::early(op, &left, &right, types().each_ref().map(Option::as_ref));
        }
        if matches!(op, BinOp::Div | BinOp::Rem)
            && let (ConstantValue::Int(a), ConstantValue::Int(b)) = (&left, &right)
            && (*a < 0 || *b < 0)
        {
            // 非负位型的商余与符号无关。任一侧都可能只是默认 int 的字面量。
            let operands = types();
            let ty = operands
                .iter()
                .flatten()
                .find(|ty| matches!(ty, Ty::Int { .. }) && **ty != Ty::int())
                .or_else(|| {
                    operands
                        .iter()
                        .flatten()
                        .find(|ty| matches!(ty, Ty::Int { .. }))
                });
            return divide(op, *a, *b, ty).map(ConstantValue::Int);
        }
        evaluate(op, left, right)
    }
}

// Int 的 i128 只承载位型。窄整数的最小值除以 -1 时也必须在下一次使用前回到原宽度。
pub(super) fn divide(op: BinOp, a: i128, b: i128, ty: Option<&Ty>) -> Option<i128> {
    if let Some(Ty::Int {
        signed: false,
        bits,
    }) = ty
    {
        let mask = u128::MAX >> (128 - bits);
        let (a, b) = (a as u128 & mask, b as u128 & mask);
        return Some(if op == BinOp::Div {
            a.checked_div(b)? as i128
        } else {
            a.checked_rem(b)? as i128
        });
    }
    if b == 0 {
        return None;
    }
    if op == BinOp::Rem {
        return Some(a.wrapping_rem(b));
    }
    if let Some(Ty::Int { bits, .. }) = ty
        && b == -1
        && a == i128::MIN >> (128 - bits)
    {
        return Some(a);
    }
    Some(a.wrapping_div(b))
}
