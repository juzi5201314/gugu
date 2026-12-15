//! 晚期赋值和数组遍历只保存语义槽和已求出的投影，不重新执行下标表达式。
use super::*;

/// 与求值帧分离，允许右侧调用或替换已经定位的聚合。
pub(super) struct LocalPlace {
    local: usize,
    path: Vec<usize>,
}

impl LocalPlace {
    pub(super) fn target<'a>(&self, frame: &'a mut Frame) -> Result<&'a mut Value, Diagnostic> {
        let mut target = frame.locals[self.local]
            .as_mut()
            .ok_or_else(|| invalid("late comptime 不能读取运行时局部值"))?;
        for &index in &self.path {
            let Value::Aggregate(fields) = target else {
                return Err(invalid("late 局部投影要求固定聚合"));
            };
            target = fields
                .get_mut(index)
                .ok_or_else(|| invalid("late 局部投影下标越界"))?;
        }
        Ok(target)
    }

    fn store(self, frame: &mut Frame, value: Value) -> Result<(), Diagnostic> {
        if self.path.is_empty() {
            // 普通赋值也可以是未初始化局部变量的首次写入。
            frame.locals[self.local] = Some(value);
        } else {
            *self.target(frame)? = value;
        }
        Ok(())
    }
}

impl Evaluator<'_, '_> {
    pub(super) fn assign(
        &mut self,
        frame: &mut Frame,
        place: ExprId,
        op: AssignOp,
        rhs: ExprId,
    ) -> EvalResult<()> {
        let destination = self
            .local_place(frame, place)?
            .ok_or_else(|| invalid("late 只能修改本次求值的局部槽"))?;
        let old = if op == AssignOp::Assign {
            None
        } else {
            Some(destination.target(frame)?.clone())
        };
        let value = self.value(frame, rhs)?;
        let owner = self.program.owner(frame.instance)?;
        let ty = owner.expression_types[place.index()];
        let result = if let Some(left) = old {
            self.binary(
                frame.instance,
                [ty, owner.expression_types[rhs.index()]],
                assign_op(op),
                left,
                value,
                owner.expressions[rhs.index()].location,
            )?
        } else {
            value
        };
        destination
            .store(frame, self.normalize(frame.instance, ty, result)?)
            .map_err(Into::into)
    }

    pub(super) fn local_place(
        &mut self,
        frame: &mut Frame,
        mut base: ExprId,
    ) -> EvalResult<Option<LocalPlace>> {
        let owner = self.program.owner(frame.instance)?;
        let mut chain = Vec::new();
        let local = loop {
            match &owner.expressions[base.index()].kind {
                ExprKind::Resolved(hir::Res::Local(local)) => break local.index(),
                ExprKind::Field { base: parent, .. } | ExprKind::Index { base: parent, .. } => {
                    if chain.len() + self.depth as usize >= MAX_DEPTH as usize {
                        return Err(budget().into());
                    }
                    self.fuel = self.fuel.checked_sub(1).ok_or_else(budget)?;
                    chain.push(base);
                    base = *parent;
                }
                _ => return Ok(None),
            }
        };
        let mut place = LocalPlace {
            local,
            path: Vec::with_capacity(chain.len()),
        };
        // HIR 自外向内链接；实际求值从根走向叶，每层检查完成后才求下一层。
        for part in chain.into_iter().rev() {
            match &owner.expressions[part.index()].kind {
                ExprKind::Field { index, .. } => {
                    place.path.push(*index as usize);
                    place.target(frame)?;
                }
                ExprKind::Index { index, .. } => {
                    let Value::Integer(raw) = self.value(frame, *index)? else {
                        return Err(invalid("late 局部投影下标不是整数").into());
                    };
                    let Value::Aggregate(fields) = place.target(frame)? else {
                        return Err(invalid("late 局部投影要求固定聚合").into());
                    };
                    let index = checked_array_index(raw, fields.len(), || {
                        self.span(owner.expressions[index.index()].location)
                    })?;
                    place.path.push(index);
                }
                _ => unreachable!("只保存字段和下标"),
            }
        }
        Ok(Some(place))
    }
}
