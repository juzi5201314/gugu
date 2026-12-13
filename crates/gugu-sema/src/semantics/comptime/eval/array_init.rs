use super::*;
use crate::ast::{TyId, TyKind};

impl Model<'_> {
    pub(super) fn uninitialized_array(
        &self,
        module: usize,
        ty: Option<TyId>,
        state: &mut EvalState,
    ) -> EvalResult<ConstantValue> {
        let Some(ty) = ty else {
            return Ok(ConstantValue::Unit);
        };
        let arena = &self.modules[module].arena;
        let TyKind::Array { len, .. } = arena.tys[ty.0 as usize].kind else {
            return Ok(ConstantValue::Unit);
        };
        let count = self.int_operand(module, len, state)?;
        let span = &arena.tys[ty.0 as usize].span;
        let count = usize::try_from(count)
            .map_err(|_| budget_error(span, &state.calls, "数组长度必须非负且适配宿主"))?;
        state.alloc((count as u64).saturating_mul(64), span)?;
        Ok(ConstantValue::Array(vec![ConstantValue::Unit; count]))
    }
}
