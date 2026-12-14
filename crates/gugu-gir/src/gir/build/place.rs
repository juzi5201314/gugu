use super::*;

impl Builder<'_> {
    /// 方法接收者的自动解引用：逐层投影 `Deref` 并物化值。
    pub(super) fn dereference(&mut self, mut local: LocalId, count: u32) -> LocalId {
        for _ in 0..count {
            let place = self.project(Place::local(local), Projection::Deref);
            let ty = self.place_ty(place);
            let dest = self.temp(ty);
            self.copy_value(Place::local(dest), place, ty);
            local = dest;
        }
        local
    }

    pub(super) fn emit_place(&mut self, id: ExprId) -> Result<Place, Diagnostic> {
        let _ = self.emit_expr_inner(id, false)?;
        if let Some(place) = self.expression_places[id.index()] {
            return Ok(place);
        }
        let local = self.require_value(id)?;
        Ok(Place::local(local))
    }

    /// 后续表达式可能改写用户槽。保存已经求出的值，而不是等到使用时再读取原槽。
    pub(super) fn saved_value(&mut self, place: Place) -> LocalId {
        if place.is_local() && self.locals[place.local.index()].kind == LocalKind::Temporary {
            return place.local;
        }
        let ty = self.place_ty(place);
        let saved = self.temp(ty);
        self.copy_value(Place::local(saved), place, ty);
        saved
    }

    /// 固定写入目标或下标接收者；内联数组和结构体仍必须投影到原槽。
    pub(super) fn stable_place(&mut self, id: ExprId, receiver: bool) -> Result<Place, Diagnostic> {
        let mut place = self.emit_place(id)?;
        let handle = receiver
            && match self.module.types[self.place_ty(place).index()] {
                hir::Type::Ref(_) | hir::Type::Ptr(_) | hir::Type::Slice(_) | hir::Type::String => {
                    true
                }
                hir::Type::Named { definition, .. } => {
                    super::super::passing::lang_item(self.module, definition)
                        .is_some_and(|class| class.is_pure_identity())
                }
                _ => false,
            };
        if handle {
            place = Place::local(self.saved_value(place));
        } else if let Some(at) = place
            .range()
            .rev()
            .find(|&i| matches!(self.projections[i], Projection::Deref))
        {
            // 显式 *p 和字段自动解引用都只需保存最后一个指针，复用其后的投影。
            let pointer = Place {
                local: place.local,
                projections: (place.projections.0, at as u32),
            };
            place.local = self.saved_value(pointer);
            place.projections.0 = at as u32;
        } else {
            return Ok(place);
        }
        // 边界检查与派发实参也必须观察同一个接收者。
        self.set_place(id, place);
        Ok(place)
    }

    pub(super) fn emit_field(
        &mut self,
        id: ExprId,
        base: ExprId,
        index: u32,
    ) -> Result<(), Diagnostic> {
        let place = self.emit_place(base)?;
        let field_ty = self.expr_ty(id);
        let projected = self.project(
            place,
            Projection::Field {
                index,
                field_ty,
                access: Access::Normal,
            },
        );
        self.set_place(id, projected);
        Ok(())
    }

    pub(super) fn emit_index(
        &mut self,
        id: ExprId,
        base: ExprId,
        index: ExprId,
        read: Option<u32>,
        as_place: bool,
    ) -> Result<(), Diagnostic> {
        if let Some(dispatch) = read {
            let base_local = self.index_receiver(base)?;
            let Some(index_local) = self.emit_expr(index)? else {
                return Ok(());
            };
            self.emit_index_checks(id)?;
            let index_local = if as_place
                && matches!(
                    self.owner.expressions[id.index()].kind,
                    hir::ExprKind::Index { write: Some(_), .. }
                ) {
                // Vec 元素的子槽稍后还会写回，后续下标或右侧不能把它改指另一项。
                let saved = self.saved_value(Place::local(index_local));
                self.set_value(index, saved);
                saved
            } else {
                index_local
            };
            let parameters = self.dispatch_parameters(dispatch);
            let mut args = Vec::with_capacity(2);
            for (position, (local, expression)) in [(base_local, base), (index_local, index)]
                .into_iter()
                .enumerate()
            {
                args.push(match parameters.get(position).copied() {
                    Some(parameter) => self.dispatch_argument(parameter, local, Some(expression)),
                    None => copy_of(local),
                });
            }
            let dest = self.call_dispatch(id, dispatch, args)?;
            self.set_value(id, dest);
            return Ok(());
        }
        let place = self.stable_place(base, true)?;
        let Some(index) = self.emit_expr(index)? else {
            return Ok(());
        };
        self.emit_index_checks(id)?;
        let index = if as_place {
            self.saved_value(Place::local(index))
        } else {
            index
        };
        let projected = self.project(place, Projection::Index(index));
        self.set_place(id, projected);
        Ok(())
    }

    pub(super) fn index_receiver(&mut self, base: ExprId) -> Result<LocalId, Diagnostic> {
        Ok(self.stable_place(base, true)?.local)
    }

    /// 终点表达式可能改写起点绑定；边界检查和实际切片共用求值时的起点。
    pub(super) fn range_start(&mut self, id: ExprId) -> Result<Option<LocalId>, Diagnostic> {
        let Some(local) = self.emit_expr(id)? else {
            return Ok(None);
        };
        let saved = self.saved_value(Place::local(local));
        self.set_value(id, saved);
        Ok(Some(saved))
    }

    pub(super) fn emit_slice(
        &mut self,
        id: ExprId,
        base: ExprId,
        start: Option<ExprId>,
        end: Option<ExprId>,
    ) -> Result<(), Diagnostic> {
        let place = self.stable_place(base, true)?;
        let start = match start {
            Some(start) if end.is_some() => self.range_start(start)?,
            Some(start) => self.emit_expr(start)?,
            None => {
                let local = self.temp(self.int_ty());
                let operand = self.const_operand(self.int_ty(), ConstValue::Integer(0));
                self.assign(Place::local(local), Rvalue::Use(operand));
                Some(local)
            }
        };
        let end = match end {
            Some(end) => self.emit_expr(end)?,
            None => {
                let local = self.temp(self.int_ty());
                self.assign(Place::local(local), Rvalue::Len(place));
                Some(local)
            }
        };
        let (Some(start), Some(end)) = (start, end) else {
            return Ok(());
        };
        self.emit_check_ops(id)?;
        let dest = self.temp(self.expr_ty(id));
        let slice = matches!(
            self.module.types.get(self.expr_ty(base).index()),
            Some(hir::Type::Slice(_) | hir::Type::Ref(_))
        );
        self.assign(
            Place::local(dest),
            Rvalue::Intrinsic {
                op: IntrinsicOp::Subslice { slice },
                operands: vec![Operand::Copy(place), copy_of(start), copy_of(end)],
                types: vec![self.expr_ty(id)],
            },
        );
        self.set_value(id, dest);
        Ok(())
    }
}
