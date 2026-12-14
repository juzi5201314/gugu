use super::*;
use crate::ast::{BinOp, UnOp};

impl Builder<'_> {
    pub(super) fn emit_expr(&mut self, id: ExprId) -> Result<Option<LocalId>, Diagnostic> {
        self.emit_expr_inner(id, true)
    }

    /// place消费者不物化中间聚合；字段投影与借用必须保留原槽身份。
    pub(super) fn emit_expr_inner(
        &mut self,
        id: ExprId,
        materialize: bool,
    ) -> Result<Option<LocalId>, Diagnostic> {
        self.lower_expr(id, materialize).map_err(|error| {
            error.with_span(
                self.owner.expressions[id.index()]
                    .location
                    .span(self.sources),
            )
        })
    }

    fn lower_expr(&mut self, id: ExprId, materialize: bool) -> Result<Option<LocalId>, Diagnostic> {
        if self.terminated() {
            return Ok(None);
        }
        if let Some(local) = self.expression_locals[id.index()] {
            return Ok(Some(local));
        }
        if self.expression_places[id.index()].is_some() {
            return if materialize {
                self.value_of(id)
            } else {
                Ok(None)
            };
        }
        let kind = self.owner.expressions[id.index()].kind.clone();
        match kind {
            hir::ExprKind::Resolved(res) => self.emit_resolved(id, res)?,
            hir::ExprKind::Literal(literal) => self.emit_literal(id, literal)?,
            hir::ExprKind::Tuple(range) => self.emit_aggregate(id, AggregateKind::Tuple, range)?,
            hir::ExprKind::Array(range) => {
                self.emit_aggregate(id, AggregateKind::Array(self.expr_ty(id)), range)?;
            }
            hir::ExprKind::Repeat { value, count } => self.emit_repeat(id, value, count)?,
            hir::ExprKind::Construct { variant, fields } => {
                self.emit_construct(id, variant, fields)?
            }
            hir::ExprKind::Block {
                statements,
                tail,
                end_plan,
            } => {
                let result = self.emit_block(id, statements, tail, end_plan, !materialize)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::If {
                condition,
                then_value,
                else_value,
            } => {
                let result = self.emit_if(id, condition, then_value, else_value)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Match { value, arms } => {
                let result = self.emit_match(id, value, arms)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Loop { body } => {
                let result = self.emit_loop(id, None, body)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::While { condition, body } => {
                let result = self.emit_loop(id, Some(condition), body)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::For {
                pattern,
                value,
                body,
                into_iter,
                next,
                ..
            } => {
                let result = self.emit_for(id, pattern, value, body, into_iter, next)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Try { body, from_value } => {
                let result = self.emit_try(id, body, from_value)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::TryExit {
                value,
                branch,
                from_error,
                target,
                plan,
                ..
            } => {
                let result = self.emit_try_exit(id, value, branch, from_error, target, plan)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Select { arms } => {
                let result = self.emit_select(id, arms)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Closure {
                definition,
                captures,
            } => self.emit_closure(id, definition, false, &captures)?,
            hir::ExprKind::Spawn { definition } => self.emit_closure(id, definition, true, &[])?,
            hir::ExprKind::Call {
                target,
                receiver,
                arguments,
            } => {
                let result = self.emit_call_expr(id, target, receiver, arguments, false)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::SpawnCall {
                target,
                receiver,
                arguments,
            } => {
                let result = self.emit_call_expr(id, target, receiver, arguments, true)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Intrinsic {
                operation,
                arguments,
                types,
                field,
            } => {
                let result = self.emit_intrinsic(id, operation, arguments, types, field)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Field { base, index } => self.emit_field(id, base, index)?,
            hir::ExprKind::Index {
                base, index, read, ..
            } => self.emit_index(id, base, index, read, !materialize)?,
            hir::ExprKind::Slice { base, start, end } => self.emit_slice(id, base, start, end)?,
            hir::ExprKind::Unary { operation, value } => self.emit_unary(id, operation, value)?,
            hir::ExprKind::Binary {
                operation,
                left,
                right,
                dispatch,
            } => {
                let result = self.emit_binary(id, operation, left, right, dispatch)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Range { start, end } => self.emit_range(id, start, end)?,
            hir::ExprKind::Comptime { value } => {
                let result = self.emit_expr(value)?;
                if let Some(local) = result {
                    self.set_value(id, local);
                }
                return self.finish_expr(id, result);
            }
            hir::ExprKind::Assembly(index) => self.emit_asm(id, index)?,
            hir::ExprKind::Exit {
                target,
                value,
                plan,
                ..
            } => {
                let result = self.emit_exit(id, target, value, plan)?;
                return self.finish_expr(id, result);
            }
            hir::ExprKind::String { parts } => self.emit_string(id, parts)?,
            hir::ExprKind::LetCondition { .. } => {
                unreachable!("let 条件经 emit_condition_operand 直接分支降级")
            }
        }
        self.apply_adjustments(id)?;
        if materialize {
            self.value_of(id)
        } else {
            Ok(self.expression_locals[id.index()])
        }
    }

    /// 早期返回的表达式臂统一收尾：应用类型调整并物化值。
    fn finish_expr(
        &mut self,
        id: ExprId,
        result: Option<LocalId>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        self.apply_adjustments(id)?;
        match result {
            Some(_) => self.value_of(id),
            None => Ok(None),
        }
    }

    fn emit_resolved(&mut self, id: ExprId, res: hir::Res) -> Result<(), Diagnostic> {
        match res {
            hir::Res::Local(local) => {
                // 局部 static 的绑定槽是存储别名：读点直接落到静态存储，避免读到地址。
                match self.static_bindings.get(&local.index()).copied() {
                    Some(definition) => {
                        let place = self.static_place(id, definition)?;
                        self.set_place(id, place);
                    }
                    None => {
                        let place = Place::local(self.hir_to_gir[local.index()]);
                        let place = if self.module.local_static(self.owner, local).is_some() {
                            self.project(place, Projection::Deref)
                        } else {
                            place
                        };
                        self.set_place(id, place);
                    }
                }
            }
            hir::Res::Def(definition) => self.emit_definition(id, definition)?,
            hir::Res::ConstParameter(ty) => {
                let local = self.temp(self.expr_ty(id));
                let constant = self.intern_const(self.expr_ty(id), ConstValue::Parameter(ty));
                self.assign(
                    Place::local(local),
                    Rvalue::Use(Operand::Constant(constant)),
                );
                self.set_value(id, local);
            }
            hir::Res::Primitive(ty) => {
                let local = self.intrinsic_temp(
                    IntrinsicOp::TypeId,
                    Vec::new(),
                    vec![ty],
                    self.expr_ty(id),
                );
                self.set_value(id, local);
            }
            hir::Res::Builtin(builtin) => self.emit_builtin_value(id, builtin)?,
            hir::Res::Associated {
                definition,
                self_ty,
                interface,
            } => {
                let interface = interface.ok_or_else(|| {
                    self.error("关联常量缺少 trait 约束", &self.source_of(id).location)
                })?;
                let local = self.temp(self.expr_ty(id));
                let constant = self.intern_const(
                    self.expr_ty(id),
                    ConstValue::Associated {
                        definition,
                        self_ty,
                        interface,
                    },
                );
                self.assign(
                    Place::local(local),
                    Rvalue::Use(Operand::Constant(constant)),
                );
                self.set_value(id, local);
            }
        }
        Ok(())
    }

    fn emit_definition(&mut self, id: ExprId, definition: hir::DefId) -> Result<(), Diagnostic> {
        let kind = self.module.definitions[definition.index()].kind;
        if matches!(
            kind,
            hir::DefinitionKind::Static | hir::DefinitionKind::LocalStatic
        ) {
            let place = self.static_place(id, definition)?;
            self.set_place(id, place);
            return Ok(());
        }
        if matches!(
            kind,
            hir::DefinitionKind::Function
                | hir::DefinitionKind::Closure
                | hir::DefinitionKind::Async
        ) {
            let local = self.temp(self.expr_ty(id));
            self.assign(
                Place::local(local),
                Rvalue::FunctionValue(MonoCandidate {
                    definition,
                    signature: self.expr_ty(id),
                }),
            );
            self.set_value(id, local);
            return Ok(());
        }
        let local = self.temp(self.expr_ty(id));
        let constant = self.intern_const(self.expr_ty(id), ConstValue::Definition(definition));
        self.assign(
            Place::local(local),
            Rvalue::Use(Operand::Constant(constant)),
        );
        self.set_value(id, local);
        Ok(())
    }

    pub(super) fn emit_builtin_value(
        &mut self,
        id: ExprId,
        builtin: hir::Builtin,
    ) -> Result<(), Diagnostic> {
        match builtin {
            hir::Builtin::None => {
                let local = self.temp(self.expr_ty(id));
                self.assign(
                    Place::local(local),
                    Rvalue::Aggregate {
                        kind: AggregateKind::Adt {
                            ty: self.expr_ty(id),
                            variant: 0,
                        },
                        operands: Vec::new(),
                    },
                );
                self.set_value(id, local);
            }
            _ => {
                let local = self.temp(self.expr_ty(id));
                self.assign_unit(local);
                self.set_value(id, local);
            }
        }
        Ok(())
    }

    fn emit_literal(&mut self, id: ExprId, literal: hir::Literal) -> Result<(), Diagnostic> {
        let value = match literal {
            hir::Literal::Integer(value) => ConstValue::Integer(value),
            hir::Literal::Float(value) => ConstValue::Float(value),
            hir::Literal::Bool(value) => ConstValue::Bool(value),
            hir::Literal::Char(value) => ConstValue::Char(value),
            hir::Literal::String(value) => ConstValue::String(value),
            hir::Literal::Bytes(value) => ConstValue::Bytes(value),
            hir::Literal::CString(value) => ConstValue::CString(value),
        };
        let local = self.temp(self.expr_ty(id));
        let operand = self.const_operand(self.expr_ty(id), value);
        self.assign(Place::local(local), Rvalue::Use(operand));
        self.set_value(id, local);
        Ok(())
    }

    fn emit_aggregate(
        &mut self,
        id: ExprId,
        kind: AggregateKind,
        range: Range<u32>,
    ) -> Result<(), Diagnostic> {
        let mut operands = Vec::new();
        for child in expr_range(self.owner, &range) {
            let Some(local) = self.emit_expr(child)? else {
                return Ok(());
            };
            operands.push(self.pass_arg(child, local));
        }
        let local = self.temp(self.expr_ty(id));
        self.assign(Place::local(local), Rvalue::Aggregate { kind, operands });
        self.set_value(id, local);
        Ok(())
    }

    fn emit_repeat(
        &mut self,
        id: ExprId,
        value: ExprId,
        count: hir::ArrayLength,
    ) -> Result<(), Diagnostic> {
        let Some(local) = self.emit_expr(value)? else {
            return Ok(());
        };
        let dest = self.temp(self.expr_ty(id));
        let operand = self.pass_arg(value, local);
        self.assign(Place::local(dest), Rvalue::Repeat { operand, count });
        self.set_value(id, dest);
        Ok(())
    }

    fn emit_construct(
        &mut self,
        id: ExprId,
        variant: u32,
        fields: Range<u32>,
    ) -> Result<(), Diagnostic> {
        let fields = &self.owner.fields[fields.start as usize..fields.end as usize];
        let ty = self.expr_ty(id);
        let union = self.is_union(ty);
        let mut slots = vec![None; fields.len()];
        // 按源码顺序求值并立刻保存，但 Aggregate 按声明序消费操作数。
        for field in fields {
            let Some(local) = self.emit_expr(field.value)? else {
                return Ok(());
            };
            let index = if union { 0 } else { field.field as usize };
            let slot = slots.get_mut(index).ok_or_else(|| {
                self.error("构造字段编号越界", &self.source_of(field.value).location)
            })?;
            *slot = Some(self.pass_arg(field.value, local));
        }
        let operands = slots
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| self.error("构造器缺少字段值", &self.source_of(id).location))?;
        let local = self.temp(ty);
        let kind = if union {
            let field = fields.first().map_or(0, |field| field.field);
            AggregateKind::Union { ty, field }
        } else {
            AggregateKind::Adt { ty, variant }
        };
        self.assign(Place::local(local), Rvalue::Aggregate { kind, operands });
        self.set_value(id, local);
        Ok(())
    }

    fn is_union(&self, ty: TypeId) -> bool {
        matches!(
            self.module.types.get(ty.index()),
            Some(hir::Type::Named { definition, .. })
                if self.module.definitions[definition.index()].kind == hir::DefinitionKind::Union
        )
    }

    fn emit_unary(&mut self, id: ExprId, operation: UnOp, value: ExprId) -> Result<(), Diagnostic> {
        let Some(local) = self.emit_expr(value)? else {
            return Ok(());
        };
        match operation {
            UnOp::Ref => {
                let dest = self.temp(self.expr_ty(id));
                let place = self.expression_places[value.index()].unwrap_or(Place::local(local));
                self.assign(Place::local(dest), Rvalue::Ref(place));
                self.set_value(id, dest);
            }
            UnOp::Deref => {
                let place = self.project(Place::local(local), Projection::Deref);
                self.set_place(id, place);
            }
            UnOp::Neg => self.assign_unary(id, UnaryOp::Neg, local),
            UnOp::Not | UnOp::BitNot => self.assign_unary(id, UnaryOp::Not, local),
        }
        Ok(())
    }

    fn assign_unary(&mut self, id: ExprId, op: UnaryOp, local: LocalId) {
        let dest = self.temp(self.expr_ty(id));
        self.assign(
            Place::local(dest),
            Rvalue::UnaryOp {
                op,
                operand: copy_of(local),
            },
        );
        self.set_value(id, dest);
    }

    fn emit_binary(
        &mut self,
        id: ExprId,
        operation: BinOp,
        left: ExprId,
        right: ExprId,
        dispatch: Option<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        if matches!(operation, BinOp::And | BinOp::Or) {
            return self.emit_short_circuit(id, left, right, operation == BinOp::And);
        }
        let Some(left_local) = self.emit_expr(left)? else {
            return Ok(None);
        };
        let builtin = dispatch.and_then(|d| self.builtin_binary(d));
        let call = dispatch.filter(|_| builtin.is_none());
        let parameters = call.map(|d| self.dispatch_parameters(d));
        let left = if let Some(parameters) = &parameters {
            self.prepared_argument(left, left_local, parameters.first().copied())
        } else if matches!(
            self.owner.expressions[right.index()].kind,
            hir::ExprKind::Literal(_)
        ) {
            copy_of(left_local)
        } else {
            copy_of(self.saved_value(Place::local(left_local)))
        };
        let Some(right_local) = self.emit_expr(right)? else {
            return Ok(None);
        };
        self.emit_check_ops(id)?;
        if let (Some(dispatch), Some(parameters)) = (call, parameters) {
            let right = self.prepared_argument(right, right_local, parameters.get(1).copied());
            return self.emit_dispatch_op(id, operation, dispatch, vec![left, right]);
        }
        let dest = self.temp(self.expr_ty(id));
        let right = copy_of(right_local);
        let rvalue = match builtin {
            Some(op) => Rvalue::BinaryOp { op, left, right },
            None => binary_rvalue(operation, left, right),
        };
        self.assign(Place::local(dest), rvalue);
        self.set_value(id, dest);
        self.value_of(id)
    }

    fn emit_dispatch_op(
        &mut self,
        id: ExprId,
        operation: BinOp,
        dispatch: u32,
        args: Vec<Operand>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let dest = self.call_dispatch(id, dispatch, args)?;
        let member = self.owner.dispatches[dispatch as usize]
            .member_name
            .as_deref();
        let value = match member {
            Some("cmp") => {
                let zero = self.const_operand(self.int_ty(), ConstValue::Integer(0));
                Some(binary_rvalue(operation, copy_of(dest), zero))
            }
            Some("eq") if operation == BinOp::Ne => Some(Rvalue::UnaryOp {
                op: UnaryOp::Not,
                operand: copy_of(dest),
            }),
            _ => None,
        };
        let dest = if let Some(value) = value {
            let result = self.temp(self.expr_ty(id));
            self.assign(Place::local(result), value);
            result
        } else {
            dest
        };
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    fn emit_range(&mut self, id: ExprId, start: ExprId, end: ExprId) -> Result<(), Diagnostic> {
        let Some(start) = self.range_start(start)? else {
            return Ok(());
        };
        let Some(end) = self.emit_expr(end)? else {
            return Ok(());
        };
        let dest = self.temp(self.expr_ty(id));
        self.assign(
            Place::local(dest),
            Rvalue::Aggregate {
                kind: AggregateKind::Range,
                operands: vec![copy_of(start), copy_of(end)],
            },
        );
        self.set_value(id, dest);
        Ok(())
    }

    fn emit_string(&mut self, id: ExprId, parts: Range<u32>) -> Result<(), Diagnostic> {
        let mut text = String::new();
        for part in &self.owner.string_parts[parts.start as usize..parts.end as usize] {
            match part {
                hir::StringPart::Text(part) => text.push_str(part),
                hir::StringPart::Value { .. } => {
                    return Err(self.error(
                        "运行时插值需要 std.fmt.Formatter",
                        &self.source_of(id).location,
                    ));
                }
            }
        }
        self.emit_literal(id, hir::Literal::String(text))?;
        Ok(())
    }

    fn emit_asm(&mut self, id: ExprId, index: u32) -> Result<(), Diagnostic> {
        let mut operands = Vec::new();
        let mut naked = false;
        if let Some(assembly) = self.owner.assembly.get(index as usize) {
            naked = assembly.context == crate::semantics::assembly::AssemblyContext::Naked;
            for operand in &assembly.operands {
                let Some(local) = self.emit_expr(operand.value)? else {
                    return Ok(());
                };
                operands.push(copy_of(local));
            }
        }
        // 裸函数体就是这段汇编：返回值由模板按 ABI 写入返回寄存器。
        let ty = if naked {
            self.result_ty()
        } else {
            self.expr_ty(id)
        };
        let dest = self.temp(ty);
        self.assign(
            Place::local(dest),
            Rvalue::Intrinsic {
                op: IntrinsicOp::Asm(index),
                operands,
                types: Vec::new(),
            },
        );
        self.set_value(id, dest);
        Ok(())
    }

    fn emit_closure(
        &mut self,
        id: ExprId,
        definition: hir::DefId,
        spawn: bool,
        captures: &[hir::LocalId],
    ) -> Result<(), Diagnostic> {
        let dest = self.temp(self.expr_ty(id));
        if spawn {
            self.assign(
                Place::local(dest),
                Rvalue::Intrinsic {
                    op: IntrinsicOp::Spawn(SpawnTarget::Body(definition)),
                    operands: Vec::new(),
                    types: Vec::new(),
                },
            );
            self.flags |= BodyFlags::SUSPEND;
        } else {
            self.assign(
                Place::local(dest),
                Rvalue::Aggregate {
                    kind: AggregateKind::Closure(definition),
                    operands: captures
                        .iter()
                        .map(|local| copy_of(self.hir_to_gir[local.index()]))
                        .collect(),
                },
            );
        }
        self.set_value(id, dest);
        Ok(())
    }

    fn apply_adjustments(&mut self, id: ExprId) -> Result<(), Diagnostic> {
        let adjustments = self.owner.expressions[id.index()].adjustments.clone();
        for adjustment in
            &self.owner.adjustments[adjustments.start as usize..adjustments.end as usize]
        {
            if matches!(adjustment, hir::Adjustment::Dereference) {
                let base = match self.expression_places[id.index()] {
                    Some(place) => place,
                    None => Place::local(self.require_value(id)?),
                };
                let place = self.project(base, Projection::Deref);
                self.set_place(id, place);
            } else {
                let Some(local) = self.value_of(id)? else {
                    return Ok(());
                };
                let local = self.apply_adjustment(id, local, adjustment)?;
                self.set_value(id, local);
            }
        }
        Ok(())
    }

    fn apply_adjustment(
        &mut self,
        id: ExprId,
        local: LocalId,
        adjustment: &hir::Adjustment,
    ) -> Result<LocalId, Diagnostic> {
        match adjustment {
            hir::Adjustment::Dereference => unreachable!("Deref由place调整路径处理"),
            hir::Adjustment::ArrayToSlice(ty) => self.cast(id, local, CastKind::ArrayToSlice, *ty),
            hir::Adjustment::NeverTo(ty) => self.cast(id, local, CastKind::NeverTo, *ty),
            hir::Adjustment::Erase(ty) => {
                let src_ty = self.locals[local.index()].ty;
                let sealed = self.temp(src_ty);
                self.copy_value(Place::local(sealed), Place::local(local), src_ty);
                let dest = self.temp(*ty);
                self.assign(
                    Place::local(dest),
                    Rvalue::DynErase {
                        operand: Operand::MoveInternal(Place::local(sealed)),
                        ty: *ty,
                    },
                );
                self.set_value(id, dest);
                Ok(dest)
            }
            hir::Adjustment::Opaque(ty) => self.cast(id, local, CastKind::Opaque, *ty),
            hir::Adjustment::Instantiate(ty) => self.cast(id, local, CastKind::Instantiate, *ty),
        }
    }

    fn cast(
        &mut self,
        id: ExprId,
        local: LocalId,
        kind: CastKind,
        ty: TypeId,
    ) -> Result<LocalId, Diagnostic> {
        let dest = self.temp(ty);
        self.assign(
            Place::local(dest),
            Rvalue::Cast {
                kind,
                operand: copy_of(local),
                ty,
            },
        );
        self.set_value(id, dest);
        Ok(dest)
    }
}

fn binary_rvalue(operation: BinOp, left: Operand, right: Operand) -> Rvalue {
    match operation {
        BinOp::Add => Rvalue::BinaryOp {
            op: BinaryOp::Add,
            left,
            right,
        },
        BinOp::Sub => Rvalue::BinaryOp {
            op: BinaryOp::Sub,
            left,
            right,
        },
        BinOp::Mul => Rvalue::BinaryOp {
            op: BinaryOp::Mul,
            left,
            right,
        },
        BinOp::Div => Rvalue::BinaryOp {
            op: BinaryOp::Div,
            left,
            right,
        },
        BinOp::Rem => Rvalue::BinaryOp {
            op: BinaryOp::Rem,
            left,
            right,
        },
        BinOp::BitAnd => Rvalue::BinaryOp {
            op: BinaryOp::BitAnd,
            left,
            right,
        },
        BinOp::BitOr => Rvalue::BinaryOp {
            op: BinaryOp::BitOr,
            left,
            right,
        },
        BinOp::BitXor => Rvalue::BinaryOp {
            op: BinaryOp::BitXor,
            left,
            right,
        },
        BinOp::Shl => Rvalue::BinaryOp {
            op: BinaryOp::Shl,
            left,
            right,
        },
        BinOp::Shr => Rvalue::BinaryOp {
            op: BinaryOp::Shr,
            left,
            right,
        },
        BinOp::Eq => Rvalue::Compare {
            op: CompareOp::Eq,
            left,
            right,
        },
        BinOp::Ne => Rvalue::Compare {
            op: CompareOp::Ne,
            left,
            right,
        },
        BinOp::Lt => Rvalue::Compare {
            op: CompareOp::Lt,
            left,
            right,
        },
        BinOp::Le => Rvalue::Compare {
            op: CompareOp::Le,
            left,
            right,
        },
        BinOp::Gt => Rvalue::Compare {
            op: CompareOp::Gt,
            left,
            right,
        },
        BinOp::Ge => Rvalue::Compare {
            op: CompareOp::Ge,
            left,
            right,
        },
        BinOp::And | BinOp::Or => unreachable!("短路运算已单独 lowering"),
    }
}
