use super::{CompileRequest, Compiler, Op, TargetName, named};
use crate::lir::body::Definition;

#[test]
fn error_sources_support_concrete_and_dynamic_error_chains() {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/error_sources.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = super::harness::Harness::new(&compiled);
    let mut memory = vec![0; 32768];
    assert_eq!(harness.invoke("main.gg", "check", &[], &mut memory), [1]);
}

#[test]
fn error_sources_lower_on_windows() {
    check_error_sources_lowering(TargetName::X86_64Windows);
}

#[test]
fn error_sources_lower_on_macos() {
    check_error_sources_lowering(TargetName::Aarch64Macos);
}

fn check_error_sources_lowering(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/error_sources.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target:?}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn io_error_kinds_and_cause_limits_x64() {
    let compiled = compile_io_error_kinds(TargetName::X86_64Linux);
    let mut harness = super::harness::Harness::new(&compiled);
    assert_eq!(
        harness.invoke("main.gg", "check", &[], &mut vec![0; 262144]),
        [1]
    );
}

#[test]
fn io_error_kinds_and_cause_limits_a64() {
    // 动态来源需要完整 vtable；解释器仅接入 x64 world。此处验证实际 A64 镜像，
    // 同一 fixture 由平台可执行验收运行其完整语义。
    let compiled = compile_io_error_kinds(TargetName::Aarch64Linux);
    let image = &compiled.a64_program().expect("A64 镜像").image;
    assert_eq!(&image[..4], b"\x7fELF");
    assert_eq!(u16::from_le_bytes(image[18..20].try_into().unwrap()), 183);
}

fn compile_io_error_kinds(target: TargetName) -> super::Compilation {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/io_error_kinds.gg"),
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
    compiled
}

#[test]
fn any_values_and_references_restore_only_the_exact_payload_type() {
    check_any_values(TargetName::X86_64Linux, include_str!("fixtures/dyn_any.gg"));
}

#[test]
fn windows_any_values_and_references_restore_only_the_exact_payload_type() {
    check_any_values(
        TargetName::X86_64Windows,
        include_str!("fixtures/dyn_any.gg"),
    );
}

#[test]
fn any_type_of_uses_the_closed_self_or_erased_payload_type() {
    check_any_values(
        TargetName::X86_64Linux,
        include_str!("fixtures/any_type_of.gg"),
    );
}

#[test]
fn windows_any_type_of_uses_the_closed_self_or_erased_payload_type() {
    check_any_values(
        TargetName::X86_64Windows,
        include_str!("fixtures/any_type_of.gg"),
    );
}

fn check_any_values(target: TargetName, source: &str) {
    let compiled = Compiler::shared()
        .compile_full_for_test(CompileRequest::single_file("main.gg", source, target));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = super::harness::Harness::new(&compiled);
    let mut memory = vec![0; 32768];
    assert_eq!(harness.invoke("main.gg", "check", &[], &mut memory), [1]);
}

#[test]
fn shorthand_fields_apply_callable_slice_and_dyn_adjustments() {
    check_any_values(
        TargetName::X86_64Linux,
        include_str!("fixtures/shorthand_adjustments.gg"),
    );
}

#[test]
fn dyn_numeric_literals_default_before_erasure() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/dyn_literals.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let body = named(&compiled, "check");
    let allocations: Vec<_> = body
        .instructions
        .iter()
        .filter(|instruction| matches!(instruction.op, Op::GcAlloc { .. }))
        .collect();
    assert!(!allocations.is_empty(), "dyn Any 字面量必须物化具体载荷");
    for allocation in allocations {
        let bytes = *body.args(&allocation.arguments).last().unwrap();
        let Definition::Instruction { instruction, .. } = body.values[bytes.index()].definition
        else {
            panic!("dyn Any 载荷大小必须是编译期常量");
        };
        let Op::IConst(bytes) = body.instructions[instruction.index()].op else {
            panic!("dyn Any 载荷大小必须是整数常量");
        };
        assert!(bytes > 0, "数值默认化必须先于 dyn Any 擦除");
    }
}

#[test]
fn zero_sized_dyn_payload_has_nonzero_allocation() {
    check_dyn_payloads(TargetName::X86_64Linux);
}

#[test]
fn windows_zero_sized_dyn_payload_has_nonzero_allocation() {
    check_dyn_payloads(TargetName::X86_64Windows);
}

fn check_dyn_payloads(target: TargetName) {
    let compilation = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/dyn_zst.gg"),
        target,
    ));
    assert!(
        compilation.is_success(),
        "{:?}",
        compilation.diagnostics().items()
    );
    let body = named(&compilation, "erase");
    let allocations: Vec<_> = body
        .instructions
        .iter()
        .filter(|instruction| matches!(instruction.op, Op::GcAlloc { .. }))
        .collect();
    assert_eq!(allocations.len(), 1, "擦除只分配一个 dyn 载荷对象");
    let bytes = *body.args(&allocations[0].arguments).last().unwrap();
    let Definition::Instruction { instruction, .. } = body.values[bytes.index()].definition else {
        panic!("载荷大小必须是编译期常量");
    };
    let Op::IConst(bytes) = body.instructions[instruction.index()].op else {
        panic!("载荷大小必须是整数常量");
    };
    assert!(bytes > 0, "零字节分配返回空地址，不能作为 dyn 的受管载荷");
    let mut harness = super::harness::Harness::new(&compilation);
    assert_eq!(
        harness.invoke("main.gg", "check", &[], &mut vec![0; 32768]),
        [1]
    );
}
