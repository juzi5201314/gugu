//! CFG 不动点、带空洞的活跃区间与循环加权使用成本。
use super::Error;

mod loops;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Interval {
    pub start: u32,
    pub end: u32,
    pub uses: Vec<u32>,
    pub definitions: Vec<u32>,
    /// 按起点排序、互不相交的闭区间；slot 是指令读/写位置。
    pub segments: Vec<(u32, u32)>,
    pub rematerializable: bool,
    pub weight: u64,
}
impl Interval {
    pub const fn is_live(&self) -> bool {
        self.start <= self.end
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlockPoint {
    pub block: u32,
    pub use_slot: u32,
    pub def_slot: u32,
    pub fixed_physical: bool,
    pub call: bool,
}

pub struct Program {
    pub successors: Vec<Vec<usize>>,
    pub predecessors: Vec<Vec<usize>>,
    pub entry: usize,
    pub points: Vec<BlockPoint>,
    pub values: Vec<Interval>,
}

pub fn analyze(mut program: Program) -> Result<Vec<Interval>, Error> {
    let count = program.successors.len();
    if program.predecessors.len() != count
        || (count > 0 && program.entry >= count)
        || program
            .successors
            .iter()
            .chain(&program.predecessors)
            .flatten()
            .any(|id| *id >= count)
        || program
            .points
            .iter()
            .any(|point| point.block as usize >= count)
    {
        return Err(Error::new("invalid normalized allocation CFG"));
    }
    let bounds = block_bounds(&program.points, count);
    for value in &mut program.values {
        value.uses.sort_unstable();
        value.definitions.sort_unstable();
    }
    let events = block_events(&program.points, &bounds, &program.values);
    let liveness = liveness(&program.successors, &program.predecessors, &events);
    intervals(&bounds, &mut program.values, &events, &liveness);
    let depths = loops::depths(&program.successors, &program.predecessors, program.entry);
    weights(&program.points, &depths, &mut program.values);
    Ok(program.values)
}

pub struct Liveness {
    live_in: BitRows,
    live_out: BitRows,
}

/// 块、值编号均稠密；连续位图避免每块分配，末字未使用的高位始终为零。
struct BitRows {
    words: usize,
    bits: Vec<u64>,
}

impl BitRows {
    fn new(blocks: usize, values: usize) -> Self {
        let words = values.div_ceil(64);
        Self {
            words,
            bits: vec![0; blocks * words],
        }
    }

    fn row(&self, block: usize) -> &[u64] {
        &self.bits[block * self.words..(block + 1) * self.words]
    }

    fn row_mut(&mut self, block: usize) -> &mut [u64] {
        &mut self.bits[block * self.words..(block + 1) * self.words]
    }
}

struct LocalRange {
    value: usize,
    start: u32,
    end: u32,
}

struct BlockEvents {
    uses: BitRows,
    defs: BitRows,
    ranges: Vec<Vec<LocalRange>>,
}

/// 已排序的事件按连续块点位分组；每个事件只扫描一次，局部区段按值编号递增。
fn block_events(points: &[BlockPoint], bounds: &[BlockBounds], values: &[Interval]) -> BlockEvents {
    let mut events = BlockEvents {
        uses: BitRows::new(bounds.len(), values.len()),
        defs: BitRows::new(bounds.len(), values.len()),
        ranges: (0..bounds.len()).map(|_| Vec::new()).collect(),
    };
    for (index, value) in values.iter().enumerate() {
        let (mut reads, mut writes) = (value.uses.as_slice(), value.definitions.as_slice());
        while !reads.is_empty() || !writes.is_empty() {
            let first_use = reads.first().copied().unwrap_or(u32::MAX);
            let first_def = writes.first().copied().unwrap_or(u32::MAX);
            let start = first_use.min(first_def);
            let block = points[(start / 2) as usize].block as usize;
            let last = bounds[block].last_def;
            debug_assert!(start >= bounds[block].first_use);
            let read_count = reads.iter().take_while(|&&slot| slot <= last).count();
            let write_count = writes.iter().take_while(|&&slot| slot <= last).count();
            let end = reads[..read_count]
                .last()
                .into_iter()
                .chain(writes[..write_count].last())
                .copied()
                .max()
                .unwrap();
            if first_use < first_def {
                events.uses.row_mut(block)[index / 64] |= 1 << (index % 64);
            }
            if write_count != 0 {
                events.defs.row_mut(block)[index / 64] |= 1 << (index % 64);
            }
            events.ranges[block].push(LocalRange {
                value: index,
                start,
                end,
            });
            reads = &reads[read_count..];
            writes = &writes[write_count..];
        }
    }
    events
}

fn liveness(
    successors: &[Vec<usize>],
    predecessors: &[Vec<usize>],
    events: &BlockEvents,
) -> Liveness {
    let blocks = successors.len();
    let words = events.uses.words;
    let mut live_in = BitRows::new(blocks, words * 64);
    let mut live_out = BitRows::new(blocks, words * 64);
    // 稠密块编号直接作队列标记；每块至多待处理一次，工作栈容量不超过块数。
    let mut pending: Vec<_> = (0..blocks).collect();
    let mut queued = vec![true; blocks];
    let mut out = vec![0; words];
    while let Some(block) = pending.pop() {
        queued[block] = false;
        out.fill(0);
        for &next in &successors[block] {
            union_into(&mut out, live_in.row(next));
        }
        live_out.row_mut(block).copy_from_slice(&out);
        let mut changed = false;
        for (word, slot) in live_in.row_mut(block).iter_mut().enumerate() {
            let entry = (out[word] & !events.defs.row(block)[word]) | events.uses.row(block)[word];
            changed |= *slot != entry;
            *slot = entry;
        }
        if changed {
            for &previous in &predecessors[block] {
                if !std::mem::replace(&mut queued[previous], true) {
                    pending.push(previous);
                }
            }
            debug_assert!(pending.len() <= blocks);
        }
    }
    Liveness { live_in, live_out }
}

fn union_into(dst: &mut [u64], src: &[u64]) {
    for (left, right) in dst.iter_mut().zip(src) {
        *left |= *right;
    }
}

/// 区间构造：触碰点加上 `live_in`/`live_out` 的全部块边界。
fn intervals(
    bounds: &[BlockBounds],
    values: &mut [Interval],
    events: &BlockEvents,
    liveness: &Liveness,
) {
    for value in values.iter_mut().filter(|value| value.is_live()) {
        value.segments.clear();
    }
    for (block, bound) in bounds.iter().enumerate() {
        if bound.first_use > bound.last_def {
            continue;
        }
        let mut locals = events.ranges[block].iter().peekable();
        let live_in = liveness.live_in.row(block);
        let live_out = liveness.live_out.row(block);
        for word in 0..live_in.len() {
            let mut members = live_in[word]
                | live_out[word]
                | events.uses.row(block)[word]
                | events.defs.row(block)[word];
            while members != 0 {
                let bit = members.trailing_zeros() as usize;
                members &= members - 1;
                let index = word * 64 + bit;
                debug_assert!(index < values.len(), "位图末字高位必须保持为零");
                let (mut start, mut end) =
                    if locals.peek().is_some_and(|local| local.value == index) {
                        let local = locals.next().unwrap();
                        (local.start, local.end)
                    } else {
                        (u32::MAX, 0)
                    };
                if live_in[word] & (1 << bit) != 0 {
                    start = bound.first_use;
                }
                if live_out[word] & (1 << bit) != 0 {
                    end = bound.last_def;
                }
                if start <= end && values[index].is_live() {
                    values[index].segments.push((start, end));
                }
            }
        }
    }
    for value in values.iter_mut().filter(|value| value.is_live()) {
        value.segments.sort_unstable();
        value.start = value.segments.first().map_or(u32::MAX, |range| range.0);
        value.end = value.segments.last().map_or(0, |range| range.1);
    }
}

/// 布局序块的 slot 边界：`live_in`/`live_out` 与点的 slot 区间的换算。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BlockBounds {
    first_use: u32,
    last_def: u32,
}

fn block_bounds(points: &[BlockPoint], blocks: usize) -> Vec<BlockBounds> {
    let mut bounds = vec![
        BlockBounds {
            first_use: u32::MAX,
            last_def: 0,
        };
        blocks
    ];
    for (index, point) in points.iter().enumerate() {
        // 机器点位连续编号；同一块只占一个连续布局区间，块编号无需按布局排序。
        debug_assert_eq!(point.use_slot as usize, index * 2);
        debug_assert_eq!(point.def_slot as usize, index * 2 + 1);
        let bound = &mut bounds[point.block as usize];
        debug_assert!(bound.first_use == u32::MAX || bound.last_def + 1 == point.use_slot);
        bound.first_use = bound.first_use.min(point.use_slot);
        bound.last_def = bound.last_def.max(point.def_slot);
    }
    bounds
}

/// spill 权重：`u64` 饱和累加，常量/symbol 地址为 0。
fn weights(points: &[BlockPoint], depths: &[u32], values: &mut [Interval]) {
    for value in values.iter_mut() {
        if value.rematerializable {
            value.weight = 0;
            continue;
        }
        let mut total = 0_u64;
        for slot in &value.uses {
            let Some(point) = points.get((*slot / 2) as usize) else {
                continue;
            };
            let base = if point.fixed_physical || point.call {
                4_u64
            } else {
                1
            };
            let depth = depths.get(point.block as usize).copied().unwrap_or(0);
            let mut weight = base.saturating_mul(loop_factor(depth));
            if point.use_slot >= 2
                && points
                    .get(((point.use_slot - 2) / 2) as usize)
                    .is_some_and(|previous| previous.block == point.block && previous.call)
            {
                weight = weight.saturating_mul(2);
            }
            total = total.saturating_add(weight);
        }
        value.weight = total;
    }
}

/// 循环深度因子：`min(10^d, 1_000_000)`。
pub fn loop_factor(depth: u32) -> u64 {
    10_u64.checked_pow(depth).unwrap_or(u64::MAX).min(1_000_000)
}
