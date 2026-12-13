use std::fs;

use gugu_compiler::{PackageFiles, Project};

use super::validate_publish_manifest;

fn fixture(fields: &str) -> (tempfile::TempDir, Project, PackageFiles) {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("src")).unwrap();
    fs::write(root.path().join("src/lib.gg"), "").unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        format!("[package]\nname = \"demo\"\n{fields}\n"),
    )
    .unwrap();
    let project = Project::discover(root.path()).unwrap();
    let files = PackageFiles::from_directory(root.path()).unwrap();
    (root, project, files)
}

#[test]
fn publishing_requires_an_explicit_complete_registry_identity() {
    for (fields, missing) in [
        ("publish = true\nversion = \"1.0.0\"", "owner"),
        ("publish = true\nowner = \"acme\"", "version"),
        (
            "publish = true\nowner = \"acme\"\nversion = \"1.0\"",
            "version",
        ),
        (
            "publish = false\nowner = \"acme\"\nversion = \"1.0.0\"",
            "publish",
        ),
    ] {
        let (_root, project, files) = fixture(fields);
        let error =
            validate_publish_manifest(project.current_package().unwrap(), &files).unwrap_err();
        assert!(error.contains(missing), "{error}");
    }
}

#[test]
fn validation_reads_the_archived_manifest_and_checks_the_selected_package() {
    let fields = "publish = true\nowner = \"acme\"\nversion = \"0.0.0\"";
    let (root, project, files) = fixture(fields);
    let package = project.current_package().unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        "[package]\nname = \"changed\"\n",
    )
    .unwrap();
    assert_eq!(
        validate_publish_manifest(package, &files).unwrap(),
        "acme/demo@0.0.0"
    );
    let (_other, _project, changed) = fixture(&fields.replace("acme", "other"));
    assert!(
        validate_publish_manifest(package, &changed)
            .unwrap_err()
            .contains("身份不一致")
    );
}
