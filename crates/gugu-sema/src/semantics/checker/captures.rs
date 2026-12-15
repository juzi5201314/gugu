//! 捕获记录引用原槽；构造闭包与执行其 body 使用分离的数据流状态。
use super::super::{
    model::{CallableId, substitute},
    output::{ADDRESS_TAKEN, CAPTURED, CROSS_COROUTINE, CapturePlan, CapturedSlot},
};
use super::*;

pub(super) struct CaptureFrame {
    slots: Vec<Option<CapturedSlot>>,
    coroutine: bool,
    has_return_value: bool,
}

struct SavedExecution {
    state: State,
    return_ty: Ty,
    loops: Vec<LoopState>,
    tries: Vec<TryState>,
    defers: Vec<defer::Deferred>,
    first_cleanup: usize,
    cleanup_phase: Option<defer::Phase>,
    unsafe_depth: usize,
    discarded_expression: Option<ExprId>,
    callable_bounds: BTreeMap<String, Ty>,
    dependencies: Vec<DefRef>,
}

impl Checker<'_, '_> {
    pub(super) fn slot_is_local(&self, slot: usize) -> bool {
        self.capture_frames
            .last()
            .is_none_or(|frame| slot >= frame.slots.len())
    }

    fn enter_capture(&mut self, coroutine: bool) -> SavedExecution {
        let saved = SavedExecution {
            state: self.state.clone(),
            return_ty: std::mem::replace(&mut self.return_ty, Ty::Unit),
            loops: std::mem::take(&mut self.loops),
            tries: std::mem::take(&mut self.tries),
            defers: std::mem::take(&mut self.defers),
            first_cleanup: self.cleanup_plan.len(),
            cleanup_phase: self.cleanup_phase.take(),
            unsafe_depth: std::mem::replace(&mut self.unsafe_depth, 0),
            discarded_expression: self.discarded_expression.take(),
            dependencies: std::mem::take(&mut self.dependencies),
            callable_bounds: self.callable_bounds.clone(),
        };
        // 外层槽编号稠密且上界为当前 slots.len()；每个槽至多一份捕获记录。
        self.capture_frames.push(CaptureFrame {
            slots: vec![None; self.slots.len()],
            coroutine,
            has_return_value: false,
        });
        self.state.initialized.fill(false);
        self.state.maybe_initialized.fill(false);
        self.state.cleanup_paths.clear();
        self.state.reachable = true;
        saved
    }

    fn leave_capture(
        &mut self,
        saved: SavedExecution,
        expression: ExprId,
        function: Option<CallableId>,
        signature: Ty,
    ) {
        let frame = self.capture_frames.pop().expect("捕获 frame 成对进入退出");
        // 注册时尚不知道闭包会捕获哪些外层槽。只在捕获集合完整后，
        // 才能区分可传给清理动作的外层槽与仅仅在外层可见的名字。
        for action in &mut self.cleanup_plan[saved.first_cleanup..] {
            action
                .captures
                .retain(|&slot| frame.slots.get(slot).is_none_or(Option::is_some));
        }
        let captures: Vec<_> = frame.slots.into_iter().flatten().collect();
        let type_parameters = self
            .pack_elements
            .keys()
            .filter(|name| {
                let binding = BTreeMap::from([((*name).clone(), Ty::Unit)]);
                substitute(&signature, &binding) != signature
                    || captures.iter().any(|capture| {
                        let ty = self.resolve(&self.slots[capture.slot].ty);
                        substitute(&ty, &binding) != ty
                    })
            })
            .cloned()
            .collect();
        let mut dependencies = std::mem::replace(&mut self.dependencies, saved.dependencies);
        dependencies.sort_by_key(|def| (def.module, def.item.0));
        dependencies.dedup();
        self.capture_plans.push(CapturePlan {
            expression,
            function,
            signature,
            type_parameters,
            captures,
            coroutine: frame.coroutine,
            dependencies,
        });
        self.state = saved.state;
        self.return_ty = saved.return_ty;
        self.loops = saved.loops;
        self.tries = saved.tries;
        self.defers = saved.defers;
        self.cleanup_phase = saved.cleanup_phase;
        self.unsafe_depth = saved.unsafe_depth;
        self.discarded_expression = saved.discarded_expression;
        self.callable_bounds = saved.callable_bounds;
    }

    pub(super) fn closure(
        &mut self,
        expression: ExprId,
        function: FnId,
        expected: Option<&Ty>,
    ) -> Ty {
        let saved = self.enter_capture(false);
        let signature = self.function(function, expected);
        let id = CallableId {
            module: self.module,
            function: function.0,
        };
        self.leave_capture(saved, expression, Some(id), signature.clone());
        let mut arguments = self.model.callable_context(id);
        for name in &self
            .capture_plans
            .last()
            .expect("closure capture plan")
            .type_parameters
        {
            arguments.insert(name.clone(), Ty::Param(name.clone()));
        }
        let arguments = arguments.into_values().collect();
        Ty::Callable(id, arguments, Box::new(signature))
    }

    pub(super) fn launch(&mut self, expression: ExprId, body: ExprId, expected: Option<&Ty>) -> Ty {
        let expected_result = match expected {
            Some(Ty::Join(ty)) => Some(&**ty),
            _ => None,
        };
        if let ExprKind::Call {
            callee,
            type_args,
            args,
        } = self.arena().exprs[body.0 as usize].kind
        {
            // 目标和参数在父协程求值；这里只检查调用签名，不执行 callee。
            let result = self.call(body, callee, type_args, args, expected_result);
            self.expressions.push((body, result.clone()));
            return Ty::Join(Box::new(result));
        }
        let saved = self.enter_capture(true);
        self.return_ty = expected_result.cloned().unwrap_or_else(|| self.fresh());
        let result = self.return_ty.clone();
        let body_ty = self.expression(body, Some(&result));
        // 发散尾值不会约束返回变量；只有没有任何 return 值约束时才以块的 ! 定型。
        if expected_result.is_none()
            && body_ty == Ty::Never
            && !self
                .capture_frames
                .last()
                .expect("async 捕获 frame")
                .has_return_value
            && let Ty::Var(id) = &result
            && self.vars[*id as usize].is_none()
        {
            self.vars[*id as usize] = Some(Ty::Never);
        }
        self.run_cleanups(0, true);
        let result = self.resolve(&result);
        self.leave_capture(
            saved,
            expression,
            None,
            Ty::Function(vec![], Box::new(result.clone())),
        );
        let required: Vec<_> = self
            .capture_plans
            .last()
            .expect("async 捕获计划已建立")
            .captures
            .iter()
            .filter(|capture| capture.read_before_write)
            .map(|capture| capture.slot)
            .collect();
        for slot in required {
            let captured = self.capture_slot(slot, true);
            if !captured && self.reads_uninitialized(slot) {
                self.error(
                    DiagnosticCode::InvalidDeclaration,
                    "启动协程时捕获槽尚未初始化",
                    self.arena().exprs[expression.0 as usize].span.clone(),
                );
            }
        }
        Ty::Join(Box::new(result))
    }

    pub(super) fn capture_return(&mut self, ty: &Ty) {
        if self.state.reachable
            && *ty != Ty::Never
            && let Some(frame) = self.capture_frames.last_mut()
        {
            frame.has_return_value = true;
        }
    }

    pub(super) fn capture_slot(&mut self, slot: usize, read: bool) -> bool {
        let Some(frame) = self.capture_frames.last() else {
            return false;
        };
        debug_assert!(slot < self.slots.len(), "捕获编号必须属于现有连续槽");
        if slot >= frame.slots.len() {
            return false;
        }
        let read_before_write = read && self.reads_uninitialized(slot);
        let innermost = self.capture_frames.len() - 1;
        for (index, frame) in self.capture_frames.iter_mut().enumerate() {
            if let Some(entry) = frame.slots.get_mut(slot) {
                let capture = entry.get_or_insert(CapturedSlot {
                    slot,
                    read_before_write: false,
                    written: false,
                });
                if index == innermost {
                    capture.read_before_write |= read_before_write;
                    capture.written |= !read;
                }
                self.slots[slot].storage |= CAPTURED;
                if frame.coroutine {
                    self.slots[slot].storage |= CROSS_COROUTINE;
                }
            }
        }
        true
    }

    pub(super) fn record_callable_value(&mut self, expression: ExprId) {
        self.expression_callables.remove(&expression.0);
        let values = self.value_callables(expression);
        if !values.is_empty() {
            self.expression_callables.insert(expression.0, values);
        }
    }

    pub(super) fn value_callables(&self, expression: ExprId) -> Vec<CallableId> {
        let mut values = Vec::new();
        self.collect_callables(expression, &mut values);
        values.sort_unstable();
        values.dedup();
        values
    }

    fn collect_callables(&self, expression: ExprId, output: &mut Vec<CallableId>) {
        // 仅记录可能携带 callable 的稀疏表达式，保存求值时的槽身份，避免后续遮蔽改写来源。
        if let Some(values) = self.expression_callables.get(&expression.0) {
            output.extend_from_slice(values);
            return;
        }
        match self.arena().exprs[expression.0 as usize].kind {
            ExprKind::Closure(function) => output.push(CallableId {
                module: self.module,
                function: function.0,
            }),
            ExprKind::Path(path) => self.collect_path_callables(path, output),
            ExprKind::TypeCallee(ty) => {
                if let Some(path) = self.type_value_path(ty) {
                    self.collect_path_callables(path, output);
                }
            }
            ExprKind::Paren(inner)
            | ExprKind::Unary {
                expr: inner,
                op: UnOp::Ref | UnOp::Deref,
            }
            | ExprKind::TypeApp { base: inner, .. }
            | ExprKind::Field { base: inner, .. }
            | ExprKind::TupleField { base: inner, .. }
            | ExprKind::Index { base: inner, .. } => self.collect_callables(inner, output),
            ExprKind::Array(items) | ExprKind::Tuple(items) => {
                for &item in items.as_slice(&self.arena().expr_ids) {
                    self.collect_callables(item, output);
                }
            }
            ExprKind::Repeat { elem, .. } => self.collect_callables(elem, output),
            ExprKind::Block {
                tail: Some(tail), ..
            } => self.collect_callables(tail, output),
            ExprKind::If {
                then_block,
                else_branch,
                ..
            } => {
                self.collect_callables(then_block, output);
                if let Some(branch) = else_branch {
                    self.collect_callables(branch, output);
                }
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms.as_slice(&self.arena().match_arms) {
                    self.collect_callables(arm.body, output);
                }
            }
            ExprKind::Struct { fields, .. } => {
                for field in fields.as_slice(&self.arena().field_exprs) {
                    if let Some(value) = field.value {
                        self.collect_callables(value, output);
                    } else if let Some(&slot) = self.state.names.get(&field.name) {
                        output.extend_from_slice(&self.state.callables[slot]);
                    }
                }
            }
            _ => {}
        }
    }

    fn collect_path_callables(&self, path: PathId, output: &mut Vec<CallableId>) {
        if let Some(slot) = self.path_root(path) {
            output.extend_from_slice(&self.state.callables[slot]);
        } else if let Ok(definition) = self
            .model
            .resolve(self.module, &self.model.path(self.module, path))
            && let ItemKind::Function(function) =
                self.model.modules[definition.module].arena.items[definition.item.0 as usize].kind
        {
            output.push(CallableId {
                module: definition.module,
                function: function.0,
            });
        }
    }

    pub(super) fn require_value_captures(&mut self, expression: ExprId) {
        let span = self.arena().exprs[expression.0 as usize].span.clone();
        for value in self.value_callables(expression) {
            self.require_captures(value, &span);
        }
    }

    fn required_capture_slots(&self, callable: CallableId) -> Vec<usize> {
        let mut required = Vec::new();
        let mut repeated = false;
        for plan in &self.capture_plans {
            if plan.function != Some(callable) {
                continue;
            }
            repeated |= !required.is_empty();
            required.extend(
                plan.captures
                    .iter()
                    .filter(|capture| capture.read_before_write)
                    .map(|capture| capture.slot),
            );
        }
        if repeated {
            // 同一清理块在注册和各条退出路径上重复检查。按 HIR 的源码绑定
            // 身份保留本轮的槽，不让此前检查创建的临时槽成为调用前置条件。
            let mut bindings = BTreeSet::new();
            required.reverse();
            required.retain(|&id| {
                let slot = &self.slots[id];
                bindings.insert((slot.name, slot.location))
            });
            required.reverse();
        }
        required
    }

    pub(super) fn require_captures(&mut self, callable: CallableId, span: &Span) {
        let mut pending = vec![callable];
        let mut visited = Vec::new();
        while let Some(callable) = pending.pop() {
            if visited.contains(&callable) {
                continue;
            }
            visited.push(callable);
            for slot in self.required_capture_slots(callable) {
                let captured = self.capture_slot(slot, true);
                if !captured && self.reads_uninitialized(slot) {
                    self.error(
                        DiagnosticCode::InvalidDeclaration,
                        "调用闭包时捕获槽尚未初始化",
                        span.clone(),
                    );
                }
                if let Some(values) = self.state.callables.get(slot) {
                    pending.extend_from_slice(values);
                }
            }
        }
    }

    pub(super) fn address_taken(&mut self, expression: ExprId) {
        if let Some(slot) = self.place_root(expression) {
            self.slots[slot].storage |= ADDRESS_TAKEN;
        }
    }

    pub(super) fn address_taken_path(&mut self, path: PathId) {
        if let Some(slot) = self.path_root(path) {
            self.slots[slot].storage |= ADDRESS_TAKEN;
        }
    }

    pub(super) fn path_root(&self, path: PathId) -> Option<usize> {
        let segments = self.arena().paths[path.0 as usize]
            .segments
            .as_slice(&self.arena().segments);
        self.state
            .names
            .get(&PathSegment::local_root(segments)?.name)
            .copied()
    }

    pub(super) fn place_written(&mut self, expression: ExprId) {
        if let Some(slot) = self.place_root(expression) {
            self.capture_slot(slot, false);
        }
    }

    pub(super) fn place_root(&self, expression: ExprId) -> Option<usize> {
        match self.arena().exprs[expression.0 as usize].kind {
            ExprKind::Path(path) => self.path_root(path),
            ExprKind::Field { base, .. }
            | ExprKind::TupleField { base, .. }
            | ExprKind::Index { base, .. } => self.place_root(base),
            ExprKind::Paren(inner) => self.place_root(inner),
            _ => None,
        }
    }
}
