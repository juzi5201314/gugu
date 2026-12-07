//! 槽活跃性：栈根筛选的唯一来源。
//!
//! 与 `verify/provenance.rs` 的 must 语义分析分开：那里要求「所有路径都活」用于校验读取，
//! 根登记必须用 may 语义——只要**某条**路径上该槽的值还会被用到，它的根就必须登记，否则
//! 移动式收集器会在别的路径上漏更新该槽，留下悬垂指针。
//!
//! 生命周期事件来自 `StorageLive`/`StorageDead` 降级。没有事件的槽（例如 lowering 自建的
//! 临时槽）无法被事件模型证明死亡，恒视为活跃，只能保守登记。
//!
//! 集合按机器字打包：槽规模常见在几十以内，一个 `u64` 就能覆盖，汇合退化成一条按字或。

use super::body::{BlockId, Body, Terminator, ValueId, range};
use super::pass::graph::Graph;
use std::sync::Arc;

/// 位图底层存储：内联前 2 个机器字（覆盖 ≤128 个槽或值）消除小函数的堆分配与
/// `Arc::make_mut`；超出 128 个时回退到 `Arc<[u64]>`，保留大函数快照的零拷贝共享。
///
/// 不变量：`Inline` 仅用于 `len ∈ 1..=2` 且 `len == 1` 时 `data[1] == 0`；
/// `Heap` 仅用于 `slice.len() > 2`。两者取值空间互斥，因此派生 `Eq`/`PartialEq` 语义精确。
#[derive(Clone, Debug, Eq, PartialEq)]
enum Words {
    Inline { data: [u64; 2], len: u8 },
    Heap(Arc<[u64]>),
}

/// 槽活跃位图；位下标即槽下标。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveSet {
    words: Words,
}

impl LiveSet {
    pub fn empty(slots: usize) -> Self {
        let len = words_for(slots);
        let words = if len <= 2 {
            Words::Inline {
                data: [0, 0],
                len: len as u8,
            }
        } else {
            Words::Heap(vec![0; len].into())
        };
        Self { words }
    }

    /// 全部槽活跃的位图；末字只覆盖真实存在的槽。
    pub fn full(slots: usize) -> Self {
        let len = words_for(slots);
        let last = len - 1;
        let tail = slots % 64;
        let tail_bits = if tail == 0 && slots != 0 { 64 } else { tail };
        let last_word = if tail_bits != 64 {
            (1u64 << tail_bits) - 1
        } else {
            u64::MAX
        };
        let words = if len <= 2 {
            let mut data = [0u64; 2];
            for (index, word) in data[..len].iter_mut().enumerate() {
                *word = if index == last { last_word } else { u64::MAX };
            }
            Words::Inline {
                data,
                len: len as u8,
            }
        } else {
            let mut raw = vec![u64::MAX; len];
            raw[last] = last_word;
            Words::Heap(raw.into())
        };
        Self { words }
    }

    #[inline]
    fn from_slice(slice: &[u64]) -> Self {
        debug_assert!(!slice.is_empty());
        let words = if slice.len() <= 2 {
            let mut data = [0u64; 2];
            data[..slice.len()].copy_from_slice(slice);
            Words::Inline {
                data,
                len: slice.len() as u8,
            }
        } else {
            Words::Heap(Arc::from(slice))
        };
        Self { words }
    }

    #[inline]
    fn as_slice(&self) -> &[u64] {
        match &self.words {
            Words::Inline { data, len } => {
                debug_assert!((1..=2).contains(len));
                &data[..usize::from(*len)]
            }
            Words::Heap(slice) => slice,
        }
    }

    #[inline]
    pub fn is_live(&self, slot: usize) -> bool {
        self.as_slice()
            .get(slot / 64)
            .is_some_and(|word| word >> (slot % 64) & 1 == 1)
    }

    #[inline]
    pub(crate) fn for_each_live_and(&self, mask: &Self, mut visit: impl FnMut(usize)) {
        for (word_index, (&word, &mask_word)) in
            self.as_slice().iter().zip(mask.as_slice()).enumerate()
        {
            let mut bits = word & mask_word;
            let base = word_index * 64;
            while bits != 0 {
                let tz = bits.trailing_zeros() as usize;
                visit(base + tz);
                bits &= bits - 1;
            }
        }
    }

    #[inline]
    pub fn set(&mut self, slot: usize, live: bool) {
        let index = slot / 64;
        let bit = 1u64 << (slot % 64);
        match &mut self.words {
            Words::Inline { data, len } => {
                if index >= usize::from(*len) {
                    return;
                }
                if live {
                    data[index] |= bit;
                } else {
                    data[index] &= !bit;
                }
            }
            Words::Heap(slice) => {
                let Some(&word) = slice.get(index) else {
                    return;
                };
                let next = if live { word | bit } else { word & !bit };
                if next != word {
                    Arc::make_mut(slice)[index] = next;
                }
            }
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn union_with(&mut self, other: &Self) -> bool {
        match (&mut self.words, &other.words) {
            (
                Words::Inline {
                    data: dst,
                    len: dst_len,
                },
                Words::Inline {
                    data: src,
                    len: src_len,
                },
            ) => {
                let count = usize::from((*dst_len).min(*src_len));
                let mut changed = false;
                for index in 0..count {
                    let next = dst[index] | src[index];
                    if next != dst[index] {
                        dst[index] = next;
                        changed = true;
                    }
                }
                changed
            }
            (Words::Heap(dst), Words::Heap(src)) => {
                if Arc::ptr_eq(dst, src) {
                    return false;
                }
                if dst.len() == src.len() && dst.iter().all(|word| *word == 0) {
                    let changed = src.iter().any(|word| *word != 0);
                    *dst = src.clone();
                    return changed;
                }
                self.merge_with(other, |word, other| word | other)
            }
            _ => self.merge_with(other, |word, other| word | other),
        }
    }

    /// must 语义的汇合：只保留两侧都置位的元素。
    #[allow(
        dead_code,
        reason = "逐根初始化证明（root_init）是当前唯一消费者，随该模块转入生产路径"
    )]
    pub fn intersect_with(&mut self, other: &Self) {
        if let (Words::Heap(dst), Words::Heap(src)) = (&self.words, &other.words)
            && Arc::ptr_eq(dst, src)
        {
            return;
        }
        self.merge_with(other, |word, other| word & other);
    }

    fn merge_with(&mut self, other: &Self, merge: impl Fn(u64, u64) -> u64) -> bool {
        let other_slice = other.as_slice();
        match &mut self.words {
            Words::Inline { data, len } => {
                let count = usize::from(*len).min(other_slice.len());
                let mut changed = false;
                for index in 0..count {
                    let next = merge(data[index], other_slice[index]);
                    if next != data[index] {
                        data[index] = next;
                        changed = true;
                    }
                }
                changed
            }
            Words::Heap(slice) => {
                let first = slice
                    .iter()
                    .zip(other_slice.iter())
                    .position(|(word, other)| merge(*word, *other) != *word);
                let Some(first) = first else {
                    return false;
                };
                for (word, other) in Arc::make_mut(slice)[first..]
                    .iter_mut()
                    .zip(&other_slice[first..])
                {
                    *word = merge(*word, *other);
                }
                true
            }
        }
    }
}

/// 块级活跃不动点 + 逐位置事件重放。
pub struct LiveSlots {
    /// 每块的 live-in 位图，扁平存储为 `blocks × words` 连续机器字矩阵。
    input: Vec<u64>,
    words: usize,
    /// 扁平 CSR 索引（长度 `blocks + 1`），指向 `events` 内每块的事件区间，避免逐块堆分配。
    event_offsets: Vec<u32>,
    /// 按块分段并按位置排序的事件：`(块内位置, 槽下标, 活跃)`。
    events: Vec<(u32, u32, bool)>,
}

impl LiveSlots {
    /// 以 may 语义求块级不动点：汇合点取前驱的并集。
    pub fn new(body: &Body, graph: &Graph) -> Self {
        let slots = body.stack_slots.len();
        let blocks = body.blocks.len();
        let words = words_for(slots);
        let mut untracked = vec![u64::MAX; words];
        let tail = slots % 64;
        let tail_bits = if tail == 0 && slots != 0 { 64 } else { tail };
        if tail_bits != 64 {
            untracked[words - 1] = (1u64 << tail_bits) - 1;
        }
        let mut event_offsets = vec![0u32; blocks + 1];
        let events = if body.lifetimes.is_empty() {
            Vec::new()
        } else {
            for lifetime in &body.lifetimes {
                let slot = lifetime.slot.index();
                if slot < slots {
                    untracked[slot >> 6] &= !(1u64 << (slot & 63));
                }
                let block = lifetime.block.index();
                if block < blocks {
                    event_offsets[block + 1] += 1;
                }
            }
            for block in 0..blocks {
                event_offsets[block + 1] += event_offsets[block];
            }
            let total = event_offsets[blocks] as usize;
            let mut cursor = event_offsets[..blocks].to_vec();
            let mut flat = vec![(0u32, 0u32, false); total];
            for lifetime in &body.lifetimes {
                let block = lifetime.block.index();
                if block < blocks {
                    let pos = cursor[block] as usize;
                    flat[pos] = (lifetime.position, lifetime.slot.0, lifetime.live);
                    cursor[block] += 1;
                }
            }
            for block in 0..blocks {
                let start = event_offsets[block] as usize;
                let end = event_offsets[block + 1] as usize;
                if end - start > 1 {
                    flat[start..end].sort_unstable_by_key(|&(position, slot, _)| (position, slot));
                }
            }
            flat
        };
        let mut input = vec![0u64; blocks * words];
        let mut output = vec![0u64; blocks * words];
        if blocks != 0 {
            let entry_row = body.entry.index() * words;
            input[entry_row..entry_row + words].copy_from_slice(&untracked);
        }
        let mut live = vec![0u64; words];
        loop {
            let mut changed = false;
            for &block in &graph.order {
                if block == body.entry {
                    live.copy_from_slice(&untracked);
                } else {
                    live.fill(0);
                }
                for edge in predecessors(body, block) {
                    let from_row = body.edges[edge.index()].from.index() * words;
                    for word in 0..words {
                        live[word] |= output[from_row + word];
                    }
                }
                let block_index = block.index();
                let row = block_index * words;
                input[row..row + words].copy_from_slice(&live);
                let start = event_offsets[block_index] as usize;
                let end = event_offsets[block_index + 1] as usize;
                for &(_, slot, is_live) in &events[start..end] {
                    let slot = slot as usize;
                    if slot < slots {
                        let bit = 1u64 << (slot & 63);
                        if is_live {
                            live[slot >> 6] |= bit;
                        } else {
                            live[slot >> 6] &= !bit;
                        }
                    }
                }
                if output[row..row + words] != live[..] {
                    output[row..row + words].copy_from_slice(&live);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        Self {
            input,
            words,
            event_offsets,
            events,
        }
    }

    /// 块内某位置的活跃集合；位置是块内相对指令下标，与事件同一坐标。
    pub fn at(&self, block: BlockId, position: u32) -> LiveSet {
        let block_index = block.index();
        let row = block_index * self.words;
        let mut live = LiveSet::from_slice(&self.input[row..row + self.words]);
        let start = self.event_offsets[block_index] as usize;
        let end = self.event_offsets[block_index + 1] as usize;
        for &(at, slot, is_live) in &self.events[start..end] {
            if at > position {
                break;
            }
            live.set(slot as usize, is_live);
        }
        live
    }
}

/// 块级值活跃不动点（SSA 逆向，may 语义）。
///
/// 与槽活跃性的关键差别是块参数：参数是**块内的定义**，真正被持有的对象在边的实参一侧，
/// 因此向后传播时要把后继块参数替换为对应实参。汇合取并集——只要某条路径上该值还会被
/// 用到，它在该点的物理位置（分配器为跨调用、分配、挂起与 bridge 点位生成的 spill 槽）
/// 就必须登记，否则收集器扫不到仍被持有的对象。
///
/// 位置坐标与 `LiveSlots` 一致：块内相对指令下标，终结符与边的使用记在块尾位置。
pub struct LiveValues {
    /// 每块的出口活跃集合（已消解块参数），扁平存储为 `blocks × words` 连续机器字矩阵。
    output: Vec<u64>,
    words: usize,
    /// 扁平 CSR 索引（长度 `blocks + 1`），指向每块按块内位置非递减排列的使用事件。
    use_offsets: Vec<u32>,
    /// 按块内位置非递减排列的使用事件：`(块内位置, 值下标)`。
    use_events: Vec<(u32, u32)>,
    /// 扁平 CSR 索引（长度 `blocks + 1`），指向每块按块内位置非递减排列的非参数定义事件。
    def_offsets: Vec<u32>,
    /// 每块的非参数定义事件（仅指令与 Invoke 结果），按块内位置非递减排列。
    /// 块参数在块入口处就已可用，不属于「本点之后才写入」的定义，因此不计入本表。
    def_events: Vec<(u32, u32)>,
}

impl LiveValues {
    pub fn new(body: &Body, graph: &Graph) -> Self {
        let values = body.values.len();
        let blocks = body.blocks.len();
        let words = words_for(values);
        let mut use_offsets = Vec::with_capacity(blocks + 1);
        let mut use_events = Vec::with_capacity(body.uses.len());
        let mut def_offsets = Vec::with_capacity(blocks + 1);
        let mut def_events = Vec::with_capacity(values);
        // 本块内由指令或 Invoke 定义的值（不含块参数），与本块生成的 live-in：扁平矩阵 `blocks × words`。
        let mut local_defs = vec![0u64; blocks * words];
        let mut generated = vec![0u64; blocks * words];
        // 按块序线性扫描指令、终结符与出边：天然按块内相对位置单调非递减产出 CSR，
        // 省去按块分桶的大量小 Vec 重分配与逐块排序；前置条件由已校验 LIR 结构保证。
        use_offsets.push(0);
        def_offsets.push(0);
        for (block_index, block) in body.blocks.iter().enumerate() {
            let row = block_index * words;
            let start = block.instructions.start;
            let end = block.instructions.end - start;
            let mut record_use = |position: u32, value: ValueId| {
                let idx = value.index();
                debug_assert!(idx < values);
                use_events.push((position, value.0));
                generated[row + (idx >> 6)] |= 1u64 << (idx & 63);
            };
            let mut record_def = |position: u32, value: ValueId| {
                let idx = value.index();
                debug_assert!(idx < values);
                def_events.push((position, value.0));
                local_defs[row + (idx >> 6)] |= 1u64 << (idx & 63);
            };
            for inst_index in range(&block.instructions) {
                let position = inst_index as u32 - start;
                let instruction = &body.instructions[inst_index];
                for &arg in body.args(&instruction.arguments) {
                    record_use(position, arg);
                }
                if let Some(memory) = instruction.memory {
                    record_use(position, memory.input);
                }
                for result in instruction.results.clone() {
                    record_def(position, ValueId(result));
                }
                if let Some(memory) = instruction.memory {
                    record_def(position, memory.output);
                }
            }
            match &block.terminator {
                Terminator::Branch { condition, .. } => record_use(end, *condition),
                Terminator::Switch { value, .. } => record_use(end, *value),
                Terminator::Invoke {
                    arguments,
                    results,
                    memory,
                    ..
                } => {
                    for &arg in body.args(arguments) {
                        record_use(end, arg);
                    }
                    record_use(end, memory.input);
                    for result in results.clone() {
                        record_def(end, ValueId(result));
                    }
                    record_def(end, memory.output);
                }
                Terminator::Return {
                    values: ret_values,
                    memory,
                } => {
                    for &arg in body.args(ret_values) {
                        record_use(end, arg);
                    }
                    record_use(end, *memory);
                }
                Terminator::TailCall {
                    arguments, memory, ..
                } => {
                    for &arg in body.args(arguments) {
                        record_use(end, arg);
                    }
                    record_use(end, *memory);
                }
                Terminator::ResumePanic { memory }
                | Terminator::Trap { memory }
                | Terminator::Unreachable { memory } => record_use(end, *memory),
                Terminator::Jump(_) => {}
            }
            for edge_id in block.terminator.edges(&body.switch_cases) {
                let edge = &body.edges[edge_id.index()];
                debug_assert_eq!(edge.from.index(), block_index);
                for &arg in body.args(&edge.arguments) {
                    record_use(end, arg);
                }
            }
            // 扣除本块内由指令或 Invoke 定义的值，仅保留跨越块入口的 live-in（含对块参数的使用）。
            for word in 0..words {
                generated[row + word] &= !local_defs[row + word];
            }
            use_offsets.push(u32::try_from(use_events.len()).expect("use 事件数适配 u32"));
            def_offsets.push(u32::try_from(def_events.len()).expect("def 事件数适配 u32"));
        }
        let mut output = vec![0u64; blocks * words];
        let mut live = vec![0u64; words];
        let mut flow = vec![0u64; words];
        loop {
            let mut changed = false;
            // 值活跃性向前驱传播；逆后序可在单轮内穿过无回边路径。
            // `live[b]` 完全由 `output[b]` 决定，因此只要整轮没有任何 `output[from]` 增位，
            // 即已达到精确最小不动点，无需维护冗余的 `incoming` 矩阵。
            for &block in graph.order.iter().rev() {
                let block_index = block.index();
                let preds = predecessors(body, block);
                if preds.is_empty() {
                    continue;
                }
                let row = block_index * words;
                for word in 0..words {
                    live[word] =
                        generated[row + word] | (output[row + word] & !local_defs[row + word]);
                }
                let params = body.params(block);
                let any_param_live = params.iter().any(|parameter| {
                    let index = parameter.value.index();
                    debug_assert!(index < values);
                    (live[index >> 6] >> (index & 63)) & 1 != 0
                });
                for edge in preds {
                    let edge = &body.edges[edge.index()];
                    let from_row = edge.from.index() * words;
                    let source = if any_param_live {
                        flow.copy_from_slice(&live);
                        for (parameter, argument) in params.iter().zip(body.args(&edge.arguments)) {
                            let param = parameter.value.index();
                            if (flow[param >> 6] >> (param & 63)) & 1 == 0 {
                                continue;
                            }
                            flow[param >> 6] &= !(1u64 << (param & 63));
                            let arg = argument.index();
                            debug_assert!(arg < values);
                            flow[arg >> 6] |= 1u64 << (arg & 63);
                        }
                        &flow[..]
                    } else {
                        &live[..]
                    };
                    for word in 0..words {
                        let prev = output[from_row + word];
                        let next = prev | source[word];
                        if next != prev {
                            output[from_row + word] = next;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        Self {
            output,
            words,
            use_offsets,
            use_events,
            def_offsets,
            def_events,
        }
    }

    /// 该点位**之后**仍活跃的值。
    ///
    /// 位于该点位的定义一并扣除：安全点在该指令（或调用）执行期间触发，结果尚未写入。
    pub fn after(&self, block: BlockId, position: u32) -> LiveSet {
        let block_index = block.index();
        let row = block_index * self.words;
        let mut live = LiveSet::from_slice(&self.output[row..row + self.words]);
        let use_lo = self.use_offsets[block_index] as usize;
        let use_hi = self.use_offsets[block_index + 1] as usize;
        let uses = &self.use_events[use_lo..use_hi];
        let use_start = uses.partition_point(|&(at, _)| at <= position);
        for &(_, value) in &uses[use_start..] {
            live.set(value as usize, true);
        }
        let def_lo = self.def_offsets[block_index] as usize;
        let def_hi = self.def_offsets[block_index + 1] as usize;
        let defs = &self.def_events[def_lo..def_hi];
        let def_start = defs.partition_point(|&(at, _)| at < position);
        for &(_, value) in &defs[def_start..] {
            live.set(value as usize, false);
        }
        live
    }
}

fn words_for(slots: usize) -> usize {
    slots.div_ceil(64).max(1)
}

fn predecessors(body: &Body, block: BlockId) -> &[super::body::EdgeId] {
    let range = &body.blocks[block.index()].predecessors;
    &body.predecessors[range.start as usize..range.end as usize]
}

#[cfg(test)]
mod tests {
    use super::LiveSet;

    #[test]
    fn live_root_snapshots_are_isolated_across_word_boundaries() {
        let original = LiveSet::full(129);
        let mut cleared = original.clone();
        cleared.set(128, false);
        assert!(original.is_live(128));
        assert!(!cleared.is_live(128));
        assert!(cleared.is_live(127));
        assert!(!original.is_live(129));

        let mut joined = cleared.clone();
        assert!(joined.union_with(&original));
        assert!(joined.is_live(128));
        assert!(!cleared.is_live(128));
    }
}
