use super::{CompileRequest, Compiler, TargetName, harness::Harness};

#[test]
fn special_functions_preserve_ieee_edges_and_faithful_rounding() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/math_special.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert!(
        compiled
            .diagnostics()
            .items()
            .iter()
            .all(|diagnostic| { diagnostic.severity() != crate::Severity::Warning }),
        "特殊函数实现不应产生警告：{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    // gamma 的整数分支最多 170 次乘法，软件 FMA 只操作至多 128 位整数。
    harness.block_budget = 8192 + 170 * 128 * 16;
    let mut memory = vec![0; 262144];
    for (name, fixtures, single) in [
        ("special", include_str!("fixtures/math_special.txt"), false),
        (
            "special32",
            include_str!("fixtures/math_special_f32.txt"),
            true,
        ),
    ] {
        for line in fixtures.lines() {
            if line.starts_with('#') {
                continue;
            }
            let mut fields = line.split_ascii_whitespace();
            let operation = match fields.next().unwrap() {
                "erf" => 0,
                "erfc" => 1,
                "gamma" => 2,
                "lgamma" => 3,
                name => panic!("未知特殊函数 {name}"),
            };
            let mut next = || u64::from_str_radix(fields.next().unwrap(), 16).unwrap();
            let input = next();
            let nearest = next();
            let lower = next();
            let upper = next();
            let actual = harness.invoke("main.gg", name, &[operation, input], &mut memory)[0];
            let (expected, observed) = if single {
                (
                    f64::from(f32::from_bits(nearest as u32)),
                    f64::from(f32::from_bits(actual as u32)),
                )
            } else {
                (f64::from_bits(nearest), f64::from_bits(actual))
            };
            if expected.is_nan() {
                assert!(observed.is_nan(), "{line}: {actual:016x}");
            } else if !expected.is_finite() || expected == 0.0 {
                assert_eq!(actual, nearest, "{line}");
            } else {
                // 只接受精确实数两侧的浮点邻点；nearest±1 会错误接受接近 1.5 ulp 的结果。
                assert!(actual == lower || actual == upper, "{line}: {actual:016x}");
            }
        }
    }
}
