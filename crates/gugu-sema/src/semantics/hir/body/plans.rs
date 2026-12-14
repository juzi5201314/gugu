use super::*;
use crate::semantics::output;

impl BodyBuilder<'_, '_, '_, '_> {
    pub(super) fn index_dispatch(
        &mut self,
        source: ast::ExprId,
        write: bool,
    ) -> Result<Option<u32>, Diagnostic> {
        let member = if write { "index_set" } else { "index" };
        let unchecked = if write {
            "index_set_unchecked"
        } else {
            "index_unchecked"
        };
        let model = self.compiler.model;
        let index = self
            .dispatch_indices(source)
            .iter()
            .copied()
            .find(|&index| {
                let dispatch = &self.facts.body.dispatches[index];
                model.vec_module(&dispatch.self_ty).is_some()
                    && dispatch.callable.is_some_and(|callable| {
                        model.modules[callable.module].arena.fns[callable.function as usize]
                            .name
                            .is_some_and(|name| {
                                let name = model.name(callable.module, name);
                                name == member || name == unchecked
                            })
                    })
            });
        match index {
            Some(index) => self.lower_dispatch(index).map(Some),
            None => self.selected_dispatch(source, Some("Index"), Some(member)),
        }
    }

    pub(super) fn indexed_variant_receiver(
        &self,
        source: ast::ExprId,
    ) -> Option<(&Ty, ast::ExprId)> {
        let index = self.arena().qualified_call_index(source)?;
        self.dispatch_indices(source).iter().find_map(|&id| {
            let dispatch = &self.facts.body.dispatches[id];
            dispatch
                .implicit_receiver
                .then_some((&dispatch.self_ty, index))
        })
    }

    fn dispatch_indices(&self, source: ast::ExprId) -> &[usize] {
        let order = &self.facts.dispatch_order;
        let start = order
            .partition_point(|&index| self.facts.body.dispatches[index].expression.0 < source.0);
        let end = order
            .partition_point(|&index| self.facts.body.dispatches[index].expression.0 <= source.0);
        &order[start..end]
    }
    pub(super) fn selected_dispatch(
        &mut self,
        source: ast::ExprId,
        interface: Option<&str>,
        member: Option<&str>,
    ) -> Result<Option<u32>, Diagnostic> {
        let index = self
            .dispatch_indices(source)
            .iter()
            .copied()
            .find(|&index| {
                let dispatch = &self.facts.body.dispatches[index];
                let shape = dispatch
                    .interface
                    .as_ref()
                    .map(|interface| &self.compiler.model.traits.interfaces[interface.id]);
                interface.is_none_or(|name| shape.is_some_and(|shape| shape.name == name))
                    && member.is_none_or(|name| {
                        shape.zip(dispatch.member).is_some_and(|(shape, member)| {
                            shape
                                .members
                                .keys()
                                .nth(member as usize)
                                .is_some_and(|member| member == name)
                        })
                    })
            });
        index.map(|index| self.lower_dispatch(index)).transpose()
    }
    pub(super) fn assignment_dispatch(
        &mut self,
        source: ast::ExprId,
    ) -> Result<Option<u32>, Diagnostic> {
        let index = self
            .dispatch_indices(source)
            .iter()
            .copied()
            .find(|&index| {
                self.facts.body.dispatches[index]
                    .interface
                    .as_ref()
                    .is_some_and(|interface| {
                        let interface = &self.compiler.model.traits.interfaces[interface.id];
                        interface.definition.is_none() && interface.name.ends_with("Assign")
                    })
            });
        index.map(|index| self.lower_dispatch(index)).transpose()
    }
    fn lower_dispatch(&mut self, index: usize) -> Result<u32, Diagnostic> {
        if let Some(id) = self.dispatch_map[index] {
            return Ok(id);
        }
        let selected = &self.facts.body.dispatches[index];
        let id = checked_id(self.output.dispatches.len())?;
        let dispatch = hir::Dispatch {
            arguments: match self.facts.ty(selected.expression) {
                Some(Ty::Callable(_, arguments, _)) => arguments
                    .iter()
                    .map(|ty| self.type_id(ty))
                    .collect::<Result<_, _>>()?,
                _ => Vec::new(),
            },
            function: selected
                .callable
                .map(|function| self.compiler.identities.function(function)),
            implementation: selected
                .implementation
                .map(|definition| self.compiler.identities.item(definition)),
            interface: selected
                .interface
                .as_ref()
                .map(|interface| self.compiler.trait_ref(interface, self.output.definition))
                .transpose()?,
            member: selected.member,
            member_name: selected.interface.as_ref().zip(selected.member).and_then(
                |(interface, member)| {
                    self.compiler
                        .model
                        .interface_member_name(interface.id, member)
                },
            ),
            dereferences: selected.dereferences,
            borrow: selected.borrow,
            implicit_receiver: selected.implicit_receiver,
            self_ty: self.type_id(&selected.self_ty)?,
            signature: self.type_id(&selected.signature)?,
            dynamic: selected.dynamic,
        };
        self.output.dispatches.push(dispatch);
        self.dispatch_map[index] = Some(id);
        Ok(id)
    }
    pub(super) fn mapped(&self, source: ast::ExprId) -> Result<hir::ExprId, Diagnostic> {
        self.expression_map[source.0 as usize]
            .ok_or_else(|| self.error("已检查计划的操作数没有 owner-local HIR 身份"))
    }

    pub(super) fn apply_adjustment(
        &mut self,
        expression: hir::ExprId,
        kind: output::AdjustmentKind,
        target: &Ty,
    ) -> Result<(), Diagnostic> {
        let target = self.type_id(target)?;
        let operation = match kind {
            output::AdjustmentKind::Erase => hir::Adjustment::Erase(target),
            output::AdjustmentKind::Opaque => hir::Adjustment::Opaque(target),
            output::AdjustmentKind::ArrayToSlice => hir::Adjustment::ArrayToSlice(target),
        };
        if !self.adjustments[expression.index()].contains(&operation) {
            self.adjustments[expression.index()].push(operation);
        }
        self.output.expression_types[expression.index()] = target;
        if kind != output::AdjustmentKind::Opaque {
            self.expressions[expression.index()]
                .as_mut()
                .expect("调整表达式已形成")
                .effects
                .0 |= hir::Effects::ALLOCATE | hir::Effects::SAFEPOINT;
        }
        Ok(())
    }

    pub(super) fn lower_plans(&mut self) -> Result<(), Diagnostic> {
        for check in &self.facts.body.runtime_checks {
            let Some(expression) = self.expression_map[check.expression.0 as usize] else {
                continue;
            };
            let kind = match &check.kind {
                output::CheckKind::IntegerDivision { ty, divisor } => hir::CheckKind::Division {
                    ty: self.type_id(ty)?,
                    divisor: self.mapped(*divisor)?,
                },
                output::CheckKind::Shift { ty, amount } => hir::CheckKind::Shift {
                    ty: self.type_id(ty)?,
                    amount: self.mapped(*amount)?,
                },
                output::CheckKind::Bounds { slice } => hir::CheckKind::Bounds { slice: *slice },
                output::CheckKind::Utf8Boundary => hir::CheckKind::Utf8Boundary,
                output::CheckKind::FloatToInt {
                    signed,
                    bits,
                    value,
                } => hir::CheckKind::FloatToInt {
                    signed: *signed,
                    bits: *bits,
                    value: self.mapped(*value)?,
                },
                output::CheckKind::UnicodeScalar { value } => hir::CheckKind::UnicodeScalar {
                    value: self.mapped(*value)?,
                },
            };
            self.output
                .checks
                .push(hir::RuntimeCheck { expression, kind });
            self.expressions[expression.index()]
                .as_mut()
                .expect("计划在表达式形成后转换")
                .effects
                .0 |= hir::Effects::PANIC;
        }
        self.output.checks.sort_unstable();
        self.output.checks.dedup();
        for adjustment in &self.facts.body.adjustments {
            let Some(expression) = self.expression_map[adjustment.expression.0 as usize] else {
                continue;
            };
            self.apply_adjustment(expression, adjustment.kind, &adjustment.target)?;
        }
        for borrow in &self.facts.body.borrow_checks {
            let Some(expression) = self.expression_map[borrow.expression.0 as usize] else {
                continue;
            };
            let constraint = hir::BorrowConstraint {
                expression,
                base: self.type_id(&borrow.base)?,
                projection: borrow.projection.clone(),
                target: self.type_id(&borrow.target)?,
            };
            if !self.output.borrow_constraints.contains(&constraint) {
                self.output.borrow_constraints.push(constraint);
            }
        }
        Ok(())
    }

    pub(super) fn call_plans(
        &mut self,
        source: ast::ExprId,
        callee: ast::ExprId,
        call: hir::ExprId,
        supplied: usize,
    ) -> Result<u32, Diagnostic> {
        for plan in &self.facts.body.variadic_calls {
            if plan.callee != callee {
                continue;
            }
            // checker 将点调用与 trait UFCS 的接收者都单独检查；HIR 中后者是显式首参。
            let count = plan
                .arguments
                .len()
                .checked_sub(plan.fixed_count)
                .ok_or_else(|| self.error("变参计划的固定前缀超过实参数量"))?;
            let fixed = supplied
                .checked_sub(count)
                .ok_or_else(|| self.error("变参尾部超过调用实参数量"))?;
            let storage = if plan.heterogeneous {
                self.type_id(&plan.element)?
            } else {
                let length =
                    crate::semantics::model::ArrayLength::Known(u64::from(checked_id(count)?));
                self.type_id(&Ty::Array(Box::new(plan.element.clone()), length))?
            };
            let variadic = hir::VariadicCall {
                expression: call,
                fixed_count: checked_id(fixed)?,
                storage,
            };
            if !self.output.variadic_calls.contains(&variadic) {
                self.output.variadic_calls.push(variadic);
            }
        }
        if let Some(plan) = self.facts.plan(
            &self.facts.body.foreign_calls,
            super::PlanKind::ForeignCall,
            source.0,
        ) {
            self.output.foreign_calls.push(hir::ForeignCall {
                expression: call,
                effect: plan.effect,
            });
            return Ok(hir::Effects::FOREIGN
                | match plan.effect {
                    crate::semantics::foreign::ForeignEffect::Leaf { .. } => 0,
                    crate::semantics::foreign::ForeignEffect::Bridge
                    | crate::semantics::foreign::ForeignEffect::DirtyCpu => {
                        hir::Effects::SAFEPOINT | hir::Effects::SUSPEND
                    }
                });
        }
        Ok(hir::Effects::PANIC
            | hir::Effects::ALLOCATE
            | hir::Effects::SAFEPOINT
            | hir::Effects::SUSPEND)
    }

    pub(super) fn nested(
        &mut self,
        source: ast::ExprId,
        function: Option<ast::FnId>,
        body: ast::ExprId,
    ) -> Result<hir::DefId, Diagnostic> {
        let definition = if let Some(function) = function {
            self.compiler.identities.function(CallableId {
                module: self.module,
                function: function.0,
            })
        } else {
            self.compiler.identities.asynchronous[self.module][source.0 as usize]
                .ok_or_else(|| self.error("async body 没有稳定定义"))?
        };
        let mut inherited = Vec::new();
        for plan in &self.facts.body.captures {
            if plan.expression != source {
                continue;
            }
            for capture in &plan.captures {
                let local = self.slots[capture.slot]
                    .ok_or_else(|| self.error("闭包捕获槽不在外围 owner 可见"))?;
                inherited.push(Inherited {
                    slot: capture.slot,
                    owner: self.output.definition,
                    local,
                    read: capture.read_before_write,
                    written: capture.written,
                    coroutine: plan.coroutine,
                });
            }
        }
        self.compiler.lower_owner(
            self.facts,
            definition,
            self.module,
            function,
            body,
            inherited,
        )?;
        Ok(definition)
    }
}
