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
    /// 只为 HIR 已证明完整初始化的数组预留槽，普通赋值和已有数组不走此路。
    pub(super) fn prepare_array_stores(
        &mut self,
        frame: &mut Frame,
        items: &Items,
        plans: &[hir::ArrayInitLoop],
    ) -> EvalResult<()> {
        if plans.is_empty() {
            return Ok(());
        }
        let Items::Range(range) = items else {
            return Err(invalid("late 数组初始化要求内建整数范围").into());
        };
        let owner = self.program.owner(frame.instance)?;
        for plan in plans {
            let ty = owner.locals[plan.array.index()].ty;
            let key = self.program.ty(frame.instance, ty)?;
            let Shape::Array(_, count) = self.program.world.universe.record(&key)?.shape else {
                return Err(invalid("late 初始化要求已冻结的数组形状").into());
            };
            if range.start != 0 || range.end != i128::from(count) {
                return Err(invalid("late 初始化范围与冻结数组长度不符").into());
            }
            let len = usize::try_from(count).map_err(|_| budget())?;
            self.allocate(len)?;
            // 证明保证循环只能整项写入，不会在完成前读出这些占位值。
            frame.locals[plan.array.index()] = Some(Value::Aggregate(vec![Value::Unit; len]));
        }
        Ok(())
    }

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
