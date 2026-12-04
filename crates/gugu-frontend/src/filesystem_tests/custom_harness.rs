use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing::capture};
use crate::{Project, TargetKind};

fn request(root: &std::path::Path) -> CompileRequest {
    std::fs::write(
        root.join("gugu.toml"),
        include_str!("fixtures/custom_harness.toml"),
    )
    .unwrap();
    std::fs::write(
        root.join("manual.gg"),
        include_str!("fixtures/custom_harness.gg"),
    )
    .unwrap();
    let project = Project::discover(root).unwrap();
    let package = project.current_package().unwrap();
    let target = package
        .targets()
        .iter()
        .find(|target| target.kind() == TargetKind::Test)
        .unwrap();
    assert!(!target.harness());
    CompileRequest::project_target(
        package,
        target,
        "manual",
        TargetName::X86_64Linux,
        vec![],
        Default::default(),
    )
    .with_test_domain()
}

#[test]
fn test_without_harness_runs_main_in_test_domain() {
    let root = tempfile::tempdir().unwrap();
    let request = request(root.path());
    let compiled = Compiler::shared().compile_to_lir(request.clone());
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert!(!compiled.source_map().snapshots().iter().any(|source| {
        source.logical_path().contains("__gugu_harness")
            || source.logical_path().contains("__gugu_doctest")
    }));
    let mut harness = Harness::new(&compiled);
    harness.machine_hook = Some(capture);
    harness.invoke("manual.gg", "main", &[], &mut vec![0; 262144]);
    assert_eq!(
        harness.calls,
        [(
            1,
            b"manual-harness\n"
                .iter()
                .map(|byte| u64::from(*byte))
                .collect()
        )]
    );

    std::fs::write(
        root.path().join("manual.gg"),
        include_str!("fixtures/custom_harness_missing_main.gg"),
    )
    .unwrap();
    let missing = Compiler::shared().compile_sema_for_test(request);
    assert!(!missing.is_success(), "自定义测试必须声明 main");
    assert!(
        missing
            .diagnostics()
            .items()
            .iter()
            .any(|diagnostic| diagnostic.message().contains("main")),
        "{:?}",
        missing.diagnostics().items()
    );
}
