use super::*;
use crate::semantics::{
    model::{MemoryIntrinsic, PlatformIntrinsic, RuntimeMachineIntrinsic},
    output::ReflectionKind,
};

/// 平台原语在 HIR 的效果集合。
///
/// 每个原语都跨越 runtime 边界，因此必然带 `UNSAFE` 与 `FOREIGN`；`wait` 会睡眠并可能被取消，
/// 额外带 `SUSPEND`。改变 range 或字状态的原语带 `WRITE`，只读查询只带 `READ`。
fn platform_effects(kind: PlatformIntrinsic) -> u32 {
    let mut bits = hir::Effects::UNSAFE | hir::Effects::FOREIGN;
    if kind.blocking() {
        bits |= hir::Effects::SUSPEND;
    }
    if kind.mutating() {
        bits |= hir::Effects::WRITE;
    } else {
        bits |= hir::Effects::READ;
    }
    hir::Effects::new(bits).0
}

/// runtime 机器原语在 HIR 的效果集合。
///
/// 每个原语都跨越 runtime 机器边界，必然带 `UNSAFE` 与 `FOREIGN`；`report_write` 写文件描述符，
/// 额外带 `WRITE`。它们都在登记片段内部完成控制转移与阻塞，不进入挂起协议，因此不带 `SUSPEND`。
fn runtime_machine_effects(kind: RuntimeMachineIntrinsic) -> u32 {
    if kind.is_buffer() {
        let effect = if kind == RuntimeMachineIntrinsic::AllocBytes {
            hir::Effects::ALLOCATE | hir::Effects::SAFEPOINT | hir::Effects::WRITE
        } else {
            hir::Effects::READ
        };
        return hir::Effects::new(hir::Effects::UNSAFE | effect).0;
    }
    if kind.is_atomic() {
        let access = match kind {
            RuntimeMachineIntrinsic::AtomicLoadAcquire | RuntimeMachineIntrinsic::AtomicLoad(_) => {
                hir::Effects::READ
            }
            RuntimeMachineIntrinsic::AtomicStoreRelease
            | RuntimeMachineIntrinsic::AtomicStore(_) => hir::Effects::WRITE,
            _ => hir::Effects::READ | hir::Effects::WRITE,
        };
        return hir::Effects::new(hir::Effects::UNSAFE | access).0;
    }
    let mut bits = hir::Effects::UNSAFE | hir::Effects::FOREIGN;
    if matches!(
        kind,
        RuntimeMachineIntrinsic::ReportWrite | RuntimeMachineIntrinsic::StackCopyRaw
    ) {
        bits |= hir::Effects::WRITE;
    }
    hir::Effects::new(bits).0
}

fn concurrency_builtin(ty: &Ty, name: &str) -> Option<hir::Builtin> {
    match (ty, name) {
        (Ty::Chan(_), "send") => Some(hir::Builtin::ChanSend),
        (Ty::Chan(_), "recv") => Some(hir::Builtin::ChanRecv),
        (Ty::Chan(_), "try_send") => Some(hir::Builtin::ChanTrySend),
        (Ty::Chan(_), "try_recv") => Some(hir::Builtin::ChanTryRecv),
        (Ty::Chan(_), "close") => Some(hir::Builtin::ChanClose),
        (Ty::Join(_), "wait") => Some(hir::Builtin::JoinWait),
        _ => None,
    }
}

fn concurrency_effects(operation: hir::Builtin) -> u32 {
    if matches!(
        operation,
        hir::Builtin::ChanTrySend | hir::Builtin::ChanTryRecv
    ) {
        hir::Effects::READ | hir::Effects::WRITE
    } else {
        hir::Effects::SAFEPOINT | hir::Effects::SUSPEND | hir::Effects::READ | hir::Effects::WRITE
    }
}

impl BodyBuilder<'_, '_, '_, '_> {
    pub(super) fn call(
        &mut self,
        source: ast::ExprId,
        id: hir::ExprId,
        callee: ast::ExprId,
        result_ty: &Ty,
        arguments: ast::AstRange<ast::ExprId>,
        spawn: bool,
    ) -> Result<(hir::ExprKind, u32), Diagnostic> {
        let arguments: Vec<_> = arguments
            .as_slice(&self.arena().expr_ids)
            .iter()
            .copied()
            .filter(|&argument| {
                self.compiler.model.modules[self.module]
                    .configured
                    .expr_active(argument)
            })
            .collect();
        if let Some(embed_literal) = self.facts.plan(
            &self.facts.body.embed_literals,
            super::super::PlanKind::EmbedLiteral,
            callee.0,
        ) {
            self.expression_map[callee.0 as usize] = Some(id);
            return Ok((
                hir::ExprKind::Literal(hir::Literal::Bytes(embed_literal.bytes.clone())),
                0,
            ));
        }
        if let Some(source_literal) = self.facts.plan(
            &self.facts.body.source_literals,
            super::super::PlanKind::SourceLiteral,
            callee.0,
        ) {
            self.expression_map[callee.0 as usize] = Some(id);
            let literal = match source_literal.kind {
                crate::semantics::output::SourceField::File => {
                    hir::Literal::String(source_literal.file.clone())
                }
                crate::semantics::output::SourceField::Line => {
                    hir::Literal::Integer(u128::from(source_literal.line))
                }
                crate::semantics::output::SourceField::Column => {
                    hir::Literal::Integer(u128::from(source_literal.column))
                }
                crate::semantics::output::SourceField::Caller => {
                    return self.caller_construct(source_literal);
                }
            };
            return Ok((hir::ExprKind::Literal(literal), 0));
        }
        if let Some(operation) = self.facts.plan(
            &self.facts.body.memory_operations,
            super::super::PlanKind::MemoryOperation,
            callee.0,
        ) {
            let mut values = Vec::new();
            if matches!(
                operation.kind,
                MemoryIntrinsic::UninitAsPtr | MemoryIntrinsic::AssumeInit
            ) && operation.arguments.is_empty()
                || operation.kind == MemoryIntrinsic::UninitWrite && operation.arguments.len() == 1
                || matches!(operation.kind, MemoryIntrinsic::ArenaAlloc { .. })
                    && operation.arguments.len() == 1
            {
                values.push(self.receiver(callee)?);
            }
            for &argument in &operation.arguments {
                values.push(self.expression(argument)?);
            }
            let types = vec![
                self.type_id(&operation.value)?,
                self.type_id(&operation.result)?,
            ];
            self.expression_map[callee.0 as usize] = Some(id);
            let effects = memory_effects(operation.kind);
            return Ok((
                hir::ExprKind::Intrinsic {
                    operation: hir::Builtin::Memory(operation.kind),
                    arguments: self.expression_list(values)?,
                    types,
                    field: None,
                },
                effects,
            ));
        }
        if let Some(operation) = self.facts.plan(
            &self.facts.body.runtime_operations,
            super::super::PlanKind::RuntimeOperation,
            callee.0,
        ) {
            let destination = self.expression(operation.arguments[0])?;
            let value = self.expression(operation.arguments[1])?;
            let types = vec![self.type_id(&operation.ty)?];
            self.expression_map[usize::try_from(callee.0).expect("表达式下标")] = Some(id);
            return Ok((
                hir::ExprKind::Intrinsic {
                    operation: hir::Builtin::Runtime(operation.kind),
                    arguments: self.expression_list([destination, value])?,
                    types,
                    field: None,
                },
                hir::Effects::WRITE,
            ));
        }
        if let Some(operation) = self.facts.plan(
            &self.facts.body.platform_operations,
            super::super::PlanKind::PlatformOperation,
            callee.0,
        ) {
            // 平台原语的实参已经由 checker 定型；这里只按顺序降级，保持求值顺序。
            let mut arguments = Vec::with_capacity(operation.arguments.len());
            for &argument in &operation.arguments {
                arguments.push(self.expression(argument)?);
            }
            let types = vec![self.type_id(&operation.ty)?];
            self.expression_map[usize::try_from(callee.0).expect("表达式下标")] = Some(id);
            return Ok((
                hir::ExprKind::Intrinsic {
                    operation: hir::Builtin::Platform(operation.kind),
                    arguments: self.expression_list(arguments)?,
                    types,
                    field: None,
                },
                platform_effects(operation.kind),
            ));
        }
        if let Some(operation) = self.facts.plan(
            &self.facts.body.runtime_machine_operations,
            super::super::PlanKind::RuntimeMachineOperation,
            callee.0,
        ) {
            // runtime 机器原语的实参已经由 checker 定型；这里只按顺序降级，保持求值顺序。
            let mut arguments = Vec::with_capacity(operation.arguments.len());
            for &argument in &operation.arguments {
                arguments.push(self.expression(argument)?);
            }
            let types = vec![self.type_id(&operation.ty)?];
            self.expression_map[usize::try_from(callee.0).expect("表达式下标")] = Some(id);
            return Ok((
                hir::ExprKind::Intrinsic {
                    operation: hir::Builtin::RuntimeMachine(operation.kind),
                    arguments: self.expression_list(arguments)?,
                    types,
                    field: None,
                },
                runtime_machine_effects(operation.kind),
            ));
        }
        if let Some(reflection) = self.facts.plan(
            &self.facts.body.reflections,
            super::super::PlanKind::Reflection,
            callee.0,
        ) {
            let (operation, ty) = match &reflection.kind {
                ReflectionKind::Is(ty) => (hir::Builtin::Is, Some(ty)),
                ReflectionKind::Downcast(ty) => (hir::Builtin::Downcast, Some(ty)),
                ReflectionKind::DowncastCopy(ty) => (hir::Builtin::DowncastCopy, Some(ty)),
                ReflectionKind::TypeName => (hir::Builtin::TypeName, None),
                ReflectionKind::TypeAsInt => (hir::Builtin::TypeAsInt, None),
                ReflectionKind::TypeId(_) | ReflectionKind::TypeIdCount => {
                    return Err(self.error("类型反射原语误用为实例调用"));
                }
            };
            let receiver = self.receiver(callee)?;
            let types = ty
                .map(|ty| self.type_id(ty))
                .transpose()?
                .into_iter()
                .collect();
            self.expression_map[callee.0 as usize] = Some(id);
            let effects = if operation == hir::Builtin::DowncastCopy {
                hir::Effects::READ | hir::Effects::WRITE | hir::Effects::ALLOCATE
            } else {
                hir::Effects::READ
            };
            return Ok((
                hir::ExprKind::Intrinsic {
                    operation,
                    arguments: self.expression_list([receiver])?,
                    types,
                    field: None,
                },
                effects,
            ));
        }
        if let Some(result) = self.concurrency_method_call(id, callee, &arguments)? {
            return Ok(result);
        }
        if let ast::ExprKind::Path(path) = self.arena().exprs[callee.0 as usize].kind {
            let names = self.compiler.model.path(self.module, path);
            if names == ["panic"] {
                let values = arguments
                    .iter()
                    .map(|&argument| self.expression(argument))
                    .collect::<Result<Vec<_>, _>>()?;
                self.expression_map[callee.0 as usize] = Some(id);
                return Ok((
                    hir::ExprKind::Intrinsic {
                        operation: hir::Builtin::Panic,
                        arguments: self.expression_list(values)?,
                        types: Vec::new(),
                        field: None,
                    },
                    hir::Effects::PANIC,
                ));
            }
            // 构造器没有独立的 callee 值。已有检查过的调用目标时，即使结果类型
            // 恰好与同名构造器吻合，也不能在 lowering 时丢掉这次调用。
            if self.facts.ty(callee).is_none()
                && let Some((ty, constructor)) = self.compiler.model.constructor_at(
                    self.module,
                    path,
                    &names,
                    Some(result_ty),
                )?
            {
                let mut values = Vec::with_capacity(arguments.len());
                for (&argument, field) in arguments.iter().zip(&constructor.fields) {
                    let value = self.expression(argument)?;
                    self.coerce(value, self.ty(argument)?, &field.ty)?;
                    values.push(value);
                }
                self.expression_map[callee.0 as usize] = Some(id);
                if spawn {
                    let ty = self.type_id(&ty)?;
                    return Ok((
                        hir::ExprKind::SpawnCall {
                            target: hir::CallTarget::Constructor {
                                ty,
                                variant: checked_id(constructor.index)?,
                            },
                            receiver: None,
                            arguments: self.expression_list(values)?,
                        },
                        hir::Effects::ALLOCATE | hir::Effects::SAFEPOINT,
                    ));
                }
                let start = checked_id(self.output.fields.len())?;
                for (index, value) in values.into_iter().enumerate() {
                    self.output.fields.push(hir::FieldValue {
                        field: checked_id(index)?,
                        value,
                    });
                }
                return Ok((
                    hir::ExprKind::Construct {
                        variant: checked_id(constructor.index)?,
                        fields: start..checked_id(self.output.fields.len())?,
                    },
                    0,
                ));
            }
        }
        if let Some(receiver) = self.array_slice_len_receiver(callee, &arguments)? {
            self.expression_map[callee.0 as usize] = Some(id);
            return Ok((
                hir::ExprKind::Intrinsic {
                    operation: hir::Builtin::Len,
                    arguments: self.expression_list([receiver])?,
                    types: Vec::new(),
                    field: None,
                },
                hir::Effects::READ,
            ));
        }
        let selected = if self.arena().may_dispatch_method(callee)
            && self.indexed_variant_receiver(callee).is_none()
        {
            self.selected_dispatch(callee, None, None)?
        } else {
            None
        };
        let (target, receiver) = if let Some(dispatch) = selected {
            let receiver = if self.output.dispatches[dispatch as usize].implicit_receiver {
                Some(self.receiver(callee)?)
            } else {
                None
            };
            self.expression_map[callee.0 as usize] = Some(id);
            (hir::CallTarget::Dispatch(dispatch), receiver)
        } else {
            (hir::CallTarget::Value(self.expression(callee)?), None)
        };
        let mut values = Vec::with_capacity(arguments.len());
        for &argument in &arguments {
            values.push(self.expression(argument)?);
        }
        /* #[track_caller] 目标追加调用点隐藏实参：直调走 Value 目标（callee 是
        Resolved(Def) 的静态可解值），派发目标读 dispatch.function。*/
        let track_caller = match target {
            hir::CallTarget::Dispatch(dispatch) => {
                self.output.dispatches[dispatch as usize].function
            }
            hir::CallTarget::Value(expression) => {
                match self.expressions[expression.index()].as_ref() {
                    Some(hir::Expression {
                        kind: hir::ExprKind::Resolved(hir::Res::Def(definition)),
                        ..
                    }) => Some(*definition),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(definition) = track_caller
            && self.compiler.output.definitions[definition.index()].track_caller
        {
            self.caller_arguments(&mut values, callee)?;
        }
        let supplied = arguments.len() + usize::from(receiver.is_some());
        let effects = self.call_plans(source, callee, id, supplied)?;
        let arguments = self.expression_list(values)?;
        Ok((
            if spawn {
                hir::ExprKind::SpawnCall {
                    target,
                    receiver,
                    arguments,
                }
            } else {
                hir::ExprKind::Call {
                    target,
                    receiver,
                    arguments,
                }
            },
            effects,
        ))
    }

    fn concurrency_method_call(
        &mut self,
        id: hir::ExprId,
        callee: ast::ExprId,
        arguments: &[ast::ExprId],
    ) -> Result<Option<(hir::ExprKind, u32)>, Diagnostic> {
        let Some(operation) = self.concurrency_operation(callee) else {
            return Ok(None);
        };
        let mut values = Vec::with_capacity(arguments.len() + 1);
        values.push(self.receiver(callee)?);
        for &argument in arguments {
            values.push(self.expression(argument)?);
        }
        self.expression_map[callee.0 as usize] = Some(id);
        Ok(Some((
            hir::ExprKind::Intrinsic {
                operation,
                arguments: self.expression_list(values)?,
                types: Vec::new(),
                field: None,
            },
            concurrency_effects(operation),
        )))
    }

    fn concurrency_operation(&self, callee: ast::ExprId) -> Option<hir::Builtin> {
        match self.arena().exprs[callee.0 as usize].kind {
            ast::ExprKind::Field { base, name } => {
                let name = self.compiler.model.name(self.module, name);
                concurrency_builtin(self.facts.ty(base)?, name)
            }
            ast::ExprKind::Path(path) => {
                let segments = self.arena().paths[path.0 as usize]
                    .segments
                    .as_slice(&self.arena().segments);
                if segments.len() != 2 {
                    return None;
                }
                let names = self.compiler.model.path(self.module, path);
                let local = *self.names.get(names[0])?;
                let receiver_ty = &self.facts.body.slots
                    [self.local_sources[local.index()].expect("source local")];
                concurrency_builtin(receiver_ty, names[1])
            }
            ast::ExprKind::TypeApp { base, .. } | ast::ExprKind::Paren(base) => {
                self.concurrency_operation(base)
            }
            _ => None,
        }
    }

    pub(in super::super) fn coerce(
        &mut self,
        value: hir::ExprId,
        source: &Ty,
        target: &Ty,
    ) -> Result<(), Diagnostic> {
        if source == target {
            return Ok(());
        }
        let target_id = self.type_id(target)?;
        if *source == Ty::Never {
            self.adjustments[value.index()].push(hir::Adjustment::NeverTo(target_id));
        } else if matches!((source.strip_refs(), target), (Ty::Array(_, _), Ty::Ref(inner)) if matches!(&**inner, Ty::Slice(_)))
        {
            self.adjustments[value.index()].push(hir::Adjustment::ArrayToSlice(target_id));
            self.expressions[value.index()]
                .as_mut()
                .expect("已形成实参")
                .effects
                .0 |= hir::Effects::ALLOCATE | hir::Effects::SAFEPOINT;
        } else {
            return Ok(());
        }
        self.output.expression_types[value.index()] = target_id;
        Ok(())
    }

    pub(super) fn intrinsic(
        &mut self,
        kind: ast::IntrinsicKind,
        types: ast::AstRange<ast::GenericArg>,
        arguments: ast::AstRange<ast::ExprId>,
        field: Option<crate::intern::Symbol>,
    ) -> Result<hir::ExprKind, Diagnostic> {
        let formed = types
            .as_slice(&self.arena().generic_args)
            .iter()
            .map(|&argument| self.compiler.model.form_argument(self.module, argument))
            .collect::<Result<Vec<_>, _>>()?;
        let field = field
            .map(|name| {
                let ty = formed
                    .first()
                    .ok_or_else(|| self.error("offset_of 没有类型参数"))?;
                self.compiler
                    .model
                    .find_field(ty, self.compiler.model.name(self.module, name))
                    .map(|(index, _, _)| checked_id(index))
                    .ok_or_else(|| self.error("offset_of 没有已解析字段"))?
            })
            .transpose()?;
        let types = formed
            .iter()
            .map(|ty| self.type_id(ty))
            .collect::<Result<Vec<_>, _>>()?;
        let operation = match kind {
            ast::IntrinsicKind::SizeOf => hir::Builtin::SizeOf,
            ast::IntrinsicKind::AlignOf => hir::Builtin::AlignOf,
            ast::IntrinsicKind::TypeId => hir::Builtin::TypeId,
            ast::IntrinsicKind::OffsetOf => hir::Builtin::OffsetOf,
            ast::IntrinsicKind::TypeIdCount => hir::Builtin::TypeIdCount,
            ast::IntrinsicKind::Chan => hir::Builtin::Chan,
        };
        Ok(hir::ExprKind::Intrinsic {
            operation,
            arguments: self.lower_arguments(arguments)?,
            types,
            field,
        })
    }

    pub(in super::super) fn assembly(
        &mut self,
        source: ast::ExprId,
    ) -> Result<hir::ExprKind, Diagnostic> {
        let plan = self
            .facts
            .plan(
                &self.facts.body.assembly,
                super::super::PlanKind::Assembly,
                source.0,
            )
            .ok_or_else(|| self.error("汇编缺少已检查计划"))?;
        let mut operands = Vec::with_capacity(plan.operands.len());
        for operand in &plan.operands {
            operands.push(hir::AssemblyOperand {
                register: operand.register,
                direction: operand.direction,
                value: self.expression(operand.expression)?,
            });
        }
        let id = checked_id(self.output.assembly.len())?;
        self.output.assembly.push(hir::Assembly {
            template: plan.template.clone(),
            context: plan.context,
            operands,
            clobbers: plan.clobbers,
            stack_reserve: plan.stack_reserve,
        });
        Ok(hir::ExprKind::Assembly(id))
    }

    fn array_slice_len_receiver(
        &mut self,
        callee: ast::ExprId,
        arguments: &[ast::ExprId],
    ) -> Result<Option<hir::ExprId>, Diagnostic> {
        if !self.is_array_slice_len(callee, arguments) {
            return Ok(None);
        }
        if self.path_len_is_ufcs(callee) {
            let receiver = arguments
                .first()
                .copied()
                .ok_or_else(|| self.error("len 需要接收者实参"))?;
            return Ok(Some(self.expression(receiver)?));
        }
        Ok(Some(self.receiver(callee)?))
    }

    fn is_array_slice_len(&self, callee: ast::ExprId, arguments: &[ast::ExprId]) -> bool {
        match self.arena().exprs[callee.0 as usize].kind {
            ast::ExprKind::Field { base, name } => {
                self.is_len_name(name) && self.facts.ty(base).is_some_and(Self::is_len_self)
            }
            ast::ExprKind::Path(path) => self.path_is_array_slice_len(path, arguments),
            ast::ExprKind::TypeApp { base, .. } | ast::ExprKind::Paren(base) => {
                self.is_array_slice_len(base, arguments)
            }
            _ => false,
        }
    }

    fn path_len_is_ufcs(&self, callee: ast::ExprId) -> bool {
        let ast::ExprKind::Path(path) = self.arena().exprs[callee.0 as usize].kind else {
            return false;
        };
        self.arena().paths[path.0 as usize]
            .segments
            .as_slice(&self.arena().segments)
            .last()
            .is_some_and(|segment| segment.colon)
    }

    fn path_is_array_slice_len(&self, path: ast::PathId, arguments: &[ast::ExprId]) -> bool {
        let segments = self.arena().paths[path.0 as usize]
            .segments
            .as_slice(&self.arena().segments);
        let Some(last) = segments.last() else {
            return false;
        };
        if !self.is_len_name(last.name) || segments.len() < 2 {
            return false;
        }
        if last.colon {
            return arguments
                .first()
                .and_then(|&argument| self.facts.ty(argument))
                .is_some_and(Self::is_len_self);
        }
        self.path_prefix_is_len_self(&segments[..segments.len() - 1])
    }

    fn path_prefix_is_len_self(&self, prefix: &[ast::PathSegment]) -> bool {
        let Some(first) = prefix.first() else {
            return false;
        };
        let first_name = self.compiler.model.name(self.module, first.name);
        if let Some(&local) = self.names.get(first_name) {
            let source = self.local_sources[local.index()].expect("source local");
            let mut ty = self.facts.body.slots[source].clone();
            for segment in &prefix[1..] {
                let name = self.compiler.model.name(self.module, segment.name);
                let Some((_, field, _)) = self.compiler.model.find_field(&ty, name) else {
                    return false;
                };
                ty = field;
            }
            return Self::is_len_self(&ty);
        }
        let names: Vec<_> = prefix
            .iter()
            .map(|segment| self.compiler.model.name(self.module, segment.name))
            .collect();
        self.compiler
            .model
            .resolve(self.module, &names)
            .and_then(|definition| self.compiler.model.value_type(definition))
            .is_ok_and(|ty| Self::is_len_self(&ty))
    }

    fn is_len_name(&self, name: crate::intern::Symbol) -> bool {
        self.compiler.model.name(self.module, name) == "len"
    }

    fn is_len_self(ty: &Ty) -> bool {
        matches!(ty.strip_refs(), Ty::Array(_, _) | Ty::Slice(_))
    }

    /// `std.src.caller()`：track_caller owner 读隐藏形参，普通 owner 折叠为
    /// 调用点常量；`Construct` 直接产 `Location` 值。
    fn caller_construct(
        &mut self,
        literal: &crate::semantics::output::SourceLiteral,
    ) -> Result<(hir::ExprKind, u32), Diagnostic> {
        let span = self.arena().exprs[literal.expression.0 as usize]
            .span
            .clone();
        let mut fields = Vec::with_capacity(3);
        if let Some(locals) = self.caller_params_locals() {
            for local in locals {
                let ty = self.output.locals[local.index()].ty;
                fields.push(self.caller_arg(
                    ty,
                    hir::ExprKind::Resolved(hir::Res::Local(local)),
                    &span,
                )?);
            }
        } else {
            let string = self.type_id(&Ty::String)?;
            let int = self.type_id(&Ty::int())?;
            fields.push(self.caller_arg(
                string,
                hir::ExprKind::Literal(hir::Literal::String(literal.file.clone())),
                &span,
            )?);
            fields.push(self.caller_arg(
                int,
                hir::ExprKind::Literal(hir::Literal::Integer(u128::from(literal.line))),
                &span,
            )?);
            fields.push(self.caller_arg(
                int,
                hir::ExprKind::Literal(hir::Literal::Integer(u128::from(literal.column))),
                &span,
            )?);
        }
        let start = checked_id(self.output.fields.len())?;
        for (index, value) in fields.into_iter().enumerate() {
            self.output.fields.push(hir::FieldValue {
                field: checked_id(index)?,
                value,
            });
        }
        Ok((
            hir::ExprKind::Construct {
                variant: 0,
                fields: start..checked_id(self.output.fields.len())?,
            },
            0,
        ))
    }

    /// 调用 `#[track_caller]` 函数时按规范追加三个隐藏实参：track_caller
    /// 调用方转发自己的隐藏形参，普通调用方折叠为调用点常量。
    fn caller_arguments(
        &mut self,
        values: &mut Vec<hir::ExprId>,
        callee: ast::ExprId,
    ) -> Result<(), Diagnostic> {
        let span = self.arena().exprs[callee.0 as usize].span.clone();
        if let Some(locals) = self.caller_params_locals() {
            for local in locals {
                let ty = self.output.locals[local.index()].ty;
                values.push(self.caller_arg(
                    ty,
                    hir::ExprKind::Resolved(hir::Res::Local(local)),
                    &span,
                )?);
            }
            return Ok(());
        }
        let string = self.type_id(&Ty::String)?;
        let int = self.type_id(&Ty::int())?;
        values.push(self.caller_arg(
            string,
            hir::ExprKind::Literal(hir::Literal::String(
                span.path().to_string_lossy().into_owned(),
            )),
            &span,
        )?);
        values.push(self.caller_arg(
            int,
            hir::ExprKind::Literal(hir::Literal::Integer(u128::from(span.line()))),
            &span,
        )?);
        values.push(self.caller_arg(
            int,
            hir::ExprKind::Literal(hir::Literal::Integer(u128::from(span.column()))),
            &span,
        )?);
        Ok(())
    }
}

fn memory_effects(operation: MemoryIntrinsic) -> u32 {
    let memory = match operation {
        MemoryIntrinsic::PtrRead
        | MemoryIntrinsic::ReadUnaligned
        | MemoryIntrinsic::VolatileLoad
        | MemoryIntrinsic::AssumeInit => hir::Effects::READ,
        MemoryIntrinsic::PtrWrite
        | MemoryIntrinsic::WriteUnaligned
        | MemoryIntrinsic::VolatileStore
        | MemoryIntrinsic::UninitWrite => hir::Effects::WRITE,
        _ => 0,
    };
    memory
        | if matches!(
            operation,
            MemoryIntrinsic::AddrOf
                | MemoryIntrinsic::Uninit
                | MemoryIntrinsic::UninitNew
                | MemoryIntrinsic::UninitAsPtr
                | MemoryIntrinsic::UninitWrite
                | MemoryIntrinsic::ScalarCast
        ) {
            0
        } else {
            hir::Effects::UNSAFE
        }
}
