use super::{CompileRequest, Compiler, TargetName, harness::Harness};

const OPERATIONS: [&str; 14] = [
    "exp", "exp2", "expm1", "log", "log2", "log10", "log1p", "sinh", "cosh", "tanh", "asinh",
    "acosh", "atanh", "cbrt",
];

#[test]
fn transcendental_boundaries_match_mpfr_directed_rounding() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/math_transcendental.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for (fixture, narrow) in [
        (include_str!("fixtures/math_transcendental.txt"), false),
        (include_str!("fixtures/math_transcendental32.txt"), true),
    ] {
        for line in fixture.lines() {
            if line.starts_with('#') {
                continue;
            }
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            let numbers: Vec<_> = fields[1..]
                .iter()
                .map(|value| u64::from_str_radix(value, 16).unwrap())
                .collect();
            let (function, arguments) = if fields[0] == "pow" {
                (
                    if narrow { "power32" } else { "power" },
                    [numbers[0], numbers[1]],
                )
            } else if fields[0] == "hypot" {
                (
                    if narrow { "norm32" } else { "norm" },
                    [numbers[0], numbers[1]],
                )
            } else {
                let operation = OPERATIONS
                    .iter()
                    .position(|name| *name == fields[0])
                    .unwrap();
                (
                    if narrow { "unary32" } else { "unary" },
                    [operation as u64, numbers[0]],
                )
            };
            let actual = harness.invoke("main.gg", function, &arguments, &mut memory)[0];
            // 非精确实数必须落在其相邻浮点数之间，不能用相距 nearest 值一个位型代替 1 ulp。
            assert!(
                actual == numbers[2] || actual == numbers[3],
                "{line}: 实际 {actual:016x}"
            );
        }
    }
    for operation in [2, 6, 7, 9, 10, 12] {
        for value in [0.0_f64, -0.0, f64::from_bits(1), -f64::from_bits(1)] {
            assert_eq!(
                harness.invoke(
                    "main.gg",
                    "unary",
                    &[operation, value.to_bits()],
                    &mut memory
                ),
                [value.to_bits()],
                "{}({value:?})",
                OPERATIONS[operation as usize]
            );
        }
        for value in [0.0_f32, -0.0, f32::from_bits(1), -f32::from_bits(1)] {
            assert_eq!(
                harness.invoke(
                    "main.gg",
                    "unary32",
                    &[operation, u64::from(value.to_bits())],
                    &mut memory
                ),
                [u64::from(value.to_bits())],
                "{}({value:?}) f32",
                OPERATIONS[operation as usize]
            );
        }
    }
    for (operation, value) in [(3, -1.0_f64), (6, -2.0), (11, 0.5), (12, 2.0)] {
        let actual = harness.invoke(
            "main.gg",
            "unary",
            &[operation, value.to_bits()],
            &mut memory,
        )[0];
        assert!(f64::from_bits(actual).is_nan());
    }
    for (base, exponent, expected) in [
        (-0.0_f64, 3.0_f64, -0.0_f64),
        (-0.0, -3.0, f64::NEG_INFINITY),
        (-1.0, f64::INFINITY, 1.0),
        (f64::NAN, 0.0, 1.0),
        (1.0, f64::NAN, 1.0),
    ] {
        assert_eq!(
            harness.invoke(
                "main.gg",
                "power",
                &[base.to_bits(), exponent.to_bits()],
                &mut memory
            ),
            [expected.to_bits()]
        );
    }
    for (operation, value, expected) in [
        (0, f64::INFINITY, f64::INFINITY),
        (0, f64::NEG_INFINITY, 0.0),
        (1, f64::NEG_INFINITY, 0.0),
        (2, f64::NEG_INFINITY, -1.0),
        (3, 0.0, f64::NEG_INFINITY),
        (4, 0.0, f64::NEG_INFINITY),
        (5, 0.0, f64::NEG_INFINITY),
        (6, -1.0, f64::NEG_INFINITY),
        (7, f64::NEG_INFINITY, f64::NEG_INFINITY),
        (8, f64::NEG_INFINITY, f64::INFINITY),
        (9, f64::NEG_INFINITY, -1.0),
        (10, f64::NEG_INFINITY, f64::NEG_INFINITY),
        (11, f64::INFINITY, f64::INFINITY),
        (12, -1.0, f64::NEG_INFINITY),
        (13, -0.0, -0.0),
        (13, f64::NEG_INFINITY, f64::NEG_INFINITY),
    ] {
        assert_eq!(
            harness.invoke(
                "main.gg",
                "unary",
                &[operation, value.to_bits()],
                &mut memory
            ),
            [expected.to_bits()],
            "{}({value:?})",
            OPERATIONS[operation as usize]
        );
    }
    for operation in 0..OPERATIONS.len() as u64 {
        let actual = harness.invoke(
            "main.gg",
            "unary",
            &[operation, f64::NAN.to_bits()],
            &mut memory,
        )[0];
        assert!(
            f64::from_bits(actual).is_nan(),
            "{}(NaN)",
            OPERATIONS[operation as usize]
        );
    }
    assert_eq!(
        harness.invoke(
            "main.gg",
            "norm",
            &[f64::MAX.to_bits(), 1.0_f64.to_bits()],
            &mut memory
        ),
        [f64::MAX.to_bits()]
    );
    assert_eq!(
        harness.invoke(
            "main.gg",
            "norm",
            &[f64::INFINITY.to_bits(), f64::NAN.to_bits()],
            &mut memory
        ),
        [f64::INFINITY.to_bits()]
    );
}
