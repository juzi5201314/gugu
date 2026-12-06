//! 过程内抽象域：区间、差约束、别名类、memory version 与效果。
//!
//! 热路径按 LocalId/ExprId 稠密下标用 `Vec` 存区间；关系只覆盖 IV、下标和长度。

use super::relations::{RelationInsertion, RelationSet};
use super::resolved::DerivedDirty;
use crate::hir::{ExprId, LocalId};

/// 有符号整数区间。`lo > hi` 表示空集；`lo == i128::MIN` / `hi == i128::MAX` 表示 ±∞。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Interval {
    pub lo: i128,
    pub hi: i128,
}

impl Interval {
    pub const EMPTY: Self = Self { lo: 1, hi: 0 };
    pub const UNKNOWN: Self = Self {
        lo: i128::MIN,
        hi: i128::MAX,
    };

    pub fn point(value: i128) -> Self {
        Self {
            lo: value,
            hi: value,
        }
    }

    pub fn is_empty(self) -> bool {
        self.lo > self.hi
    }

    pub fn is_unknown(self) -> bool {
        self.lo == i128::MIN && self.hi == i128::MAX
    }

    pub fn singleton(self) -> Option<i128> {
        (self.lo == self.hi).then_some(self.lo)
    }

    pub fn contains(self, value: i128) -> bool {
        !self.is_empty() && self.lo <= value && value <= self.hi
    }

    pub fn join(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    pub fn meet(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        Self {
            lo: self.lo.max(other.lo),
            hi: self.hi.min(other.hi),
        }
    }

    pub fn widen(self, next: Self) -> Self {
        if self.is_empty() {
            return next;
        }
        if next.is_empty() {
            return self;
        }
        Self {
            lo: if next.lo < self.lo {
                i128::MIN
            } else {
                self.lo
            },
            hi: if next.hi > self.hi {
                i128::MAX
            } else {
                self.hi
            },
        }
    }

    pub fn add(self, other: Self) -> Self {
        binary(self, other, i128::checked_add)
    }

    pub fn sub(self, other: Self) -> Self {
        binary(self, other, i128::checked_sub)
    }

    pub fn neg(self) -> Self {
        if self.is_empty() {
            return Self::EMPTY;
        }
        let hi = match self.lo.checked_neg() {
            Some(value) => value,
            None => return Self::UNKNOWN,
        };
        let lo = match self.hi.checked_neg() {
            Some(value) => value,
            None => return Self::UNKNOWN,
        };
        Self { lo, hi }
    }
}

fn binary(left: Interval, right: Interval, op: fn(i128, i128) -> Option<i128>) -> Interval {
    if left.is_empty() || right.is_empty() {
        return Interval::EMPTY;
    }
    if left.is_unknown() || right.is_unknown() {
        return Interval::UNKNOWN;
    }
    let a = op(left.lo, right.lo);
    let b = op(left.lo, right.hi);
    let c = op(left.hi, right.lo);
    let d = op(left.hi, right.hi);
    match (a, b, c, d) {
        (Some(a), Some(b), Some(c), Some(d)) => Interval {
            lo: a.min(b).min(c).min(d),
            hi: a.max(b).max(c).max(d),
        },
        _ => Interval::UNKNOWN,
    }
}

/// `left <= right + offset`。
///
/// 两个键以 `ValueKey::packed` 的 u64 形式存储：汇合求交与 `relate` 的有序插入是
/// 抽象解释最热路径，派生 `Ord` 由此退化为至多三次基本整数比较，不再经过枚举
/// 判别的嵌套比较调用（O0 测试 profile 下每层调用都直接计入墙钟）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Relation {
    left: u64,
    right: u64,
    offset: i128,
}

impl Relation {
    pub fn new(left: ValueKey, right: ValueKey, offset: i128) -> Self {
        Self {
            left: left.packed(),
            right: right.packed(),
            offset,
        }
    }

    pub fn left(self) -> u64 {
        self.left
    }

    pub fn right(self) -> u64 {
        self.right
    }

    pub fn offset(self) -> i128 {
        self.offset
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum ValueKey {
    Local(LocalId),
    Expr(ExprId),
    LocalLen(LocalId),
    ExprLen(ExprId),
}

impl ValueKey {
    /// 打包序键：变体序号占第 32 位、u32 下标占低 32 位，整数比较即全序。
    /// 变体序号与声明序（Local < Expr < LocalLen < ExprLen）一致；`Relation`
    /// 以此存储，打包成本只在构造时付一次。
    pub fn packed(self) -> u64 {
        match self {
            Self::Local(id) => u64::from(id.0),
            Self::Expr(id) => (1 << 32) | u64::from(id.0),
            Self::LocalLen(id) => (2 << 32) | u64::from(id.0),
            Self::ExprLen(id) => (3 << 32) | u64::from(id.0),
        }
    }

    /// `packed` 的逆：高位变体序号译回变体，下标取低 32 位。
    pub fn unpack(packed: u64) -> Self {
        let index = (packed & 0xffff_ffff) as u32;
        match packed >> 32 {
            0 => Self::Local(LocalId(index)),
            1 => Self::Expr(ExprId(index)),
            2 => Self::LocalLen(LocalId(index)),
            _ => Self::ExprLen(ExprId(index)),
        }
    }
}

/// 打包键是否引用 `local`（Local 或 LocalLen 两种变体，见 `ValueKey::packed`）。
fn refers_local(packed: u64, local: LocalId) -> bool {
    let variant = packed >> 32;
    (variant == 0 || variant == 2) && (packed & 0xffff_ffff) as u32 == local.0
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AliasClass {
    Unique(LocalId),
    Heap,
    Foreign,
    Static(u32),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EffectFacts {
    pub panic: bool,
    pub allocate: bool,
    pub suspend: bool,
    pub foreign: bool,
    pub cow_seal: bool,
    pub resource_publish: bool,
    pub alias_heap: bool,
    pub call_unknown: bool,
    pub reads_hidden: bool,
    pub writes_hidden: bool,
}

impl EffectFacts {
    pub fn join(&mut self, other: Self) {
        self.panic |= other.panic;
        self.allocate |= other.allocate;
        self.suspend |= other.suspend;
        self.foreign |= other.foreign;
        self.cow_seal |= other.cow_seal;
        self.resource_publish |= other.resource_publish;
        self.alias_heap |= other.alias_heap;
        self.call_unknown |= other.call_unknown;
        self.reads_hidden |= other.reads_hidden;
        self.writes_hidden |= other.writes_hidden;
    }
}

/// 每个程序点的抽象状态；不可达状态不携带事实。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AbstractState {
    pub reachable: bool,
    pub local_range: Vec<Interval>,
    pub expr_range: Vec<Interval>,
    pub local_len: Vec<Interval>,
    pub expr_len: Vec<Interval>,
    pub init: Vec<bool>,
    pub alias: Vec<AliasClass>,
    pub local_version: Vec<u32>,
    pub heap_version: u32,
    pub foreign_version: u32,
    /// 固定关系共享只读表，状态只保存成员位图和动态关系；迭代仍按 `Relation` 严格有序。
    pub relations: RelationSet,
    /// 本状态是否已包含当前 owner body 的固定关系集（`body.relations`）。
    ///
    /// `sync_resolved` 在标记为假时补齐固定成员位图。只有会收缩关系集的操作
    /// （`bump_local`、`bump_heap`，或与未同步状态求交）才复位标记；
    /// 标记为真时直接跳过重复填充。
    pub relations_synced: bool,
    /// 上次派生后变化的 local/表达式；值与长度共用依赖键，批量写入使全部派生失效。
    /// 该信息只调度重算，不属于抽象事实，不参与收敛判断。
    derived_dirty: DerivedDirty,
    pub effects: EffectFacts,
}

impl AbstractState {
    pub fn bottom(locals: usize, exprs: usize) -> Self {
        Self {
            reachable: false,
            local_range: vec![Interval::EMPTY; locals],
            expr_range: vec![Interval::EMPTY; exprs],
            local_len: vec![Interval::EMPTY; locals],
            expr_len: vec![Interval::EMPTY; exprs],
            init: vec![false; locals],
            alias: (0..locals)
                .map(|index| AliasClass::Unique(LocalId(index as u32)))
                .collect(),
            local_version: vec![0; locals],
            heap_version: 0,
            foreign_version: 0,
            relations: RelationSet::default(),
            relations_synced: false,
            derived_dirty: DerivedDirty::All,
            effects: EffectFacts::default(),
        }
    }

    pub fn entry(locals: usize, exprs: usize, param_count: usize) -> Self {
        let mut state = Self::bottom(locals, exprs);
        state.reachable = true;
        state.local_range.fill(Interval::UNKNOWN);
        state.expr_range.fill(Interval::UNKNOWN);
        state.local_len.fill(Interval::UNKNOWN);
        state.expr_len.fill(Interval::UNKNOWN);
        for initialized in state.init.iter_mut().take(param_count) {
            *initialized = true;
        }
        state
    }

    pub fn range(&self, key: ValueKey) -> Interval {
        if !self.reachable {
            return Interval::EMPTY;
        }
        match key {
            ValueKey::Local(id) => self.local_range[id.index()],
            ValueKey::Expr(id) => self.expr_range[id.index()],
            ValueKey::LocalLen(id) => self.local_len[id.index()],
            ValueKey::ExprLen(id) => self.expr_len[id.index()],
        }
    }

    pub fn set_range(&mut self, key: ValueKey, interval: Interval) {
        if !self.reachable {
            return;
        }
        let slot = self.range_slot(key);
        if *slot == interval {
            return;
        }
        *slot = interval;
        // 区间实际发生变化时才令已派生的表达式区间失效。
        self.derived_dirty.mark(key);
    }

    fn range_slot(&mut self, key: ValueKey) -> &mut Interval {
        match key {
            ValueKey::Local(id) => &mut self.local_range[id.index()],
            ValueKey::Expr(id) => &mut self.expr_range[id.index()],
            ValueKey::LocalLen(id) => &mut self.local_len[id.index()],
            ValueKey::ExprLen(id) => &mut self.expr_len[id.index()],
        }
    }

    /// 返回 `sync_resolved` 的派生结果是否仍与当前状态一致。
    pub fn derived_ready(&self) -> bool {
        matches!(&self.derived_dirty, DerivedDirty::Keys(keys) if keys.is_empty())
    }

    /// 标记派生结果已按当前状态重算完毕。
    #[cfg(test)]
    pub fn mark_derived(&mut self) {
        self.derived_dirty = DerivedDirty::clean();
    }

    pub(super) fn take_derived_dirty(&mut self) -> DerivedDirty {
        std::mem::replace(&mut self.derived_dirty, DerivedDirty::clean())
    }

    /// 复用已有缓冲复制区间与可变关系；固定关系表只共享引用，不逐条复制。
    pub fn copy_from(&mut self, other: &Self) {
        self.reachable = other.reachable;
        self.local_range.clone_from(&other.local_range);
        self.expr_range.clone_from(&other.expr_range);
        self.local_len.clone_from(&other.local_len);
        self.expr_len.clone_from(&other.expr_len);
        self.init.clone_from(&other.init);
        self.alias.clone_from(&other.alias);
        self.local_version.clone_from(&other.local_version);
        self.heap_version = other.heap_version;
        self.foreign_version = other.foreign_version;
        self.relations.copy_from(&other.relations);
        self.relations_synced = other.relations_synced;
        self.derived_dirty.clone_from(&other.derived_dirty);
        self.effects = other.effects;
    }

    /// 复位为不可达态但保留底层 `Vec` 容量供后续复用。
    pub fn reset_unreachable(&mut self) {
        self.reachable = false;
        self.relations.clear();
        self.relations_synced = false;
        self.derived_dirty = DerivedDirty::All;
        self.effects = EffectFacts::default();
    }

    /// 语义相等只比较抽象事实；同步元数据与脏键写入顺序不影响 narrowing 收敛。
    /// 两个不可达状态视为相等，忽略保留容量内的旧事实字节。
    pub fn semantic_eq(&self, other: &Self) -> bool {
        if self.reachable != other.reachable {
            return false;
        }
        if !self.reachable {
            return true;
        }
        self.local_range == other.local_range
            && self.expr_range == other.expr_range
            && self.local_len == other.local_len
            && self.expr_len == other.expr_len
            && self.init == other.init
            && self.alias == other.alias
            && self.local_version == other.local_version
            && self.heap_version == other.heap_version
            && self.foreign_version == other.foreign_version
            && self.relations == other.relations
            && self.effects == other.effects
    }

    pub fn join(&mut self, other: &Self) -> bool {
        if !other.reachable {
            return false;
        }
        if !self.reachable {
            self.copy_from(other);
            return true;
        }
        let mut changed = self.merge_ranges(other, Interval::join);
        changed |= self.join_facts(other);
        changed
    }

    fn merge_ranges(
        &mut self,
        other: &Self,
        mut merge: impl FnMut(Interval, Interval) -> Interval,
    ) -> bool {
        let mut changed = false;
        for (slots, incoming, local) in [
            (&mut self.local_range, &other.local_range, true),
            (&mut self.expr_range, &other.expr_range, false),
            (&mut self.local_len, &other.local_len, true),
            (&mut self.expr_len, &other.expr_len, false),
        ] {
            debug_assert_eq!(slots.len(), incoming.len());
            for (index, (slot, &next)) in slots.iter_mut().zip(incoming).enumerate() {
                let merged = merge(*slot, next);
                if merged != *slot {
                    *slot = merged;
                    changed = true;
                    // HIR 表下标适配 u32；值与长度共享同一派生依赖键。
                    let index = u32::try_from(index).expect("HIR 抽象槽编号适配 u32");
                    self.derived_dirty.mark(if local {
                        ValueKey::Local(LocalId(index))
                    } else {
                        ValueKey::Expr(ExprId(index))
                    });
                }
            }
        }
        changed
    }

    /// 合并区间之外的状态事实；join 与 widen 共用此路径，避免 widen 后再扫描区间。
    fn join_facts(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for (slot, &ready) in self.init.iter_mut().zip(&other.init) {
            if *slot && !ready {
                *slot = false;
                changed = true;
            }
        }
        for (slot, &alias) in self.alias.iter_mut().zip(&other.alias) {
            if *slot != alias && *slot != AliasClass::Heap {
                *slot = AliasClass::Heap;
                changed = true;
            }
        }
        changed |= join_versions(&mut self.local_version, &other.local_version);
        if other.heap_version > self.heap_version {
            self.heap_version = other.heap_version;
            changed = true;
        }
        if other.foreign_version > self.foreign_version {
            self.foreign_version = other.foreign_version;
            changed = true;
        }
        changed |= self.relations.intersect(&other.relations);
        // 求交只保留双方共有的关系：两边都覆盖 body 关系集时结果仍覆盖，否则必须复位。
        self.relations_synced &= other.relations_synced;
        let before_effects = self.effects;
        self.effects.join(other.effects);
        changed |= self.effects != before_effects;
        changed
    }

    #[cfg(test)]
    pub fn widen(&mut self, other: &Self) -> bool {
        let mut widened_bound = false;
        self.widen_tracked(other, &mut widened_bound)
    }

    /// 与 [`Self::widen`] 相同，并在任意区间端点因外推跳到 `±∞`（严格弱于 `join`）时将
    /// `widened_bound` 置真；未外推时不动点即为精确最小不动点，无需后续 narrowing。
    pub fn widen_tracked(&mut self, other: &Self, widened_bound: &mut bool) -> bool {
        if !other.reachable {
            return false;
        }
        if !self.reachable {
            self.copy_from(other);
            return true;
        }
        let mut changed = self.merge_ranges(other, |slot, next| {
            let widened = slot.widen(next);
            if widened != slot && !slot.is_empty() && !next.is_empty() && widened != slot.join(next)
            {
                *widened_bound = true;
            }
            widened
        });
        changed |= self.join_facts(other);
        changed
    }

    pub fn bump_local(&mut self, local: LocalId) {
        let index = local.index();
        if matches!(self.alias[index], AliasClass::Unique(_)) {
            self.alias[index] = AliasClass::Unique(local);
        }
        // 写入后的动态版本不再与入口版本相同；循环内多次写入合并为未知版本。
        self.local_version[index] = u32::MAX;
        self.local_len[index] = Interval::UNKNOWN;
        self.relations.retain(|relation| {
            !refers_local(relation.left(), local) && !refers_local(relation.right(), local)
        });
        // 写入后的本地可能被移出固定关系集，下一处程序点必须重新同步。
        self.relations_synced = false;
        self.derived_dirty.mark(ValueKey::Local(local));
    }

    pub fn bump_heap(&mut self) {
        self.heap_version = u32::MAX;
        self.local_range.fill(Interval::UNKNOWN);
        self.local_len.fill(Interval::UNKNOWN);
        self.expr_len.fill(Interval::UNKNOWN);
        self.relations.clear();
        self.relations_synced = false;
        self.derived_dirty = DerivedDirty::All;
    }

    pub fn bump_foreign(&mut self) {
        self.foreign_version = u32::MAX;
        self.effects.foreign = true;
        for alias in &mut self.alias {
            *alias = match *alias {
                AliasClass::Unique(_) => AliasClass::Heap,
                AliasClass::Heap | AliasClass::Foreign => AliasClass::Foreign,
                AliasClass::Static(id) => AliasClass::Static(id),
            };
        }
        self.bump_heap();
    }

    pub fn relate(&mut self, relation: Relation) {
        if !self.reachable {
            return;
        }
        self.relations.insert(relation);
    }
}

/// 分支约束只修改区间、添加关系或撤销可达性；按实际写入量保存旧值，
/// 不为每条 successor 复制整个 owner 的事实数组。缓冲随分析轮次复用。
#[derive(Default)]
pub(super) struct BranchUndo {
    ranges: Vec<(ValueKey, Interval)>,
    relations: Vec<RelationInsertion>,
}

impl BranchUndo {
    pub fn with(
        &mut self,
        state: &mut AbstractState,
        apply: impl FnOnce(&mut Self, &mut AbstractState),
    ) {
        debug_assert!(self.ranges.is_empty() && self.relations.is_empty());
        let reachable = state.reachable;
        // 生产分支入口已经 sync_resolved，可达态的脏键为空；仍保留已有键以完整恢复调用态。
        let dirty = state.derived_dirty.clone();
        apply(self, state);
        // 同一槽可能被多条等式先后收窄，必须逆序撤销；关系插入的位置同理。
        for (key, old) in self.ranges.drain(..).rev() {
            *state.range_slot(key) = old;
        }
        for insertion in self.relations.drain(..).rev() {
            state.relations.undo(insertion);
        }
        state.reachable = reachable;
        state.derived_dirty = dirty;
    }

    pub fn set_range(&mut self, state: &mut AbstractState, key: ValueKey, interval: Interval) {
        if state.reachable && state.range(key) != interval {
            self.ranges.push((key, state.range(key)));
            state.set_range(key, interval);
        }
    }

    pub fn relate(&mut self, state: &mut AbstractState, relation: Relation) {
        if state.reachable
            && let Some(insertion) = state.relations.insert(relation)
        {
            self.relations.push(insertion);
        }
    }
}

fn join_versions(slots: &mut [u32], other: &[u32]) -> bool {
    let mut changed = false;
    for (slot, &next) in slots.iter_mut().zip(other) {
        if next > *slot {
            *slot = next;
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 区间写入与批量失效必须触发派生；读取和状态复制保留同步信息。
    #[test]
    fn derived_flag_tracks_every_state_write() {
        let mut state = AbstractState::entry(2, 2, 1);
        assert!(!state.derived_ready(), "新建状态尚未派生");
        state.mark_derived();
        assert!(state.derived_ready(), "派生后标记有效");
        assert!(state.clone().derived_ready(), "克隆必须保持标记");
        assert_eq!(
            state.range(ValueKey::Local(LocalId(0))),
            state.clone().range(ValueKey::Local(LocalId(0))),
            "读取不改变状态"
        );
        assert!(state.derived_ready(), "读取不得复位标记");

        state.set_range(ValueKey::Expr(ExprId(0)), Interval::point(3));
        assert!(!state.derived_ready(), "区间写入必须复位标记");

        state.mark_derived();
        state.bump_local(LocalId(0));
        assert!(!state.derived_ready(), "本地写入必须复位标记");

        state.mark_derived();
        state.bump_heap();
        assert!(!state.derived_ready(), "堆写入必须复位标记");

        state.mark_derived();
        let mut other = AbstractState::entry(2, 2, 1);
        other.bump_heap();
        state.join(&other);
        assert!(!state.derived_ready(), "汇合必须复位标记");

        state.set_range(ValueKey::Local(LocalId(0)), Interval::point(1));
        state.mark_derived();
        state.widen(&other);
        assert!(!state.derived_ready(), "widen 改变区间后必须复位标记");
    }

    #[test]
    fn unchanged_ranges_preserve_derived_facts_across_merges() {
        for widen in [false, true] {
            let mut state = AbstractState::entry(1, 1, 1);
            let relation = Relation::new(ValueKey::Local(LocalId(0)), ValueKey::Expr(ExprId(0)), 0);
            state.relate(relation);
            state.relations_synced = true;
            state.mark_derived();
            let mut other = state.clone();
            other.effects.panic = true;
            other.relations.clear();
            other.relations_synced = false;
            assert!(if widen {
                state.widen(&other)
            } else {
                state.join(&other)
            });
            assert!(state.derived_ready(), "关系与效果变化不影响派生区间");
            assert!(!state.relations_synced, "关系同步独立失效");
            assert!(state.relations.iter().next().is_none());
            assert!(state.effects.panic);
            assert!(!if widen {
                state.widen(&other)
            } else {
                state.join(&other)
            });
            assert!(state.derived_ready(), "无变化的合并保持派生区间有效");
        }
    }

    #[test]
    fn branch_undo_restores_all_ranges_relations_and_pending_keys() {
        let keys = [
            ValueKey::Local(LocalId(0)),
            ValueKey::Expr(ExprId(0)),
            ValueKey::LocalLen(LocalId(0)),
            ValueKey::ExprLen(ExprId(0)),
        ];
        let mut state = AbstractState::entry(1, 1, 1);
        for key in keys {
            state.set_range(key, Interval { lo: 1, hi: 9 });
        }
        let existing = Relation::new(keys[0], keys[1], 0);
        state.relate(existing);
        state.relations_synced = true;
        state.mark_derived();
        state.set_range(keys[2], Interval { lo: 2, hi: 9 });
        let before = state.clone();
        let mut undo = BranchUndo::default();
        for value in [3, 5] {
            undo.with(&mut state, |undo, state| {
                assert_eq!(*state, before, "相邻分支必须从同一状态开始");
                for key in keys {
                    undo.set_range(state, key, Interval { lo: 2, hi: 8 });
                    undo.set_range(state, key, Interval::point(value));
                    assert_eq!(state.range(key), Interval::point(value));
                }
                for offset in [2, -1, 1] {
                    undo.relate(state, Relation::new(keys[0], keys[1], offset));
                }
                undo.relate(state, existing);
                assert_eq!(state.relations.iter().count(), 4);
                state.reachable = false;
            });
            assert_eq!(state, before, "撤销必须恢复事实和原有脏键");
        }
    }

    #[test]
    fn semantic_equality_ignores_sync_metadata() {
        let mut left = AbstractState::entry(2, 0, 0);
        left.mark_derived();
        let mut right = left.clone();
        for local in [LocalId(0), LocalId(1)] {
            left.set_range(ValueKey::Local(local), Interval::point(7));
        }
        for local in [LocalId(1), LocalId(0)] {
            right.set_range(ValueKey::Local(local), Interval::point(7));
        }
        assert!(left.semantic_eq(&right), "脏键顺序不能影响收敛");
        right.mark_derived();
        right.relations_synced = true;
        assert!(left.semantic_eq(&right), "同步标记不属于抽象事实");
        right.set_range(ValueKey::Local(LocalId(0)), Interval::point(8));
        assert!(!left.semantic_eq(&right));
    }

    #[test]
    fn widening_merges_non_interval_facts_and_tracking_flags() {
        let mut state = AbstractState::entry(1, 1, 1);
        state.local_range[0] = Interval { lo: 1, hi: 4 };
        state.expr_range[0] = Interval { lo: 3, hi: 6 };
        state.local_len[0] = Interval { lo: 5, hi: 8 };
        state.expr_len[0] = Interval { lo: 7, hi: 10 };
        let retained = Relation::new(ValueKey::Local(LocalId(0)), ValueKey::Expr(ExprId(0)), 0);
        let removed = Relation::new(ValueKey::Local(LocalId(0)), ValueKey::Expr(ExprId(0)), 1);
        state.relate(retained);
        state.relate(removed);
        state.relations_synced = true;
        state.mark_derived();

        let mut other = AbstractState::entry(1, 1, 1);
        other.local_range[0] = Interval { lo: 0, hi: 5 };
        other.expr_range[0] = Interval { lo: 2, hi: 7 };
        other.local_len[0] = Interval { lo: 4, hi: 9 };
        other.expr_len[0] = Interval { lo: 6, hi: 11 };
        other.init[0] = false;
        other.alias[0] = AliasClass::Heap;
        other.local_version[0] = 2;
        other.heap_version = 3;
        other.foreign_version = 4;
        other.relate(retained);
        other.relations_synced = false;
        other.effects.panic = true;

        let mut widened_bound = false;
        assert!(state.widen_tracked(&other, &mut widened_bound));
        assert!(widened_bound, "端点外推必须记录 widening");
        assert_eq!(state.local_range[0], Interval::UNKNOWN);
        assert_eq!(state.expr_range[0], Interval::UNKNOWN);
        assert_eq!(state.local_len[0], Interval::UNKNOWN);
        assert_eq!(state.expr_len[0], Interval::UNKNOWN);
        assert!(!state.init[0]);
        assert_eq!(state.alias[0], AliasClass::Heap);
        assert_eq!(state.local_version[0], 2);
        assert_eq!(state.heap_version, 3);
        assert_eq!(state.foreign_version, 4);
        assert_eq!(state.relations.iter().collect::<Vec<_>>(), [retained]);
        assert!(!state.relations_synced);
        assert!(!state.derived_ready());
        assert!(state.effects.panic);

        let mut widened_bound = false;
        assert!(!state.widen_tracked(&other, &mut widened_bound));
        assert!(!widened_bound, "稳定状态不能报告新的端点外推");
    }

    #[test]
    fn fixed_sync_matches_individual_relations_for_all_small_sets() {
        let relations = [
            Relation::new(ValueKey::Local(LocalId(0)), ValueKey::Expr(ExprId(0)), -1),
            Relation::new(ValueKey::Local(LocalId(0)), ValueKey::Expr(ExprId(0)), 0),
            Relation::new(ValueKey::Expr(ExprId(0)), ValueKey::Local(LocalId(0)), 0),
            Relation::new(
                ValueKey::ExprLen(ExprId(0)),
                ValueKey::LocalLen(LocalId(0)),
                0,
            ),
        ];
        for left in 0_u8..16 {
            for right in 0_u8..16 {
                let additions: Vec<_> = relations
                    .iter()
                    .enumerate()
                    .filter_map(|(index, &relation)| {
                        (right & (1 << index) != 0).then_some(relation)
                    })
                    .collect();
                let mut state = AbstractState::entry(1, 1, 0);
                state.relations = RelationSet::new(additions.clone().into());
                for (index, &relation) in relations.iter().enumerate() {
                    if left & (1 << index) != 0 {
                        state.relate(relation);
                    }
                }
                let mut expected = state.clone();
                for &relation in &additions {
                    expected.relate(relation);
                }
                state.relations.sync_fixed();
                assert_eq!(state, expected, "集合 {left:b} 与 {right:b}");
                state.relations.sync_fixed();
                assert_eq!(state, expected, "重复并集必须幂等");
            }
        }
        let mut unreachable = AbstractState::bottom(1, 1);
        for relation in relations {
            unreachable.relate(relation);
        }
        assert!(
            unreachable.relations.iter().next().is_none(),
            "不可达状态不得获得关系事实"
        );
    }
}
