use std::fs;

use tempfile::TempDir;

use super::super::{Project, support::package};

#[test]
fn explicit_package_names_preserve_qualified_selection_and_ambiguity() {
    let workspace = TempDir::new().unwrap();
    fs::write(
        workspace.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"front\", \"back\", \"plain\", \"tools\"]\n",
    )
    .unwrap();
    for (dir, name, owner_line) in [
        ("front", "app", "owner = \"acme\"\n"),
        ("back", "app", "owner = \"acme-tools\"\n"),
        ("plain", "helper", ""),
        ("tools", "kit", "owner = \"acme\"\n"),
    ] {
        package(
            &workspace,
            dir,
            &format!("[package]\nname = \"{name}\"\n{owner_line}"),
            &[("src/lib.gg", "")],
        );
    }
    let project = Project::discover(workspace.path()).unwrap();
    for (requested, selected) in [
        ("acme/app", "acme/app"),
        ("acme-tools/app", "acme-tools/app"),
        ("helper", "helper"),
        ("kit", "acme/kit"),
    ] {
        let packages = project.select_packages(Some(requested), false).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].package_name(), selected);
        assert!(packages[0].has_package_name(selected));
    }
    assert_eq!(
        project.select_packages(Some("app"), false).unwrap_err(),
        crate::ProjectError::AmbiguousPackage {
            requested: "app".to_owned(),
        },
    );
    for missing in ["front", "acme/helper", "acme-tools/kit"] {
        assert_eq!(
            project.select_packages(Some(missing), false).unwrap_err(),
            crate::ProjectError::PackageSelection {
                requested: missing.to_owned()
            },
        );
    }
}

#[test]
fn workspace_package_fields_are_explicit_and_archives_keep_the_resolved_values() {
    let root = TempDir::new().unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        r#"
[workspace]
members = ["app", "local"]
[workspace.package]
owner = "acme"
version = "1.2.3"
authors = ["Team"]
license = "MIT"
publish = true
"#,
    )
    .unwrap();
    let source = r#"
[package]
name = "app"
owner.workspace = true
version = { workspace = true }
authors.workspace = true
license = "Apache-2.0"
"#;
    let app = package(&root, "app", source, &[("src/lib.gg", "")]);
    package(
        &root,
        "local",
        "[package]\nname = \"local\"\n",
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(&app).unwrap();
    let member = project.current_package().unwrap();
    assert_eq!(member.package_name(), "acme/app");
    assert_eq!(member.version(), "1.2.3");
    let local = project.select_packages(Some("local"), false).unwrap()[0];
    assert_eq!(local.owner(), None);
    assert_eq!(local.version(), "0.0.0");
    let files =
        crate::PackageFiles::collect_for_archive(project.workspace(), member, |_| true).unwrap();
    let text = std::str::from_utf8(&files.files()["gugu.toml"]).unwrap();
    let document: toml::Value = toml::from_str(text).unwrap();
    let fields = &document["package"];
    assert_eq!(fields["owner"].as_str(), Some("acme"));
    assert_eq!(fields["version"].as_str(), Some("1.2.3"));
    assert_eq!(fields["authors"][0].as_str(), Some("Team"));
    assert_eq!(fields["license"].as_str(), Some("Apache-2.0"));
    assert!(fields.get("publish").is_none());
    assert_eq!(fs::read_to_string(app.join("gugu.toml")).unwrap(), source);
}

#[test]
fn root_package_can_select_its_own_workspace_defaults() {
    let root = TempDir::new().unwrap();
    let dir = package(
        &root,
        ".",
        "[package]\nname = \"root\"\nowner.workspace = true\n[workspace.package]\nowner = \"acme\"\n",
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(dir).unwrap();
    assert_eq!(
        project.current_package().unwrap().package_name(),
        "acme/root"
    );
}

#[test]
fn package_inheritance_rejects_missing_fields_malformed_markers_and_publication_flags() {
    let root = TempDir::new().unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"app\"]\n[workspace.package]\nversion = 12\npublish = true\n",
    )
    .unwrap();
    for entry in [
        "owner.workspace = true",
        "version.workspace = true",
        "license.workspace = false",
        "description = { workspace = true, value = \"extra\" }",
        "publish.workspace = true",
    ] {
        let member = package(
            &root,
            "app",
            &format!("[package]\nname = \"app\"\n{entry}\n"),
            &[("src/lib.gg", "")],
        );
        let error = Project::discover(member).unwrap_err();
        assert!(
            matches!(error, crate::ProjectError::InvalidManifest { .. }),
            "{entry}: {error}"
        );
    }
}

#[test]
fn virtual_workspace_resolves_members_globs_and_defaults() {
    let root = TempDir::new().expect("tempdir");
    fs::write(
        root.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"packages/*\", \"tools/*\"]\nexclude = \
             [\"packages/legacy\"]\ndefault-members = [\"packages/app\"]\n",
    )
    .expect("write workspace manifest");
    let app = package(
        &root,
        "packages/app",
        "[package]\nname = \"app\"\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    let lib = package(
        &root,
        "packages/lib",
        "[package]\nname = \"lib\"\n",
        &[("src/lib.gg", "fn util() {}\n")],
    );
    package(
        &root,
        "packages/legacy",
        "[package]\nname = \"legacy\"\n",
        &[("src/lib.gg", "fn old() {}\n")],
    );
    let codegen = package(
        &root,
        "tools/codegen",
        "[package]\nname = \"codegen\"\n",
        &[("src/lib.gg", "fn gen() {}\n")],
    );

    // 从 workspace 根构建：default-members 只选 app。
    let project = Project::discover(root.path()).expect("workspace discovers");
    assert_eq!(
        project.workspace().root(),
        fs::canonicalize(root.path())
            .expect("canonicalize root")
            .as_path()
    );
    assert!(project.current_package().is_none());
    assert_eq!(
        project.workspace().default_members(),
        std::slice::from_ref(&app)
    );
    assert_eq!(project.packages().len(), 3);
    let defaults = project
        .select_packages(None, false)
        .expect("default packages");
    assert_eq!(defaults.len(), 1);
    assert_eq!(defaults[0].root(), app);

    // --workspace 覆盖 default-members，但 exclude 仍然生效。
    let whole = project
        .select_packages(None, true)
        .expect("whole workspace");
    let mut roots = whole
        .iter()
        .map(|package| package.root().to_path_buf())
        .collect::<Vec<_>>();
    roots.sort();
    assert_eq!(roots, vec![app.clone(), lib.clone(), codegen.clone()]);

    // 从成员目录构建：当前 package 定位到 lib，不再使用 default-members。
    let from_member = Project::discover(&lib).expect("member project discovers");
    assert_eq!(
        from_member
            .current_package()
            .expect("member current")
            .root(),
        lib
    );
    let member_defaults = from_member
        .select_packages(None, false)
        .expect("member selection");
    assert_eq!(member_defaults.len(), 1);
    assert_eq!(member_defaults[0].root(), lib);
}

#[test]
fn component_stars_match_ordinary_text_even_when_it_contains_stars() {
    for (pattern, name, expected) in [
        ("*", "*alpha", true),
        ("a*b", "a*middleb", true),
        ("a*b", "a**b", true),
        ("*app*", "*app*", true),
        ("*app*", "*newapp-extra", true),
        ("茶*叶", "茶*🍊叶", true),
        ("a*b", "ab", true),
        ("a*b", "a*b-extra", false),
        ("a*b", "A*b", false),
        ("app", "*app", false),
    ] {
        assert_eq!(
            super::wildcard_component(pattern, name),
            expected,
            "{pattern} / {name}"
        );
    }
}

#[test]
fn pattern_components_borrow_the_manifest_text_without_changing_its_parts() {
    let pattern = String::from("应用/**/**/包*/**/命令");
    let parts = super::split_pattern(&pattern).unwrap();
    assert_eq!(parts, ["应用", "**", "包*", "**", "命令"]);
    let offsets = [
        0,
        "应用/".len(),
        "应用/**/**/".len(),
        "应用/**/**/包*/".len(),
        "应用/**/**/包*/**/".len(),
    ];
    for (part, offset) in parts.iter().zip(offsets) {
        assert_eq!(part.as_ptr(), pattern[offset..].as_ptr());
    }
    for invalid in ["", "apps/", "apps//tool", "apps/./tool"] {
        assert!(super::split_pattern(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn recursive_components_emit_each_matching_directory_once() {
    let root = TempDir::new().unwrap();
    for name in ["app", "other/app", "pkg/a/pkg/app", "pkg/b/app"] {
        fs::create_dir_all(root.path().join("apps").join(name)).unwrap();
    }
    let mut directories = super::WorkspaceDirectories::new(root.path());
    for (pattern, expected) in [
        ("apps/**/pkg/**/app", vec!["pkg/a/pkg/app", "pkg/b/app"]),
        (
            "apps/**/**/app",
            vec!["app", "other/app", "pkg/a/pkg/app", "pkg/b/app"],
        ),
        ("apps/**/pkg/**/pkg/**/app", vec!["pkg/a/pkg/app"]),
        ("apps/**/*/*/**/app", vec!["pkg/a/pkg/app", "pkg/b/app"]),
        (
            "apps/**/*/**/app",
            vec!["other/app", "pkg/a/pkg/app", "pkg/b/app"],
        ),
        (
            "apps/**/pkg/**",
            vec![
                "pkg",
                "pkg/a",
                "pkg/a/pkg",
                "pkg/a/pkg/app",
                "pkg/b",
                "pkg/b/app",
            ],
        ),
        ("apps/**/pkg/*/app", vec!["pkg/b/app"]),
    ] {
        let matched = super::expand_directory_pattern(&mut directories, pattern).unwrap();
        let paths: Vec<_> = expected
            .iter()
            .map(|name| root.path().join("apps").join(name))
            .collect();
        assert_eq!(matched, paths, "{pattern}");
    }
}

#[test]
fn glob_results_use_complete_relative_paths_before_member_validation() {
    let root = TempDir::new().unwrap();
    for name in ["a/bad", "a-b/bad", "a.b/bad", "a_2/bad"] {
        fs::create_dir_all(root.path().join(name)).unwrap();
    }
    let mut directories = super::WorkspaceDirectories::new(root.path());
    let matched = super::expand_directory_pattern(&mut directories, "**/bad").unwrap();
    let expected: Vec<_> = ["a-b/bad", "a.b/bad", "a/bad", "a_2/bad"]
        .iter()
        .map(|name| root.path().join(name))
        .collect();
    assert_eq!(matched, expected);
}

#[test]
fn invalid_glob_members_and_defaults_report_first_normalized_path() {
    let root = TempDir::new().unwrap();
    package(
        &root,
        "valid",
        "[package]\nname = \"valid\"\n",
        &[("src/lib.gg", "")],
    );
    for name in ["a/bad", "a-b/bad"] {
        fs::create_dir_all(root.path().join(name)).unwrap();
    }
    for (manifest, expected) in [
        ("[workspace]\nmembers = [\"**/bad\"]\n", "a-b/bad"),
        (
            "[workspace]\nmembers = [\"valid\"]\ndefault-members = [\"**/bad\"]\n",
            "a-b/bad",
        ),
        ("[workspace]\nmembers = [\"a/bad\", \"**/bad\"]\n", "a/bad"),
        (
            "[workspace]\nmembers = [\"valid\"]\ndefault-members = [\"a/bad\", \"**/bad\"]\n",
            "a/bad",
        ),
        (
            "[workspace]\nmembers = [\"**/bad\"]\nexclude = [\"a-b/bad\"]\n",
            "a/bad",
        ),
    ] {
        fs::write(root.path().join("gugu.toml"), manifest).unwrap();
        let error = Project::discover(root.path()).unwrap_err();
        let super::ProjectError::WorkspaceMember { path, .. } = error else {
            panic!("expected invalid workspace member: {error:?}");
        };
        assert_eq!(path, fs::canonicalize(root.path()).unwrap().join(expected));
    }
}

#[test]
fn member_patterns_share_directory_names_only_during_one_discovery() {
    let root = TempDir::new().unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        r#"
[workspace]
members = ["packages/*", "packages/app"]
exclude = ["packages/legacy"]
default-members = ["packages/**/app", "packages/*pp"]
"#,
    )
    .unwrap();
    package(
        &root,
        "packages/app",
        "[package]\nname = \"app\"\n",
        &[("src/lib.gg", "")],
    );
    fs::create_dir(root.path().join("packages/legacy")).unwrap();
    fs::write(root.path().join("packages/not_a_directory"), "").unwrap();
    let project = Project::discover(root.path()).unwrap();
    assert_eq!(project.packages().len(), 1);
    assert_eq!(project.workspace().default_members().len(), 1);

    let mut directories = super::WorkspaceDirectories::new(root.path());
    let apps = super::expand_directory_pattern(&mut directories, "packages/*pp").unwrap();
    assert!(super::expand_directory_pattern(&mut directories, "packages/APP").is_err());
    package(
        &root,
        "packages/橘子",
        "[package]\nname = \"orange\"\n",
        &[("src/lib.gg", "")],
    );
    assert_eq!(
        super::expand_directory_pattern(&mut directories, "packages/app").unwrap(),
        apps
    );
    assert!(super::expand_directory_pattern(&mut directories, "packages/橘子").is_err());

    let refreshed = Project::discover(root.path()).unwrap();
    let names: Vec<_> = refreshed.packages().iter().map(|p| p.name()).collect();
    assert_eq!(names, ["app", "orange"]);
    assert_eq!(
        refreshed.workspace().default_members(),
        project.workspace().default_members()
    );
}

#[test]
fn workspace_packages_sort_by_complete_relative_paths_from_root_and_member() {
    let root = TempDir::new().unwrap();
    package(
        &root,
        ".",
        "[package]\nname = \"root\"\n\n[workspace]\nmembers = [\"tools/*\", \"a/*\", \"a_tail\", \"a.b\", \"a-b\", \"a/b\"]\n",
        &[("src/lib.gg", "")],
    );
    for (dir, name) in [
        ("a/b", "nested"),
        ("tools/橘子", "orange"),
        ("a.b", "dotted"),
        ("a_tail", "tail"),
        ("a-b", "flat"),
        ("tools/核对", "checkup"),
    ] {
        package(
            &root,
            dir,
            &format!("[package]\nname = \"{name}\"\n"),
            &[("src/lib.gg", "")],
        );
    }
    let expected = [
        "root", "flat", "dotted", "nested", "tail", "checkup", "orange",
    ];
    for start in [root.path().to_path_buf(), root.path().join("a/b")] {
        let project = Project::discover(start).unwrap();
        let packages: Vec<_> = project
            .packages()
            .iter()
            .map(|package| package.name())
            .collect();
        assert_eq!(packages, expected);
        let selected = project.select_packages(None, true).unwrap();
        let names: Vec<_> = selected.iter().map(|package| package.name()).collect();
        assert_eq!(names, expected);
    }
}

#[test]
fn workspace_sort_keys_keep_normalized_separators_and_component_text() {
    let root = std::path::Path::new("workspace");
    for (path, expected) in [
        ("workspace", ""),
        ("workspace/a-b", "a-b"),
        ("workspace/a//./b", "a/b"),
        ("workspace/茶/叶", "茶/叶"),
        ("sibling/nested", "sibling/nested"),
    ] {
        assert_eq!(
            super::relative_path(root, std::path::Path::new(path)),
            expected
        );
    }
}

#[test]
fn default_members_preserve_workspace_path_order_across_nested_directories() {
    let root = TempDir::new().unwrap();
    let write_manifest = |patterns: &str| {
        fs::write(
            root.path().join("gugu.toml"),
            format!(
                "[workspace]\nmembers = [\"a/*\", \"a-b\", \"other\"]\ndefault-members = [{patterns}]\n"
            ),
        )
        .unwrap();
    };
    for (path, name) in [("a/b", "nested"), ("other", "other"), ("a-b", "flat")] {
        package(
            &root,
            path,
            &format!("[package]\nname = \"{name}\"\n"),
            &[("src/lib.gg", "")],
        );
    }
    write_manifest(r#""a/*", "a-b", "a/b""#);
    let project = Project::discover(root.path()).unwrap();
    let defaults = project.select_packages(None, false).unwrap();
    let names: Vec<_> = defaults.iter().map(|package| package.name()).collect();
    assert_eq!(names, ["flat", "nested"]);
    assert_eq!(
        project.workspace().default_members(),
        [defaults[0].root(), defaults[1].root()]
    );
    write_manifest(r#""a""#);
    assert!(matches!(
        Project::discover(root.path()),
        Err(crate::ProjectError::WorkspaceMember { .. })
    ));
}

#[test]
fn root_package_workspace_selects_root_package() {
    let root = TempDir::new().expect("tempdir");
    let package_root = package(
        &root,
        ".",
        "[package]\nname = \"root\"\n\n[workspace]\nmembers = [\"sub\"]\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("sub/gugu.toml", "[package]\nname = \"sub\"\n"),
            ("sub/src/lib.gg", "fn s() {}\n"),
        ],
    );

    let project = Project::discover(&package_root).expect("root workspace discovers");
    assert_eq!(project.packages().len(), 2);
    let selected = project
        .select_packages(None, false)
        .expect("root selection");
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].name(), "root");
}

#[test]
fn root_started_default_members_override_root_package() {
    let root = TempDir::new().expect("tempdir");
    let package_root = package(
        &root,
        ".",
        "[package]\nname = \"root\"\n\n[workspace]\nmembers = [\"sub\"]\ndefault-members = \
             [\"sub\"]\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("sub/gugu.toml", "[package]\nname = \"sub\"\n"),
            ("sub/src/lib.gg", "fn s() {}\n"),
        ],
    );

    // 根启动：default-members 优先于根 package。
    let project = Project::discover(&package_root).expect("root workspace discovers");
    let selected = project
        .select_packages(None, false)
        .expect("default selection");
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].name(), "sub");
}

#[test]
fn member_started_workspace_sees_root_package_for_whole_workspace() {
    let root = TempDir::new().expect("tempdir");
    let package_root = package(
        &root,
        ".",
        "[package]\nname = \"root\"\n\n[workspace]\nmembers = [\"sub\"]\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("sub/gugu.toml", "[package]\nname = \"sub\"\n"),
            ("sub/src/lib.gg", "fn s() {}\n"),
        ],
    );
    let sub = package_root.join("sub");

    // 成员目录启动：--workspace 必须包含根 package。
    let project = Project::discover(&sub).expect("member project discovers");
    let names = project
        .select_packages(None, true)
        .expect("whole workspace")
        .iter()
        .map(|package| package.name().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["root".to_owned(), "sub".to_owned()]);
    // 无 --workspace 时只选当前 package。
    let current = project
        .select_packages(None, false)
        .expect("current selection");
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].name(), "sub");
}

#[test]
fn workspace_exclude_allows_nonexistent_directory() {
    let root = TempDir::new().expect("tempdir");
    let package_root = package(
        &root,
        ".",
        "[package]\nname = \"root\"\n\n[workspace]\nmembers = [\"sub\"]\nexclude = [\"nonexistent\"]\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("sub/gugu.toml", "[package]\nname = \"sub\"\n"),
            ("sub/src/lib.gg", "fn s() {}\n"),
        ],
    );
    let project = Project::discover(&package_root).expect("discover with nonexistent exclude");
    assert_eq!(project.packages().len(), 2);
}
