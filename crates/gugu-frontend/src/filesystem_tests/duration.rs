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

#[test]
fn duration_is_a_normalized_value_on_x64() {
    check_duration_values(TargetName::X86_64Linux);
}

#[test]
fn duration_is_a_normalized_value_on_a64() {
    check_duration_values(TargetName::Aarch64Linux);
}
