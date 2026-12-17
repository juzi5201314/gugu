use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, put},
};

#[test]
fn absolute_differences_preserve_the_full_unsigned_distance() {
    let actual = super::printing::output(include_str!("fixtures/integer_abs_diff.gg"), &[]);
    assert_eq!(actual, [(1, format!("255:{}\n", u128::MAX).into_bytes())]);
}

#[test]
fn unsigned_power_rounding_stops_at_the_declared_width() {
    let actual = super::printing::output(include_str!("fixtures/integer_powers.gg"), &[]);
    assert_eq!(actual, [(1, b"Some(64):None\n".to_vec())]);
}

#[test]
fn complement_bit_counts_respect_signed_width_and_cross_word_edges() {
    let actual = super::printing::output(include_str!("fixtures/bit_counts.gg"), &[]);
    assert_eq!(actual, [(1, b"63:64:1\n".to_vec())]);
}

#[test]
fn integer_math_preserves_width_overflow_and_radix_contracts() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/math.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for function in [
        "integer_edges",
        "zero_edges",
        "word_edges",
        "word_arithmetic",
        "rotation_edges",
        "double_word_edges",
        "bits_and_radix",
        "radix_limits",
        "radix_views",
        "radix_binary",
        "radix_groups",
        "error_equality",
        "numeric_errors",
    ] {
        assert_eq!(
            harness.invoke("main.gg", function, &[], &mut memory),
            [1],
            "{function}"
        );
    }
}

#[test]
fn floating_square_root_is_correctly_rounded_at_ieee_boundaries() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/math.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for value in [
        0.0,
        -0.0,
        1.0,
        2.0,
        4.0,
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::from_bits(f64::MIN_POSITIVE.to_bits() - 1),
        f64::MAX,
        f64::INFINITY,
        -1.0,
        f64::NAN,
    ] {
        let actual = harness.invoke("main.gg", "square_root", &[value.to_bits()], &mut memory)[0];
        if value.sqrt().is_nan() {
            assert!(f64::from_bits(actual).is_nan());
        } else {
            assert_eq!(actual, value.sqrt().to_bits(), "{value:?}");
        }
    }
    for value in [
        0.0_f32,
        -0.0,
        1.0,
        2.0,
        4.0,
        f32::from_bits(1),
        f32::MIN_POSITIVE,
        f32::from_bits(f32::MIN_POSITIVE.to_bits() - 1),
        f32::MAX,
        f32::INFINITY,
    ] {
        assert_eq!(
            harness.invoke(
                "main.gg",
                "square_root32",
                &[u64::from(value.to_bits())],
                &mut memory
            ),
            [u64::from(value.sqrt().to_bits())],
            "{value:?}"
        );
    }
    for value in [
        -2.5_f64,
        -1.5,
        -0.1,
        -0.0,
        0.0,
        0.1,
        1.5,
        2.5,
        4503599627370495.5,
    ] {
        assert_eq!(
            harness.invoke("main.gg", "rounding", &[value.to_bits()], &mut memory),
            [
                value.trunc().to_bits(),
                value.floor().to_bits(),
                value.ceil().to_bits(),
                value.round().to_bits(),
                value.round_ties_even().to_bits()
            ],
            "{value:?}"
        );
    }
}

#[test]
fn decimal_float_parsing_rounds_directly_to_each_ieee_width() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/math.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    for text in include_str!("fixtures/float_parse.txt").lines() {
        let mut harness = Harness::new(&compiled);
        // 扫描每个字节最多经过 64 个 LIR 基本块；大整数辅助函数独立受预算约束。
        harness.block_budget = 8192 + text.len() * 64;
        let mut memory = vec![0; 262144];
        let bytes = harness.allocate(&mut memory, text.len());
        memory[bytes as usize..bytes as usize + text.len()].copy_from_slice(text.as_bytes());
        let argument = harness.allocate(&mut memory, 16);
        put(&mut memory, argument, bytes);
        put(&mut memory, argument + 8, text.len() as u64);
        let wide = harness.invoke("main.gg", "parse64", &[argument], &mut memory);
        let narrow = harness.invoke("main.gg", "parse32", &[argument], &mut memory);
        assert_eq!((wide[0], narrow[0]), (1, 1), "{text}");
        let expected64 = text.parse::<f64>().unwrap();
        let expected32 = text.parse::<f32>().unwrap();
        if expected64.is_nan() {
            assert!(f64::from_bits(wide[1]).is_nan());
        } else {
            assert_eq!(wide[1], expected64.to_bits(), "f64 {text}");
        }
        if expected32.is_nan() {
            assert!(f32::from_bits(narrow[1] as u32).is_nan());
        } else {
            assert_eq!(narrow[1], u64::from(expected32.to_bits()), "f32 {text}");
        }
    }
    for quoted in include_str!("fixtures/float_parse_invalid.txt").lines() {
        let text = &quoted[1..quoted.len() - 1];
        let mut harness = Harness::new(&compiled);
        let mut memory = vec![0; 262144];
        let bytes = harness.allocate(&mut memory, text.len());
        memory[bytes as usize..bytes as usize + text.len()].copy_from_slice(text.as_bytes());
        let argument = harness.allocate(&mut memory, 16);
        put(&mut memory, argument, bytes);
        put(&mut memory, argument + 8, text.len() as u64);
        for function in ["parse64", "parse32"] {
            assert_eq!(
                harness.invoke("main.gg", function, &[argument], &mut memory),
                [0, 0],
                "{text:?}"
            );
        }
    }
}
