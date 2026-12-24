use crate::semantics::comptime::eval::{
    ConstantValue, integer_arithmetic, integer_divide, integer_overflow, integer_panic, shift,
    shift::Width,
};
use crate::semantics::model::Ty;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum ArrayLength<P = String> {
    Known(u64),
    /// 符号运算中的常量位型；负数和超过 u64 的中间值不能作为已知长度发布。
    Constant(i128),
    Param(P),
    Arithmetic(ConstOp, Box<(Self, Self)>),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum ConstOp {
    Add(Width),
    Sub(Width),
    Mul(Width),
    Div(Width),
    Rem(Width),
    BitAnd,
    BitOr,
    BitXor,
    Shl([Width; 2]),
    Shr([Width; 2]),
}

impl ConstOp {
    pub fn from_binary(op: crate::ast::BinOp, widths: [Width; 2]) -> Option<Self> {
        use crate::ast::BinOp;
        let width = widths[0];
        Some(match op {
            BinOp::Add => Self::Add(width),
            BinOp::Sub => Self::Sub(width),
            BinOp::Mul => Self::Mul(width),
            BinOp::Div => Self::Div(width),
            BinOp::Rem => Self::Rem(width),
            BinOp::BitAnd => Self::BitAnd,
            BinOp::BitOr => Self::BitOr,
            BinOp::BitXor => Self::BitXor,
            BinOp::Shl => Self::Shl(widths),
            BinOp::Shr => Self::Shr(widths),
            _ => return None,
        })
    }

    pub(crate) fn is_valid(self) -> bool {
        let valid = |width: Width| matches!(width.bits, 8 | 16 | 32 | 64 | 128);
        match self {
            Self::Add(width)
            | Self::Sub(width)
            | Self::Mul(width)
            | Self::Div(width)
            | Self::Rem(width) => valid(width),
            Self::Shl(widths) | Self::Shr(widths) => widths.into_iter().all(valid),
            _ => true,
        }
    }

    fn apply(self, left: i128, right: i128) -> Option<i128> {
        if !self.is_valid() {
            return None;
        }
        let checked = |op, width| {
            integer_arithmetic(op, [left as u128, right as u128], width).map(|value| value as i128)
        };
        let ty = |width: Width| Ty::Int {
            signed: width.signed,
            bits: width.bits,
        };
        let divide = |op, width| integer_divide(op, left, right, Some(&ty(width)));
        let shifted = |op, [a, b]: [Width; 2]| {
            let ConstantValue::Int(value) = shift::constant(
                op,
                [ConstantValue::Int(left), ConstantValue::Int(right)],
                [&ty(a), &ty(b)],
            )?
            else {
                return None;
            };
            Some(value)
        };
        match self {
            Self::Add(width) => checked(crate::ast::BinOp::Add, width),
            Self::Sub(width) => checked(crate::ast::BinOp::Sub, width),
            Self::Mul(width) => checked(crate::ast::BinOp::Mul, width),
            Self::Div(width) => divide(crate::ast::BinOp::Div, width),
            Self::Rem(width) => divide(crate::ast::BinOp::Rem, width),
            Self::BitAnd => Some(left & right),
            Self::BitOr => Some(left | right),
            Self::BitXor => Some(left ^ right),
            Self::Shl(widths) => shifted(crate::ast::BinOp::Shl, widths),
            Self::Shr(widths) => shifted(crate::ast::BinOp::Shr, widths),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConstEvalError {
    InvalidWidth,
    Operation(ConstOp),
}

impl ConstEvalError {
    pub fn diagnostic(self) -> crate::Diagnostic {
        use crate::ast::BinOp;
        match self {
            Self::Operation(ConstOp::Add(_) | ConstOp::Sub(_) | ConstOp::Mul(_)) => {
                integer_overflow(None)
            }
            Self::Operation(ConstOp::Div(_)) => integer_panic(BinOp::Div, None),
            Self::Operation(ConstOp::Rem(_)) => integer_panic(BinOp::Rem, None),
            Self::Operation(ConstOp::Shl(_)) => integer_panic(BinOp::Shl, None),
            Self::Operation(ConstOp::Shr(_)) => integer_panic(BinOp::Shr, None),
            _ => crate::Diagnostic::error(
                crate::DiagnosticCode::InvalidType,
                "comptime 泛型实参算术的整数位宽无效",
                None,
            ),
        }
    }
}

impl<P> ArrayLength<P> {
    pub fn known(&self) -> Option<u64> {
        self.evaluate()
            .ok()
            .flatten()
            .and_then(|value| value.try_into().ok())
    }

    /// 只有完整 rest 保留符号长度；带固定元素的模式必须在长度已知时检查。
    pub(crate) fn rest_length(self, prefix: u32, suffix: u32, has_rest: bool) -> Option<Self> {
        let fixed = u64::from(prefix) + u64::from(suffix);
        if has_rest && fixed == 0 {
            return Some(self);
        }
        let count = self.known()?.checked_sub(fixed)?;
        (has_rest || count == 0).then_some(Self::Known(count))
    }

    pub fn evaluate(&self) -> Result<Option<i128>, ConstEvalError> {
        match self {
            Self::Known(value) => Ok(Some(i128::from(*value))),
            Self::Constant(value) => Ok(Some(*value)),
            Self::Param(_) => Ok(None),
            Self::Arithmetic(op, operands) => {
                if !op.is_valid() {
                    return Err(ConstEvalError::InvalidWidth);
                }
                let (Some(left), Some(right)) = (operands.0.evaluate()?, operands.1.evaluate()?)
                else {
                    return Ok(None);
                };
                op.apply(left, right)
                    .map(Some)
                    .ok_or(ConstEvalError::Operation(*op))
            }
        }
    }

    pub fn try_map<Q, E>(
        &self,
        map: &mut impl FnMut(&P) -> Result<Q, E>,
    ) -> Result<ArrayLength<Q>, E> {
        Ok(match self {
            Self::Known(value) => ArrayLength::Known(*value),
            Self::Constant(value) => ArrayLength::Constant(*value),
            Self::Param(parameter) => ArrayLength::Param(map(parameter)?),
            Self::Arithmetic(op, operands) => ArrayLength::Arithmetic(
                *op,
                Box::new((operands.0.try_map(map)?, operands.1.try_map(map)?)),
            ),
        })
    }

    pub fn visit_parameters(&self, visit: &mut impl FnMut(&P)) {
        match self {
            Self::Known(_) | Self::Constant(_) => {}
            Self::Param(parameter) => visit(parameter),
            Self::Arithmetic(_, operands) => {
                operands.0.visit_parameters(visit);
                operands.1.visit_parameters(visit);
            }
        }
    }
}

impl<P: std::fmt::Display> std::fmt::Display for ArrayLength<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Known(value) => value.fmt(f),
            Self::Constant(value) => value.fmt(f),
            Self::Param(name) => name.fmt(f),
            Self::Arithmetic(op, operands) => write!(f, "({} {op:?} {})", operands.0, operands.1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arithmetic(op: ConstOp, left: i128, right: i128) -> ArrayLength {
        ArrayLength::Arithmetic(
            op,
            Box::new((ArrayLength::Constant(left), ArrayLength::Constant(right))),
        )
    }

    #[test]
    fn serialized_arithmetic_retains_width_and_wide_intermediate_constants() {
        let unsigned = Width {
            signed: false,
            bits: 128,
        };
        let intermediate = arithmetic(ConstOp::Add(unsigned), i128::MAX, 1);
        let value: ArrayLength = ArrayLength::Arithmetic(
            ConstOp::Sub(unsigned),
            Box::new((intermediate, ArrayLength::Constant(i128::MAX))),
        );
        let bytes = crate::canonical::to_vec(&value).unwrap();
        let decoded: ArrayLength = crate::canonical::from_slice(&bytes).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(decoded.known(), Some(1));
        let signed = Width {
            signed: true,
            bits: 64,
        };
        assert!(
            arithmetic(ConstOp::Add(signed), i64::MAX as i128, 1)
                .evaluate()
                .is_err()
        );
        assert_eq!(
            arithmetic(ConstOp::Sub(signed), 0, i64::MAX as i128).evaluate(),
            Ok(Some(-(i64::MAX as i128))),
        );
        assert!(
            arithmetic(ConstOp::Sub(signed), 0, i64::MIN as i128)
                .evaluate()
                .is_err()
        );
    }

    #[test]
    fn decoded_arithmetic_rejects_invalid_integer_widths_without_panicking() {
        for bits in [0, 1, 7, 65, 129, u16::MAX] {
            for signed in [false, true] {
                let width = Width { signed, bits };
                let valid = Width {
                    signed: true,
                    bits: 64,
                };
                for op in [
                    ConstOp::Add(width),
                    ConstOp::Sub(width),
                    ConstOp::Mul(width),
                    ConstOp::Div(width),
                    ConstOp::Rem(width),
                    ConstOp::Shl([width, valid]),
                    ConstOp::Shl([valid, width]),
                    ConstOp::Shr([width, valid]),
                    ConstOp::Shr([valid, width]),
                ] {
                    let bytes = crate::canonical::to_vec(&arithmetic(op, 1, 1)).unwrap();
                    let decoded: ArrayLength = crate::canonical::from_slice(&bytes).unwrap();
                    assert!(!op.is_valid());
                    assert!(decoded.evaluate().is_err(), "{op:?}");
                    let pending: ArrayLength = ArrayLength::Arithmetic(
                        op,
                        Box::new((ArrayLength::Param("n".into()), ArrayLength::Known(1))),
                    );
                    assert_eq!(pending.evaluate(), Err(ConstEvalError::InvalidWidth));
                }
            }
        }
    }
}
