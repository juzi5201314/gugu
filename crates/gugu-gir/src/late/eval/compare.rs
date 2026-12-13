//! 按冻结类型解释符号和聚合元素；浮点比较使用数值而非位模式。
use super::*;
use crate::late::universe::TypeUniverse;
use crate::mono::keys::StableTypeKey;
use crate::semantics::comptime::eval::comparison;
use std::cmp::Ordering;

impl Evaluator<'_, '_> {
    pub(super) fn compare(
        &self,
        instance: usize,
        ty: hir::TypeId,
        op: BinOp,
        left: &Value,
        right: &Value,
    ) -> Result<Value, Diagnostic> {
        let key = self.program.ty(instance, ty)?;
        let order = value_order(&self.program.world.universe, &key, left, right)?;
        comparison::result(op, order)
            .map(Value::Bool)
            .ok_or_else(|| invalid("无效 late 比较操作"))
    }
}

fn value_order(
    universe: &TypeUniverse,
    key: &StableTypeKey,
    left: &Value,
    right: &Value,
) -> Result<Option<Ordering>, Diagnostic> {
    Ok(match (left, right) {
        (Value::Unit, Value::Unit) => Some(Ordering::Equal),
        (Value::Bool(a), Value::Bool(b)) => a.partial_cmp(b),
        (Value::Char(a), Value::Char(b)) => a.partial_cmp(b),
        (Value::String(a), Value::String(b)) => a.partial_cmp(b),
        (Value::Float(a), Value::Float(b)) => f64::from_bits(*a).partial_cmp(&f64::from_bits(*b)),
        (Value::Integer(a), Value::Integer(b)) => {
            let Shape::Int { signed, bits } = universe.record(key)?.shape else {
                return Err(invalid("late 整数比较缺少具体位宽"));
            };
            if signed {
                let sign = |v| ((v << (128 - bits)) as i128) >> (128 - bits);
                sign(*a).partial_cmp(&sign(*b))
            } else {
                a.partial_cmp(b)
            }
        }
        (Value::Type(a), Value::Type(b)) => {
            let number = |ty| universe.type_id(ty).ok_or_else(|| invalid("TypeId 越界"));
            number(a)?.partial_cmp(&number(b)?)
        }
        (Value::Aggregate(a), Value::Aggregate(b)) if a.len() == b.len() => {
            aggregate_order(universe, key, a, b)?
        }
        (Value::Unit, Value::Aggregate(values)) | (Value::Aggregate(values), Value::Unit)
            if values.is_empty() && matches!(universe.record(key)?.shape, Shape::Unit) =>
        {
            Some(Ordering::Equal)
        }
        _ => return Err(invalid("late 二元运算类型不匹配")),
    })
}

fn aggregate_order(
    universe: &TypeUniverse,
    key: &StableTypeKey,
    left: &[Value],
    right: &[Value],
) -> Result<Option<Ordering>, Diagnostic> {
    match &universe.record(key)?.shape {
        Shape::Tuple(fields) if fields.len() == left.len() => {
            comparison::lexicographic(left, right, |i, a, b| {
                value_order(universe, &fields[i], a, b)
            })
        }
        Shape::Array(element, n) if *n == left.len() as u64 => {
            comparison::lexicographic(left, right, |_, a, b| value_order(universe, element, a, b))
        }
        Shape::Unit if left.is_empty() => Ok(Some(Ordering::Equal)),
        _ => Err(invalid("late 直接聚合比较要求同形的元组或数组")),
    }
}
