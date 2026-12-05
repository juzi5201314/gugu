use super::{BlockId, BlockTransfer, POLL_BUDGET, propagate};

fn add(cost: u32) -> BlockTransfer {
    BlockTransfer {
        resets: false,
        cost,
    }
}

fn cut(cost: u32) -> BlockTransfer {
    BlockTransfer { resets: true, cost }
}

fn propagate_graph(
    transfers: &[BlockTransfer],
    edges: &[&[u32]],
    order: &[u32],
) -> (Vec<u32>, u32) {
    let order: Vec<_> = order.iter().copied().map(BlockId).collect();
    propagate(
        transfers.len(),
        order[0],
        &order,
        |block| edges[block.index()].iter().copied().map(BlockId),
        |block| transfers[block.index()],
    )
}

/// 原整轮算法作为独立参照；不复用待测的 transfer.apply 或环饱和逻辑。
fn reference(transfers: &[BlockTransfer], edges: &[&[u32]], order: &[u32]) -> (Vec<u32>, u32) {
    let mut incoming = vec![0_u32; transfers.len()];
    let mut outgoing = vec![0_u32; transfers.len()];
    let mut maximum = 0;
    loop {
        let mut changed = false;
        for &block in order {
            let block = block as usize;
            let transfer = transfers[block];
            let current = if transfer.resets {
                transfer.cost
            } else {
                incoming[block]
                    .saturating_add(transfer.cost)
                    .min(POLL_BUDGET + 1)
            };
            changed |= outgoing[block] != current;
            outgoing[block] = current;
            maximum = maximum.max(current).max(incoming[block]);
            for &successor in edges[block] {
                let input = &mut incoming[successor as usize];
                if *input < current {
                    *input = current;
                    changed = true;
                }
            }
        }
        if !changed {
            return (outgoing, maximum);
        }
    }
}

#[test]
fn poll_cost_propagation_saturates_positive_cycles() {
    assert_eq!(
        propagate_graph(&[add(1), add(2), add(3)], &[&[1], &[2], &[1]], &[0, 1, 2]),
        (vec![1, POLL_BUDGET + 1, POLL_BUDGET + 1], POLL_BUDGET + 1)
    );
    assert_eq!(
        propagate_graph(&[add(1)], &[&[0]], &[0]),
        (vec![POLL_BUDGET + 1], POLL_BUDGET + 1)
    );
}

#[test]
fn poll_cost_propagation_preserves_cuts_inside_cycles() {
    assert_eq!(
        propagate_graph(&[add(1), cut(4), add(5)], &[&[1], &[2], &[1]], &[0, 1, 2]),
        (vec![1, 4, 9], 9)
    );
}

#[test]
fn poll_cost_propagation_preserves_zero_cost_cycles() {
    assert_eq!(
        propagate_graph(&[add(7), add(0), add(0)], &[&[1], &[2], &[1]], &[0, 1, 2]),
        (vec![7, 7, 7], 7)
    );
}

#[test]
fn poll_cost_propagation_merges_dag_predecessors_in_any_order() {
    let transfers = [add(1), add(2), add(5), add(3)];
    let edges: &[&[u32]] = &[&[1, 2], &[3], &[3], &[]];
    for order in [[0, 1, 2, 3], [3, 2, 1, 0]] {
        assert_eq!(
            propagate_graph(&transfers, edges, &order),
            (vec![1, 3, 6, 9], 9)
        );
    }
}

#[test]
fn poll_cost_propagation_resets_long_paths_at_each_cut() {
    let transfers = [
        add(900),
        cut(4),
        add(3),
        add(5),
        cut(2),
        add(7),
        add(11),
        add(13),
    ];
    let edges: &[&[u32]] = &[&[1], &[2], &[3], &[4], &[5], &[6], &[7], &[1]];
    for order in [[0, 1, 2, 3, 4, 5, 6, 7], [7, 6, 5, 4, 3, 2, 1, 0]] {
        assert_eq!(
            propagate_graph(&transfers, edges, &order),
            (vec![900, 4, 7, 12, 2, 9, 20, 33], 900)
        );
    }
}

#[test]
fn poll_cost_propagation_visits_all_order_blocks_and_skips_arena_holes() {
    // 入口及中间块的输出都是零，仍须初次处理末块；删除洞上的成本不能生效。
    let transfers = [add(900), add(0), add(900), add(0), add(7), add(900)];
    let edges: &[&[u32]] = &[&[], &[3], &[], &[4], &[], &[]];
    assert_eq!(
        propagate_graph(&transfers, edges, &[1, 3, 4]),
        (vec![0, 0, 0, 0, 7, 0], 7)
    );
}

#[test]
fn poll_cost_propagation_matches_small_graph_fixed_points() {
    const EDGES: [(usize, u32); 6] = [(0, 1), (0, 2), (1, 0), (1, 2), (2, 0), (2, 1)];
    for mask in 0_u8..64 {
        let mut graph: [Vec<u32>; 3] = std::array::from_fn(|_| Vec::new());
        for (bit, &(from, to)) in EDGES.iter().enumerate() {
            if mask & (1 << bit) != 0 {
                graph[from].push(to);
            }
        }
        let edges = graph.each_ref().map(Vec::as_slice);
        for encoding in 0..27 {
            let mut remaining = encoding;
            let transfers: [BlockTransfer; 3] = std::array::from_fn(|_| {
                let variant = remaining % 3;
                remaining /= 3;
                match variant {
                    0 => add(0),
                    // 大步长使参照固定点数轮收敛，保留生产饱和值 4097。
                    1 => add(2048),
                    _ => cut(17),
                }
            });
            for order in [[0, 1, 2], [2, 1, 0]] {
                assert_eq!(
                    propagate_graph(&transfers, &edges, &order),
                    reference(&transfers, &edges, &order),
                    "图={mask:#08b}，转移={encoding}，顺序={order:?}"
                );
            }
        }
    }
}
