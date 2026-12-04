use super::{CompileRequest, Compiler, TargetName, harness::Harness};

#[test]
fn fused_multiply_add_rounds_once_through_cancellation_and_underflow() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/math_fma.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    let cases64 = [
        (0.0_f64, -1.0, -0.0),
        (-0.0, -1.0, -0.0),
        (1.0, 1.0, -1.0),
        (f64::MAX, 2.0, -f64::MAX),
        (f64::MAX, 1.0, f64::MAX),
        (f64::MIN_POSITIVE, 0.5, -f64::from_bits(1)),
        (f64::from_bits(1), 0.5, 0.0),
        (f64::from_bits(3), 0.5, 0.0),
        (f64::from_bits(1), 0.5, f64::from_bits(1)),
        (-f64::from_bits(1), 0.5, 0.0),
        (f64::MAX, f64::MIN_POSITIVE, -4.0),
        (f64::from_bits(1), f64::from_bits(1), 1.0),
        (f64::from_bits(1), f64::from_bits(1), -1.0),
        (f64::INFINITY, 0.0, 1.0),
        (f64::INFINITY, 1.0, f64::NEG_INFINITY),
        (f64::NEG_INFINITY, -2.0, 1.0),
        (1.0, 2.0, f64::NEG_INFINITY),
        (f64::NAN, 0.0, 1.0),
    ];
    for (x, y, z) in cases64.into_iter().chain((-2_i64..=2).map(|delta| {
        (
            f64::from_bits((1.0_f64.to_bits() as i64 + delta) as u64),
            f64::from_bits((1.0_f64.to_bits() as i64 - delta) as u64),
            -1.0,
        )
    })) {
        let actual = harness.invoke(
            "main.gg",
            "fused64",
            &[x.to_bits(), y.to_bits(), z.to_bits()],
            &mut memory,
        )[0];
        let expected = x.mul_add(y, z);
        if expected.is_nan() {
            assert!(f64::from_bits(actual).is_nan());
        } else {
            assert_eq!(actual, expected.to_bits(), "f64 ({x:?}, {y:?}, {z:?})");
        }
    }
    for (x, y, z) in [
        (0.0_f32, -1.0, -0.0),
        (-0.0, -1.0, -0.0),
        (1.0, 1.0, -1.0),
        (f32::MAX, 2.0, -f32::MAX),
        (f32::MIN_POSITIVE, 0.5, -f32::from_bits(1)),
        (f32::from_bits(1), 0.5, 0.0),
        (f32::from_bits(3), 0.5, 0.0),
        (f32::from_bits(1), 0.5, f32::from_bits(1)),
        (-f32::from_bits(1), 0.5, 0.0),
        (f32::MAX, f32::MIN_POSITIVE, -4.0),
        (f32::from_bits(0x3f800001), f32::from_bits(0x3f7ffffe), -1.0),
        (f32::INFINITY, 0.0, 1.0),
        (f32::INFINITY, 1.0, f32::NEG_INFINITY),
        (f32::NAN, 0.0, 1.0),
    ] {
        let actual = harness.invoke(
            "main.gg",
            "fused32",
            &[
                u64::from(x.to_bits()),
                u64::from(y.to_bits()),
                u64::from(z.to_bits()),
            ],
            &mut memory,
        )[0] as u32;
        let expected = x.mul_add(y, z);
        if expected.is_nan() {
            assert!(f32::from_bits(actual).is_nan());
        } else {
            assert_eq!(actual, expected.to_bits(), "f32 ({x:?}, {y:?}, {z:?})");
        }
    }
}
