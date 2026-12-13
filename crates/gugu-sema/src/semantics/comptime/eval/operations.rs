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

/// 两个常量阶段都按实际类型检查完整 128 位乘积或和、差，不按保存位型的类型判断溢出。
pub fn wide_arithmetic(op: BinOp, [a, b]: [u128; 2], signed: bool) -> Option<u128> {
    if signed {
        let (a, b) = (a as i128, b as i128);
        return match op {
            BinOp::Add => a.checked_add(b),
            BinOp::Sub => a.checked_sub(b),
            BinOp::Mul => a.checked_mul(b),
            _ => None,
        }
        .map(|v| v as u128);
    }
    match op {
        BinOp::Add => a.checked_add(b),
        BinOp::Sub => a.checked_sub(b),
        BinOp::Mul => a.checked_mul(b),
        _ => None,
    }
}

pub fn integer_overflow(span: Option<crate::Span>) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::ComptimePanic,
        "编译期求值 panic：整数运算溢出",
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
        // 普通非负 int 的和、积在 i128 中可精确表示。跨越最高位时按实际类型
        // 判断溢出；u128 的有符号存储位型本身不表示数学上的负数。
        if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul)
            && let [ConstantValue::Int(a), ConstantValue::Int(b)] = &values
            && (*a < 0
                || *b < 0
                || *a > i128::from(i64::MAX)
                || *b > i128::from(i64::MAX)
                || (op == BinOp::Sub && a < b))
            && let Some(Ty::Int { signed, bits: 128 }) =
                self.integer_type(module, operands, state, hint)
        {
            let result =
                wide_arithmetic(op, [*a as u128, *b as u128], signed).ok_or_else(|| {
                    let span = &self.modules[module].arena.exprs[operands[1].0 as usize].span;
                    integer_overflow(Some(span.clone()))
                })?;
            return Ok(Some(ConstantValue::Int(result as i128)));
        }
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

    fn integer_type(
        &self,
        module: usize,
        operands: [ExprId; 2],
        state: &EvalState,
        hint: Hint<'_>,
    ) -> Option<Ty> {
        let untyped = operands.map(|id| hint::untyped(self, module, id));
        if untyped == [true, true]
            && let Some(ty @ Ty::Int { .. }) = hint.resolve(self, module, state)
        {
            return Some(ty);
        }
        let [left, right] = operands.map(|id| Hint::Operand(id).resolve(self, module, state));
        match (left, right) {
            (Some(a @ Ty::Int { .. }), Some(b @ Ty::Int { .. })) if a == b || untyped[1] => Some(a),
            (Some(Ty::Int { .. }), Some(b @ Ty::Int { .. })) if untyped[0] => Some(b),
            (Some(ty @ Ty::Int { .. }), None) | (None, Some(ty @ Ty::Int { .. })) => Some(ty),
            _ => None,
        }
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
            let ty = self.integer_type(module, operands, state, hint);
            return divide(op, *a, *b, ty.as_ref()).map(ConstantValue::Int);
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
