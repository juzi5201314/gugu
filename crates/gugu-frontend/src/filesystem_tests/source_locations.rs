use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing::capture};

#[test]
fn source_locations_preserve_caller_locals_on_linux() {
    check_source_locations(TargetName::X86_64Linux);
}

#[test]
fn source_locations_preserve_caller_locals_on_windows() {
    check_source_locations(TargetName::X86_64Windows);
}

#[test]
fn source_locations_preserve_caller_locals_on_macos() {
    check_source_locations(TargetName::Aarch64Macos);
}

fn check_source_locations(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/source_locations.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    harness.machine_hook = Some(capture);
    harness.invoke("main.gg", "main", &[], &mut vec![0; 65536]);
    let output: Vec<u8> = harness
        .calls
        .into_iter()
        .filter(|(fd, _)| *fd == 1)
        .flat_map(|(_, bytes)| bytes.into_iter().map(|byte| byte as u8))
        .collect();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "main.gg:24:5\nmain.gg:10:47\nmain.gg\n23\n13\nmain.gg:25:15\n",
        "{target}"
    );
}
