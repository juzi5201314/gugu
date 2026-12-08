use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum ArrayLength<P = String> {
    Known(u64),
    Param(P),
    Arithmetic(ConstOp, Box<(Self, Self)>),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum ConstOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl ConstOp {
    pub fn from_binary(op: crate::ast::BinOp) -> Option<Self> {
        use crate::ast::BinOp;
        Some(match op {
            BinOp::Add => Self::Add,
            BinOp::Sub => Self::Sub,
            BinOp::Mul => Self::Mul,
            BinOp::Div => Self::Div,
            BinOp::Rem => Self::Rem,
            BinOp::BitAnd => Self::BitAnd,
            BinOp::BitOr => Self::BitOr,
            BinOp::BitXor => Self::BitXor,
            BinOp::Shl => Self::Shl,
            BinOp::Shr => Self::Shr,
            _ => return None,
        })
    }

    fn apply(self, left: i128, right: i128) -> Option<i128> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Sub => left.checked_sub(right),
            Self::Mul => left.checked_mul(right),
            Self::Div => left.checked_div(right),
            Self::Rem => left.checked_rem(right),
            Self::BitAnd => Some(left & right),
            Self::BitOr => Some(left | right),
            Self::BitXor => Some(left ^ right),
            Self::Shl | Self::Shr if !(0..64).contains(&right) => None,
            Self::Shl => left.checked_shl(right as u32),
            Self::Shr => left.checked_shr(right as u32),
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

    pub fn evaluate(&self) -> Result<Option<i128>, &'static str> {
        match self {
            Self::Known(value) => Ok(Some(i128::from(*value))),
            Self::Param(_) => Ok(None),
            Self::Arithmetic(op, operands) => {
                let (Some(left), Some(right)) = (operands.0.evaluate()?, operands.1.evaluate()?)
                else {
                    return Ok(None);
                };
                op.apply(left, right)
                    .map(Some)
                    .ok_or("comptime 泛型实参算术无效：除零、移位越界或整数溢出")
            }
        }
    }

    pub fn try_map<Q, E>(
        &self,
        map: &mut impl FnMut(&P) -> Result<Q, E>,
    ) -> Result<ArrayLength<Q>, E> {
        Ok(match self {
            Self::Known(value) => ArrayLength::Known(*value),
            Self::Param(parameter) => ArrayLength::Param(map(parameter)?),
            Self::Arithmetic(op, operands) => ArrayLength::Arithmetic(
                *op,
                Box::new((operands.0.try_map(map)?, operands.1.try_map(map)?)),
            ),
        })
    }

    pub fn visit_parameters(&self, visit: &mut impl FnMut(&P)) {
        match self {
            Self::Known(_) => {}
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
            Self::Param(name) => name.fmt(f),
            Self::Arithmetic(op, operands) => write!(f, "({} {op:?} {})", operands.0, operands.1),
        }
    }
}
