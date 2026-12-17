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
fn project_construction_reuses_loaded_manifests_but_discovery_refreshes_them() {
    let dir = TempDir::new().unwrap();
    let root = package(
        &dir,
        "root",
        "[package]\nname = \"root\"\nversion.workspace = true\n[workspace]\nmembers = [\"app\"]\n[workspace.package]\nversion = \"1.2.3\"\n",
        &[("src/lib.gg", "")],
    );
    let app = package(
        &dir,
        "root/app",
        "[package]\nname = \"app\"\nversion.workspace = true\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    let path = app.join("gugu.toml");
    let local = read_manifest(&path).unwrap();
    let (outer, workspace) = find_workspace_parent(&path, &local).unwrap().unwrap();
    assert_eq!(outer, root.join("gugu.toml"));
    assert!(find_workspace_parent(&outer, &workspace).unwrap().is_none());

    // 在两个阶段之间改写清单，不使用竞态或依赖时间戳。当前构造仍消费原有元数据。
    fs::write(&outer, "[package]\nname = \"new-root\"\n[workspace]\nmembers = [\"app\"]\n[workspace.package]\nversion = \"2.0.0\"\n").unwrap();
    fs::write(
        &path,
        "[package]\nname = \"new-app\"\nversion.workspace = true\n",
    )
    .unwrap();
    let saved = Project::from_manifests(&app, path, &local, outer, &workspace).unwrap();
    assert_eq!(saved.current_package().unwrap().name(), "app");
    assert_eq!(saved.packages().len(), 2);
    assert_eq!(saved.packages()[0].name(), "root");
    assert!(saved.packages().iter().all(|p| p.version() == "1.2.3"));
    let fresh = Project::discover(&app).unwrap();
    assert_eq!(fresh.packages()[0].name(), "new-root");
    let current = fresh.current_package().unwrap();
    assert_eq!((current.name(), current.version()), ("new-app", "2.0.0"));
}

fn write_inheriting_members(dir: &TempDir) {
    for (path, name) in [
        ("app", "app"),
        ("libs/a", "a"),
        ("libs/a/child", "child"),
        ("inner/b", "b"),
    ] {
        package(
            dir,
            path,
            &format!("[package]\nname = {name:?}\nversion.workspace = true\n"),
            &[("src/lib.gg", "")],
        );
    }
    package(
        dir,
        "inner",
        "[package]\nname = \"inner\"\nversion.workspace = true\n[workspace]\nmembers = [\"b\"]\n[workspace.package]\nversion = \"9.0.0\"\n",
        &[("src/lib.gg", "")],
    );
}

fn write_workspace_version(root_path: &Path, version: &str) {
    fs::write(
        root_path,
        format!(
            "[workspace]\nmembers = [\"app\", \"libs/a\", \"libs/a/child\", \"inner\", \"inner/b\"]\n[workspace.package]\nversion = {version:?}\n"
        ),
    )
    .unwrap();
}

#[test]
fn sibling_inheritance_reuses_the_root_snapshot_but_respects_nearer_workspaces() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let root_path = root.join("gugu.toml");
    write_workspace_version(&root_path, "1.2.3");
    write_inheriting_members(&dir);

    let app = root.join("app");
    let local_path = app.join("gugu.toml");
    let local = read_manifest(&local_path).unwrap();
    let outer = read_manifest(&root_path).unwrap();
    write_workspace_version(&root_path, "2.0.0");
    let saved =
        Project::from_manifests(&app, local_path, &local, root_path.clone(), &outer).unwrap();
    let from_root =
        Project::from_manifests(&root, root_path.clone(), &outer, root_path, &outer).unwrap();
    let versions = |project: &Project| {
        project
            .packages()
            .iter()
            .map(|p| format!("{}@{}", p.name(), p.version()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        versions(&saved),
        [
            "app@1.2.3",
            "inner@9.0.0",
            "b@9.0.0",
            "a@1.2.3",
            "child@1.2.3"
        ]
    );
    assert_eq!(versions(&from_root), versions(&saved));
    let fresh = Project::discover(&root).unwrap();
    assert_eq!(
        versions(&fresh),
        [
            "app@2.0.0",
            "inner@9.0.0",
            "b@9.0.0",
            "a@2.0.0",
            "child@2.0.0"
        ]
    );
    assert_eq!(
        versions(&Project::discover(&app).unwrap()),
        versions(&fresh)
    );
}

#[test]
fn discovery_uses_the_nearest_member_from_its_source_file_or_directory() {
    let root = TempDir::new().unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"app\"]\n",
    )
    .unwrap();
    let app = package(
        &root,
        "app",
        "[package]\nname = \"app\"\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    let parent = fs::canonicalize(root.path()).unwrap();
    for start in [app.join("src"), app.join("src/main.gg")] {
        let project = Project::discover(start).unwrap();
        assert_eq!(project.workspace().root(), parent);
        assert_eq!(project.current_package().unwrap().root(), app);
    }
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
    let empty = root.path().join("无清单 目录").join("nested");
    fs::create_dir_all(&empty).expect("create empty dir");
    let source = empty.join("main.gg");
    fs::write(&source, "fn main() {}\n").expect("write source");
    let start = fs::canonicalize(&empty).unwrap();
    for path in [&empty, &source] {
        let error = Project::discover(path).unwrap_err();
        assert_eq!(
            error,
            ProjectError::ManifestNotFound {
                start: start.clone()
            }
        );
        assert_eq!(
            error.to_string(),
            format!("从 `{}` 向父目录未找到 gugu.toml", start.display())
        );
    }
    assert!(matches!(
        Project::discover(root.path().join("missing")),
        Err(ProjectError::Io { .. })
    ));
}
