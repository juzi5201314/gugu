use super::*;

impl Builder<'_> {
    pub(super) fn emit_match(
        &mut self,
        id: ExprId,
        value: ExprId,
        arms: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let Some(scrutinee) = self.emit_expr(value)? else {
            return Ok(None);
        };
        let dest = self.temp(self.expr_ty(id));
        let join = self.fresh(false);
        let mut current_fail = self.current;
        let place = Place::local(scrutinee);
        let arm_ids: Vec<u32> = (arms.start..arms.end).collect();
        for (row, arm_index) in arm_ids.into_iter().enumerate() {
            let arm = self.owner.arms[arm_index as usize].clone();
            let fail = self.fresh(false);
            self.switch_to(current_fail);
            self.match_and_bind(place, arm.pattern, fail)?;
            if let Some(guard) = arm.guard {
                let Some(cond) = self.emit_expr(guard)? else {
                    current_fail = fail;
                    continue;
                };
                let taken = self.fresh(false);
                self.terminate(Terminator::SwitchInt {
                    value: copy_of(cond),
                    targets: vec![(1, taken)],
                    otherwise: fail,
                });
                self.switch_to(taken);
            }
            self.match_leaves.push((self.current, row as u32));
            if let Some(value) = self.emit_expr(arm.body)? {
                self.copy_value(Place::local(dest), Place::local(value), self.expr_ty(id));
                self.goto(join);
            }
            current_fail = fail;
        }
        self.switch_to(current_fail);
        if !self.terminated() {
            self.terminate(Terminator::Unreachable);
        }
        self.switch_to(join);
        if self.terminated() {
            return Ok(None);
        }
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    // 有多种绑定位置时，先在命中的路径上取值，再合流到守卫或后续代码。
    pub(super) fn match_and_bind(
        &mut self,
        place: Place,
        pattern: hir::PatternId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        if let hir::PatternKind::Or(range) = &self.owner.patterns[pattern.index()].kind {
            return self.bind_or(place, range.clone(), Some(fail));
        }
        let ok = self.fresh(false);
        self.emit_pattern_test(place, pattern, ok, fail)?;
        self.switch_to(ok);
        self.start_pattern_storage(pattern);
        self.bind_pattern(place, pattern)
    }

    // 不可驳模式或已通过外层结构测试的子模式不需要失败出口；从同一 place
    // 判别各候选，不重新求值被匹配的表达式，也不在外层测试完成前复制局部值。
    fn bind_or(
        &mut self,
        place: Place,
        range: Range<u32>,
        fail: Option<BlockId>,
    ) -> Result<(), Diagnostic> {
        let alternatives = &self.owner.pattern_ids[range.start as usize..range.end as usize];
        let &first = alternatives
            .first()
            .ok_or_else(|| gir_error("or 模式缺少候选"))?;
        let initial: Vec<_> = binds(self.owner, first)
            .into_iter()
            .map(|binding| {
                let index = self.hir_to_gir[binding.index()].index();
                (index, self.written[index].clone())
            })
            .collect();
        if initial.is_empty() {
            if let Some(fail) = fail {
                let ok = self.fresh(false);
                self.test_or(place, range, ok, fail)?;
                self.switch_to(ok);
            }
            return Ok(());
        }
        let done = self.fresh(false);
        for (index, &alternative) in alternatives.iter().enumerate() {
            let last = index + 1 == alternatives.len();
            let next = if last { fail } else { Some(self.fresh(false)) };
            if let Some(miss) = next {
                let matched = self.fresh(false);
                self.emit_pattern_test(place, alternative, matched, miss)?;
                self.switch_to(matched);
            }
            if fail.is_some() {
                self.start_pattern_storage(alternative);
            }
            self.bind_pattern(place, alternative)?;
            self.goto(done);
            if !last {
                // 相邻分支互斥。后一个候选不能把前一个分支的初始化当成覆盖写。
                for (index, state) in &initial {
                    self.written[*index] = state.clone();
                }
                self.switch_to(next.expect("非末项必有失败后继"));
            }
        }
        self.switch_to(done);
        Ok(())
    }

    fn emit_pattern_test(
        &mut self,
        place: Place,
        pattern: hir::PatternId,
        ok: BlockId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        match &self.owner.patterns[pattern.index()].kind.clone() {
            hir::PatternKind::Wildcard | hir::PatternKind::Bind(_) => self.goto(ok),
            hir::PatternKind::At { pattern, .. } => {
                self.emit_pattern_test(place, *pattern, ok, fail)?;
            }
            hir::PatternKind::Ref(inner) => {
                let inner_place = self.pattern_referent(place, *inner);
                self.emit_pattern_test(inner_place, *inner, ok, fail)?;
            }
            hir::PatternKind::Literal(literal) => {
                self.test_literal(place, literal, ok, fail)?;
            }
            hir::PatternKind::Range { start, end } => {
                self.test_range(place, start, end, ok, fail)?
            }
            hir::PatternKind::Tuple(range) => {
                self.test_tuple(place, range.clone(), ok, fail)?;
            }
            hir::PatternKind::Construct { variant, fields } => {
                self.test_construct(place, *variant, fields.clone(), ok, fail)?;
            }
            hir::PatternKind::Array {
                prefix,
                has_rest,
                suffix,
                ..
            } => self.test_array(place, prefix.clone(), *has_rest, suffix.clone(), ok, fail)?,
            hir::PatternKind::Or(range) => self.test_or(place, range.clone(), ok, fail)?,
        }
        Ok(())
    }

    fn test_literal(
        &mut self,
        place: Place,
        literal: &hir::Literal,
        ok: BlockId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        let ty = self.place_ty(place);
        let expected = self.const_operand(ty, literal_value(literal));
        let cond = self.temp(self.primitives.bool_ty);
        self.assign(
            Place::local(cond),
            Rvalue::Compare {
                op: CompareOp::Eq,
                left: Operand::Copy(place),
                right: expected,
            },
        );
        self.terminate(Terminator::SwitchInt {
            value: copy_of(cond),
            targets: vec![(1, ok)],
            otherwise: fail,
        });
        Ok(())
    }

    fn test_range(
        &mut self,
        place: Place,
        start: &hir::Literal,
        end: &hir::Literal,
        ok: BlockId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        let ty = self.place_ty(place);
        let ge = self.temp(self.primitives.bool_ty);
        let start = self.const_operand(ty, literal_value(start));
        self.assign(
            Place::local(ge),
            Rvalue::Compare {
                op: CompareOp::Ge,
                left: Operand::Copy(place),
                right: start,
            },
        );
        let mid = self.fresh(false);
        self.terminate(Terminator::SwitchInt {
            value: copy_of(ge),
            targets: vec![(1, mid)],
            otherwise: fail,
        });
        self.switch_to(mid);
        let lt = self.temp(self.primitives.bool_ty);
        let end = self.const_operand(ty, literal_value(end));
        self.assign(
            Place::local(lt),
            Rvalue::Compare {
                op: CompareOp::Lt,
                left: Operand::Copy(place),
                right: end,
            },
        );
        self.terminate(Terminator::SwitchInt {
            value: copy_of(lt),
            targets: vec![(1, ok)],
            otherwise: fail,
        });
        Ok(())
    }

    fn test_tuple(
        &mut self,
        place: Place,
        range: Range<u32>,
        ok: BlockId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        let patterns = self.owner.pattern_ids[range.start as usize..range.end as usize].to_vec();
        self.test_fields(
            place,
            &patterns,
            |index, ty| Projection::TupleField {
                index,
                field_ty: ty,
            },
            ok,
            fail,
        )
    }

    /// 被匹配类型是否为单变体聚合（record/newtype）：这类类型没有判别字节。
    fn single_variant_record(&self, place: Place) -> bool {
        let ty = self.place_ty(place);
        let hir::Type::Named { definition, .. } = &self.module.types[ty.index()] else {
            return false;
        };
        // aggregates 按 definition 排序，可二分。
        match self
            .module
            .aggregates
            .binary_search_by_key(definition, |aggregate| aggregate.definition)
        {
            Ok(index) => self.module.aggregates[index].variants.len() == 1,
            Err(_) => false,
        }
    }

    fn test_construct(
        &mut self,
        place: Place,
        variant: u32,
        fields: Range<u32>,
        ok: BlockId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        // 单变体聚合（record/newtype）没有判别字节；直接做字段测试，
        // 不产生 Discriminant 读取（LIR 要求 tag_bytes > 0）。
        if self.single_variant_record(place) {
            let downcast = self.project(place, Projection::Downcast(variant));
            let pattern_fields =
                &self.owner.pattern_fields[fields.start as usize..fields.end as usize];
            let indexes: Vec<_> = pattern_fields.iter().map(|field| field.field).collect();
            let patterns: Vec<_> = pattern_fields.iter().map(|field| field.pattern).collect();
            return self.test_fields(
                downcast,
                &patterns,
                |index, ty| Projection::Field {
                    index: indexes[index as usize],
                    field_ty: ty,
                    access: Access::Normal,
                },
                ok,
                fail,
            );
        }
        let disc = self.temp(self.int_ty());
        self.assign(Place::local(disc), Rvalue::Discriminant(place));
        let payload = self.fresh(false);
        self.terminate(Terminator::SwitchInt {
            value: copy_of(disc),
            targets: vec![(u128::from(variant), payload)],
            otherwise: fail,
        });
        self.switch_to(payload);
        let downcast = self.project(place, Projection::Downcast(variant));
        let pattern_fields = &self.owner.pattern_fields[fields.start as usize..fields.end as usize];
        let indexes: Vec<_> = pattern_fields.iter().map(|field| field.field).collect();
        let patterns: Vec<_> = pattern_fields.iter().map(|field| field.pattern).collect();
        self.test_fields(
            downcast,
            &patterns,
            |index, ty| Projection::Field {
                index: indexes[index as usize],
                field_ty: ty,
                access: Access::Normal,
            },
            ok,
            fail,
        )
    }

    fn test_fields(
        &mut self,
        place: Place,
        patterns: &[hir::PatternId],
        projection: impl Fn(u32, TypeId) -> Projection,
        ok: BlockId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        if patterns.is_empty() {
            self.goto(ok);
            return Ok(());
        }
        for (offset, pattern) in patterns.iter().enumerate() {
            let ty = self.owner.patterns[pattern.index()].ty;
            let field = self.project(place, projection(offset as u32, ty));
            let next = if offset + 1 == patterns.len() {
                ok
            } else {
                self.fresh(false)
            };
            self.emit_pattern_test(field, *pattern, next, fail)?;
            if next != ok {
                self.switch_to(next);
            }
        }
        Ok(())
    }

    fn test_array(
        &mut self,
        place: Place,
        prefix: Range<u32>,
        has_rest: bool,
        suffix: Range<u32>,
        ok: BlockId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        let prefix_patterns =
            self.owner.pattern_ids[prefix.start as usize..prefix.end as usize].to_vec();
        let suffix_patterns =
            self.owner.pattern_ids[suffix.start as usize..suffix.end as usize].to_vec();
        self.test_array_length(
            place,
            prefix_patterns.len() + suffix_patterns.len(),
            has_rest,
            fail,
        );
        if prefix_patterns.is_empty() && suffix_patterns.is_empty() {
            self.goto(ok);
            return Ok(());
        }
        if !prefix_patterns.is_empty() {
            let next = if suffix_patterns.is_empty() {
                ok
            } else {
                self.fresh(false)
            };
            self.test_fields(
                place,
                &prefix_patterns,
                |index, _| Projection::ConstantIndex {
                    offset: u64::from(index),
                    from_end: false,
                },
                next,
                fail,
            )?;
            if next != ok {
                self.switch_to(next);
            }
        }
        if !suffix_patterns.is_empty() {
            let suffix_len = suffix.end - suffix.start;
            self.test_fields(
                place,
                &suffix_patterns,
                |index, _| Projection::ConstantIndex {
                    offset: u64::from(suffix_len - index),
                    from_end: true,
                },
                ok,
                fail,
            )?;
        }
        Ok(())
    }

    fn test_array_length(&mut self, place: Place, count: usize, has_rest: bool, fail: BlockId) {
        if matches!(
            self.module.types[self.place_ty(place).index()],
            hir::Type::Array(..)
        ) {
            return;
        }
        let length = self.temp(self.int_ty());
        self.assign(Place::local(length), Rvalue::Len(place));
        let expected = self.const_operand(self.int_ty(), ConstValue::Integer(count as u128));
        let condition = self.temp(self.primitives.bool_ty);
        self.assign(
            Place::local(condition),
            Rvalue::Compare {
                op: if has_rest {
                    CompareOp::Ge
                } else {
                    CompareOp::Eq
                },
                left: copy_of(length),
                right: expected,
            },
        );
        let matched = self.fresh(false);
        self.terminate(Terminator::SwitchInt {
            value: copy_of(condition),
            targets: vec![(1, matched)],
            otherwise: fail,
        });
        self.switch_to(matched);
    }

    fn pattern_referent(&mut self, place: Place, inner: hir::PatternId) -> Place {
        // 切片模式保留胖指针，长度判定与尾部投影必须读取同一个运行时长度。
        if matches!(
            self.module.types[self.owner.patterns[inner.index()].ty.index()],
            hir::Type::Slice(_)
        ) {
            place
        } else {
            self.project(place, Projection::Deref)
        }
    }

    fn test_or(
        &mut self,
        place: Place,
        range: Range<u32>,
        ok: BlockId,
        fail: BlockId,
    ) -> Result<(), Diagnostic> {
        let alts = self.owner.pattern_ids[range.start as usize..range.end as usize].to_vec();
        let mut current = self.current;
        for (index, alt) in alts.iter().enumerate() {
            let next_fail = if index + 1 == alts.len() {
                fail
            } else {
                self.fresh(false)
            };
            self.switch_to(current);
            self.emit_pattern_test(place, *alt, ok, next_fail)?;
            current = next_fail;
        }
        Ok(())
    }

    pub(super) fn bind_pattern(
        &mut self,
        place: Place,
        pattern: hir::PatternId,
    ) -> Result<(), Diagnostic> {
        match &self.owner.patterns[pattern.index()].kind.clone() {
            hir::PatternKind::Wildcard
            | hir::PatternKind::Literal(_)
            | hir::PatternKind::Range { .. } => {}
            hir::PatternKind::Bind(local) => {
                let dest = self.hir_to_gir[local.index()];
                self.copy_value(
                    Place::local(dest),
                    place,
                    self.owner.locals[local.index()].ty,
                );
            }
            hir::PatternKind::At { local, pattern } => {
                let dest = self.hir_to_gir[local.index()];
                self.copy_value(
                    Place::local(dest),
                    place,
                    self.owner.locals[local.index()].ty,
                );
                self.bind_pattern(place, *pattern)?;
            }
            hir::PatternKind::Ref(inner) => {
                let inner_place = self.pattern_referent(place, *inner);
                self.bind_pattern(inner_place, *inner)?;
            }
            hir::PatternKind::Tuple(range) => {
                for (index, inner) in self.owner.pattern_ids
                    [range.start as usize..range.end as usize]
                    .iter()
                    .enumerate()
                {
                    let ty = self.owner.patterns[inner.index()].ty;
                    let field = self.project(
                        place,
                        Projection::TupleField {
                            index: index as u32,
                            field_ty: ty,
                        },
                    );
                    self.bind_pattern(field, *inner)?;
                }
            }
            hir::PatternKind::Construct { variant, fields } => {
                let downcast = self.project(place, Projection::Downcast(*variant));
                for field in &self.owner.pattern_fields[fields.start as usize..fields.end as usize]
                {
                    let ty = self.owner.patterns[field.pattern.index()].ty;
                    let projected = self.project(
                        downcast,
                        Projection::Field {
                            index: field.field,
                            field_ty: ty,
                            access: Access::Normal,
                        },
                    );
                    self.bind_pattern(projected, field.pattern)?;
                }
            }
            hir::PatternKind::Array {
                prefix,
                rest,
                suffix,
                ..
            } => self.bind_array(place, prefix.clone(), *rest, suffix.clone())?,
            hir::PatternKind::Or(range) => self.bind_or(place, range.clone(), None)?,
        }
        Ok(())
    }

    fn bind_array(
        &mut self,
        place: Place,
        prefix: Range<u32>,
        rest: Option<hir::LocalId>,
        suffix: Range<u32>,
    ) -> Result<(), Diagnostic> {
        for (index, inner) in self.owner.pattern_ids[prefix.start as usize..prefix.end as usize]
            .iter()
            .enumerate()
        {
            let field = self.project(
                place,
                Projection::ConstantIndex {
                    offset: index as u64,
                    from_end: false,
                },
            );
            self.bind_pattern(field, *inner)?;
        }
        if let Some(local) = rest {
            let dest = self.hir_to_gir[local.index()];
            self.bind_array_rest(
                place,
                dest,
                prefix.end - prefix.start,
                suffix.end - suffix.start,
            );
        }
        let suffix_len = suffix.end - suffix.start;
        for (index, inner) in self.owner.pattern_ids[suffix.start as usize..suffix.end as usize]
            .iter()
            .enumerate()
        {
            let field = self.project(
                place,
                Projection::ConstantIndex {
                    offset: u64::from(suffix_len - index as u32),
                    from_end: true,
                },
            );
            self.bind_pattern(field, *inner)?;
        }
        Ok(())
    }

    fn bind_array_rest(&mut self, place: Place, dest: LocalId, prefix: u32, suffix: u32) {
        let ty = self.locals[dest.index()].ty;
        if matches!(self.module.types[ty.index()], hir::Type::Array(..)) {
            let source = self.project(
                place,
                Projection::Subslice {
                    from: u64::from(prefix),
                    to: u64::from(suffix),
                    from_end: true,
                },
            );
            let source = self.project(source, Projection::OpaqueCast(ty));
            self.copy_value(Place::local(dest), source, ty);
        } else {
            let length = self.temp(self.int_ty());
            self.assign(Place::local(length), Rvalue::Len(place));
            let end = self.temp(self.int_ty());
            let suffix = self.const_operand(self.int_ty(), ConstValue::Integer(u128::from(suffix)));
            self.assign(
                Place::local(end),
                Rvalue::BinaryOp {
                    op: BinaryOp::Sub,
                    left: copy_of(length),
                    right: suffix,
                },
            );
            let start = self.const_operand(self.int_ty(), ConstValue::Integer(u128::from(prefix)));
            self.assign(
                Place::local(dest),
                Rvalue::Intrinsic {
                    op: IntrinsicOp::Subslice { slice: true },
                    operands: vec![Operand::Copy(place), start, copy_of(end)],
                    types: vec![ty],
                },
            );
        }
    }
}

fn literal_value(literal: &hir::Literal) -> ConstValue {
    match literal {
        hir::Literal::Integer(value) => ConstValue::Integer(*value),
        hir::Literal::Float(value) => ConstValue::Float(*value),
        hir::Literal::Bool(value) => ConstValue::Bool(*value),
        hir::Literal::Char(value) => ConstValue::Char(*value),
        hir::Literal::String(value) => ConstValue::String(value.clone()),
        hir::Literal::Bytes(value) => ConstValue::Bytes(value.clone()),
        hir::Literal::CString(value) => ConstValue::CString(value.clone()),
    }
}
