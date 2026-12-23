//! Checked, 16-byte aligned private leaf frames, no red zone or runtime entry.
use super::{Error, alloc::Allocation};
use crate::{
    lir::body::Body,
    regalloc::{Location, Placement},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub size: u32,
    pub required_frame: u32,
    pub max_leaf_reserve: u32,
    pub unchecked_leaf: bool,
    pub outgoing: u32,
    pub record: u32,
    pub copy_scratch: u32,
    pub saves: Vec<(u8, u32)>,
    pub spills: Vec<u32>,
    pub locals: Vec<u32>,
    pub init_bases: Vec<Option<u32>>,
    pub init_bytes: std::ops::Range<u32>,
}

fn align(value: u32, alignment: u32) -> Result<u32, Error> {
    if !alignment.is_power_of_two() || alignment > 16 {
        return Err(super::error("invalid leaf frame alignment"));
    }
    value
        .checked_add(alignment - 1)
        .map(|v| v & !(alignment - 1))
        .ok_or_else(|| super::error("leaf frame alignment overflow"))
}

pub fn layout(body: &Body, allocation: &Allocation) -> Result<Frame, Error> {
    let calls = body
        .instructions
        .iter()
        .filter_map(|inst| match &inst.op {
            crate::lir::body::Op::Call(call) | crate::lir::body::Op::ForeignCall(call) => {
                Some(call)
            }
            _ => None,
        })
        .chain(
            body.blocks
                .iter()
                .filter_map(|block| match &block.terminator {
                    // invoke 与普通调用一样需要 out 区实参空间；尾调复用入参区，不计入。
                    crate::lir::body::Terminator::Invoke { call, .. } => Some(call),
                    _ => None,
                }),
        )
        .collect::<Vec<_>>();
    let outgoing = calls
        .iter()
        .map(|call| {
            if matches!(
                call.kind,
                crate::gir::body::CallKind::ForeignBridge
                    | crate::gir::body::CallKind::ForeignBridgeDirtyCpu
            ) {
                return super::foreign_packet::plan(call, super::foreign_packet::platform(body)?)
                    .map(|plan| plan.bytes);
            }
            if matches!(call.kind, crate::gir::body::CallKind::ForeignLeaf { .. }) {
                // leaf 直调用 C ABI 的栈实参区 + 结果映像 + 间接副本，不走内部 ABI。
                return super::foreign_leaf::outgoing(call, super::foreign_packet::platform(body)?);
            }
            super::abi::arguments(call.parameters.iter().map(|p| p.ty)).map(|(_, size)| size)
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .max()
        .unwrap_or(0);
    let outgoing = align(outgoing, 16)?;
    let mut saved = allocation
        .values
        .iter()
        .filter_map(|v| match v.placement {
            Placement::Location(Location::Reg(reg))
                if super::abi::CALLEE_SAVED.contains(&reg.0)
                    || super::abi::FP_CALLEE_SAVED.contains(&reg.0) =>
            {
                Some(reg.0)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let polls = body
        .instructions
        .iter()
        .any(|inst| matches!(inst.op, crate::lir::body::Op::SafepointPoll { .. }));
    let implicit_calls = body
        .instructions
        .iter()
        .any(|inst| super::runtime::implicit_call(&inst.op));
    if polls {
        saved.extend(super::abi::CALLEE_SAVED);
    }
    saved.sort_unstable();
    saved.dedup();
    if calls.is_empty()
        && !implicit_calls
        && saved.is_empty()
        && allocation.slots.slots.is_empty()
        && body.stack_slots.is_empty()
        && !polls
    {
        return Ok(Frame {
            size: 0,
            required_frame: 0,
            max_leaf_reserve: 0,
            unchecked_leaf: false,
            outgoing: 0,
            record: 0,
            copy_scratch: 0,
            saves: vec![],
            spills: vec![],
            locals: vec![],
            init_bases: vec![],
            init_bytes: 0..0,
        });
    }
    let copy_scratch = outgoing
        .checked_add(16)
        .ok_or_else(|| super::error("frame record overflow"))?;
    let mut offset = copy_scratch
        .checked_add(
            if allocation
                .types
                .iter()
                .any(|ty| super::abi::class(*ty) == super::abi::FPR)
            {
                16
            } else {
                8
            },
        )
        .ok_or_else(|| super::error("frame scratch overflow"))?;
    let mut saves = Vec::new();
    for reg in saved {
        saves.push((reg, offset));
        offset = offset
            .checked_add(8)
            .ok_or_else(|| super::error("leaf save area overflow"))?;
    }
    let mut spills = Vec::new();
    for slot in &allocation.slots.slots {
        offset = align(offset, slot.align)?;
        spills.push(offset);
        offset = offset
            .checked_add(slot.size)
            .ok_or_else(|| super::error("leaf spill area overflow"))?;
    }
    let mut locals = Vec::new();
    for slot in &body.stack_slots {
        offset = align(offset, slot.align)?;
        locals.push(offset);
        offset = offset
            .checked_add(
                u32::try_from(slot.bytes).map_err(|_| super::error("leaf local too large"))?,
            )
            .ok_or_else(|| super::error("leaf local area overflow"))?;
    }
    let init_start = offset;
    let init_bases = crate::metadata::assign_init_bytes(
        &body
            .stack_slots
            .iter()
            .map(|slot| slot.roots.len())
            .collect::<Vec<_>>(),
        &mut offset,
    )
    .map_err(super::error)?;
    let init_bytes = init_start..offset;
    let size = align(offset, 16)?;
    Ok(Frame {
        size,
        required_frame: size,
        max_leaf_reserve: 0,
        unchecked_leaf: false,
        outgoing,
        record: outgoing,
        copy_scratch,
        saves,
        spills,
        locals,
        init_bases,
        init_bytes,
    })
}

pub const POLL_FREE_LEAF_RESERVE: u32 = 4096;

pub(crate) fn runtime_policy(
    body: &Body,
    frame: &mut Frame,
    catalog: Option<&super::runtime::Catalog<'_>>,
) -> Result<(), Error> {
    let implicit_calls = body
        .instructions
        .iter()
        .any(|inst| super::runtime::implicit_call(&inst.op));
    if body.poll_interface.leaf {
        if implicit_calls
            || body.instructions.iter().any(|inst| {
                matches!(
                    inst.op,
                    crate::lir::body::Op::StackCheck
                        | crate::lir::body::Op::SafepointPoll { .. }
                        | crate::lir::body::Op::Call(_)
                        | crate::lir::body::Op::ForeignCall(_)
                )
            })
            || !body.safepoints.is_empty()
        {
            return Err(super::error(
                "poll-free leaf interface contains a checked entry or runtime call/poll",
            ));
        }
        if frame.size > POLL_FREE_LEAF_RESERVE {
            return Err(super::error(
                "poll-free leaf frame exceeds the 4096-byte caller reserve",
            ));
        }
        frame.unchecked_leaf = true;
    } else if implicit_calls {
        frame.max_leaf_reserve = POLL_FREE_LEAF_RESERVE;
    }
    // managed 直接叶看实际冻结接口，而不是把 CallReturn 与入口 StackCheck 混为一谈。
    // direct `ForeignLeaf { stack }` 调用的声明预算仍取最大；间接目标不计（与 x64 同口径）。
    let mut consider = |call: &crate::lir::body::Call| -> Result<(), Error> {
        if call.kind == crate::gir::body::CallKind::Managed
            && (call.poll_free_leaf
                || catalog.is_some_and(|catalog| catalog.call_target_is_unchecked_leaf(call)))
        {
            frame.max_leaf_reserve = frame.max_leaf_reserve.max(POLL_FREE_LEAF_RESERVE);
        }
        if matches!(call.target, crate::lir::body::CallTarget::Indirect) {
            return Ok(());
        }
        if let crate::gir::body::CallKind::ForeignLeaf { stack } = call.kind {
            frame.max_leaf_reserve = frame
                .max_leaf_reserve
                .max(u32::try_from(stack).map_err(|_| super::error("ForeignLeaf 栈预算超出 u32"))?);
        }
        Ok(())
    };
    for instruction in &body.instructions {
        if let crate::lir::body::Op::Call(call) | crate::lir::body::Op::ForeignCall(call) =
            &instruction.op
        {
            consider(call)?;
        }
    }
    for block in &body.blocks {
        if let crate::lir::body::Terminator::Invoke { call, .. }
        | crate::lir::body::Terminator::TailCall { call, .. } = &block.terminator
        {
            consider(call)?;
        }
    }
    frame.required_frame = frame
        .size
        .checked_add(frame.max_leaf_reserve)
        .ok_or_else(|| super::error("required frame plus leaf reserve overflow"))?;
    Ok(())
}
