use super::{CompileRequest, Compiler, TargetName};

#[test]
fn opaque_return_and_alias_instantiate_print_and_iteration() {
    verify_opaque_returns(TargetName::X86_64Linux);
}

#[test]
fn opaque_return_and_alias_reach_windows_image() {
    verify_opaque_returns(TargetName::X86_64Windows);
}

fn verify_opaque_returns(target: TargetName) {
    let output = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/opaque_returns.gg"),
        target,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(output.image_plan().is_some(), "不透明类型必须完成镜像生成");
    let stdout: Vec<u8> = super::printing::invoke_compiled(&output, "main", &[], 262144)
        .into_iter()
        .flat_map(|(fd, bytes)| {
            assert_eq!(fd, 1);
            bytes
        })
        .collect();
    assert_eq!(stdout, b"42\n7\n3\n");
}

#[test]
fn malformed_async_select_reports_a_parse_diagnostic() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/unresolved_async_select.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(!output.is_success());
    assert!(
        output
            .diagnostics()
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code() == crate::DiagnosticCode::ParseExpected),
        "{:?}",
        output.diagnostics().items()
    );
}
