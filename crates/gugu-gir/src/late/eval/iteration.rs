//! 只处理内建整数范围和冻结为固定数组的 for，不分派用户迭代器。
use super::assignment::LocalPlace;
use super::*;
use std::ops::Range;

pub(super) enum Items {
    Range(Range<i128>),
    Values(std::vec::IntoIter<Value>),
    Local(LocalPlace, Range<usize>),
}

impl Evaluator<'_, '_> {
    pub(super) fn for_items(&mut self, frame: &mut Frame, iter: ExprId) -> EvalResult<Items> {
        let owner = self.program.owner(frame.instance)?;
        let ty = owner.expression_types[iter.index()];
        if !matches!(self.program.module.types[ty.index()], hir::Type::Array(..)) {
            let Value::Range(start, end) = self.value(frame, iter)? else {
                return Err(invalid("late for 要求整数范围或固定数组").into());
            };
            return Ok(Items::Range(start..end));
        }
        let key = self.program.ty(frame.instance, ty)?;
        let Shape::Array(_, count) = self.program.world.universe.record(&key)?.shape else {
            return Err(invalid("late for 要求已冻结的数组形状").into());
        };
        let len = usize::try_from(count).map_err(|_| budget())?;
        if let Some(place) = self.local_place(frame, iter)? {
            self.fuel = self.fuel.checked_sub(1).ok_or_else(budget)?;
            if !matches!(place.target(frame)?, Value::Aggregate(items) if items.len() == len) {
                return Err(invalid("late for 的局部数组长度与类型不符").into());
            }
            return Ok(Items::Local(place, 0..len));
        }
        match self.value(frame, iter)? {
            Value::Aggregate(items) if items.len() == len => Ok(Items::Values(items.into_iter())),
            _ => Err(invalid("late for 的数组值与类型不符").into()),
        }
    }
}

impl Items {
    pub(super) fn next(&mut self, frame: &mut Frame) -> EvalResult<Option<Value>> {
        match self {
            Self::Range(indices) => Ok(indices.next().map(|i| Value::Integer(i as u128))),
            Self::Values(items) => Ok(items.next()),
            Self::Local(place, indices) => {
                let Some(index) = indices.next() else {
                    return Ok(None);
                };
                let Value::Aggregate(items) = place.target(frame)? else {
                    return Err(invalid("late for 缺少局部数组").into());
                };
                let item = items
                    .get(index)
                    .ok_or_else(|| invalid("late for 的数组长度改变"))?;
                Ok(Some(item.clone()))
            }
        }
    }
}
