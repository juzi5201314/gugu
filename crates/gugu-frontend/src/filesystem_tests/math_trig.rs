use super::{CompileRequest, Compiler, TargetName, harness::Harness};

#[test]
fn trigonometric_functions_match_mpfr_across_binary64_domain() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/math_trig.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for line in include_str!("fixtures/math_trig.txt").lines() {
        if line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_ascii_whitespace();
        let function = fields.next().unwrap();
        let values: Vec<_> = fields
            .map(|value| u64::from_str_radix(value, 16).unwrap())
            .collect();
        let arity = if function.starts_with("angle") { 2 } else { 1 };
        let result = harness.invoke("main.gg", function, &values[..arity], &mut memory);
        let (intervals, remainder) = values[arity..].as_chunks::<2>();
        assert!(remainder.is_empty());
        assert_eq!(result.len(), intervals.len());
        for (&actual, bounds) in result.iter().zip(intervals) {
            // 相邻浮点数包围真实值，比与 nearest 结果相差一个位型更严格；零保留完整符号位。
            assert!(
                actual == bounds[0] || actual == bounds[1],
                "{line}: 实际 {actual:016x}"
            );
        }
    }
    for input in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let result = harness.invoke("main.gg", "trig64", &[input.to_bits()], &mut memory);
        assert!(result.into_iter().all(|bits| f64::from_bits(bits).is_nan()));
    }
    for input in [f64::NAN, 1.0000000000000002, -1.0000000000000002] {
        let result = harness.invoke("main.gg", "inverse64", &[input.to_bits()], &mut memory);
        assert!(f64::from_bits(result[0]).is_nan());
        assert!(f64::from_bits(result[1]).is_nan());
    }
    for arguments in [[f64::NAN, 1.0], [1.0, f64::NAN]] {
        let result = harness.invoke(
            "main.gg",
            "angle64",
            &arguments.map(f64::to_bits),
            &mut memory,
        );
        assert!(f64::from_bits(result[0]).is_nan());
    }
}

fn math_image(target: TargetName) {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/math_image.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert!(compiled.image_plan().is_some());
}

#[test]
fn floating_math_reaches_x64_image() {
    math_image(TargetName::X86_64Linux);
}

#[test]
fn floating_math_reaches_a64_image() {
    math_image(TargetName::Aarch64Linux);
}
