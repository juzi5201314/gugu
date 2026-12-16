//! 固有方法的候选筛选；不在调用位置验证无关方法的实现约束。
use super::{BTreeMap, Diagnostic, Method, Model, Obligation, Ty, matches, substitute};

impl Model<'_> {
    pub(super) fn inherent_method(
        &self,
        module: usize,
        ty: &Ty,
        name: &str,
        assumptions: &[Obligation],
    ) -> Result<Option<Method>, Diagnostic> {
        let mut inherent = Vec::new();
        for implementation in &self.traits.implementations {
            let mut bindings = BTreeMap::new();
            if implementation.interface.is_some()
                || !matches(&implementation.self_ty, ty, &mut bindings)
            {
                continue;
            }
            // 接收者形状匹配并不足以成为候选。先核对成员名，再替换和证明约束。
            let Some(member) = implementation.members.get(name) else {
                continue;
            };
            let mut obligations = Vec::new();
            if implementation.obligations.iter().any(|bound| {
                let ty = substitute(&bound.ty, &bindings);
                let interface = bound.interface.substitute(&bindings);
                if ty.contains_inference() || interface.arguments.iter().any(Ty::contains_inference)
                {
                    if !self.bound_may_match(&ty, &interface, assumptions) {
                        return true;
                    }
                    obligations.push(Obligation {
                        ty,
                        interface,
                        span: bound.span.clone(),
                    });
                    return false;
                }
                self.require_trait(&ty, &interface, assumptions).is_err()
            }) {
                continue;
            }
            let mut method = self.resolved_method(module, member, &bindings, assumptions, false)?;
            method.obligations = obligations;
            inherent.push(method);
        }
        if inherent.len() > 1 {
            return Err(self.error(module, "固有方法候选不唯一"));
        }
        Ok(inherent.pop())
    }
}
