use super::{CompileRequest, Compiler, TargetName, harness::Harness};

#[test]
fn enum_discriminants_preserve_representation_and_match_variants() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/enum_discriminants.gg"),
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
        ("small_tag", &[0][..], 1),
        ("small_tag", &[1][..], 4),
        ("small_tag", &[2][..], 5),
        ("signed_tag", &[0][..], (-2_i64) as u64),
        ("signed_tag", &[1][..], (-1_i64) as u64),
        ("wide_tag", &[][..], 1),
        ("payload_match", &[0][..], 9),
        ("payload_match", &[1][..], 42),
        ("payload_match", &[2][..], 3),
    ] {
        assert_eq!(
            harness.invoke("main.gg", entry, arguments, &mut memory),
            [expected],
            "{entry}({arguments:?})"
        );
    }
}

#[test]
fn enum_payload_fields_use_the_inner_layout_after_each_variant() {
    let output: Vec<_> =
        super::printing::output(include_str!("fixtures/enum_payload_fields.gg"), &[])
            .into_iter()
            .flat_map(|(_, bytes)| bytes)
            .collect();
    assert_eq!(output, b"ready:waiting:later\nbad:ok:later\n");
}
