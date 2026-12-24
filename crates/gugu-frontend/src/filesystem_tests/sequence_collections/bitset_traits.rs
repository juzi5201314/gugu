//! 位集默认构造、显式克隆与原有共享句柄语义。
use super::{CompileRequest, Compiler, Harness, TargetName};

fn check_trait(interface: &str) {
    let source = format!(
        "use std.collections.{{BitSet}}\nfn require[T: {interface}](value: &T) {{}}\n\
         fn main() {{ let value = BitSet::new(); require(&value) }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{interface}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn bitset_default_trait() {
    check_trait("Default");
}

#[test]
fn bitset_clone_trait() {
    check_trait("Clone");
}

fn check_values(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../../ci/e2e/fixtures/bitset_traits.gg"),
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
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in [
        "bitset_defaults",
        "bitset_clone_words",
        "bitset_clone_empty",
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
fn bitset_traits_x64() {
    check_values(TargetName::X86_64Linux);
}

#[test]
fn bitset_traits_a64() {
    check_values(TargetName::Aarch64Linux);
}
