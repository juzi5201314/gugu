//! 内建 for：范围逐个产生整数，数组逐个取语义副本；不建立整份局部数组快照。
use super::assignment::{LocalPlace, PlaceUse};
use super::*;
use std::ops::Range;

pub(super) enum Items<'m> {
    Range(Range<i128>),
    Values(std::vec::IntoIter<ConstantValue>),
    Local(LocalPlace<'m>, Range<usize>),
}

impl Model<'_> {
    pub(super) fn for_items(
        &self,
        module: usize,
        iter: ExprId,
        state: &mut EvalState,
    ) -> EvalResult<Items<'_>> {
        if let Some((start, end)) = self.range_endpoints(module, iter) {
            let start = self.int_operand(module, start, state)?;
            let end = self.int_operand(module, end, state)?;
            return Ok(Items::Range(start..end));
        }
        if let Some(place) = self.local_place(module, iter, state, PlaceUse::Iterate)? {
            let span = &self.modules[module].arena.exprs[iter.0 as usize].span;
            let len = place.array(state, span)?.len();
            return Ok(Items::Local(place, 0..len));
        }
        let ConstantValue::Array(items) = self.value(module, iter, state)? else {
            return Err(self.fail(module, iter, "常量循环要求整数范围或固定数组"));
        };
        Ok(Items::Values(items.into_iter()))
    }
}

impl Items<'_> {
    pub(super) fn next(
        &mut self,
        state: &mut EvalState,
        span: &crate::Span,
    ) -> EvalResult<Option<ConstantValue>> {
        match self {
            Self::Range(indices) => Ok(indices.next().map(ConstantValue::Int)),
            Self::Values(items) => Ok(items.next()),
            Self::Local(place, indices) => {
                let Some(index) = indices.next() else {
                    return Ok(None);
                };
                // 只读当前元素；上一轮可能已更新整行或尚未访问的元素。
                let item = place.array(state, span)?.get(index).ok_or_else(|| {
                    Diagnostic::error(
                        DiagnosticCode::InvalidExpression,
                        "常量循环的数组长度改变",
                        Some(span.clone()),
                    )
                })?;
                let bytes = item.heap_bytes();
                state.alloc(bytes, span)?;
                Ok(Some(place.array(state, span)?[index].clone()))
            }
        }
    }
}

impl LocalPlace<'_> {
    fn array<'a>(
        &self,
        state: &'a mut EvalState,
        span: &crate::Span,
    ) -> EvalResult<&'a [ConstantValue]> {
        let ConstantValue::Array(items) = self.target(state, span)? else {
            return Err(Diagnostic::error(
                DiagnosticCode::InvalidExpression,
                "常量循环要求整数范围或固定数组",
                Some(span.clone()),
            )
            .into());
        };
        Ok(items)
    }
}
