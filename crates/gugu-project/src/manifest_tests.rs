use std::fs;

use tempfile::TempDir;

use super::super::{Project, support::package};
use super::*;

#[test]
fn discovery_checks_the_effective_package_version_not_dependency_requirements() {
    let root = TempDir::new().unwrap();
    for (version, valid) in [
        ("", false),
        ("1.2", false),
        ("01.2.3", false),
        ("1.2.3-rc.01", false),
        ("1.2.3+", false),
        ("1.2.3-rc.1+009", true),
    ] {
        fs::write(
            root.path().join("gugu.toml"),
            format!("[workspace]\nmembers=[\"app\"]\n[workspace.package]\nversion={version:?}\n"),
        )
        .unwrap();
        for field in [
            format!("version = {version:?}"),
            "version.workspace = true".into(),
        ] {
            let app = package(
                &root,
                "app",
                &format!(
                    "[package]\nname=\"app\"\n{field}\n[dependencies]\n\"acme/lib\"=\"1.2\"\n"
                ),
                &[("src/lib.gg", "")],
            );
            let result = Project::discover(&app);
            if valid {
                let project = result.unwrap();
                assert_eq!(project.current_package().unwrap().version(), version);
                assert_eq!(project.dependency_specs().unwrap().len(), 1);
            } else {
                let error = result.expect_err(&field);
                assert!(
                    matches!(
                        &error,
                        ProjectError::InvalidManifest { path, message }
                        if path == &app.join("gugu.toml") && message.contains("[package].version")
                    ),
                    "{field}: {error}"
                );
            }
        }
    }
}

#[test]
fn rejects_invalid_feature_names_even_before_activation() {
    let root = TempDir::new().unwrap();
    for (declaration, field) in [
        ("[features]\n\"\"=[]", "[features]"),
        ("[features]\nFast=[]", "[features]"),
        ("[features]\n\"中文\"=[]", "[features]"),
        ("[features]\nweb=[\"-tls\"]", "web"),
        ("[features]\nweb=[\"HTTP/tls_\"]", "web"),
        ("[features]\nweb=[\"HTTP/tls/nested\"]", "web"),
        (
            "[[bin]]\npath=\"src/main.gg\"\nrequired-features=[\"_fast\"]",
            "required-features",
        ),
        (
            "[dependencies]\nHTTP={package=\"acme/http\", optional=true}",
            "HTTP",
        ),
        (
            "[build.dependencies]\nhttp={features=[\"tls\", \"tls-\"]}",
            "features",
        ),
    ] {
        let app = package(
            &root,
            "app",
            &format!("[package]\nname=\"app\"\nauto-bins=false\n{declaration}\n"),
            &[("src/main.gg", "fn main() {}\n")],
        );
        let result = Project::discover(app).and_then(|project| project.dependency_specs());
        let error = result.expect_err(declaration).to_string();
        assert!(
            error.contains("feature 名") && error.contains(field),
            "{error}"
        );
    }
}

#[test]
fn feature_references_keep_aliases_distinct_from_names() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        r#"
[package]
name = "app"
[dependencies]
HTTP = {package = "acme/http", optional = true, features = ["async-2"]}
[features]
"3d" = ["fast_mode"]
fast_mode = ["dep:HTTP", "HTTP/tls-2"]
"#,
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    assert_eq!(
        project.current_package().unwrap().declared_features(),
        ["3d", "default", "fast_mode"]
    );
    assert_eq!(project.dependency_specs().unwrap()[0].alias, "HTTP");
}

#[test]
fn rejects_std_package_and_std_dependency() {
    let root = TempDir::new().expect("tempdir");
    let std_package = package(
        &root,
        "std-pkg",
        "[package]\nname = \"std\"\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    assert!(matches!(
        Project::discover(&std_package),
        Err(ProjectError::InvalidManifest { .. })
    ));

    let std_dep = package(
        &root,
        "std-dep",
        "[package]\nname = \"app\"\n\n[dependencies]\nstd = \"1\"\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    assert!(matches!(
        Project::discover(&std_dep),
        Err(ProjectError::InvalidManifest { .. })
    ));
}

#[test]
fn rejects_unknown_manifest_field_and_missing_manifest() {
    let root = TempDir::new().expect("tempdir");
    let unknown = package(
        &root,
        "unknown-field",
        "[package]\nname = \"app\"\nnot-a-field = true\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    assert!(matches!(
        Project::discover(&unknown),
        Err(ProjectError::InvalidManifest { .. })
    ));

    // 没有任何 gugu.toml 的已存在目录无法发现清单；不存在路径属于 Io 失败。
    let empty = root.path().join("nowhere");
    fs::create_dir(&empty).expect("create empty dir");
    assert!(matches!(
        Project::discover(&empty),
        Err(ProjectError::ManifestNotFound { .. })
    ));
    assert!(matches!(
        Project::discover(root.path().join("missing")),
        Err(ProjectError::Io { .. })
    ));
}
