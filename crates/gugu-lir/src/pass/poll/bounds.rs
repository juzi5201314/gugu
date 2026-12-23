//! 有界循环的成本摘要：保留回边次数带来的工作量，而不展开 CFG。
use super::{BlockId, BlockTransfer, CalleeInfo, Editor, POLL_BUDGET, editor_transfer, trip_count};
use crate::pass::loops::{self, LoopInfo};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy)]
pub(super) struct HeaderCredit {
    pub(super) continuing: BlockId,
    pub(super) preheader: BlockId,
    pub(super) latch: BlockId,
    pub(super) before_body: u32,
    pub(super) before_exit: u32,
}

/// 成本上界与回边豁免分别记录：已经有强制 cut 的循环不需要虚拟迭代成本。
#[derive(Default)]
pub(super) struct Bounds {
    pub(super) back_edges: BTreeSet<(BlockId, BlockId)>,
    pub(super) headers: BTreeMap<BlockId, HeaderCredit>,
    pub(super) cycles: BTreeMap<BlockId, u32>,
    totals: BTreeMap<BlockId, u32>,
}

impl Bounds {
    pub(super) fn new(editor: &Editor, naturals: &[LoopInfo], info: &CalleeInfo) -> Self {
        if naturals.is_empty() {
            return Self::default();
        }
        let mut transfers = vec![BlockTransfer::default(); editor.blocks.len()];
        for block in editor.live_blocks() {
            transfers[block.index()] = editor_transfer(editor, block, info);
        }
        let mut ordered: Vec<_> = naturals.iter().collect();
        ordered.sort_unstable_by_key(|natural| (natural.blocks.len(), natural.header));
        let mut plan = Self::default();
        let mut proved_edges = BTreeSet::new();
        for (index, natural) in ordered.iter().enumerate() {
            let Some(cycle) = plan.iteration_work(
                editor,
                natural,
                &ordered[..index],
                &transfers,
                &proved_edges,
            ) else {
                continue;
            };
            plan.cycles.insert(natural.header, cycle);
            let Some(counted) = &natural.counted else {
                continue;
            };
            let Some(trips) = trip_count(editor, natural, counted) else {
                continue;
            };
            let repeated = repeated_work(trips, cycle);
            let total = add(repeated, transfers[natural.header.index()].work);
            if total > POLL_BUDGET {
                continue;
            }
            plan.totals.insert(natural.header, total);
            for &latch in &natural.latches {
                proved_edges.insert((latch, natural.header));
            }
            if clean_backedge_path(editor, natural, &transfers) {
                plan.exempt(editor, natural, trips, cycle, repeated);
            }
        }
        plan
    }

    pub(super) fn is_bounded(&self, header: BlockId) -> bool {
        self.totals.contains_key(&header)
    }

    /// 循环体路径最多已完成 T-1 次迭代，退出路径则可能已完成 T 次。
    pub(super) fn edge_input(&self, block: BlockId, successor: BlockId, input: u32) -> u32 {
        self.headers.get(&block).map_or(input, |credit| {
            add(
                input,
                if successor == credit.continuing {
                    credit.before_body
                } else {
                    credit.before_exit
                },
            )
        })
    }

    pub(super) fn peak_input(&self, block: BlockId, input: u32) -> u32 {
        self.headers
            .get(&block)
            .map_or(input, |credit| add(input, credit.before_exit))
    }

    fn exempt(
        &mut self,
        editor: &Editor,
        natural: &LoopInfo,
        trips: u64,
        cycle: u32,
        repeated: u32,
    ) {
        let Some(entry) = loops::unique_entry(editor, natural).and_then(|edge| editor.edge(edge))
        else {
            return;
        };
        let Some(continuing) = editor
            .successors(natural.header)
            .find(|target| natural.blocks.contains(target))
        else {
            return;
        };
        self.headers.insert(
            natural.header,
            HeaderCredit {
                continuing,
                preheader: entry.from,
                latch: natural.latches[0],
                before_body: repeated_work(trips.saturating_sub(1), cycle),
                before_exit: repeated,
            },
        );
        for &latch in &natural.latches {
            self.back_edges.insert((latch, natural.header));
        }
    }

    /// 子循环的完整成本替换其各 block 的单次成本；保守拒绝不可约或未知的嵌套环。
    fn iteration_work(
        &self,
        editor: &Editor,
        natural: &LoopInfo,
        smaller: &[&LoopInfo],
        transfers: &[BlockTransfer],
        proved_edges: &BTreeSet<(BlockId, BlockId)>,
    ) -> Option<u32> {
        let mut covered = BTreeSet::new();
        let mut direct_children: Vec<&LoopInfo> = Vec::new();
        let mut total = 0;
        for &child in smaller.iter().rev() {
            if child.blocks.is_disjoint(&natural.blocks) {
                continue;
            }
            if child.blocks == natural.blocks || !child.blocks.is_subset(&natural.blocks) {
                return None;
            }
            if direct_children
                .iter()
                .any(|parent| child.blocks.is_subset(&parent.blocks))
            {
                continue;
            }
            if !covered.is_disjoint(&child.blocks) {
                return None;
            }
            total = add(total, *self.totals.get(&child.header)?);
            covered.extend(child.blocks.iter().copied());
            direct_children.push(child);
        }
        if !acyclic_iteration(editor, natural, proved_edges) {
            return None;
        }
        Some(
            natural
                .blocks
                .difference(&covered)
                .fold(total, |total, block| {
                    add(total, transfers[block.index()].work)
                }),
        )
    }
}

fn add(left: u32, right: u32) -> u32 {
    left.saturating_add(right).min(POLL_BUDGET + 1)
}

fn repeated_work(trips: u64, cost: u32) -> u32 {
    (u128::from(trips) * u128::from(cost)).min(u128::from(POLL_BUDGET + 1)) as u32
}

fn acyclic_iteration(
    editor: &Editor,
    natural: &LoopInfo,
    proved_edges: &BTreeSet<(BlockId, BlockId)>,
) -> bool {
    let successors = |from| {
        editor.successors(from).filter(move |to| {
            *to != natural.header
                && natural.blocks.contains(to)
                && !proved_edges.contains(&(from, *to))
        })
    };
    let mut incoming: BTreeMap<_, _> = natural
        .blocks
        .iter()
        .map(|&block| (block, 0usize))
        .collect();
    for &block in &natural.blocks {
        for to in successors(block) {
            *incoming.get_mut(&to).expect("循环内目标") += 1;
        }
    }
    let mut ready: VecDeque<_> = incoming
        .iter()
        .filter_map(|(&block, &count)| (count == 0).then_some(block))
        .collect();
    let mut visited = 0;
    while let Some(block) = ready.pop_front() {
        visited += 1;
        for to in successors(block) {
            let count = incoming.get_mut(&to).expect("循环内目标");
            *count -= 1;
            if *count == 0 {
                ready.push_back(to);
            }
        }
    }
    visited == natural.blocks.len()
}

fn clean_backedge_path(editor: &Editor, natural: &LoopInfo, transfers: &[BlockTransfer]) -> bool {
    let mut seen = BTreeSet::new();
    let mut pending = vec![natural.header];
    while let Some(block) = pending.pop() {
        if transfers[block.index()].resets || !seen.insert(block) {
            continue;
        }
        if natural.latches.contains(&block) {
            return true;
        }
        pending.extend(
            editor
                .successors(block)
                .filter(|to| natural.blocks.contains(to)),
        );
    }
    false
}
