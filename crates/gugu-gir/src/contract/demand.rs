//! 将可达 GIR 操作的隐含 runtime 调用纳入同一个单态化闭包。
use crate::gir::body::{GirBody, IntrinsicOp, Rvalue, StatementKind, SuspendReason, Terminator};
use crate::runtime::{GLUE_DEFS, GlueDef, GlueDefKind};
use crate::{hir, mono::keys::MonoContext};
use std::collections::{BTreeMap, BTreeSet};

/// 启动与登记机器片段无条件引用的源入口。
pub const IMAGE_ENTRIES: &[&str] = &[
    "rt0_start",
    "panic_dispatch",
    "panic_continue",
    "panic_unwind",
    "gc_dispatch",
];

/// 只入队已落地的源定义；尚未落地的 intrinsic 由最终 LIR glue 门禁拒绝。
pub fn definition(context: &MonoContext<'_>, glue: &str) -> Option<hir::DefId> {
    let (index, entry) = GLUE_DEFS
        .iter()
        .enumerate()
        .find(|(_, entry)| entry.glue == glue)?;
    let GlueDef {
        def: GlueDefKind::Item { source, item },
        ..
    } = entry
    else {
        return None;
    };
    debug_assert_eq!(context.glue_definitions.len(), GLUE_DEFS.len());
    *context.glue_definitions[index].get_or_init(|| {
        context
            .module
            .definitions
            .iter()
            .enumerate()
            .find(|(index, definition)| {
                context.owner_of[*index].is_some()
                    && definition.name == *item
                    && definition.location.as_ref().is_some_and(|location| {
                        context.module.sources
                            [usize::try_from(location.source).expect("源编号适配宿主")]
                        .path
                            == *source
                    })
            })
            .map(|(index, _)| hir::DefId(u32::try_from(index).expect("定义编号适配 u32")))
    })
}

pub fn referenced(
    context: &MonoContext<'_>,
    body: &GirBody,
    bindings: &BTreeMap<String, crate::semantics::Ty>,
) -> BTreeSet<&'static str> {
    let mut demand = BTreeSet::new();
    let coroutine_local = |definition| {
        context.module.initialization.iter().any(|initialization| {
            initialization.definition == definition
                && initialization.domain == hir::StorageDomain::Coroutine
        })
    };
    // 初始化器的返回发布与访问点守卫都由 LIR 隐式调用同一个槽定位入口。
    if coroutine_local(body.owner) {
        demand.insert("coroutine_local");
    }
    if body.kind == crate::gir::body::BodyKind::StaticInit && !coroutine_local(body.owner) {
        demand.insert("static_root_register");
    }
    // LIR 在函数退出时释放仍占用栈槽的资源，参数也可能没有源级赋值。
    // 非标量局部只登记候选；是否真正需要释放由最终 LIR 的调用边决定。
    if body.locals.iter().skip(1).any(|local| {
        !context
            .type_at(local.ty, bindings)
            .as_ref()
            .is_ok_and(scalar)
    }) {
        demand.insert("resource_release");
    }
    for statement in &body.statements {
        use crate::gir::body::{ResourceActionKind as Resource, ValueActionKind as Value};
        match &statement.kind {
            StatementKind::ResourceAction { action, .. } => {
                demand.insert(match action {
                    Resource::AcquireLease => "resource_acquire",
                    Resource::ReleaseLease => "resource_release",
                    Resource::Transfer => "resource_transfer",
                    Resource::Finalize => "resource_finalize",
                });
            }
            StatementKind::ValueAction { action, .. } => {
                demand.insert(match action {
                    Value::Copy => "value_copy",
                    Value::Publish => "value_publish",
                    Value::Drop => "value_drop",
                    Value::Forget => "value_forget",
                });
            }
            _ => {}
        }
        if let StatementKind::Assign(place, value) = &statement.kind {
            // 标量写入不调用聚合搬运/遗忘入口。投影与泛型按实例绑定解析；
            // 仍含复合类型的操作只登记候选，最终 LIR 执行闭包再按实际 placement 裁决。
            if !place_type(context, body, *place, bindings)
                .as_ref()
                .is_some_and(scalar)
            {
                demand.extend(["value_transfer", "value_forget", "resource_release"]);
            }
            match value {
                Rvalue::Compare { left, .. }
                    if !operand_type(context, body, left, bindings)
                        .as_ref()
                        .is_some_and(scalar) =>
                {
                    demand.insert("string_compare");
                }
                // `+` 只在 string 结果上发 `concat` runtime 调用：按实例绑定代入后
                // 赋值目标 local 的具体类型判定（如 `T::Output` 在 T=string 实例里是
                // String），不给普通整数加法强行实例化 std.text 依赖。
                Rvalue::BinaryOp {
                    op: crate::gir::body::BinaryOp::Add,
                    ..
                } if place.is_local()
                    && matches!(
                        context
                            .type_at(body.locals[place.local.index()].ty, bindings)
                            .as_ref(),
                        Ok(crate::semantics::Ty::String)
                    ) =>
                {
                    demand.insert("concat");
                }
                Rvalue::CheckedOp {
                    kind: crate::gir::body::CheckOpKind::Utf8Boundary,
                    ..
                } => {
                    demand.insert("utf8_boundary");
                }
                Rvalue::CowSnapshot(_) => {
                    demand.insert("cow_snapshot");
                }
                Rvalue::AllocObject { .. }
                | Rvalue::AllocArray { .. }
                | Rvalue::Ref(_)
                | Rvalue::RawAddress(_)
                | Rvalue::StackSlotAddress(_) => {
                    // placement 在实例闭合后才形成；两种分配域共享真实分配操作的需求。
                    demand.extend([
                        "gc_alloc_slow",
                        "gc_shared_alloc",
                        "gc_resolve_shared_handle",
                        "gc_shared_access_begin",
                        "gc_shared_access_end",
                        "gc_shared_field_barrier",
                        "gc_region_slow",
                        "gc_region_publish",
                        "gc_region_reset",
                        "gc_region_promote",
                        "gc_region_transfer",
                        "gc_write_barrier",
                        "gc_write_barrier_reserved",
                    ]);
                }
                Rvalue::Repeat { .. } => {
                    demand.insert("value_repeat");
                }
                Rvalue::Intrinsic { op, .. } => match op {
                    IntrinsicOp::StaticRef(definition)
                    | IntrinsicOp::StaticInitialized(definition)
                        if coroutine_local(*definition) =>
                    {
                        demand.insert("coroutine_local");
                    }
                    IntrinsicOp::PanicTake => {
                        demand.insert("panic_take");
                    }
                    IntrinsicOp::ChanNew => {
                        demand.insert("channel_new");
                    }
                    IntrinsicOp::ChanClose => {
                        demand.insert("channel_close");
                    }
                    IntrinsicOp::ChanTrySend => {
                        demand.insert("channel_try_send");
                    }
                    IntrinsicOp::ChanTryRecv => {
                        demand.insert("channel_try_recv");
                    }
                    IntrinsicOp::Spawn(_) => {
                        demand.insert("spawn");
                        // LIR 发布被 async 捕获的 Resource cell 时标记共享控制页。
                        demand.insert("resource_transfer");
                    }
                    IntrinsicOp::DowncastCopy => {
                        // 恢复值必须执行具体载荷类型的语义复制动作。
                        demand.extend(["resource_acquire", "cow_snapshot"]);
                    }
                    IntrinsicOp::DeferChainPush { .. } => {
                        demand.insert("defer_push");
                    }
                    IntrinsicOp::DeferChainAction => {
                        demand.insert("defer_action");
                    }
                    IntrinsicOp::DeferChainEnv { .. } => {
                        demand.insert("defer_environment");
                    }
                    IntrinsicOp::DeferChainPop => {
                        demand.insert("defer_pop");
                    }
                    IntrinsicOp::ArenaNew { .. } => {
                        demand.insert("gc_arena_new");
                    }
                    IntrinsicOp::ArenaAlloc { sync: false } => {
                        demand.insert("gc_arena_alloc");
                    }
                    IntrinsicOp::ArenaAlloc { sync: true } => {
                        demand.insert("gc_arena_alloc_sync");
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    for block in &body.blocks {
        if let Terminator::Call {
            callee: crate::gir::body::Callee::Dispatch(index),
            ..
        } = &block.terminator
        {
            let owner = &context.module.owners
                [context.owner_of[body.owner.index()].expect("可执行 GIR 必须有 owner")];
            let dispatch = &owner.dispatches[*index as usize];
            // Eq/Ord 的内建派发在 LIR 才展开结构比较；它没有 Rvalue::Compare。
            // 非标量 self 的字段可能含 string，候选仍由优化后的实际调用裁剪。
            if dispatch.interface.as_ref().is_some_and(|interface| {
                matches!(
                    context.module.definitions[interface.definition.index()]
                        .name
                        .as_str(),
                    "Eq" | "Ord"
                )
            }) && !context
                .type_at(dispatch.self_ty, bindings)
                .as_ref()
                .is_ok_and(scalar)
            {
                demand.insert("string_compare");
            }
        }
        if matches!(&block.terminator, Terminator::Call { call_kind, .. } if *call_kind != crate::gir::body::CallKind::Managed)
        {
            demand.insert("foreign_copy");
        }
        match &block.terminator {
            Terminator::Call {
                call_kind: crate::gir::body::CallKind::ForeignBridge,
                ..
            } => {
                demand.insert("foreign_dispatch");
            }
            Terminator::Call {
                call_kind: crate::gir::body::CallKind::ForeignBridgeDirtyCpu,
                ..
            } => {
                demand.insert("foreign_dirty_dispatch");
            }
            Terminator::Suspend { reason, .. } => {
                demand.insert(match reason {
                    SuspendReason::ChanSend { .. } => "channel_send",
                    SuspendReason::ChanRecv { .. } => "channel_receive",
                    SuspendReason::JoinWait { .. } => "join_wait",
                    SuspendReason::Yield => "yield",
                });
                // JoinWait 的 LIR 结果物化无条件调用 `join_panic` 取 panic 载荷。
                if matches!(reason, SuspendReason::JoinWait { .. }) {
                    demand.insert("join_panic");
                }
            }
            Terminator::SelectCommit { .. } => {
                demand.insert("select_commit");
            }
            _ => {}
        }
    }
    demand
}

fn scalar(ty: &crate::semantics::Ty) -> bool {
    use crate::semantics::Ty;
    matches!(
        ty,
        Ty::Never
            | Ty::Unit
            | Ty::Bool
            | Ty::Int { .. }
            | Ty::Float(_)
            | Ty::Char
            | Ty::Ptr(_)
            | Ty::TypeId
    )
}

fn operand_type(
    context: &MonoContext<'_>,
    body: &GirBody,
    operand: &crate::gir::body::Operand,
    bindings: &BTreeMap<String, crate::semantics::Ty>,
) -> Option<crate::semantics::Ty> {
    use crate::gir::body::Operand;
    match operand {
        Operand::Copy(place) | Operand::MoveInternal(place) => {
            place_type(context, body, *place, bindings)
        }
        Operand::Constant(id) => context
            .type_at(body.constants[id.index()].ty, bindings)
            .ok(),
        Operand::Function(candidate) => context.type_at(candidate.signature, bindings).ok(),
        Operand::LateConstRef { .. } => None,
    }
}

fn place_type(
    context: &MonoContext<'_>,
    body: &GirBody,
    place: crate::gir::body::Place,
    bindings: &BTreeMap<String, crate::semantics::Ty>,
) -> Option<crate::semantics::Ty> {
    use crate::{gir::body::Projection, semantics::Ty};
    let mut ty = context
        .type_at(body.locals[place.local.index()].ty, bindings)
        .ok()?;
    for projection in &body.projections[place.range()] {
        ty = match projection {
            Projection::Field { field_ty, .. }
            | Projection::TupleField { field_ty, .. }
            | Projection::OpaqueCast(field_ty) => context.type_at(*field_ty, bindings).ok()?,
            Projection::Deref => match ty {
                Ty::Ref(inner) | Ty::Ptr(inner) => *inner,
                _ => return None,
            },
            Projection::Index(_) | Projection::ConstantIndex { .. } => match ty {
                Ty::Array(inner, _) | Ty::Slice(inner) => *inner,
                _ => return None,
            },
            Projection::Downcast(_) => ty,
            Projection::Subslice { .. } => return None,
        };
    }
    Some(ty)
}
