//! 每个投影单独成为可达根，避免另一条拼接路径掩盖缺少的 runtime glue。
use super::super::{CompileRequest, Compiler, TargetName, harness::Harness};

const SOURCE: &str = include_str!("../fixtures/projected_concat.gg");

fn check(entry: &str, target: TargetName, expects_concat: bool) {
    let source = format!("{SOURCE}\nfn main() {{ _ = {entry}() }}");
    let output =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", source, target));
    assert!(
        output.is_success(),
        "{target}: {entry}: {:?}",
        output.diagnostics().items()
    );
    assert!(
        output
            .diagnostics()
            .items()
            .iter()
            .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {entry}: {:?}",
        output.diagnostics().items()
    );
    let hir = output.hir.as_ref().unwrap().module();
    let concat = hir
        .definitions
        .iter()
        .find(|def| {
            def.name == "concat"
                && def
                    .location
                    .as_ref()
                    .is_some_and(|loc| hir.sources[loc.source as usize].path == "std/text.gg")
        })
        .expect("标准库 concat 定义");
    assert_eq!(
        output
            .lir
            .as_ref()
            .unwrap()
            .bodies()
            .iter()
            .any(|body| body.owner == concat.key),
        expects_concat,
        "{target}: {entry}: concat 的可达性"
    );
    let mut harness = Harness::new(&output);
    assert_eq!(
        harness.invoke("main.gg", entry, &[], &mut vec![0; 262144]),
        [1],
        "{target}: {entry}"
    );
}

fn check_targets(entry: &str, expects_concat: bool) {
    for target in [TargetName::X86_64Linux, TargetName::Aarch64Linux] {
        check(entry, target, expects_concat);
    }
}

#[test]
fn string_concat_indexed_array() {
    check_targets("array_case", true);
}

#[test]
fn string_concat_field() {
    check_targets("field_case", true);
}

#[test]
fn string_concat_tuple_field() {
    check_targets("tuple_case", true);
}

#[test]
fn string_concat_dereference() {
    check_targets("deref_case", true);
}

#[test]
fn string_concat_implicitly_dereferenced_array_index() {
    check_targets("borrowed_case", true);
}

#[test]
fn string_concat_slice_index() {
    check_targets("slice_case", true);
}

#[test]
fn local_string_concat_keeps_glue() {
    check_targets("local_case", true);
}

#[test]
fn projected_integer_add_does_not_demand_concat() {
    check_targets("integer_case", false);
}
