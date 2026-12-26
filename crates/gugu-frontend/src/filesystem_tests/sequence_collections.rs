use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, word},
};

#[path = "sequence_collections/bitset_clone_empty_pack.rs"]
mod bitset_clone_empty_pack;
#[path = "sequence_collections/bitset_traits.rs"]
mod bitset_traits;
#[path = "sequence_collections/deque_clone_pack.rs"]
mod deque_clone_pack;
#[path = "sequence_collections/deque_truncate_pack.rs"]
mod deque_truncate_pack;
#[path = "sequence_collections/iter_source_cursors.rs"]
mod iter_source_cursors;
#[path = "sequence_collections/repeat_n.rs"]
mod repeat_n;
#[path = "sequence_collections/smallvec_pack.rs"]
mod smallvec_pack;
#[path = "sequence_collections/vec_pack.rs"]
mod vec_pack;

#[test]
fn iterator_adapters_are_lazy_generic_and_preserve_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/iter_adapters.gg"),
        &[
            ("mapped", 104),
            ("filtered_fold", 61),
            ("collected", 41),
            ("empty", 7),
            ("custom", 123),
        ],
        &[],
    );
}

#[test]
fn empty_and_once_create_forward_sources_without_element_traits() {
    check_iterator_cases(
        include_str!("fixtures/iter_sources.gg"),
        &[
            ("one_cursor", 21),
            ("nested_none", 1),
            ("empty_and_adapters", 12),
        ],
        &[],
    );
}

#[test]
fn argument_inference_precedes_nested_projection_comparison() {
    check_iterator_cases(
        include_str!("fixtures/deferred_return.gg"),
        &[("siblings", 227), ("returns", 252)],
        &[],
    );
}

#[test]
fn adapter_results_use_the_generic_bounds_of_the_enclosing_scope() {
    check_iterator_cases(
        include_str!("fixtures/scoped_projections.gg"),
        &[("wrappers", 1723), ("adapters", 257)],
        &[],
    );
}

#[test]
fn trait_arguments_keep_nested_callers_and_infer_only_unbound_parameters() {
    check_iterator_cases(
        include_str!("fixtures/trait_argument_scope.gg"),
        &[("calls", 2430), ("wrappers", 123)],
        &[],
    );
}

#[test]
fn inspecting_items_is_lazy_and_visiting_stops_at_the_first_absence() {
    check_iterator_cases(
        include_str!("fixtures/iter_observe.gg"),
        &[("pause", 242), ("snapshot", 94), ("buffered", 16)],
        &[],
    );
}

#[test]
fn iterator_predicates_short_circuit_and_preserve_the_value_cursor() {
    check_iterator_cases(
        include_str!("fixtures/iter_predicates.gg"),
        &[
            ("short_circuit", 232323),
            ("empty_and_misses", 4),
            ("composed", 40),
            ("nested", 1),
            ("borrowed_methods", 3),
        ],
        &[],
    );
}

#[test]
fn fallible_iteration_stops_on_the_first_error_and_preserves_nested_absence() {
    check_iterator_cases(
        include_str!("fixtures/iter_try_fold.gg"),
        &[("success", 1234), ("halted", 42), ("nested", 22)],
        &[],
    );
}

#[test]
fn reduce_merges_from_the_current_position_and_keeps_nested_absence() {
    check_iterator_cases(
        include_str!("fixtures/iter_reduce.gg"),
        &[("reduced", 14), ("edges", 8), ("nested", 1)],
        &[],
    );
}

#[test]
fn peekable_buffers_one_upstream_result_including_temporary_absence() {
    check_iterator_cases(
        include_str!("fixtures/iter_peekable.gg"),
        &[("calls", 41), ("nested", 78), ("text", 1)],
        &[],
    );
}

#[test]
fn step_by_counts_only_present_items_and_resumes_the_remaining_gap() {
    check_iterator_cases(
        include_str!("fixtures/iter_step_by.gg"),
        &[("resumed", 11), ("snapshot", 246), ("edges", 5)],
        &[
            ("zero_step", "nonpositive step size"),
            ("negative_step", "nonpositive step size"),
        ],
    );
}

#[test]
fn fuse_stops_polling_after_first_absence_and_preserves_nested_values() {
    check_iterator_cases(
        include_str!("fixtures/iter_fuse.gg"),
        &[("closed", 7), ("copies", 5), ("composition", 1030)],
        &[],
    );
}

#[test]
fn terminal_queries_stop_at_the_first_absence_and_keep_the_original_cursor() {
    check_iterator_cases(
        include_str!("fixtures/iter_terminal.gg"),
        &[("short", 13), ("snapshot", 35), ("nested", 2)],
        &[("negative_nth", "negative nth index")],
    );
}

#[test]
fn map_while_stops_on_callback_absence_but_resumes_after_upstream_pauses() {
    check_iterator_cases(
        include_str!("fixtures/iter_map_while.gg"),
        &[("pause", 34), ("snapshot", 46), ("nested", 3)],
        &[],
    );
}

#[test]
fn flat_map_drains_children_lazily_and_retains_only_the_current_snapshot() {
    check_iterator_cases(
        include_str!("fixtures/iter_flat_map.gg"),
        &[("lazy", 356), ("copies", 3), ("nested", 4111)],
        &[],
    );
}

#[test]
fn filter_map_and_find_map_preserve_laziness_and_nested_options() {
    check_iterator_cases(
        include_str!("fixtures/iter_filter_map.gg"),
        &[("lazy", 2345), ("pause", 2), ("nested", 2), ("no_match", 6)],
        &[],
    );
}

#[test]
fn zip_pairs_current_cursors_left_to_right_and_stops_at_the_shorter_input() {
    check_iterator_cases(
        include_str!("fixtures/iter_zip.gg"),
        &[
            ("left_first", 121),
            ("right_first", 1212),
            ("mixed", 103),
            ("nested", 2),
        ],
        &[],
    );
}

#[test]
fn prefix_adapters_stop_testing_after_the_first_false_and_resume_after_pauses() {
    check_iterator_cases(
        include_str!("fixtures/iter_prefixes.gg"),
        &[("skip", 13), ("take", 132), ("compose", 24), ("empty", 0)],
        &[],
    );
}

#[test]
fn partition_routes_each_remaining_item_once_into_independent_ordered_vectors() {
    check_iterator_cases(
        include_str!("fixtures/iter_partition.gg"),
        &[("cursor", 809), ("edges", 42), ("rows", 2)],
        &[],
    );
}

#[test]
fn collect_stops_at_first_none_and_keeps_partial_pages_and_nested_options() {
    check_iterator_cases(
        include_str!("fixtures/iter_collect_pages.gg"),
        &[("sizes", 341), ("snapshot", 9)],
        &[],
    );
}

#[test]
fn enumerate_numbers_only_yielded_values_starting_at_the_current_cursor() {
    check_iterator_cases(
        include_str!("fixtures/iter_enumerate.gg"),
        &[
            ("pauses", 30),
            ("snapshots", 35),
            ("order", 14),
            ("nested", 4),
            ("lazy", 1),
        ],
        &[],
    );
}

#[test]
fn iterator_limits_stay_lazy_and_never_pull_past_the_requested_page() {
    check_iterator_cases(
        include_str!("fixtures/iter_limits.gg"),
        &[
            ("lazy", 4),
            ("limits", 5),
            ("snapshot", 34),
            ("composed", 46),
            ("nested", 1),
            ("pauses", 56),
        ],
        &[
            ("negative_skip", "negative skip count"),
            ("negative_take", "negative take count"),
        ],
    );
}

fn check_iterator_cases(source: &str, cases: &[(&str, u64)], panics: &[(&str, &str)]) {
    check_iterator_cases_with_capacity(source, cases, panics, 65536);
}

fn check_iterator_cases_with_capacity(
    source: &str,
    cases: &[(&str, u64)],
    panics: &[(&str, &str)],
    capacity: usize,
) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; capacity];
    for &(entry, expected) in cases {
        harness.reset_for_next_call(&mut memory);
        let result = harness.invoke("main.gg", entry, &[], &mut memory);
        assert!(harness.heap <= capacity, "{entry}: 固定测试堆容量不足");
        assert_eq!(result, [expected], "{entry}");
    }
    for &(entry, expected) in panics {
        harness.reset_for_next_call(&mut memory);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke("main.gg", entry, &[], &mut memory);
        }))
        .expect_err("非法操作必须在调用相应方法时 panic");
        let message = error.downcast_ref::<String>().expect("运行时 panic 诊断");
        assert!(message.contains("Runtime(Panic)"), "{entry}: {message}");
        assert!(message.contains(expected), "{entry}: {message}");
    }
}

#[test]
fn vec_resize_shares_immutable_fill_pages_but_not_slot_updates() {
    check_iterator_cases(
        include_str!("fixtures/vec_resize.gg"),
        &[("pages", 67), ("repeated", 17), ("handles", 72)],
        &[("negative", "negative resize length")],
    );
}

#[test]
fn smallvec_inline_snapshots_keep_occupied_slots_before_spill_and_skip_clone() {
    check_iterator_cases(
        include_str!("fixtures/smallvec_inline.gg"),
        &[("pages", 35), ("shared", 63), ("prefix", 83)],
        &[],
    );
}

#[test]
fn vector_endpoints_and_sequence_search_have_distinct_type_requirements() {
    check_iterator_cases(
        include_str!("fixtures/sequence_queries.gg"),
        &[("edges", 20), ("searches", 15), ("unbounded", 6)],
        &[],
    );
}

#[test]
fn vector_shifts_across_growth_and_shrink_keep_nested_values_and_references() {
    check_iterator_cases(
        include_str!("fixtures/vec_shift_boundary.gg"),
        &[("boundary", 65), ("references", 557)],
        &[],
    );
}

#[test]
fn ordered_vector_edits_preserve_prefix_suffix_and_existing_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/vec_ordered_edits.gg"),
        &[("pages", 65), ("nested", 2), ("handles", 73)],
        &[],
    );
}

#[test]
fn reversing_sequences_preserves_aliases_old_snapshots_and_element_identity() {
    check_iterator_cases(
        include_str!("fixtures/sequence_reverse.gg"),
        &[("vector", 9), ("compact", 2), ("queue", 5957)],
        &[],
    );
}

#[test]
fn vector_swap_keeps_snapshot_pages_independent_before_and_after_inline_migration() {
    check_iterator_cases(
        include_str!("fixtures/vec_swap_pages.gg"),
        &[("pages", 65), ("migration", 9)],
        &[],
    );
}

#[test]
fn vector_swaps_and_unordered_removal_preserve_snapshots_and_nested_options() {
    check_iterator_cases(
        include_str!("fixtures/vec_swaps.gg"),
        &[("pages", 65), ("nested", 2), ("handles", 73)],
        &[],
    );
}

#[test]
fn smallvec_resize_fills_inline_or_on_heap_without_cloning_elements() {
    check_iterator_cases(
        include_str!("fixtures/smallvec_resize.gg"),
        &[("migrate", 8), ("nested", 63), ("zero", 2)],
        &[("negative", "negative resize length")],
    );
}

#[test]
fn vec_and_smallvec_truncate_shared_contents_but_not_existing_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/vec_truncate.gg"),
        &[("pages", 44), ("small", 2), ("collapse", 23)],
        &[
            ("negative_vec", "negative truncate length"),
            ("negative_small", "negative truncate length"),
        ],
    );
}

#[test]
fn smallvec_clone_copies_active_items_in_inline_and_spilled_states() {
    check_iterator_cases(
        include_str!("fixtures/smallvec_clone.gg"),
        &[
            ("inline_copy", 1),
            ("spilled_copy", 1),
            ("zero_capacity_and_none", 1),
        ],
        &[],
    );
}

#[test]
fn smallvec_slice_appends_preserve_partial_inline_prefixes_and_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/smallvec_slices.gg"),
        &[("migrate", 2), ("zero", 2), ("handles", 22)],
        &[],
    );
}

#[test]
fn smallvec_from_fn_generates_in_order_before_and_after_inline_capacity() {
    check_iterator_cases(
        include_str!("fixtures/smallvec_from_fn.gg"),
        &[
            ("capacities", 112123),
            ("empty_and_none", 3),
            ("retained_referents", 1124),
        ],
        &[("negative", "negative from_fn length")],
    );
}

#[test]
fn vec_from_slice_respects_offsets_page_boundaries_and_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/vec_from_slice.gg"),
        &[("edges", 73), ("snapshots", 8), ("nested", 3)],
        &[],
    );
}

#[test]
fn vec_from_fn_generates_each_index_once_in_order_without_element_traits() {
    check_iterator_cases(
        include_str!("fixtures/vec_from_fn.gg"),
        &[("ordered", 10), ("empty_and_none", 1), ("independent", 9)],
        &[("negative", "negative from_fn length")],
    );
}

#[test]
fn vec_iter_caches_distinct_end_pages_without_sharing_cursor_progress() {
    check_iterator_cases(
        include_str!("fixtures/vec_iter_pages.gg"),
        &[("edges", 73), ("handles", 15)],
        &[],
    );
}

#[test]
fn vec_extend_from_slice_preserves_prior_snapshots_and_copies_elements() {
    check_iterator_cases(
        include_str!("fixtures/vec_extend_slice.gg"),
        &[("edges", 70), ("handles", 25)],
        &[],
    );
}

#[test]
fn vec_clone_visits_the_original_snapshot_once_and_detaches_nested_values() {
    check_iterator_cases(
        include_str!("fixtures/vec_clone_pages.gg"),
        &[("order", 10), ("detached", 2)],
        &[],
    );
}

#[test]
fn collection_iterators_enter_for_at_the_current_snapshot_position() {
    check_iterator_cases(
        include_str!("fixtures/collection_cursor_for.gg"),
        &[("sequence", 152), ("hashed", 72), ("ordered", 2323)],
        &[],
    );
}

#[test]
fn linked_list_ends_preserve_order_and_only_invalidate_removed_cursors() {
    check_iterator_cases(
        include_str!("fixtures/list_ends.gg"),
        &[("ends", 1234), ("nested", 7), ("during_update", 9)],
        &[("pop_view", "LinkedList 不能在 scoped view 内修改")],
    );
}

#[test]
fn linked_list_contains_tests_snapshot_values_in_order() {
    check_iterator_cases(
        include_str!("fixtures/linked_list_contains.gg"),
        &[("counted_queries", 1232), ("optional_membership", 1)],
        &[],
    );
}

#[test]
fn linked_list_defaults_do_not_require_element_defaults_or_share_lists() {
    check_iterator_cases(
        include_str!("fixtures/linked_list_default.gg"),
        &[("direct_and_generic", 1), ("separate_array_slots", 1)],
        &[],
    );
}

#[test]
fn linked_list_slice_methods_copy_values_and_keep_nodes_and_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/linked_list_slice.gg"),
        &[("copies_in_order", 1234), ("nested_and_empty", 1)],
        &[],
    );
}

#[test]
fn linked_list_from_fn_builds_nodes_in_index_order_without_element_traits() {
    check_iterator_cases(
        include_str!("fixtures/linked_list_from_fn.gg"),
        &[("ordered", 123), ("empty_and_optional", 3)],
        &[("negative", "negative from_fn length")],
    );
}

#[test]
fn reversing_linked_list_keeps_node_identity_and_old_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/linked_list_reverse.gg"),
        &[("reversed", 241123), ("edges", 98)],
        &[],
    );
}

#[test]
fn linked_list_clone_preserves_order_and_builds_independent_nodes() {
    check_iterator_cases(
        include_str!("fixtures/linked_list_clone.gg"),
        &[
            ("calls_in_order", 123),
            ("independent_contents", 1),
            ("empty_and_none", 1),
        ],
        &[],
    );
}

#[test]
fn linked_list_snapshot_keeps_values_across_edits_and_splices() {
    check_iterator_cases(
        include_str!("fixtures/list_snapshot.gg"),
        &[("moved", 1239529), ("pages", 72)],
        &[],
    );
}

#[test]
fn clear_keeps_sequence_snapshots_and_retires_old_list_cursors() {
    check_iterator_cases(
        include_str!("fixtures/clear_sequences.gg"),
        &[("queue", 1234), ("heap", 25), ("list", 1237)],
        &[("clear_view", "LinkedList 不能在 scoped view 内修改")],
    );
}

#[test]
fn binary_heap_defaults_are_independent_and_need_only_ord() {
    check_iterator_cases(
        include_str!("fixtures/heap_default.gg"),
        &[
            ("separate_empty_heaps", 1),
            ("generic_empty_heap_needs_only_ord", 1),
            ("nested_heaps_keep_reverse_order_and_independence", 1),
        ],
        &[],
    );
}

#[test]
fn binary_heap_clone_copies_each_element_and_restores_independent_order() {
    check_iterator_cases(
        include_str!("fixtures/heap_clone.gg"),
        &[
            ("empty_and_singleton", 1),
            ("independent_heaps_keep_every_duplicate", 1),
            ("copies_each_item_once_and_rebuilds_order", 1),
        ],
        &[],
    );
}

#[test]
fn binary_heap_replaces_the_top_with_one_sift_and_preserves_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/heap_replace_top.gg"),
        &[
            ("small_heaps", 1),
            ("aliases_and_snapshots", 1),
            ("efficient_path", 1),
        ],
        &[],
    );
}

#[test]
fn binary_heap_push_pop_keeps_length_and_returns_the_larger_value() {
    check_iterator_cases(
        include_str!("fixtures/heap_push_pop.gg"),
        &[
            ("edge_cases", 1),
            ("matches_separate_operations", 1),
            ("preserves_distinct_tied_values", 1),
            ("fused_needs_one_comparison", 1),
            ("reference_needs_more_comparisons", 1),
        ],
        &[],
    );
}

#[test]
fn binary_heap_extends_both_small_and_large_batches_without_changing_snapshots() {
    // 逐个弹出 35 个带引用的记录，纯内存测试需为历次持久页保留空间。
    check_iterator_cases_with_capacity(
        include_str!("fixtures/heap_extension.gg"),
        &[("mixed", 16), ("empty", 75), ("comparisons", 35)],
        &[],
        256 * 1024,
    );
}

#[test]
fn binary_heap_from_slice_heapifies_once_and_preserves_every_value() {
    check_iterator_cases(
        include_str!("fixtures/heap_from_slice.gg"),
        &[("values", 41), ("empty", 1), ("comparisons", 17)],
        &[],
    );
}

#[test]
fn deque_index_edits_keep_order_aliases_and_prior_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/deque_edits.gg"),
        &[("mixed", 7541), ("endpoints", 56), ("optional", 2)],
        &[],
    );
}

#[test]
fn deque_clone_preserves_logical_order_and_has_independent_state() {
    check_iterator_cases(
        include_str!("fixtures/deque_clone.gg"),
        &[
            ("independent_queue", 1),
            ("clones_each_item_in_queue_order", 1),
            ("preserves_empty_and_inner_none", 1),
        ],
        &[],
    );
}

#[test]
fn deque_swap_and_swap_remove_choose_the_requested_end() {
    check_iterator_cases(
        include_str!("fixtures/deque_swaps.gg"),
        &[("exchange", 3412), ("fill", 152), ("nested", 1)],
        &[],
    );
}

#[test]
fn deque_resize_preserves_the_logical_front_and_old_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/deque_resize.gg"),
        &[("mixed", 32), ("nested", 9), ("arguments", 3)],
        &[
            ("negative_resize", "negative resize length"),
            ("negative_truncate", "negative truncate length"),
        ],
    );
}

#[test]
fn deque_from_fn_visits_each_queue_index_once_without_element_traits() {
    check_iterator_cases(
        include_str!("fixtures/deque_from_fn.gg"),
        &[("order_and_ends", 1234), ("empty_and_none", 2)],
        &[("negative", "negative from_fn length")],
    );
}

#[test]
fn deque_slice_appends_preserve_both_ends_and_existing_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/deque_slices.gg"),
        &[("mixed", 98), ("nested", 2), ("handles", 24)],
        &[],
    );
}

#[test]
fn deque_snapshot_shares_the_remaining_range_across_both_ends() {
    check_iterator_cases(
        include_str!("fixtures/deque_ends.gg"),
        &[("mixed", 3), ("edges", 1234), ("split_sides", 17)],
        &[],
    );
}

#[test]
fn vec_iter_for_preserves_order_cursor_and_snapshot_on_x64() {
    check_vec_iter_for_preserves_order_cursor_and_snapshot(TargetName::X86_64Linux);
}

#[test]
fn vec_iter_for_preserves_order_cursor_and_snapshot_on_a64() {
    check_vec_iter_for_preserves_order_cursor_and_snapshot(TargetName::Aarch64Macos);
}

fn check_vec_iter_for_preserves_order_cursor_and_snapshot(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/vec_iter_for.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    for (entry, expected) in [
        ("direct_iter", 123),
        ("saved_iter", 123),
        ("partial_snapshot", 232),
        ("empty_iter", 0),
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [expected],
            "{target}: {entry}"
        );
    }
}

#[test]
fn vec_builtin_index_requires_standard_identity_and_keeps_helpers_private() {
    for (source, code, message) in [
        (
            include_str!("fixtures/vec_index_private.gg"),
            crate::DiagnosticCode::InvalidType,
            "不能访问私有固有方法",
        ),
        (
            include_str!("fixtures/vec_index_identity.gg"),
            crate::DiagnosticCode::ReservedName,
            "声明名 `Vec` 是保留的预导入名称",
        ),
    ] {
        let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success());
        assert!(
            compiled
                .diagnostics()
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code() == code
                    && diagnostic.message().contains(message)),
            "{:?}",
            compiled.diagnostics().items()
        );
    }
}

#[test]
fn vec_builtin_index_reads_writes_and_checks_bounds() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/vec_index.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    assert_eq!(
        harness.invoke("main.gg", "vec_index_case", &[], &mut memory),
        [1]
    );
    for entry in ["vec_index_read", "vec_index_write"] {
        for index in [-1_i64, 1] {
            harness.reset_for_next_call(&mut memory);
            let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                harness.invoke("main.gg", entry, &[index as u64], &mut memory);
            }))
            .expect_err("负数与越界的 Vec 下标必须 panic");
            let message = error.downcast_ref::<String>().expect("解释器 panic 消息");
            assert!(message.contains("Vec 下标越界"), "{entry}: {message}");
        }
    }
}

#[test]
fn nominal_const_trait_impls_match_and_reject_crossing_patterns() {
    for (accepted, source) in [
        (
            true,
            "trait Value { type Item\n fn value(self) Self::Item }\nstruct Block[T, comptime N: int] { data: [T; N] }\nimpl[T, comptime N: int] Value for Block[T, N] { type Item = [T; N]\n fn value(self) [T; N] = self.data }\nfn main() { let b = Block[int, 2] { data: [3, 4] }\n let values: [int; 2] = b.value()\n _ = values }",
        ),
        (
            false,
            "trait Marker {}\nstruct Pair[comptime A: int, comptime B: int] {}\nimpl[comptime N: int] Marker for Pair[N, 2] {}\nimpl[comptime M: int] Marker for Pair[1, M] {}\nfn main() {}",
        ),
        (
            true,
            "trait Marker {}\nstruct Pair[comptime A: int, comptime B: int] {}\nimpl[comptime N: int] Marker for Pair[N, N] {}\nimpl Marker for Pair[1, 2] {}\nfn main() {}",
        ),
    ] {
        let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert_eq!(
            compiled.is_success(),
            accepted,
            "{:?}",
            compiled.diagnostics().items()
        );
    }
}

#[test]
fn bitset_relations_compare_live_words_without_counting_removed_high_keys() {
    check_iterator_cases(
        include_str!("fixtures/bitset_relations.gg"),
        &[("relations", 5)],
        &[],
    );
}

#[test]
fn bitset_mixed_offsets_and_copied_cursors_survive_zero_words() {
    check_iterator_cases(
        include_str!("fixtures/bitset_offsets.gg"),
        &[("offsets", 8)],
        &[],
    );
}

#[test]
fn snapshot_cursor_indices_follow_the_unread_range_from_both_ends() {
    check_iterator_cases(
        include_str!("fixtures/cursor_read.gg"),
        &[("vector", 13), ("queue", 0), ("optional", 1)],
        &[],
    );
}

#[test]
fn partition_points_follow_snapshot_order_without_consuming_unread_values() {
    check_iterator_cases(
        include_str!("fixtures/partition_points.gg"),
        &[("vector", 3), ("queue", 7), ("optional", 2)],
        &[],
    );
}

#[test]
fn binary_search_reports_first_match_or_insertion_without_consuming_snapshots() {
    check_iterator_cases(
        include_str!("fixtures/binary_search_by.gg"),
        &[("page", 5), ("reversed", 2), ("keys", 3)],
        &[],
    );
}

#[test]
fn bitset_snapshot_keeps_order_across_missing_words_and_high_bits() {
    check_iterator_cases(
        include_str!("fixtures/bitset_scan.gg"),
        &[("sparse", 7), ("shortened", 8), ("filled_words", 7)],
        &[],
    );
}

#[test]
fn sequence_collections_share_identity_and_preserve_snapshots() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/sequence_collections.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in [
        "deque_case",
        "heap_case",
        "bitset_case",
        "smallvec_case",
        "list_case",
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{entry}"
        );
    }
    // 公开 cursor 必须继续报告 stale，但不能因此让已经删除的 payload 留在 GC 可达图中。
    // ListCursor 的三字段为 owner、node、generation，Node 的首字段为可清空 payload 引用。
    // Option 的活动变体编号为 Some=0、None=1，与 HIR 和 GC trace descriptor 一致。
    for removed in [false, true] {
        harness.reset_for_next_call(&mut memory);
        let cursor = harness.invoke(
            "main.gg",
            "list_payload_cursor",
            &[u64::from(removed)],
            &mut memory,
        );
        let [_, node, _] = cursor.as_slice() else {
            panic!("ListCursor 布局")
        };
        assert_eq!(
            word(&memory, *node),
            u64::from(removed),
            "删除必须清空 payload 的活动变体"
        );
        if !removed {
            let payload = word(&memory, *node + 8);
            assert_eq!(word(&memory, word(&memory, payload)), 7345);
        }
    }
    harness.reset_for_next_call(&mut memory);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "list_view_write", &[], &mut memory);
    }));
    let panic = result.unwrap_err();
    let message = panic.downcast_ref::<String>().expect("解释器 panic 消息");
    assert!(
        message.contains("LinkedList 不能在 scoped view 内修改"),
        "{message}"
    );
}
