//! lang item 钩子：scoped view 只能由登记路径产生。
use super::*;
use crate::semantics::model::RuntimeIntrinsic;

impl Builder<'_> {
    /// 没有函数定义的内建 trait 成员名；其它情况返回 None。
    pub(super) fn builtin_member(&self, dispatch: u32) -> Option<String> {
        let plan = &self.owner.dispatches[dispatch as usize];
        if plan.dynamic || plan.function.is_some() {
            return None;
        }
        plan.member_name.clone()
    }

    /// 内建运算符方法对应的语言运算；接收者与 Rhs 各求值一次。
    pub(super) fn builtin_binary(&self, dispatch: u32) -> Option<BinaryOp> {
        Some(match self.builtin_member(dispatch)?.as_str() {
            "add" | "add_assign" => BinaryOp::Add,
            "sub" | "sub_assign" => BinaryOp::Sub,
            "mul" | "mul_assign" => BinaryOp::Mul,
            "div" | "div_assign" => BinaryOp::Div,
            "rem" | "rem_assign" => BinaryOp::Rem,
            "bitand" | "bitand_assign" => BinaryOp::BitAnd,
            "bitor" | "bitor_assign" => BinaryOp::BitOr,
            "bitxor" | "bitxor_assign" => BinaryOp::BitXor,
            "shl" | "shl_assign" => BinaryOp::Shl,
            "shr" | "shr_assign" => BinaryOp::Shr,
            _ => return None,
        })
    }

    /// 内建 trait 方法没有函数定义；在 GIR 中按成员名展开为封闭操作。
    pub(super) fn emit_builtin_dispatch(
        &mut self,
        id: ExprId,
        target: &hir::CallTarget,
        receiver: Option<ExprId>,
        arguments: &Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let hir::CallTarget::Dispatch(dispatch) = target else {
            return Ok(None);
        };
        let dispatch = *dispatch;
        let plan = &self.owner.dispatches[dispatch as usize];
        if plan.dynamic || plan.function.is_some() {
            return Ok(None);
        }
        let explicit = expr_range(self.owner, arguments);
        // 内建运算符 impl 的语义就是对应语言运算。
        let Some(op) = self.builtin_binary(dispatch) else {
            return Ok(None);
        };
        let (left, right) = match receiver {
            Some(receiver) => match explicit.as_slice() {
                [right] => (receiver, *right),
                _ => return Ok(None),
            },
            None => match explicit.as_slice() {
                [left, right] => (*left, *right),
                _ => return Ok(None),
            },
        };
        let Some(left) = self.emit_expr(left)? else {
            return Ok(None);
        };
        let Some(right) = self.emit_expr(right)? else {
            return Ok(None);
        };
        let ty = self.owner.expression_types[id.index()];
        let dest = self.temp(ty);
        self.assign(
            Place::local(dest),
            Rvalue::BinaryOp {
                op,
                left: copy_of(left),
                right: copy_of(right),
            },
        );
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_lang_call(
        &mut self,
        id: ExprId,
        callee: &Callee,
        args: &[Operand],
    ) -> Result<Option<LocalId>, Diagnostic> {
        if let Callee::Dispatch(index) = callee
            && let Some(mode) = self.collection_view(*index)
        {
            // 标准集合的 `with_ref` / `for_each_ref`：整个调用在接收者的 view 动态 extent 内。
            let source = operand_place(self, args.first());
            let dest =
                self.emit_view_call(id, source, mode, callee.clone(), args.to_vec(), false)?;
            return Ok(Some(dest));
        }
        let Some(name) = lang_name(self.module, callee) else {
            return Ok(None);
        };
        if matches!(
            name.as_str(),
            "std.mem.with_ref" | "std.mem.with_read_ref" | "std.mem.for_each_ref"
        ) {
            return self.emit_scoped_view(id, name.as_str(), args).map(Some);
        }
        Ok(None)
    }

    fn collection_view(&self, index: u32) -> Option<ViewMode> {
        let dispatch = self.owner.dispatches.get(index as usize)?;
        let function = dispatch.function?;
        if !matches!(
            self.module.definitions[function.index()].name.as_str(),
            "with_ref" | "for_each_ref"
        ) {
            return None;
        }
        let mut ty = dispatch.self_ty;
        while let Some(hir::Type::Ref(inner)) = self.module.types.get(ty.index()) {
            ty = *inner;
        }
        let hir::Type::Named { definition, .. } = self.module.types.get(ty.index())? else {
            return None;
        };
        super::super::passing::collection_item(self.module, *definition)
            .then_some(ViewMode::ScopedRead)
    }

    /// 登记标准集合真正进入 callback 的调用，保留经过 helper 与 Set 适配闭包的边界。
    pub(super) fn is_scoped_callback(&self, id: ExprId) -> bool {
        let hir::ExprKind::Call {
            target, receiver, ..
        } = &self.owner.expressions[id.index()].kind
        else {
            return false;
        };
        let callee = match target {
            hir::CallTarget::Value(value) => *value,
            hir::CallTarget::Dispatch(_) => match receiver {
                Some(receiver) => *receiver,
                None => return false,
            },
            _ => return false,
        };
        let hir::ExprKind::Resolved(hir::Res::Local(local)) =
            self.owner.expressions[callee.index()].kind
        else {
            return false;
        };
        if self.owner.locals[local.index()].name != "f" {
            return false;
        }
        let mut current = Some(self.owner.definition);
        while let Some(definition) = current {
            let definition = &self.module.definitions[definition.index()];
            if let Some(location) = &definition.location {
                let path = self.module.sources[location.source as usize].path.as_str();
                if matches!(
                    (path, definition.name.as_str()),
                    (
                        "std/collections/hashmap.gg" | "std/collections/btreemap.gg",
                        "visit" | "with_ref"
                    ) | (
                        "std/collections/list.gg" | "std/collections/set.gg",
                        "for_each_ref"
                    ) | ("std/sync.gg", "with_read_ref")
                ) {
                    return true;
                }
            }
            current = definition.parent;
        }
        false
    }

    fn emit_scoped_view(
        &mut self,
        id: ExprId,
        name: &str,
        args: &[Operand],
    ) -> Result<LocalId, Diagnostic> {
        let source = operand_place(self, args.first());
        let mode = if name.ends_with("with_ref") {
            ViewMode::ScopedWrite
        } else {
            ViewMode::ScopedRead
        };
        let Some(callback) = args.get(1).cloned() else {
            let token = self.temp(self.primitives.unit);
            self.push_stmt(StatementKind::ScopedViewBegin {
                source,
                mode,
                token,
            });
            let dest = self.temp(self.expr_ty(id));
            self.assign_unit(dest);
            self.push_stmt(StatementKind::ScopedViewEnd { token });
            self.set_value(id, dest);
            return Ok(dest);
        };
        self.emit_view_call(
            id,
            source,
            mode,
            Callee::Value(callback),
            vec![Operand::Copy(source)],
            mode == ViewMode::ScopedRead,
        )
    }

    /// 在 `source` 的 scoped view 内执行一次调用；token 在正常返回与 panic 展开两条路径都闭合。
    fn emit_view_call(
        &mut self,
        id: ExprId,
        source: Place,
        mode: ViewMode,
        callee: Callee,
        args: Vec<Operand>,
        scoped_callback: bool,
    ) -> Result<LocalId, Diagnostic> {
        let token = self.temp(self.primitives.unit);
        self.push_stmt(StatementKind::ScopedViewBegin {
            source,
            mode,
            token,
        });
        let dest = self.temp(self.expr_ty(id));
        let normal = self.fresh(false);
        let unwind = self.intern_plan(self.current_unwind(id), CleanupChain::Unwind)?;
        // 展开路径先闭合 view，再进入外围 cleanup 链。
        let landing = self.fresh(true);
        self.terminate(Terminator::Call {
            callee,
            args,
            destination: Place::local(dest),
            normal,
            unwind: Some(landing),
            call_kind: CallKind::Managed,
            scoped_callback,
            site: crate::mono::instantiate::CallSite::Expression(id.0),
        });
        self.switch_to(landing);
        self.push_stmt(StatementKind::ScopedViewEnd { token });
        self.terminate(Terminator::Goto { target: unwind });
        self.switch_to(normal);
        self.push_stmt(StatementKind::ScopedViewEnd { token });
        self.set_value(id, dest);
        Ok(dest)
    }

    pub(super) fn emit_runtime_intrinsic(
        &mut self,
        id: ExprId,
        kind: RuntimeIntrinsic,
        arguments: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let start = usize::try_from(arguments.start).expect("表达式范围起点");
        let end = usize::try_from(arguments.end).expect("表达式范围终点");
        let [destination, value] = self.owner.expression_ids[start..end] else {
            return Err(self.error(
                "运行时 publish 原语缺少目标位置或值",
                &self.source_of(id).location,
            ));
        };
        let place = self.emit_place(destination)?;
        let Some(value) = self.emit_expr(value)? else {
            return Ok(None);
        };
        let reason = match kind {
            RuntimeIntrinsic::OwnershipPublish => NoSafepointReason::OwnershipPublish,
            RuntimeIntrinsic::RootPublish => NoSafepointReason::RootPublish,
        };
        let region = NoSafepointRegionId(
            u32::try_from(self.no_safepoint_regions.len()).expect("NoSafepointRegion 编号"),
        );
        self.no_safepoint_regions.push(reason);
        self.push_stmt(StatementKind::NoSafepointBegin(region));
        self.assign(place, Rvalue::Use(copy_of(value)));
        self.push_stmt(StatementKind::NoSafepointEnd(region));
        let dest = self.temp(self.expr_ty(id));
        self.assign_unit(dest);
        self.set_value(id, dest);
        Ok(Some(dest))
    }
}

/// 把平台原语降级为 `StatementKind::PlatformCall`。
///
/// 实参按源码顺序求值并保留为 operands；返回值按 `types` 中的结果类型建立临时位置。平台调用
/// 一律禁止进入 `NoSafepointRegion`，因此这里不生成任何无 safepoint 区域。
impl Builder<'_> {
    pub(super) fn emit_platform_call(
        &mut self,
        id: ExprId,
        op: crate::runtime::PlatformOp,
        arguments: Range<u32>,
        types: Vec<TypeId>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let mut operands = Vec::new();
        for argument in expr_range(self.owner, &arguments) {
            let Some(local) = self.emit_expr(argument)? else {
                return Ok(None);
            };
            operands.push(copy_of(local));
        }
        self.emit_check_ops(id)?;
        // 状态操作返回 `()`，查询返回 `bool`，`entropy` 返回字节切片；结果类型由 HIR 给出。
        let destination = match types.first() {
            Some(&ty) if !matches!(self.module.types[ty.index()], hir::Type::Unit) => {
                let dest = self.temp(ty);
                Some(Place::local(dest))
            }
            _ => None,
        };
        self.push_stmt(StatementKind::PlatformCall {
            op,
            operands,
            destination,
        });
        match destination {
            Some(place) => {
                let dest = place.local;
                self.set_value(id, dest);
                Ok(Some(dest))
            }
            None => {
                let dest = self.temp(self.expr_ty(id));
                self.assign_unit(dest);
                self.set_value(id, dest);
                Ok(Some(dest))
            }
        }
    }
}

/// 把 runtime 机器原语降级为 `StatementKind::RuntimeMachineCall`。
///
/// 实参按源码顺序求值并保留为 operands；返回值按 `types` 中的结果类型建立临时位置（只有
/// `current_slot`/`report_write` 返回机器字）。机器原语一律禁止进入 `NoSafepointRegion`。
impl Builder<'_> {
    pub(super) fn emit_buffer_intrinsic(
        &mut self,
        id: ExprId,
        kind: crate::semantics::model::RuntimeMachineIntrinsic,
        arguments: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        use crate::semantics::model::RuntimeMachineIntrinsic as Source;
        let argument = expr_range(self.owner, &arguments)
            .into_iter()
            .next()
            .ok_or_else(|| self.error("字节原语缺少输入", &self.source_of(id).location))?;
        let Some(local) = self.emit_expr(argument)? else {
            return Ok(None);
        };
        let ty = self.expr_ty(id);
        let value = match kind {
            Source::AllocBytes => {
                let hir::Type::Ref(slice) = self.module.types[ty.index()] else {
                    return Err(self.error("字节分配结果不是引用", &self.source_of(id).location));
                };
                let hir::Type::Slice(element) = self.module.types[slice.index()] else {
                    return Err(self.error("字节分配结果不是切片", &self.source_of(id).location));
                };
                Rvalue::AllocArray {
                    element,
                    length: copy_of(local),
                }
            }
            Source::StringBytes | Source::StringFromUtf8Unchecked => Rvalue::Intrinsic {
                op: if kind == Source::StringBytes {
                    IntrinsicOp::StringBytes
                } else {
                    IntrinsicOp::StringFromUtf8Unchecked
                },
                operands: vec![copy_of(local)],
                types: vec![ty],
            },
            _ => {
                return Err(self.error("非字节原语进入存储 lowering", &self.source_of(id).location));
            }
        };
        let dest = self.temp(ty);
        self.assign(Place::local(dest), value);
        self.set_value(id, dest);
        Ok(Some(dest))
    }

    pub(super) fn emit_runtime_machine_call(
        &mut self,
        id: ExprId,
        op: crate::runtime::RuntimeMachineOp,
        arguments: Range<u32>,
        types: Vec<TypeId>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        let mut operands = Vec::new();
        for argument in expr_range(self.owner, &arguments) {
            let Some(local) = self.emit_expr(argument)? else {
                return Ok(None);
            };
            operands.push(copy_of(local));
        }
        self.emit_check_ops(id)?;
        let destination = match types.first() {
            Some(&ty) if !matches!(self.module.types[ty.index()], hir::Type::Unit) => {
                let dest = self.temp(ty);
                Some(Place::local(dest))
            }
            _ => None,
        };
        self.push_stmt(StatementKind::RuntimeMachineCall {
            op,
            operands,
            destination,
        });
        match destination {
            Some(place) => {
                let dest = place.local;
                self.set_value(id, dest);
                Ok(Some(dest))
            }
            None => {
                let dest = self.temp(self.expr_ty(id));
                self.assign_unit(dest);
                self.set_value(id, dest);
                Ok(Some(dest))
            }
        }
    }

    /// 保持源码求值顺序，地址类型和结果宽度由 checker 确定；Atomic 不经过机器 glue 调用。
    pub(super) fn emit_runtime_atomic_call(
        &mut self,
        id: ExprId,
        kind: crate::semantics::model::RuntimeMachineIntrinsic,
        arguments: Range<u32>,
    ) -> Result<Option<LocalId>, Diagnostic> {
        use crate::semantics::model::RuntimeMachineIntrinsic as Source;
        let order = |value| {
            // checker 只形成这五种内存序；序号与 std.sync.Ordering 一致。
            debug_assert!(value < 5);
            match value {
                0 => MemoryOrdering::Relaxed,
                1 => MemoryOrdering::Acquire,
                2 => MemoryOrdering::Release,
                3 => MemoryOrdering::AcqRel,
                4 => MemoryOrdering::SeqCst,
                _ => unreachable!("已检查的原子内存序"),
            }
        };
        let (op, ordering) = match kind {
            Source::AtomicLoadAcquire => (AtomicOp::Load, MemoryOrdering::Acquire),
            Source::AtomicStoreRelease => (AtomicOp::Store, MemoryOrdering::Release),
            Source::AtomicFetchOrAcqRel => (AtomicOp::FetchOr, MemoryOrdering::AcqRel),
            Source::AtomicFetchAndAcqRel => (AtomicOp::FetchAnd, MemoryOrdering::AcqRel),
            Source::AtomicCompareExchangeAcqRel => {
                (AtomicOp::CompareExchange, MemoryOrdering::AcqRel)
            }
            Source::AtomicLoad(value) => (AtomicOp::Load, order(value)),
            Source::AtomicStore(value) => (AtomicOp::Store, order(value)),
            Source::AtomicExchange(value) => (AtomicOp::Rmw, order(value)),
            Source::AtomicCompareExchange(value, _) => (AtomicOp::CompareExchange, order(value)),
            Source::AtomicFence(value) => (AtomicOp::Fence, order(value)),
            _ => {
                return Err(self.error(
                    "非原子原语进入 Atomic lowering",
                    &self.source_of(id).location,
                ));
            }
        };
        let mut values = Vec::with_capacity(kind.value_arguments());
        for argument in expr_range(self.owner, &arguments) {
            let Some(local) = self.emit_expr(argument)? else {
                return Ok(None);
            };
            values.push(copy_of(local));
        }
        self.emit_check_ops(id)?;
        let pointer = if op == AtomicOp::Fence {
            None
        } else {
            Some(values.remove(0))
        };
        let result = self.temp(self.expr_ty(id));
        let no_result = matches!(op, AtomicOp::Store | AtomicOp::Fence);
        let failure = match kind {
            Source::AtomicCompareExchange(_, value) => Some(order(value)),
            Source::AtomicCompareExchangeAcqRel => Some(MemoryOrdering::Relaxed),
            _ => None,
        };
        self.push_stmt(StatementKind::Atomic {
            op,
            ordering,
            failure,
            pointer,
            operands: values,
            destination: (!no_result).then_some(Place::local(result)),
        });
        if no_result {
            self.assign_unit(result);
        }
        self.set_value(id, result);
        Ok(Some(result))
    }
}

fn operand_place(builder: &mut Builder<'_>, operand: Option<&Operand>) -> Place {
    match operand {
        Some(Operand::Copy(place) | Operand::MoveInternal(place)) => *place,
        _ => Place::local(builder.temp(builder.primitives.unit)),
    }
}

fn lang_name(module: &hir::Module, callee: &Callee) -> Option<String> {
    let definition = match callee {
        Callee::Dispatch(index) => module
            .owners
            .iter()
            .find_map(|owner| owner.dispatches.get(*index as usize))
            .and_then(|dispatch| dispatch.function)?,
        Callee::Value(Operand::Function(candidate)) => candidate.definition,
        _ => return None,
    };
    Some(module.definitions[definition.index()].name.clone())
}
