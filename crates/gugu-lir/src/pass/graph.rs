//! LIR CFG 分析：可达性、逆后序、支配与自然循环。
//!
//! 这些算法由固定管线的 pass 与结构 verifier 共用；`verify.rs` 不再保留私有副本。
use super::super::body::{BlockId, Body, id, range};
use super::super::invalid;
use crate::Diagnostic;

pub struct Graph {
    /// 逆后序；入口在前。
    pub order: Vec<BlockId>,
    /// 每条指令所属 block。
    pub instruction_blocks: Vec<BlockId>,
    dominators: Vec<BlockId>,
}

impl Graph {
    pub fn new(body: &Body) -> Result<Self, Diagnostic> {
        let mut seen = vec![false; body.blocks.len()];
        let mut postorder = Vec::new();
        let mut stack = vec![(body.entry, false)];
        while let Some((block, exiting)) = stack.pop() {
            if exiting {
                postorder.push(block);
                continue;
            }
            if std::mem::replace(&mut seen[block.index()], true) {
                continue;
            }
            stack.push((block, true));
            stack.extend(body.successors(block).map(|successor| (successor, false)));
        }
        if seen.iter().any(|seen| !seen) {
            return Err(invalid("LIR 含有未连接入口的 block"));
        }
        postorder.reverse();
        let mut rank = vec![0; body.blocks.len()];
        for (index, block) in postorder.iter().enumerate() {
            rank[block.index()] = index;
        }
        let mut dominators = vec![None; body.blocks.len()];
        dominators[body.entry.index()] = Some(body.entry);
        loop {
            let mut changed = false;
            for &block in postorder.iter().skip(1) {
                let mut next = None;
                for predecessor in
                    &body.predecessors[range(&body.blocks[block.index()].predecessors)]
                {
                    let predecessor = body.edges[predecessor.index()].from;
                    if dominators[predecessor.index()].is_none() {
                        continue;
                    }
                    next = Some(match next {
                        None => predecessor,
                        Some(previous) => intersect(previous, predecessor, &dominators, &rank),
                    });
                }
                if dominators[block.index()] != next {
                    dominators[block.index()] = next;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let dominators = dominators
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| invalid("支配树无法覆盖全部 block"))?;
        let mut instruction_blocks = vec![body.entry; body.instructions.len()];
        for (index, block) in body.blocks.iter().enumerate() {
            for instruction in range(&block.instructions) {
                instruction_blocks[instruction] = BlockId(id(index));
            }
        }
        Ok(Self {
            order: postorder,
            instruction_blocks,
            dominators,
        })
    }

    pub fn dominates(&self, dominator: BlockId, mut block: BlockId) -> bool {
        loop {
            if block == dominator {
                return true;
            }
            let parent = self.dominators[block.index()];
            if block == parent {
                return false;
            }
            block = parent;
        }
    }
}

fn intersect(
    mut left: BlockId,
    mut right: BlockId,
    dominators: &[Option<BlockId>],
    rank: &[usize],
) -> BlockId {
    while left != right {
        while rank[left.index()] > rank[right.index()] {
            left = dominators[left.index()].expect("已求得支配块");
        }
        while rank[right.index()] > rank[left.index()] {
            right = dominators[right.index()].expect("已求得支配块");
        }
    }
    left
}

/// 逆后序；入口在前，后继顺序与 terminator 边顺序一致。
pub fn reverse_postorder(body: &Body) -> Vec<BlockId> {
    reverse_postorder_from(body.blocks.len(), body.entry, |block| {
        body.successors(block)
    })
}

/// 基于后继闭包的逆后序。
pub fn reverse_postorder_from<I: IntoIterator<Item = BlockId>>(
    count: usize,
    entry: BlockId,
    successors: impl Fn(BlockId) -> I,
) -> Vec<BlockId> {
    let mut seen = vec![false; count];
    let mut postorder = Vec::with_capacity(count);
    let mut stack = vec![(entry, false)];
    while let Some((block, exiting)) = stack.pop() {
        if exiting {
            postorder.push(block);
            continue;
        }
        if std::mem::replace(&mut seen[block.index()], true) {
            continue;
        }
        stack.push((block, true));
        for successor in successors(block) {
            stack.push((successor, false));
        }
    }
    postorder.reverse();
    postorder
}

/// 迭代式支配树；存在不可达的活跃 block 时返回 `None`。
/// Editor 删除块会留下 arena 空位；空位不参加支配关系求解，只在返回表中自指。
pub fn dominators<I: IntoIterator<Item = BlockId>>(
    live: &[bool],
    entry: BlockId,
    successors: impl Fn(BlockId) -> I,
    predecessors: &[Vec<BlockId>],
) -> Option<Vec<BlockId>> {
    let count = live.len();
    debug_assert_eq!(predecessors.len(), count, "前驱表覆盖全部稠密 block ID");
    if !live[entry.index()] {
        return None;
    }
    let postorder = reverse_postorder_from(count, entry, &successors);
    if postorder.len() != live.iter().filter(|&&active| active).count()
        || postorder.iter().any(|block| !live[block.index()])
    {
        return None;
    }
    let mut rank = vec![0usize; count];
    for (index, block) in postorder.iter().enumerate() {
        rank[block.index()] = index;
    }
    let mut dominators: Vec<Option<BlockId>> = vec![None; count];
    dominators[entry.index()] = Some(entry);
    loop {
        let mut changed = false;
        for &block in postorder.iter().skip(1) {
            let mut next = None;
            for &predecessor in &predecessors[block.index()] {
                if dominators[predecessor.index()].is_none() {
                    continue;
                }
                next = Some(match next {
                    None => predecessor,
                    Some(previous) => intersect(previous, predecessor, &dominators, &rank),
                });
            }
            if dominators[block.index()] != next {
                dominators[block.index()] = next;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    dominators
        .into_iter()
        .enumerate()
        .map(|(index, dominator)| {
            if live[index] {
                dominator
            } else {
                Some(BlockId(id(index)))
            }
        })
        .collect()
}

/// 支配关系查询；`dominators` 来自 [`dominators`]。
pub fn dominates(dominators: &[BlockId], dominator: BlockId, mut block: BlockId) -> bool {
    loop {
        if block == dominator {
            return true;
        }
        let parent = dominators[block.index()];
        if block == parent {
            return false;
        }
        block = parent;
    }
}
