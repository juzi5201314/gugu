use super::{CompileRequest, Compiler, TargetName, printing};

#[test]
fn aggregate_traits_preserve_element_implementations() {
    let actual = printing::output(include_str!("fixtures/aggregate_traits.gg"), &[]);
    let text: Vec<_> = actual.into_iter().flat_map(|(_, bytes)| bytes).collect();
    assert_eq!(text, include_bytes!("fixtures/aggregate_traits.stdout"));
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
