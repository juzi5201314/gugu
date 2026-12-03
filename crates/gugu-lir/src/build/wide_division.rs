//! 128 位除余在 LIR 中形成有界长除循环，沿用普通 SSA、poll 与机器整数 lowering。

use super::Builder;
use crate::body::{BlockId, Condition, IntOp, Op, Origin, Terminator, Type, ValueId, ValueType};

impl Builder<'_> {
    pub(super) fn wide_division(
        &mut self,
        left: &[ValueId],
        right: &[ValueId],
        signed: bool,
        remainder: bool,
    ) -> Vec<ValueId> {
        let zero = self.constant(0, Type::I64);
        let (left, right, sign) = if signed {
            let shift = self.constant(63, Type::I64);
            let left_sign = self.wide_int(IntOp::ShrSigned, left[1], shift);
            let right_sign = self.wide_int(IntOp::ShrSigned, right[1], shift);
            let sign = if remainder {
                left_sign
            } else {
                self.wide_int(IntOp::Xor, left_sign, right_sign)
            };
            (
                self.wide_apply_sign(left, left_sign),
                self.wide_apply_sign(right, right_sign),
                sign,
            )
        } else {
            ([left[0], left[1]], [right[0], right[1]], zero)
        };
        let (quotient, rest) = self.wide_unsigned_division(left, right, zero);
        let value = if remainder { rest } else { quotient };
        if signed {
            self.wide_apply_sign(&value, sign).to_vec()
        } else {
            value.to_vec()
        }
    }

    fn wide_unsigned_division(
        &mut self,
        dividend: [ValueId; 2],
        divisor: [ValueId; 2],
        zero: ValueId,
    ) -> ([ValueId; 2], [ValueId; 2]) {
        let count = self.constant(128, Type::I64);
        let step = self.fresh(self.source.clone(), false);
        let done = self.fresh(self.source.clone(), false);
        let params: [_; 5] = std::array::from_fn(|index| {
            self.result_parameter(step, ValueType::scalar(Type::I64), index as u32)
        });
        self.wide_loop_edge(
            step,
            &params,
            &[dividend[0], dividend[1], zero, zero, count],
        );
        self.current = step;
        let (quotient, rest) = self.wide_division_step(&params, divisor);
        let one = self.constant(1, Type::I64);
        let remaining = self.wide_int(IntOp::Sub, params[4], one);
        let again = self.compare_value(Condition::Ne, false, remaining, zero);
        let back = self.edge(step, false);
        for (parameter, value) in
            params
                .into_iter()
                .zip([quotient[0], quotient[1], rest[0], rest[1], remaining])
        {
            self.fixed_edges.push((back, parameter, value));
        }
        let exit = self.edge(done, false);
        self.blocks[step.index()].terminator = Some(Terminator::Branch {
            condition: again,
            yes: back,
            no: exit,
        });
        self.current = done;
        (quotient, rest)
    }

    fn wide_loop_edge(&mut self, to: BlockId, parameters: &[ValueId], values: &[ValueId]) {
        let edge = self.edge(to, false);
        for (&parameter, &value) in parameters.iter().zip(values) {
            self.fixed_edges.push((edge, parameter, value));
        }
        self.blocks[self.current.index()].terminator = Some(Terminator::Jump(edge));
    }

    fn wide_division_step(
        &mut self,
        state: &[ValueId; 5],
        divisor: [ValueId; 2],
    ) -> ([ValueId; 2], [ValueId; 2]) {
        let one = self.constant(1, Type::I64);
        let shift = self.constant(63, Type::I64);
        let top = self.wide_int(IntOp::ShrUnsigned, state[1], shift);
        let low_top = self.wide_int(IntOp::ShrUnsigned, state[0], shift);
        let quotient_low = self.wide_int(IntOp::Shl, state[0], one);
        let quotient_high = self.wide_int(IntOp::Shl, state[1], one);
        let quotient_high = self.wide_int(IntOp::Or, quotient_high, low_top);
        let rest_top = self.wide_int(IntOp::ShrUnsigned, state[2], shift);
        // 余数左移可产生第 129 位；该位为 1 时减除数必定成立，不能只比较截断后的两字。
        let overflow = self.wide_int(IntOp::ShrUnsigned, state[3], shift);
        let rest_low = self.wide_int(IntOp::Shl, state[2], one);
        let rest_low = self.wide_int(IntOp::Or, rest_low, top);
        let rest_high = self.wide_int(IntOp::Shl, state[3], one);
        let rest_high = self.wide_int(IntOp::Or, rest_high, rest_top);
        let (difference, borrow) = self.wide_subtract([rest_low, rest_high], divisor);
        let can_subtract = self.wide_int(IntOp::Xor, borrow, one);
        let can_subtract = self.wide_int(IntOp::Or, can_subtract, overflow);
        let zero = self.constant(0, Type::I64);
        let condition = self.compare_value(Condition::Ne, false, can_subtract, zero);
        let rest = std::array::from_fn(|index| {
            self.emit_one(
                Op::Select,
                &[condition, difference[index], [rest_low, rest_high][index]],
                ValueType::scalar(Type::I64),
                Origin::None,
            )
        });
        let quotient_low = self.wide_int(IntOp::Or, quotient_low, can_subtract);
        ([quotient_low, quotient_high], rest)
    }

    fn wide_int(&mut self, op: IntOp, left: ValueId, right: ValueId) -> ValueId {
        self.emit_one(
            Op::Integer(op),
            &[left, right],
            ValueType::scalar(Type::I64),
            Origin::None,
        )
    }

    fn wide_subtract(
        &mut self,
        left: [ValueId; 2],
        right: [ValueId; 2],
    ) -> ([ValueId; 2], ValueId) {
        let mut borrow = self.constant(0, Type::I64);
        let value = std::array::from_fn(|index| {
            let result = self.emit(
                Op::Integer(IntOp::SubBorrow),
                &[left[index], right[index], borrow],
                &[
                    (ValueType::scalar(Type::I64), Origin::None),
                    (ValueType::scalar(Type::I64), Origin::None),
                ],
            );
            borrow = result[1];
            result[0]
        });
        (value, borrow)
    }

    fn wide_apply_sign(&mut self, value: &[ValueId], sign: ValueId) -> [ValueId; 2] {
        let value = std::array::from_fn(|index| self.wide_int(IntOp::Xor, value[index], sign));
        self.wide_subtract(value, [sign, sign]).0
    }
}
