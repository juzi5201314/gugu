//! 自然循环分析与规范化：唯一 preheader 与规范 induction 变量。
use super::graph::dominates;
use super::rewrite::{Editor, Term};
use crate::Diagnostic;
use crate::body::{
    AliasClass, BlockId, Condition, EdgeId, IntOp, Memory, Op, Origin, Type, ValueId,
};
use std::collections::{BTreeMap, BTreeSet};

/// 单个自然循环的规范信息。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoopInfo {
    pub header: BlockId,
    pub latches: Vec<BlockId>,
    pub blocks: BTreeSet<BlockId>,
    pub preheader: Option<BlockId>,
    pub exits: Vec<EdgeId>,
    pub counted: Option<CountedLoop>,
}

/// 规范计数循环。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CountedLoop {
    pub induction: ValueId,
    pub step: i64,
    pub bound: ValueId,
    pub condition: Condition,
    pub signed: bool,
    pub test_block: BlockId,
    pub latch: BlockId,
}

/// 计数循环必须按 induction 的机器整数域解释常量，而不是把补码位串当作 u64 数值。
#[derive(Clone, Copy)]
pub(super) struct InductionDomain {
    bits: u32,
    signed: bool,
}

impl InductionDomain {
    pub(super) fn new(ty: Type, signed: bool) -> Option<Self> {
        ty.integer().then_some(())?;
        let bits = u32::try_from(ty.bytes()? * 8).ok()?;
        Some(Self { bits, signed })
    }

    pub(super) fn decode(self, raw: u64) -> i128 {
        let modulus = 1_i128 << self.bits;
        let value = i128::from(raw) & (modulus - 1);
        if self.signed && value >= modulus / 2 {
            value - modulus
        } else {
            value
        }
    }

    fn max(self) -> i128 {
        (1_i128 << (self.bits - u32::from(self.signed))) - 1
    }

    /// 最后一次 induction 更新也必须可表示；否则运行时环绕可能使循环永不退出。
    fn trips(self, initial: u64, bound: u64, step: i64, condition: Condition) -> Option<u64> {
        if step <= 0 {
            return None;
        }
        let initial = self.decode(initial);
        let bound = self.decode(bound);
        let step = i128::from(step);
        let trips = match condition {
            Condition::Lt if initial < bound => (bound - initial + step - 1) / step,
            Condition::Le if initial <= bound => (bound - initial) / step + 1,
            Condition::Lt | Condition::Le => 0,
            _ => return None,
        };
        if initial.checked_add(trips.checked_mul(step)?)? > self.max() {
            return None;
        }
        u64::try_from(trips).ok()
    }

    /// strip mining 的 chunk_limit 在所有进入内层的外层 induction 上必须不环绕。
    pub(super) fn chunk_fits(self, bound: u64, stride: u64) -> bool {
        let stride = i128::from(stride);
        stride > 0 && stride <= self.max() && self.decode(bound) + stride <= self.max()
    }
}

pub(super) fn induction_position(
    editor: &Editor,
    natural: &LoopInfo,
    counted: &CountedLoop,
) -> Option<usize> {
    editor
        .block(natural.header)?
        .params
        .iter()
        .position(|param| param.value == counted.induction)
}

/// 只接受唯一外部入边，避免用一个入口上的常量证明其它入口。
pub(super) fn unique_entry(editor: &Editor, natural: &LoopInfo) -> Option<EdgeId> {
    let mut incoming = editor
        .predecessors(natural.header)
        .into_iter()
        .filter(|edge| {
            editor
                .edge(*edge)
                .is_some_and(|data| !natural.blocks.contains(&data.from))
        });
    let edge = incoming.next()?;
    incoming.next().is_none().then_some(edge)
}

pub(super) fn constant_trip_count(
    editor: &Editor,
    natural: &LoopInfo,
    counted: &CountedLoop,
) -> Option<u64> {
    let position = induction_position(editor, natural, counted)?;
    let entry = editor.edge(unique_entry(editor, natural)?)?;
    let initial = super::constants::constant_bits(editor, *entry.arguments.get(position)?)?;
    let bound = super::constants::constant_bits(editor, counted.bound)?;
    let domain = InductionDomain::new(editor.kind(counted.induction).ty, counted.signed)?;
    domain.trips(initial, bound, counted.step, counted.condition)
}

/// 展开或分块会少执行原 header：只能绕过无事件锚点的纯比较与常量。
pub(super) fn header_is_pure_guard(editor: &Editor, natural: &LoopInfo) -> bool {
    if editor
        .lifetimes
        .iter()
        .any(|event| event.block == natural.header)
        || editor
            .root_inits
            .iter()
            .any(|event| event.block == natural.header)
    {
        return false;
    }
    editor.block(natural.header).is_some_and(|header| {
        header.insts.iter().all(|inst| {
            inst.removed || matches!(inst.op, Op::IConst(_) | Op::FConst(_) | Op::Compare { .. })
        })
    })
}

/// 循环内值的定义块，包括 block 参数。循环外值可在由唯一入边支配的副本中复用。
pub(super) fn loop_definition(
    editor: &Editor,
    natural: &LoopInfo,
    value: ValueId,
) -> Option<BlockId> {
    if let Some((block, _)) = editor.defining_instruction(value) {
        return natural.blocks.contains(&block).then_some(block);
    }
    natural.blocks.iter().copied().find(|block| {
        editor
            .block(*block)
            .is_some_and(|data| data.params.iter().any(|param| param.value == value))
    })
}

/// 识别全部 single-header 自然循环；顺序按 header 编号。
pub fn analyze(editor: &Editor) -> Vec<LoopInfo> {
    let Some(dominators) = editor.dominators() else {
        return Vec::new();
    };
    let mut loops: Vec<LoopInfo> = Vec::new();
    for block in editor.live_blocks() {
        for edge in editor.terminator(block).edges() {
            let Some(data) = editor.edge(edge) else {
                continue;
            };
            if !dominates(&dominators, data.to, block) {
                continue;
            }
            match loops.iter_mut().find(|natural| natural.header == data.to) {
                Some(existing) => {
                    if !existing.latches.contains(&block) {
                        existing.latches.push(block);
                    }
                }
                None => loops.push(LoopInfo {
                    header: data.to,
                    latches: vec![block],
                    blocks: BTreeSet::new(),
                    preheader: None,
                    exits: Vec::new(),
                    counted: None,
                }),
            }
        }
    }
    for natural in &mut loops {
        natural.latches.sort_unstable();
        let mut blocks = BTreeSet::from([natural.header]);
        for latch in &natural.latches {
            let mut stack = vec![*latch];
            while let Some(block) = stack.pop() {
                if blocks.insert(block) && block != natural.header {
                    for edge in editor.predecessors(block) {
                        if let Some(data) = editor.edge(edge) {
                            stack.push(data.from);
                        }
                    }
                }
            }
        }
        natural.blocks = blocks;
        natural.exits = editor
            .edges()
            .filter(|(_, edge)| {
                natural.blocks.contains(&edge.from) && !natural.blocks.contains(&edge.to)
            })
            .map(|(id, _)| id)
            .collect();
        natural.counted = counted_loop(editor, natural);
    }
    loops.sort_unstable_by_key(|natural| natural.header);
    loops
}

/// 规范化：为每个循环插入唯一 preheader。
pub fn canonicalize(editor: &mut Editor) -> Result<bool, Diagnostic> {
    let mut changed = false;
    for natural in analyze(editor) {
        if natural.preheader.is_some() {
            continue;
        }
        let header = natural.header;
        let outside: Vec<_> = editor
            .predecessors(header)
            .into_iter()
            .filter(|edge| {
                editor
                    .edge(*edge)
                    .is_some_and(|edge| !natural.blocks.contains(&edge.from))
            })
            .collect();
        if outside.is_empty() {
            continue;
        }
        if outside.len() == 1
            && editor
                .successors(editor.edge(outside[0]).expect("活跃边").from)
                .eq([header])
        {
            // 唯一外部前驱且它只跳到这里：直接复用。
            continue;
        }
        let params: Vec<_> = editor
            .block(header)
            .expect("活跃 block")
            .params
            .iter()
            .map(|param| (editor.kind(param.value), param.source))
            .collect();
        let source = editor.block(header).expect("活跃 block").source.clone();
        let cleanup = editor.block(header).expect("活跃 block").cleanup;
        let preheader = editor.add_block(params, source, cleanup);
        let arguments: Vec<_> = editor
            .block(preheader)
            .expect("活跃 block")
            .params
            .iter()
            .map(|param| param.value)
            .collect();
        let forward = push_edge(editor, preheader, header, arguments);
        editor.set_terminator(preheader, Term::Jump(forward));
        for edge in outside {
            let data = editor.edge(edge).expect("活跃边");
            let arguments = data.arguments.clone();
            editor.redirect_edge(edge, preheader, arguments);
        }
        changed = true;
    }
    Ok(changed)
}

fn push_edge(editor: &mut Editor, from: BlockId, to: BlockId, arguments: Vec<ValueId>) -> EdgeId {
    editor.add_edge(from, to, arguments)
}

/// 条件比较的真值必须与继续迭代的边对应；false 边继续时反转比较。
fn loop_condition(editor: &Editor, natural: &LoopInfo) -> Option<(ValueId, bool)> {
    let inside = |edge: EdgeId| {
        editor
            .edge(edge)
            .is_some_and(|data| natural.blocks.contains(&data.to))
    };
    let (value, yes, no) = match editor.terminator(natural.header) {
        Term::Branch { condition, yes, no } => (*condition, *yes, *no),
        // `while cond { .. }` 降为对布尔值的单 case `Switch`。
        Term::Switch {
            value,
            cases,
            otherwise,
        } => match cases.as_slice() {
            [(1, yes)] => (*value, *yes, *otherwise),
            [(0, no)] => (*value, *otherwise, *no),
            _ => return None,
        },
        _ => return None,
    };
    (inside(yes) != inside(no)).then_some((value, inside(yes)))
}

/// 识别规范计数循环：header 参数 phi、latch 加法更新、header 分支比较不变量。
fn counted_loop(editor: &Editor, natural: &LoopInfo) -> Option<CountedLoop> {
    if natural.latches.len() != 1 {
        return None;
    }
    let latch = natural.latches[0];
    let header = natural.header;
    let (condition, continues_on_true) = loop_condition(editor, natural)?;
    let test = editor.defining_instruction(condition)?;
    let test_instruction = editor.instruction(test);
    let Op::Compare { condition, signed } = &test_instruction.op else {
        return None;
    };
    let signed = *signed;
    let condition = if continues_on_true {
        *condition
    } else {
        match condition {
            Condition::Eq => Condition::Ne,
            Condition::Ne => Condition::Eq,
            Condition::Lt => Condition::Ge,
            Condition::Le => Condition::Gt,
            Condition::Gt => Condition::Le,
            Condition::Ge => Condition::Lt,
        }
    };
    let [left, right] = test_instruction.arguments.as_slice() else {
        return None;
    };
    let induction = *left;
    let domain = InductionDomain::new(editor.kind(induction).ty, signed)?;
    // induction 必须是 header 参数。
    let header_params = &editor.block(header)?.params;
    if !header_params.iter().any(|param| param.value == induction) {
        return None;
    }
    // latch 必须用 `induction + step` 更新。
    let mut step = None;
    for edge in editor.terminator(latch).edges() {
        let data = editor.edge(edge)?;
        if data.to != header {
            continue;
        }
        let position = header_params
            .iter()
            .position(|param| param.value == induction)?;
        let next = data.arguments[position];
        let at = editor.defining_instruction(next)?;
        let update = editor.instruction(at);
        let Op::Integer(IntOp::Add) = update.op else {
            return None;
        };
        let [base, increment] = update.arguments.as_slice() else {
            return None;
        };
        if !carries_induction(editor, natural, *base, induction) {
            return None;
        }
        let raw = super::constants::constant_bits(editor, *increment)?;
        let delta = i64::try_from(domain.decode(raw)).ok()?;
        if step.is_some_and(|previous| previous != delta) {
            return None;
        }
        step = Some(delta);
    }
    let step = step?;
    if step == 0 {
        return None;
    }
    // bound 必须在循环外定义，或是循环内定义的常量（常量与循环迭代无关）。
    if let Some(at) = editor.defining_instruction(*right)
        && natural.blocks.contains(&at.0)
        && !matches!(editor.instruction(at).op, Op::IConst(_) | Op::FConst(_))
    {
        return None;
    }
    Some(CountedLoop {
        induction,
        step,
        bound: *right,
        condition,
        signed,
        test_block: header,
        latch,
    })
}

/// `value` 是否携带本次迭代的 induction。内层循环可以通过多个块参数原样转发，
/// 但不能把外层 header 的其它参数（可能携带上一次迭代的值）当成本次 induction。
fn carries_induction(
    editor: &Editor,
    natural: &LoopInfo,
    value: ValueId,
    induction: ValueId,
) -> bool {
    if value == induction {
        return true;
    }
    let parameters: BTreeMap<_, _> = natural
        .blocks
        .iter()
        .copied()
        .filter(|block| *block != natural.header)
        .filter_map(|block| editor.block(block).map(|data| (block, data)))
        .flat_map(|(block, data)| {
            data.params
                .iter()
                .enumerate()
                .map(move |(position, param)| (param.value, (block, position)))
        })
        .collect();
    let mut pending = vec![value];
    let mut seen = BTreeSet::new();
    let mut grounded = false;
    while let Some(value) = pending.pop() {
        if value == induction {
            grounded = true;
            continue;
        }
        if !seen.insert(value) {
            continue;
        }
        let Some(&(block, position)) = parameters.get(&value) else {
            return false;
        };
        let incoming = editor.predecessors(block);
        if incoming.is_empty() {
            return false;
        }
        for edge in incoming {
            let Some(argument) = editor
                .edge(edge)
                .and_then(|edge| edge.arguments.get(position))
            else {
                return false;
            };
            pending.push(*argument);
        }
    }
    // 允许内层 phi 的原样转发环，但所有叶都必须是本次迭代的 induction。
    grounded
}

/// 被复制区间不得含 effect fence。
pub fn effect_free(editor: &Editor, natural: &LoopInfo) -> bool {
    // 复制路径尚不复制原始指令锚定的逐根初始化/寿命事件。
    if editor
        .lifetimes
        .iter()
        .any(|event| natural.blocks.contains(&event.block))
        || editor
            .root_inits
            .iter()
            .any(|event| natural.blocks.contains(&event.block))
    {
        return false;
    }
    for &block in &natural.blocks {
        for index in 0..editor.instruction_count(block) {
            let instruction = editor.instruction((block, index));
            if instruction.removed {
                continue;
            }
            let allowed = match &instruction.op {
                Op::Load(access) | Op::Store(access) => {
                    !access.volatile
                        && !matches!(access.alias, AliasClass::Atomic | AliasClass::Volatile)
                }
                op => !op.has_memory() && op.safepoint_kind().is_none(),
            };
            if !allowed {
                return false;
            }
        }
        if matches!(
            editor.terminator(block),
            Term::Invoke { .. } | Term::TailCall { .. }
        ) {
            return false;
        }
    }
    true
}

/// 克隆一组 block 及其内部边，返回旧→新 block 映射。
pub fn clone_subgraph(editor: &mut Editor, blocks: &[BlockId]) -> BTreeMap<BlockId, BlockId> {
    let mut block_map = BTreeMap::new();
    for &old in blocks {
        let data = editor.block(old).expect("活跃 block");
        let params: Vec<_> = data
            .params
            .iter()
            .map(|param| (editor.kind(param.value), param.source))
            .collect();
        let source = data.source.clone();
        let cleanup = data.cleanup;
        let new = editor.add_block(params, source, cleanup);
        block_map.insert(old, new);
    }
    // 所有定义先统一分配，后复制指令及边，才能使不同 block 的 SSA 使用
    // 与 Derived 来源一起指向当前副本，而不是仍引用原循环。
    let mut values = BTreeMap::new();
    for &old in blocks {
        values.extend(allocate_clone_values(editor, old, block_map[&old]));
    }
    remap_clone_origins(editor, &values, &values);
    for &old in blocks {
        let new = block_map[&old];
        clone_mapped_block(editor, old, new, &block_map, &values);
    }
    block_map
}

/// 把一个 block 的指令与终结符克隆到已存在的 `new`。
///
/// `new` 的参数必须与 `old` 逐位对应；`substitutions` 覆盖集合外值的引用，
/// `block_map` 用于把指向已克隆 block 的边改向到副本。
pub fn clone_block_into(
    editor: &mut Editor,
    old: BlockId,
    new: BlockId,
    block_map: &BTreeMap<BlockId, BlockId>,
    substitutions: &BTreeMap<ValueId, ValueId>,
) {
    let owned = allocate_clone_values(editor, old, new);
    let mut values: BTreeMap<_, _> = substitutions
        .iter()
        .map(|(&old, &new)| (editor.resolve(old), new))
        .collect();
    debug_assert!(
        owned.keys().all(|value| !values.contains_key(value)),
        "集合外 substitution 不能覆盖副本自身定义"
    );
    values.extend(owned.iter().map(|(&old, &new)| (old, new)));
    remap_clone_origins(editor, &owned, &values);
    clone_mapped_block(editor, old, new, block_map, &values);
}

/// block 自身的全部定义（包括不在 defining_instruction 表中的 Mem 与 Invoke）。
fn block_definitions(editor: &Editor, block: BlockId) -> Vec<ValueId> {
    let data = editor.block(block).expect("活跃 block");
    let mut values: Vec<_> = data.params.iter().map(|param| param.value).collect();
    for instruction in data.insts.iter().filter(|inst| !inst.removed) {
        values.extend(instruction.results.iter().copied());
        values.extend(instruction.memory.map(|memory| memory.output));
    }
    if let Term::Invoke {
        results, memory, ..
    } = &data.term
    {
        values.extend(results.iter().copied());
        values.push(memory.output);
    }
    values
}

/// 版本化或增加绕过原 header 的边后，循环外使用必须经出口边的 block 参数合流。
/// 原循环定义不再保证支配新增路径的出口。
pub(super) fn exits_via_edges(editor: &Editor, natural: &LoopInfo) -> bool {
    let locals: BTreeSet<_> = natural
        .blocks
        .iter()
        .flat_map(|&block| block_definitions(editor, block))
        .map(|value| editor.resolve(value))
        .collect();
    let local = |value| locals.contains(&editor.resolve(value));
    for block in editor
        .live_blocks()
        .into_iter()
        .filter(|block| !natural.blocks.contains(block))
    {
        let data = editor.block(block).expect("活跃 block");
        if data.insts.iter().filter(|inst| !inst.removed).any(|inst| {
            inst.arguments.iter().copied().any(local)
                || inst.memory.is_some_and(|memory| local(memory.input))
        }) || data.term.uses().into_iter().any(local)
            || data.term.edges().any(|edge| {
                editor
                    .edge(edge)
                    .is_none_or(|edge| edge.arguments.iter().copied().any(local))
            })
            || block_definitions(editor, block)
                .into_iter()
                .any(|value| matches!(editor.origin(value), Origin::Derived(base) if local(*base)))
        {
            return false;
        }
    }
    true
}

fn allocate_clone_values(
    editor: &mut Editor,
    old: BlockId,
    new: BlockId,
) -> BTreeMap<ValueId, ValueId> {
    let old_params: Vec<ValueId> = editor
        .block(old)
        .expect("活跃 block")
        .params
        .iter()
        .map(|param| param.value)
        .collect();
    let new_params: Vec<ValueId> = editor
        .block(new)
        .expect("活跃 block")
        .params
        .iter()
        .map(|param| param.value)
        .collect();
    debug_assert_eq!(old_params.len(), new_params.len());
    let mut value_map: BTreeMap<ValueId, ValueId> = old_params
        .iter()
        .zip(&new_params)
        .map(|(old, new)| (*old, *new))
        .collect();
    for value in block_definitions(editor, old)
        .into_iter()
        .skip(old_params.len())
    {
        let fresh = editor.fresh_value(editor.kind(value), Origin::None);
        value_map.insert(value, fresh);
    }
    value_map
}

fn mapped_value(editor: &Editor, values: &BTreeMap<ValueId, ValueId>, value: ValueId) -> ValueId {
    let value = editor.resolve(value);
    values.get(&value).copied().unwrap_or(value)
}

fn remap_clone_origins(
    editor: &mut Editor,
    owned: &BTreeMap<ValueId, ValueId>,
    values: &BTreeMap<ValueId, ValueId>,
) {
    for (&old, &new) in owned {
        editor.values[new.index()].origin = match editor.origin(old) {
            Origin::Derived(base) => Origin::Derived(mapped_value(editor, values, *base)),
            origin => origin.clone(),
        };
    }
}

fn clone_mapped_block(
    editor: &mut Editor,
    old: BlockId,
    new: BlockId,
    block_map: &BTreeMap<BlockId, BlockId>,
    values: &BTreeMap<ValueId, ValueId>,
) {
    let map = |editor: &Editor, value: ValueId| mapped_value(editor, values, value);
    for index in 0..editor.instruction_count(old) {
        let mut instruction = editor.instruction((old, index)).clone();
        if instruction.removed {
            continue;
        }
        instruction.arguments = instruction
            .arguments
            .iter()
            .map(|value| map(editor, *value))
            .collect();
        instruction.results = instruction
            .results
            .iter()
            .map(|value| values[value])
            .collect();
        instruction.memory = instruction.memory.map(|memory| Memory {
            input: map(editor, memory.input),
            output: values[&memory.output],
        });
        // 保留具体 SourceInfo，但新指令不能冒用原 InstId 的事件锚点。
        instruction.origin = None;
        editor.emit_raw(new, instruction);
    }
    let term = editor.terminator(old).clone();
    let remap_edge = |editor: &mut Editor, edge: EdgeId| -> EdgeId {
        let data = editor.edge(edge).expect("活跃边");
        let to = block_map.get(&data.to).copied().unwrap_or(data.to);
        let arguments = data
            .arguments
            .iter()
            .map(|value| map(editor, *value))
            .collect();
        let unwind = data.unwind;
        editor.add_edge_unwind(new, to, arguments, unwind)
    };
    let term = match term {
        Term::Jump(edge) => Term::Jump(remap_edge(editor, edge)),
        Term::Branch { condition, yes, no } => Term::Branch {
            condition: map(editor, condition),
            yes: remap_edge(editor, yes),
            no: remap_edge(editor, no),
        },
        Term::Switch {
            value,
            cases,
            otherwise,
        } => Term::Switch {
            value: map(editor, value),
            cases: cases
                .into_iter()
                .map(|(case, edge)| (case, remap_edge(editor, edge)))
                .collect(),
            otherwise: remap_edge(editor, otherwise),
        },
        Term::Invoke {
            call,
            arguments,
            results,
            memory,
            normal,
            unwind,
            safepoint,
        } => Term::Invoke {
            call,
            arguments: arguments.iter().map(|value| map(editor, *value)).collect(),
            results: results.iter().map(|value| values[value]).collect(),
            memory: Memory {
                input: map(editor, memory.input),
                output: values[&memory.output],
            },
            normal: remap_edge(editor, normal),
            unwind: remap_edge(editor, unwind),
            safepoint,
        },
        Term::Return { values, memory } => Term::Return {
            values: values.iter().map(|value| map(editor, *value)).collect(),
            memory: map(editor, memory),
        },
        Term::ResumePanic { memory } => Term::ResumePanic {
            memory: map(editor, memory),
        },
        Term::TailCall {
            call,
            arguments,
            memory,
        } => Term::TailCall {
            call,
            arguments: arguments.iter().map(|value| map(editor, *value)).collect(),
            memory: map(editor, memory),
        },
        Term::Trap { memory } => Term::Trap {
            memory: map(editor, memory),
        },
        Term::Unreachable { memory } => Term::Unreachable {
            memory: map(editor, memory),
        },
    };
    editor.set_terminator(new, term);
}

#[cfg(test)]
mod trip_tests {
    use super::{Condition, InductionDomain, Type};

    #[test]
    fn finite_trip_proof_respects_signed_lanes_and_wraparound() {
        let signed64 = InductionDomain::new(Type::I64, true).unwrap();
        let signed8 = InductionDomain::new(Type::I8, true).unwrap();
        let unsigned8 = InductionDomain::new(Type::I8, false).unwrap();
        let unsigned64 = InductionDomain::new(Type::I64, false).unwrap();
        assert_eq!(
            signed64.trips((-3_i64) as u64, 3, 1, Condition::Lt),
            Some(6)
        );
        assert_eq!(
            signed64.trips(i64::MIN as u64, i64::MAX as u64, 1, Condition::Lt),
            Some(u64::MAX)
        );
        assert_eq!(
            signed64.trips(i64::MIN as u64, i64::MAX as u64, 1, Condition::Le),
            None
        );
        assert_eq!(signed8.trips(253, 3, 1, Condition::Le), Some(7));
        assert_eq!(signed8.trips(126, 127, 1, Condition::Lt), Some(1));
        assert_eq!(signed8.trips(126, 127, 2, Condition::Lt), None);
        assert_eq!(signed8.trips(126, 127, 1, Condition::Le), None);
        assert_eq!(unsigned8.trips(254, 255, 1, Condition::Lt), Some(1));
        assert_eq!(unsigned8.trips(254, 255, 1, Condition::Le), None);
        assert_eq!(
            unsigned64.trips(u64::MAX - 1, u64::MAX, 2, Condition::Lt),
            None
        );
        assert_eq!(unsigned64.trips(u64::MAX, 3, 1, Condition::Lt), Some(0));
        assert_eq!(signed8.decode(255), -1);
        assert_eq!(unsigned8.decode(255), 255);
        assert!(signed8.chunk_fits(250, 12));
        assert!(!signed8.chunk_fits(126, 2));
        assert!(!unsigned8.chunk_fits(254, 2));
        assert!(!signed64.chunk_fits(i64::MAX as u64, 1));
    }

    #[test]
    fn finite_proofs_match_small_wrapping_execution() {
        let boundaries = [0_u8, 1, 126, 127, 128, 129, 254, 255];
        for signed in [false, true] {
            let domain = InductionDomain::new(Type::I8, signed).unwrap();
            for initial in boundaries {
                for bound in boundaries {
                    for step in [1_u8, 2, 3, 127] {
                        for condition in [Condition::Lt, Condition::Le] {
                            let Some(proven) = domain.trips(
                                u64::from(initial),
                                u64::from(bound),
                                i64::from(step),
                                condition,
                            ) else {
                                continue;
                            };
                            let number = |value: u8| {
                                if signed {
                                    i16::from(value as i8)
                                } else {
                                    i16::from(value)
                                }
                            };
                            let continues = |value| match condition {
                                Condition::Lt => number(value) < number(bound),
                                Condition::Le => number(value) <= number(bound),
                                _ => unreachable!(),
                            };
                            let mut current = initial;
                            for _ in 0..proven {
                                assert!(continues(current));
                                current = current.wrapping_add(step);
                            }
                            assert!(
                                !continues(current),
                                "{signed} {initial} {bound} {step} {condition:?} {proven}"
                            );
                        }
                    }
                }
            }
        }
    }
}
