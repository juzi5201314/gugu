//! 已解析局部表达式的固定依赖索引与增量派生。

use super::domain::{AbstractState, Interval, ValueKey};
use super::transfer;
use crate::hir::{ExprId, ExprKind, LocalId, Module, Owner, Res};
use smallvec::SmallVec;
use std::num::NonZeroUsize;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DerivedDirty {
    All,
    // 单条语句通常只修改目的 local 和少量表达式；内联键避免每个状态单独分配，
    // 批量约束没有固定数量上界，超过内联容量仍保留全部变更。
    Keys(SmallVec<[ValueKey; 4]>),
}

impl DerivedDirty {
    pub fn clean() -> Self {
        Self::Keys(SmallVec::new())
    }

    pub fn mark(&mut self, key: ValueKey) {
        if let Self::Keys(keys) = self {
            let key = match key {
                ValueKey::LocalLen(id) => ValueKey::Local(id),
                ValueKey::ExprLen(id) => ValueKey::Expr(id),
                other => other,
            };
            if keys.last() != Some(&key) {
                keys.push(key);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct ResolvedExpr {
    expr: ExprId,
    local: LocalId,
    bounds: Interval,
}

pub(super) struct ResolvedExpressions {
    entries: Vec<ResolvedExpr>,
    // HIR local/ExprId 都是各自 owner 表的稠密下标；每个表达式最多依赖一个 local。
    by_expr: Vec<Option<NonZeroUsize>>,
    // 同一 local 的条目连续存储于 entries，组内保留原 ExprId 顺序。
    offsets: Vec<usize>,
}

impl ResolvedExpressions {
    pub fn new(module: &Module, owner: &Owner) -> Self {
        let mut by_expr = vec![None; owner.expressions.len()];
        let mut offsets = vec![0; owner.locals.len() + 1];
        for expression in &owner.expressions {
            if let ExprKind::Resolved(Res::Local(local)) = expression.kind {
                debug_assert!(local.index() < owner.locals.len());
                offsets[local.index() + 1] += 1;
            }
        }
        for index in 1..offsets.len() {
            offsets[index] += offsets[index - 1];
        }
        let mut positions = offsets[..owner.locals.len()].to_vec();
        let mut entries = vec![
            ResolvedExpr {
                expr: ExprId(0),
                local: LocalId(0),
                bounds: Interval::UNKNOWN,
            };
            offsets[owner.locals.len()]
        ];
        // 首遍计数保证每个预留槽在本遍恰好写入一次，不需要排序或间接索引表。
        for (index, expression) in owner.expressions.iter().enumerate() {
            if let ExprKind::Resolved(Res::Local(local)) = expression.kind {
                let slot = positions[local.index()];
                entries[slot] = ResolvedExpr {
                    expr: ExprId(u32::try_from(index).expect("表达式编号已由 HIR 验证")),
                    local,
                    bounds: transfer::integer_bounds(module, owner.expression_types[index])
                        .unwrap_or(Interval::UNKNOWN),
                };
                by_expr[index] = NonZeroUsize::new(slot + 1);
                positions[local.index()] += 1;
            }
        }
        debug_assert_eq!(positions, offsets[1..]);
        Self {
            entries,
            by_expr,
            offsets,
        }
    }

    pub fn pairs(&self) -> impl ExactSizeIterator<Item = (ExprId, LocalId)> + '_ {
        self.entries.iter().map(|entry| (entry.expr, entry.local))
    }

    pub fn sync(&self, state: &mut AbstractState) {
        match state.take_derived_dirty() {
            DerivedDirty::All => {
                for entry in &self.entries {
                    entry.sync(state);
                }
            }
            DerivedDirty::Keys(mut keys) => {
                // 批量写入可能含重复依赖；统一排序去重避免逐次 contains 的二次复杂度。
                // 每个条目至多由一个 local 键和一个 expr 键触达，因此最多派生两次。
                keys.sort_unstable();
                keys.dedup();
                for key in keys {
                    match key {
                        ValueKey::Local(local) => {
                            let entries = &self.entries
                                [self.offsets[local.index()]..self.offsets[local.index() + 1]];
                            for entry in entries {
                                entry.sync(state);
                            }
                        }
                        ValueKey::Expr(expr) => {
                            if let Some(index) = self.by_expr[expr.index()] {
                                self.entries[index.get() - 1].sync(state);
                            }
                        }
                        ValueKey::LocalLen(_) | ValueKey::ExprLen(_) => {
                            unreachable!("值与长度变更已归一化为同一依赖键")
                        }
                    }
                }
            }
        }
    }
}

impl ResolvedExpr {
    fn sync(&self, state: &mut AbstractState) {
        let range = state.local_range[self.local.index()];
        // 与 clamp_integer 相同：任一端点越界时返回整个类型区间，不做交集截断。
        // 非整数和 128 位整数的 UNKNOWN 界限覆盖全部 i128，保持恒等映射。
        state.expr_range[self.expr.index()] =
            if range.lo < self.bounds.lo || range.hi > self.bounds.hi {
                self.bounds
            } else {
                range
            };
        state.expr_len[self.expr.index()] = state.local_len[self.local.index()];
    }
}
