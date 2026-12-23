use super::harness::Harness;
use crate::*;

fn dependency(name: &str, source: &str) -> (project::LockedPackage, DependencyInput) {
    let id = project::PackageId::new(
        name,
        project::Version::parse("1.0.0").unwrap(),
        project::PackageSource::Path { path: name.into() },
    );
    let files = project::PackageFiles::new(BTreeMap::from([
        (
            "gugu.toml".into(),
            format!("[package]\nname = \"{name}\"\nversion = \"1.0.0\"\n").into_bytes(),
        ),
        ("src/lib.gg".into(), source.as_bytes().to_vec()),
    ]))
    .unwrap();
    (
        project::LockedPackage {
            id: id.clone(),
            checksum: None,
            dependencies: Vec::new(),
            features: BTreeMap::new(),
        },
        DependencyInput::new(id, files),
    )
}

fn edge(alias: &str, package: &project::PackageId) -> project::LockedDependency {
    project::LockedDependency {
        alias: alias.into(),
        package: package.clone(),
        domain: project::DependencyDomain::Normal,
        target: None,
        features: Vec::new(),
        default_features: true,
    }
}

fn compile(
    source: &str,
    packages: Vec<project::LockedPackage>,
    inputs: Vec<DependencyInput>,
    aliases: &[(&str, usize)],
) -> Compilation {
    compile_target(
        source,
        packages,
        inputs,
        aliases,
        TargetKind::Bin,
        Compiler::compile_sema_for_test,
    )
}

fn compile_target(
    source: &str,
    mut packages: Vec<project::LockedPackage>,
    inputs: Vec<DependencyInput>,
    aliases: &[(&str, usize)],
    kind: TargetKind,
    compile: fn(&Compiler, CompileRequest) -> Compilation,
) -> Compilation {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("gugu.toml"),
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(root.path().join("src/main.gg"), source).unwrap();
    let project = Project::discover(root.path()).unwrap();
    let package = project.current_package().unwrap();
    let (mut app, _) = dependency("app", "");
    app.dependencies = aliases
        .iter()
        .map(|(alias, index)| edge(alias, &packages[*index].id))
        .collect();
    for dependency in &mut app.dependencies {
        dependency.domain = match kind {
            TargetKind::Build => DependencyDomain::Build,
            TargetKind::Example | TargetKind::Test | TargetKind::Bench => DependencyDomain::Test,
            _ => DependencyDomain::Normal,
        };
    }
    let identity = app.id.to_string();
    packages.push(app);
    let lock = project::LockGraph {
        version: 1,
        packages,
    };
    let selected = Target::new(
        kind,
        "app".into(),
        package.root().join("src/main.gg"),
        package.root().join("src"),
        Vec::new(),
        true,
    );
    let request = CompileRequest::project_target(
        package,
        &selected,
        identity,
        TargetName::X86_64Linux,
        Vec::new(),
        aliases.iter().map(|(alias, _)| (*alias).into()).collect(),
    )
    .with_dependencies(&lock, &inputs);
    compile(&Compiler::shared(), request)
}

fn replace_files(input: &DependencyInput, additions: &[(&str, &str)]) -> DependencyInput {
    let mut files = input.files().files().clone();
    for (path, text) in additions {
        files.insert((*path).into(), text.as_bytes().to_vec());
    }
    DependencyInput::new(input.package().clone(), PackageFiles::new(files).unwrap())
}

fn compile_library(package: project::LockedPackage, input: DependencyInput) -> Compilation {
    compile(
        "use api.{value}\nfn main() { _ = value() }\n",
        vec![package],
        vec![input],
        &[("api", 0)],
    )
}

fn dependency_paths(result: &Compilation) -> Vec<&str> {
    result
        .source_map()
        .snapshots()
        .iter()
        .filter_map(|source| {
            source
                .logical_path()
                .strip_prefix("__packages/")?
                .split_once('/')
                .map(|(_, path)| path)
        })
        .collect()
}

#[test]
fn dependency_sources_ignore_hidden_and_output_tree_modules_but_keep_assets() {
    let source = "use target.{base}\nconst data: [byte; 3] = std.mem.embed_file(\".scratch/data.txt\")\npub fn value() int = base() + int(data[0])\n";
    for root in ["src", ".api"] {
        let (package, input) = dependency("libpkg", source);
        let input = replace_files(
            &input,
            &[
                (
                    "gugu.toml",
                    &format!(
                        "[package]\nname = \"libpkg\"\nversion = \"1.0.0\"\n[lib]\npath = \"{root}/lib.gg\"\n"
                    ),
                ),
                (&format!("{root}/lib.gg"), source),
                (&format!("{root}/target.gg"), "pub fn base() int = 1\n"),
                (&format!("{root}/.scratch/data.txt"), "abc"),
                (&format!("{root}/.scratch/broken.gg"), "fn broken("),
                (&format!("{root}/.draft.gg"), "fn broken("),
                (&format!("{root}/target/broken.gg"), "fn broken("),
                (&format!("{root}/nested/.scratch/broken.gg"), "fn broken("),
                (&format!("{root}/nested/target/broken.gg"), "fn broken("),
            ],
        );
        let result = compile(
            "use api.{value}\nfn main() { _ = value() }\n",
            vec![package],
            vec![input],
            &[("api", 0)],
        );
        assert!(result.is_success(), "{:?}", result.diagnostics());
        let paths: Vec<_> = result
            .source_map()
            .snapshots()
            .iter()
            .filter_map(|source| {
                source
                    .logical_path()
                    .strip_prefix("__packages/")?
                    .split_once('/')
                    .map(|(_, path)| path)
            })
            .collect();
        assert_eq!(
            paths,
            [format!("{root}/lib.gg"), format!("{root}/target.gg")]
        );
    }
}

#[test]
fn dependency_sources_still_diagnose_visible_malformed_modules() {
    let (package, input) = dependency("libpkg", "pub fn value() int = 42\n");
    let input = replace_files(&input, &[("src/broken.gg", "fn broken(")]);
    let result = compile(
        "use api.{value}\nfn main() { _ = value() }\n",
        vec![package],
        vec![input],
        &[("api", 0)],
    );
    assert!(!result.is_success());
    assert!(result.diagnostics().items().iter().any(|diagnostic| {
        diagnostic
            .span()
            .is_some_and(|span| span.path().ends_with("src/broken.gg"))
    }));
}

#[test]
fn dependency_library_excludes_automatically_discovered_binary_sources() {
    let (package, input) = dependency(
        "libpkg",
        "use bin.shared.{base}\nuse bin.toolbox.{bonus}\npub fn value() int = base() + bonus()\n",
    );
    let input = replace_files(
        &input,
        &[
            ("src/main.gg", "fn broken("),
            ("src/bin/tool.gg", "fn broken("),
            ("src/bin/tool/helper.gg", "fn broken("),
            ("src/bin/runner/main.gg", "fn broken("),
            ("src/bin/runner/helper.gg", "fn broken("),
            ("src/bin/shared/mod.gg", "pub fn base() int = 40\n"),
            ("src/bin/toolbox/mod.gg", "pub fn bonus() int = 2\n"),
        ],
    );
    let result = compile_library(package, input);
    assert!(result.is_success(), "{:?}", result.diagnostics());
    assert_eq!(
        dependency_paths(&result),
        [
            "src/bin/shared/mod.gg",
            "src/bin/toolbox/mod.gg",
            "src/lib.gg"
        ]
    );
}

#[test]
fn dependency_library_keeps_modules_when_auto_bins_is_disabled() {
    let (package, input) = dependency("libpkg", "pub fn value() int = 42\n");
    let input = replace_files(
        &input,
        &[
            (
                "gugu.toml",
                "[package]\nname = \"libpkg\"\nauto-bins = false\n",
            ),
            ("src/main.gg", "fn broken("),
        ],
    );
    let result = compile(
        "use api.{value}\nfn main() { _ = value() }\n",
        vec![package],
        vec![input],
        &[("api", 0)],
    );
    assert!(!result.is_success());
    assert!(
        result.diagnostics().items().iter().any(|diagnostic| {
            diagnostic
                .span()
                .is_some_and(|span| span.path().ends_with("src/main.gg"))
        }),
        "{:?}",
        result.diagnostics()
    );
}

#[test]
fn dependency_library_excludes_explicit_feature_gated_targets_but_keeps_shared_entries() {
    let (package, input) = dependency(
        "libpkg",
        "use tools.shared.{base}\npub fn value() int = base()\n",
    );
    let input = replace_files(
        &input,
        &[
            (
                "gugu.toml",
                "[package]\nname = \"libpkg\"\nauto-bins = false\n[features]\ncli = []\n[[bin]]\nname = \"cli\"\npath = \"./src/tools/./cli.gg\"\nrequired-features = [\"cli\"]\n[[bin]]\nname = \"shared\"\npath = \"src/lib.gg\"\n",
            ),
            ("src/tools/cli.gg", "fn broken("),
            ("src/tools/cli/helper.gg", "fn broken("),
            ("src/tools/shared.gg", "pub fn base() int = 42\n"),
        ],
    );
    let result = compile_library(package, input);
    assert!(result.is_success(), "{:?}", result.diagnostics());
    assert_eq!(
        dependency_paths(&result),
        ["src/lib.gg", "src/tools/shared.gg"]
    );
}

#[test]
fn root_dependency_library_excludes_other_target_kinds() {
    let (package, _) = dependency("libpkg", "");
    let files = PackageFiles::new(BTreeMap::from([
        (
            "gugu.toml".into(),
            b"[package]\nname = \"libpkg\"\n[lib]\npath = \"lib.gg\"\n".to_vec(),
        ),
        (
            "lib.gg".into(),
            b"use shared.{base}\npub fn value() int = base()\n".to_vec(),
        ),
        ("shared.gg".into(), b"pub fn base() int = 42\n".to_vec()),
        ("tests/one.gg".into(), b"fn broken(".to_vec()),
        ("tests/one/helper.gg".into(), b"fn broken(".to_vec()),
        ("benches/perf/main.gg".into(), b"fn broken(".to_vec()),
        ("benches/perf/helper.gg".into(), b"fn broken(".to_vec()),
        ("examples/sample.gg".into(), b"fn broken(".to_vec()),
        ("examples/sample/helper.gg".into(), b"fn broken(".to_vec()),
        ("build.gg".into(), b"fn broken(".to_vec()),
        ("build/helper.gg".into(), b"fn broken(".to_vec()),
    ]))
    .unwrap();
    let input = DependencyInput::new(package.id.clone(), files);
    let result = compile_library(package, input);
    assert!(result.is_success(), "{:?}", result.diagnostics());
    assert_eq!(dependency_paths(&result), ["lib.gg", "shared.gg"]);
}

#[test]
fn dependency_library_can_omit_unrelated_executable_inputs() {
    let root = tempfile::tempdir().unwrap();
    let manifest =
        "[package]\nname = \"libpkg\"\n[[bin]]\nname = \"tool\"\npath = \"vendor/tool.gg\"\n";
    std::fs::create_dir(root.path().join("src")).unwrap();
    std::fs::create_dir(root.path().join("vendor")).unwrap();
    std::fs::write(root.path().join("gugu.toml"), manifest).unwrap();
    std::fs::write(root.path().join("src/lib.gg"), "pub fn value() int = 42\n").unwrap();
    std::fs::write(root.path().join("vendor/tool.gg"), "fn broken(").unwrap();
    assert!(Project::discover(root.path()).is_ok());
    let files = PackageFiles::from_directory(root.path()).unwrap();
    assert!(!files.files().contains_key("vendor/tool.gg"));
    let (package, _) = dependency("libpkg", "");
    let input = DependencyInput::new(package.id.clone(), files);
    let result = compile_library(package, input);
    assert!(result.is_success(), "{:?}", result.diagnostics());
    std::fs::remove_file(root.path().join("vendor/tool.gg")).unwrap();
    assert!(matches!(
        Project::discover(root.path()),
        Err(project::ProjectError::TargetDiscovery { .. })
    ));
}

#[test]
fn absent_executable_metadata_does_not_change_dependency_library_validation() {
    let (package, input) = dependency("libpkg", "pub fn value() int = 42\n");
    let input = replace_files(
        &input,
        &[(
            "gugu.toml",
            "[package]\nname = \"libpkg\"\n[[bin]]\nname = \"invalid name\"\npath = \"src/absent.gg\"\nrequired-features = [\"invalid feature\"]\n",
        )],
    );
    let result = compile_library(package, input);
    assert!(result.is_success(), "{:?}", result.diagnostics());
}

#[test]
fn missing_dependency_executable_entry_does_not_hide_ordinary_modules() {
    let (package, input) = dependency("libpkg", "pub fn value() int = 42\n");
    let input = replace_files(
        &input,
        &[
            (
                "gugu.toml",
                "[package]\nname = \"libpkg\"\n[[bin]]\nname = \"tool\"\npath = \"src/tool.gg\"\n",
            ),
            ("src/tool/helper.gg", "fn broken("),
        ],
    );
    let result = compile_library(package, input);
    assert!(!result.is_success());
    assert!(
        result.diagnostics().items().iter().any(|diagnostic| {
            diagnostic
                .span()
                .is_some_and(|span| span.path().ends_with("src/tool/helper.gg"))
        }),
        "{:?}",
        result.diagnostics()
    );
}

#[test]
fn missing_selected_dependency_library_still_fails() {
    let (package, input) = dependency("libpkg", "pub fn value() int = 42\n");
    let input = replace_files(
        &input,
        &[(
            "gugu.toml",
            "[package]\nname = \"libpkg\"\n[lib]\npath = \"missing.gg\"\n",
        )],
    );
    let result = compile_library(package, input);
    assert!(!result.is_success());
    assert!(
        result.diagnostics().items().iter().any(|diagnostic| {
            diagnostic
                .message()
                .contains("依赖 lib 入口 `missing.gg` 不存在")
        }),
        "{:?}",
        result.diagnostics()
    );
}

#[test]
fn dependency_executable_directory_spellings_cannot_hide_source_errors() {
    for path in ["src/tool.gg/", "src/tool.gg/."] {
        let (package, input) = dependency("libpkg", "pub fn value() int = 42\n");
        let input = replace_files(
            &input,
            &[
                (
                    "gugu.toml",
                    &format!(
                        "[package]\nname = \"libpkg\"\n[[bin]]\nname = \"tool\"\npath = \"{path}\"\n"
                    ),
                ),
                ("src/tool.gg", "fn broken("),
            ],
        );
        let result = compile_library(package, input);
        assert!(
            !result.is_success(),
            "目录形式的入口 {path} 不能取得文件归属"
        );
    }
}

#[test]
fn dependency_library_requires_a_file_entry_from_verified_inputs() {
    for (path, ancestor_file) in [
        ("src/lib.gg/", false),
        ("src/lib.gg/.", false),
        ("src/lib.gg", true),
        (r"src\lib.gg", false),
    ] {
        let (package, input) = dependency("libpkg", "pub fn value() int = 42\n");
        let manifest = format!("[package]\nname = 'libpkg'\n[lib]\npath = '{path}'\n");
        let mut additions = vec![("gugu.toml", manifest.as_str())];
        if ancestor_file {
            additions.push(("src", "ordinary file"));
        }
        let result = compile_library(package, replace_files(&input, &additions));
        assert!(!result.is_success(), "无效 lib 文件入口被接受：{path}");
        let message = if path.contains('\\') {
            "不是 package 内相对路径"
        } else {
            "不是文件路径"
        };
        assert!(
            result
                .diagnostics()
                .items()
                .iter()
                .any(|diagnostic| diagnostic.message().contains(message)),
            "{path}: {:?}",
            result.diagnostics()
        );
    }
}

#[test]
fn imported_generic_constructors_and_patterns_keep_their_definition_through_reexports() {
    let (base, base_input) = dependency(
        "base",
        include_str!("filesystem_tests/fixtures/aliased_products.gg"),
    );
    let (mut facade, facade_input) = dependency(
        "facade",
        include_str!("filesystem_tests/fixtures/aliased_facade.gg"),
    );
    facade.dependencies.push(edge("inner", &base.id));
    let result = compile_target(
        include_str!("filesystem_tests/fixtures/aliased_consumer.gg"),
        vec![base, facade],
        vec![base_input, facade_input],
        &[("math", 1)],
        TargetKind::Bin,
        Compiler::compile_to_lir,
    );
    assert!(result.is_success(), "{:?}", result.diagnostics());
    let mut harness = Harness::new(&result);
    assert_eq!(
        harness.invoke("src/main.gg", "answer", &[13], &mut vec![0; 65536]),
        [42]
    );
}

#[test]
fn aliased_generic_products_keep_their_field_visibility() {
    let (base, input) = dependency(
        "base",
        include_str!("filesystem_tests/fixtures/aliased_products.gg"),
    );
    let result = compile(
        include_str!("filesystem_tests/fixtures/aliased_private.gg"),
        vec![base],
        vec![input],
        &[("direct", 0)],
    );
    assert!(!result.is_success());
    let mut messages: Vec<_> = result
        .diagnostics()
        .items()
        .iter()
        .map(|error| error.message())
        .collect();
    messages.sort_unstable();
    assert_eq!(
        messages,
        [
            "不能匹配私有字段",
            "不能构造私有字段",
            "不能构造私有字段",
            "模式不能点名私有字段",
        ]
    );
}

#[test]
fn dependency_sources_resolve_direct_aliases_and_transitive_reexports() {
    let (base, base_input) = dependency("base", "use std.ptr\npub fn triple(x: int) int = x * 3\n");
    let (mut facade, facade_input) = dependency("facade", "pub use inner.{triple}\n");
    facade.dependencies.push(edge("inner", &base.id));
    let result = compile_target(
        "use math.{triple}\nfn answer(x: int) int = triple(x)\nfn main() { _ = answer(14) }\n",
        vec![base, facade],
        vec![base_input, facade_input],
        &[("math", 1)],
        TargetKind::Bin,
        Compiler::compile_to_lir,
    );
    assert!(result.is_success(), "{:?}", result.diagnostics());
    let mut harness = Harness::new(&result);
    let mut memory = vec![0; 65536];
    assert_eq!(
        harness.invoke("src/main.gg", "answer", &[14], &mut memory),
        [42]
    );
}

#[test]
fn dependency_private_items_and_transitive_aliases_stay_inaccessible() {
    let (base, base_input) = dependency(
        "base",
        "fn secret() int = 42\npub fn value() int = secret()\n",
    );
    let (mut facade, facade_input) = dependency(
        "facade",
        "pub use inner.{value}\nuse inner.{value as hidden}\n",
    );
    facade.dependencies.push(edge("inner", &base.id));
    for (source, index, code) in [
        (
            "use math.{secret}\nfn main() { secret() }\n",
            0,
            DiagnosticCode::PrivateImport,
        ),
        (
            "use inner.{value}\nfn main() { value() }\n",
            1,
            DiagnosticCode::ModuleNotFound,
        ),
        (
            "fn main() { _ = math.secret() }\n",
            0,
            DiagnosticCode::InvalidType,
        ),
        (
            "fn main() { _ = math.hidden() }\n",
            1,
            DiagnosticCode::InvalidType,
        ),
        (
            "fn main() { _ = inner.value() }\n",
            1,
            DiagnosticCode::InvalidType,
        ),
    ] {
        let result = compile(
            source,
            vec![base.clone(), facade.clone()],
            vec![base_input.clone(), facade_input.clone()],
            &[("math", index)],
        );
        assert!(
            result
                .diagnostics()
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code() == code),
            "{:?}",
            result.diagnostics()
        );
    }
}

#[test]
fn path_dependency_submodule_functions_support_all_public_call_paths() {
    let (library, input) = dependency("libpkg", "pub use inner.{triple}\n");
    let input = replace_files(
        &input,
        &[(
            "src/inner.gg",
            include_str!("filesystem_tests/fixtures/path_dependency_inner.gg"),
        )],
    );
    let result = compile_target(
        include_str!("filesystem_tests/fixtures/path_dependency_consumer.gg"),
        vec![library],
        vec![input],
        &[("libpkg", 0)],
        TargetKind::Bin,
        Compiler::compile_to_lir,
    );
    assert!(result.is_success(), "{:?}", result.diagnostics());
    let mut harness = Harness::new(&result);
    assert_eq!(
        harness.invoke("src/main.gg", "answer", &[7], &mut vec![0; 65536]),
        [69]
    );
}

#[test]
fn dependency_modules_keep_package_identity_and_support_all_source_kinds() {
    let (mut first, first_input) =
        dependency("first", "use util.{value}\npub fn first() int = value()\n");
    let first_input = replace_files(
        &first_input,
        &[("src/util/mod.gg", "pub fn value() int = 1\n")],
    );
    let (mut second, second_input) = dependency(
        "second",
        "use util.{value}\npub fn second() int = value()\n",
    );
    let second_input = replace_files(
        &second_input,
        &[("src/util.gg", "pub fn value() int = 2\n")],
    );
    first.id = PackageId::new(
        "first",
        Version::parse("1.0.0").unwrap(),
        PackageSource::Registry {
            registry: "test".into(),
        },
    );
    second.id = PackageId::new(
        "second",
        Version::parse("1.0.0").unwrap(),
        PackageSource::Git {
            url: "https://example.com/second".into(),
            commit: "a".repeat(40),
            tree: "b".repeat(40),
        },
    );
    let first_input = DependencyInput::new(first.id.clone(), first_input.files().clone());
    let second_input = DependencyInput::new(second.id.clone(), second_input.files().clone());
    let result = compile(
        "use one\nuse two.{second}\nfn main() { _ = one.first() + second() }\n",
        vec![first, second],
        vec![first_input, second_input],
        &[("one", 0), ("two", 1)],
    );
    assert!(result.is_success(), "{:?}", result.diagnostics());
}

#[test]
fn dependency_features_and_transitive_normal_edges_follow_example_and_build_domains() {
    let source = "#[cfg(feature = \"answer\")] pub fn value() int = 42\n#[cfg(feature = \"default\")] fn default_enabled() {}\n#[cfg(test)] fn excluded() { unknown() }\n";
    for (kind, domain) in [
        (TargetKind::Example, DependencyDomain::Test),
        (TargetKind::Build, DependencyDomain::Build),
    ] {
        let (mut base, base_input) = dependency("base", source);
        base.features
            .insert(domain, vec!["answer".into(), "default".into()]);
        let base_input = replace_files(
            &base_input,
            &[(
                "gugu.toml",
                "[package]\nname = \"base\"\n[features]\nanswer = []\n",
            )],
        );
        let (mut facade, facade_input) = dependency("facade", "pub use inner.{value}\n");
        facade.dependencies.push(edge("inner", &base.id));
        let result = compile_target(
            "use api.{value}\nfn main() { _ = value() }\n",
            vec![base, facade],
            vec![base_input, facade_input],
            &[("api", 1)],
            kind,
            Compiler::compile_sema_for_test,
        );
        assert!(result.is_success(), "{:?}", result.diagnostics());
    }
}

#[test]
fn dependency_custom_lib_entry_and_embedded_files_use_the_verified_input() {
    let (package, input) = dependency("assets", "");
    let input = replace_files(
        &input,
        &[
            (
                "gugu.toml",
                "[package]\nname = \"assets\"\n[lib]\npath = \"./api/mod.gg\"\n",
            ),
            (
                "api/mod.gg",
                "const data: [byte; 3] = std.mem.embed_file(\"../data.txt\")\npub fn size() int = int(data[0])\n",
            ),
            ("data.txt", "abc"),
        ],
    );
    let result = compile(
        "use assets.{size}\nfn main() { _ = size() }\n",
        vec![package],
        vec![input],
        &[("assets", 0)],
    );
    assert!(result.is_success(), "{:?}", result.diagnostics());
}
