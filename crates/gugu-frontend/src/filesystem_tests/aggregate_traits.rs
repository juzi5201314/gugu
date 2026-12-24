use super::{CompileRequest, Compiler, TargetName, printing};

#[test]
fn aggregate_traits_preserve_element_implementations() {
    let actual = printing::output(include_str!("fixtures/aggregate_traits.gg"), &[]);
    let text: Vec<_> = actual.into_iter().flat_map(|(_, bytes)| bytes).collect();
    assert_eq!(text, include_bytes!("fixtures/aggregate_traits.stdout"));
}

#[test]
fn reverse_clone_delegates_to_the_payload_once_without_ordering_bounds() {
    let actual = printing::output(include_str!("fixtures/reverse_clone.gg"), &[]);
    let text: Vec<_> = actual.into_iter().flat_map(|(_, bytes)| bytes).collect();
    assert_eq!(text, include_bytes!("fixtures/reverse_clone.stdout"));
}

#[test]
fn reverse_clone_requires_the_payload_to_implement_clone() {
    let source = "use std.cmp.{Reverse}\nstruct Missing {}\nfn main() {\n    let wrapped = Reverse[Missing]::new(Missing {})\n    _ = wrapped.clone()\n}\n";
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    let errors = compiled.diagnostics().items();
    assert!(
        errors
            .iter()
            .any(|error| error.message().contains("Missing 不满足 trait Clone")),
        "{errors:?}"
    );
}

#[test]
fn reverse_default_delegates_once_without_ordering_or_clone_bounds() {
    let actual = printing::output(include_str!("fixtures/reverse_default.gg"), &[]);
    assert_eq!(
        actual,
        [
            (1, b"1|2|3|4|5|6|6\n".to_vec()),
            (1, b"0|true|true\n".to_vec()),
        ]
    );
}

#[test]
fn reverse_default_requires_the_payload_to_implement_default() {
    let source = "use std.cmp.{Reverse}\nstruct Missing {}\nfn main() {\n    let wrapped: Reverse[Missing] = Default::default()\n    _ = wrapped\n}\n";
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    let errors = compiled.diagnostics().items();
    assert!(
        errors.iter().any(|error| {
            error.code() == crate::DiagnosticCode::InvalidType
                && error.message().contains("Missing 不满足 trait Default")
        }),
        "{errors:?}"
    );
}

#[test]
fn reverse_debug_formats_the_original_payload_once() {
    let actual = printing::output(include_str!("fixtures/reverse_debug.gg"), &[]);
    let text: Vec<_> = actual.into_iter().flat_map(|(_, bytes)| bytes).collect();
    assert_eq!(
        text,
        b"Reverse { value: Tracked { label: \"paper\" } }\n\
1\n\
Reverse { value: Reverse { value: Tracked { label: \"paper\" } } }\n\
2\n\
Reverse {\n    value: 3,\n}\n"
    );
}

#[test]
fn reverse_debug_requires_the_payload_to_implement_debug() {
    let source = "use std.cmp.{Reverse}\nstruct Missing {}\nfn main() {\n    let wrapped = Reverse[Missing]::new(Missing {})\n    let out = Formatter::new()\n    wrapped.debug(&out)\n}\n";
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    let errors = compiled.diagnostics().items();
    assert!(
        errors.iter().any(|error| {
            error.code() == crate::DiagnosticCode::InvalidType
                && error.message().contains("Missing")
                && error.message().contains("Debug")
        }),
        "{errors:?}"
    );
}

fn reverse_trait_probe(declaration: &str, interface: &str) -> super::Compilation {
    let source = format!(
        "use std.cmp.{{Reverse}}\n{declaration}\nfn require[T: {interface}](value: &T) {{}}\n\
         fn main() {{ let value = Reverse[Payload]::new(Payload {{ number: 3 }}); require(&value) }}"
    );
    Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ))
}

fn reverse_accepts(declaration: &str, interface: &str) {
    let compiled = reverse_trait_probe(declaration, interface);
    assert!(
        compiled.is_success(),
        "{interface}: {:?}",
        compiled.diagnostics().items()
    );
}

fn reverse_rejects(declaration: &str, interface: &str) {
    let compiled = reverse_trait_probe(declaration, interface);
    assert!(!compiled.is_success(), "{interface}");
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidType
                && diagnostic.message().contains("Payload")
                && diagnostic.message().contains(interface)
        }),
        "{interface}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn reverse_hash_without_unrelated_traits() {
    reverse_accepts("#[derive(Hash)]\nstruct Payload { number: int }", "Hash");
}

#[test]
fn reverse_stable_hash_without_ordering() {
    reverse_accepts(
        "#[derive(Eq, Hash, StableHash)]\nstruct Payload { number: int }",
        "StableHash",
    );
}

#[test]
fn reverse_stable_ord_without_hashing() {
    reverse_accepts(
        "#[derive(Ord, StableOrd)]\nstruct Payload { number: int }",
        "StableOrd",
    );
}

#[test]
fn reverse_hash_requires_payload_hash() {
    reverse_rejects("struct Payload { number: int }", "Hash");
}

#[test]
fn reverse_stable_hash_requires_payload_marker() {
    reverse_rejects(
        "#[derive(Eq, Hash, Ord)]\nstruct Payload { number: int }",
        "StableHash",
    );
}

#[test]
fn reverse_stable_ord_requires_payload_marker() {
    reverse_rejects(
        "#[derive(Eq, Hash, Ord)]\nstruct Payload { number: int }",
        "StableOrd",
    );
}

fn check_reverse_keys(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/reverse_keys.gg"),
        target,
    ));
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
    let mut harness = super::harness::Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in ["hash_delegation", "ordered_keys", "hashed_keys"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn reverse_keys_x64() {
    check_reverse_keys(TargetName::X86_64Linux);
}

#[test]
fn reverse_keys_a64() {
    check_reverse_keys(TargetName::Aarch64Linux);
}

#[test]
fn inferred_method_bounds_discard_only_impossible_receiver_heads() {
    let actual = printing::output(include_str!("fixtures/method_bound_heads.gg"), &[]);
    assert_eq!(actual, [(1, b"42:41:43:20\n".to_vec())]);
}

#[test]
fn nested_projections_use_the_final_numeric_receiver_at_each_step() {
    let actual = printing::output(include_str!("fixtures/nested_projection_receivers.gg"), &[]);
    assert_eq!(actual, [(1, b"2912:717:7\n".to_vec())]);
}

#[test]
fn projection_receivers_inside_records_arrays_and_tuples_use_selected_types() {
    let actual = printing::output(
        include_str!("fixtures/compound_projection_receivers.gg"),
        &[],
    );
    assert_eq!(actual, [(1, b"127:17:13:5:29\n".to_vec())]);
}

#[test]
fn associated_type_heads_resolve_generic_bounds_aliases_and_prelude_types() {
    let actual = printing::output(include_str!("fixtures/associated_type_heads.gg"), &[]);
    assert_eq!(
        actual,
        ["7|11|0\n", "0|None|None\n", "17|ok\n", "[0, 0]|[0, 0, 0]\n"]
            .into_iter()
            .map(|text| (1, text.as_bytes().to_vec()))
            .collect::<Vec<_>>()
    );
}

#[test]
fn default_values_call_each_element_and_leave_empty_arrays_untouched() {
    let actual = printing::output(include_str!("fixtures/default_values.gg"), &[]);
    assert_eq!(
        actual,
        [
            "()|false|true|true\n",
            "00000\n",
            "00000\n",
            "true|true\n",
            "0|0\n",
            "1|2|3|3\n",
            "[[None, None], [None, None]]\n",
            "0|true|4\n",
        ]
        .into_iter()
        .map(|text| (1, text.as_bytes().to_vec()))
        .collect::<Vec<_>>()
    );
}

#[test]
fn tuple_defaults_call_nested_element_implementations_in_order() {
    let actual = printing::output(include_str!("fixtures/tuple_defaults.gg"), &[]);
    assert_eq!(
        actual,
        ["0|false\n", "1|2|true|3|4\n", "5|6|7|8\n", "9|10|0|10\n"]
            .into_iter()
            .map(|text| (1, text.as_bytes().to_vec()))
            .collect::<Vec<_>>()
    );
}

#[test]
fn default_sequence_collections_are_empty_and_independent_without_default_items() {
    let actual = printing::output(include_str!("fixtures/collection_defaults.gg"), &[]);
    assert_eq!(actual, [(1, b"1:1:1\n".to_vec())]);
}

#[test]
fn default_requires_element_evidence_and_rejects_user_overrides() {
    for (source, code, message) in [
        (
            "struct Missing {}\nfn main() { let a: [Missing; 0] = Default::default()\n _ = a }",
            crate::DiagnosticCode::InvalidType,
            "Missing 不满足 trait Default",
        ),
        (
            "struct Missing {}\nfn main() { let item: (Missing, int) = Default::default()\n _ = item }",
            crate::DiagnosticCode::InvalidType,
            "Missing 不满足 trait Default",
        ),
        (
            "impl Default for int { fn default() Self = 7 }\nfn main() {}",
            crate::DiagnosticCode::InvalidDeclaration,
            "不能覆盖编译器提供的语言实现",
        ),
    ] {
        let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success(), "{source}");
        let errors = compiled.diagnostics().items();
        assert!(
            errors
                .iter()
                .any(|error| { error.code() == code && error.message().contains(message) }),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn associated_constants_select_each_generic_receiver_and_trait_argument() {
    associated_constants(TargetName::X86_64Linux);
}

#[test]
fn associated_constants_select_windows_generic_receivers_and_trait_arguments() {
    associated_constants(TargetName::X86_64Windows);
}

fn associated_constants(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/associated_constants.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let actual = printing::invoke_compiled(&compiled, "main", &[], 262144);
    let text: Vec<_> = actual.into_iter().flat_map(|(_, bytes)| bytes).collect();
    assert_eq!(
        text,
        b"4\n4\n7\n47\ntrue\nfalse\nfour\nseven\n11\n13\n4\n7\n23\n23\n29\n31\n29\n31\n29\n31\n",
        "{target:?}"
    );
}

#[test]
fn aggregate_traits_report_missing_element_implementations() {
    for expression in [
        "Some(Missing {}).clone()",
        "[Missing {}].clone()",
        "(Missing {}, 1).clone()",
        "Vec[Missing]::new().clone()",
    ] {
        let source = format!("struct Missing {{}}\nfn main() {{ _ = {expression} }}");
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            &source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success(), "{expression}");
        assert!(
            compiled.diagnostics().items().iter().any(|diagnostic| {
                diagnostic.message().contains("Missing 不满足 trait Clone")
            }),
            "{expression}: {:?}",
            compiled.diagnostics().items()
        );
    }
}
