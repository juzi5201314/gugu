use super::*;
use crate::ast::BinOp;

/// if 表达式的三个基本块：then 分支、else 分支与合流块。
struct IfBlocks {
    then_block: BlockId,
    else_block: BlockId,
    join: BlockId,
}

impl Builder<'_> {
    pub(super) fn emit_block(
        &mut self,
        id: ExprId,
        statements: Range<u32>,
        tail: Option<ExprId>,
        end_plan: Option<u32>,
        as_place: bool,
    ) -> Result<Option<LocalId>, Diagnostic> {
        for index in statements.start as usize..statements.end as usize {
            self.emit_stmt(self.owner.statement_ids[index])?;
            if self.terminated() {
                return Ok(None);
            }
        }
        let mut value = match tail {
            Some(tail) => self.emit_expr(tail)?,
            None => {
                let local = self.temp(self.expr_ty(id));
                self.assign_unit(local);
                Some(local)
            }
        };
        if self.terminated() {
            return Ok(None);
        }
        // 块给出值而不是尾表达式的槽。先保存块值，再执行 defer 或向外提供投影基底。
        if end_plan.is_some() || as_place {
            value = value.map(|local| self.saved_value(Place::local(local)));
        }
        if let Some(plan) = end_plan {
            let cont = self.fresh(false);
            let cleanup = self.intern_cleanup(plan, CleanupChain::Normal, Some(cont))?;
            self.goto(cleanup);
            self.switch_to(cont);
        }
        if let Some(value) = value {
            self.set_value(id, value);
        }
        Ok(value)
    }

    pub(super) fn emit_stmt(&mut self, id: hir::StmtId) -> Result<(), Diagnostic> {
        let kind = self.owner.statements[id.index()].kind.clone();
        match kind {
            hir::StatementKind::Let {
                pattern,
                value,
                otherwise,
            } => self.emit_let(pattern, value, otherwise),
            hir::StatementKind::Assign {
                place,
                value,
                operation,
                dispatch,
            } => self.emit_assign(
                place,
                value,
                operation,
                dispatch,
                self.init_stores.contains(&id),
            ),
            hir::StatementKind::Expression(value) => self.emit_expr(value).map(|_| ()),
            hir::StatementKind::Defer(action) => self.emit_defer(action),
            hir::StatementKind::Static { local, definition } => {
                self.emit_local_static(id, local, definition)
            }
            hir::StatementKind::Yield => self.emit_yield(),
        }
    }

    fn emit_let(
        &mut self,
        pattern: hir::PatternId,
        value: Option<ExprId>,
        otherwise: Option<ExprId>,
    ) -> Result<(), Diagnostic> {
        if otherwise.is_none() {
            self.start_pattern_storage(pattern);
        }
        let Some(value) = value else {
            if let hir::PatternKind::Bind(local) = self.owner.patterns[pattern.index()].kind {
                let local = self.hir_to_gir[local.index()];
                if self.locals[local.index()].element_initialization {
                    self.release_local(local);
                    self.push_stmt(StatementKind::StorageDead(local));
                    self.push_stmt(StatementKind::StorageLive(local));
                    self.written[local.index()] = PlaceInit::Unwritten;
                }
            }
            return Ok(());
        };
        let Some(local) = self.emit_expr(value)? else {
            return Ok(());
        };
        if let Some(otherwise) = otherwise {
            let start = self.current;
            let fail = self.fresh(false);
            self.switch_to(fail);
            let _ = self.emit_expr(otherwise)?;
            self.switch_to(start);
            return self.match_and_bind(Place::local(local), pattern, fail);
        }
        self.bind_pattern(Place::local(local), pattern)
    }

    fn emit_assign(
        &mut self,
        place: ExprId,
        value: ExprId,
        operation: crate::ast::AssignOp,
        dispatch: Option<u32>,
        first_write: bool,
    ) -> Result<(), Diagnostic> {
        if let Some((write, base, index)) = self.index_write(place) {
            let base_local = self.index_receiver(base)?;
            let Some(index_local) = self.emit_expr(index)? else {
                return Ok(());
            };
            let index_local = self.saved_value(Place::local(index_local));
            if operation != crate::ast::AssignOp::Assign {
                // 复合赋值：读一次元素、更新、再经 `index_set` 写回。
                let Some(read) = self.index_read(place) else {
                    return Ok(());
                };
                let parameters = self.dispatch_parameters(read);
                let mut args = Vec::with_capacity(2);
                for (position, (local, expression)) in [(base_local, base), (index_local, index)]
                    .into_iter()
                    .enumerate()
                {
                    args.push(match parameters.get(position).copied() {
                        Some(parameter) => {
                            self.dispatch_argument(parameter, local, Some(expression))
                        }
                        None => copy_of(local),
                    });
                }
                let mut current = self.call_dispatch(place, read, args)?;
                let Some(src) = self.emit_expr(value)? else {
                    return Ok(());
                };
                if let Some(op) = dispatch.and_then(|dispatch| self.builtin_binary(dispatch)) {
                    let ty = self.locals[current.index()].ty;
                    let dest = self.temp(ty);
                    self.assign(
                        Place::local(dest),
                        Rvalue::BinaryOp {
                            op,
                            left: copy_of(current),
                            right: copy_of(src),
                        },
                    );
                    current = dest;
                } else if let Some(dispatch) = dispatch {
                    let receiver = self.dispatch_receiver(dispatch, current, None);
                    self.call_dispatch(place, dispatch, vec![receiver, copy_of(src)])?;
                } else {
                    self.emit_assignment_checks(place, operation)?;
                    let result = compound_assign(operation, copy_of(current), copy_of(src));
                    self.assign(Place::local(current), result);
                }
                let parameters = self.dispatch_parameters(write);
                let mut args = Vec::with_capacity(3);
                for (position, (local, expression)) in
                    [(base_local, base), (index_local, index), (current, value)]
                        .into_iter()
                        .enumerate()
                {
                    args.push(match parameters.get(position).copied() {
                        Some(parameter) => {
                            self.dispatch_argument(parameter, local, Some(expression))
                        }
                        None => copy_of(local),
                    });
                }
                self.call_dispatch(place, write, args)?;
                return Ok(());
            }
            let Some(src) = self.emit_expr(value)? else {
                return Ok(());
            };
            let parameters = self.dispatch_parameters(write);
            let mut args = Vec::with_capacity(3);
            for (position, (local, expression)) in
                [(base_local, base), (index_local, index), (src, value)]
                    .into_iter()
                    .enumerate()
            {
                args.push(match parameters.get(position).copied() {
                    Some(parameter) => self.dispatch_argument(parameter, local, Some(expression)),
                    None => copy_of(local),
                });
            }
            self.call_dispatch(place, write, args)?;
            return Ok(());
        }
        let dest = self.stable_place(place, false)?;
        // 内建复合赋值先读旧值；即使右侧通过别名写回，也不重新读取左值。
        let current = (operation != crate::ast::AssignOp::Assign
            && dispatch.is_none_or(|id| self.builtin_binary(id).is_some()))
        .then(|| self.saved_value(dest));
        let Some(src) = self.emit_expr(value)? else {
            return Ok(());
        };
        if let Some(current) = current {
            self.emit_assignment_checks(place, operation)?;
            let result = compound_assign(operation, copy_of(current), copy_of(src));
            self.assign(dest, result);
            return Ok(());
        }
        if let Some(dispatch) = dispatch {
            let parameters = self.dispatch_parameters(dispatch);
            let mut args = Vec::with_capacity(2);
            for (position, (local, expression)) in
                [(dest.local, place), (src, value)].into_iter().enumerate()
            {
                args.push(match parameters.get(position).copied() {
                    Some(parameter) => self.dispatch_argument(parameter, local, Some(expression)),
                    None => copy_of(local),
                });
            }
            self.call_dispatch(place, dispatch, args)?;
            return Ok(());
        }
        if first_write {
            self.initialize_value(dest, Place::local(src), self.place_ty(dest));
        } else {
            self.copy_value(dest, Place::local(src), self.place_ty(dest));
        }
        Ok(())
    }

    /// 用户下标写入：表达式是带 `index_set` 派发的下标。
    fn index_write(&self, place: ExprId) -> Option<(u32, ExprId, ExprId)> {
        match &self.owner.expressions[place.index()].kind {
            hir::ExprKind::Index {
                base,
                index,
                write: Some(dispatch),
                ..
            } => Some((*dispatch, *base, *index)),
            _ => None,
        }
    }

    /// 用户下标读取派发；`None` 表示内建数组/切片下标。
    fn index_read(&self, place: ExprId) -> Option<u32> {
        match &self.owner.expressions[place.index()].kind {
            hir::ExprKind::Index {
                read: Some(dispatch),
                ..
            } => Some(*dispatch),
            _ => None,
        }
    }

    fn emit_local_static(
        &mut self,
        statement: hir::StmtId,
        local: hir::LocalId,
        definition: hir::DefId,
    ) -> Result<(), Diagnostic> {
        let slot_ty = self.owner.locals[local.index()].ty;
        self.static_bindings.insert(local.index(), definition);
        let unwind = self.owner.statements[statement.index()].unwind_plan;
        self.emit_static_guard(
            definition,
            crate::mono::instantiate::CallSite::Initializer(
                u32::try_from(statement.index()).expect("语句编号适配 u32"),
            ),
            slot_ty,
            unwind,
        )?;
        let dest = self.hir_to_gir[local.index()];
        self.live_local(dest);
        self.assign(
            Place::local(dest),
            Rvalue::Intrinsic {
                op: IntrinsicOp::StaticRef(definition),
                operands: Vec::new(),
                types: vec![slot_ty],
            },
        );
        Ok(())
    }

    pub(super) fn emit_if(
        &mut self,
        id: ExprId,
        condition: ExprId,
        then_value: ExprId,
        else_value: Option<ExprId>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        if self.condition_is_let_chain(condition) {
            let else_block = self.fresh(false);
            let dest = self.temp(self.expr_ty(id));
            if self
                .emit_condition_operand(condition, else_block)?
                .is_none()
            {
                return Ok(None);
            }
            let blocks = IfBlocks {
                then_block: self.current,
                else_block,
                join: self.fresh(false),
            };
            return self.finish_if(id, dest, blocks, then_value, else_value);
        }
        let Some(cond) = self.emit_expr(condition)? else {
            return Ok(None);
        };
        let dest = self.temp(self.expr_ty(id));
        let blocks = IfBlocks {
            then_block: self.fresh(false),
            else_block: self.fresh(false),
            join: self.fresh(false),
        };
        self.terminate(Terminator::SwitchInt {
            value: copy_of(cond),
            targets: vec![(1, blocks.then_block)],
            otherwise: blocks.else_block,
        });
        self.finish_if(id, dest, blocks, then_value, else_value)
    }

    /// 发射 then/else 分支体并在 join 合流取值。
    fn finish_if(
        &mut self,
        id: ExprId,
        dest: LocalId,
        blocks: IfBlocks,
        then_value: ExprId,
        else_value: Option<ExprId>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let unit_result = matches!(self.module.types[self.expr_ty(id).index()], hir::Type::Unit);
        self.switch_to(blocks.then_block);
        if let Some(value) = self.emit_expr(then_value)? {
            if else_value.is_none() || unit_result {
                self.assign_unit(dest);
            } else {
                self.assign_copy(Place::local(dest), value);
            }
            self.goto(blocks.join);
        }
        self.switch_to(blocks.else_block);
        if let Some(else_value) = else_value {
            if let Some(value) = self.emit_expr(else_value)? {
                if unit_result {
                    self.assign_unit(dest);
                } else {
                    self.assign_copy(Place::local(dest), value);
                }
                self.goto(blocks.join);
            }
        } else {
            self.assign_unit(dest);
            self.goto(blocks.join);
        }
        self.switch_to(blocks.join);
        if self.terminated() {
            return Ok(None);
        }
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    /// 条件是否含 `let` 段：含 `let` 段的条件必须走直接分支降级，
    /// 让模式绑定与后续读取落在同一路径上。
    fn condition_is_let_chain(&self, condition: ExprId) -> bool {
        match &self.owner.expressions[condition.index()].kind {
            hir::ExprKind::LetCondition { .. } => true,
            hir::ExprKind::Binary {
                operation: BinOp::And,
                left,
                right,
                ..
            } => self.condition_is_let_chain(*left) || self.condition_is_let_chain(*right),
            _ => false,
        }
    }

    /// `let` 条件链的直接分支降级：模式绑定发生在 ok 路径的块内，失败路径
    /// 直接指向 `fail`，不产生布尔合流块。SSA 封口要求被读变量在目标块的
    /// 所有前驱路径上都有定义，而模式绑定只在匹配成功的路径上存在，因此
    /// `let` 段禁止走「绑定路径与失败路径合并出布尔再统一开关」的形状。
    /// 成功路径停在所有绑定完成后的块，返回 `None` 表示条件发散。
    fn emit_condition_operand(
        &mut self,
        condition: ExprId,
        fail: BlockId,
    ) -> Result<Option<()>, Diagnostic> {
        match self.owner.expressions[condition.index()].kind.clone() {
            hir::ExprKind::LetCondition { pattern, value } => {
                let Some(local) = self.emit_expr(value)? else {
                    return Ok(None);
                };
                self.match_and_bind(Place::local(local), pattern, fail)?;
            }
            hir::ExprKind::Binary {
                operation: BinOp::And,
                left,
                right,
                ..
            } => {
                if self.emit_condition_operand(left, fail)?.is_none() {
                    return Ok(None);
                }
                return self.emit_condition_operand(right, fail);
            }
            _ => {
                let Some(cond) = self.emit_expr(condition)? else {
                    return Ok(None);
                };
                let ok = self.fresh(false);
                self.terminate(Terminator::SwitchInt {
                    value: copy_of(cond),
                    targets: vec![(1, ok)],
                    otherwise: fail,
                });
                self.switch_to(ok);
            }
        }
        Ok(Some(()))
    }

    pub(super) fn emit_short_circuit(
        &mut self,
        id: ExprId,
        left: ExprId,
        right: ExprId,
        is_and: bool,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let Some(left) = self.emit_expr(left)? else {
            return Ok(None);
        };
        let dest = self.temp(self.expr_ty(id));
        self.assign_copy(Place::local(dest), left);
        let rhs = self.fresh(false);
        let join = self.fresh(false);
        let (taken, otherwise) = if is_and { (rhs, join) } else { (join, rhs) };
        self.terminate(Terminator::SwitchInt {
            value: copy_of(left),
            targets: vec![(1, taken)],
            otherwise,
        });
        self.switch_to(rhs);
        if let Some(right) = self.emit_expr(right)? {
            self.assign_copy(Place::local(dest), right);
            self.goto(join);
        }
        self.switch_to(join);
        if self.terminated() {
            return Ok(None);
        }
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_loop(
        &mut self,
        id: ExprId,
        condition: Option<ExprId>,
        body: ExprId,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let header = self.fresh(false);
        let exit = self.fresh(false);
        let dest = if self.expr_ty(id) == self.primitives.never {
            None
        } else {
            Some(self.temp(self.expr_ty(id)))
        };
        let scope = self.expr_scope(id);
        self.goto(header);
        self.switch_to(header);
        if let Some(condition) = condition {
            let body_block = if self.condition_is_let_chain(condition) {
                if self.emit_condition_operand(condition, exit)?.is_none() {
                    return Ok(None);
                }
                self.current
            } else {
                let Some(cond) = self.emit_expr(condition)? else {
                    return Ok(None);
                };
                let body_block = self.fresh(false);
                self.terminate(Terminator::SwitchInt {
                    value: copy_of(cond),
                    targets: vec![(1, body_block)],
                    otherwise: exit,
                });
                body_block
            };
            self.switch_to(body_block);
        }
        self.loops.push(LoopFrame {
            scope,
            continue_target: header,
            exit,
            value: dest,
        });
        let _ = self.emit_expr(body)?;
        if !self.terminated() {
            self.goto(header);
        }
        self.loops.pop();
        self.switch_to(exit);
        if let Some(dest) = dest {
            self.set_value(id, dest);
            Ok(Some(dest))
        } else {
            Ok(None)
        }
    }

    pub(super) fn emit_for(
        &mut self,
        id: ExprId,
        pattern: hir::PatternId,
        value: ExprId,
        body: ExprId,
        into_iter: Option<u32>,
        next: Option<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        if let Some(result) = self.try_emit_range_for(id, pattern, value, body)? {
            return Ok(result);
        }
        if crate::mono::packs::element(self.module, self.owner.patterns[pattern.index()].ty)
            .is_some()
        {
            let dest = self.temp(self.primitives.unit);
            self.assign(
                Place::local(dest),
                Rvalue::Intrinsic {
                    op: IntrinsicOp::PackFor,
                    operands: Vec::new(),
                    types: Vec::new(),
                },
            );
            self.set_value(id, dest);
            return Ok(Some(dest));
        }
        if into_iter.is_none() && next.is_none() {
            // 首次降低即请求 place；若先取值，缓存的数组投影会一直引用可变下标。
            // 提前退出时不再索取 place，也不生成循环。
            let _ = self.emit_expr_inner(value, false)?;
            if self.terminated() {
                return Ok(None);
            }
            return self.emit_slice_for(id, pattern, value, body);
        }
        let Some(iterable) = self.emit_expr(value)? else {
            return Ok(None);
        };
        let iter = if let Some(dispatch) = into_iter {
            let receiver = self.dispatch_receiver(dispatch, iterable, Some(value));
            self.call_dispatch(value, dispatch, vec![receiver])?
        } else {
            iterable
        };
        let header = self.fresh(false);
        let exit = self.fresh(false);
        let scope = self.expr_scope(id);
        self.goto(header);
        self.switch_to(header);
        let item = if let Some(dispatch) = next {
            let receiver = self.dispatch_receiver(dispatch, iter, None);
            self.call_dispatch(value, dispatch, vec![receiver])?
        } else {
            iter
        };
        let disc = self.temp(self.int_ty());
        self.assign(Place::local(disc), Rvalue::Discriminant(Place::local(item)));
        let body_block = self.fresh(false);
        self.terminate(Terminator::SwitchInt {
            value: copy_of(disc),
            targets: vec![(0, body_block), (1, exit)],
            otherwise: exit,
        });
        self.switch_to(body_block);
        let payload = self.project(Place::local(item), Projection::Downcast(0));
        let payload = self.project(
            payload,
            Projection::Field {
                index: 0,
                field_ty: self.owner.patterns[pattern.index()].ty,
                access: Access::Normal,
            },
        );
        self.start_pattern_storage(pattern);
        self.bind_pattern(payload, pattern)?;
        self.loops.push(LoopFrame {
            scope,
            continue_target: header,
            exit,
            value: None,
        });
        let _ = self.emit_expr(body)?;
        if !self.terminated() {
            self.goto(header);
        }
        self.loops.pop();
        self.switch_to(exit);
        let dest = self.temp(self.expr_ty(id));
        self.assign_unit(dest);
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    fn emit_range_for_bounds(&mut self, value: ExprId) -> Result<Option<[LocalId; 2]>, Diagnostic> {
        let int = self.int_ty();
        let bounds = [self.temp(int), self.temp(int)];
        if let hir::ExprKind::Range { start, end } = self.owner.expressions[value.index()].kind {
            // 字面量直接保存端点，避免先构造聚合再读回；起点须在终点求值前固定。
            for (expression, bound) in [start, end].into_iter().zip(bounds) {
                let Some(source) = self.emit_expr(expression)? else {
                    return Ok(None);
                };
                self.assign_copy(Place::local(bound), source);
            }
            return Ok(Some(bounds));
        }
        let Some(range) = self.emit_expr(value)? else {
            return Ok(None);
        };
        let mut range = Place::local(range);
        while matches!(
            self.module.types[self.place_ty(range).index()],
            hir::Type::Ref(_)
        ) {
            range = self.project(range, Projection::Deref);
        }
        // 开始遍历时固定端点；原 Range 或引用目标的后续修改不改变本次区间。
        for (index, bound) in bounds.into_iter().enumerate() {
            let field = self.project(
                range,
                Projection::Field {
                    index: index as u32,
                    field_ty: int,
                    access: Access::Normal,
                },
            );
            self.copy_value(Place::local(bound), field, int);
        }
        Ok(Some(bounds))
    }

    fn try_emit_range_for(
        &mut self,
        id: ExprId,
        pattern: hir::PatternId,
        value: ExprId,
        body: ExprId,
    ) -> Result<Option<Option<LocalId>>, Diagnostic> {
        let mut ty = self.expr_ty(value);
        while let hir::Type::Ref(inner) = self.module.types[ty.index()] {
            ty = inner;
        }
        if !matches!(self.module.types[ty.index()], hir::Type::Range) {
            return Ok(None);
        }
        let Some([iv, end_local]) = self.emit_range_for_bounds(value)? else {
            return Ok(Some(None));
        };
        let int = self.int_ty();
        let plans = match &self.owner.expressions[id.index()].kind {
            hir::ExprKind::For {
                initializations, ..
            } => initializations.clone(),
            _ => Vec::new(),
        };
        let header = self.fresh(false);
        let exit = self.fresh(false);
        let body_block = self.fresh(false);
        let advance = self.fresh(false);
        self.goto(header);
        self.switch_to(header);
        let cond = self.temp(self.primitives.bool_ty);
        self.assign(
            Place::local(cond),
            Rvalue::Compare {
                op: CompareOp::Lt,
                left: copy_of(iv),
                right: copy_of(end_local),
            },
        );
        self.terminate(Terminator::SwitchInt {
            value: copy_of(cond),
            targets: vec![(1, body_block)],
            otherwise: exit,
        });
        self.switch_to(body_block);
        self.start_pattern_storage(pattern);
        self.bind_pattern(Place::local(iv), pattern)?;
        let init_depth = self.init_stores.len();
        for plan in &plans {
            self.init_stores.push(plan.store);
        }
        self.loops.push(LoopFrame {
            scope: self.expr_scope(id),
            continue_target: advance,
            exit,
            value: None,
        });
        let _ = self.emit_expr(body)?;
        if !self.terminated() {
            self.goto(advance);
        }
        // 正常结束与 continue 完成清理后共用推进块，不能绕过游标更新。
        self.switch_to(advance);
        let one = self.const_operand(int, ConstValue::Integer(1));
        self.assign(
            Place::local(iv),
            Rvalue::BinaryOp {
                op: BinaryOp::Add,
                left: copy_of(iv),
                right: one,
            },
        );
        self.goto(header);
        self.loops.pop();
        self.switch_to(exit);
        self.init_stores.truncate(init_depth);
        for plan in plans {
            self.mark_written(Place::local(self.hir_to_gir[plan.array.index()]));
        }
        let dest = self.temp(self.expr_ty(id));
        self.assign_unit(dest);
        self.set_value(id, dest);
        Ok(Some(Some(dest)))
    }

    /// 数组与切片的原生 `for`：按索引推进，不经过用户迭代器协议。
    fn emit_slice_for(
        &mut self,
        id: ExprId,
        pattern: hir::PatternId,
        value: ExprId,
        body: ExprId,
    ) -> Result<Option<LocalId>, Diagnostic> {
        // 长度与每轮元素必须来自同一序列；固定引用，不复制元素或整个数组。
        let place = self.stable_place(value, true)?;
        let int = self.int_ty();
        let length = self.temp(int);
        self.assign(Place::local(length), Rvalue::Len(place));
        let index = self.temp(int);
        let zero = self.const_operand(int, ConstValue::Integer(0));
        self.assign(Place::local(index), Rvalue::Use(zero));
        let header = self.fresh(false);
        let exit = self.fresh(false);
        let body_block = self.fresh(false);
        let advance = self.fresh(false);
        self.goto(header);
        self.switch_to(header);
        let cond = self.temp(self.primitives.bool_ty);
        self.assign(
            Place::local(cond),
            Rvalue::Compare {
                op: CompareOp::Lt,
                left: copy_of(index),
                right: copy_of(length),
            },
        );
        self.terminate(Terminator::SwitchInt {
            value: copy_of(cond),
            targets: vec![(1, body_block)],
            otherwise: exit,
        });
        self.switch_to(body_block);
        let base = if matches!(
            self.module.types.get(self.place_ty(place).index()),
            Some(hir::Type::Ref(_))
        ) {
            self.project(place, Projection::Deref)
        } else {
            place
        };
        let element = self.project(base, Projection::Index(index));
        self.start_pattern_storage(pattern);
        self.bind_pattern(element, pattern)?;
        self.loops.push(LoopFrame {
            scope: self.expr_scope(id),
            continue_target: advance,
            exit,
            value: None,
        });
        let _ = self.emit_expr(body)?;
        if !self.terminated() {
            self.goto(advance);
        }
        self.switch_to(advance);
        let one = self.const_operand(int, ConstValue::Integer(1));
        self.assign(
            Place::local(index),
            Rvalue::BinaryOp {
                op: BinaryOp::Add,
                left: copy_of(index),
                right: one,
            },
        );
        self.goto(header);
        self.loops.pop();
        self.switch_to(exit);
        let dest = self.temp(self.expr_ty(id));
        self.assign_unit(dest);
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_try(
        &mut self,
        id: ExprId,
        body: ExprId,
        from_value: Option<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let dest = self.temp(self.expr_ty(id));
        let exit = self.fresh(false);
        self.tries.push(TryFrame {
            scope: self.expr_scope(id),
            exit,
            value: Some(dest),
        });
        let Some(value) = self.emit_expr(body)? else {
            self.tries.pop();
            self.switch_to(exit);
            self.set_value(id, dest);
            return Ok(Some(dest));
        };
        if let Some(dispatch) = from_value {
            let argument = self.dispatch_receiver(dispatch, value, None);
            let wrapped = self.call_dispatch(id, dispatch, vec![argument])?;
            self.assign_copy(Place::local(dest), wrapped);
        } else {
            // 内建 Option / Result 的成功出口分别构造 Some / Ok，块值只是载荷。
            self.assign(
                Place::local(dest),
                Rvalue::Aggregate {
                    kind: AggregateKind::Adt {
                        ty: self.expr_ty(id),
                        variant: 0,
                    },
                    operands: vec![copy_of(value)],
                },
            );
        }
        self.goto(exit);
        self.tries.pop();
        self.switch_to(exit);
        self.set_value(id, dest);
        Ok(Some(dest))
    }
    pub(super) fn emit_try_exit(
        &mut self,
        id: ExprId,
        value: ExprId,
        branch: Option<u32>,
        from_error: Option<u32>,
        target: hir::ExitTarget,
        plan: u32,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let Some(operand) = self.emit_expr(value)? else {
            return Ok(None);
        };
        // 用户 `Try` 先经 `branch` 取得 `Result[Value, Error]`；内建 Option/Result 直接检查自身。
        let source = match branch {
            Some(dispatch) => {
                let argument = self.dispatch_receiver(dispatch, operand, None);
                self.call_dispatch(id, dispatch, vec![argument])?
            }
            None => operand,
        };
        let disc = self.temp(self.int_ty());
        self.assign(
            Place::local(disc),
            Rvalue::Discriminant(Place::local(source)),
        );
        let ok = self.fresh(false);
        let err = self.fresh(false);
        self.terminate(Terminator::SwitchInt {
            value: copy_of(disc),
            targets: vec![(0, ok), (1, err)],
            otherwise: err,
        });
        self.switch_to(err);
        let error_ty = match from_error {
            Some(dispatch) => self.dispatch_parameters(dispatch).first().copied(),
            None => match self
                .module
                .types
                .get(self.locals[source.index()].ty.index())
            {
                Some(hir::Type::Result(_, error)) => Some(*error),
                _ => Some(self.primitives.unit),
            },
        };
        let error_ty = error_ty.ok_or_else(|| {
            Diagnostic::error(
                crate::diagnostics::DiagnosticCode::LirInvariant,
                "问号运算符缺少错误类型",
                None,
            )
        })?;
        // Option 的 None 没有载荷；错误值是 ()，不能去投影不存在的字段。
        let option = matches!(
            self.module
                .types
                .get(self.locals[source.index()].ty.index()),
            Some(hir::Type::Option(_))
        );
        let error = self.temp(error_ty);
        if option {
            self.assign_unit(error);
        } else {
            let error_place = self.project(Place::local(source), Projection::Downcast(1));
            let error_place = self.project(
                error_place,
                Projection::Field {
                    index: 0,
                    field_ty: error_ty,
                    access: Access::Normal,
                },
            );
            self.copy_value(Place::local(error), error_place, error_ty);
        }
        let outgoing = match from_error {
            Some(dispatch) => {
                let argument = self.dispatch_receiver(dispatch, error, None);
                self.call_dispatch(id, dispatch, vec![argument])?
            }
            None if option => self.enum_variant(self.exit_value_ty(target), 1, Vec::new()),
            None if matches!(
                self.module
                    .types
                    .get(self.locals[source.index()].ty.index()),
                Some(hir::Type::Result(_, _))
            ) =>
            {
                self.enum_variant(self.exit_value_ty(target), 1, vec![copy_of(error)])
            }
            None => error,
        };
        self.emit_exit_value(target, Some(outgoing), plan)?;
        self.switch_to(ok);
        let value_ty = self.expr_ty(id);
        let value_place = self.project(Place::local(source), Projection::Downcast(0));
        let value_place = self.project(
            value_place,
            Projection::Field {
                index: 0,
                field_ty: value_ty,
                access: Access::Normal,
            },
        );
        let dest = self.temp(value_ty);
        self.copy_value(Place::local(dest), value_place, value_ty);
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_exit(
        &mut self,
        id: ExprId,
        target: hir::ExitTarget,
        value: Option<ExprId>,
        plan: u32,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let value = match value {
            Some(value) => self.emit_expr(value)?,
            None => None,
        };
        if self.terminated() {
            return Ok(None);
        }
        self.emit_exit_value(target, value, plan)?;
        let dest = self.temp(self.expr_ty(id));
        self.set_value(id, dest);
        Ok(None)
    }

    fn exit_value_ty(&self, target: hir::ExitTarget) -> TypeId {
        let slot = match target {
            hir::ExitTarget::Return => Some(self.return_local),
            hir::ExitTarget::Try(scope) => self
                .tries
                .iter()
                .rev()
                .find(|frame| frame.scope == scope)
                .and_then(|frame| frame.value),
            hir::ExitTarget::Break(scope) => self
                .loops
                .iter()
                .rev()
                .find(|frame| frame.scope == scope)
                .and_then(|frame| frame.value),
            hir::ExitTarget::Continue(_) => None,
        };
        slot.map_or(self.primitives.unit, |local| self.locals[local.index()].ty)
    }

    fn enum_variant(&mut self, ty: TypeId, variant: u32, operands: Vec<Operand>) -> LocalId {
        let dest = self.temp(ty);
        self.assign(
            Place::local(dest),
            Rvalue::Aggregate {
                kind: AggregateKind::Adt { ty, variant },
                operands,
            },
        );
        dest
    }

    fn emit_exit_value(
        &mut self,
        target: hir::ExitTarget,
        value: Option<LocalId>,
        plan: u32,
    ) -> Result<(), Diagnostic> {
        let dest = match target {
            hir::ExitTarget::Return => {
                if let Some(value) = value {
                    self.assign_copy(Place::local(self.return_local), value);
                }
                Some(self.return_block)
            }
            hir::ExitTarget::Break(scope) => {
                if let Some(frame) = self.loops.iter().rev().find(|frame| frame.scope == scope)
                    && let (Some(slot), Some(value)) = (frame.value, value)
                {
                    self.assign_copy(Place::local(slot), value);
                }
                self.loops
                    .iter()
                    .rev()
                    .find(|frame| frame.scope == scope)
                    .map(|frame| frame.exit)
            }
            hir::ExitTarget::Continue(scope) => self
                .loops
                .iter()
                .rev()
                .find(|frame| frame.scope == scope)
                .map(|frame| frame.continue_target),
            hir::ExitTarget::Try(scope) => {
                if let Some(frame) = self.tries.iter().rev().find(|frame| frame.scope == scope)
                    && let (Some(slot), Some(value)) = (frame.value, value)
                {
                    self.assign_copy(Place::local(slot), value);
                }
                self.tries
                    .iter()
                    .rev()
                    .find(|frame| frame.scope == scope)
                    .map(|frame| frame.exit)
            }
        };
        if dest.is_none() {
            return Err(gir_error(&format!("退出目标没有对应控制流帧：{target:?}")));
        }
        let cleanup = self.intern_cleanup(plan, CleanupChain::Normal, dest)?;
        self.goto(cleanup);
        Ok(())
    }
}

fn compound_assign(operation: crate::ast::AssignOp, left: Operand, right: Operand) -> Rvalue {
    let op = match operation {
        crate::ast::AssignOp::Add => BinaryOp::Add,
        crate::ast::AssignOp::Sub => BinaryOp::Sub,
        crate::ast::AssignOp::Mul => BinaryOp::Mul,
        crate::ast::AssignOp::Div => BinaryOp::Div,
        crate::ast::AssignOp::Rem => BinaryOp::Rem,
        crate::ast::AssignOp::BitAnd => BinaryOp::BitAnd,
        crate::ast::AssignOp::BitOr => BinaryOp::BitOr,
        crate::ast::AssignOp::BitXor => BinaryOp::BitXor,
        crate::ast::AssignOp::Shl => BinaryOp::Shl,
        crate::ast::AssignOp::Shr => BinaryOp::Shr,
        crate::ast::AssignOp::Assign => {
            return Rvalue::Use(right);
        }
    };
    Rvalue::BinaryOp { op, left, right }
}
