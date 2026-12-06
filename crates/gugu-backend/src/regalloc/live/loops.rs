//! 循环使用成本：线性空间支配树、自然环回溯与全图强连通分量。

pub(super) fn depths(
    successors: &[Vec<usize>],
    predecessors: &[Vec<usize>],
    entry: usize,
) -> Vec<u32> {
    let count = successors.len();
    if count == 0 {
        return Vec::new();
    }
    // 块编号稠密且两张邻接表互为转置，由机器 CFG 构造；重复边保留原有加权次数。
    debug_assert_eq!(count, predecessors.len());
    debug_assert!(entry < count);
    debug_assert!(
        successors
            .iter()
            .chain(predecessors)
            .flatten()
            .all(|&node| node < count)
    );
    debug_assert!({
        let mut outgoing: Vec<_> = successors
            .iter()
            .enumerate()
            .flat_map(|(from, targets)| targets.iter().map(move |&to| (from, to)))
            .collect();
        let mut incoming: Vec<_> = predecessors
            .iter()
            .enumerate()
            .flat_map(|(to, sources)| sources.iter().map(move |&from| (from, to)))
            .collect();
        outgoing.sort_unstable();
        incoming.sort_unstable();
        outgoing == incoming
    });
    let traversal = Traversal::new(successors, entry);
    let dominators = Dominators::new(predecessors, &traversal);
    let mut depth = vec![0_u32; count];
    let mut seen = vec![false; count];
    let mut members = Vec::new();
    for (header, incoming) in predecessors.iter().enumerate() {
        for &tail in incoming {
            if !dominators.contains(header, tail, &traversal) {
                continue;
            }
            members.clear();
            members.push(tail);
            seen[tail] = true;
            let mut cursor = 0;
            while cursor < members.len() {
                let member = members[cursor];
                cursor += 1;
                for &next in &predecessors[member] {
                    if next != header
                        && !seen[next]
                        && dominators.contains(header, next, &traversal)
                    {
                        seen[next] = true;
                        members.push(next);
                    }
                }
            }
            for &member in &members {
                depth[member] = depth[member].saturating_add(1);
                seen[member] = false;
            }
        }
    }
    cover_cycles(predecessors, &traversal.postorder, &mut depth);
    depth
}

struct Traversal {
    /// DFS 编号从 1 开始；0 是链表/并查集的空节点，编号不超过块数。
    rank: Vec<usize>,
    blocks: Vec<usize>,
    parents: Vec<usize>,
    reachable: usize,
    postorder: Vec<usize>,
}

impl Traversal {
    fn new(successors: &[Vec<usize>], entry: usize) -> Self {
        let count = successors.len();
        let mut traversal = Self {
            rank: vec![0; count],
            blocks: Vec::with_capacity(count),
            parents: vec![0; count + 1],
            reachable: 0,
            postorder: Vec::with_capacity(count),
        };
        let mut stack = Vec::new();
        traversal.visit(successors, entry, &mut stack);
        traversal.reachable = traversal.blocks.len();
        for block in 0..count {
            if traversal.rank[block] == 0 {
                traversal.visit(successors, block, &mut stack);
            }
        }
        debug_assert_eq!(traversal.blocks.len(), count);
        traversal
    }

    fn visit(&mut self, successors: &[Vec<usize>], root: usize, stack: &mut Vec<(usize, usize)>) {
        self.blocks.push(root);
        self.rank[root] = self.blocks.len();
        stack.push((root, 0));
        while let Some((block, next)) = stack.last_mut() {
            if let Some(&child) = successors[*block].get(*next) {
                *next += 1;
                if self.rank[child] == 0 {
                    self.blocks.push(child);
                    let rank = self.blocks.len();
                    debug_assert!(rank < self.parents.len());
                    self.rank[child] = rank;
                    self.parents[rank] = self.rank[*block];
                    stack.push((child, 0));
                }
            } else {
                self.postorder.push(*block);
                stack.pop();
            }
        }
    }
}

struct Dominators {
    enter: Vec<usize>,
    exit: Vec<usize>,
}

impl Dominators {
    fn new(predecessors: &[Vec<usize>], traversal: &Traversal) -> Self {
        let count = traversal.reachable;
        let mut links = Links::new(count);
        let mut immediate = vec![0; count + 1];
        let mut buckets = vec![0; count + 1];
        let mut next = vec![0; count + 1];
        for node in (2..=count).rev() {
            for &predecessor in &predecessors[traversal.blocks[node - 1]] {
                let predecessor = traversal.rank[predecessor];
                if predecessor <= count {
                    let label = links.eval(predecessor);
                    links.semi[node] = links.semi[node].min(links.semi[label]);
                }
            }
            let semi = links.semi[node];
            next[node] = buckets[semi];
            buckets[semi] = node;
            let parent = traversal.parents[node];
            links.ancestor[node] = parent;
            let mut pending = std::mem::take(&mut buckets[parent]);
            while pending != 0 {
                let label = links.eval(pending);
                immediate[pending] = if links.semi[label] < links.semi[pending] {
                    label
                } else {
                    parent
                };
                pending = next[pending];
            }
        }
        for node in 2..=count {
            if immediate[node] != links.semi[node] {
                immediate[node] = immediate[immediate[node]];
            }
        }
        Self::intervals(&immediate)
    }

    fn intervals(immediate: &[usize]) -> Self {
        let mut first_child = vec![0; immediate.len()];
        let mut sibling = vec![0; immediate.len()];
        for node in 2..immediate.len() {
            let parent = immediate[node];
            debug_assert!(parent != 0 && parent < immediate.len());
            sibling[node] = first_child[parent];
            first_child[parent] = node;
        }
        let mut result = Self {
            enter: vec![0; immediate.len()],
            exit: vec![0; immediate.len()],
        };
        let mut clock = 1;
        let mut stack = vec![(1, first_child[1])];
        while let Some((node, child)) = stack.last_mut() {
            if *child == 0 {
                result.exit[*node] = clock;
                stack.pop();
            } else {
                let next = *child;
                *child = sibling[next];
                result.enter[next] = clock;
                clock += 1;
                stack.push((next, first_child[next]));
            }
        }
        result
    }

    fn contains(&self, header: usize, node: usize, traversal: &Traversal) -> bool {
        let node = traversal.rank[node];
        let header = traversal.rank[header];
        // 旧位图从全集求最大不动点：不可达块一直保留全集，不能改成只支配自身。
        node > traversal.reachable
            || (header <= traversal.reachable
                && self.enter[header] <= self.enter[node]
                && self.enter[node] < self.exit[header])
    }
}

/// Lengauer–Tarjan 的半支配编号与路径压缩；所有数组都用 DFS 稠密编号直索引。
struct Links {
    semi: Vec<usize>,
    ancestor: Vec<usize>,
    label: Vec<usize>,
    path: Vec<usize>,
}

impl Links {
    fn new(count: usize) -> Self {
        Self {
            semi: (0..=count).collect(),
            ancestor: vec![0; count + 1],
            label: (0..=count).collect(),
            path: Vec::new(),
        }
    }

    fn eval(&mut self, node: usize) -> usize {
        debug_assert!(node != 0 && node < self.ancestor.len());
        self.path.clear();
        let mut cursor = node;
        while self.ancestor[self.ancestor[cursor]] != 0 {
            self.path.push(cursor);
            cursor = self.ancestor[cursor];
        }
        for &cursor in self.path.iter().rev() {
            let parent = self.ancestor[cursor];
            if self.semi[self.label[parent]] < self.semi[self.label[cursor]] {
                self.label[cursor] = self.label[parent];
            }
            self.ancestor[cursor] = self.ancestor[parent];
        }
        self.label[node]
    }
}

/// Kosaraju 第二遍只走前驱；非平凡 SCC 与自环中的块深度至少为 1。
fn cover_cycles(predecessors: &[Vec<usize>], postorder: &[usize], depth: &mut [u32]) {
    let mut seen = vec![false; predecessors.len()];
    let mut members = Vec::new();
    for &root in postorder.iter().rev() {
        if seen[root] {
            continue;
        }
        members.clear();
        members.push(root);
        seen[root] = true;
        let mut cursor = 0;
        while cursor < members.len() {
            let node = members[cursor];
            cursor += 1;
            for &predecessor in &predecessors[node] {
                if !std::mem::replace(&mut seen[predecessor], true) {
                    members.push(predecessor);
                }
            }
        }
        if members.len() > 1 || predecessors[root].contains(&root) {
            for &member in &members {
                depth[member] = depth[member].max(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::depths;

    #[test]
    fn depths_match_previous_fixed_point_for_all_three_block_graphs() {
        assert!(depths(&[], &[], 0).is_empty());
        for mask in 0..1_u16 << 9 {
            let edges: Vec<_> = (0..9)
                .filter(|bit| mask & (1 << bit) != 0)
                .map(|bit| (bit / 3, bit % 3))
                .collect();
            for entry in 0..3 {
                compare(3, &edges, entry);
            }
        }
    }

    #[test]
    fn nested_irreducible_unreachable_and_duplicate_edges_keep_weights() {
        for (count, edges, entry) in [
            (
                6,
                &[(0, 1), (1, 2), (2, 3), (3, 2), (3, 4), (4, 1), (4, 5)][..],
                0,
            ),
            (
                5,
                &[(0, 1), (0, 2), (1, 3), (2, 3), (3, 1), (3, 2), (3, 4)][..],
                0,
            ),
            (5, &[(0, 1), (2, 3), (3, 4), (4, 1)][..], 0),
            (4, &[(3, 0), (0, 1), (1, 0), (1, 0), (1, 1), (2, 1)][..], 3),
        ] {
            compare(count, edges, entry);
        }
        let edges: Vec<_> = (1..80)
            .map(|node| (node, node - 1))
            .chain([(0, 40), (20, 70), (50, 50)])
            .collect();
        compare(80, &edges, 79);
    }

    fn compare(count: usize, edges: &[(usize, usize)], entry: usize) {
        let mut successors = vec![Vec::new(); count];
        let mut predecessors = vec![Vec::new(); count];
        for &(from, to) in edges {
            successors[from].push(to);
            predecessors[to].push(from);
        }
        assert_eq!(
            depths(&successors, &predecessors, entry),
            previous(&predecessors, entry),
            "入口 {entry}，边 {edges:?}"
        );
    }

    /// 保留旧的全集位图不动点与逐块找环，作为独立差分 oracle。
    fn previous(predecessors: &[Vec<usize>], entry: usize) -> Vec<u32> {
        let count = predecessors.len();
        let words = count.div_ceil(64);
        let mut dominators = vec![vec![u64::MAX; words]; count];
        dominators[entry].fill(0);
        dominators[entry][entry / 64] = 1 << (entry % 64);
        loop {
            let mut changed = false;
            for block in 0..count {
                if block == entry {
                    continue;
                }
                let mut bits = vec![u64::MAX; words];
                for &pred in &predecessors[block] {
                    for (word, value) in bits.iter_mut().zip(&dominators[pred]) {
                        *word &= *value;
                    }
                }
                bits[block / 64] |= 1 << (block % 64);
                if bits != dominators[block] {
                    dominators[block] = bits;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let dominates =
            |header: usize, node: usize| dominators[node][header / 64] & (1 << (header % 64)) != 0;
        let mut depth = vec![0_u32; count];
        for block in 0..count {
            for &pred in &predecessors[block] {
                if !dominates(block, pred) {
                    continue;
                }
                let mut members = vec![pred];
                let mut seen = vec![false; count];
                seen[pred] = true;
                let mut cursor = 0;
                while cursor < members.len() {
                    let member = members[cursor];
                    cursor += 1;
                    for &next in &predecessors[member] {
                        if next == block || seen[next] || !dominates(block, next) {
                            continue;
                        }
                        seen[next] = true;
                        members.push(next);
                    }
                }
                for member in members {
                    depth[member] = depth[member].saturating_add(1);
                }
            }
        }
        for block in 0..count {
            if depth[block] > 0 {
                continue;
            }
            let mut seen = vec![false; count];
            let mut stack = predecessors[block].clone();
            while let Some(node) = stack.pop() {
                if node == block {
                    depth[block] = 1;
                    break;
                }
                if std::mem::replace(&mut seen[node], true) {
                    continue;
                }
                stack.extend(predecessors[node].iter().copied());
            }
        }
        depth
    }
}
