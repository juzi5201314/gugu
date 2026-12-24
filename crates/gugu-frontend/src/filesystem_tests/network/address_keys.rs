//! 数字地址稳定键不调用系统解析器或网络服务。
use super::super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn check(target: TargetName) {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../fixtures/net_address_keys.gg"),
        target,
    ));
    assert!(
        output.is_success(),
        "{target}: {:?}",
        output.diagnostics().items()
    );
    assert!(
        output
            .diagnostics()
            .items()
            .iter()
            .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        output.diagnostics().items()
    );
    let mut harness = Harness::new(&output);
    let mut memory = vec![0; 262144];
    for entry in ["ipv4_keys", "ipv6_keys", "ip_keys", "socket_keys"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn numeric_address_keys_x86_64_linux() {
    check(TargetName::X86_64Linux);
}

#[test]
fn numeric_address_keys_aarch64_linux() {
    check(TargetName::Aarch64Linux);
}

#[test]
fn numeric_address_keys_windows() {
    check(TargetName::X86_64Windows);
}

#[test]
fn numeric_address_keys_macos() {
    check(TargetName::Aarch64Macos);
}
