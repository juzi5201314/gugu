use super::{CompileRequest, Compiler, TargetName};

#[test]
fn opaque_return_and_alias_instantiate_print_and_iteration() {
    let output = super::printing::output(include_str!("fixtures/opaque_returns.gg"), &[]);
    let stdout: Vec<u8> = output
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
