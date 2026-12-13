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
        let expected = collect_archive_files(package, &options).unwrap();
        assert_eq!(expected.files().len(), 2);
        assert!(expected.files().contains_key("gugu.toml"));
        assert!(expected.files().contains_key("src/lib.gg"));
        package_report(&project, package, false, &options).unwrap();
        assert_eq!(collect_archive_files(package, &options).unwrap(), expected);
    }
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
    let expected = collect_archive_files(package, &options).unwrap();
    assert_eq!(expected.files().len(), 3);
    assert!(!root.join("out").exists());
    package_report(&project, package, false, &options).unwrap();
    fs::write(root.join("out/generated.txt"), "artifact").unwrap();
    assert_eq!(collect_archive_files(package, &options).unwrap(), expected);
    assert_eq!(
        package_report(&project, package, true, &options)
            .unwrap()
            .unwrap(),
        "gugu.toml\nout-extra/guide.md\nsrc/lib.gg"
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
