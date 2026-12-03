use super::{CompileRequest, Compiler, TargetName, harness::Harness};

#[test]
fn wide_negative_literals_conversion_and_print_keep_the_same_value() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/wide_negation.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    for value in [0_i128, 100, -100, 1 << 64, i128::MIN, i128::MAX] {
        let result = harness.invoke(
            "main.gg",
            "negate",
            &[value as u64, (value >> 64) as u64],
            &mut vec![0; 4096],
        );
        let actual = u128::from(result[0]) | (u128::from(result[1]) << 64);
        assert_eq!(actual as i128, value.wrapping_neg());
    }
    assert_eq!(
        harness.invoke("main.gg", "widen", &[(-100_i64) as u64], &mut vec![0; 4096]),
        [(-100_i64) as u64, u64::MAX]
    );
    assert_eq!(
        super::printing::invoke_compiled(&compiled, "print_negative", &[], 262144),
        [
            (1, b"-100\n".to_vec()),
            (1, b"-100\n".to_vec()),
            (1, b"-100\n".to_vec())
        ]
    );
}
