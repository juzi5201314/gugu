use super::{Relation, RelationSet};
use crate::analysis::domain::{AbstractState, BranchUndo, ValueKey};
use crate::hir::{ExprId, LocalId};
use std::collections::BTreeSet;
use std::sync::Arc;

fn relation(index: u32) -> Relation {
    Relation::new(
        ValueKey::Local(LocalId(index)),
        ValueKey::Expr(ExprId(index)),
        0,
    )
}

fn assert_facts(state: &RelationSet, expected: &BTreeSet<Relation>) {
    assert_eq!(
        state.iter().collect::<Vec<_>>(),
        expected.iter().copied().collect::<Vec<_>>()
    );
}

#[test]
fn mixed_intersection_matches_ordered_sets_exhaustively() {
    let local = ValueKey::Local(LocalId(0));
    let expr = ValueKey::Expr(ExprId(0));
    let universe = [
        Relation::new(local, expr, -1),
        Relation::new(local, expr, 0),
        Relation::new(local, expr, 1),
        relation(1),
        Relation::new(expr, local, 0),
        Relation::new(
            ValueKey::ExprLen(ExprId(0)),
            ValueKey::LocalLen(LocalId(0)),
            0,
        ),
    ];
    let fixed: Arc<[Relation]> = [universe[1], universe[3], universe[4]].into();
    for left in 0_u8..64 {
        for right in 0_u8..64 {
            let mut actual = RelationSet::new(Arc::clone(&fixed));
            let mut other = RelationSet::new(Arc::clone(&fixed));
            let mut expected = BTreeSet::new();
            let mut incoming = BTreeSet::new();
            for (index, &fact) in universe.iter().enumerate().rev() {
                if left & (1 << index) != 0 {
                    assert!(actual.insert(fact).is_some());
                    assert!(actual.insert(fact).is_none());
                    expected.insert(fact);
                }
                if right & (1 << index) != 0 {
                    other.insert(fact);
                    incoming.insert(fact);
                }
            }
            assert_facts(&actual, &expected);
            let intersection = expected.intersection(&incoming).copied().collect();
            assert_eq!(actual.intersect(&other), expected != intersection);
            assert_facts(&actual, &intersection);
            assert!(!actual.intersect(&other), "稳定交集不能改变收敛标记");
            let mut copied = RelationSet::default();
            copied.copy_from(&actual);
            assert_eq!(copied, actual);
        }
    }
}

#[test]
fn fixed_words_preserve_tail_bits_and_resynchronize_after_invalidation() {
    for length in [0, 1, 63, 64, 65, 129] {
        let fixed: Arc<[Relation]> = (0..length).map(relation).collect();
        let mut state = RelationSet::new(Arc::clone(&fixed));
        let mut expected: BTreeSet<_> = fixed.iter().copied().collect();
        let extra = Relation::new(ValueKey::Local(LocalId(0)), ValueKey::Expr(ExprId(0)), -1);
        state.insert(extra);
        expected.insert(extra);
        state.sync_fixed();
        assert_facts(&state, &expected);
        state.retain(|fact| fact.left() & 1 == 0);
        expected.retain(|fact| fact.left() & 1 == 0);
        assert_facts(&state, &expected);
        state.sync_fixed();
        expected.extend(fixed.iter().copied());
        assert_facts(&state, &expected);
        state.clear();
        expected.clear();
        assert_facts(&state, &expected);
        state.sync_fixed();
        expected.extend(fixed.iter().copied());
        assert_facts(&state, &expected);
    }
}

#[test]
fn independently_allocated_tables_compare_by_complete_facts() {
    let first: Arc<[Relation]> = [relation(0), relation(2)].into();
    let second: Arc<[Relation]> = [relation(1), relation(2)].into();
    let mut left = RelationSet::new(Arc::clone(&first));
    let mut right = RelationSet::new(second);
    let mut dynamic = RelationSet::default();
    for fact in [relation(2), relation(0)] {
        left.insert(fact);
        right.insert(fact);
        dynamic.insert(fact);
    }
    assert_eq!(left, right, "不同表可把同一事实分别表示为固定或动态项");
    assert_eq!(left, dynamic);
    right.insert(relation(1));
    assert_ne!(left, right);
    let mut copied = RelationSet::default();
    copied.copy_from(&left);
    assert!(copied.is_bound_to(&first));
    copied.insert(relation(1));
    assert_ne!(left, copied, "成员位图与动态项必须独立复制");
}

#[test]
fn state_join_widen_and_invalidation_match_ordered_facts() {
    let local = ValueKey::Local(LocalId(0));
    let expr = ValueKey::Expr(ExprId(0));
    let fixed: Arc<[Relation]> = [relation(0), relation(1), Relation::new(expr, local, 0)].into();
    let extra = Relation::new(local, ValueKey::Expr(ExprId(1)), -1);
    for widen in [false, true] {
        let mut state = AbstractState::entry(2, 2, 2);
        state.relations = RelationSet::new(Arc::clone(&fixed));
        state.relations.sync_fixed();
        state.relations_synced = true;
        state.relate(extra);
        let mut expected: BTreeSet<_> = fixed.iter().copied().chain([extra]).collect();
        let mut other = state.clone();
        other.bump_local(LocalId(0));
        expected.retain(|fact| fact.left() != local.packed() && fact.right() != local.packed());
        assert!(if widen {
            state.widen(&other)
        } else {
            state.join(&other)
        });
        assert_facts(&state.relations, &expected);
        assert!(!state.relations_synced);
        state.relations.sync_fixed();
        expected.extend(fixed.iter().copied());
        assert_facts(&state.relations, &expected);
        state.bump_heap();
        expected.clear();
        assert_facts(&state.relations, &expected);
        state.relations.sync_fixed();
        expected.extend(fixed.iter().copied());
        assert_facts(&state.relations, &expected);
    }
}

#[test]
fn branch_undo_restores_fixed_bits_and_interleaved_dynamic_insertions() {
    let fixed: Arc<[Relation]> = [relation(0), relation(1), relation(2)].into();
    let mut state = AbstractState::entry(3, 3, 0);
    state.relations = RelationSet::new(fixed);
    state.relate(relation(1));
    let before = state.clone();
    let mut undo = BranchUndo::default();
    for reverse in [false, true] {
        undo.with(&mut state, |undo, state| {
            let mut facts = [
                relation(0),
                Relation::new(ValueKey::Expr(ExprId(0)), ValueKey::Local(LocalId(0)), 0),
                relation(2),
                relation(1),
            ];
            if reverse {
                facts.reverse();
            }
            let mut expected: BTreeSet<_> = before.relations.iter().collect();
            for fact in facts {
                undo.relate(state, fact);
                undo.relate(state, fact);
                expected.insert(fact);
                assert_facts(&state.relations, &expected);
            }
            state.reachable = false;
        });
        assert_eq!(state, before);
    }
}
