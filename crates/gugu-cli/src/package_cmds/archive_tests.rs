use super::*;

#[test]
fn overlapping_target_directory_preserves_manifest_and_sources() {
    for dir in ["src", "."] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("gugu.toml"), "[package]\nname = \"core\"\n").unwrap();
        fs::write(root.join("src/lib.gg"), "").unwrap();
        let project = Project::discover(root).unwrap();
        let package = project.current_package().unwrap();
        let options = GlobalArgs {
            target_dir: Some(root.join(dir)),
            ..GlobalArgs::default()
        };
        let expected = collect_archive_files(&project, package, &options).unwrap();
        assert_eq!(expected.files().len(), 2);
        assert!(expected.files().contains_key("gugu.toml"));
        assert!(expected.files().contains_key("src/lib.gg"));
        package_report(&project, package, false, &options).unwrap();
        assert_eq!(
            collect_archive_files(&project, package, &options).unwrap(),
            expected
        );
    }
}

#[test]
fn package_checksum_ignores_the_configured_cache_not_same_named_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("docs/cache")).unwrap();
    fs::create_dir_all(root.join("cache-old")).unwrap();
    fs::write(root.join("src/lib.gg"), "").unwrap();
    fs::write(root.join("docs/cache/README.md"), "docs").unwrap();
    fs::write(root.join("cache-old/notes.md"), "notes").unwrap();
    fs::write(
        root.join("gugu.toml"),
        "[package]\nname = \"demo\"\ninclude = [\"**\"]\n",
    )
    .unwrap();
    let project = Project::discover(root).unwrap();
    let package = project.current_package().unwrap();
    let collect = |cache| {
        collect_archive_files(
            &project,
            package,
            &GlobalArgs {
                cache_dir: Some(root.join(cache)),
                ..GlobalArgs::default()
            },
        )
        .unwrap()
    };
    let original = collect("cache");
    assert_eq!(original.files().len(), 4);
    fs::create_dir_all(root.join("cache/generated")).unwrap();
    fs::write(root.join("cache/generated/code.gg"), "generated").unwrap();
    fs::write(root.join("cache/index.toml"), "cache").unwrap();
    assert_eq!(collect("src/../cache"), original);
    assert!(collect("src").files().contains_key("src/lib.gg"));
    assert!(collect(".").files().contains_key("gugu.toml"));
}

#[test]
fn custom_output_is_not_an_input_to_the_next_archive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("out-extra")).unwrap();
    fs::write(root.join("out-extra/guide.md"), "guide").unwrap();
    fs::write(root.join("src/lib.gg"), "").unwrap();
    fs::write(
        root.join("gugu.toml"),
        "[package]\nname = \"core\"\ninclude = [\"**\"]\n",
    )
    .unwrap();
    let project = Project::discover(root).unwrap();
    let package = project.current_package().unwrap();
    let options = GlobalArgs {
        target_dir: Some(root.join("out")),
        ..GlobalArgs::default()
    };
    let expected = collect_archive_files(&project, package, &options).unwrap();
    assert_eq!(expected.files().len(), 3);
    assert!(!root.join("out").exists());
    package_report(&project, package, false, &options).unwrap();
    fs::write(root.join("out/generated.txt"), "artifact").unwrap();
    assert_eq!(
        collect_archive_files(&project, package, &options).unwrap(),
        expected
    );
    assert_eq!(
        package_report(&project, package, true, &options)
            .unwrap()
            .unwrap(),
        "gugu.toml\nout-extra/guide.md\nsrc/lib.gg"
    );
}

#[test]
fn root_archive_excludes_nested_packages_and_can_be_opened_on_its_own() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for name in ["", "members/core", "docs/standalone"] {
        let dir = root.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.gg"), "//! Library.\n").unwrap();
        fs::write(dir.join("gugu.toml"), "[package]\nname = \"core\"\n").unwrap();
    }
    let original = "[package]\nname = \"root\"\ninclude = [\"**\"]\n[workspace]\nmembers = [\"members/core\"]\n";
    fs::write(root.join("gugu.toml"), original).unwrap();
    fs::write(root.join("build.gg"), "fn main() {}\n").unwrap();
    fs::write(root.join("docs/README.md"), "parent").unwrap();
    fs::write(root.join("members/core/README.md"), "child").unwrap();
    let project = Project::discover(root).unwrap();
    let package = project.current_package().unwrap();
    let files = collect_archive_files(&project, package, &GlobalArgs::default()).unwrap();
    assert_eq!(
        files.files().keys().map(String::as_str).collect::<Vec<_>>(),
        ["build.gg", "docs/README.md", "gugu.toml", "src/lib.gg"]
    );
    assert_eq!(
        fs::read_to_string(root.join("gugu.toml")).unwrap(),
        original
    );
    let extracted = tempfile::tempdir().unwrap();
    for (relative, bytes) in files.files() {
        let path = extracted.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let standalone = Project::discover(extracted.path()).unwrap();
    assert_eq!(standalone.packages().len(), 1);
    assert_eq!(standalone.packages()[0].name(), "root");
}

#[test]
fn archive_expands_workspace_dependencies_and_retains_registry_fallbacks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(app.join("src/lib.gg"), "").unwrap();
    fs::write(
        root.join("gugu.toml"),
        r#"
[workspace]
members = ["app"]
[workspace.dependencies]
core = { package = "acme/core", path = "../core", version = "~1.2", features = ["base"] }
"acme/json" = "1.0"
"#,
    )
    .unwrap();
    let original = r#"
[package]
name = "app"
[dependencies]
core = { workspace = true, features = ["simd"] }
[test-dependencies]
"acme/json" = { workspace = true, default-features = false }
[target.'cfg(target_os = "linux")'.dependencies]
native = { path = "../native", version = "2" }
[build.dependencies]
local = { path = "../local" }
[build.target.'cfg(target_os = "linux")'.dependencies]
core = { workspace = true }
"#;
    fs::write(app.join("gugu.toml"), original).unwrap();
    let project = Project::discover(&app).unwrap();
    let package = project.current_package().unwrap();
    let files = collect_archive_files(&project, package, &GlobalArgs::default()).unwrap();
    let text = std::str::from_utf8(&files.files()["gugu.toml"]).unwrap();
    let doc: toml::Value = toml::from_str(text).unwrap();
    let core = &doc["dependencies"]["core"];
    assert_eq!(core["package"].as_str(), Some("acme/core"));
    assert_eq!(core["version"].as_str(), Some("~1.2"));
    assert_eq!(
        core["features"].as_array().unwrap(),
        &["base", "simd"].map(|s| toml::Value::String(s.into()))
    );
    let check = &doc["test-dependencies"]["acme/json"];
    assert_eq!(check["version"].as_str(), Some("1.0"));
    assert_eq!(check["default-features"].as_bool(), Some(false));
    assert!(!text.contains("workspace"));
    assert!(!text.contains("../core") && !text.contains("../native"));
    assert_eq!(
        doc["build"]["dependencies"]["local"]["path"].as_str(),
        Some("../local")
    );
    assert_eq!(fs::read_to_string(app.join("gugu.toml")).unwrap(), original);
}

#[test]
fn archive_skips_version_control_directories_without_hiding_ignore_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("gugu.toml"),
        "[package]\nname = \"app\"\ninclude = [\"**\"]\n",
    )
    .unwrap();
    let omitted = [
        ".git/index",
        ".hg/store/data",
        ".bzr/branch/name",
        "docs/.svn/entries",
        "src/.jj/repo/name.gg",
        "src/.pijul/config",
        "_darcs/index",
        "pkg/CVS/Entries",
    ];
    let kept = [
        ".gitignore",
        ".hgignore",
        "docs/.svn-guide/index.md",
        "pkg/CVS-guide/notes",
        "src/lib.gg",
    ];
    for path in omitted.iter().chain(&kept) {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "").unwrap();
    }
    let project = Project::discover(root).unwrap();
    let package = project.current_package().unwrap();
    let collect = || collect_archive_files(&project, package, &GlobalArgs::default()).unwrap();
    let files = collect();
    assert_eq!(files.files().len(), kept.len() + 1);
    assert!(files.files().contains_key("gugu.toml"));
    for path in kept {
        assert!(files.files().contains_key(path), "{path}");
    }
    for path in omitted {
        fs::write(root.join(path), "changed").unwrap();
    }
    assert_eq!(collect(), files);
}

#[test]
fn archive_protects_only_the_exact_declared_readme_including_inherited_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let member = root.join("core");
    fs::create_dir_all(member.join("src")).unwrap();
    fs::create_dir_all(member.join("docs")).unwrap();
    fs::write(member.join("src/lib.gg"), "").unwrap();
    fs::write(member.join("docs/说明.md"), "member").unwrap();
    fs::write(member.join("docs/draft.md"), "draft").unwrap();
    fs::write(
        root.join("gugu.toml"),
        r#"
[workspace]
members = ["core"]
[workspace.package]
readme = "./docs/说明.md"
"#,
    )
    .unwrap();
    fs::write(
        member.join("gugu.toml"),
        r#"
[package]
name = "core"
readme.workspace = true
include = ["src/**"]
exclude = ["docs"]
"#,
    )
    .unwrap();
    let project = Project::discover(&member).unwrap();
    let package = project.current_package().unwrap();
    let files = collect_archive_files(&project, package, &GlobalArgs::default()).unwrap();
    assert_eq!(files.files()["docs/说明.md"].as_slice(), b"member");
    assert!(!files.files().contains_key("docs/draft.md"));
    let options = GlobalArgs {
        target_dir: Some(member.join("docs")),
        ..GlobalArgs::default()
    };
    let error = collect_archive_files(&project, package, &options).unwrap_err();
    assert!(error.contains("readme"), "{error}");
}

#[test]
fn declared_readme_must_be_a_file_in_the_selected_archive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("src/lib.gg"), "").unwrap();
    fs::write(root.join("docs/gugu.toml"), "[package]\nname = \"docs\"\n").unwrap();
    fs::write(root.join("docs/README.md"), "child").unwrap();
    fs::write(root.join("gugu.lock"), "unchanged").unwrap();
    for path in [
        "missing.md",
        "src",
        "../README.md",
        "gugu.lock",
        "docs/README.md",
    ] {
        fs::write(
            root.join("gugu.toml"),
            format!("[package]\nname = \"app\"\nreadme = \"{path}\"\n"),
        )
        .unwrap();
        let project = Project::discover(root).unwrap();
        let package = project.current_package().unwrap();
        let error = collect_archive_files(&project, package, &GlobalArgs::default()).unwrap_err();
        assert!(
            error.contains("gugu.toml") && error.contains("readme") && error.contains(path),
            "{error}"
        );
        assert!(!root.join("target").exists());
    }
    assert_eq!(
        fs::read_to_string(root.join("gugu.lock")).unwrap(),
        "unchanged"
    );
}

#[test]
fn member_archive_uses_the_workspace_target_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let member = root.join("core");
    fs::create_dir_all(member.join("src")).unwrap();
    let workspace = "[workspace]\nmembers = [\"core\"]\n";
    fs::write(root.join("gugu.toml"), workspace).unwrap();
    fs::write(member.join("gugu.toml"), "[package]\nname = \"core\"\n").unwrap();
    fs::write(member.join("src/lib.gg"), "").unwrap();
    let project = Project::discover(&member).unwrap();
    let package = project.current_package().unwrap();
    package_report(&project, package, false, &GlobalArgs::default()).unwrap();
    assert!(root.join("target/package/core-0.0.0.tar.gz").is_file());
    assert!(!member.join("target").exists());
}

#[test]
fn target_in_a_nested_package_is_not_silently_omitted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("child/src")).unwrap();
    fs::write(
        root.join("gugu.toml"),
        "[package]\nname = \"outer\"\n[lib]\npath = \"child/src/lib.gg\"\n",
    )
    .unwrap();
    fs::write(
        root.join("child/gugu.toml"),
        "[package]\nname = \"child\"\n",
    )
    .unwrap();
    fs::write(root.join("child/src/lib.gg"), "").unwrap();
    let project = Project::discover(root).unwrap();
    let package = project.current_package().unwrap();
    let error = collect_archive_files(&project, package, &GlobalArgs::default()).unwrap_err();
    assert!(error.contains("target 入口"), "{error}");
    assert!(!root.join("target").exists());
}

#[test]
fn package_list_matches_archive_contents_without_writing_the_archive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(
        root.join("gugu.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\ninclude = [\"docs/**\"]\nexclude = [\"docs/draft.md\"]\n",
    ).unwrap();
    for path in ["src/lib.gg", "docs/说明.md", "docs/draft.md", "notes.txt"] {
        fs::write(root.join(path), "").unwrap();
    }
    let project = Project::discover(root).unwrap();
    let package = project.current_package().unwrap();
    let report = |list, format| {
        package_report(
            &project,
            package,
            list,
            &GlobalArgs {
                format: Some(format),
                quiet: true,
                ..GlobalArgs::default()
            },
        )
        .unwrap()
    };
    let expected = ["docs/说明.md", "gugu.toml", "src/lib.gg"];
    assert_eq!(
        report(true, OutputFormat::Text).unwrap(),
        expected.join("\n")
    );
    let json = report(true, OutputFormat::Json).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap(),
        json!({"reason": "package-list", "payload": { "files": expected }})
    );
    assert!(report(true, OutputFormat::JsonDiagnosticShort).is_none());
    assert!(!root.join("target").exists());
    assert!(report(false, OutputFormat::JsonDiagnosticShort).is_none());
    let file = fs::File::open(root.join("target/package/core-0.1.0.tar.gz")).unwrap();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let names = archive
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap().path_bytes().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, expected.map(str::as_bytes));
}

#[test]
fn local_archive_ignores_checkout_location_and_file_metadata() {
    use std::time::{Duration, UNIX_EPOCH};

    let temp = tempfile::tempdir().unwrap();
    let entries = [
        (
            "gugu.toml",
            "[package]\nname = \"portable-notes\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.gg", "//! Example library.\n"),
        ("README.md", "Portable notes\n"),
    ];
    let encode = |checkout: &Path, files: &[(&str, &str)], seconds: u64| {
        let stamp = UNIX_EPOCH + Duration::from_secs(seconds);
        for &(relative, content) in files {
            let path = checkout.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_times(fs::FileTimes::new().set_modified(stamp))
                .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if seconds == 946_684_800 { 0o640 } else { 0o744 };
                file.set_permissions(fs::Permissions::from_mode(mode))
                    .unwrap();
                assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, mode);
            }
            assert_eq!(file.metadata().unwrap().modified().unwrap(), stamp);
        }
        let project = Project::discover(checkout).unwrap();
        let package = project.current_package().unwrap();
        let files = collect_archive_files(&project, package, &GlobalArgs::default()).unwrap();
        archive_bytes(&files).unwrap()
    };
    let mut reversed = entries;
    reversed.reverse();
    let first = encode(&temp.path().join("first"), &entries, 946_684_800);
    let second = encode(&temp.path().join("second"), &reversed, 1_577_836_800);
    assert_eq!(first, second);

    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(first.as_slice()));
    let headers = archive
        .entries()
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let header = entry.header();
            (
                entry.path_bytes().into_owned(),
                header.mode().unwrap(),
                header.mtime().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        headers,
        ["README.md", "gugu.toml", "src/lib.gg"].map(|path| (path.as_bytes().to_vec(), 0o644, 0))
    );
}

#[test]
fn package_list_serializes_exact_paths_and_event_order() {
    let files = PackageFiles::new(
        ["src/lib.gg", "docs/说明 一.md", "docs/notes \"Q\".md"]
            .into_iter()
            .map(|path| (path.to_owned(), Vec::new()))
            .collect(),
    )
    .unwrap();
    assert_eq!(
        render_package_list(&files, OutputFormat::Json).unwrap(),
        r#"{"payload":{"files":["docs/notes \"Q\".md","docs/说明 一.md","src/lib.gg"]},"reason":"package-list"}"#
    );
    assert_eq!(
        render_package_list(&files, OutputFormat::Text).unwrap(),
        "docs/notes \"Q\".md\ndocs/说明 一.md\nsrc/lib.gg"
    );
    assert!(render_package_list(&files, OutputFormat::JsonDiagnosticShort).is_none());
}

#[test]
fn archive_globs_count_unicode_scalars_within_each_component() {
    for name in ["a", "é", "文", "🙂"] {
        assert!(glob_match("docs/?.md", &format!("docs/{name}.md")));
    }
    assert!(!glob_match("docs/?.md", "docs/说明.md"));
    assert!(!glob_match("docs/?.md", "docs/e\u{301}.md"));
    assert!(glob_match("docs/??.md", "docs/e\u{301}.md"));
    assert!(!glob_match("docs/?.md", "docs/zh/文.md"));
    assert!(glob_match("docs/**/?.md", "docs/zh/文.md"));
    assert!(glob_match("*文?.md", "文读文🚀.md"));
    assert!(!glob_match("*文?.md", "文读文🚀例.md"));
    assert!(glob_match("?*书*", "🦀书"));
    assert!(!glob_match("???", "文"));
}

#[test]
fn glob_match_prefix_and_star() {
    assert!(glob_match("docs", "docs/guide.md"));
    assert!(glob_match("*.pem", "cert.pem"));
    assert!(glob_match("**/*.pem", "keys/a/cert.pem"));
    assert!(glob_match("src/*.gg", "src/lib.gg"));
    assert!(!glob_match("*.pem", "keys/cert.pem"));
    assert!(!glob_match("a*c", "ax"));
    assert!(glob_match("a*c", "axxxc"));
}

#[test]
fn recursive_archive_globs_preserve_whole_component_prefixes() {
    for (pattern, path, expected) in [
        ("assets/**/icons/?.svg", "assets/icons/茶.svg", true),
        (
            "assets/**/icons/?.svg",
            "assets/theme/v2/icons/🍊.svg",
            true,
        ),
        (
            "assets/**/icons/?.svg",
            "assets/icons/old/icons/文.svg",
            true,
        ),
        (
            "assets/**/icons/?.svg",
            "assets/theme/icons/hello.svg",
            false,
        ),
        ("assets/**/icons/?.svg", "assets/theme/icon/茶.svg", false),
        ("assets/**/**", "assets", true),
        ("assets/**/**/icon.svg", "assets", false),
        ("docs", "docs/reference/guide.md", true),
        ("docs", "docs-old/reference/guide.md", false),
    ] {
        assert_eq!(glob_match(pattern, path), expected, "{pattern:?}, {path:?}");
    }
}

#[test]
fn package_root_source_guard_does_not_disable_manifest_filters() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(
        root.join("gugu.toml"),
        r#"[package]
name = "core"
include = ["docs/**"]
exclude = ["docs/draft.md", "build.gg", "src/**", "helper.gg"]
"#,
    )
    .unwrap();
    for name in [
        "src/lib.gg",
        "src/sub.gg",
        "docs/draft.md",
        "docs/guide.md",
        "misc.txt",
    ] {
        fs::write(root.join(name), "").unwrap();
    }
    let list = || {
        let project = Project::discover(root).unwrap();
        let package = project.current_package().unwrap();
        package_report(&project, package, true, &GlobalArgs::default())
            .unwrap()
            .unwrap()
    };
    assert_eq!(list(), "docs/guide.md\ngugu.toml\nsrc/lib.gg\nsrc/sub.gg");
    fs::write(root.join("build.gg"), "fn main() {}\n").unwrap();
    fs::write(root.join("helper.gg"), "").unwrap();
    assert_eq!(
        list(),
        "build.gg\ndocs/guide.md\ngugu.toml\nhelper.gg\nsrc/lib.gg\nsrc/sub.gg"
    );
}
