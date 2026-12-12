use super::*;

impl Builder<'_> {
    pub(super) fn emit_check_ops(&mut self, id: ExprId) -> Result<(), Diagnostic> {
        self.emit_filtered_checks(id, |_| true)
    }

    /// 下标定位与复合赋值的检查可能共享左侧表达式，但右操作数尚未求值。
    pub(super) fn emit_index_checks(&mut self, id: ExprId) -> Result<(), Diagnostic> {
        self.emit_filtered_checks(id, |kind| !assignment_check(kind))
    }

    pub(super) fn emit_assignment_checks(
        &mut self,
        id: ExprId,
        op: crate::ast::AssignOp,
    ) -> Result<(), Diagnostic> {
        use crate::ast::AssignOp;
        if matches!(
            op,
            AssignOp::Div | AssignOp::Rem | AssignOp::Shl | AssignOp::Shr
        ) {
            self.emit_filtered_checks(id, assignment_check)?;
        }
        Ok(())
    }

    fn emit_filtered_checks(
        &mut self,
        id: ExprId,
        include: impl Fn(&hir::CheckKind) -> bool,
    ) -> Result<(), Diagnostic> {
        let checks: Vec<(u32, hir::CheckKind)> = self
            .owner
            .checks
            .iter()
            .enumerate()
            .filter(|(_, check)| check.expression == id && include(&check.kind))
            .map(|(index, check)| (index as u32, check.kind.clone()))
            .collect();
        for (index, kind) in checks {
            self.emit_one_check(id, index, kind)?;
            if self.terminated() {
                return Ok(());
            }
        }
        Ok(())
    }

    fn emit_one_check(
        &mut self,
        id: ExprId,
        index: u32,
        kind: hir::CheckKind,
    ) -> Result<(), Diagnostic> {
        let operands = check_operands(self, id, &kind)?;
        let flag = self.temp(self.primitives.bool_ty);
        self.assign(
            Place::local(flag),
            Rvalue::CheckedOp {
                check: index,
                kind: check_kind(&kind),
                operands,
            },
        );
        self.require_true(id, flag, "runtime check failed")
    }

    pub(super) fn require_true(
        &mut self,
        id: ExprId,
        flag: LocalId,
        message: &str,
    ) -> Result<(), Diagnostic> {
        let ok = self.fresh(false);
        let fail = self.panic_block(id, message)?;
        self.terminate(Terminator::SwitchInt {
            value: copy_of(flag),
            targets: vec![(1, ok)],
            otherwise: fail,
        });
        self.switch_to(ok);
        Ok(())
    }

    pub(super) fn panic_block(&mut self, id: ExprId, message: &str) -> Result<BlockId, Diagnostic> {
        let saved = self.current;
        let block = self.fresh(true);
        self.switch_to(block);
        let payload = self.panic_string(message);
        self.terminate_panic(id, payload)?;
        self.switch_to(saved);
        Ok(block)
    }

    pub(super) fn terminate_panic(
        &mut self,
        id: ExprId,
        payload: Operand,
    ) -> Result<(), Diagnostic> {
        let unwind = self.intern_plan(self.current_unwind(id), CleanupChain::Unwind)?;
        let location = self.owner.expressions[id.index()].location;
        self.terminate(Terminator::Panic {
            payload,
            location,
            unwind,
        });
        Ok(())
    }
}

fn assignment_check(kind: &hir::CheckKind) -> bool {
    matches!(
        kind,
        hir::CheckKind::Division { .. } | hir::CheckKind::Shift { .. }
    )
}

fn check_operands(
    builder: &mut Builder<'_>,
    id: ExprId,
    kind: &hir::CheckKind,
) -> Result<Vec<Operand>, Diagnostic> {
    match kind {
        hir::CheckKind::Division { divisor, .. } => {
            let local = builder.require_value(*divisor)?;
            Ok(vec![copy_of(local)])
        }
        hir::CheckKind::Shift { amount, .. } => {
            let local = builder.require_value(*amount)?;
            Ok(vec![copy_of(local)])
        }
        hir::CheckKind::Bounds { .. } | hir::CheckKind::Utf8Boundary => {
            match &builder.owner.expressions[id.index()].kind {
                hir::ExprKind::Index { base, index, .. } => {
                    let base = builder.emit_place(*base)?;
                    let index = builder.require_value(*index)?;
                    Ok(vec![Operand::Copy(base), copy_of(index)])
                }
                hir::ExprKind::Slice { base, start, end } => {
                    let base = builder.emit_place(*base)?;
                    let start = start
                        .map(|start| builder.require_value(start))
                        .transpose()?
                        .map(copy_of)
                        .unwrap_or_else(|| {
                            builder.const_operand(builder.int_ty(), ConstValue::Integer(0))
                        });
                    let end = end
                        .map(|end| builder.require_value(end))
                        .transpose()?
                        .map(copy_of)
                        .unwrap_or_else(|| {
                            let length = builder.temp(builder.int_ty());
                            builder.assign(Place::local(length), Rvalue::Len(base));
                            copy_of(length)
                        });
                    Ok(vec![Operand::Copy(base), start, end])
                }
                _ => Ok(Vec::new()),
            }
        }
        hir::CheckKind::FloatToInt { value, .. } | hir::CheckKind::UnicodeScalar { value } => {
            let local = builder.require_value(*value)?;
            Ok(vec![copy_of(local)])
        }
    }
}

fn check_kind(kind: &hir::CheckKind) -> CheckOpKind {
    match kind {
        hir::CheckKind::Division { ty, .. } => CheckOpKind::Division { ty: *ty },
        hir::CheckKind::Shift { ty, .. } => CheckOpKind::Shift { ty: *ty },
        hir::CheckKind::Bounds { slice } => CheckOpKind::Bounds { slice: *slice },
        hir::CheckKind::Utf8Boundary => CheckOpKind::Utf8Boundary,
        hir::CheckKind::FloatToInt { signed, bits, .. } => CheckOpKind::FloatToInt {
            signed: *signed,
            bits: *bits,
        },
        hir::CheckKind::UnicodeScalar { .. } => CheckOpKind::UnicodeScalar,
    }
}
