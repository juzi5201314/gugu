use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing};

mod projected_concat;

fn check_order(source: &str, expected: &[u8]) {
    let output: Vec<_> = printing::output(source, &[])
        .into_iter()
        .flat_map(|(_, bytes)| bytes)
        .collect();
    assert_eq!(output, expected);
}

#[test]
fn or_patterns_bind_the_selected_fields_before_guards_and_chains() {
    check_order(
        include_str!("fixtures/or_pattern_bindings.gg"),
        b"7:7:7:7:0\n17:78:76:7\n",
    );
}

#[test]
fn parameter_patterns_keep_argument_positions_and_bind_on_entry() {
    check_order(
        include_str!("fixtures/parameter_patterns.gg"),
        b"2:2:26:4\n16:11:tea\n",
    );
}

#[test]
fn closure_allocation_sites_survive_cleanup_branch_merges() {
    check_order(
        include_str!("fixtures/closure_cleanup_branches.gg"),
        b"9\n42\n9\n42\n",
    );
}

#[test]
fn blocks_save_tail_values_before_deferred_writes_and_later_projections() {
    check_order(
        include_str!("fixtures/block_tail_defer.gg"),
        "4:7:8:3:3:2213\n8:5\n茶:🍊\n4:38:9\n34:3:95\n".as_bytes(),
    );
}

#[test]
fn operands_and_call_targets_capture_values_before_later_arguments() {
    check_order(
        include_str!("fixtures/operand_order.gg"),
        b"4:99\nfalse:99\n10:99\n10:99\n82:99\n10:99\n10:99\n181:99\n101:99\n15:90\n102:99\n4:30\nold!:new\nfalse:8\n7\n",
    );
}

#[test]
fn named_fields_keep_source_evaluation_order_and_declaration_slots() {
    check_order(
        include_str!("fixtures/reordered_fields.gg"),
        b"2:3:1:3\n99:7:10:99\none:two:three\n17:23\ntea:9:true\n",
    );
}

#[test]
fn inferred_local_integer_widths_agree_in_shapes_and_all_evaluation_phases() {
    check_order(
        include_str!("fixtures/constant_inferred_locals.gg"),
        b"7:7:7:1:1:1:1:1:1\n",
    );
}

#[test]
fn constant_branch_widths_agree_across_early_late_and_runtime_evaluation() {
    check_order(
        include_str!("fixtures/constant_branch_width.gg"),
        b"63:63:63\n",
    );
}

#[test]
fn constant_f32_rounds_each_step_in_shapes_and_value_initializers() {
    check_order(
        include_str!("fixtures/constant_float_rounding.gg"),
        b"31:31:31:1:1\n",
    );
}

#[test]
fn inferred_constants_use_instantiated_calls_and_block_constraints() {
    check_order(
        include_str!("fixtures/constant_inferred_calls.gg"),
        b"3:3:255:9:true\n170141183460469231731687303715884105727:0:2361183241434822606848:3\n",
    );
}

#[test]
fn inferred_constant_groups_preserve_binary32_and_default_to_binary64() {
    check_order(
        include_str!("fixtures/constant_inferred_floats.gg"),
        b"true:0:0:0:0:true\n1:2:1\n",
    );
}

#[test]
fn inferred_constant_groups_are_available_to_following_declarations() {
    check_order(
        include_str!("fixtures/constant_inferred_groups.gg"),
        b"170141183460469231731687303715884105727:1180591620717411303424:true\n3:8:5\n",
    );
}

#[test]
fn constant_local_records_keep_field_values_and_infer_lengths() {
    check_order(
        include_str!("fixtures/constant_field_paths.gg"),
        "24:12:43:17:4:15:61:茶\n".as_bytes(),
    );
}

#[test]
fn constant_assignments_capture_the_same_place_and_old_value_as_runtime() {
    check_order(
        include_str!("fixtures/constant_assignment_order.gg"),
        b"30:30:30\n129:129:57:57\n5:5:old!:old!\n7:7:4\n9:9\n",
    );
}

#[test]
fn late_assignments_evaluate_each_projection_once_before_rhs_mutations() {
    check_order(
        include_str!("fixtures/late_assignment_order.gg"),
        b"1230807:1230807:81:81\n5:5:30:30\n7:7:31:31\n",
    );
}

#[test]
fn constant_array_reads_keep_the_slot_while_evaluating_indices() {
    check_order(
        include_str!("fixtures/constant_index_reads.gg"),
        b"7129:7129:7129\n29:29:29:7:7\n",
    );
}

#[test]
fn constant_array_loops_copy_live_elements_and_capture_projections_once() {
    check_order(
        include_str!("fixtures/constant_array_iteration.gg"),
        b"119:119:119:3:42\n160:160:160\n3437:3437:3437\n",
    );
}

#[test]
fn grouped_ranges_keep_operand_order_counts_and_array_initialization() {
    check_order(
        include_str!("fixtures/constant_grouped_for.gg"),
        b"1205:1205:1205:3:6:6\n",
    );
}

#[test]
fn late_loops_keep_break_values_and_propagate_returns() {
    check_order(
        include_str!("fixtures/late_loop_values.gg"),
        b"35:35:35\n15:15:16:16\n42:42:12:12\n",
    );
}

#[test]
fn late_expression_exits_skip_siblings_and_reach_only_their_target() {
    check_order(
        include_str!("fixtures/late_expression_exits.gg"),
        b"77:77:66:66\n55:55:5:5\n79:79:31:31:42:42\n28:28\n",
    );
}

#[test]
fn projected_local_assignments_match_late_values_and_runtime() {
    check_order(
        include_str!("fixtures/constant_place_projections.gg"),
        b"4:4:1\n1230679:1230679:1230679\n911:911:466:466\n94:94:77:77\n",
    );
}

#[test]
fn direct_constant_comparisons_match_runtime_for_nested_and_unordered_values() {
    check_order(
        include_str!("fixtures/constant_comparison_values.gg"),
        b"4:4:4\n5:5:5\n2:2\n3:3:3\n",
    );
}

#[test]
fn constant_division_keeps_unsigned_bits_and_signed_minima() {
    check_order(
        include_str!("fixtures/constant_division.gg"),
        b"15:15:15:15\n",
    );
}

#[test]
fn shifts_agree_across_constant_evaluation_specialization_and_runtime() {
    check_order(
        include_str!("fixtures/constant_shift.gg"),
        b"15:15:15:7:7:7\n",
    );
}

#[test]
fn fixed_array_patterns_agree_in_early_late_and_runtime_evaluation() {
    check_order(
        include_str!("fixtures/constant_array_patterns.gg"),
        b"44:44:44:9:43:2:2\n",
    );
}

#[test]
fn constant_let_else_executes_the_initializer_once_and_restores_shadowed_names() {
    check_order(
        include_str!("fixtures/constant_let_else.gg"),
        b"16:16:41:41:41\n1:1:9:9:8\n",
    );
}

#[test]
fn nested_bindings_leave_outer_short_circuit_conditions_independent() {
    check_order(
        include_str!("fixtures/nested_conditions.gg"),
        b"0\nnested\n2:7:7:7:0\n3\n",
    );
}

#[test]
fn constant_let_chains_match_runtime_and_keep_iteration_scope() {
    check_order(
        include_str!("fixtures/constant_condition_chain.gg"),
        b"78:78:41:41\n78:4\n4:4:170141183460469231731687303715884105727:3\n",
    );
}

#[test]
fn guarded_matches_preserve_binding_scope_and_effect_order_in_every_phase() {
    check_order(
        include_str!("fixtures/constant_match_guards.gg"),
        b"111014:111014:111014\n11100:111003:4:4\n",
    );
}

#[test]
fn constant_match_uses_half_open_ranges_and_typed_literal_values() {
    check_order(
        include_str!("fixtures/constant_match_ranges.gg"),
        b"127:127:127\n",
    );
}

#[test]
fn constant_full_width_literals_and_arithmetic_match_runtime() {
    check_order(
        include_str!("fixtures/constant_full_width.gg"),
        b"127:127:127\n",
    );
}

#[test]
fn vec_field_assignments_commit_only_the_selected_projection() {
    check_order(
        include_str!("fixtures/vec_element_assignment.gg"),
        b"123687:97:88\n",
    );
}

#[test]
fn assignment_preserves_place_and_old_value_across_rhs_mutations() {
    check_order(
        include_str!("fixtures/assignment_places.gg"),
        b"4\n23:30:1\n3:30:1\n24:15:15\n33:60:60\n19:18:18\n10:8:1\n14:12\n55:12\n12:4\n",
    );
}

#[test]
fn ordered_extrema_preserve_ties_and_compare_only_once() {
    check_order(
        include_str!("fixtures/ordered_extrema.gg"),
        "1:2:1\n2:1:3\n3:1:4\napple:茶\n-7:4\n".as_bytes(),
    );
}

#[test]
fn keyed_extrema_extract_left_then_right_and_compare_keys_once() {
    check_order(
        include_str!("fixtures/keyed_extrema.gg"),
        b"1:21:1\n2:12:2\n1:13:3\n3:13:4\n2:13:4\n",
    );
}

#[test]
fn keyed_extrema_pair_compares_once_and_keeps_tied_input_order() {
    check_order(
        include_str!("fixtures/keyed_extrema_pair.gg"),
        b"1/2:21:1\n1/2:12:1\n3/1:31:1\n2/1\n1/2:2121:2\n",
    );
}

#[test]
fn reverse_order_swaps_comparison_inputs_and_preserves_equality() {
    check_order(
        include_str!("fixtures/reverse_order.gg"),
        b"true:true:true:3\ntrue:false:5:6\n29:0:1\n-17:1:1\n1\n",
    );
}

#[test]
fn comparison_operands_share_literal_constraints_before_dispatch() {
    check_order(
        include_str!("fixtures/comparison_literals.gg"),
        b"true:true\ntrue:false\ntrue:true\ntrue:false:9\n",
    );
}

#[test]
fn builtin_operator_methods_preserve_places_and_runtime_checks() {
    check_operators(
        include_str!("fixtures/operator_methods.gg"),
        b"19:18\n11\n7:3:12\n20:21\n0.75\ngugu\n4\n",
    );
}

#[test]
fn compound_assignments_check_evaluated_rhs_after_indexing() {
    let compiled = check_operators(
        include_str!("fixtures/compound_checks.gg"),
        b"4\n1\n272\n1\n4\n1\n272\n1\n4\n",
    );
    // 下标越界必须先于带有不同 panic 消息的右操作数。
    assert_runtime_check(&compiled, 8, 1);
    assert_runtime_check(&compiled, 9, 0);
}

fn check_operators(source: &str, expected_output: &[u8]) -> crate::Compilation {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let output: Vec<_> = printing::invoke_compiled(&compiled, "main", &[], 262144)
        .into_iter()
        .flat_map(|(_, bytes)| bytes)
        .collect();
    assert_eq!(output, expected_output);

    for kind in 0..8 {
        let expected = [4, 1, 272, 1][kind % 4];
        let mut harness = Harness::new(&compiled);
        let mut memory = vec![0; 8192];
        assert_eq!(
            harness.invoke("main.gg", "checked", &[17, 4, kind as u64], &mut memory),
            [expected]
        );
        let invalid = if kind % 4 < 2 { 0 } else { u64::MAX };
        assert_runtime_check(&compiled, kind as u64, invalid);
    }
    compiled
}

fn assert_runtime_check(compiled: &crate::Compilation, kind: u64, amount: u64) {
    let mut harness = Harness::new(compiled);
    let mut memory = vec![0; 65536];
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "checked", &[17, amount, kind], &mut memory)
    }))
    .expect_err("除零、负移位或越界必须走语言 panic");
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(
        message.contains("Runtime(Panic): runtime check failed"),
        "{kind}: {message}"
    );
}
