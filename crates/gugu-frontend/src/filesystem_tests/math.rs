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
fn floating_classification_agrees_with_ieee_categories_at_both_widths() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/float_classification.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    let magnitudes32 = [
        0u32,
        1,
        0x007f_ffff,
        0x0080_0000,
        0x3f80_0000,
        0x7f7f_ffff,
        0x7f80_0000,
        0x7f80_0001,
        0x7fc0_0000,
        0x7fff_ffff,
    ];
    for magnitude in magnitudes32 {
        for sign in [0, 1u32 << 31] {
            let bits = magnitude | sign;
            let value = f32::from_bits(bits);
            let mask = u64::from(value.is_finite())
                | (u64::from(value.is_infinite()) << 1)
                | (u64::from(value.is_nan()) << 2);
            harness.reset_for_next_call(&mut memory);
            assert_eq!(
                harness.invoke("main.gg", "classify32", &[u64::from(bits)], &mut memory),
                [mask],
                "{bits:08x}",
            );
        }
    }
    let magnitudes64 = [
        0u64,
        1,
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        0x7ff8_0000_0000_0000,
        0x7fff_ffff_ffff_ffff,
    ];
    for magnitude in magnitudes64 {
        for sign in [0, 1u64 << 63] {
            let bits = magnitude | sign;
            let value = f64::from_bits(bits);
            let mask = u64::from(value.is_finite())
                | (u64::from(value.is_infinite()) << 1)
                | (u64::from(value.is_nan()) << 2);
            harness.reset_for_next_call(&mut memory);
            assert_eq!(
                harness.invoke("main.gg", "classify64", &[bits], &mut memory),
                [mask],
                "{bits:016x}",
            );
        }
    }
}

#[test]
fn normal_and_subnormal_classification_keeps_the_original_float_width() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/float_normality.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    let normality_bits32 = [
        0u32,
        1,
        2,
        0x0000_4000,
        0x007f_fffe,
        0x007f_ffff,
        0x0080_0000,
        0x0080_0001,
        0x0080_0002,
        0x3f80_0000,
        0x7f7f_ffff,
        0x7f80_0000,
        0x7f80_0001,
        0x7fc0_0000,
        0x7fff_ffff,
    ];
    for magnitude in normality_bits32 {
        for sign in [0, 1u32 << 31] {
            let bits = magnitude | sign;
            let value = f32::from_bits(bits);
            let flags = u64::from(value.is_normal()) | (u64::from(value.is_subnormal()) << 1);
            harness.reset_for_next_call(&mut memory);
            assert_eq!(
                harness.invoke("main.gg", "normality32", &[u64::from(bits)], &mut memory),
                [flags],
                "{bits:08x}",
            );
        }
    }
    let normality_bits64 = [
        0u64,
        1,
        2,
        0x0000_0040_0000_0000,
        0x000f_ffff_ffff_fffe,
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x0010_0000_0000_0001,
        0x0010_0000_0000_0002,
        0x3ff0_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        0x7ff8_0000_0000_0000,
        0x7fff_ffff_ffff_ffff,
    ];
    for magnitude in normality_bits64 {
        for sign in [0, 1u64 << 63] {
            let bits = magnitude | sign;
            let value = f64::from_bits(bits);
            let flags = u64::from(value.is_normal()) | (u64::from(value.is_subnormal()) << 1);
            harness.reset_for_next_call(&mut memory);
            assert_eq!(
                harness.invoke("main.gg", "normality64", &[bits], &mut memory),
                [flags],
                "{bits:016x}",
            );
        }
    }
}

#[test]
fn floating_sign_predicates_read_the_existing_bit_at_each_width() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/float_sign_bits.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    for magnitude in [0, 1, 0x3fc0_0000, 0x7f80_0000, 0x7fc0_0001] {
        for sign in [0, 1u32 << 31] {
            let bits = magnitude | sign;
            let value = f32::from_bits(bits);
            let flags =
                u64::from(value.is_sign_positive()) | (u64::from(value.is_sign_negative()) << 1);
            harness.reset_for_next_call(&mut memory);
            assert_eq!(
                harness.invoke("main.gg", "sign_flags32", &[u64::from(bits)], &mut memory),
                [flags],
                "{bits:08x}",
            );
        }
    }
    for magnitude in [
        0,
        1,
        0x3ff8_0000_0000_0000,
        0x7ff0_0000_0000_0000,
        0x7ff8_0000_0000_0001,
    ] {
        for sign in [0, 1u64 << 63] {
            let bits = magnitude | sign;
            let value = f64::from_bits(bits);
            let flags =
                u64::from(value.is_sign_positive()) | (u64::from(value.is_sign_negative()) << 1);
            harness.reset_for_next_call(&mut memory);
            assert_eq!(
                harness.invoke("main.gg", "sign_flags64", &[bits], &mut memory),
                [flags | (flags << 2)],
                "{bits:016x}",
            );
        }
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
