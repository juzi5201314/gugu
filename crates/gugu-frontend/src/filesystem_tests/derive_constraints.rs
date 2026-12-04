use super::{CompileRequest, Compiler, TargetName};

fn compile(source: &str) -> super::Compilation {
    Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ))
}

fn rejects(source: &str, expected: &str) {
    let compiled = compile(source);
    assert!(!compiled.is_success(), "{source}");
    assert!(
        compiled
            .diagnostics()
            .items()
            .iter()
            .any(|diagnostic| diagnostic.message().contains(expected)),
        "{expected}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn derive_constraints_follow_actual_generic_fields_and_nested_aggregates() {
    let compiled = compile(include_str!("fixtures/derive_constraints.gg"));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn derive_constraints_reject_missing_generic_field_traits() {
    for interface in ["Ord", "Hash", "StableHash", "StableOrd"] {
        let source = format!(
            "struct Missing {{}}\n\
             #[derive(Eq, Ord, Hash, StableHash, StableOrd)]\n\
             struct Generic[T] {{ value: T }}\n\
             fn require[T: {interface}](value: &T) {{}}\n\
             fn main() {{ let value = Generic {{ value: Missing {{}} }}; require(&value) }}"
        );
        rejects(&source, &format!("Missing 不满足 trait {interface}"));
    }
}

#[test]
fn derive_stable_markers_require_matching_derived_semantics() {
    for (interfaces, marker, required) in [
        ("StableHash", "StableHash", "Eq 与 Hash"),
        ("Eq, StableHash", "StableHash", "Eq 与 Hash"),
        ("Hash, StableHash", "StableHash", "Eq 与 Hash"),
        ("StableOrd", "StableOrd", "Ord"),
    ] {
        rejects(
            &format!("#[derive({interfaces})]\nstruct Bad {{ value: int }}\nfn main() {{}}"),
            &format!("派生 {marker} 要求同一类型同时派生 {required}"),
        );
    }
    rejects(
        "#[derive(StableOrd)]\nstruct Bad { value: int }\n\
         impl Ord for Bad { fn cmp(self: &Self, other: &Self) int = 0 }\nfn main() {}",
        "派生 StableOrd 要求同一类型同时派生 Ord",
    );
}

#[test]
fn derive_constraints_reject_unstable_and_non_ordered_fields() {
    for interface in ["Ord", "Hash"] {
        rejects(
            &format!("#[derive({interface})]\nstruct Bad {{ value: float }}\nfn main() {{}}"),
            &format!("字段 `value` 未实现 {interface}"),
        );
    }
    for (interfaces, marker) in [
        ("Eq, Hash, StableHash", "StableHash"),
        ("Ord, StableOrd", "StableOrd"),
    ] {
        rejects(
            &format!(
                "#[derive(Eq, Ord, Hash)]\nstruct Unstable {{ value: int }}\n\
                 #[derive({interfaces})]\nstruct Bad {{ value: Unstable }}\nfn main() {{}}"
            ),
            &format!("字段 `value` 未实现 {marker}"),
        );
    }
}

#[test]
fn stable_markers_keep_explicit_unsafe_impl_requirement() {
    for interface in ["StableHash", "StableOrd"] {
        rejects(
            &format!("struct Key {{}}\nimpl {interface} for Key {{}}\nfn main() {{}}"),
            "unsafe trait 与 unsafe impl 必须一致",
        );
        let compiled = compile(&format!(
            "struct Key {{}}\nunsafe impl {interface} for Key {{}}\nfn main() {{}}"
        ));
        assert!(
            compiled.is_success(),
            "{:?}",
            compiled.diagnostics().items()
        );
    }
}
