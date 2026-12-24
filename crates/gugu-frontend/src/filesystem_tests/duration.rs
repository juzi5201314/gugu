use super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn check_duration_values(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/duration.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    for entry in [
        "units",
        "defaults",
        "ordered",
        "arithmetic",
        "scaling",
        "scaling_carry",
        "division_remainders",
        "saturation",
        "checked_units",
        "checked_parts",
        "distance",
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{entry}"
        );
    }
    check_floating_duration_values(&mut harness, &mut memory, target);
    // 使用同一合成时钟的零点作为起点，既不读取宿主时钟，也不依赖执行速度。
    for delta in [
        0,
        1,
        999_999_999,
        1_000_000_000,
        1_000_000_001,
        1 << 63,
        u64::MAX,
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", "interval", &[0, delta], &mut memory),
            [1],
            "间隔 {delta} 纳秒"
        );
    }
}

fn check_floating_duration_values(
    harness: &mut Harness<'_>,
    memory: &mut Vec<u8>,
    target: TargetName,
) {
    for (secs, nanos) in [
        (0, 0_u32),
        (0, 1),
        (0, 125_000_000),
        (0, 999_999_999),
        (0, 1_000_000_000),
        (1, 500_000_000),
        (2, 2_125_000_000),
        ((1 << 24) - 1, 750_000_000),
        ((1 << 24) + 1, 125_000_000),
        ((1 << 53) - 1, 999_999_999),
        ((1 << 53) + 1, 999_999_999),
        (u64::MAX - 1, 1_999_999_999),
        (u64::MAX, 999_999_999),
    ] {
        let whole = secs + u64::from(nanos / 1_000_000_000);
        let fraction = f64::from(nanos % 1_000_000_000) / 1_000_000_000.0;
        let expected = whole as f64 + fraction;
        for (entry, bits) in [
            ("seconds_f64", expected.to_bits()),
            ("seconds_f32", u64::from((expected as f32).to_bits())),
        ] {
            harness.reset_for_next_call(memory);
            assert_eq!(
                harness.invoke("main.gg", entry, &[secs, u64::from(nanos)], memory),
                [bits],
                "{target}: {entry}({secs}, {nanos})"
            );
        }
    }
}

#[test]
fn duration_is_a_normalized_value_on_x64() {
    check_duration_values(TargetName::X86_64Linux);
}

#[test]
fn duration_is_a_normalized_value_on_a64() {
    check_duration_values(TargetName::Aarch64Linux);
}

fn require_duration_trait(interface: &str) {
    let source = format!(
        "fn require[T: {interface}](value: &T) {{}}\n\
         fn main() {{ let value = Duration::from_nanos(1); require(&value) }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{interface}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn duration_key_hash_trait() {
    require_duration_trait("Hash");
}

#[test]
fn duration_key_stable_hash_trait() {
    require_duration_trait("StableHash");
}

#[test]
fn duration_key_stable_ord_trait() {
    require_duration_trait("StableOrd");
}

fn check_duration_keys(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/duration_keys.gg"),
        target,
    ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in [
        "normalized_hash",
        "ordered_duration_keys",
        "hashed_duration_keys",
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn duration_keys_x64() {
    check_duration_keys(TargetName::X86_64Linux);
}

#[test]
fn duration_keys_a64() {
    check_duration_keys(TargetName::Aarch64Linux);
}
