use super::super::body::{
    AggregateKind, BlockId, Callee, CheckOpKind, ConstId, ConstValue, Constant, GirBlock, GirBody,
    IntrinsicOp, LocalId, Operand, Place, Projection, Rvalue, SpawnTarget, Statement,
    StatementKind, Terminator,
};
use super::{
    ConcreteCall, Diagnostic, InstanceSummaryV1, MonoContext, MonoWorldV1, id, index, invalid,
    layout,
};
use crate::semantics::{Ty, comptime::eval::ConstantValue};

pub(super) fn types(
    context: &MonoContext<'_>,
    body: &mut GirBody,
    calls: &[ConcreteCall],
    layouts: &mut layout::Builder<'_, '_, '_>,
) -> Result<(), Diagnostic> {
    let mut overrides = vec![None; body.locals.len()];
    let owner = &context.module.owners[context.owner_of[body.owner.index()].expect("GIR owner")];
    for (index, local) in body.locals.iter().enumerate() {
        if local
            .hir_local
            .is_some_and(|local| context.module.local_static(owner, local).is_some())
        {
            overrides[index] = Some(layouts.address_type(local.ty)?);
        }
    }
    for statement in &body.statements {
        if let StatementKind::Assign(
            place,
            Rvalue::Intrinsic {
                op: IntrinsicOp::StaticRef(_),
                ..
            },
        ) = &statement.kind
        {
            overrides[place.local.index()] =
                Some(layouts.address_type(body.locals[place.local.index()].ty)?);
        }
    }
    for block in &body.blocks {
        if let Terminator::Call {
            destination, site, ..
        } = &block.terminator
            && destination.is_local()
            && let Ok(position) = calls.binary_search_by_key(site, |call| call.site)
        {
            overrides[destination.local.index()] = Some(crate::hir::TypeId(calls[position].result));
        }
    }
    body.signature.result = layouts.source(body.signature.result)?;
    for ty in &mut body.signature.parameters {
        *ty = layouts.source(*ty)?;
    }
    for (local, overridden) in body.locals.iter_mut().zip(overrides) {
        local.ty = match overridden {
            Some(ty) => ty,
            None => layouts.source(local.ty)?,
        };
    }
    for constant in &mut body.constants {
        constant.ty = layouts.source(constant.ty)?;
    }
    for copy in &mut body.large_copies {
        copy.ty = layouts.source(copy.ty)?;
    }
    for projection in &mut body.projections {
        match projection {
            Projection::Field { field_ty, .. }
            | Projection::TupleField { field_ty, .. }
            | Projection::OpaqueCast(field_ty) => *field_ty = layouts.source(*field_ty)?,
            _ => {}
        }
    }
    for statement in &mut body.statements {
        match &mut statement.kind {
            StatementKind::Assign(_, rvalue) => rvalue_types(rvalue, layouts)?,
            StatementKind::ValueAction { descriptor, .. }
            | StatementKind::ResourceAction { descriptor, .. } => {
                *descriptor = layouts.source(*descriptor)?;
            }
            StatementKind::GcWrite { value, .. } => operand_type(value, layouts)?,
            StatementKind::Atomic {
                pointer, operands, ..
            } => {
                if let Some(pointer) = pointer {
                    operand_type(pointer, layouts)?;
                }
                for operand in operands {
                    operand_type(operand, layouts)?;
                }
            }
            StatementKind::Volatile { pointer, value, .. } => {
                operand_type(pointer, layouts)?;
                if let Some(value) = value {
                    operand_type(value, layouts)?;
                }
            }
            _ => {}
        }
    }
    for block in &mut body.blocks {
        match &mut block.terminator {
            Terminator::Call { callee, args, .. } => {
                callee_type(callee, layouts)?;
                for operand in args {
                    operand_type(operand, layouts)?;
                }
            }
            Terminator::SwitchInt { value, .. } | Terminator::Panic { payload: value, .. } => {
                operand_type(value, layouts)?
            }
            _ => {}
        }
    }
    Ok(())
}

fn rvalue_types(
    value: &mut Rvalue,
    layouts: &mut layout::Builder<'_, '_, '_>,
) -> Result<(), Diagnostic> {
    match value {
        Rvalue::Use(value)
        | Rvalue::UnaryOp { operand: value, .. }
        | Rvalue::Repeat { operand: value, .. } => operand_type(value, layouts)?,
        Rvalue::BinaryOp { left, right, .. } | Rvalue::Compare { left, right, .. } => {
            operand_type(left, layouts)?;
            operand_type(right, layouts)?;
        }
        Rvalue::CheckedOp { kind, operands, .. } => {
            if let CheckOpKind::Division { ty } | CheckOpKind::Shift { ty } = kind {
                *ty = layouts.source(*ty)?;
            }
            for operand in operands {
                operand_type(operand, layouts)?;
            }
        }
        Rvalue::Aggregate { kind, operands } => {
            if let AggregateKind::Array(ty)
            | AggregateKind::Adt { ty, .. }
            | AggregateKind::Union { ty, .. } = kind
            {
                *ty = layouts.source(*ty)?;
            }
            for operand in operands {
                operand_type(operand, layouts)?;
            }
        }
        Rvalue::Cast { operand, ty, .. } | Rvalue::DynErase { operand, ty } => {
            *ty = layouts.source(*ty)?;
            operand_type(operand, layouts)?;
        }
        Rvalue::AllocObject { ty, operands } => {
            *ty = layouts.source(*ty)?;
            for operand in operands {
                operand_type(operand, layouts)?;
            }
        }
        Rvalue::AllocArray { element, length } => {
            *element = layouts.source(*element)?;
            operand_type(length, layouts)?;
        }
        Rvalue::FunctionValue(candidate) => {
            candidate.signature = layouts.source(candidate.signature)?
        }
        Rvalue::Intrinsic {
            op,
            operands,
            types,
        } => {
            for ty in types {
                *ty = layouts.source(*ty)?;
            }
            for operand in operands {
                operand_type(operand, layouts)?;
            }
            if let IntrinsicOp::Spawn(SpawnTarget::Callee { callee, .. }) = op {
                callee_type(callee, layouts)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn operand_type(
    operand: &mut Operand,
    layouts: &mut layout::Builder<'_, '_, '_>,
) -> Result<(), Diagnostic> {
    if let Operand::Function(candidate) = operand {
        candidate.signature = layouts.source(candidate.signature)?;
    }
    Ok(())
}

fn callee_type(
    callee: &mut Callee,
    layouts: &mut layout::Builder<'_, '_, '_>,
) -> Result<(), Diagnostic> {
    if let Callee::Value(operand) = callee {
        operand_type(operand, layouts)?;
    }
    Ok(())
}

pub(super) fn constants(
    context: &MonoContext<'_>,
    world: &MonoWorldV1,
    instance: &InstanceSummaryV1,
    body: &mut GirBody,
) -> Result<(), Diagnostic> {
    if context.module.definitions[body.owner.index()].kind == crate::hir::DefinitionKind::Constant {
        let value = definition_value(context, world, instance, body.owner, body.signature.result)?;
        constant_body(body, value);
        return Ok(());
    }
    for statement in &mut body.statements {
        if let StatementKind::Assign(_, Rvalue::Repeat { count, .. }) = &mut statement.kind {
            let length = context
                .semantic_length(count)?
                .substitute(&instance.substitutions);
            *count = crate::hir::ArrayLength::Known(
                length
                    .known()
                    .ok_or_else(|| invalid("重复数组长度尚未实例化"))?,
            );
        }
    }
    for constant in &mut body.constants {
        if let ConstValue::Associated {
            definition,
            self_ty,
            interface,
        } = &constant.value
        {
            let self_ty = context.type_at(*self_ty, &instance.substitutions)?;
            let interface = context
                .semantic_trait(interface)?
                .substitute(&instance.substitutions);
            let (_, value) = context.model.associated_constant_value(
                &self_ty,
                &interface,
                &context.module.definitions[definition.index()].name,
            )?;
            let ty = context.type_at(constant.ty, &instance.substitutions)?;
            constant.value = early_value(context, value, &ty)?;
            continue;
        }
        if let ConstValue::Parameter(ty) = constant.value {
            let Ty::Const(value) = context.type_at(ty, &instance.substitutions)? else {
                return Err(invalid("comptime 参数没有常量绑定"));
            };
            constant.value = ConstValue::Integer(u128::from(
                value
                    .known()
                    .ok_or_else(|| invalid("comptime 参数尚未实例化"))?,
            ));
            continue;
        }
        let ConstValue::Definition(definition) = constant.value else {
            continue;
        };
        constant.value = definition_value(context, world, instance, definition, constant.ty)?;
    }
    Ok(())
}

fn constant_body(body: &mut GirBody, value: ConstValue) {
    let source = body.blocks[body.entry.index()].source.clone();
    body.locals.truncate(1);
    body.blocks = vec![GirBlock {
        statements: 0..2,
        terminator: Terminator::Return,
        source: source.clone(),
        predecessors: 0..0,
        cleanup: false,
    }];
    body.statements = vec![
        Statement {
            kind: StatementKind::StorageLive(LocalId(0)),
            source: source.clone(),
        },
        Statement {
            kind: StatementKind::Assign(
                Place::local(LocalId(0)),
                Rvalue::Use(Operand::Constant(ConstId(0))),
            ),
            source,
        },
    ];
    body.constants = vec![Constant {
        ty: body.signature.result,
        value,
    }];
    body.predecessors.clear();
    body.projections.clear();
    body.cleanup_regions.clear();
    body.exit_records.clear();
    body.safepoints.clear();
    body.no_safepoint_regions.clear();
    body.select_cases.clear();
    body.expression_locals.fill(None);
    body.match_leaves.clear();
    body.large_copies.clear();
    body.signature.effects = 0;
    body.flags = 0;
    body.entry = BlockId(0);
}

fn definition_value(
    context: &MonoContext<'_>,
    world: &MonoWorldV1,
    instance: &InstanceSummaryV1,
    definition: crate::hir::DefId,
    ty: crate::hir::TypeId,
) -> Result<ConstValue, Diagnostic> {
    let source =
        context.definition_ref[definition.index()].ok_or_else(|| invalid("常量缺少已解析定义"))?;
    if let Some(value) = context
        .checked
        .early_constants
        .constants
        .iter()
        .find(|entry| {
            index(entry.key.module) == source.module
                && entry.key.item == source.item.0
                && entry.key.expr == u32::MAX
        })
        .map(|entry| &entry.value)
    {
        let ty = context.type_at(ty, &instance.substitutions)?;
        return early_value(context, value, &ty);
    }
    let target = instance
        .functions
        .iter()
        .find(|function| function.definition == definition.0)
        .map(|function| function.instance)
        .or_else(|| {
            world
                .instances
                .iter()
                .find(|instance| instance.definition == definition.0)
                .map(|instance| crate::mono::digest_of(&instance.mono_key))
        })
        .ok_or_else(|| invalid("常量定义没有闭合实例"))?;
    let owner = context
        .module
        .owners
        .iter()
        .find(|owner| owner.definition == definition)
        .ok_or_else(|| invalid("late 常量没有冻结 owner"))?;
    let result = world
        .late
        .results
        .iter()
        .find(|result| result.key.instance == target && result.key.expression == owner.body.0)
        .ok_or_else(|| {
            invalid(&format!(
                "常量 `{}` 缺少 EarlyConst/LateConst 已求值结果",
                context.module.definitions[definition.index()].name
            ))
        })?;
    Ok(late_value(&result.value))
}

fn early_value(
    context: &MonoContext<'_>,
    value: &ConstantValue,
    ty: &Ty,
) -> Result<ConstValue, Diagnostic> {
    Ok(match value {
        ConstantValue::Unit => ConstValue::Unit,
        ConstantValue::Int(value) => {
            let mut value = u128::from_le_bytes(value.to_le_bytes());
            if let Ty::Int { bits, .. } = ty
                && *bits < 128
            {
                value &= (1u128 << bits) - 1;
            }
            ConstValue::Integer(value)
        }
        ConstantValue::Bool(value) => ConstValue::Bool(*value),
        ConstantValue::Float(value) => ConstValue::Float(*value),
        ConstantValue::Float32(value) => {
            ConstValue::Float(f64::from(f32::from_bits(*value)).to_bits())
        }
        ConstantValue::String(value) => ConstValue::String(value.clone()),
        ConstantValue::Type(ty) => ConstValue::Type(crate::hash::hash_domain(
            "gugu-mono-v1",
            &context.encode_type(ty)?,
        )),
        ConstantValue::Array(values) | ConstantValue::Tuple(values) => {
            let types = match ty {
                Ty::Array(element, _) => vec![(**element).clone(); values.len()],
                Ty::Tuple(types) => types.clone(),
                _ => return Err(invalid("早期聚合常量的已检查类型不匹配")),
            };
            let values = values
                .iter()
                .zip(&types)
                .map(|(value, ty)| early_value(context, value, ty))
                .collect::<Result<_, _>>()?;
            ConstValue::Aggregate(values)
        }
        ConstantValue::Struct(values) => {
            let variants = context
                .model
                .variants(ty)
                .ok_or_else(|| invalid("结构体常量缺少已检查字段"))?;
            let fields = variants
                .first()
                .ok_or_else(|| invalid("结构体常量没有字段布局"))?;
            ConstValue::Aggregate(
                fields
                    .fields
                    .iter()
                    .map(|field| {
                        let value = values
                            .get(&field.name)
                            .ok_or_else(|| invalid("结构体常量缺少字段值"))?;
                        early_value(context, value, &field.ty)
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        ConstantValue::ParsedSource(_)
        | ConstantValue::ResultOk(_)
        | ConstantValue::ResultErr(_) => {
            return Err(invalid("源码展开域的值不能进入运行时 GIR"));
        }
    })
}

pub(super) fn late(
    mono: &MonoWorldV1,
    instance: &InstanceSummaryV1,
    body: &mut GirBody,
) -> Result<(), Diagnostic> {
    let digest = crate::mono::digest_of(&instance.mono_key);
    for statement in &mut body.statements {
        let StatementKind::Assign(place, rvalue) = &mut statement.kind else {
            continue;
        };
        let Rvalue::Use(Operand::LateConstRef { expression }) = rvalue else {
            continue;
        };
        let result = mono
            .late
            .results
            .iter()
            .find(|result| result.key.instance == digest && result.key.expression == *expression)
            .ok_or_else(|| invalid("具体 GIR 的 late 引用没有冻结结果"))?;
        let constant = ConstId(id(body.constants.len()));
        body.constants.push(Constant {
            ty: body.locals[place.local.index()].ty,
            value: late_value(&result.value),
        });
        *rvalue = Rvalue::Use(Operand::Constant(constant));
    }
    Ok(())
}

fn late_value(value: &crate::late::Value) -> ConstValue {
    use crate::late::Value;
    match value {
        Value::Unit => ConstValue::Unit,
        Value::Bool(value) => ConstValue::Bool(*value),
        Value::Char(value) => ConstValue::Char(*value),
        Value::Integer(value) => ConstValue::Integer(*value),
        Value::Float(value) => ConstValue::Float(*value),
        Value::Type(value) => ConstValue::Type(*value),
        Value::String(value) => ConstValue::String(value.clone()),
        Value::Aggregate(values) => ConstValue::Aggregate(values.iter().map(late_value).collect()),
        Value::Range(start, end) => ConstValue::Aggregate(vec![
            ConstValue::Integer(u128::from_le_bytes(start.to_le_bytes())),
            ConstValue::Integer(u128::from_le_bytes(end.to_le_bytes())),
        ]),
    }
}
