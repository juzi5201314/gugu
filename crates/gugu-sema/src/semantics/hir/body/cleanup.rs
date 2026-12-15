//! 控制流出口的清理计划：出口按程序顺序登记请求，全部注册已知后统一物化动作序列。
use super::*;

/// 块级动作已经执行完毕时不再沿作用域链收集；实际出口位置始终保留在 exit 中。
pub(super) struct PendingPlan {
    exit: hir::ExitKind,
    block_scope: Option<hir::ScopeId>,
    registered: usize,
}

impl BodyBuilder<'_, '_, '_, '_> {
    /// 登记一个出口计划；动作序列在 `finish` 时按全部注册物化。
    pub(super) fn request_plan(
        &mut self,
        exit: hir::ExitKind,
        from: hir::ScopeId,
    ) -> Result<u32, Diagnostic> {
        let registered = self.output.cleanup.len();
        if matches!(exit, hir::ExitKind::Unwind(scope) if scope == from) {
            if let Some(Some((count, plan))) = self.unwind_plans.get(from.index())
                && *count == registered
            {
                return Ok(*plan);
            }
            debug_assert!(from.index() <= self.output.scopes.len());
            self.unwind_plans
                .resize(self.output.scopes.len().max(from.index() + 1), None);
        }
        let id = checked_id(self.pending_plans.len())?;
        self.pending_plans.push(PendingPlan {
            exit,
            block_scope: Some(from),
            registered,
        });
        if matches!(exit, hir::ExitKind::Unwind(scope) if scope == from) {
            self.unwind_plans[from.index()] = Some((registered, id));
        }
        Ok(id)
    }

    pub(super) fn cleanup_body(
        &mut self,
        body: ast::ExprId,
        ret: bool,
    ) -> Result<hir::ExprId, Diagnostic> {
        let after_blocks = ret
            && matches!(
                self.arena().exprs[body.0 as usize].kind,
                ast::ExprKind::Block { .. }
            );
        let first = self.pending_plans.len();
        let value = self.branch_expression(body)?;
        if after_blocks {
            // defer ret 的块在普通清理全部结束之后执行。这里只改刚刚进入的
            // 分支及其内部作用域；注册点和调用形式的实参仍沿原作用域链展开。
            for plan in &mut self.pending_plans[first..] {
                if matches!(plan.exit, hir::ExitKind::Unwind(_)) {
                    plan.block_scope = None;
                }
            }
        }
        Ok(value)
    }

    /// 把 HIR 出口目标映射为计划种类。
    pub(super) fn exit_kind(target: hir::ExitTarget) -> hir::ExitKind {
        match target {
            hir::ExitTarget::Return => hir::ExitKind::Return,
            hir::ExitTarget::Break(scope) => hir::ExitKind::Break(scope),
            hir::ExitTarget::Continue(scope) => hir::ExitKind::Continue(scope),
            hir::ExitTarget::Try(scope) => hir::ExitKind::Try(scope),
        }
    }

    /// 注册点到函数作用域之间的控制结构决定函数出口 action 的注册表示。
    pub(super) fn registration_of(&self, mut scope: hir::ScopeId) -> hir::Registration {
        let mut registration = hir::Registration::Static;
        loop {
            match self.output.scopes[scope.index()].kind {
                hir::ScopeKind::Loop => return hir::Registration::Chain,
                hir::ScopeKind::Branch | hir::ScopeKind::Try => {
                    registration = hir::Registration::Flag;
                }
                hir::ScopeKind::Function | hir::ScopeKind::Block => {}
            }
            let Some(parent) = self.output.scopes[scope.index()].parent else {
                return registration;
            };
            scope = parent;
        }
    }

    /// 当前块作用域是否已注册块 action；决定 `Block.end_plan` 是否存在。
    pub(super) fn scope_has_block_actions(&self, scope: hir::ScopeId) -> bool {
        self.output
            .cleanup
            .iter()
            .any(|cleanup| !cleanup.function_exit && cleanup.scope == scope)
    }

    /// 物化全部计划：块 action 按作用域链由内向外 LIFO，函数出口 action 在函数边界 LIFO。
    pub(super) fn materialize_plans(&mut self) -> Result<(), Diagnostic> {
        let has_chain = self
            .output
            .cleanup
            .iter()
            .any(|cleanup| cleanup.registration == hir::Registration::Chain);
        let pending = std::mem::take(&mut self.pending_plans);
        for plan in pending {
            let start = checked_id(self.output.cleanup_actions.len())?;
            if let Some(from) = plan.block_scope {
                for scope in self.exit_chain(plan.exit, from) {
                    self.push_block_actions(scope, plan.registered);
                }
            }
            if matches!(plan.exit, hir::ExitKind::Return | hir::ExitKind::Unwind(_)) {
                self.push_function_actions(plan.registered, has_chain);
            }
            let end = checked_id(self.output.cleanup_actions.len())?;
            let destination = self.plan_destination(plan.exit);
            self.output.cleanup_plans.push(hir::CleanupPlan {
                exit: plan.exit,
                actions: start..end,
                destination,
            });
        }
        Ok(())
    }

    fn exit_chain(&self, exit: hir::ExitKind, from: hir::ScopeId) -> Vec<hir::ScopeId> {
        let mut chain = Vec::new();
        if let hir::ExitKind::BlockEnd(scope) = exit {
            chain.push(scope);
            return chain;
        }
        let mut scope = from;
        loop {
            if matches!(exit, hir::ExitKind::Continue(target) if target == scope) {
                break;
            }
            chain.push(scope);
            if matches!(exit, hir::ExitKind::Break(target) | hir::ExitKind::Try(target) if target == scope)
            {
                break;
            }
            let Some(parent) = self.output.scopes[scope.index()].parent else {
                break;
            };
            scope = parent;
        }
        chain
    }

    fn push_block_actions(&mut self, scope: hir::ScopeId, registered: usize) {
        for (index, cleanup) in self.output.cleanup[..registered].iter().enumerate().rev() {
            if !cleanup.function_exit && cleanup.scope == scope {
                self.output
                    .cleanup_actions
                    .push(hir::CleanupAction::Action {
                        cleanup: index as u32,
                        guard: hir::Registration::Static,
                    });
            }
        }
    }

    fn push_function_actions(&mut self, registered: usize, has_chain: bool) {
        for (index, cleanup) in self.output.cleanup[..registered].iter().enumerate().rev() {
            if !cleanup.function_exit || cleanup.registration == hir::Registration::Chain {
                continue;
            }
            if has_chain {
                self.output
                    .cleanup_actions
                    .push(hir::CleanupAction::DrainChain {
                        until: Some(index as u32),
                    });
            }
            self.output
                .cleanup_actions
                .push(hir::CleanupAction::Action {
                    cleanup: index as u32,
                    guard: cleanup.registration,
                });
        }
        if has_chain {
            self.output
                .cleanup_actions
                .push(hir::CleanupAction::DrainChain { until: None });
        }
    }

    fn plan_destination(&self, exit: hir::ExitKind) -> Option<hir::ScopeId> {
        match exit {
            hir::ExitKind::Return | hir::ExitKind::Unwind(_) => None,
            hir::ExitKind::Continue(scope) => Some(scope),
            hir::ExitKind::Break(scope)
            | hir::ExitKind::Try(scope)
            | hir::ExitKind::BlockEnd(scope) => self.output.scopes[scope.index()].parent,
        }
    }
}
