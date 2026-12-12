//! GIR 复制传播与块内公共子表达式消除。
//!
//! 复制传播只处理「临时 local 恰好一次读取、来源 local 至多一次定义」的形态，
//! 且读取点只限 `Assign` 的右值与 `SwitchInt` 条件；CSE 只在同一 block 内、
//! 操作数在该 block 内不被重定义时替换，绝不跨越 effect fence。
use super::super::body::{
    BlockId, LocalId, LocalKind, Operand, Place, Projection, Rvalue, StatementKind, Terminator,
};
use super::{Editor, LocalSet, Outcome};
use crate::Diagnostic;
use std::collections::HashMap;

pub fn run(editor: &mut Editor) -> Result<Outcome, Diagnostic> {
    let mut changed = copy_propagate(editor)?;
    changed |= cse(editor);
    Ok(Outcome {
        changed,
        ..Outcome::default()
    })
}

/// 复制传播能安全替换的读取点。
#[derive(Clone, Copy, Debug)]
enum ReadSite {
    Statement(usize),
    Terminator(BlockId),
}

fn rvalue_locals(rvalue: &Rvalue, out: &mut LocalSet) {
    match rvalue {
        Rvalue::Use(operand) | Rvalue::UnaryOp { operand, .. } => operand_local(operand, out),
        Rvalue::BinaryOp { left, right, .. } | Rvalue::Compare { left, right, .. } => {
            operand_local(left, out);
            operand_local(right, out);
        }
        Rvalue::CheckedOp { operands, .. }
        | Rvalue::Aggregate { operands, .. }
        | Rvalue::AllocObject { operands, .. }
        | Rvalue::Intrinsic { operands, .. } => {
            for operand in operands {
                operand_local(operand, out);
            }
        }
        Rvalue::Repeat { operand, .. }
        | Rvalue::Cast { operand, .. }
        | Rvalue::DynErase { operand, .. } => operand_local(operand, out),
        Rvalue::AllocArray { length, .. } => operand_local(length, out),
        Rvalue::Discriminant(place)
        | Rvalue::Len(place)
        | Rvalue::Ref(place)
        | Rvalue::RawAddress(place)
        | Rvalue::ValueCopy(place)
        | Rvalue::CowSnapshot(place) => {
            out.insert(place.local);
        }
        Rvalue::StackSlotAddress(_) | Rvalue::FunctionValue(_) => {}
    }
}

fn operand_local(operand: &Operand, out: &mut LocalSet) {
    if let Operand::Copy(place) | Operand::MoveInternal(place) = operand {
        out.insert(place.local);
    }
}

fn copy_propagate(editor: &mut Editor) -> Result<bool, Diagnostic> {
    let local_count = editor.body().locals.len();
    // LocalId 稠密；只需知道读次是否恰好为 1、定义次是否不超过 1，饱和计数零堆分配。
    let mut read_count = vec![0u8; local_count];
    let mut first_read = vec![None; local_count];
    let mut defs = vec![0u8; local_count];
    let mut locals = LocalSet::new();
    // 这些读取点不能由 rewrite_rvalue / rewrite_operand 一并重写，必须保留来源槽。
    let mut required = LocalSet::new();
    for projection in &editor.body().projections {
        if let Projection::Index(index) = projection {
            required.insert(*index);
        }
    }
    let mut has_copy_candidate = false;
    let block_count = editor.body().blocks.len();
    for block_idx in 0..block_count {
        let block = BlockId(block_idx as u32);
        let Some(data) = editor.block(block) else {
            continue;
        };
        for &index in &data.statements {
            let statement = editor.statement(index);
            if let StatementKind::Assign(place, rvalue) = &statement.kind {
                // 投影写入也会读取接收者，不能删除给它提供地址的临时槽。
                if !place.is_local() {
                    required.insert(place.local);
                }
                if !has_copy_candidate
                    && let Rvalue::Use(Operand::Copy(source)) = rvalue
                    && place.is_local()
                    && source.is_local()
                    && place.local != source.local
                    && editor.body().locals[place.local.index()].kind == LocalKind::Temporary
                {
                    has_copy_candidate = true;
                }
                locals.clear();
                rvalue_locals(rvalue, &mut locals);
                for local in locals.iter() {
                    let slot = local.index();
                    if read_count[slot] == 0 {
                        first_read[slot] = Some(ReadSite::Statement(index));
                    }
                    read_count[slot] = read_count[slot].saturating_add(1);
                }
            } else if let StatementKind::SetDiscriminant { place, .. } = &statement.kind {
                required.insert(place.local);
            } else {
                super::statement_reads(statement, &mut required);
            }
            if let Some(defined) = super::statement_defined(statement) {
                let slot = defined.index();
                defs[slot] = defs[slot].saturating_add(1);
            }
        }
        if let Terminator::SwitchInt {
            value: Operand::Copy(place),
            ..
        } = &data.terminator
        {
            let slot = place.local.index();
            if read_count[slot] == 0 {
                first_read[slot] = Some(ReadSite::Terminator(block));
            }
            read_count[slot] = read_count[slot].saturating_add(1);
        } else {
            super::super::liveness::terminator_use_at(
                editor.body(),
                &data.terminator,
                &mut required,
            );
        }
    }
    if !has_copy_candidate {
        return Ok(false);
    }
    let mut changed = false;
    let mut indices = Vec::new();
    for block_idx in 0..block_count {
        let block = BlockId(block_idx as u32);
        let Some(data) = editor.block(block) else {
            continue;
        };
        indices.clear();
        indices.extend_from_slice(&data.statements);
        for &index in &indices {
            let (place, source) = match &editor.statement(index).kind {
                StatementKind::Assign(place, Rvalue::Use(Operand::Copy(source))) => {
                    (*place, *source)
                }
                _ => continue,
            };
            if !place.is_local()
                || !source.is_local()
                || place.local == source.local
                || editor.body().locals[place.local.index()].kind != LocalKind::Temporary
            {
                continue;
            }
            if required.contains(place.local)
                || read_count[place.local.index()] != 1
                || defs[place.local.index()] != 1
                || defs[source.local.index()] > 1
            {
                continue;
            }
            let Some(site) = first_read[place.local.index()] else {
                continue;
            };
            // 只有同块、定义之后且没有来源寿命结束的读取才可复用来源槽。
            // 跨块传播需要额外支配证明；仅统计一次定义不能证明所有到达路径都经过它。
            let statements = &editor.block(block).expect("活跃 block").statements;
            let Some(start) = statements.iter().position(|&candidate| candidate == index) else {
                continue;
            };
            let end = match site {
                ReadSite::Statement(target) => {
                    match statements.iter().position(|&candidate| candidate == target) {
                        Some(end) if end > start => end,
                        _ => continue,
                    }
                }
                ReadSite::Terminator(target) if target == block => statements.len(),
                _ => continue,
            };
            if statements[start + 1..end].iter().any(|&stmt_idx| {
                let stmt = editor.statement(stmt_idx);
                super::statement_defined(stmt) == Some(source.local)
                    || matches!(
                        stmt.kind,
                        StatementKind::StorageLive(local) | StatementKind::StorageDead(local) if local == source.local
                    )
            }) {
                continue;
            }
            let rewritten = match site {
                ReadSite::Statement(target) => {
                    let mut kind = editor.statement(target).kind.clone();
                    if let StatementKind::Assign(_, rvalue) = &mut kind {
                        if rewrite_rvalue(rvalue, place.local, source.local) {
                            editor.set_statement(target, kind);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                ReadSite::Terminator(target) => {
                    let mut terminator = editor.terminator(target).clone();
                    if let Terminator::SwitchInt { value, .. } = &mut terminator {
                        if rewrite_operand(value, place.local, source.local) {
                            editor.set_terminator(target, terminator);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
            };
            if rewritten {
                editor.remove_statement(block, index);
                changed = true;
            }
        }
    }
    Ok(changed)
}

fn rewrite_operand(operand: &mut Operand, from: LocalId, to: LocalId) -> bool {
    match operand {
        Operand::Copy(place) if place.local == from => {
            place.local = to;
            true
        }
        _ => false,
    }
}

fn rewrite_rvalue(rvalue: &mut Rvalue, from: LocalId, to: LocalId) -> bool {
    match rvalue {
        Rvalue::Use(operand) | Rvalue::UnaryOp { operand, .. } => {
            rewrite_operand(operand, from, to)
        }
        Rvalue::BinaryOp { left, right, .. } | Rvalue::Compare { left, right, .. } => {
            rewrite_operand(left, from, to) | rewrite_operand(right, from, to)
        }
        Rvalue::CheckedOp { operands, .. }
        | Rvalue::Aggregate { operands, .. }
        | Rvalue::AllocObject { operands, .. }
        | Rvalue::Intrinsic { operands, .. } => {
            let mut changed = false;
            for operand in operands {
                changed |= rewrite_operand(operand, from, to);
            }
            changed
        }
        Rvalue::Repeat { operand, .. }
        | Rvalue::Cast { operand, .. }
        | Rvalue::DynErase { operand, .. } => rewrite_operand(operand, from, to),
        Rvalue::AllocArray { length, .. } => rewrite_operand(length, from, to),
        Rvalue::Discriminant(place)
        | Rvalue::Len(place)
        | Rvalue::ValueCopy(place)
        | Rvalue::CowSnapshot(place) => {
            if place.local == from {
                place.local = to;
                true
            } else {
                false
            }
        }
        // 借用的是具体槽而不是当时的值；传播到原槽会让后续重新绑定改变指向。
        Rvalue::Ref(_)
        | Rvalue::RawAddress(_)
        | Rvalue::StackSlotAddress(_)
        | Rvalue::FunctionValue(_) => false,
    }
}

/// 块内 CSE：同一 block 内相同纯 `Rvalue` 只计算一次。
fn cse(editor: &mut Editor) -> bool {
    let mut changed = false;
    let mut seen: HashMap<Vec<u8>, LocalId> = HashMap::new();
    let mut key_buf = Vec::with_capacity(32);
    let mut defined_in_block = LocalSet::new();
    let mut locals = LocalSet::new();
    let block_count = editor.body().blocks.len();
    for block_idx in 0..block_count {
        let block = BlockId(block_idx as u32);
        let Some(stmt_len) = editor.block(block).map(|data| data.statements.len()) else {
            continue;
        };
        if stmt_len < 2 {
            continue;
        }
        seen.clear();
        defined_in_block.clear();
        for pos in 0..stmt_len {
            let index = editor.block(block).expect("活跃 block").statements[pos];
            let rewrite = {
                let statement = editor.statement(index);
                let StatementKind::Assign(place, rvalue) = &statement.kind else {
                    if let Some(defined) = super::statement_defined(statement) {
                        defined_in_block.insert(defined);
                    }
                    continue;
                };
                if !place.is_local() || !pure_rvalue(rvalue) {
                    if let Some(defined) = super::statement_defined(statement) {
                        defined_in_block.insert(defined);
                    }
                    continue;
                }
                locals.clear();
                rvalue_locals(rvalue, &mut locals);
                locals.remove(place.local);
                if locals.iter().any(|local| defined_in_block.contains(local)) {
                    defined_in_block.insert(place.local);
                    continue;
                }
                key_buf.clear();
                encode_rvalue_key(rvalue, &mut key_buf);
                let dest = *place;
                let action = match seen.get(key_buf.as_slice()).copied() {
                    Some(existing) if !defined_in_block.contains(existing) => {
                        Some((dest, existing))
                    }
                    _ => {
                        seen.insert(key_buf.clone(), dest.local);
                        None
                    }
                };
                defined_in_block.insert(dest.local);
                action
            };
            if let Some((place, existing)) = rewrite {
                editor.set_statement(
                    index,
                    StatementKind::Assign(
                        place,
                        Rvalue::Use(Operand::Copy(Place::local(existing))),
                    ),
                );
                changed = true;
            }
        }
    }
    changed
}

fn encode_rvalue_key(rvalue: &Rvalue, key: &mut Vec<u8>) {
    match rvalue {
        Rvalue::Use(operand) => {
            key.push(0);
            operand_key(key, operand);
        }
        Rvalue::UnaryOp { op, operand } => {
            key.extend_from_slice(&[1, unary_tag(*op)]);
            operand_key(key, operand);
        }
        Rvalue::BinaryOp { op, left, right } => {
            key.extend_from_slice(&[2, binary_tag(*op)]);
            operand_key(key, left);
            operand_key(key, right);
        }
        Rvalue::Compare { op, left, right } => {
            key.extend_from_slice(&[3, compare_tag(*op)]);
            operand_key(key, left);
            operand_key(key, right);
        }
        Rvalue::Repeat { operand, count } => {
            key.push(4);
            operand_key(key, operand);
            crate::canonical::encode_into(key, count).expect("常量长度规范编码");
        }
        Rvalue::Discriminant(place) => place_key(key, 5, *place),
        Rvalue::Len(place) => place_key(key, 6, *place),
        Rvalue::Ref(place) => place_key(key, 7, *place),
        Rvalue::RawAddress(place) => place_key(key, 8, *place),
        Rvalue::Cast { kind, operand, ty } => {
            key.extend_from_slice(&[9, cast_tag(*kind)]);
            operand_key(key, operand);
            key.extend_from_slice(&ty.0.to_le_bytes());
        }
        Rvalue::FunctionValue(candidate) => {
            key.push(10);
            key.extend_from_slice(&candidate.definition.0.to_le_bytes());
            key.extend_from_slice(&candidate.signature.0.to_le_bytes());
        }
        Rvalue::DynErase { operand, ty } => {
            key.push(11);
            operand_key(key, operand);
            key.extend_from_slice(&ty.0.to_le_bytes());
        }
        Rvalue::Aggregate { kind, operands } => {
            key.push(12);
            aggregate_key(key, kind);
            for operand in operands {
                operand_key(key, operand);
            }
        }
        Rvalue::StackSlotAddress(local) => {
            key.push(13);
            key.extend_from_slice(&local.0.to_le_bytes());
        }
        _ => unreachable!("GVN key 只接受 pure_rvalue"),
    }
}

fn aggregate_key(key: &mut Vec<u8>, kind: &super::super::body::AggregateKind) {
    match kind {
        super::super::body::AggregateKind::Tuple => key.push(0),
        super::super::body::AggregateKind::Array(ty) => {
            key.push(1);
            key.extend_from_slice(&ty.0.to_le_bytes());
        }
        super::super::body::AggregateKind::Adt { ty, variant } => {
            key.push(2);
            key.extend_from_slice(&ty.0.to_le_bytes());
            key.extend_from_slice(&variant.to_le_bytes());
        }
        super::super::body::AggregateKind::Union { ty, field } => {
            key.push(3);
            key.extend_from_slice(&ty.0.to_le_bytes());
            key.extend_from_slice(&field.to_le_bytes());
        }
        super::super::body::AggregateKind::Range => key.push(4),
        super::super::body::AggregateKind::Closure(definition)
        | super::super::body::AggregateKind::Coroutine(definition) => {
            key.push(5);
            key.extend_from_slice(&definition.0.to_le_bytes());
        }
    }
}

fn operand_key(key: &mut Vec<u8>, operand: &Operand) {
    match operand {
        Operand::Copy(place) => place_key(key, 0, *place),
        Operand::MoveInternal(place) => place_key(key, 1, *place),
        Operand::Constant(constant) => {
            key.push(2);
            key.extend_from_slice(&constant.0.to_le_bytes());
        }
        Operand::LateConstRef { expression } => {
            key.push(3);
            key.extend_from_slice(&expression.to_le_bytes());
        }
        Operand::Function(candidate) => {
            key.push(4);
            key.extend_from_slice(&candidate.definition.0.to_le_bytes());
            key.extend_from_slice(&candidate.signature.0.to_le_bytes());
        }
    }
}

fn place_key(key: &mut Vec<u8>, tag: u8, place: super::super::body::Place) {
    key.push(tag);
    key.extend_from_slice(&place.local.0.to_le_bytes());
    key.extend_from_slice(&place.projections.0.to_le_bytes());
    key.extend_from_slice(&place.projections.1.to_le_bytes());
}

fn unary_tag(op: super::super::body::UnaryOp) -> u8 {
    match op {
        super::super::body::UnaryOp::Neg => 0,
        super::super::body::UnaryOp::Not => 1,
    }
}

fn binary_tag(op: super::super::body::BinaryOp) -> u8 {
    match op {
        super::super::body::BinaryOp::Add => 0,
        super::super::body::BinaryOp::Sub => 1,
        super::super::body::BinaryOp::Mul => 2,
        super::super::body::BinaryOp::Div => 3,
        super::super::body::BinaryOp::Rem => 4,
        super::super::body::BinaryOp::BitAnd => 5,
        super::super::body::BinaryOp::BitOr => 6,
        super::super::body::BinaryOp::BitXor => 7,
        super::super::body::BinaryOp::Shl => 8,
        super::super::body::BinaryOp::Shr => 9,
    }
}

fn compare_tag(op: super::super::body::CompareOp) -> u8 {
    match op {
        super::super::body::CompareOp::Eq => 0,
        super::super::body::CompareOp::Ne => 1,
        super::super::body::CompareOp::Lt => 2,
        super::super::body::CompareOp::Le => 3,
        super::super::body::CompareOp::Gt => 4,
        super::super::body::CompareOp::Ge => 5,
    }
}

fn cast_tag(kind: super::super::body::CastKind) -> u8 {
    match kind {
        super::super::body::CastKind::Scalar => 0,
        super::super::body::CastKind::Pointer => 1,
        super::super::body::CastKind::Transmute => 2,
        super::super::body::CastKind::NeverTo => 3,
        super::super::body::CastKind::ArrayToSlice => 4,
        super::super::body::CastKind::Opaque => 5,
        super::super::body::CastKind::Instantiate => 6,
        super::super::body::CastKind::FunctionErase => 7,
        super::super::body::CastKind::AssumeInit => 8,
        super::super::body::CastKind::MaybeUninit => 9,
    }
}

fn pure_rvalue(rvalue: &Rvalue) -> bool {
    !matches!(
        rvalue,
        Rvalue::AllocObject { .. }
            | Rvalue::AllocArray { .. }
            | Rvalue::ValueCopy(_)
            | Rvalue::CowSnapshot(_)
            | Rvalue::Intrinsic { .. }
            | Rvalue::CheckedOp { .. }
    )
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn copy_propagation_preserves_consumed_slot_identity() {
        let original = LocalId(1);
        let temporary = LocalId(2);
        let mut borrowed = Operand::Copy(Place::local(temporary));
        let mut consumed = Operand::MoveInternal(Place::local(temporary));
        assert!(rewrite_operand(&mut borrowed, temporary, original));
        assert_eq!(borrowed, Operand::Copy(Place::local(original)));
        assert!(!rewrite_operand(&mut consumed, temporary, original));
        assert_eq!(consumed, Operand::MoveInternal(Place::local(temporary)));
        for mut address in [
            Rvalue::Ref(Place::local(temporary)),
            Rvalue::RawAddress(Place::local(temporary)),
        ] {
            let before = address.clone();
            assert!(!rewrite_rvalue(&mut address, temporary, original));
            assert_eq!(address, before);
        }
    }
}
