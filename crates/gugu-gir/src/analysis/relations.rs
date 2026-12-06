//! 固定关系按 owner 共享，状态只复制成员位图与运行中增加的关系。

use super::domain::Relation;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub(super) struct RelationSet {
    // 未绑定的 bottom 和纯域测试没有固定表；生产可达态由 IndexedBody::entry_state 显式绑定。
    fixed: Option<Arc<[Relation]>>,
    // 固定表严格有序且无重复，位编号就是表下标；末个机器字的无效高位始终为零。
    // 关系数量由 owner 决定、没有常数上界，因此按 ceil(len / 64) 分配机器字。
    active: Vec<u64>,
    // 始终严格有序，且不含固定表中的关系，保证有序合并时无需去重。
    added: Vec<Relation>,
}

#[derive(Clone, Copy)]
pub(super) enum RelationInsertion {
    Fixed(usize),
    Added(usize),
}

impl RelationSet {
    pub fn new(fixed: Arc<[Relation]>) -> Self {
        debug_assert!(fixed.windows(2).all(|pair| pair[0] < pair[1]));
        Self {
            active: vec![0; fixed.len().div_ceil(64)],
            fixed: Some(fixed),
            added: Vec::new(),
        }
    }

    pub fn copy_from(&mut self, other: &Self) {
        self.fixed.clone_from(&other.fixed);
        self.active.clone_from(&other.active);
        self.added.clone_from(&other.added);
    }

    pub fn is_bound_to(&self, fixed: &Arc<[Relation]>) -> bool {
        self.fixed
            .as_ref()
            .is_some_and(|table| Arc::ptr_eq(table, fixed))
    }

    pub fn insert(&mut self, relation: Relation) -> Option<RelationInsertion> {
        if let Ok(index) = self.fixed().binary_search(&relation) {
            let mask = 1 << (index % 64);
            let slot = &mut self.active[index / 64];
            if *slot & mask != 0 {
                return None;
            }
            *slot |= mask;
            Some(RelationInsertion::Fixed(index))
        } else if let Err(index) = self.added.binary_search(&relation) {
            self.added.insert(index, relation);
            Some(RelationInsertion::Added(index))
        } else {
            None
        }
    }

    /// 逆序撤销本集合上尚未被其它操作改写的插入记录。
    pub fn undo(&mut self, insertion: RelationInsertion) {
        match insertion {
            RelationInsertion::Fixed(index) => {
                debug_assert_ne!(self.active[index / 64] & (1 << (index % 64)), 0);
                self.active[index / 64] &= !(1 << (index % 64));
            }
            RelationInsertion::Added(index) => {
                self.added.remove(index);
            }
        }
    }

    pub fn sync_fixed(&mut self) {
        debug_assert!(
            self.fixed.is_some(),
            "同步前必须绑定当前 owner 的固定关系表"
        );
        self.active.fill(u64::MAX);
        let remainder = self.fixed().len() % 64;
        if remainder != 0 {
            *self.active.last_mut().expect("非空固定关系表") = (1 << remainder) - 1;
        }
    }

    pub fn clear(&mut self) {
        self.active.fill(0);
        self.added.clear();
    }

    pub fn retain(&mut self, mut keep: impl FnMut(Relation) -> bool) {
        let fixed = self.fixed.as_deref().unwrap_or(&[]);
        for (word, slot) in self.active.iter_mut().enumerate() {
            let mut bits = *slot;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let index = word * 64 + bit;
                debug_assert!(index < fixed.len());
                if !keep(fixed[index]) {
                    *slot &= !(1 << bit);
                }
            }
        }
        self.added.retain(|&relation| keep(relation));
    }

    /// 过程内汇合的两个可达状态必须来自同一 owner 的共享表；不可达态由 copy_from 接管。
    pub fn intersect(&mut self, other: &Self) -> bool {
        debug_assert!(self.same_table(other), "可达状态只能在同一 owner 内合流");
        debug_assert_eq!(self.active.len(), other.active.len());
        let mut changed = false;
        for (slot, &incoming) in self.active.iter_mut().zip(&other.active) {
            let next = *slot & incoming;
            changed |= next != *slot;
            *slot = next;
        }
        let mut right = 0;
        self.added.retain(|relation| {
            while right < other.added.len() && other.added[right] < *relation {
                right += 1;
            }
            let keep = other.added.get(right) == Some(relation);
            changed |= !keep;
            keep
        });
        changed
    }

    pub fn iter(&self) -> impl Iterator<Item = Relation> + '_ {
        let fixed = self.fixed();
        let mut fixed = self
            .active
            .iter()
            .enumerate()
            .flat_map(move |(word, &bits)| {
                let mut bits = bits;
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let index = word * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    debug_assert!(index < fixed.len());
                    Some(fixed[index])
                })
            })
            .peekable();
        let mut added = self.added.iter().copied().peekable();
        std::iter::from_fn(move || match (fixed.peek(), added.peek()) {
            (Some(left), Some(right)) if left < right => fixed.next(),
            (Some(left), Some(right)) => {
                debug_assert_ne!(left, right, "新增关系不得重复固定表中的条目");
                added.next()
            }
            (Some(_), None) => fixed.next(),
            (None, _) => added.next(),
        })
    }

    fn fixed(&self) -> &[Relation] {
        self.fixed.as_deref().unwrap_or(&[])
    }

    fn same_table(&self, other: &Self) -> bool {
        match (&self.fixed, &other.fixed) {
            (None, None) => true,
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl PartialEq for RelationSet {
    fn eq(&self, other: &Self) -> bool {
        if self.same_table(other) {
            self.active == other.active && self.added == other.added
        } else {
            // 独立构建的分析结果按完整事实比较，不能以共享表的分配身份代替语义。
            self.iter().eq(other.iter())
        }
    }
}

impl Eq for RelationSet {}

#[cfg(test)]
mod tests;
