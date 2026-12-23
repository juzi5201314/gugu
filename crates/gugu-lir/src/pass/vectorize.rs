//! 循环展开：把计数循环体复制若干次，展开因子由成本基线的向量能力决定。
//!
//! `vector_lowering == false` 时不生成任何 `V128`，只做标量展开；向量 lowering
//! 与校准 profile 由后端阶段提供。
use super::loops::{self, CountedLoop, LoopInfo};
use super::rewrite::{Editor, Term};
use crate::body::{BlockId, Condition, ValueId};
use crate::{BackendCostProfile, Diagnostic};
use std::collections::BTreeMap;

pub fn run(editor: &mut Editor, profile: &BackendCostProfile) -> Result<bool, Diagnostic> {
    let factor: u64 = if profile.vector_lowering { 4 } else { 2 };
    let mut changed = false;
    for natural in loops::analyze(editor) {
        let Some(counted) = natural.counted.clone() else {
            continue;
        };
        changed |= unroll(editor, &natural, &counted, factor)?;
    }
    Ok(changed)
}

fn unroll(
    editor: &mut Editor,
    natural: &LoopInfo,
    counted: &CountedLoop,
    factor: u64,
) -> Result<bool, Diagnostic> {
    if natural.blocks.len() != 3 {
        return Ok(false);
    }
    let header = natural.header;
    let latch = counted.latch;
    let Some(body) = natural
        .blocks
        .iter()
        .copied()
        .find(|block| *block != header && *block != latch)
    else {
        return Ok(false);
    };
    if !matches!(counted.condition, Condition::Lt | Condition::Le)
        || counted.step <= 0
        || !loops::header_is_pure_guard(editor, natural)
    {
        return Ok(false);
    }
    let body_params = editor.block(body).expect("活跃 block").params.len();
    let latch_params = editor.block(latch).expect("活跃 block").params.len();
    if body_params != 1 || latch_params != 1 {
        return Ok(false);
    }
    let Term::Branch { condition, yes, no } = editor.terminator(header).clone() else {
        return Ok(false);
    };
    let body_edge = if editor.edge(yes).is_some_and(|edge| edge.to == body) {
        yes
    } else if editor.edge(no).is_some_and(|edge| edge.to == body) {
        no
    } else {
        return Ok(false);
    };
    let _ = condition;
    let Term::Jump(body_to_latch) = editor.terminator(body).clone() else {
        return Ok(false);
    };
    if editor
        .edge(body_to_latch)
        .is_none_or(|edge| edge.to != latch)
    {
        return Ok(false);
    }
    let Term::Jump(latch_to_header) = editor.terminator(latch).clone() else {
        return Ok(false);
    };
    if editor
        .edge(latch_to_header)
        .is_none_or(|edge| edge.to != header)
    {
        return Ok(false);
    }
    let Some(trips) = loops::constant_trip_count(editor, natural, counted) else {
        return Ok(false);
    };
    if trips < factor || trips % factor != 0 {
        return Ok(false);
    }
    if !supported_operands(editor, natural, &[body, latch], counted.induction) {
        return Ok(false);
    }
    if !loops::effect_free(editor, natural) {
        return Ok(false);
    }
    let header_params = editor.block(header).expect("活跃 block").params.clone();
    let Some(position) = header_params
        .iter()
        .position(|param| param.value == counted.induction)
    else {
        return Ok(false);
    };
    let latch_arguments = editor
        .edge(latch_to_header)
        .expect("活跃边")
        .arguments
        .clone();
    let mut mem_out = latch_arguments[0];
    let mut iv_out = latch_arguments[position];
    let mem_kind = editor.kind(editor.block(body).expect("活跃 block").params[0].value);
    let body_source = editor.block(body).expect("活跃 block").source.clone();
    let body_cleanup = editor.block(body).expect("活跃 block").cleanup;
    let latch_source = editor.block(latch).expect("活跃 block").source.clone();
    let latch_cleanup = editor.block(latch).expect("活跃 block").cleanup;
    let mut current_latch = latch;
    let mut current_edge = Some(latch_to_header);
    for _ in 2..=factor {
        let body_copy = editor.add_block(vec![(mem_kind, None)], body_source.clone(), body_cleanup);
        let substitutions = BTreeMap::from([(counted.induction, iv_out)]);
        let empty = BTreeMap::new();
        loops::clone_block_into(editor, body, body_copy, &empty, &substitutions);
        let latch_copy =
            editor.add_block(vec![(mem_kind, None)], latch_source.clone(), latch_cleanup);
        loops::clone_block_into(editor, latch, latch_copy, &empty, &substitutions);
        // 把上一个 latch 接到这一份 body。
        let edge = editor.add_edge(current_latch, body_copy, vec![mem_out]);
        editor.set_terminator(current_latch, Term::Jump(edge));
        if let Some(previous) = current_edge.take() {
            editor.remove_edge(previous);
        }
        let copied = editor.terminator(latch_copy).clone();
        let Term::Jump(copied_edge) = copied else {
            return Err(crate::invalid("展开副本的 latch 不是无条件跳转"));
        };
        let arguments = editor.edge(copied_edge).expect("活跃边").arguments.clone();
        mem_out = arguments[0];
        iv_out = arguments[position];
        current_latch = latch_copy;
        current_edge = Some(copied_edge);
    }
    let _ = body_edge;
    Ok(true)
}

/// 各 block 独立重映射，不能把另一个副本中的值误用成原迭代的 SSA 值。
fn supported_operands(
    editor: &Editor,
    natural: &LoopInfo,
    blocks: &[BlockId],
    induction: ValueId,
) -> bool {
    for &block in blocks {
        let supported = |value: ValueId| {
            value == induction
                || loops::loop_definition(editor, natural, value).is_none_or(|owner| owner == block)
        };
        for index in 0..editor.instruction_count(block) {
            let instruction = editor.instruction((block, index));
            if instruction.removed {
                continue;
            }
            if !instruction.arguments.iter().copied().all(supported) {
                return false;
            }
            if instruction
                .memory
                .is_some_and(|memory| !supported(memory.input))
            {
                return false;
            }
        }
        if !editor.terminator(block).uses().into_iter().all(supported)
            || editor.terminator(block).edges().any(|edge| {
                editor
                    .edge(edge)
                    .is_none_or(|data| !data.arguments.iter().copied().all(supported))
            })
        {
            return false;
        }
    }
    true
}
