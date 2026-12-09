use super::{calls::intrinsic, *};

struct ReadyArm {
    body: ExprId,
    binding: Option<(Place, hir::PatternId)>,
}

impl Builder<'_> {
    pub(super) fn make_channel(
        &mut self,
        id: ExprId,
        operands: Vec<Operand>,
        types: Vec<TypeId>,
    ) -> Result<Rvalue, Diagnostic> {
        let valid = self.temp(self.primitives.bool_ty);
        let zero = self.const_operand(self.int_ty(), ConstValue::Integer(0));
        self.assign(
            Place::local(valid),
            Rvalue::Compare {
                op: CompareOp::Ge,
                left: operands[0].clone(),
                right: zero,
            },
        );
        self.require_true(id, valid, "channel capacity must not be negative")?;
        Ok(intrinsic(IntrinsicOp::ChanNew, operands, types))
    }

    pub(super) fn close_channel(
        &mut self,
        id: ExprId,
        operands: Vec<Operand>,
    ) -> Result<Rvalue, Diagnostic> {
        let closed = self.temp(self.primitives.bool_ty);
        self.assign(
            Place::local(closed),
            intrinsic(IntrinsicOp::ChanClose, operands, Vec::new()),
        );
        self.require_true(id, closed, "close on closed channel")?;
        Ok(Rvalue::Use(
            self.const_operand(self.primitives.unit, ConstValue::Unit),
        ))
    }

    pub(super) fn emit_chan_send(
        &mut self,
        id: ExprId,
        arguments: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let args = expr_range(self.owner, &arguments);
        let (Some(channel), Some(value)) = (args.first().copied(), args.get(1).copied()) else {
            return Err(self.error("chan.send 需要通道与值", &self.source_of(id).location));
        };
        let Some(channel) = self.emit_expr(channel)? else {
            return Ok(None);
        };
        let Some(payload) = self.emit_expr(value)? else {
            return Ok(None);
        };
        let cancelled = self.panic_block(id, "send on closed channel")?;
        let resume = self.fresh(false);
        let safepoint = self.safepoint(SafepointKind::Suspend, id);
        let sent = self.pass_arg(value, payload);
        self.terminate(Terminator::Suspend {
            reason: SuspendReason::ChanSend {
                channel: copy_of(channel),
                value: sent,
            },
            destination: None,
            resume,
            cancelled: Some(cancelled),
            safepoint,
        });
        self.switch_to(resume);
        let dest = self.temp(self.expr_ty(id));
        self.assign_unit(dest);
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_chan_recv(
        &mut self,
        id: ExprId,
        arguments: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let Some(channel) = expr_range(self.owner, &arguments).into_iter().next() else {
            return Err(self.error("chan.recv 需要通道", &self.source_of(id).location));
        };
        let Some(channel) = self.emit_expr(channel)? else {
            return Ok(None);
        };
        let dest = self.temp(self.expr_ty(id));
        let resume = self.fresh(false);
        let safepoint = self.safepoint(SafepointKind::Suspend, id);
        self.terminate(Terminator::Suspend {
            reason: SuspendReason::ChanRecv {
                channel: copy_of(channel),
            },
            destination: Some(Place::local(dest)),
            resume,
            cancelled: None,
            safepoint,
        });
        self.switch_to(resume);
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_join_wait(
        &mut self,
        id: ExprId,
        arguments: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let Some(join) = expr_range(self.owner, &arguments).into_iter().next() else {
            return Err(self.error("join.wait 需要句柄", &self.source_of(id).location));
        };
        let Some(join) = self.emit_expr(join)? else {
            return Ok(None);
        };
        let dest = self.temp(self.expr_ty(id));
        let resume = self.fresh(false);
        let safepoint = self.safepoint(SafepointKind::Suspend, id);
        self.terminate(Terminator::Suspend {
            reason: SuspendReason::JoinWait {
                join: copy_of(join),
            },
            destination: Some(Place::local(dest)),
            resume,
            cancelled: None,
            safepoint,
        });
        self.switch_to(resume);
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_chan_try(
        &mut self,
        id: ExprId,
        operation: hir::Builtin,
        arguments: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let try_send = matches!(operation, hir::Builtin::ChanTrySend);
        let args = expr_range(self.owner, &arguments);
        let Some(channel) = args.first().copied() else {
            return Err(self.error(
                if try_send {
                    "chan.try_send 需要通道与值"
                } else {
                    "chan.try_recv 需要通道"
                },
                &self.source_of(id).location,
            ));
        };
        if try_send && args.get(1).is_none() {
            return Err(self.error("chan.try_send 需要通道与值", &self.source_of(id).location));
        }
        let Some(channel) = self.emit_expr(channel)? else {
            return Ok(None);
        };
        let mut operands = vec![copy_of(channel)];
        if try_send {
            let Some(value) = args.get(1).copied() else {
                return Err(self.error("chan.try_send 需要通道与值", &self.source_of(id).location));
            };
            let Some(payload) = self.emit_expr(value)? else {
                return Ok(None);
            };
            operands.push(self.pass_arg(value, payload));
        }
        let dest = self.temp(self.expr_ty(id));
        let op = if try_send {
            IntrinsicOp::ChanTrySend
        } else {
            IntrinsicOp::ChanTryRecv
        };
        self.assign(
            Place::local(dest),
            Rvalue::Intrinsic {
                op,
                operands,
                types: Vec::new(),
            },
        );
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_yield(&mut self) -> Result<(), Diagnostic> {
        let resume = self.fresh(false);
        let location = self.blocks[self.current.index()].source.location;
        let safepoint = self.push_safepoint(SafepointKind::Suspend, location);
        self.terminate(Terminator::Suspend {
            reason: SuspendReason::Yield,
            destination: None,
            resume,
            cancelled: None,
            safepoint,
        });
        self.switch_to(resume);
        Ok(())
    }

    pub(super) fn emit_select(
        &mut self,
        id: ExprId,
        arms: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let dest = self.temp(self.expr_ty(id));
        let index = self.temp(self.int_ty());
        let mut cases = Vec::new();
        let mut has_send = false;
        let mut default = None;
        let mut ready_arms = Vec::new();
        for (arm_index, arm) in self.owner.select_arms[arms.start as usize..arms.end as usize]
            .iter()
            .enumerate()
        {
            match arm {
                hir::SelectArm::Default { body } => default = Some(*body),
                hir::SelectArm::Send {
                    channel,
                    value,
                    body,
                } => {
                    has_send = true;
                    let Some(channel) = self.emit_expr(*channel)? else {
                        return Ok(None);
                    };
                    let Some(payload) = self.emit_expr(*value)? else {
                        return Ok(None);
                    };
                    let sent = self.pass_arg(*value, payload);
                    cases.push(SelectCase {
                        operation: SelectOperation::Send {
                            channel: copy_of(channel),
                            value: sent,
                        },
                        destination: None,
                        arm: arms.start + arm_index as u32,
                    });
                    ready_arms.push(ReadyArm {
                        body: *body,
                        binding: None,
                    });
                }
                hir::SelectArm::Recv {
                    channel,
                    pattern,
                    body,
                } => {
                    let Some(channel) = self.emit_expr(*channel)? else {
                        return Ok(None);
                    };
                    let slot = self.temp(self.owner.patterns[pattern.index()].ty);
                    cases.push(SelectCase {
                        operation: SelectOperation::Recv {
                            channel: copy_of(channel),
                        },
                        destination: Some(Place::local(slot)),
                        arm: arms.start + arm_index as u32,
                    });
                    ready_arms.push(ReadyArm {
                        body: *body,
                        binding: Some((Place::local(slot), *pattern)),
                    });
                }
                hir::SelectArm::Wait {
                    join,
                    pattern,
                    body,
                } => {
                    let Some(join) = self.emit_expr(*join)? else {
                        return Ok(None);
                    };
                    let slot = self.temp(self.owner.patterns[pattern.index()].ty);
                    cases.push(SelectCase {
                        operation: SelectOperation::Wait {
                            join: copy_of(join),
                        },
                        destination: Some(Place::local(slot)),
                        arm: arms.start + arm_index as u32,
                    });
                    ready_arms.push(ReadyArm {
                        body: *body,
                        binding: Some((Place::local(slot), *pattern)),
                    });
                }
            }
        }
        // 操作数自身可以包含 select；本次 case 必须在它们完成后连续追加。
        let start = self.select_cases.len() as u32;
        self.select_cases.extend(cases);
        let ready = self.fresh(false);
        let join = self.fresh(false);
        let suspend = default.is_none().then(|| self.fresh(false));
        let cancelled = has_send
            .then(|| self.panic_block(id, "send on closed channel"))
            .transpose()?;
        let safepoint = self.safepoint(SafepointKind::Select, id);
        self.terminate(Terminator::SelectCommit {
            cases: start..self.select_cases.len() as u32,
            index,
            ready,
            suspend,
            cancelled,
            safepoint,
        });
        if let Some(suspend) = suspend {
            self.switch_to(suspend);
            self.goto(ready);
        }
        self.switch_to(ready);
        self.emit_select_ready(dest, index, &ready_arms, default, join)?;
        self.switch_to(join);
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    fn emit_select_ready(
        &mut self,
        dest: LocalId,
        index: LocalId,
        ready_arms: &[ReadyArm],
        default: Option<ExprId>,
        join: BlockId,
    ) -> Result<(), Diagnostic> {
        let mut targets = Vec::new();
        let otherwise = self.fresh(false);
        for (arm_index, arm) in ready_arms.iter().enumerate() {
            let block = self.fresh(false);
            targets.push((arm_index as u128, block));
            let saved = self.current;
            self.current = block;
            if let Some((place, pattern)) = arm.binding {
                self.start_pattern_storage(pattern);
                self.bind_pattern(place, pattern)?;
            }
            if let Some(value) = self.emit_expr(arm.body)? {
                self.copy_value(
                    Place::local(dest),
                    Place::local(value),
                    self.locals[dest.index()].ty,
                );
                self.goto(join);
            }
            self.current = saved;
        }
        self.terminate(Terminator::SwitchInt {
            value: copy_of(index),
            targets,
            otherwise,
        });
        self.switch_to(otherwise);
        if let Some(body) = default {
            if let Some(value) = self.emit_expr(body)? {
                self.copy_value(
                    Place::local(dest),
                    Place::local(value),
                    self.locals[dest.index()].ty,
                );
            }
            self.goto(join);
        } else {
            // 没有 default 时 otherwise 不可达，不能向结果槽写零分量值。
            self.terminate(Terminator::Unreachable);
        }
        Ok(())
    }

    fn safepoint(&mut self, kind: SafepointKind, id: ExprId) -> SafepointId {
        self.push_safepoint(kind, self.source_of(id).location)
    }

    fn push_safepoint(&mut self, kind: SafepointKind, location: hir::Location) -> SafepointId {
        let id = SafepointId(self.safepoints.len() as u32);
        self.safepoints.push(Safepoint { kind, location });
        id
    }
}
