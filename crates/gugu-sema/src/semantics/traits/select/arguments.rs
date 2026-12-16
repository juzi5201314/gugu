//! Self 来自调用方，只有还未由 Self 确定的实现形参能在 trait 实参中继续匹配。
use super::{BTreeMap, Diagnostic, Model, Obligation, ProofStack, Ty, match_list, substitute};
use crate::array_length::ArrayLength;
use std::borrow::Cow;

impl Model<'_> {
    pub(super) fn match_trait_arguments(
        &self,
        pattern: &[Ty],
        concrete: &[Ty],
        parameters: &BTreeMap<String, Ty>,
        bindings: &mut BTreeMap<String, Ty>,
        assumptions: &[Obligation],
        stack: &mut ProofStack,
    ) -> Result<bool, Diagnostic> {
        let mut free = BTreeMap::new();
        let mut scope = Cow::Borrowed(&*bindings);
        for (name, parameter) in parameters {
            if bindings.contains_key(name) {
                continue;
            }
            // $ 不属于源标识符；嵌套投影触发的实现选择也必须使用不同作用域。
            let local = format!("$impl-arg:{}:{name}", stack.projections.len());
            let placeholder = if matches!(parameter, Ty::Const(_)) {
                Ty::Const(ArrayLength::Param(local.clone()))
            } else {
                Ty::Param(local.clone())
            };
            scope.to_mut().insert(name.clone(), placeholder);
            free.insert(local, name);
        }
        let arguments = pattern
            .iter()
            .map(|ty| self.normalize_inner(&substitute(ty, &scope), assumptions, stack))
            .collect::<Result<Vec<_>, _>>()?;
        if free.is_empty() {
            // 例如 I = Take[I]，归一化后 I::Item 中的 I 已经是调用方的形参。
            return Ok(arguments == concrete);
        }

        let mut inferred = BTreeMap::new();
        if !match_list(&arguments, concrete, &mut inferred) {
            return Ok(false);
        }
        // 结构匹配也能绑定调用方的同名类型或数组长度。只代入本实现的自由形参，
        // 然后要求剩余结构完全相等，不能用调用方的参数证明任意具体类型。
        inferred.retain(|name, _| free.contains_key(name));
        if arguments
            .iter()
            .zip(concrete)
            .any(|(pattern, actual)| substitute(pattern, &inferred) != *actual)
        {
            return Ok(false);
        }
        for (local, ty) in inferred {
            bindings.insert(free[&local].clone(), ty);
        }
        Ok(true)
    }
}
