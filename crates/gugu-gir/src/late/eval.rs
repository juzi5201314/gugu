use super::{
    Value,
    graph::Program,
    universe::{Shape, invalid},
};
use crate::{
    Diagnostic, DiagnosticCode, SourceMap,
    semantics::comptime::eval::{
        checked_array_index, integer_arithmetic, integer_overflow, integer_panic, shift,
    },
    source::Span,
};
use crate::{
    ast::{AssignOp, BinOp, UnOp},
    hir::{self, Builtin, CallTarget, ExprId, ExprKind, PatternKind, StatementKind},
};

mod assignment;
mod compare;
mod iteration;

const MAX_DEPTH: u32 = 128;

pub(super) struct Evaluator<'p, 'a> {
    pub program: &'p Program<'a>,
    sources: &'p SourceMap,
    fuel: u64,
    heap: u64,
    depth: u32,
}

struct Frame {
    instance: usize,
    locals: Vec<Option<Value>>,
}

/// 退出与诊断都立即终止当前表达式。只有目标循环或调用边界能接收退出值。
enum EvalError {
    Diagnostic(Diagnostic),
    Exit(hir::ExitTarget, Value),
}

type EvalResult<T> = Result<T, EvalError>;

impl From<Diagnostic> for EvalError {
    fn from(error: Diagnostic) -> Self {
        Self::Diagnostic(error)
    }
}

impl<'p, 'a> Evaluator<'p, 'a> {
    pub fn new(program: &'p Program<'a>, sources: &'p SourceMap) -> Self {
        Self {
            program,
            sources,
            fuel: 1_000_000,
            heap: 0,
            depth: 0,
        }
    }

    pub(super) fn span(&self, location: hir::Location) -> Option<Span> {
        let source = self.program.module.sources.get(location.source as usize)?;
        let file = self.sources.file_id(&source.path)?;
        self.sources
            .span(
                file,
                location.start as usize,
                location.end as usize,
                crate::ExpansionId::new(location.expansion),
            )
            .ok()
    }

    pub fn evaluate(&mut self, instance: usize, expr: ExprId) -> Result<Value, Diagnostic> {
        let mut frame = self.frame(instance)?;
        self.value(&mut frame, expr).map_err(|error| match error {
            EvalError::Diagnostic(error) => error,
            EvalError::Exit(_, _) => invalid("late 常量具有未闭合控制出口"),
        })
    }

    fn frame(&self, instance: usize) -> Result<Frame, Diagnostic> {
        Ok(Frame {
            instance,
            locals: vec![None; self.program.owner(instance)?.locals.len()],
        })
    }

    fn allocate(&mut self, count: usize) -> Result<(), Diagnostic> {
        self.heap = self
            .heap
            .checked_add((count as u64).saturating_mul(std::mem::size_of::<Value>() as u64))
            .ok_or_else(budget)?;
        if self.heap > 4 * 1024 * 1024 {
            return Err(budget());
        }
        Ok(())
    }

    fn value(&mut self, frame: &mut Frame, id: ExprId) -> EvalResult<Value> {
        self.fuel = self.fuel.checked_sub(1).ok_or_else(budget)?;
        if self.depth >= MAX_DEPTH {
            return Err(budget().into());
        }
        self.depth += 1;
        let result = self.expression(frame, id);
        self.depth -= 1;
        let value = result?;
        let owner = self.program.owner(frame.instance)?;
        self.normalize(frame.instance, owner.expression_types[id.index()], value)
            .map_err(Into::into)
    }

    fn expression(&mut self, frame: &mut Frame, id: ExprId) -> EvalResult<Value> {
        let owner = self.program.owner(frame.instance)?;
        let expression = &owner.expressions[id.index()];
        let values = |range: &std::ops::Range<u32>| {
            &owner.expression_ids[range.start as usize..range.end as usize]
        };
        match &expression.kind {
            ExprKind::Literal(literal) => literal_value(literal).map_err(Into::into),
            ExprKind::Resolved(hir::Res::ConstParameter(ty)) => Ok(Value::Integer(u128::from(
                self.program.const_parameter(frame.instance, *ty)?,
            ))),
            ExprKind::Resolved(hir::Res::Local(local)) => frame.locals[local.index()]
                .clone()
                .ok_or_else(|| invalid("late comptime 不能读取运行时局部值").into()),
            ExprKind::Resolved(
                hir::Res::Def(def)
                | hir::Res::Associated {
                    definition: def, ..
                },
            ) => {
                let instance = self
                    .program
                    .constant(*def)
                    .ok_or_else(|| invalid("late 常量依赖没有进入闭世界"))?;
                self.evaluate(instance, self.program.owner(instance)?.body)
                    .map_err(Into::into)
            }
            ExprKind::Comptime { value } => self.value(frame, *value),
            ExprKind::Tuple(range) | ExprKind::Array(range) => {
                self.allocate(values(range).len())?;
                Ok(Value::Aggregate(
                    values(range)
                        .iter()
                        .map(|id| self.value(frame, *id))
                        .collect::<Result<_, _>>()?,
                ))
            }
            ExprKind::Repeat { value, .. } => {
                let key = self
                    .program
                    .ty(frame.instance, owner.expression_types[id.index()])?;
                let count = match &self.program.world.universe.record(&key)?.shape {
                    Shape::Array(_, count) => *count,
                    _ => return Err(invalid("late repeat 缺少实例化数组类型").into()),
                };
                self.allocate(usize::try_from(count).map_err(|_| budget())?)?;
                Ok(Value::Aggregate(vec![
                    self.value(frame, *value)?;
                    count as usize
                ]))
            }
            ExprKind::Construct { fields, .. } => {
                let fields = &owner.fields[fields.start as usize..fields.end as usize];
                self.allocate(fields.len())?;
                let mut result = vec![Value::Unit; fields.len()];
                for field in fields {
                    result[field.field as usize] = self.value(frame, field.value)?;
                }
                Ok(Value::Aggregate(result))
            }
            ExprKind::Field { base, index } => {
                let Value::Aggregate(fields) = self.value(frame, *base)? else {
                    return Err(invalid("late 字段访问要求聚合值").into());
                };
                fields
                    .into_iter()
                    .nth(*index as usize)
                    .ok_or_else(|| invalid("late 字段越界").into())
            }
            ExprKind::Index { base, index, .. } => {
                if let Some(place) = self.local_place(frame, id)? {
                    return Ok(place.target(frame)?.clone());
                }
                let Value::Aggregate(mut fields) = self.value(frame, *base)? else {
                    return Err(invalid("late 下标要求数组或元组").into());
                };
                let Value::Integer(raw) = self.value(frame, *index)? else {
                    return Err(invalid("late 下标要求整数").into());
                };
                let index = checked_array_index(raw, fields.len(), || {
                    self.span(owner.expressions[index.index()].location)
                })?;
                Ok(fields.swap_remove(index))
            }
            ExprKind::Block {
                statements, tail, ..
            } => {
                for statement in
                    &owner.statement_ids[statements.start as usize..statements.end as usize]
                {
                    self.statement(frame, *statement)?;
                }
                tail.map_or(Ok(Value::Unit), |e| self.value(frame, e))
            }
            ExprKind::LetCondition { pattern, value } => {
                let value = self.value(frame, *value)?;
                Ok(Value::Bool(self.bind(frame, *pattern, &value)?))
            }
            ExprKind::If {
                condition,
                then_value,
                else_value,
            } => {
                if self.condition(frame, *condition)? {
                    self.value(frame, *then_value)
                } else {
                    else_value.map_or(Ok(Value::Unit), |e| self.value(frame, e))
                }
            }
            ExprKind::Binary {
                operation,
                left,
                right,
                dispatch,
            } => {
                if dispatch.is_some() {
                    return self.call(frame, id, None, &[*left, *right]);
                }
                let a = self.value(frame, *left)?;
                if matches!(
                    (&a, operation),
                    (Value::Bool(false), BinOp::And) | (Value::Bool(true), BinOp::Or)
                ) {
                    return Ok(a);
                }
                let b = self.value(frame, *right)?;
                self.binary(
                    frame.instance,
                    [
                        owner.expression_types[left.index()],
                        owner.expression_types[right.index()],
                    ],
                    *operation,
                    a,
                    b,
                    owner.expressions[right.index()].location,
                )
                .map_err(Into::into)
            }
            ExprKind::Unary { operation, value } => match (operation, self.value(frame, *value)?) {
                (UnOp::Not, Value::Bool(v)) => Ok(Value::Bool(!v)),
                (UnOp::Neg, Value::Integer(v)) => {
                    if v.is_power_of_two()
                        && let Some(shift::Width { signed: true, bits }) =
                            self.integer_width(frame.instance, owner.expression_types[id.index()])
                        && v == 1_u128 << (bits - 1)
                        && !matches!(
                            owner.expressions[value.index()].kind,
                            ExprKind::Literal(hir::Literal::Integer(_))
                        )
                    {
                        return Err(integer_overflow(self.span(expression.location)).into());
                    }
                    Ok(Value::Integer(v.wrapping_neg()))
                }
                (UnOp::BitNot, Value::Integer(v)) => Ok(Value::Integer(!v)),
                (UnOp::Neg, Value::Float(v)) => Ok(Value::Float((-f64::from_bits(v)).to_bits())),
                _ => Err(invalid("late 不允许指针或引用操作").into()),
            },
            ExprKind::Intrinsic {
                operation,
                arguments,
                types,
                ..
            } => self.intrinsic(
                frame,
                *operation,
                values(arguments),
                types,
                expression.location,
            ),
            ExprKind::Call {
                target,
                receiver,
                arguments,
            } => match target {
                CallTarget::Builtin(builtin) => {
                    self.intrinsic(frame, *builtin, values(arguments), &[], expression.location)
                }
                CallTarget::Constructor { ty, .. } => {
                    let args = values(arguments);
                    if args.len() == 1
                        && matches!(
                            self.program.module.types[ty.index()],
                            hir::Type::Int { .. } | hir::Type::Float(_) | hir::Type::Char
                        )
                    {
                        let value = self.value(frame, args[0])?;
                        self.convert(frame.instance, *ty, value).map_err(Into::into)
                    } else {
                        Ok(Value::Aggregate(
                            args.iter()
                                .map(|id| self.value(frame, *id))
                                .collect::<Result<_, _>>()?,
                        ))
                    }
                }
                _ => self.call(frame, id, *receiver, values(arguments)),
            },
            ExprKind::Range { start, end } => {
                let (Value::Integer(start), Value::Integer(end)) =
                    (self.value(frame, *start)?, self.value(frame, *end)?)
                else {
                    return Err(invalid("late 范围要求整数").into());
                };
                Ok(Value::Range(start as i64 as i128, end as i64 as i128))
            }
            ExprKind::For {
                pattern,
                value,
                body,
                into_iter: None,
                next: None,
                initializations,
            } => {
                let mut items = self.for_items(frame, *value)?;
                self.prepare_array_stores(frame, &items, initializations)?;
                while let Some(item) = items.next(frame)? {
                    if !self.bind(frame, *pattern, &item)? {
                        return Err(invalid("late for 循环模式未匹配").into());
                    }
                    if let Some(value) = loop_exit(expression.scope, self.value(frame, *body))? {
                        return Ok(value);
                    }
                }
                Ok(Value::Unit)
            }
            ExprKind::While { condition, body } => loop {
                let step = match self.condition(frame, *condition) {
                    Ok(true) => self.value(frame, *body),
                    Ok(false) => break Ok(Value::Unit),
                    Err(exit) => Err(exit),
                };
                if let Some(value) = loop_exit(expression.scope, step)? {
                    break Ok(value);
                }
            },
            ExprKind::Loop { body } => loop {
                if let Some(value) = loop_exit(expression.scope, self.value(frame, *body))? {
                    break Ok(value);
                }
            },
            ExprKind::Exit { target, value, .. } => {
                let value = value.map_or(Ok(Value::Unit), |id| self.value(frame, id))?;
                Err(EvalError::Exit(*target, value))
            }
            ExprKind::Match { value, arms } => {
                let value = self.value(frame, *value)?;
                for arm in &owner.arms[arms.start as usize..arms.end as usize] {
                    if self.bind(frame, arm.pattern, &value)?
                        && arm.guard.map_or(Ok(true), |e| self.condition(frame, e))?
                    {
                        return self.value(frame, arm.body);
                    }
                }
                Err(invalid("late match 没有匹配分支").into())
            }
            _ => Err(invalid("late 闭包包含不能编译期执行的操作").into()),
        }
    }

    fn statement(&mut self, frame: &mut Frame, id: hir::StmtId) -> EvalResult<()> {
        let owner = self.program.owner(frame.instance)?;
        match &owner.statements[id.index()].kind {
            StatementKind::Let {
                pattern,
                value: Some(value),
                otherwise,
            } => {
                let value = self.value(frame, *value)?;
                if !self.bind(frame, *pattern, &value)? {
                    if let Some(e) = otherwise {
                        self.value(frame, *e)?;
                    } else {
                        return Err(invalid("late 绑定模式不匹配").into());
                    }
                }
            }
            StatementKind::Let { value: None, .. } => {}
            StatementKind::Expression(id) => {
                self.value(frame, *id)?;
            }
            StatementKind::Assign {
                place,
                value,
                operation,
                ..
            } => {
                self.assign(frame, *place, *operation, *value)?;
            }
            _ => return Err(invalid("late 不允许 static、调度或清理注册").into()),
        }
        Ok(())
    }

    fn bind(
        &mut self,
        frame: &mut Frame,
        id: hir::PatternId,
        value: &Value,
    ) -> Result<bool, Diagnostic> {
        let owner = self.program.owner(frame.instance)?;
        let pattern = &owner.patterns[id.index()];
        let patterns = |range: &std::ops::Range<u32>| {
            &owner.pattern_ids[range.start as usize..range.end as usize]
        };
        let test = |op, literal| {
            self.compare(
                frame.instance,
                pattern.ty,
                op,
                value,
                &literal_value(literal)?,
            )
        };
        match &pattern.kind {
            PatternKind::Wildcard => Ok(true),
            PatternKind::Bind(local) => {
                frame.locals[local.index()] = Some(value.clone());
                Ok(true)
            }
            PatternKind::Literal(literal) => test(BinOp::Eq, literal),
            PatternKind::Range { start, end } => {
                Ok(test(BinOp::Ge, start)? && test(BinOp::Lt, end)?)
            }
            PatternKind::Tuple(range) => {
                self.bind_sequence(frame, value, patterns(range), None, false, &[])
            }
            PatternKind::Array {
                prefix,
                rest,
                has_rest,
                suffix,
            } => self.bind_sequence(
                frame,
                value,
                patterns(prefix),
                *rest,
                *has_rest,
                patterns(suffix),
            ),
            PatternKind::Construct { fields, .. } => {
                let Value::Aggregate(values) = value else {
                    return Ok(false);
                };
                for field in &owner.pattern_fields[fields.start as usize..fields.end as usize] {
                    if !self.bind(frame, field.pattern, &values[field.field as usize])? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            PatternKind::At { local, pattern } => {
                frame.locals[local.index()] = Some(value.clone());
                self.bind(frame, *pattern, value)
            }
            PatternKind::Or(range) => {
                for id in patterns(range) {
                    if self.bind(frame, *id, value)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            PatternKind::Ref(_) => Err(invalid("late 模式不是固定标量聚合")),
        }
    }

    fn bind_sequence(
        &mut self,
        frame: &mut Frame,
        value: &Value,
        prefix: &[hir::PatternId],
        rest: Option<hir::LocalId>,
        has_rest: bool,
        suffix: &[hir::PatternId],
    ) -> Result<bool, Diagnostic> {
        let Value::Aggregate(values) = value else {
            return Ok(false);
        };
        let fixed = prefix.len() + suffix.len();
        if values.len() < fixed || (!has_rest && values.len() != fixed) {
            return Ok(false);
        }
        let end = values.len() - suffix.len();
        for (&pattern, element) in prefix
            .iter()
            .zip(values)
            .chain(suffix.iter().zip(&values[end..]))
        {
            if !self.bind(frame, pattern, element)? {
                return Ok(false);
            }
        }
        if let Some(local) = rest {
            let middle = &values[prefix.len()..end];
            self.allocate(middle.len())?;
            frame.locals[local.index()] = Some(Value::Aggregate(middle.to_vec()));
        }
        Ok(true)
    }

    fn condition(&mut self, frame: &mut Frame, expr: ExprId) -> EvalResult<bool> {
        match self.value(frame, expr)? {
            Value::Bool(value) => Ok(value),
            _ => Err(invalid("late 条件必须是 bool").into()),
        }
    }

    fn call(
        &mut self,
        frame: &mut Frame,
        expression: ExprId,
        receiver: Option<ExprId>,
        arguments: &[ExprId],
    ) -> EvalResult<Value> {
        let instance = self
            .program
            .callee(frame.instance, expression)
            .ok_or_else(|| invalid("late 调用没有唯一静态实例"))?;
        let owner = self.program.owner(instance)?;
        if !owner.captures.is_empty() {
            return Err(invalid("late 调用不能捕获运行时环境").into());
        }
        let mut args = Vec::with_capacity(arguments.len() + usize::from(receiver.is_some()));
        if let Some(receiver) = receiver {
            args.push(self.value(frame, receiver)?);
        }
        for argument in arguments {
            args.push(self.value(frame, *argument)?);
        }
        let mut nested = self.frame(instance)?;
        if owner.parameters.len() != args.len() {
            return Err(invalid("late 调用实参数量不匹配").into());
        }
        for (param, arg) in owner.parameters.iter().zip(&args) {
            self.bind(&mut nested, *param, arg)?;
        }
        match self.value(&mut nested, owner.body) {
            Err(EvalError::Exit(hir::ExitTarget::Return, value)) => Ok(value),
            Err(EvalError::Exit(_, _)) => Err(invalid("late 函数具有未闭合控制出口").into()),
            result => result,
        }
    }

    fn intrinsic(
        &mut self,
        frame: &mut Frame,
        builtin: Builtin,
        arguments: &[ExprId],
        types: &[hir::TypeId],
        location: hir::Location,
    ) -> EvalResult<Value> {
        let universe = &self.program.world.universe;
        let first = |this: &mut Self, frame: &mut Frame| {
            let id = arguments
                .first()
                .ok_or_else(|| invalid("late intrinsic 缺少实参"))?;
            this.value(frame, *id)
        };
        match builtin {
            Builtin::TypeIdCount => Ok(Value::Integer(universe.records.len() as u128)),
            Builtin::TypeId => {
                let key = self.program.ty(
                    frame.instance,
                    *types
                        .first()
                        .ok_or_else(|| invalid("type_id 缺少具体类型"))?,
                )?;
                universe.record(&key)?;
                Ok(Value::Type(key))
            }
            Builtin::TypeAsInt | Builtin::TypeName => {
                let Value::Type(key) = first(self, frame)? else {
                    return Err(invalid("TypeId 方法需要符号化类型身份").into());
                };
                if builtin == Builtin::TypeAsInt {
                    Ok(Value::Integer(
                        universe
                            .type_id(&key)
                            .ok_or_else(|| invalid("TypeId 不在冻结集合"))?
                            as u128,
                    ))
                } else {
                    Ok(Value::String(universe.record(&key)?.name.clone()))
                }
            }
            Builtin::SizeOf | Builtin::AlignOf => {
                let key = self.program.ty(
                    frame.instance,
                    *types.first().ok_or_else(|| invalid("布局查询缺少类型"))?,
                )?;
                let (size, align) = universe
                    .record(&key)?
                    .layout
                    .ok_or_else(|| invalid("unsized 类型没有固定大小"))?;
                Ok(Value::Integer(if builtin == Builtin::SizeOf {
                    size
                } else {
                    align
                } as u128))
            }
            Builtin::Len => match first(self, frame)? {
                Value::Aggregate(values) => Ok(Value::Integer(values.len() as u128)),
                _ => Err(invalid("late len 需要固定数组").into()),
            },
            Builtin::Panic => {
                for &argument in arguments {
                    self.value(frame, argument)?;
                }
                Err(Diagnostic::error(
                    DiagnosticCode::ComptimePanic,
                    "late comptime 执行了 panic",
                    self.span(location),
                )
                .into())
            }
            _ => Err(Diagnostic::error(
                DiagnosticCode::ComptimeCapability,
                "该能力不允许在 LateConst 执行域执行",
                None,
            )
            .into()),
        }
    }

    fn normalize(
        &self,
        instance: usize,
        ty: hir::TypeId,
        value: Value,
    ) -> Result<Value, Diagnostic> {
        let value = match (&self.program.module.types[ty.index()], value) {
            (hir::Type::Int { bits, .. }, Value::Integer(value)) => {
                Value::Integer(mask(value, *bits))
            }
            (hir::Type::Float(32), Value::Float(bits)) => {
                Value::Float(f64::from(f64::from_bits(bits) as f32).to_bits())
            }
            (_, value) => value,
        };
        let _ = instance;
        Ok(value)
    }

    fn convert(&self, instance: usize, ty: hir::TypeId, value: Value) -> Result<Value, Diagnostic> {
        let value = match (&self.program.module.types[ty.index()], value) {
            (hir::Type::Float(_), Value::Integer(value)) => Value::Float((value as f64).to_bits()),
            (hir::Type::Int { .. }, Value::Float(bits)) => {
                Value::Integer(f64::from_bits(bits) as u128)
            }
            (hir::Type::Char, Value::Integer(value)) => Value::Char(
                u32::try_from(value)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| invalid("late char 转换不是 Unicode scalar"))?,
            ),
            (hir::Type::Int { .. }, Value::Char(value)) => Value::Integer(value as u128),
            (_, value) => value,
        };
        self.normalize(instance, ty, value)
    }

    fn integer_width(&self, instance: usize, id: hir::TypeId) -> Option<shift::Width> {
        let key = self.program.ty(instance, id).ok()?;
        match self.program.world.universe.record(&key).ok()?.shape {
            Shape::Int { signed, bits } => Some(shift::Width { signed, bits }),
            _ => None,
        }
    }

    fn binary(
        &self,
        instance: usize,
        [ty, rhs_ty]: [hir::TypeId; 2],
        op: BinOp,
        a: Value,
        b: Value,
        rhs_location: hir::Location,
    ) -> Result<Value, Diagnostic> {
        if crate::semantics::comptime::eval::comparison::is_comparison(op) {
            return self.compare(instance, ty, op, &a, &b).map(Value::Bool);
        }
        let width = |id| self.integer_width(instance, id);
        match (a, b) {
            (Value::Integer(a), Value::Integer(b)) => {
                let lhs = width(ty).unwrap_or(shift::Width {
                    signed: false,
                    bits: 128,
                });
                let shift::Width { signed, bits } = lhs;
                let sign = |v| ((v << (128 - bits)) as i128) >> (128 - bits);
                let result = match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul => integer_arithmetic(op, [a, b], lhs)
                        .ok_or_else(|| integer_overflow(self.span(rhs_location)))?,
                    BinOp::Div | BinOp::Rem if b == 0 => {
                        return Err(integer_panic(op, self.span(rhs_location)));
                    }
                    BinOp::Div if signed => sign(a).wrapping_div(sign(b)) as u128,
                    BinOp::Rem if signed => sign(a).wrapping_rem(sign(b)) as u128,
                    BinOp::Div => a / b,
                    BinOp::Rem => a % b,
                    BinOp::BitAnd => a & b,
                    BinOp::BitOr => a | b,
                    BinOp::BitXor => a ^ b,
                    BinOp::Shl | BinOp::Shr => {
                        let rhs = width(rhs_ty).ok_or_else(|| invalid("late 移位量必须是整数"))?;
                        shift::apply(op, [a, b], [lhs, rhs])
                            .ok_or_else(|| integer_panic(op, self.span(rhs_location)))?
                    }
                    _ => return Err(invalid("无效 late 整数运算")),
                };
                Ok(Value::Integer(mask(result, bits)))
            }
            (Value::Float(a), Value::Float(b)) => {
                let (a, b) = (f64::from_bits(a), f64::from_bits(b));
                let v = match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => a / b,
                    BinOp::Rem => a % b,
                    _ => return Err(invalid("无效 late 浮点运算")),
                };
                Ok(Value::Float(v.to_bits()))
            }
            (Value::Bool(a), Value::Bool(b)) => match op {
                BinOp::And => Ok(Value::Bool(a && b)),
                BinOp::Or => Ok(Value::Bool(a || b)),
                _ => Err(invalid("无效 late 布尔运算")),
            },
            _ => Err(invalid("late 二元运算类型不匹配")),
        }
    }
}

fn mask(value: u128, bits: u16) -> u128 {
    if bits == 128 {
        value
    } else {
        value & ((1u128 << bits) - 1)
    }
}
fn budget() -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::ComptimeBudget,
        "late comptime 超过 fuel、heap 或深度预算",
        None,
    )
}
fn literal_value(literal: &hir::Literal) -> Result<Value, Diagnostic> {
    Ok(match literal {
        hir::Literal::Integer(v) => Value::Integer(*v),
        hir::Literal::Float(v) => Value::Float(*v),
        hir::Literal::Bool(v) => Value::Bool(*v),
        hir::Literal::Char(v) => Value::Char(*v),
        hir::Literal::String(v) => Value::String(v.clone()),
        _ => return Err(invalid("late 字节或 C 字符串不可发布")),
    })
}

/// 只消费本层的 break / continue。其它出口（例如 return）继续向外传播。
fn loop_exit(scope: hir::ScopeId, result: EvalResult<Value>) -> EvalResult<Option<Value>> {
    match result {
        Err(EvalError::Exit(hir::ExitTarget::Break(target), value)) if target == scope => {
            Ok(Some(value))
        }
        Err(EvalError::Exit(hir::ExitTarget::Continue(target), _)) if target == scope => Ok(None),
        Err(error) => Err(error),
        Ok(_) => Ok(None),
    }
}
fn assign_op(op: AssignOp) -> BinOp {
    match op {
        AssignOp::Add => BinOp::Add,
        AssignOp::Sub => BinOp::Sub,
        AssignOp::Mul => BinOp::Mul,
        AssignOp::Div => BinOp::Div,
        AssignOp::Rem => BinOp::Rem,
        AssignOp::BitAnd => BinOp::BitAnd,
        AssignOp::BitOr => BinOp::BitOr,
        AssignOp::BitXor => BinOp::BitXor,
        AssignOp::Shl => BinOp::Shl,
        AssignOp::Shr => BinOp::Shr,
        AssignOp::Assign => unreachable!(),
    }
}
