use super::{BlockPoint, Interval, Program, analyze};

fn value(uses: &[u32], definitions: &[u32]) -> Interval {
    Interval {
        start: uses
            .iter()
            .chain(definitions)
            .copied()
            .min()
            .unwrap_or(u32::MAX),
        end: uses.iter().chain(definitions).copied().max().unwrap_or(0),
        uses: uses.to_vec(),
        definitions: definitions.to_vec(),
        segments: Vec::new(),
        rematerializable: false,
        weight: 0,
    }
}

fn program(successors: &[&[usize]], layout: &[u32], values: Vec<Interval>) -> Program {
    let mut predecessors = vec![Vec::new(); successors.len()];
    for (block, targets) in successors.iter().enumerate() {
        for &target in *targets {
            predecessors[target].push(block);
        }
    }
    Program {
        successors: successors.iter().map(|targets| targets.to_vec()).collect(),
        predecessors,
        entry: 0,
        points: layout
            .iter()
            .enumerate()
            .map(|(index, &block)| BlockPoint {
                block,
                use_slot: u32::try_from(index).unwrap() * 2,
                def_slot: u32::try_from(index).unwrap() * 2 + 1,
                fixed_physical: false,
                call: false,
            })
            .collect(),
        values,
    }
}

/// 独立路径判定：存在到首次定义前读取的路径，值就在块入口活跃。
/// 小图逐起点搜索，不复用生产实现的位图、工作队列或事件汇总。
fn reaches_use(input: &Program, value: &Interval, start: usize) -> bool {
    let mut seen = vec![false; input.successors.len()];
    let mut pending = vec![start];
    while let Some(block) = pending.pop() {
        if std::mem::replace(&mut seen[block], true) {
            continue;
        }
        let first = |events: &[u32]| {
            events
                .iter()
                .copied()
                .filter(|slot| input.points[(*slot / 2) as usize].block as usize == block)
                .min()
        };
        let definition = first(&value.definitions);
        if first(&value.uses).is_some_and(|slot| definition.is_none_or(|end| slot < end)) {
            return true;
        }
        if definition.is_none() {
            pending.extend(&input.successors[block]);
        }
    }
    false
}

fn reference_segments(input: &Program, value: &Interval) -> Vec<(u32, u32)> {
    let mut segments = Vec::new();
    for (block, successors) in input.successors.iter().enumerate() {
        let points: Vec<_> = input
            .points
            .iter()
            .filter(|point| point.block as usize == block)
            .collect();
        let Some(first) = points.first() else {
            continue;
        };
        let last = points.last().unwrap();
        let touches: Vec<_> = value
            .uses
            .iter()
            .chain(&value.definitions)
            .copied()
            .filter(|slot| input.points[(*slot / 2) as usize].block as usize == block)
            .collect();
        let mut start = touches.iter().copied().min().unwrap_or(u32::MAX);
        let mut end = touches.iter().copied().max().unwrap_or(0);
        if reaches_use(input, value, block) {
            start = first.use_slot;
        }
        if successors
            .iter()
            .any(|&next| reaches_use(input, value, next))
        {
            end = last.def_slot;
        }
        if start <= end {
            segments.push((start, end));
        }
    }
    segments.sort_unstable();
    segments
}

#[test]
fn segments_match_paths_across_branches_backedges_and_empty_blocks() {
    let cases = [
        program(
            &[&[1, 2], &[3], &[3], &[]],
            &[0, 0, 1, 2, 3],
            vec![value(&[8], &[1]), value(&[4], &[3]), value(&[6], &[])],
        ),
        program(
            &[&[1], &[2, 3], &[1], &[]],
            &[0, 1, 1, 2, 3],
            vec![value(&[8, 4], &[5, 1]), value(&[6], &[7])],
        ),
        // 块编号与布局顺序不同，空块仍须传递活跃性，但不产生 slot 区间。
        program(&[&[1], &[2], &[]], &[2, 2, 0], vec![value(&[0], &[5])]),
        // 入口不可达的分量也保留自己的 use/def 与回边活跃性。
        program(
            &[&[1], &[], &[3], &[2]],
            &[3, 0, 2, 1],
            vec![value(&[0], &[5]), value(&[6], &[3]), value(&[], &[])],
        ),
    ];
    for input in cases {
        let expected: Vec<_> = input
            .values
            .iter()
            .map(|value| reference_segments(&input, value))
            .collect();
        let output = analyze(input).unwrap();
        for (value, expected) in output.iter().zip(expected) {
            assert_eq!(value.segments, expected);
            assert_eq!(
                value.start,
                expected.first().map_or(u32::MAX, |range| range.0)
            );
            assert_eq!(value.end, expected.last().map_or(0, |range| range.1));
        }
    }
}

#[test]
fn sparse_value_bits_preserve_read_write_order_and_dead_branch_holes() {
    let mut values = vec![value(&[], &[]); 66];
    values[0] = value(&[2], &[1]);
    values[63] = value(&[6], &[1]);
    values[64] = value(&[2, 6], &[3]);
    values[65] = value(&[6], &[3]);
    let output = analyze(program(&[&[1, 2], &[3], &[], &[]], &[0, 1, 2, 3], values)).unwrap();
    assert_eq!(output[0].segments, [(1, 1), (2, 2)]);
    assert_eq!(output[63].segments, [(1, 1), (2, 3), (6, 6)]);
    // 点位 1 的读取在同一点位定义之前，必须延伸到块 0。
    assert_eq!(output[64].segments, [(0, 1), (2, 3), (6, 6)]);
    assert_eq!(output[65].segments, [(3, 3), (6, 6)]);
    assert!(output[1..63].iter().all(|value| value.segments.is_empty()));
    assert_eq!(output[64].weight, 2);
}

#[test]
fn weights_keep_call_boundaries_fixed_registers_and_rematerialization() {
    let mut input = program(
        &[&[]],
        &[0, 0, 0, 0],
        vec![value(&[2, 4, 6], &[1]), value(&[2, 4, 6], &[1])],
    );
    input.points[1].call = true;
    input.points[2].fixed_physical = true;
    input.values[1].rematerializable = true;
    let output = analyze(input).unwrap();
    assert_eq!(output[0].weight, 4 + 8 + 1);
    assert_eq!(output[1].weight, 0);
    assert_eq!(output[0].segments, [(1, 6)]);
    assert_eq!(output[1].segments, output[0].segments);
}
