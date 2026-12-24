//! poll budget：叶分类、预算数据流与预算化 poll 插入。
//!
//! 插入规则保证：任意 poll-free 路径的饱和成本不超过 [`POLL_BUDGET`]，
//! 且任何无界环都被 poll 或 `NoSafepoint` 边界切断；可证明有界的计数循环
//! 允许保留为 poll-free 环（由 verifier 复核 trip count 与成本）。
use super::loops::{self, CountedLoop, InductionDomain, LoopInfo};
use super::policy::{POLL_BUDGET, POLL_FREE_LEAF_MAX_COST};
use super::rewrite::{Editor, InstRef, Term};
use crate::Diagnostic;
use crate::body::{
    BlockId, Body, Call, CallTarget, Condition, IntOp, Op, Origin, PollInterface, PollSummary,
    Provenance, SafepointKind, Type, ValueId, ValueType, range,
};
use crate::gir::body::CallKind;
use crate::hir;
use crate::target::TargetOracle;
use crate::{invalid, verify};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::NonZeroU32;

mod bounds;
mod sites;

use bounds::Bounds;

/// 每个实例的 (摘要, 是否 poll-free 叶)，以及给出机器 op 成本的目标 oracle。
struct CalleeInfo<'t> {
    summaries: BTreeMap<[u8; 32], (PollSummary, bool)>,
    target: &'t dyn TargetOracle,
}

impl<'t> CalleeInfo<'t> {
    fn new(target: &'t dyn TargetOracle) -> Self {
        Self {
            summaries: BTreeMap::new(),
            target,
        }
    }

    fn get(&self, key: &[u8; 32]) -> Option<&(PollSummary, bool)> {
        self.summaries.get(key)
    }

    fn insert(&mut self, key: [u8; 32], value: (PollSummary, bool)) {
        self.summaries.insert(key, value);
    }
}

/// world 级 poll：按调用图 SCC 求 (摘要, 叶) 不动点，再按不动点插入 poll 并标记调用。
///
/// `installed[i]` 为真的 body 来自内建函数表：它已是 poll 之后的形态，接口取自
/// `poll_interface`，既不参与不动点也不重建。安装集按 callee 闭合，安装 body 调用未安装
/// 实例说明函数表与本 world 不符，报 compiler invariant。
pub fn run_world(
    bodies: &mut Vec<Body>,
    installed: &[bool],
    module: &hir::Module,
    target: &dyn TargetOracle,
) -> Result<(), Diagnostic> {
    debug_assert_eq!(bodies.len(), installed.len());
    let index: BTreeMap<[u8; 32], usize> = bodies
        .iter()
        .enumerate()
        .map(|(index, body)| (body.instance, index))
        .collect();
    let callees: Vec<Vec<usize>> = bodies
        .iter()
        .map(|body| direct_callees(body, &index))
        .collect();
    let mut info = CalleeInfo::new(target);
    for (body, _) in bodies
        .iter()
        .zip(installed)
        .filter(|(_, installed)| **installed)
    {
        info.insert(
            body.instance,
            (body.poll_interface.summary, body.poll_interface.leaf),
        );
    }
    for (body, callees) in callees.iter().enumerate() {
        if installed[body] && callees.iter().any(|&callee| !installed[callee]) {
            return Err(invalid("内建函数表安装的 body 调用了未安装的实例"));
        }
    }
    let components = call_sccs(&callees);
    let mut component_of = vec![0usize; bodies.len()];
    for (component, members) in components.iter().enumerate() {
        for &body in members {
            component_of[body] = component;
        }
    }
    let recursive: Vec<bool> = (0..bodies.len())
        .map(|body| callees[body].contains(&body) || components[component_of[body]].len() > 1)
        .collect();
    // 安装 body 的 callee 全部已安装，因此一个分量要么整体安装、要么整体现算。
    for component in components.iter().filter(|members| !installed[members[0]]) {
        loop {
            let mut changed = false;
            for &body in component {
                let (summary, leaf) = analyze(&bodies[body], &info, recursive[body]);
                let key = bodies[body].instance;
                if info.get(&key).copied() != Some((summary, leaf)) {
                    info.insert(key, (summary, leaf));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }
    let mut rebuilt = Vec::with_capacity(bodies.len());
    for (body, installed) in bodies.drain(..).zip(installed) {
        if *installed {
            verify_summary(&body.name, analyze(&body, &info, false).0)?;
            rebuilt.push(body);
            continue;
        }
        let key = body.instance;
        let (fixpoint, leaf) = info.get(&key).copied().expect("每个现算 body 都在不动点里");
        let recursive_body = recursive[index[&key]];
        let mut editor = Editor::new(body);
        let mut changed = false;
        if !leaf {
            changed |= insert_polls(&mut editor, &info)?;
        }
        changed |= mark_calls(&mut editor, &info);
        if leaf {
            changed |= remove_entry_stack_check(&mut editor)?;
        }
        let mut body = if changed {
            editor.finish()?
        } else {
            editor.unchanged()
        };
        let (summary, _) = analyze(&body, &info, recursive_body);
        verify_summary(&body.name, summary)?;
        body.poll_summary = summary;
        body.poll_interface = PollInterface {
            summary: fixpoint,
            leaf,
        };
        if changed {
            verify::verify(&body, module, target)?;
        }
        rebuilt.push(body);
    }
    *bodies = rebuilt;
    Ok(())
}

/// 闭世界按实际被调者接口复核；单 body verifier 无法重建 Invoke 的叶分类。
fn verify_summary(name: &str, summary: PollSummary) -> Result<(), Diagnostic> {
    if summary.poll_free_cost > POLL_BUDGET || summary.has_poll_free_cycle {
        return Err(invalid(&format!(
            "{name}: 实际调用接口没有切断超限或无界 poll-free 路径"
        )));
    }
    Ok(())
}

fn direct_callees(body: &Body, index: &BTreeMap<[u8; 32], usize>) -> Vec<usize> {
    let mut callees = BTreeSet::new();
    let mut visit = |call: &crate::body::Call| {
        if let CallTarget::Instance(key) = call.target
            && let Some(target) = index.get(&key)
        {
            callees.insert(*target);
        }
    };
    for instruction in &body.instructions {
        match &instruction.op {
            Op::Call(call) | Op::ForeignCall(call) => visit(call),
            _ => {}
        }
    }
    for block in &body.blocks {
        match &block.terminator {
            crate::body::Terminator::Invoke { call, .. }
            | crate::body::Terminator::TailCall { call, .. } => visit(call),
            _ => {}
        }
    }
    callees.into_iter().collect()
}

/// 调用图 Tarjan；边指向被调者，分量按被调者优先的顺序返回。
fn call_sccs(callees: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let count = callees.len();
    let mut index = vec![u32::MAX; count];
    let mut low = vec![0u32; count];
    let mut on_stack = vec![false; count];
    let mut stack = Vec::new();
    let mut next = 0u32;
    let mut components = Vec::new();
    struct Frame {
        node: usize,
        next: usize,
    }
    for root in 0..count {
        if index[root] != u32::MAX {
            continue;
        }
        let mut frames = vec![Frame {
            node: root,
            next: 0,
        }];
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(frame) = frames.last_mut() {
            if frame.next < callees[frame.node].len() {
                let successor = callees[frame.node][frame.next];
                frame.next += 1;
                if index[successor] == u32::MAX {
                    index[successor] = next;
                    low[successor] = next;
                    next += 1;
                    stack.push(successor);
                    on_stack[successor] = true;
                    frames.push(Frame {
                        node: successor,
                        next: 0,
                    });
                } else if on_stack[successor] {
                    low[frame.node] = low[frame.node].min(index[successor]);
                }
                continue;
            }
            let node = frame.node;
            frames.pop();
            if let Some(parent) = frames.last() {
                low[parent.node] = low[parent.node].min(low[node]);
            }
            if low[node] == index[node] {
                let mut component = Vec::new();
                loop {
                    let member = stack.pop().expect("Tarjan 栈包含当前节点");
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                component.sort_unstable();
                components.push(component);
            }
        }
    }
    components
}

/// 计算摘要并分类叶。
fn analyze(body: &Body, info: &CalleeInfo, recursive: bool) -> (PollSummary, bool) {
    let (cost, cycle) = body_flow_with(body, info);
    let cycle = cycle.is_some();
    let entry_stack_check = entry_has_stack_check(body);
    let leaf = !recursive && classify_leaf(body, cost, cycle);
    (
        PollSummary {
            entry_stack_check,
            poll_free_cost: cost,
            has_poll_free_cycle: cycle,
        },
        leaf,
    )
}

pub fn has_linear_leaf_shape(body: &Body) -> bool {
    body.blocks.len() == 1
        && body.entry.index() == 0
        && matches!(
            body.blocks[0].terminator,
            crate::body::Terminator::Return { .. }
        )
        && body.blocks[0].instructions.start == 0
        && usize::try_from(body.blocks[0].instructions.end).expect("指令编号适配宿主")
            == body.instructions.len()
        && body.instructions.iter().all(|instruction| {
            instruction.safepoint.is_none()
                && matches!(
                    instruction.op,
                    Op::IConst(_)
                        | Op::FConst(_)
                        | Op::Integer(_)
                        | Op::Float(_)
                        | Op::Compare { .. }
                        | Op::Convert(_)
                        | Op::Vector(_)
                        | Op::Select
                )
        })
}

fn linear_leaf_cost(body: &Body, target: &dyn TargetOracle) -> u32 {
    body.instructions
        .iter()
        .map(|instruction| instruction.op.poll_cost_with(&body.assembly, target))
        .fold(0_u32, |cost, step| {
            cost.saturating_add(step).min(POLL_BUDGET.saturating_add(1))
        })
}

fn entry_has_stack_check(body: &Body) -> bool {
    let block = &body.blocks[body.entry.index()];
    range(&block.instructions).any(|index| matches!(body.instructions[index].op, Op::StackCheck))
}

fn classify_leaf(body: &Body, cost: u32, cycle: bool) -> bool {
    if cycle || cost > POLL_FREE_LEAF_MAX_COST {
        return false;
    }
    if body.stack_slots.iter().any(|slot| slot.bytes != 0)
        || body.signature.sret.is_some()
        || !body.signature.by_value.is_empty()
        || !body.environments.is_empty()
        || body
            .signature
            .parameters
            .iter()
            .any(|parameter| parameter.provenance == Some(Provenance::Stack))
        || body.edges.iter().any(|edge| edge.unwind)
    {
        return false;
    }
    for block in &body.blocks {
        if block.cleanup {
            return false;
        }
        match &block.terminator {
            crate::body::Terminator::Invoke { .. }
            | crate::body::Terminator::TailCall { .. }
            | crate::body::Terminator::ResumePanic { .. }
            | crate::body::Terminator::Trap { .. } => return false,
            _ => {}
        }
    }
    for instruction in &body.instructions {
        if matches!(instruction.op, Op::Call(_) | Op::ForeignCall(_)) {
            return false;
        }
        if let Some(point) = instruction.safepoint
            && body.safepoints[point.index()].kind != SafepointKind::StackCheck
        {
            return false;
        }
    }
    true
}

/// 单条指令的 (是否切断, 成本)。
fn op_flow(op: &Op, assembly: &[hir::Assembly], info: &CalleeInfo) -> (bool, u32) {
    if let Op::Call(call) | Op::ForeignCall(call) = op {
        return call_flow(call, info);
    }
    (
        op.poll_cut_point_with(assembly),
        op.poll_cost_with(assembly, info.target),
    )
}

fn call_flow(call: &Call, info: &CalleeInfo) -> (bool, u32) {
    if call.kind == CallKind::Managed
        && let CallTarget::Instance(key) = call.target
        && let Some((summary, true)) = info.get(&key)
    {
        return (false, 5u32.saturating_add(summary.poll_free_cost));
    }
    (!call.poll_free_leaf, 5)
}

fn editor_terminal_call(editor: &Editor, block: BlockId) -> Option<&Call> {
    match editor.terminator(block) {
        Term::Invoke { call, .. } | Term::TailCall { call, .. } => Some(call),
        _ => None,
    }
}

fn body_terminal_call(body: &Body, block: BlockId) -> Option<&Call> {
    match &body.blocks[block.index()].terminator {
        crate::body::Terminator::Invoke { call, .. }
        | crate::body::Terminator::TailCall { call, .. } => Some(call),
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
struct BlockTransfer {
    resets: bool,
    cost: u32,
    prefix: u32,
    peak_after_cut: u32,
    /// 循环 trip-count 证明使用总工作量，不能因某条分支中的 cut 丢掉前缀。
    work: u32,
}

impl BlockTransfer {
    fn push(&mut self, (cut, step): (bool, u32)) {
        if cut {
            self.reset();
        } else {
            self.cost = self.cost.saturating_add(step).min(POLL_BUDGET + 1);
            self.work = self.work.saturating_add(step).min(POLL_BUDGET + 1);
            if self.resets {
                self.peak_after_cut = self.peak_after_cut.max(self.cost);
            }
        }
    }

    fn apply(self, input: u32) -> u32 {
        if self.resets {
            self.cost
        } else {
            input
                .saturating_add(self.cost)
                .min(POLL_BUDGET.saturating_add(1))
        }
    }

    fn peak(self, input: u32) -> u32 {
        if self.resets {
            input
                .saturating_add(self.prefix)
                .min(POLL_BUDGET + 1)
                .max(self.peak_after_cut)
        } else {
            self.apply(input)
        }
    }

    fn reset(&mut self) {
        if !self.resets {
            self.prefix = self.cost;
        }
        self.resets = true;
        self.cost = 0;
    }
}

fn block_transfer<'a>(
    ops: impl IntoIterator<Item = &'a Op>,
    assembly: &[hir::Assembly],
    info: &CalleeInfo,
) -> BlockTransfer {
    let mut transfer = BlockTransfer::default();
    for op in ops {
        transfer.push(op_flow(op, assembly, info));
    }
    transfer
}

/// 通用预算数据流；返回每个 block 的输入、输出成本与所有区段的全局峰值。
fn propagate<I: IntoIterator<Item = BlockId>>(
    count: usize,
    entry: BlockId,
    order: &[BlockId],
    successors: impl Fn(BlockId) -> I,
    mut transfer: impl FnMut(BlockId) -> BlockTransfer,
    bounded: &Bounds,
) -> (Vec<u32>, Vec<u32>, u32) {
    let mut in_cost = vec![0u32; count];
    let mut out_cost = vec![0u32; count];
    // BlockId 是 arena 内的稠密下标；删除洞不在 order 中，不参与传播。
    debug_assert!(order.iter().all(|block| block.index() < count));
    let mut transfers = vec![BlockTransfer::default(); count];
    for &block in order {
        transfers[block.index()] = transfer(block);
    }
    let mut path_len = vec![0usize; count];
    let mut queued = vec![true; count];
    let mut queue: VecDeque<_> = order.iter().copied().collect();
    let mut max_seen = 0;
    in_cost[entry.index()] = 0;
    while let Some(block) = queue.pop_front() {
        queued[block.index()] = false;
        let input = in_cost[block.index()];
        let block_transfer = transfers[block.index()];
        let peak_input = bounded.peak_input(block, input);
        out_cost[block.index()] = block_transfer.apply(peak_input);
        max_seen = max_seen.max(block_transfer.peak(peak_input));
        for successor in successors(block) {
            if bounded.back_edges.contains(&(block, successor)) {
                continue;
            }
            // 只在 transfer 时加入历史迭代，不能写回 header 的原始入量形成虚拟自增。
            let current = block_transfer.apply(bounded.edge_input(block, successor, input));
            if in_cost[successor.index()] >= current {
                continue;
            }
            // 严格增长的见证路径若含有至少 V 条边，必含正成本、无 cut 的环；
            // 饱和其输出与继续绕环直到预算上界完全相同。cut transfer 为常量，
            // 不会重复严格增长，也不会把 cut 之前的成本带入后继。
            path_len[successor.index()] = if transfers[block.index()].resets {
                0
            } else {
                path_len[block.index()] + 1
            };
            in_cost[successor.index()] = if path_len[successor.index()] >= order.len() {
                POLL_BUDGET.saturating_add(1)
            } else {
                current
            };
            if !queued[successor.index()] {
                queued[successor.index()] = true;
                queue.push_back(successor);
            }
        }
    }
    (in_cost, out_cost, max_seen)
}

/// 从 body 自身的 `poll_free_leaf` 标记构造叶信息（叶成本未知按 0 计）。
fn leaf_flags<'t>(body: &Body, target: &'t dyn TargetOracle) -> CalleeInfo<'t> {
    let mut info = CalleeInfo::new(target);
    let mut record = |call: &crate::body::Call| {
        if call.poll_free_leaf
            && let CallTarget::Instance(key) = call.target
        {
            info.insert(key, (PollSummary::default(), true));
        }
    };
    for instruction in &body.instructions {
        match &instruction.op {
            Op::Call(call) | Op::ForeignCall(call) => record(call),
            _ => {}
        }
    }
    for block in &body.blocks {
        match &block.terminator {
            crate::body::Terminator::Invoke { call, .. }
            | crate::body::Terminator::TailCall { call, .. } => record(call),
            _ => {}
        }
    }
    info
}

/// verifier 与分类器共享一份只读 CFG/循环摘要。
pub fn body_flow(body: &Body, target: &dyn TargetOracle) -> (u32, Option<BlockId>) {
    body_flow_with(body, &leaf_flags(body, target))
}

fn body_flow_with(body: &Body, info: &CalleeInfo) -> (u32, Option<BlockId>) {
    if has_linear_leaf_shape(body) {
        return (linear_leaf_cost(body, info.target), None);
    }
    // 无环且全可达的 CFG 绝无循环：直接按逆后序单遍前向传播成本，免去克隆整张 Body 构造 `Editor` 与循环分析。
    let order = super::graph::reverse_postorder(body);
    if order.len() == body.blocks.len() {
        let mut rpo_pos = vec![0u32; body.blocks.len()];
        for (pos, &block) in order.iter().enumerate() {
            rpo_pos[block.index()] = pos as u32;
        }
        let acyclic = body
            .edges
            .iter()
            .all(|edge| rpo_pos[edge.from.index()] < rpo_pos[edge.to.index()]);
        if acyclic {
            return (acyclic_body_cost(body, &order, info), None);
        }
    }
    let view = Editor::graph_view(body);
    let bounded = Bounds::new(&view, &loops::analyze(&view), info);
    let cost = body_costs(body, info, &bounded).2;
    (cost, clean_cycle(body, info, &bounded.back_edges))
}

/// 无环全可达 CFG 的单遍拓扑前向成本传播；结果与通用不动点传播完全等价。
fn acyclic_body_cost(body: &Body, order: &[BlockId], info: &CalleeInfo) -> u32 {
    let mut in_cost = vec![0u32; body.blocks.len()];
    let mut max_seen = 0u32;
    for &block in order {
        let input = in_cost[block.index()];
        let transfer = body_transfer(body, block, info);
        let current = transfer.apply(input);
        max_seen = max_seen.max(transfer.peak(input));
        for successor in body.successors(block) {
            let slot = &mut in_cost[successor.index()];
            if current > *slot {
                *slot = current;
            }
        }
    }
    max_seen
}

#[cfg(any(test, feature = "test-support"))]
pub fn body_poll_free_cost(body: &Body, target: &dyn TargetOracle) -> u32 {
    body_flow(body, target).0
}

#[cfg(any(test, feature = "test-support"))]
pub fn body_clean_cycle(body: &Body, target: &dyn TargetOracle) -> Option<BlockId> {
    body_flow(body, target).1
}

#[cfg(any(test, feature = "test-support"))]
pub fn generic_body_flow(body: &Body, target: &dyn TargetOracle) -> (u32, Option<BlockId>) {
    let info = leaf_flags(body, target);
    let view = Editor::graph_view(body);
    let bounded = Bounds::new(&view, &loops::analyze(&view), &info);
    (
        body_costs(body, &info, &bounded).2,
        clean_cycle(body, &info, &bounded.back_edges),
    )
}

fn body_costs(body: &Body, info: &CalleeInfo, bounded: &Bounds) -> (Vec<u32>, Vec<u32>, u32) {
    let order = super::graph::reverse_postorder(body);
    let entry = body.entry;
    propagate(
        body.blocks.len(),
        entry,
        &order,
        |block| body.successors(block),
        |block| body_transfer(body, block, info),
        bounded,
    )
}

fn editor_costs(editor: &Editor, info: &CalleeInfo, bounded: &Bounds) -> (Vec<u32>, Vec<u32>, u32) {
    let order = editor.reverse_postorder();
    propagate(
        editor.blocks.len(),
        editor.entry(),
        &order,
        |block| editor.successors(block),
        |block| editor_transfer(editor, block, info),
        bounded,
    )
}

fn editor_transfer(editor: &Editor, block: BlockId, info: &CalleeInfo) -> BlockTransfer {
    let mut transfer = block_transfer(
        (0..editor.instruction_count(block))
            .filter(|index| !editor.instruction((block, *index)).removed)
            .map(|index| &editor.instruction((block, index)).op),
        &editor.assembly,
        info,
    );
    if let Some(call) = editor_terminal_call(editor, block) {
        transfer.push(call_flow(call, info));
    }
    transfer
}

fn body_transfer(body: &Body, block: BlockId, info: &CalleeInfo) -> BlockTransfer {
    let data = &body.blocks[block.index()];
    let mut transfer = block_transfer(
        range(&data.instructions).map(|index| &body.instructions[index].op),
        &body.assembly,
        info,
    );
    if let Some(call) = body_terminal_call(body, block) {
        transfer.push(call_flow(call, info));
    }
    transfer
}

/// 找到第一个处于 poll-free 环内的 block（clean 子图的 SCC 或自环）。
fn clean_cycle(
    body: &Body,
    info: &CalleeInfo,
    bounded: &BTreeSet<(BlockId, BlockId)>,
) -> Option<BlockId> {
    let clean: Vec<bool> = body
        .blocks
        .iter()
        .enumerate()
        .map(|(index, _)| {
            let block = BlockId(super::super::body::id(index));
            let terminator_cut =
                body_terminal_call(body, block).is_some_and(|call| call_flow(call, info).0);
            !terminator_cut
                && range(&block_range(body, block)).all(|at| {
                    let op = &body.instructions[at].op;
                    !op_flow(op, &body.assembly, info).0
                })
        })
        .collect();
    let mut state = vec![0u8; body.blocks.len()];
    // 每个 DFS 栈帧持有一次借用迭代器，不在推进游标时重建后继集合。
    let successors = |block| {
        let clean = &clean;
        body.successors(block).filter(move |successor| {
            clean[successor.index()] && !bounded.contains(&(block, *successor))
        })
    };
    for root in 0..body.blocks.len() {
        if !clean[root] || state[root] != 0 {
            continue;
        }
        let root_block = BlockId(super::super::body::id(root));
        let mut stack = vec![(root_block, successors(root_block))];
        state[root] = 1;
        while let Some((block, next)) = stack.last_mut() {
            if let Some(successor) = next.next() {
                match state[successor.index()] {
                    0 => {
                        state[successor.index()] = 1;
                        stack.push((successor, successors(successor)));
                    }
                    1 => return Some(successor),
                    _ => {}
                }
            } else {
                state[block.index()] = 2;
                stack.pop();
            }
        }
    }
    None
}

fn block_range(body: &Body, block: BlockId) -> std::ops::Range<u32> {
    body.blocks[block.index()].instructions.clone()
}

fn editor_clean_cycle(
    editor: &Editor,
    info: &CalleeInfo,
    bounded: &BTreeSet<(BlockId, BlockId)>,
) -> Option<BlockId> {
    let live = editor.live_blocks();
    // Editor 的 block ID 来自稠密 arena，可有删除洞；洞在状态表中始终不可达。
    let slots = live
        .iter()
        .map(|block| block.index())
        .max()
        .map_or(0, |last| last + 1);
    debug_assert!(live.iter().all(|block| block.index() < slots));
    let mut clean = vec![false; slots];
    for &block in &live {
        let terminator_cut =
            editor_terminal_call(editor, block).is_some_and(|call| call_flow(call, info).0);
        clean[block.index()] = !terminator_cut
            && (0..editor.instruction_count(block)).all(|index| {
                let instruction = editor.instruction((block, index));
                instruction.removed || !op_flow(&instruction.op, &editor.assembly, info).0
            });
    }
    let clean_of = |block: BlockId| clean.get(block.index()).copied().unwrap_or(false);
    let mut state = vec![0u8; slots];
    let successors = |block| {
        let clean_of = &clean_of;
        editor.successors(block).filter(move |successor| {
            clean_of(*successor) && !bounded.contains(&(block, *successor))
        })
    };
    for root in &live {
        if !clean_of(*root) || state[root.index()] != 0 {
            continue;
        }
        let mut stack = vec![(*root, successors(*root))];
        state[root.index()] = 1;
        while let Some((block, next)) = stack.last_mut() {
            if let Some(successor) = next.next() {
                match state[successor.index()] {
                    0 => {
                        state[successor.index()] = 1;
                        stack.push((successor, successors(successor)));
                    }
                    1 => return Some(successor),
                    _ => {}
                }
            } else {
                state[block.index()] = 2;
                stack.pop();
            }
        }
    }
    None
}

/// 把 `poll_free_leaf` 写入所有 managed 直接调用。
fn mark_calls(editor: &mut Editor, info: &CalleeInfo) -> bool {
    let mut changed = false;
    for block in editor.live_blocks() {
        for index in 0..editor.instruction_count(block) {
            let at: InstRef = (block, index);
            let instruction = editor.instruction(at).clone();
            if instruction.removed {
                continue;
            }
            let (Op::Call(call) | Op::ForeignCall(call)) = &instruction.op else {
                continue;
            };
            if call.kind != CallKind::Managed {
                continue;
            }
            let CallTarget::Instance(key) = call.target else {
                continue;
            };
            let leaf = info.get(&key).is_some_and(|(_, leaf)| *leaf);
            if leaf == call.poll_free_leaf {
                continue;
            }
            let mut call = call.clone();
            call.poll_free_leaf = leaf;
            let op = match instruction.op {
                Op::Call(_) => Op::Call(call),
                _ => Op::ForeignCall(call),
            };
            editor.set_op(at, op);
            changed = true;
        }
    }
    changed
}

fn remove_entry_stack_check(editor: &mut Editor) -> Result<bool, Diagnostic> {
    let mut changed = false;
    let entry = editor.entry();
    for index in 0..editor.instruction_count(entry) {
        if matches!(editor.instruction((entry, index)).op, Op::StackCheck) {
            editor.remove_instruction((entry, index))?;
            changed = true;
        }
    }
    Ok(changed)
}

/// 循环切断点优先沿用原有 block 内位置；如果该处不可分割，则选择邻近合法边界。
fn insert_loop_poll(editor: &mut Editor, block: BlockId, interval: u32) -> Result<(), Diagnostic> {
    let interval = NonZeroU32::new(interval).expect("poll interval 非零");
    let at = loop_poll_site(editor, block)?;
    editor.insert_budget_poll(at, interval);
    Ok(())
}

fn loop_poll_site(editor: &Editor, block: BlockId) -> Result<InstRef, Diagnostic> {
    let count = editor.instruction_count(block);
    let preferred = (0..count)
        .find(|index| {
            let instruction = editor.instruction((block, *index));
            !instruction.removed && instruction.memory.is_some()
        })
        .unwrap_or(count);
    let boundaries = sites::legal_boundaries(editor, block);
    let position = (0..=preferred)
        .rev()
        .chain(preferred + 1..=count)
        .find(|position| boundaries[*position])
        .ok_or_else(|| {
            invalid(&format!(
                "{}: block {} 无合法循环 poll 边界",
                editor.name, block.0
            ))
        })?;
    Ok((block, position))
}

fn insert_polls(editor: &mut Editor, info: &CalleeInfo) -> Result<bool, Diagnostic> {
    let mut changed = false;
    // 已被 strip mining 的内层 header 由外层 poll 覆盖，不再单独插点。
    let mut stripped: BTreeSet<BlockId> = BTreeSet::new();
    // 每轮要么新增唯一的循环切断点/strip mining，要么在严格正成本的区段内插点，
    // 不可能反复在已有 cut 后插入零进展的 poll。大函数不受任意轮数限制。
    loop {
        let mut loops = loops::analyze(editor);
        loops.sort_unstable_by_key(|natural| (natural.blocks.len(), natural.header));
        let bounded = Bounds::new(editor, &loops, info);
        // 同一轮只读图共享整图成本；任何插点或 strip mining 都结束本轮并丢弃缓存。
        let mut costs = None;
        let mut handled = false;
        for natural in &loops {
            if stripped.contains(&natural.header) || loop_cut(editor, natural, info) {
                continue;
            }
            if bounded.is_bounded(natural.header) {
                continue;
            }
            if let Some(counted) = &natural.counted
                && strip_mine(editor, natural, counted, info, &bounded, &mut costs)?
            {
                stripped.insert(natural.header);
                editor.place_entry_constants();
                handled = true;
                changed = true;
                break;
            }
            let cost = bounded
                .cycles
                .get(&natural.header)
                .copied()
                .unwrap_or(POLL_BUDGET + 1);
            let interval = (POLL_BUDGET / cost.max(1)).max(1);
            let latch = natural.latches[0];
            insert_loop_poll(editor, latch, interval)?;
            changed = true;
            handled = true;
            break;
        }
        if handled {
            continue;
        }
        if let Some(block) = editor_clean_cycle(editor, info, &bounded.back_edges) {
            insert_loop_poll(editor, block, 1)?;
            changed = true;
            continue;
        }
        if let Some(at) = overflow_site(editor, info, &bounded)? {
            editor.insert_budget_poll(at, NonZeroU32::MIN);
            changed = true;
            continue;
        }
        return Ok(changed);
    }
}

/// 循环内是否已有切断点（含显式 poll 与 statepoint）。
fn loop_cut(editor: &Editor, natural: &LoopInfo, info: &CalleeInfo) -> bool {
    natural.blocks.iter().any(|block| {
        editor_terminal_call(editor, *block).is_some_and(|call| call_flow(call, info).0)
            || (0..editor.instruction_count(*block)).any(|index| {
                let instruction = editor.instruction((*block, index));
                !instruction.removed && op_flow(&instruction.op, &editor.assembly, info).0
            })
    })
}

/// 进入循环前的成本：preheader 的输入成本加上 preheader 自身的指令成本。
///
/// 度量的是「进入循环头时的累计成本」。strip mining 后内层循环的 preheader 变成新外层 header，
/// 该值恰好等于原 preheader 的输出成本；少算这部分会让内层被判为非豁免而被再次插点。
fn entry_cost(
    editor: &Editor,
    natural: &LoopInfo,
    info: &CalleeInfo,
    bounded: &Bounds,
    costs: &mut Option<Vec<u32>>,
) -> u32 {
    let Some(preheader) = editor
        .predecessors(natural.header)
        .into_iter()
        .filter_map(|edge| editor.edge(edge))
        .find(|edge| !natural.blocks.contains(&edge.from))
    else {
        return 0;
    };
    let incoming = costs
        .get_or_insert_with(|| editor_costs(editor, info, bounded).0)
        .get(preheader.from.index())
        .copied()
        .unwrap_or(0);

    editor_transfer(editor, preheader.from, info).apply(bounded.edge_input(
        preheader.from,
        natural.header,
        incoming,
    ))
}

fn trip_count(editor: &Editor, natural: &LoopInfo, counted: &CountedLoop) -> Option<u64> {
    let position = loops::induction_position(editor, natural, counted)?;
    let entry = editor.edge(loops::unique_entry(editor, natural)?)?;
    if super::constants::constant_bits(editor, *entry.arguments.get(position)?).is_none() {
        // strip mining 后的内层循环由循环外的 `iv + stride` 限定每次迭代次数。
        return strip_chunk_trips(editor, natural, counted);
    }
    loops::constant_trip_count(editor, natural, counted)
}

/// strip mining 后的内层循环：latch 以 `iv_next < chunk_limit` 退出，而 `chunk_limit` 在
/// 循环外由 `iv + stride` 计算，因此每次进入内层至多迭代 `stride / step` 次。
fn strip_chunk_trips(editor: &Editor, natural: &LoopInfo, counted: &CountedLoop) -> Option<u64> {
    if counted.step <= 0 || !matches!(counted.condition, Condition::Lt | Condition::Le) {
        return None;
    }
    let position = loops::induction_position(editor, natural, counted)?;
    let Term::Branch { condition, yes, no } = editor.terminator(counted.latch) else {
        return None;
    };
    let back = editor.edge(*yes)?;
    if back.to != natural.header || natural.blocks.contains(&editor.edge(*no)?.to) {
        return None;
    }
    let test = editor.defining_instruction(*condition)?;
    let Op::Compare {
        condition: Condition::Lt,
        signed,
    } = editor.instruction(test).op
    else {
        return None;
    };
    let [iv_next, limit] = editor.instruction(test).arguments.as_slice() else {
        return None;
    };
    if signed != counted.signed || back.arguments.get(position) != Some(iv_next) {
        return None;
    }
    let at = editor.defining_instruction(*limit)?;
    // chunk_limit 必须定义在循环外的外层 header，且由该 block 的参数与常量相加得到。
    let entry = loops::unique_entry(editor, natural)?;
    let entry_data = editor.edge(entry)?;
    let outer = entry_data.from;
    if at.0 != outer {
        return None;
    }
    let Op::Integer(IntOp::Add) = editor.instruction(at).op else {
        return None;
    };
    let [base, stride] = editor.instruction(at).arguments.as_slice() else {
        return None;
    };
    if entry_data.arguments.get(position) != Some(base)
        || !editor
            .block(outer)?
            .params
            .iter()
            .any(|param| param.value == *base)
    {
        return None;
    }
    let stride = super::constants::constant_bits(editor, *stride)?;
    if !guarded_chunk_entry(editor, outer, entry, *base, counted) {
        return None;
    }
    let bound = super::constants::constant_bits(editor, counted.bound)?;
    let domain = InductionDomain::new(editor.kind(counted.induction).ty, counted.signed)?;
    let step = counted.step as u64;
    (domain.chunk_fits(bound, stride) && stride.is_multiple_of(step)).then_some(stride / step)
}

/// 只有外层进入内层的实际条件限制了 induction，才能证明 limit 的加法不环绕。
fn guarded_chunk_entry(
    editor: &Editor,
    outer: BlockId,
    entry: crate::body::EdgeId,
    base: ValueId,
    counted: &CountedLoop,
) -> bool {
    let Term::Branch { condition, yes, .. } = editor.terminator(outer) else {
        return false;
    };
    if *yes != entry {
        return false;
    }
    let Some(test) = editor.defining_instruction(*condition) else {
        return false;
    };
    let instruction = editor.instruction(test);
    let Op::Compare { condition, signed } = instruction.op else {
        return false;
    };
    let [left, bound] = instruction.arguments.as_slice() else {
        return false;
    };
    condition == counted.condition
        && signed == counted.signed
        && *left == base
        && super::constants::constant_bits(editor, *bound)
            .zip(super::constants::constant_bits(editor, counted.bound))
            .is_some_and(|(a, b)| a == b)
}

fn overflow_site(
    editor: &Editor,
    info: &CalleeInfo,
    bounded: &Bounds,
) -> Result<Option<InstRef>, Diagnostic> {
    let order = editor.reverse_postorder();
    let (incoming, _, peak) = propagate(
        editor.blocks.len(),
        editor.entry(),
        &order,
        |block| editor.successors(block),
        |block| editor_transfer(editor, block, info),
        bounded,
    );
    if peak <= POLL_BUDGET {
        return Ok(None);
    }
    let mut overflowed = false;
    for block in order {
        let input = incoming[block.index()];
        let peak_input = bounded.peak_input(block, input);
        if editor_transfer(editor, block, info).peak(peak_input) > POLL_BUDGET {
            overflowed = true;
            if let Some(credit) = bounded.headers.get(&block) {
                // 虚拟迭代累计的超限起源于整个循环，而非一个虚构的指令位置。
                // 优先切断真实入口正成本；若终结调用的尾成本不可消去，则切回边。
                if let Some(at) = preheader_cut_site(editor, info, credit.preheader, input) {
                    return Ok(Some(at));
                }
                return loop_poll_site(editor, credit.latch)
                    .or_else(|_| loop_poll_site(editor, block))
                    .map(Some);
            }
            if let Some(at) = crossing_site(editor, block, info, input)? {
                return Ok(Some(at));
            }
        }
    }
    if overflowed {
        return Err(invalid(&format!(
            "{}: 未找到超限输入路径的起始区段",
            editor.name
        )));
    }
    Ok(None)
}

/// 从最后一个实际边界向前找能严格减少入口成本的切断点；不能越过已存在的 cut，
/// 也不能把仍会执行的终结调用、Flags 比较等尾部工作算成已消除。
fn preheader_cut_site(
    editor: &Editor,
    info: &CalleeInfo,
    preheader: BlockId,
    input: u32,
) -> Option<InstRef> {
    let mut tail = 0;
    if let Some(call) = editor_terminal_call(editor, preheader) {
        let (cut, cost) = call_flow(call, info);
        if cut {
            return None;
        }
        tail = cost;
    }
    let legal = sites::legal_boundaries(editor, preheader);
    for position in (0..legal.len()).rev() {
        if legal[position] && input > tail {
            return Some((preheader, position));
        }
        if position == 0 {
            break;
        }
        let instruction = editor.instruction((preheader, position - 1));
        if instruction.removed {
            continue;
        }
        let (cut, cost) = op_flow(&instruction.op, &editor.assembly, info);
        if cut {
            break;
        }
        tail = tail.saturating_add(cost).min(POLL_BUDGET + 1);
    }
    None
}

/// 找到第一次越过预算前最近的合法边界；cut 后零成本的边界不产生进展。
fn crossing_site(
    editor: &Editor,
    block: BlockId,
    info: &CalleeInfo,
    input: u32,
) -> Result<Option<InstRef>, Diagnostic> {
    let legal = sites::legal_boundaries(editor, block);
    let mut cost = input;
    let mut candidate = None;
    for (index, instruction) in editor
        .block(block)
        .expect("活跃 block")
        .insts
        .iter()
        .enumerate()
    {
        if instruction.removed {
            continue;
        }
        let (cut, step) = op_flow(&instruction.op, &editor.assembly, info);
        if cut {
            candidate = None;
            cost = 0;
            continue;
        }
        // 已超限的输入起源于前驱；只处理本块真正跨越预算的区段。
        if cost > POLL_BUDGET {
            continue;
        }
        if legal[index] && cost != 0 {
            candidate = Some((block, index));
        }
        cost = cost.saturating_add(step).min(POLL_BUDGET + 1);
        if cost > POLL_BUDGET {
            return candidate.map(Some).ok_or_else(|| {
                invalid(&format!(
                    "{}: block {} 指令 {} 前无合法预算 poll 边界",
                    editor.name, block.0, index
                ))
            });
        }
    }
    if let Some(call) = editor_terminal_call(editor, block) {
        let (cut, step) = call_flow(call, info);
        if !cut && cost <= POLL_BUDGET && cost.saturating_add(step) > POLL_BUDGET {
            let end = editor.instruction_count(block);
            if legal[end] && cost != 0 {
                candidate = Some((block, end));
            }
            return candidate.map(Some).ok_or_else(|| {
                invalid(&format!(
                    "{}: block {} 终结调用前无合法预算 poll 边界",
                    editor.name, block.0
                ))
            });
        }
    }
    Ok(None)
}

/// 把计数循环 strip mining 成「内层 poll-free + 外层每次 poll」。
fn strip_mine(
    editor: &mut Editor,
    natural: &LoopInfo,
    counted: &CountedLoop,
    info: &CalleeInfo,
    bounded: &Bounds,
    costs: &mut Option<Vec<u32>>,
) -> Result<bool, Diagnostic> {
    if counted.step <= 0
        || !matches!(counted.condition, Condition::Lt | Condition::Le)
        || !loops::header_is_pure_guard(editor, natural)
    {
        return Ok(false);
    }
    let header = natural.header;
    let latch = counted.latch;
    let Term::Jump(latch_edge) = editor.terminator(latch).clone() else {
        return Ok(false);
    };
    let Some(cycle) = bounded.cycles.get(&header).copied() else {
        return Ok(false);
    };
    if cycle == 0 || cycle > POLL_BUDGET {
        return Ok(false);
    }
    // 内层 strip 后多出 chunk 边界比较与分支，预留该比较的真实成本（机器 form 权重上界）：
    // 预留不足会让内层循环的总成本越过预算，从而被 clean-cycle 判定再次插点。
    let boundary = Op::Compare {
        condition: Condition::Lt,
        signed: counted.signed,
    }
    .poll_cost_with(&editor.assembly, info.target);
    // 外层 header 自身还要执行 `iv + stride` 与边界比较；strip 后内层循环的 preheader 就是它，
    // 因此这两条指令的成本也属于内层的入口成本（否则内层总成本会越过预算并被再次插点）。
    let stride_cost = Op::Integer(IntOp::Add).poll_cost_with(&editor.assembly, info.target);
    let entry = entry_cost(editor, natural, info, bounded, costs)
        .saturating_add(stride_cost)
        .saturating_add(boundary)
        .saturating_add(editor_transfer(editor, header, info).work);
    let available = POLL_BUDGET.saturating_sub(entry);
    let chunk = u64::from(available / cycle.saturating_add(boundary).max(1));
    if chunk < 2 {
        return Ok(false);
    }
    let Some(trips) = trip_count(editor, natural, counted) else {
        return Ok(false);
    };
    if chunk >= trips {
        return Ok(false);
    }
    let step = counted.step as u64;
    let stride = chunk.checked_mul(step);
    let Some(stride) = stride else {
        return Ok(false);
    };
    let Some(bound) = super::constants::constant_bits(editor, counted.bound) else {
        return Ok(false);
    };
    let Some(domain) = InductionDomain::new(editor.kind(counted.induction).ty, counted.signed)
    else {
        return Ok(false);
    };
    if !domain.chunk_fits(bound, stride) {
        return Ok(false);
    }
    let mut exits = editor.terminator(header).edges().filter(|edge| {
        editor
            .edge(*edge)
            .is_some_and(|data| !natural.blocks.contains(&data.to))
    });
    let Some(exit_edge) = exits.next() else {
        return Ok(false);
    };
    if exits.next().is_some() {
        return Ok(false);
    }
    drop(exits);
    let (exit_target, exit_values) = {
        let exit = editor.edge(exit_edge).expect("活跃边");
        (exit.to, exit.arguments.clone())
    };
    let header_params: Vec<ValueId> = editor
        .block(header)
        .expect("活跃 block")
        .params
        .iter()
        .map(|param| param.value)
        .collect();
    // outer 的 false 边绕过原 header。其出口实参必须是可直接重接的参数或循环外定义，
    // 且循环外的使用必须经出口参数合流，不能直接依赖原循环内的支配关系。
    if exit_values.iter().any(|value| {
        !header_params.contains(value) && loops::loop_definition(editor, natural, *value).is_some()
    }) || !loops::exits_via_edges(editor, natural)
    {
        return Ok(false);
    }
    let Some(position) = header_params
        .iter()
        .position(|value| *value == counted.induction)
    else {
        return Ok(false);
    };
    let iv_kind = editor.kind(counted.induction);
    let param_kinds: Vec<_> = editor
        .block(header)
        .expect("活跃 block")
        .params
        .iter()
        .map(|param| (editor.kind(param.value), param.source))
        .collect();
    let source = editor.block(header).expect("活跃 block").source.clone();
    let cleanup = editor.block(header).expect("活跃 block").cleanup;
    // 外层 header `H2` 携带与内层相同的循环参数；bound 在入口物化，避免依赖循环内定义。
    let outer = editor.add_block(param_kinds.clone(), source.clone(), cleanup);
    let outer_params: Vec<ValueId> = editor
        .block(outer)
        .expect("活跃 block")
        .params
        .iter()
        .map(|param| param.value)
        .collect();
    let outer_iv = outer_params[position];
    let stride_const = editor.constant(stride, iv_kind.ty);
    let bound_const = editor.constant(bound, iv_kind.ty);
    let chunk_limit = editor.emit(
        outer,
        Op::Integer(IntOp::Add),
        &[outer_iv, stride_const],
        &[(iv_kind, Origin::None)],
    )[0];
    let outer_condition = editor.emit(
        outer,
        Op::Compare {
            condition: counted.condition,
            signed: counted.signed,
        },
        &[outer_iv, bound_const],
        &[(ValueType::scalar(Type::I8), Origin::None)],
    )[0];
    let inner = editor.add_edge(outer, header, outer_params.clone());
    let exit_arguments: Vec<ValueId> = exit_values
        .iter()
        .map(
            |value| match header_params.iter().position(|param| param == value) {
                Some(index) => outer_params[index],
                None => *value,
            },
        )
        .collect();
    let leave = editor.add_edge(outer, exit_target, exit_arguments);
    editor.set_terminator(
        outer,
        Term::Branch {
            condition: outer_condition,
            yes: inner,
            no: leave,
        },
    );
    // preheader 改为进入外层。
    let preheader_edge = editor
        .predecessors(header)
        .into_iter()
        .find(|edge| {
            editor
                .edge(*edge)
                .is_some_and(|data| !natural.blocks.contains(&data.from))
        })
        .expect("循环已有 preheader");
    let preheader_arguments = editor
        .edge(preheader_edge)
        .expect("活跃边")
        .arguments
        .clone();
    editor.redirect_edge(preheader_edge, outer, preheader_arguments);
    // 内层 latch：`iv_next < chunk_limit ? header : outer_latch`。
    let latch_arguments = editor.edge(latch_edge).expect("活跃边").arguments.clone();
    let iv_next = latch_arguments[position];
    let latch_condition = editor.emit(
        latch,
        Op::Compare {
            condition: Condition::Lt,
            signed: counted.signed,
        },
        &[iv_next, chunk_limit],
        &[(ValueType::scalar(Type::I8), Origin::None)],
    )[0];
    let outer_latch = editor.add_block(param_kinds, source, cleanup);
    let outer_latch_params: Vec<ValueId> = editor
        .block(outer_latch)
        .expect("活跃 block")
        .params
        .iter()
        .map(|param| param.value)
        .collect();
    let (_, polled) = editor.insert_memory(
        (outer_latch, 0),
        Op::SafepointPoll {
            interval: NonZeroU32::new(1).expect("poll interval 非零"),
        },
        &[],
        &[],
        outer_latch_params[0],
    );
    let mut back_arguments = outer_latch_params.clone();
    back_arguments[0] = polled;
    let back = editor.add_edge(outer_latch, outer, back_arguments);
    editor.set_terminator(outer_latch, Term::Jump(back));
    let again = editor.add_edge(latch, outer_latch, latch_arguments);
    editor.set_terminator(
        latch,
        Term::Branch {
            condition: latch_condition,
            yes: latch_edge,
            no: again,
        },
    );
    Ok(true)
}

#[cfg(test)]
mod tests;
