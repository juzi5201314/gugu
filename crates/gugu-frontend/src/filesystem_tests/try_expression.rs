use super::{CompileRequest, Compiler, TargetName, harness::Harness};

#[test]
fn alternate_containers_keep_success_or_recover_with_a_new_error_type() {
    let actual = super::printing::output(include_str!("fixtures/option_result_or.gg"), &[]);
    assert_eq!(actual, [(1, b"3:3\n".to_vec())]);
}

#[test]
fn defaults_construct_only_the_missing_success_payload() {
    let actual = super::printing::output(include_str!("fixtures/option_result_default.gg"), &[]);
    assert_eq!(actual, [(1, b"1:2:3:4:5:5\n".to_vec())]);
}

#[test]
fn fallback_arguments_are_eager_but_recovery_functions_run_only_when_needed() {
    let actual = super::printing::output(include_str!("fixtures/fallback_values.gg"), &[]);
    assert_eq!(actual, [(1, b"2:2:8\n".to_vec())]);
}

#[test]
fn map_preserves_nesting_and_and_then_propagates_the_next_container() {
    let actual = super::printing::output(include_str!("fixtures/map_success.gg"), &[]);
    assert_eq!(actual, [(1, b"3:3:1\n".to_vec())]);
}

#[test]
fn explicit_error_conversion_keeps_successes_and_only_calls_needed_callbacks() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/explicit_error.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    for (entry, expected) in [("convert", 80), ("callbacks", 111), ("nested", 5)] {
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [expected],
            "{entry}"
        );
    }
}

#[test]
fn mapping_defaults_preserve_eager_order_and_call_only_the_selected_branch() {
    let actual = super::printing::output(include_str!("fixtures/option_result_map_or.gg"), &[]);
    assert_eq!(actual, [(1, b"12121:34343:true\n".to_vec())]);
}

#[test]
fn map_or_default_constructs_only_the_needed_output_and_keeps_nested_absence() {
    let actual = super::printing::output(
        include_str!("fixtures/option_result_map_or_default.gg"),
        &[],
    );
    assert_eq!(
        actual,
        [
            (1, b"5|91|9|92|2|2\n".to_vec()),
            (1, b"8|8|true|true\n".to_vec()),
        ]
    );
}

#[test]
fn map_or_default_requires_default_on_the_output() {
    for declaration in [
        "let input = Some(1)",
        "let input: Result[int, int] = Err(2)",
    ] {
        let source = format!(
            "struct Missing {{}}\nfn main() {{\n    {declaration}\n    _ = input.map_or_default(fn(_: int) Missing = Missing {{}})\n}}\n"
        );
        let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success(), "{declaration}");
        let errors = compiled.diagnostics().items();
        assert!(
            errors.iter().any(|error| {
                error.code() == crate::DiagnosticCode::InvalidType
                    && error.message().contains("Missing 不满足 trait Default")
            }),
            "{declaration}: {errors:?}"
        );
    }
}

#[test]
fn inspecting_variants_visits_only_the_selected_payload_and_returns_the_original() {
    let actual = super::printing::output(include_str!("fixtures/variant_inspect.gg"), &[]);
    assert_eq!(actual, [(1, b"273:4:3\n".to_vec())]);
}

#[test]
fn option_none_or_only_inspects_present_payloads_once() {
    let actual = super::printing::output(include_str!("fixtures/option_none_or.gg"), &[]);
    let text: Vec<_> = actual.into_iter().flat_map(|(_, bytes)| bytes).collect();
    assert_eq!(text, include_bytes!("fixtures/option_none_or.stdout"));
}

#[test]
fn variant_conditions_only_test_matching_payloads_and_filter_retains_original_values() {
    let actual = super::printing::output(include_str!("fixtures/variant_conditions.gg"), &[]);
    assert_eq!(actual, [(1, b"4:11:1\n".to_vec())]);
}

#[test]
fn result_projections_preserve_unit_nested_absence_and_generic_payloads() {
    let actual = super::printing::output(include_str!("fixtures/result_projections.gg"), &[]);
    assert_eq!(actual, [(1, b"42:true:23:1\n".to_vec())]);
}

#[test]
fn option_zip_and_unzip_preserve_nested_values_and_eager_evaluation() {
    let actual = super::printing::output(include_str!("fixtures/option_zip.gg"), &[]);
    assert_eq!(actual, [(1, b"2:42:3\n".to_vec())]);
}

fn check_option_slot_method(call: &str) {
    let source = format!("fn main() {{ let slot = Some(1); _ = slot.{call} }}");
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{call}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn option_slot_take_method() {
    check_option_slot_method("take()");
}

#[test]
fn option_slot_replace_method() {
    check_option_slot_method("replace(2)");
}

fn check_option_slots(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/option_slot.gg"),
        target,
    ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in [
        "scalar_slots",
        "nested_slots",
        "payload_slots",
        "eager_replace",
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn option_slot_x64() {
    check_option_slots(TargetName::X86_64Linux);
}

#[test]
fn option_slot_a64() {
    check_option_slots(TargetName::Aarch64Linux);
}

fn compile_iterator_probe(source: &str) -> super::Compilation {
    Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ))
}

#[test]
fn option_iter_returns_existing_once_cursor() {
    let compiled = compile_iterator_probe(
        "use std.iter.{Once}\nfn main() { let source = Some(1); let cursor: Once[int] = source.iter(); _ = cursor }",
    );
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn option_into_iter_supports_direct_for() {
    let compiled = compile_iterator_probe(
        "fn main() { let source = Some(1); for value in source { _ = value } }",
    );
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn option_iter_keeps_the_value_distinct_from_its_cursor() {
    let compiled = compile_iterator_probe(
        "fn require[T: Iter](value: &T) {}\nfn main() { let source = Some(1); require(&source) }",
    );
    assert!(!compiled.is_success());
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidType
                && diagnostic.message().contains("Option[int]")
                && diagnostic.message().contains("trait Iter")
        }),
        "{:?}",
        compiled.diagnostics().items()
    );
}

fn check_value_iterators(source: &str, target: TargetName) {
    let compiled =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", source, target));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| { diagnostic.severity() != crate::Severity::Warning }),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in ["scalar_iter", "nested_iter", "payload_iter", "adapter_iter"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn option_iter_x64() {
    check_value_iterators(
        include_str!("../../../../ci/e2e/fixtures/option_iter.gg"),
        TargetName::X86_64Linux,
    );
}

#[test]
fn option_iter_a64() {
    check_value_iterators(
        include_str!("../../../../ci/e2e/fixtures/option_iter.gg"),
        TargetName::Aarch64Linux,
    );
}

#[test]
fn result_iter_returns_existing_once_cursor() {
    let compiled = compile_iterator_probe(
        "use std.iter.{Once}\nfn main() { let source: Result[int, string] = Ok(1); let cursor: Once[int] = source.iter(); _ = cursor }",
    );
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn result_into_iter_supports_direct_for() {
    let compiled = compile_iterator_probe(
        "fn main() { let source: Result[int, string] = Ok(1); for value in source { _ = value } }",
    );
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn result_iter_keeps_the_value_distinct_from_its_cursor() {
    let compiled = compile_iterator_probe(
        "fn require[T: Iter](value: &T) {}\nfn main() { let source: Result[int, string] = Ok(1); require(&source) }",
    );
    assert!(!compiled.is_success());
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidType
                && diagnostic.message().contains("Result[int, string]")
                && diagnostic.message().contains("trait Iter")
        }),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn result_iter_x64() {
    check_value_iterators(
        include_str!("../../../../ci/e2e/fixtures/result_iter.gg"),
        TargetName::X86_64Linux,
    );
}

#[test]
fn result_iter_a64() {
    check_value_iterators(
        include_str!("../../../../ci/e2e/fixtures/result_iter.gg"),
        TargetName::Aarch64Linux,
    );
}

#[test]
fn transpose_preserves_missing_success_and_error_in_both_directions() {
    let actual = super::printing::output(include_str!("fixtures/option_result_transpose.gg"), &[]);
    assert_eq!(actual, [(1, b"3:6:7:42:true\n".to_vec())]);
}

#[test]
fn flatten_merges_one_layer_and_propagates_the_original_error() {
    let actual = super::printing::output(include_str!("fixtures/option_result_flatten.gg"), &[]);
    assert_eq!(
        actual,
        [(1, b"9:Ok(42):Err(\"inner\"):Err(\"outer\"):true\n".to_vec())]
    );
}

#[test]
fn variant_predicates_only_inspect_the_outer_tag_and_keep_payloads_accessible() {
    let output: Vec<_> =
        super::printing::output(include_str!("fixtures/variant_predicates.gg"), &[])
            .into_iter()
            .flat_map(|(_, bytes)| bytes)
            .collect();
    assert_eq!(output, "茶:空:2\n".as_bytes());
}

#[test]
fn try_expressions_wrap_success_and_preserve_failure_exits() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/try_expression.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    for (entry, arguments, expected) in [
        ("result_case", &[0][..], 8),
        ("result_case", &[1][..], 3),
        ("option_case", &[0][..], 8),
        ("option_case", &[1][..], 0),
        ("unit_and_plain_success", &[][..], 11),
        ("nested_exit", &[0][..], 8),
        ("nested_exit", &[1][..], 42),
        ("cleanup", &[0][..], 82),
        ("cleanup", &[1][..], 31),
        ("user_try", &[0][..], 8),
        ("user_try", &[1][..], 3),
        ("return_through_try", &[0][..], 2),
        ("return_through_try", &[1][..], 9),
        ("never_try", &[][..], 9),
    ] {
        assert_eq!(
            harness.invoke("main.gg", entry, arguments, &mut memory),
            [expected],
            "{entry}({arguments:?})"
        );
    }
}
