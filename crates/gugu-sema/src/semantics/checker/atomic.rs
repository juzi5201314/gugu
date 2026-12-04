use super::*;

pub(super) fn valid_failure(success: u8, failure: u8) -> bool {
    match failure {
        0 => true,
        1 => matches!(success, 1 | 3 | 4),
        4 => success == 4,
        _ => false,
    }
}

impl Checker<'_, '_> {
    pub(super) fn check_atomic_method(
        &mut self,
        callee: ExprId,
        receiver: &Ty,
        name: &str,
        args: &[ExprId],
    ) {
        let receiver = self.normalized(receiver.strip_refs());
        if self.model.atomic_value(&receiver).is_none() {
            return;
        }
        let span = self.arena().exprs[callee.0 as usize].span.clone();
        let order = match name {
            "load" => args.first(),
            "store" | "swap" => args.get(1),
            "compare_exchange" => args.get(2),
            _ => None,
        }
        .and_then(|&argument| self.known_atomic_order(argument));
        let failure = args
            .get(3)
            .and_then(|&argument| self.known_atomic_order(argument));
        let invalid = match name {
            "load" => order.is_some_and(|order| !matches!(order, 0 | 1 | 4)),
            "store" => order.is_some_and(|order| !matches!(order, 0 | 2 | 4)),
            "compare_exchange" => failure.is_some_and(|failure| {
                matches!(failure, 2 | 3)
                    || order.is_some_and(|success| !valid_failure(success, failure))
            }),
            _ => false,
        };
        if invalid {
            self.error(
                DiagnosticCode::InvalidExpression,
                "原子操作的内存序组合无效",
                span,
            );
        }
    }

    pub(super) fn check_atomic_fence(&mut self, callee: ExprId, ty: &Ty, args: &[ExprId]) {
        let Ty::Callable(callable, ..) = ty else {
            return;
        };
        let Some(definition) = self.model.function_definition(*callable) else {
            return;
        };
        let module = &self.model.modules[definition.module];
        let item = &module.arena.items[definition.item.0 as usize];
        if !module.builtin
            || module.path != "std.sync"
            || item
                .name
                .is_none_or(|name| self.model.name(definition.module, name) != "fence")
        {
            return;
        }
        if args
            .first()
            .and_then(|&argument| self.known_atomic_order(argument))
            == Some(0)
        {
            self.error(
                DiagnosticCode::InvalidExpression,
                "原子 fence 不能使用 Relaxed 内存序",
                self.arena().exprs[callee.0 as usize].span.clone(),
            );
        }
    }

    fn known_atomic_order(&self, expression: ExprId) -> Option<u8> {
        let expression = self
            .model
            .unparenthesized_expression(self.module, expression);
        let ExprKind::Path(path) = self.arena().exprs[expression.0 as usize].kind else {
            return None;
        };
        let parts = self.model.path(self.module, path);
        if parts.first().is_some_and(|first| {
            self.state
                .names
                .keys()
                .any(|&name| self.model.name(self.module, name) == *first)
        }) {
            return None;
        }
        let (ty, constructor) = self.model.constructor(self.module, &parts, None).ok()??;
        let Ty::Named(index, _) = ty else { return None };
        let nominal = &self.model.nominal[index];
        let module = &self.model.modules[nominal.definition.module];
        if nominal.name != "Ordering" || !module.builtin || module.path != "std.sync" {
            return None;
        }
        Some(match constructor.name.as_str() {
            "Relaxed" => 0,
            "Acquire" => 1,
            "Release" => 2,
            "AcqRel" => 3,
            "SeqCst" => 4,
            _ => return None,
        })
    }
}
