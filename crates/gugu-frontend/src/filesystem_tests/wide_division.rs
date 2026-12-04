use super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn compile(target: TargetName) -> crate::Compilation {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/wide_division.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    compiled
}

fn invoke(harness: &mut Harness<'_>, name: &str, a: u128, b: u128) -> u128 {
    let result = harness.invoke(
        "main.gg",
        name,
        &[a as u64, (a >> 64) as u64, b as u64, (b >> 64) as u64],
        &mut vec![0; 8192],
    );
    u128::from(result[0]) | (u128::from(result[1]) << 64)
}

#[test]
fn wide_division_and_remainder_cover_both_words_and_signs() {
    check_wide_division(TargetName::X86_64Linux);
}

#[test]
fn windows_wide_division_and_remainder_cover_both_words_and_signs() {
    check_wide_division(TargetName::X86_64Windows);
}

fn check_wide_division(target: TargetName) {
    let compiled = compile(target);
    let mut harness = Harness::new(&compiled);
    for (a, b) in [
        (16, 4),
        (17, 4),
        (1000, 7),
        (0, u128::MAX),
        (u128::MAX, 1),
        (u128::MAX, 3),
        (u128::MAX, u128::MAX),
        (u128::MAX, (1 << 127) + 1),
        ((1 << 127) + 9, (1 << 64) + 3),
        ((1 << 64) - 1, 1 << 64),
    ] {
        assert_eq!(invoke(&mut harness, "unsigned_div", a, b), a / b);
        assert_eq!(invoke(&mut harness, "unsigned_rem", a, b), a % b);
    }
    for (a, b) in [
        (-100_i128, 7_i128),
        (100, -7),
        (-100, -7),
        (i128::MIN, -1),
        (i128::MIN, 1),
        (i128::MIN, i128::MAX),
        (i128::MIN, i128::MIN),
        (i128::MAX, -((1 << 64) + 3)),
    ] {
        assert_eq!(
            invoke(&mut harness, "signed_div", a as u128, b as u128) as i128,
            a.wrapping_div(b)
        );
        assert_eq!(
            invoke(&mut harness, "signed_rem", a as u128, b as u128) as i128,
            a.wrapping_rem(b)
        );
    }
}

#[test]
fn wide_division_by_zero_keeps_the_language_panic_check() {
    check_division_by_zero(TargetName::X86_64Linux);
}

#[test]
fn windows_wide_division_by_zero_keeps_the_language_panic_check() {
    check_division_by_zero(TargetName::X86_64Windows);
}

fn check_division_by_zero(target: TargetName) {
    let compiled = compile(target);
    for name in ["unsigned_div", "unsigned_rem", "signed_div", "signed_rem"] {
        let mut harness = Harness::new(&compiled);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            invoke(&mut harness, name, 16, 0);
        }))
        .expect_err("128 位除零必须沿原检查触发 panic");
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("");
        assert!(message.contains("Runtime(Panic)"), "意外 panic：{message}");
    }
}
