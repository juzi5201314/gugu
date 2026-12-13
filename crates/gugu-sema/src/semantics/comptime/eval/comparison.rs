//! 早晚两阶段的直接比较共用无序规则和逐元素的词典序，不比较值的缓存编码。
use super::{BinOp, ConstantValue, Ty};
use std::cmp::Ordering::{self, Equal, Greater, Less};

pub fn is_comparison(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
    )
}

/// None 表示浮点无序：只有 != 成立。不是比较运算符时不产生结果。
pub fn result(op: BinOp, order: Option<Ordering>) -> Option<bool> {
    Some(match op {
        BinOp::Eq => order == Some(Equal),
        BinOp::Ne => order != Some(Equal),
        BinOp::Lt => order == Some(Less),
        BinOp::Le => matches!(order, Some(Less | Equal)),
        BinOp::Gt => order == Some(Greater),
        BinOp::Ge => matches!(order, Some(Greater | Equal)),
        _ => return None,
    })
}

/// 无序也是终止条件。只有相等的元素才能继续检查下一项。
pub fn lexicographic<T, E>(
    left: &[T],
    right: &[T],
    mut element: impl FnMut(usize, &T, &T) -> Result<Option<Ordering>, E>,
) -> Result<Option<Ordering>, E> {
    for (i, (a, b)) in left.iter().zip(right).enumerate() {
        let order = element(i, a, b)?;
        if order != Some(Equal) {
            return Ok(order);
        }
    }
    Ok(Some(left.len().cmp(&right.len())))
}

// 早期整数按 i128 存位型，浮点字面量起初为 f64。必要时恢复两侧的元素类型，
// 因为显式宽度可能来自任意一侧，另一侧只是尚未约束的字面量。
pub(super) fn needs_type(op: BinOp, a: &ConstantValue, b: &ConstantValue) -> bool {
    use ConstantValue::*;
    is_comparison(op)
        && match (a, b) {
            (Int(a), Int(b)) => {
                !matches!(op, BinOp::Eq | BinOp::Ne) && a.is_negative() != b.is_negative()
            }
            (Array(_), Array(_)) | (Tuple(_), Tuple(_)) | (Float(_), Float(_)) => true,
            _ => false,
        }
}

pub(super) fn early(
    op: BinOp,
    left: &ConstantValue,
    right: &ConstantValue,
    types: [Option<&Ty>; 2],
) -> Option<ConstantValue> {
    let equality = matches!(op, BinOp::Eq | BinOp::Ne);
    let order = early_order(left, right, types, equality).ok()?;
    result(op, order).map(ConstantValue::Bool)
}

// 不支持的值不能等同于浮点无序，也不能用派生的 Ord 代替语言的直接比较。
struct Unsupported;

fn early_order(
    left: &ConstantValue,
    right: &ConstantValue,
    types: [Option<&Ty>; 2],
    equality: bool,
) -> Result<Option<Ordering>, Unsupported> {
    use ConstantValue::*;
    Ok(match (left, right) {
        (Unit, Unit) => Some(Equal),
        (Bool(a), Bool(b)) => a.partial_cmp(b),
        (String(a), String(b)) => a.partial_cmp(b),
        (Int(a), Int(b))
            if types
                .iter()
                .any(|ty| matches!(ty, Some(Ty::Int { signed: false, .. }))) =>
        {
            (*a as u128).partial_cmp(&(*b as u128))
        }
        (Int(a), Int(b)) => a.partial_cmp(b),
        (Float(a), Float(b)) if types.contains(&Some(&Ty::Float(32))) => {
            (f64::from_bits(*a) as f32).partial_cmp(&(f64::from_bits(*b) as f32))
        }
        (Float(a), Float(b)) => f64::from_bits(*a).partial_cmp(&f64::from_bits(*b)),
        (Float32(a), Float32(b)) => f32::from_bits(*a).partial_cmp(&f32::from_bits(*b)),
        (Float32(a), Float(b)) => f32::from_bits(*a).partial_cmp(&(f64::from_bits(*b) as f32)),
        (Float(a), Float32(b)) => (f64::from_bits(*a) as f32).partial_cmp(&f32::from_bits(*b)),
        (Type(a), Type(b)) if equality => (a == b).then_some(Equal),
        (Array(a), Array(b)) | (Tuple(a), Tuple(b)) if a.len() == b.len() => {
            lexicographic(a, b, |i, x, y| {
                let child = types.map(|ty| match ty {
                    Some(Ty::Array(element, _)) => Some(element.as_ref()),
                    Some(Ty::Tuple(fields)) => fields.get(i),
                    _ => None,
                });
                early_order(x, y, child, equality)
            })?
        }
        _ => return Err(Unsupported),
    })
}
