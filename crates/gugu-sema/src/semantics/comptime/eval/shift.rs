//! 早期常量、晚期常量和单态化分支折叠使用同一移位规则。
use super::{BinOp, ConstantValue, Ty, in_type};

#[derive(
    Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct Width {
    pub signed: bool,
    pub bits: u16,
}

impl Width {
    fn new(ty: &Ty) -> Option<Self> {
        match *ty {
            Ty::Int { signed, bits } => Some(Self { signed, bits }),
            _ => None,
        }
    }
}

/// 各操作数先按自己的位宽解释。负移位量不折叠；非负移位量只对左侧位宽取模。
pub fn apply(op: BinOp, [a, b]: [u128; 2], [left, right]: [Width; 2]) -> Option<u128> {
    let mask = u128::MAX >> (128 - left.bits);
    let a = a & mask;
    let b = b & (u128::MAX >> (128 - right.bits));
    if right.signed && b >> (right.bits - 1) != 0 {
        return None;
    }
    let amount = b % u128::from(left.bits);
    let value = match op {
        BinOp::Shl => a << amount,
        BinOp::Shr if left.signed => {
            let extend = 128 - left.bits;
            let signed = ((a << extend) as i128) >> extend;
            (signed >> amount) as u128
        }
        BinOp::Shr => a >> amount,
        _ => return None,
    };
    Some(value & mask)
}

pub fn constant(
    op: BinOp,
    [a, b]: [ConstantValue; 2],
    [left, right]: [&Ty; 2],
) -> Option<ConstantValue> {
    let (ConstantValue::Int(a), ConstantValue::Int(b)) = (a, b) else {
        return None;
    };
    let raw = apply(
        op,
        [a as u128, b as u128],
        [Width::new(left)?, Width::new(right)?],
    )?;
    Some(in_type(ConstantValue::Int(raw as i128), left))
}
