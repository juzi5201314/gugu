use tempfile::TempDir;

use super::super::{
    Project, TargetKind, TargetSelection,
    support::{package, target_summary},
};
use super::*;

#[test]
fn verified_targets_match_local_discovery_and_preserve_native_paths() {
    let temp = TempDir::new().unwrap();
    let manifest = "[package]\nname = \"demo\"\n[features]\ncli = []\n[[bin]]\nname = \"manual\"\npath = \"src/manual.gg\"\nrequired-features = [\"cli\"]\n";
    let sources = [
        ("src/lib.gg", ""),
        ("src/main.gg", ""),
        ("src/manual.gg", ""),
        ("src/bin/tool.gg", ""),
        ("src/bin/nested/main.gg", ""),
        ("src/bin/target.gg", ""),
        ("src/bin/target/main.gg", ""),
        ("src/bin/.scratch/main.gg", ""),
        ("tests/basic.gg", ""),
        ("benches/perf/main.gg", ""),
        ("examples/demo.gg", ""),
        ("build.gg", ""),
    ];
    let root = package(&temp, "demo", manifest, &sources);
    let project = Project::discover(&root).unwrap();
    let local = project.current_package().unwrap();
    let mut files =
        std::collections::BTreeMap::from([("gugu.toml".into(), manifest.as_bytes().to_vec())]);
    files.extend(
        sources
            .iter()
            .map(|(path, source)| ((*path).into(), source.as_bytes().to_vec())),
    );
    let files = PackageFiles::new(files).unwrap();
    let raw = toml::from_str(manifest).unwrap();
    let verified = verified_executable_targets(&files, &raw, Path::new("gugu.toml")).unwrap();
    let summarize = |targets: &[Target], root: &Path| {
        let mut result: Vec<_> = targets
            .iter()
            .filter(|target| target.kind() != TargetKind::Lib)
            .map(|target| {
                (
                    target.kind(),
                    target.name().to_owned(),
                    target.entry().strip_prefix(root).unwrap().to_path_buf(),
                    target
                        .source_root()
                        .strip_prefix(root)
                        .unwrap()
                        .to_path_buf(),
                    target.required_features().to_vec(),
                    target.harness(),
                )
            })
            .collect();
        result.sort();
        result
    };
    assert_eq!(
        summarize(local.targets(), &root),
        summarize(&verified, Path::new(""))
    );
}

#[test]
fn verified_targets_reject_directory_spellings_and_file_ancestors() {
    let files = PackageFiles::new(std::collections::BTreeMap::from([
        ("src/tool.gg".into(), Vec::new()),
        ("src/tool.gg/nested.gg".into(), Vec::new()),
    ]))
    .unwrap();
    for path in ["src/tool.gg/", "src/tool.gg/.", "src/tool.gg/nested.gg"] {
        let raw = toml::from_str(&format!(
            "[package]\nname = \"demo\"\n[[bin]]\nname = \"tool\"\npath = \"{path}\"\n"
        ))
        .unwrap();
        assert!(
            verified_executable_targets(&files, &raw, Path::new("gugu.toml")).is_err(),
            "{path}"
        );
    }
}

#[test]
fn autodiscovered_target_preserves_native_paths_and_rejects_traversal() {
    let directory = TempDir::new().unwrap();
    let root = package(
        &directory,
        "demo",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        &[("tests/basic.gg", "fn checks() {}\n")],
    );
    let project = Project::discover(&root).expect("自动发现 target");
    let current = project.current_package().expect("当前 package");
    assert_eq!(
        target_summary(current),
        vec![(TargetKind::Test, "basic".into())]
    );
    let native = Path::new("tests").join("basic.gg");
    let target = &current.targets()[0];
    assert_eq!(target.entry(), root.join(&native));
    assert_eq!(target.source_root(), root.join("tests"));

    let manifest = root.join("gugu.toml");
    assert_eq!(
        resolve_entry(&root, Path::new("tests/basic.gg"), &manifest).unwrap(),
        root.join(&native)
    );
    for path in ["tests/../tests/basic.gg", "tests\\..\\tests\\basic.gg"] {
        assert!(resolve_entry(&root, Path::new(path), &manifest).is_err());
    }
}

#[test]
fn sorted_entries_keep_native_names_paired_with_their_paths() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let mut expected = [
        "zeta.gg",
        "名称.txt",
        "Alpha.gg",
        ".hidden",
        "name with space",
    ]
    .map(std::ffi::OsString::from);
    for name in &expected {
        fs::write(root.join(name), "").unwrap();
    }
    expected.sort();

    let actual = sorted_entries(root, &root.join("gugu.toml"))
        .unwrap()
        .map(|(name, entry)| {
            assert_eq!(entry.path(), root.join(&name));
            name
        })
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

#[test]
fn discovers_single_package_targets() {
    let root = TempDir::new().expect("tempdir");
    let package = package(
        &root,
        "demo",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("src/lib.gg", "fn util() {}\n"),
            ("src/bin/extra.gg", "fn main() {}\n"),
            ("src/bin/nested/main.gg", "fn main() {}\n"),
            ("tests/basic.gg", "fn checks() {}\n"),
            ("benches/perf.gg", "fn bench() {}\n"),
            ("examples/hello.gg", "fn main() {}\n"),
            ("build.gg", "fn main() {}\n"),
        ],
    );

    let project = Project::discover(&package).expect("project discovers");
    assert_eq!(project.workspace().root(), &package);
    let current = project.current_package().expect("current package");
    assert_eq!(current.name(), "demo");
    assert_eq!(
        target_summary(current),
        vec![
            (TargetKind::Lib, "demo".into()),
            (TargetKind::Bin, "demo".into()),
            (TargetKind::Bin, "extra".into()),
            (TargetKind::Bin, "nested".into()),
            (TargetKind::Test, "basic".into()),
            (TargetKind::Bench, "perf".into()),
            (TargetKind::Example, "hello".into()),
            (TargetKind::Build, "build".into()),
        ]
    );

    // src/bin/nested/main.gg 的 source root 是 src，与默认 target 共享。
    assert!(
        current
            .targets()
            .iter()
            .any(|target| target.name() == "nested" && target.source_root() == package.join("src"))
    );

    // 默认构建集合是 lib + 所有 bin。
    let default = current
        .select_targets(&TargetSelection::DefaultBuild)
        .expect("default targets");
    assert_eq!(default.len(), 4);
    assert!(
        default
            .iter()
            .all(|target| { matches!(target.kind(), TargetKind::Lib | TargetKind::Bin) })
    );
    for (selection, expected) in [
        (
            TargetSelection::Test(None),
            vec![TargetKind::Lib, TargetKind::Test],
        ),
        (
            TargetSelection::Bench(None),
            vec![TargetKind::Lib, TargetKind::Test, TargetKind::Bench],
        ),
        (
            TargetSelection::Bench(Some("perf".to_owned())),
            vec![TargetKind::Bench],
        ),
    ] {
        let selected = current.select_targets(&selection).unwrap();
        assert_eq!(
            selected
                .iter()
                .map(|target| target.kind())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn shared_target_source_roots_keep_path_order_for_module_checks() {
    let temp = TempDir::new().unwrap();
    let root = package(
        &temp,
        "demo",
        "[package]\nname = \"demo\"\n[[bin]]\nname = \"first\"\npath = \"zeta/first.gg\"\n[[bin]]\nname = \"second\"\npath = \"alpha/second.gg\"\n[[bin]]\nname = \"third\"\npath = \"alpha/third.gg\"\n",
        &[
            ("zeta/first.gg", "fn main() {}\n"),
            ("alpha/second.gg", "fn main() {}\n"),
            ("alpha/third.gg", "fn main() {}\n"),
            ("alpha/shared.gg", ""),
            ("zeta/shared.gg", ""),
        ],
    );
    let alpha = root.join("alpha");
    let zeta = root.join("zeta");
    let project = Project::discover(&root).unwrap();
    let package = project.current_package().unwrap();
    assert_eq!(
        package
            .targets()
            .iter()
            .map(Target::source_root)
            .collect::<Vec<_>>(),
        [zeta.as_path(), alpha.as_path(), alpha.as_path()]
    );

    for directory in [&zeta, &alpha] {
        fs::create_dir(directory.join("shared")).unwrap();
        fs::write(directory.join("shared/mod.gg"), "").unwrap();
    }
    for directory in [&alpha, &zeta] {
        let file = directory.join("shared.gg");
        let directory_form = directory.join("shared/mod.gg");
        assert_eq!(
            Project::discover(&root).unwrap_err(),
            ProjectError::TargetDiscovery {
                package: root.join("gugu.toml"),
                message: format!(
                    "模块 `{}` 与 `{}` 同时存在",
                    file.display(),
                    directory_form.display()
                ),
            }
        );
        fs::remove_file(directory_form).unwrap();
    }
    assert!(Project::discover(&root).is_ok());
}

#[test]
fn rejects_module_file_and_directory_conflict() {
    let root = TempDir::new().expect("tempdir");
    let conflict = package(
        &root,
        "conflict",
        "[package]\nname = \"conflict\"\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("src/foo.gg", "fn a() {}\n"),
            ("src/foo/mod.gg", "fn b() {}\n"),
        ],
    );
    assert!(matches!(
        Project::discover(&conflict),
        Err(ProjectError::TargetDiscovery { .. })
    ));

    // 相邻目录没有 mod.gg 时文件形式合法。
    let file_only = package(
        &root,
        "file-only",
        "[package]\nname = \"file-only\"\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("src/foo.gg", "fn a() {}\n"),
            ("src/foo/util.gg", "fn b() {}\n"),
        ],
    );
    assert!(Project::discover(&file_only).is_ok());
}

#[test]
fn repeated_extensions_do_not_alias_shorter_target_names() {
    let root = TempDir::new().expect("tempdir");
    let auto = package(
        &root,
        "auto",
        "[package]\nname = \"auto\"\n",
        &[("src/bin/tool.gg.gg", "fn main() {}\n")],
    );
    let explicit = package(
        &root,
        "explicit",
        "[package]\nname = \"explicit\"\nauto-bins = false\n[[bin]]\npath = \"src/bin/tool.gg.gg\"\n",
        &[("src/bin/tool.gg.gg", "fn main() {}\n")],
    );
    for dir in [auto, explicit] {
        assert!(matches!(
            Project::discover(&dir),
            Err(ProjectError::TargetDiscovery { message, .. })
                if message == "target 名 `tool.gg` 不是合法名称"
        ));
    }
}

#[test]
fn repeated_extensions_only_conflict_with_their_actual_module_directory() {
    let root = TempDir::new().expect("tempdir");
    let modules = package(
        &root,
        "modules",
        "[package]\nname = \"modules\"\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("src/foo.gg.gg", ""),
            ("src/foo/mod.gg", ""),
        ],
    );
    assert!(Project::discover(&modules).is_ok());
    let conflict = package(
        &root,
        "conflict",
        "[package]\nname = \"conflict\"\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("src/foo.gg.gg", ""),
            ("src/foo.gg/mod.gg", ""),
        ],
    );
    assert!(matches!(
        Project::discover(&conflict),
        Err(ProjectError::TargetDiscovery { message, .. })
            if message.contains("foo.gg.gg") && message.contains("mod.gg")
    ));
}

#[test]
fn rejects_duplicate_targets_and_escaping_entries() {
    let root = TempDir::new().expect("tempdir");
    let duplicated = package(
        &root,
        "dup",
        "[package]\nname = \"dup\"\n\n[[bin]]\nname = \"extra\"\npath = \
             \"src/bin/extra.gg\"\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("src/bin/extra.gg", "fn main() {}\n"),
        ],
    );
    assert!(matches!(
        Project::discover(&duplicated),
        Err(ProjectError::TargetDiscovery { .. })
    ));

    let outside = package(
        &root,
        "escape",
        "[package]\nname = \"escape\"\n\n[[bin]]\nname = \"outer\"\npath = \
             \"../outer.gg\"\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("outer.gg", "fn main() {}\n"),
        ],
    );
    assert!(matches!(
        Project::discover(&outside),
        Err(ProjectError::TargetDiscovery { .. })
    ));

    let backslash = package(
        &root,
        "backslash",
        "[package]\nname = \"backslash\"\nauto-bins = false\n\n[[bin]]\nname = \"cli\"\npath = 'src\\main.gg'\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    assert!(matches!(
        Project::discover(&backslash),
        Err(ProjectError::TargetDiscovery { message, .. })
            if message.contains("不是 package 内相对路径")
    ));
}

#[test]
fn explicit_lib_and_target_paths_override_autodiscovery() {
    let root = TempDir::new().expect("tempdir");
    // 包名带 `-` 时，lib target 名按规范把 `-` 换成 `_`。
    let package = package(
        &root,
        "explicit",
        "[package]\nname = \"my-lib\"\nauto-bins = false\n\n[lib]\npath = \
             \"source/lib.gg\"\n\n[[bin]]\nname = \"cli\"\npath = \"source/cli.gg\"\n",
        &[
            ("source/lib.gg", "fn util() {}\n"),
            ("source/cli.gg", "fn main() {}\n"),
            ("src/main.gg", "fn main() {}\n"),
        ],
    );
    let project = Project::discover(&package).expect("project discovers");
    let current = project.current_package().expect("current package");
    assert_eq!(
        target_summary(current),
        vec![
            (TargetKind::Lib, "my_lib".into()),
            (TargetKind::Bin, "cli".into()),
        ]
    );
    assert_eq!(current.targets()[0].entry(), &package.join("source/lib.gg"));
    assert_eq!(current.targets()[1].entry(), &package.join("source/cli.gg"));
}

#[test]
fn root_level_explicit_entry_resolves_source_root_to_package() {
    let root = TempDir::new().expect("tempdir");
    let package = package(
        &root,
        "root-entry",
        "[package]\nname = \"root-entry\"\n\n[[bin]]\nname = \"rootbin\"\n\
             path = \"main.gg\"\n",
        &[
            ("src/main.gg", "fn main() {}\n"),
            ("main.gg", "fn main() {}\n"),
        ],
    );
    let project = Project::discover(&package).expect("project discovers");
    let current = project.current_package().expect("current package");
    // package 根的显式入口，其源码根是 package 根本身，不再把入口当目录。
    assert!(
        current
            .targets()
            .iter()
            .any(|target| target.name() == "rootbin"
                && target.entry() == package.join("main.gg")
                && target.source_root() == package)
    );
}

#[test]
fn required_features_gate_default_build_and_all_selections() {
    let root = TempDir::new().expect("tempdir");
    let package = package(
        &root,
        "featured",
        "[package]\nname = \"featured\"\nauto-bins = false\n\n[features]\ndefault = \
             []\ncli = []\n\n[[bin]]\nname = \"feature-bin\"\npath = \
             \"src/feature.gg\"\nrequired-features = [\"cli\"]\n",
        &[("src/feature.gg", "fn main() {}\n")],
    );
    let project = Project::discover(&package).expect("project discovers");
    let current = project.current_package().expect("current package");

    // 未启用 cli：默认构建看不到 feature-bin。
    let default = current
        .select_targets(&TargetSelection::DefaultBuild)
        .expect("default targets");
    assert!(default.is_empty());

    // 启用 cli：默认构建包含 feature-bin。
    let enabled = current
        .select_targets_in(
            &TargetSelection::DefaultBuild,
            &["default".to_owned(), "cli".to_owned()],
        )
        .expect("enabled targets");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].name(), "feature-bin");

    // 未知 feature 必须失败。
    assert!(matches!(
        current.select_targets_in(&TargetSelection::DefaultBuild, &["nope".to_owned()]),
        Err(ProjectError::UnknownFeature { .. })
    ));
}

fn feature_gated_package(directory: &TempDir) -> Project {
    let root = package(
        directory,
        "featured",
        r#"
[package]
name = "featured"
owner = "acme"
auto-bins = false

[features]
cli = []
trace = []
unrelated = []

[[bin]]
name = "tool"
path = "src/tool.gg"
required-features = ["trace", "cli", "trace"]

[[example]]
name = "tool"
path = "src/example.gg"
"#,
        &[
            ("src/tool.gg", "fn main() {}"),
            ("src/example.gg", "fn main() {}"),
        ],
    );
    Project::discover(&root).unwrap()
}

#[test]
fn complete_feature_lists_keep_membership_and_first_unknown_rules() {
    use super::super::Package;

    let directory = TempDir::new().unwrap();
    let project = feature_gated_package(&directory);
    let base = project.current_package().unwrap();
    let mut declared = base.declared_features().to_vec();
    declared.extend((0..32).rev().map(|index| format!("extra_{index:02}")));
    let package = Package::new(
        base.root().to_owned(),
        base.manifest().to_owned(),
        base.owner().map(str::to_owned),
        base.name().to_owned(),
        base.version().to_owned(),
        declared.clone(),
        base.targets().to_vec(),
    );
    let selection = TargetSelection::Bin(Some("tool".into()));
    let matches_tool = |enabled: &[String]| {
        let targets = package.select_targets_in(&selection, enabled).unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name(), "tool");
    };

    matches_tool(&declared);
    declared.reverse();
    matches_tool(&declared);
    declared[0] = "cli".into();
    matches_tool(&declared);
    declared[1] = "z_unknown".into();
    let last = declared.len() - 1;
    declared[last] = "a_unknown".into();
    assert_eq!(
        package
            .select_targets_in(&selection, &declared)
            .unwrap_err(),
        ProjectError::UnknownFeature {
            package: "acme/featured".into(),
            feature: "z_unknown".into(),
        },
    );
}

#[test]
fn named_target_reports_only_missing_features() {
    let directory = TempDir::new().unwrap();
    let project = feature_gated_package(&directory);
    let package = project.current_package().unwrap();
    let selected = TargetSelection::Bin(Some("tool".to_owned()));
    for (enabled, missing) in [
        (&[][..], &["cli", "trace"][..]),
        (&["trace", "unrelated"][..], &["cli"][..]),
        (&["cli"][..], &["trace"][..]),
    ] {
        let enabled = enabled
            .iter()
            .copied()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let error = package.select_targets_in(&selected, &enabled).unwrap_err();
        assert_eq!(
            error,
            ProjectError::TargetRequiresFeatures {
                package: "acme/featured".to_owned(),
                kind: TargetKind::Bin,
                name: "tool".to_owned(),
                missing: missing.iter().copied().map(str::to_owned).collect(),
            }
        );
    }
    let error = package.select_targets(&selected).unwrap_err();
    assert_eq!(
        error.to_string(),
        "package `acme/featured` 的 bin target `tool` 缺少所需 feature：`cli`, `trace`"
    );
    let both = ["trace".to_owned(), "cli".to_owned()];
    assert_eq!(
        package.select_targets_in(&selected, &both).unwrap()[0].name(),
        "tool"
    );
}

#[test]
fn absent_and_collective_targets_keep_their_selection_behavior() {
    let directory = TempDir::new().unwrap();
    let project = feature_gated_package(&directory);
    let package = project.current_package().unwrap();
    for (selection, kind, name) in [
        (
            TargetSelection::Bin(Some("absent".to_owned())),
            TargetKind::Bin,
            Some("absent"),
        ),
        (TargetSelection::Bin(None), TargetKind::Bin, None),
        (
            TargetSelection::Test(Some("tool".to_owned())),
            TargetKind::Test,
            Some("tool"),
        ),
    ] {
        assert_eq!(
            package.select_targets(&selection).unwrap_err(),
            ProjectError::TargetSelection {
                package: "acme/featured".to_owned(),
                kind,
                name: name.map(str::to_owned),
            }
        );
    }
    assert_eq!(
        package
            .select_targets(&TargetSelection::All)
            .unwrap()
            .into_iter()
            .map(|target| target.kind())
            .collect::<Vec<_>>(),
        [TargetKind::Example]
    );
}

#[test]
fn autodiscovery_ignores_hidden_and_output_directories_but_keeps_target_files() {
    let root = TempDir::new().expect("tempdir");
    let package = package(
        &root,
        "demo",
        "[package]\nname = \"demo\"\n",
        &[
            ("src/bin/.scratch/main.gg", ""),
            ("src/bin/target/main.gg", ""),
            ("src/bin/target.gg", "fn main() {}\n"),
            ("src/bin/tool/main.gg", "fn main() {}\n"),
            ("tests/.scratch/main.gg", ""),
            ("tests/target/main.gg", ""),
            ("tests/basic.gg", ""),
            ("benches/.scratch/main.gg", ""),
            ("benches/target/main.gg", ""),
            ("benches/basic.gg", ""),
            ("examples/.scratch/main.gg", ""),
            ("examples/target/main.gg", ""),
            ("examples/hello/main.gg", "fn main() {}\n"),
        ],
    );

    let project = Project::discover(&package).expect("discover visible targets");
    let current = project.current_package().expect("current package");
    assert_eq!(
        target_summary(current),
        vec![
            (TargetKind::Bin, "target".into()),
            (TargetKind::Bin, "tool".into()),
            (TargetKind::Test, "basic".into()),
            (TargetKind::Bench, "basic".into()),
            (TargetKind::Example, "hello".into()),
        ]
    );
    assert_eq!(
        current.targets()[0].entry(),
        package.join("src/bin/target.gg")
    );
}

#[test]
fn ignores_target_and_hidden_directories_during_conflict_check() {
    let root = TempDir::new().expect("tempdir");
    let package = package(
        &root,
        "with-target-dir",
        "[package]\nname = \"app\"\n\n[[bin]]\nname = \"main\"\npath = \"main.gg\"\n",
        &[
            ("main.gg", "fn main() {}\n"),
            ("target/nested/output.gg", "fn ignore() {}\n"),
            (".git/objects/blob.gg", "fn ignore() {}\n"),
        ],
    );
    assert!(Project::discover(&package).is_ok());
}
