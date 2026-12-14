//! 赋值先定位，后求右侧；Vec 内部的值投影需要把修改提交回逻辑槽。
use super::*;
use crate::ast::AssignOp;

#[derive(Clone, Copy)]
struct VecElement {
    at: ExprId,
    base: ExprId,
    index: ExprId,
    read: u32,
    write: u32,
    indexed_field: bool,
}

impl Builder<'_> {
    pub(super) fn emit_assign(
        &mut self,
        place: ExprId,
        value: ExprId,
        operation: AssignOp,
        dispatch: Option<u32>,
        first_write: bool,
    ) -> Result<(), Diagnostic> {
        if let hir::ExprKind::Index {
            write: Some(write),
            base,
            index,
            read,
        } = self.owner.expressions[place.index()].kind
        {
            let receiver = self.index_receiver(base)?;
            let Some(key) = self.emit_expr(index)? else {
                return Ok(());
            };
            let key = self.saved_value(Place::local(key));
            let arguments = [(receiver, base), (key, index)];
            let src = if operation == AssignOp::Assign {
                self.emit_expr(value)?
            } else if let Some(read) = read {
                let current = self.assignment_call(place, read, &arguments)?;
                self.updated_index(place, current, value, operation, dispatch)?
            } else {
                None
            };
            if let Some(src) = src {
                self.assignment_call(place, write, &[arguments[0], arguments[1], (src, value)])?;
            }
            return Ok(());
        }
        self.assign_slot(place, value, operation, dispatch, first_write)
    }

    fn assignment_call(
        &mut self,
        at: ExprId,
        dispatch: u32,
        arguments: &[(LocalId, ExprId)],
    ) -> Result<LocalId, Diagnostic> {
        let parameters = self.dispatch_parameters(dispatch);
        let mut args = Vec::with_capacity(arguments.len());
        for (position, &(local, expression)) in arguments.iter().enumerate() {
            args.push(match parameters.get(position).copied() {
                Some(parameter) => self.dispatch_argument(parameter, local, Some(expression)),
                None => copy_of(local),
            });
        }
        self.call_dispatch(at, dispatch, args)
    }

    fn updated_index(
        &mut self,
        place: ExprId,
        mut current: LocalId,
        value: ExprId,
        operation: AssignOp,
        dispatch: Option<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let Some(src) = self.emit_expr(value)? else {
            return Ok(None);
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
        Ok(Some(current))
    }

    fn assign_slot(
        &mut self,
        place: ExprId,
        value: ExprId,
        operation: AssignOp,
        dispatch: Option<u32>,
        first_write: bool,
    ) -> Result<(), Diagnostic> {
        let mut dest = self.stable_place(place, false)?;
        let element = self.projected_vec_element(place);
        if let Some(slot) = element
            && slot.indexed_field
            && operation != AssignOp::Assign
        {
            // 后续的数组下标也可能替换整个元素。定位完成时才读取复合赋值的旧字段。
            dest.local = self.read_vec_element(slot)?;
            self.set_place(place, dest);
        }
        let current = (operation != AssignOp::Assign
            && dispatch.is_none_or(|id| self.builtin_binary(id).is_some()))
        .then(|| self.saved_value(dest));
        let Some(src) = self.emit_expr(value)? else {
            return Ok(());
        };
        if let Some(current) = current {
            self.emit_assignment_checks(place, operation)?;
            let result = compound_assign(operation, copy_of(current), copy_of(src));
            self.assign(dest, result);
        } else if let Some(dispatch) = dispatch {
            self.assignment_call(place, dispatch, &[(dest.local, place), (src, value)])?;
        } else if first_write {
            self.initialize_value(dest, Place::local(src), self.place_ty(dest));
        } else {
            self.copy_value(dest, Place::local(src), self.place_ty(dest));
        }
        if let Some(slot) = element {
            self.commit_vec_field(slot, dest)?;
        }
        Ok(())
    }

    /// 只沿内联字段和定长数组寻找检查器为本次写入同时选定的 Vec 读写派发。
    fn projected_vec_element(&self, mut at: ExprId) -> Option<VecElement> {
        let mut indexed_field = false;
        loop {
            match self.owner.expressions[at.index()].kind {
                hir::ExprKind::Index {
                    base,
                    index,
                    read: Some(read),
                    write: Some(write),
                } => {
                    return Some(VecElement {
                        at,
                        base,
                        index,
                        read,
                        write,
                        indexed_field,
                    });
                }
                hir::ExprKind::Field { base, .. } => at = base,
                hir::ExprKind::Index {
                    base,
                    read: None,
                    write: None,
                    ..
                } => {
                    indexed_field = true;
                    at = base;
                }
                _ => return None,
            }
        }
    }

    fn read_vec_element(&mut self, slot: VecElement) -> Result<LocalId, Diagnostic> {
        let base = self.require_value(slot.base)?;
        let index = self.require_value(slot.index)?;
        self.assignment_call(
            slot.at,
            slot.read,
            &[(base, slot.base), (index, slot.index)],
        )
    }

    fn commit_vec_field(&mut self, slot: VecElement, field: Place) -> Result<(), Diagnostic> {
        // 右侧或操作符可以经别名改写兄弟字段，只覆盖本次指定的投影。
        let local = self.read_vec_element(slot)?;
        let target = Place { local, ..field };
        self.copy_value(target, field, self.place_ty(field));
        let base = self.require_value(slot.base)?;
        let index = self.require_value(slot.index)?;
        self.assignment_call(
            slot.at,
            slot.write,
            &[(base, slot.base), (index, slot.index), (local, slot.at)],
        )?;
        Ok(())
    }
}

fn compound_assign(operation: AssignOp, left: Operand, right: Operand) -> Rvalue {
    let op = match operation {
        AssignOp::Add => BinaryOp::Add,
        AssignOp::Sub => BinaryOp::Sub,
        AssignOp::Mul => BinaryOp::Mul,
        AssignOp::Div => BinaryOp::Div,
        AssignOp::Rem => BinaryOp::Rem,
        AssignOp::BitAnd => BinaryOp::BitAnd,
        AssignOp::BitOr => BinaryOp::BitOr,
        AssignOp::BitXor => BinaryOp::BitXor,
        AssignOp::Shl => BinaryOp::Shl,
        AssignOp::Shr => BinaryOp::Shr,
        AssignOp::Assign => {
            return Rvalue::Use(right);
        }
    };
    Rvalue::BinaryOp { op, left, right }
}
