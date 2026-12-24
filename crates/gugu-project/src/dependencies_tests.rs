use tempfile::TempDir;

use super::super::{Project, support::package};
use super::*;

#[path = "dependencies_tests/lock_structure.rs"]
mod lock_structure;

fn registry_candidate(name: &str, version: &str) -> PackageMetadata {
    PackageMetadata::new(PackageId::new(
        name,
        Version::parse(version).expect("valid candidate version"),
        PackageSource::Registry {
            registry: "public".to_owned(),
        },
    ))
}

#[test]
fn wildcard_requirements_enforce_component_count_and_complete_suffixes() {
    for text in [
        "1.2.3.*",
        "1.2.3.x-rc",
        "1.2.3.4",
        "1.*.2",
        "1..x",
        "*.1",
        "x+meta",
        "1.2+meta",
        "1.*+meta",
        "1.2.*-rc",
        "*, >1",
        ">=1, X",
        ">=*",
    ] {
        assert!(VersionReq::parse(text).is_err(), "{text}");
    }
    for (short, long) in [
        ("1.*", "1.x.*"),
        ("1.*", "1.X.X"),
        ("1.2.*", "1.2.x"),
        ("*", "X"),
    ] {
        assert_eq!(
            VersionReq::parse(short).unwrap(),
            VersionReq::parse(long).unwrap()
        );
    }
    let req = VersionReq::parse("1.*, >=1.2.3-rc+build.2").unwrap();
    assert!(req.matches(&Version::new(1, 2, 3)));
    assert!(!req.matches(&Version::new(1, 2, 2)));
}

#[test]
fn version_display_preserves_optional_suffixes_and_identifiers() {
    for text in [
        "0.0.0",
        "1.2.3-rc",
        "1.2.3+build",
        "1.2.3-rc.7+ci.0001",
        "1.2.3-BETA-x.0.20000000000000000000001+OS.00.sha-dead-beef",
    ] {
        let version = Version::parse(text).unwrap();
        assert_eq!(format!("[{version}]"), format!("[{text}]"));
    }
    let text = "=1.2.3-rc.7+ci.0001, <2.0.0";
    assert_eq!(VersionReq::parse(text).unwrap().to_string(), text);
}

#[test]
fn semver_supports_caret_wildcards_relational_and_prerelease() {
    let version = |value| Version::parse(value).expect("valid version");

    let caret = VersionReq::parse("1.2").expect("caret requirement");
    assert!(caret.matches(&version("1.9.0")));
    assert!(!caret.matches(&version("2.0.0")));

    let zero = VersionReq::parse("^0.0.0").expect("zero caret requirement");
    assert!(zero.matches(&version("0.0.0")));
    assert!(!zero.matches(&version("0.0.1")));

    let relational = VersionReq::parse(">=1.2, <2.0.0").expect("relational requirement");
    assert!(relational.matches(&version("1.2.0")));
    assert!(!relational.matches(&version("2.0.0")));

    let prerelease = VersionReq::parse(">=1.0.0-alpha.1, <2.0.0").expect("prerelease requirement");
    assert!(prerelease.matches(&version("1.0.0-alpha.2")));
    assert!(!prerelease.matches(&version("1.1.0-alpha.1")));

    let wildcard = VersionReq::parse("1.*").expect("wildcard requirement");
    assert!(wildcard.matches(&version("1.99.0")));
    assert!(!wildcard.matches(&version("2.0.0")));
    assert!(VersionReq::parse("1.*.2").is_err());
    let minor_wildcard = VersionReq::parse("1.2.*").expect("minor wildcard requirement");
    assert!(minor_wildcard.matches(&version("1.2.99")));
    assert!(!minor_wildcard.matches(&version("1.3.0")));
    let tilde = VersionReq::parse("~1.2").expect("tilde requirement");
    assert!(tilde.matches(&version("1.2.9")));
    assert!(!tilde.matches(&version("1.3.0")));
    let build = VersionReq::parse("=1.2.3+one").expect("build requirement");
    assert!(build.matches(&version("1.2.3+two")));
}

#[test]
fn metadata_keeps_canonical_key_order_but_does_not_change_requirement_matching() {
    for core in ["1.2.3", "1.2.3-rc.1"] {
        let versions = [
            "",
            "+000",
            "+A",
            "+a",
            "+a-",
            "+a.b",
            "+a0",
            "+alpha.10",
            "+alpha.2",
        ]
        .map(|suffix| Version::parse(&format!("{core}{suffix}")).unwrap());
        for left in &versions {
            let req = VersionReq::parse(&format!("={left}")).unwrap();
            for right in &versions {
                assert_eq!(left.cmp(right), left.to_string().cmp(&right.to_string()));
                assert!(req.matches(right));
            }
        }
    }
}

#[test]
fn build_metadata_keeps_the_existing_debug_and_error_shapes() {
    let version = Version::parse("1.2.3-rc.7+CI.0001.release-candidate").unwrap();
    assert_eq!(
        format!("{version:?}"),
        concat!(
            "Version { major: 1, minor: 2, patch: 3, ",
            "pre: [\"rc\", \"7\"], build: [\"CI\", \"0001\", \"release-candidate\"] }"
        )
    );
    assert_eq!(
        format!("{:?}", Version::new(1, 2, 3)),
        "Version { major: 1, minor: 2, patch: 3, pre: [], build: [] }"
    );
    for (suffix, diagnostic) in [
        ("", "版本标识符不能为空"),
        (".ci", "非法版本标识符 ``"),
        ("ci..001", "非法版本标识符 ``"),
        ("ci.", "非法版本标识符 ``"),
        ("ci~dev", "非法版本标识符 `ci~dev`"),
    ] {
        let text = format!("1.2.3+{suffix}");
        assert_eq!(Version::parse(&text).unwrap_err(), diagnostic);
        assert_eq!(
            VersionReq::parse(&format!("={text}")).unwrap_err(),
            diagnostic
        );
    }
}

#[test]
fn prerelease_numbers_compare_numerically_beyond_machine_width() {
    let versions = [
        "1.2.3-rc.9",
        "1.2.3-rc.10",
        "1.2.3-rc.18446744073709551615",
        "1.2.3-rc.18446744073709551616",
        "1.2.3-rc.99999999999999999999",
        "1.2.3-rc.100000000000000000000",
        "1.2.3-rc.100000000000000000000.1",
        "1.2.3-rc.-",
        "1.2.3-rc.0a",
        "1.2.3-rc.10a",
        "1.2.3-rc.2a",
        "1.2.3",
    ]
    .map(|text| Version::parse(text).unwrap());
    for pair in versions.windows(2) {
        let (lower, upper) = (&pair[0], &pair[1]);
        assert!(lower < upper, "{lower} should precede {upper}");
        let req = VersionReq::parse(&format!(">{lower}")).unwrap();
        assert!(req.matches(upper));
        assert!(!req.matches(lower));
    }
    assert!(Version::parse("1.2.3-rc.0100000000000000000000").is_err());
}

#[test]
fn shortened_comparisons_preserve_precision_operator_and_round_trip() {
    assert_eq!(VersionReq::default().to_string(), "*");
    for (req, allowed, rejected) in [
        (">1.2", "1.3.0", "1.2.99"),
        ("<=1.2", "1.2.99", "1.3.0"),
        (">1", "2.0.0", "1.9.9"),
        ("<=1", "1.9.9", "2.0.0"),
        (">=1.2.*", "1.3.0", "1.1.9"),
        ("<1.X", "0.9.0", "1.0.0"),
        ("^1.2.x", "1.3.0", "2.0.0"),
        ("~1.2.x", "1.2.9", "1.3.0"),
        ("=1.2", "1.2.9", "1.3.0"),
        ("1.2.*", "1.2.9", "1.3.0"),
        (">=1.2.1-rc, 1.*", "1.2.1", "1.2.1-rc"),
        ("^1.2, >=1.2.0-rc", "1.2.0-rc", "2.0.0"),
        ("~1.2, >=1.2.1-rc", "1.2.1", "1.2.1-rc"),
    ] {
        let requirement = VersionReq::parse(req).unwrap();
        let serialized = VersionReq::parse(&requirement.to_string()).unwrap();
        assert_eq!(requirement, serialized, "{req}");
        assert!(
            requirement.matches(&Version::parse(allowed).unwrap()),
            "{req}"
        );
        assert!(
            !requirement.matches(&Version::parse(rejected).unwrap()),
            "{req}"
        );
    }
}

#[test]
fn compatible_prefixes_exclude_next_prerelease_and_compare_maximum_numbers() {
    let max = u64::MAX;
    for (req, version) in [
        ("^1.2.3, >=2.0.0-rc", "2.0.0-rc"),
        ("~1.2, >=1.3.0-rc", "1.3.0-rc"),
    ] {
        assert!(
            !VersionReq::parse(req)
                .unwrap()
                .matches(&Version::parse(version).unwrap())
        );
    }
    let last = Version::new(1, max, 1);
    assert!(
        !VersionReq::parse(&format!(">1.{max}"))
            .unwrap()
            .matches(&last)
    );
    assert!(
        VersionReq::parse(&format!("<=1.{max}"))
            .unwrap()
            .matches(&last)
    );
}

#[test]
fn bare_versions_use_caret_bounds_and_keep_exact_pins_distinct() {
    for (bare, allowed, rejected) in [
        ("1.2.3", "1.9.0", "2.0.0"),
        ("0.2.1", "0.2.8", "0.3.0"),
        ("0.0.1", "0.0.1", "0.0.2"),
        ("0", "0.9.0", "1.0.0"),
        ("0.0", "0.0.9", "0.1.0"),
        ("1.2.3-alpha.1", "1.2.3-alpha.2", "1.3.0-alpha.1"),
        ("1.2.3+build", "1.2.4+other", "1.2.2"),
    ] {
        let req = VersionReq::parse(bare).unwrap();
        assert_eq!(req, VersionReq::parse(&format!("^{bare}")).unwrap());
        assert!(req.matches(&Version::parse(allowed).unwrap()), "{bare}");
        assert!(!req.matches(&Version::parse(rejected).unwrap()), "{bare}");
    }
    let pin = VersionReq::parse("=1.2.3").unwrap();
    assert!(pin.matches(&Version::new(1, 2, 3)));
    assert!(!pin.matches(&Version::new(1, 2, 4)));
}

#[test]
fn version_prefix_bounds_carry_across_full_components() {
    let max = u64::MAX;
    let last_major = VersionReq::parse(&format!("{max}.2.3")).unwrap();
    assert!(last_major.matches(&Version::new(max, 3, 0)));
    assert!(!last_major.matches(&Version::new(max, 2, 2)));
    for req in [format!("1.{max}.*"), format!("~1.{max}.0")] {
        let range = VersionReq::parse(&req).unwrap();
        assert!(range.matches(&Version::new(1, max, 1)));
        assert!(!range.matches(&Version::new(2, 0, 0)));
    }
    let last_patch = VersionReq::parse(&format!("0.0.{max}")).unwrap();
    assert!(last_patch.matches(&Version::new(0, 0, max)));
    assert!(!last_patch.matches(&Version::new(0, 1, 0)));
}

fn assert_manifest_alias_collision(scope: &str, first: &str, second: &str, alias: &str) {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        &format!("[package]\nname = \"app\"\n{scope}\n\"{first}\" = \"1\"\n\"{second}\" = \"1\"\n"),
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    let specs = project.dependency_specs();
    let resolution = project.resolve_dependencies(ResolveOptions {
        target: "x86_64-linux".into(),
        default_registry: "public".into(),
        registry_packages: [first, second]
            .map(|name| registry_candidate(name, "1.0.0"))
            .into(),
        ..ResolveOptions::default()
    });
    for error in [specs.as_ref().err(), resolution.as_ref().err()] {
        assert!(
            matches!(error, Some(crate::ProjectError::InvalidManifest { message, .. })
                if message.contains(&format!("`{alias}`"))
                && message.contains(&format!("`{first}`"))
                && message.contains(&format!("`{second}`"))
                && message.contains("冲突")),
            "{scope}: 清单别名冲突不得静默丢弃依赖，specs={specs:?}, resolution={resolution:?}"
        );
    }
}

#[test]
fn manifest_rejects_normalized_alias_collisions_in_one_scope() {
    assert_manifest_alias_collision("[dependencies]", "acme/core", "other/core", "core");
}

#[test]
fn manifest_rejects_normalized_alias_collisions_in_inactive_target() {
    assert_manifest_alias_collision(
        "[target.'cfg(target_os = \"windows\")'.dependencies]",
        "acme/data-lib",
        "other/data-lib",
        "data_lib",
    );
}

#[test]
fn manifest_explicit_alias_rename_preserves_both_dependencies() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        r#"
[package]
name = "app"
[dependencies]
"acme/core" = "1"
other_core = { package = "other/core", version = "1" }
"#,
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    let graph = project
        .resolve_dependencies(ResolveOptions {
            default_registry: "public".into(),
            registry_packages: ["acme/core", "other/core"]
                .map(|name| registry_candidate(name, "1.0.0"))
                .into(),
            ..ResolveOptions::default()
        })
        .unwrap();
    let app = graph
        .packages
        .iter()
        .find(|p| p.id.name() == "app")
        .unwrap();
    assert_eq!(
        app.dependencies
            .iter()
            .map(|edge| (edge.alias.as_str(), edge.package.name()))
            .collect::<Vec<_>>(),
        [("core", "acme/core"), ("other_core", "other/core")]
    );
}

#[test]
fn manifest_same_alias_in_distinct_target_and_build_scopes_is_valid() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        r#"
[package]
name = "app"
[target.'cfg(target_os = "linux")'.dependencies]
"acme/core" = "1"
[target.'cfg(target_os = "windows")'.dependencies]
"other/core" = "1"
[build.dependencies]
"build/core" = "1"
"#,
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    let specs = project.dependency_specs().unwrap();
    assert_eq!(specs.len(), 3);
    assert!(specs.iter().all(|spec| spec.alias == "core"));
    let candidates =
        ["acme/core", "other/core", "build/core"].map(|name| registry_candidate(name, "1.0.0"));
    for (target, normal) in [
        ("x86_64-linux", "acme/core"),
        ("x86_64-windows", "other/core"),
    ] {
        let graph = project
            .resolve_dependencies(ResolveOptions {
                target: target.into(),
                default_registry: "public".into(),
                registry_packages: candidates.clone().into(),
                ..ResolveOptions::default()
            })
            .unwrap();
        let app = graph
            .packages
            .iter()
            .find(|p| p.id.name() == "app")
            .unwrap();
        assert_eq!(
            app.dependencies
                .iter()
                .map(|edge| (edge.alias.as_str(), edge.domain, edge.package.name()))
                .collect::<Vec<_>>(),
            [
                ("core", DependencyDomain::Normal, normal),
                ("core", DependencyDomain::Build, "build/core")
            ],
        );
    }
}

#[test]
fn shorthand_and_table_requirements_resolve_the_same_compatible_version() {
    for declaration in [
        r#""1.2""#,
        r#"{ version = "1.2" }"#,
        r#""1.2.3""#,
        r#"{ version = "1.2.3" }"#,
    ] {
        let root = TempDir::new().unwrap();
        let app = package(
            &root,
            "app",
            &format!("[package]\nname = \"app\"\n[dependencies]\n\"acme/core\" = {declaration}\n"),
            &[("src/lib.gg", "")],
        );
        let project = Project::discover(app).unwrap();
        let graph = project
            .resolve_dependencies(ResolveOptions {
                default_registry: "public".into(),
                registry_packages: vec![
                    registry_candidate("acme/core", "1.1.0"),
                    registry_candidate("acme/core", "1.8.2"),
                    registry_candidate("acme/core", "2.0.0"),
                ],
                ..ResolveOptions::default()
            })
            .unwrap();
        let core = graph
            .packages
            .iter()
            .find(|entry| entry.id.name() == "acme/core")
            .unwrap();
        assert_eq!(core.id.version(), &Version::new(1, 8, 2));
    }
}

#[test]
fn workspace_shorthand_keeps_member_features_and_default_policy() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        "[package]\nname = \"app\"\n[test-dependencies]\ncore = { workspace = true, features = [\"json\"], default-features = false }\n",
        &[("src/lib.gg", "")],
    );
    std::fs::write(
        root.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"app\"]\n[workspace.dependencies]\ncore = \"~1.2\"\n",
    )
    .unwrap();
    let specs = Project::discover(app).unwrap().dependency_specs().unwrap();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].domain, DependencyDomain::Test);
    assert_eq!(specs[0].version, VersionReq::parse("~1.2").unwrap());
    assert_eq!(specs[0].features, ["json"]);
    assert!(!specs[0].default_features);
}

#[test]
fn workspace_dependencies_reject_local_source_and_version_overrides() {
    let root = TempDir::new().unwrap();
    for inherited in [r#""1.2""#, r#"{ version = "1.2" }"#] {
        std::fs::write(
            root.path().join("gugu.toml"),
            format!(
                "[workspace]\nmembers = [\"app\"]\n[workspace.dependencies]\ncore = {inherited}\n"
            ),
        )
        .unwrap();
        for (key, local) in [
            ("version", "2"),
            ("path", "../other"),
            ("package", "acme/other"),
        ] {
            let app = package(
                &root,
                "app",
                &format!(
                    "[package]\nname = \"app\"\n[dependencies]\ncore = {{ workspace = true, {key} = \"{local}\" }}\n"
                ),
                &[("src/lib.gg", "")],
            );
            let error = Project::discover(app)
                .unwrap()
                .dependency_specs()
                .unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains("`core`") && message.contains(key),
                "{message}"
            );
        }
    }
}

#[test]
fn malformed_build_and_conditional_tables_report_the_full_field_even_when_inactive() {
    let root = TempDir::new().unwrap();
    let condition = r#"'cfg(target_os = "windows")'"#;
    for (key, value) in [
        ("target".to_owned(), "1"),
        ("build.dependencies".to_owned(), "false"),
        ("build.target".to_owned(), r#""linux""#),
        (format!("target.{condition}"), "[]"),
        (format!("target.{condition}.dependencies"), "3"),
        (format!("target.{condition}.test-dependencies"), "[]"),
        (
            format!("build.target.{condition}.dependencies"),
            r#""core""#,
        ),
    ] {
        let app = package(
            &root,
            "app",
            &format!("{key} = {value}\n[package]\nname = \"app\"\n"),
            &[("src/lib.gg", "")],
        );
        let error = Project::discover(app).unwrap_err().to_string();
        assert!(error.contains(&key) && error.contains("TOML 表"), "{error}");
    }
    let app = package(
        &root,
        "app",
        &format!(
            "[package]\nname = \"app\"\n[build.dependencies]\n[target.{condition}.dependencies]\n"
        ),
        &[("src/lib.gg", "")],
    );
    assert!(
        Project::discover(app)
            .unwrap()
            .dependency_specs()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn invalid_dependency_values_are_never_treated_as_unconstrained() {
    for value in [
        r#""""#,
        r#""wrong""#,
        "true",
        "23",
        r#"["1.0"]"#,
        "{ version = 23 }",
    ] {
        let root = TempDir::new().unwrap();
        let app = package(
            &root,
            "app",
            &format!("[package]\nname = \"app\"\n[build.dependencies]\ncore = {value}\n"),
            &[("src/lib.gg", "")],
        );
        let error = Project::discover(app)
            .unwrap()
            .dependency_specs()
            .unwrap_err();
        assert!(error.to_string().contains("`core`"), "{value}: {error}");
    }
}

#[test]
fn target_conditions_only_activate_matching_target() {
    let linux = TargetCondition::parse("cfg(all(target_os = \"linux\", target_arch = \"x86_64\"))")
        .expect("condition parses");
    assert!(linux.matches("x86_64-linux"));
    assert!(!linux.matches("x86_64-windows"));

    let not_windows =
        TargetCondition::parse("cfg(not(target_os = \"windows\"))").expect("not condition parses");
    assert!(not_windows.matches("x86_64-linux"));
    assert!(!not_windows.matches("x86_64-windows"));
    assert!(TargetCondition::parse("target_os = \"linux\"").is_err());
}

#[test]
fn manifest_cfg_preserves_nested_conditions_and_errors() {
    let input = r#"  cfg(all(true, not(false,), any(target = "aarch64-linux", target_env = "msvc"), target_pointer_width = "64",))  "#;
    let condition = TargetCondition::parse(input).unwrap();
    assert_eq!(condition.expression(), input.trim());
    assert_eq!(condition.to_string(), input.trim());
    assert!(condition.matches("aarch64-linux"));
    assert!(condition.matches("x86_64-windows"));
    assert!(!condition.matches("x86_64-linux"));
    assert!(!condition.matches("aarch64-macos"));

    assert!(
        TargetCondition::parse("cfg(all())")
            .unwrap()
            .matches("x86_64-linux")
    );
    assert!(
        !TargetCondition::parse("cfg(any())")
            .unwrap()
            .matches("x86_64-linux")
    );
    assert_eq!(
        TargetCondition::parse("cfg(not(true, false))").unwrap_err(),
        "target cfg not 只能有一个参数"
    );
    assert_eq!(
        TargetCondition::parse(r#"cfg(unknown = "linux")"#).unwrap_err(),
        "未知 target cfg 名称 `unknown`"
    );
    assert_eq!(
        TargetCondition::parse("cfg(unknown = linux)").unwrap_err(),
        "target cfg 值必须是双引号字符串"
    );
    assert_eq!(
        TargetCondition::parse(r#"cfg(target_os = "视窗")"#).unwrap_err(),
        "target cfg 字符串只允许 ASCII 且不允许转义"
    );
    assert_eq!(
        TargetCondition::parse("cfg(all(true false))").unwrap_err(),
        "target cfg 参数之间需要逗号"
    );
}

#[test]
fn resolves_path_registry_alias_features_and_domains_deterministically() {
    let root = TempDir::new().expect("tempdir");
    let app = package(
        &root,
        "app",
        "[package]\nowner = \"acme\"\nname = \"app\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore_alias = { package = \"core\", path = \"../core\" }\njson = { package = \"acme/json\", version = \"^1\", default-features = false, features = [\"base\"] }\n\n[test-dependencies]\ncheck = { package = \"acme/check\", version = \"0.4\" }\n\n[features]\ndefault = [\"json/serde\"]\n\n[target.'cfg(target_os = \"windows\")'.dependencies]\nwin = { package = \"acme/win\", version = \"1\" }\n\n[build.dependencies]\nbuilder = { package = \"acme/builder\", version = \"1\" }\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    package(
        &root,
        "core",
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n",
        &[("src/lib.gg", "fn core() {}\n")],
    );
    std::fs::write(
        root.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"app\", \"core\"]\n",
    )
    .expect("workspace manifest");

    let project = Project::discover(&app).expect("project discovers");
    let mut json_110 = registry_candidate("acme/json", "1.1.0");
    json_110.features.insert("default".to_owned(), Vec::new());
    json_110.features.insert("base".to_owned(), Vec::new());
    json_110.features.insert("serde".to_owned(), Vec::new());
    let mut json_120 = registry_candidate("acme/json", "1.2.0");
    json_120.features.insert("default".to_owned(), Vec::new());
    json_120.features.insert("base".to_owned(), Vec::new());
    json_120.features.insert("serde".to_owned(), Vec::new());
    let check = registry_candidate("acme/check", "0.4.2");
    let builder = registry_candidate("acme/builder", "1.0.0");
    let win = registry_candidate("acme/win", "1.0.0");
    let candidate_order = vec![
        win.clone(),
        check.clone(),
        json_110.clone(),
        builder.clone(),
        json_120.clone(),
    ];
    let graph = project
        .resolve_dependencies(ResolveOptions {
            target: "x86_64-linux".to_owned(),
            host: "x86_64-linux".to_owned(),
            default_registry: "public".to_owned(),
            registry_packages: candidate_order,
            ..ResolveOptions::default()
        })
        .expect("dependencies resolve");
    let reversed = project
        .resolve_dependencies(ResolveOptions {
            target: "x86_64-linux".to_owned(),
            host: "x86_64-linux".to_owned(),
            default_registry: "public".to_owned(),
            registry_packages: vec![json_120, builder, json_110, check, win],
            ..ResolveOptions::default()
        })
        .expect("dependencies resolve in reversed order");
    assert_eq!(
        graph.to_toml().expect("lock encodes"),
        reversed.to_toml().expect("reversed lock encodes")
    );
    let names = graph
        .packages
        .iter()
        .map(|package| package.id.name())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        vec![
            "acme/app",
            "acme/builder",
            "acme/check",
            "acme/json",
            "core"
        ]
    );
    let json = graph
        .packages
        .iter()
        .find(|package| package.id.name() == "acme/json")
        .expect("json package");
    assert_eq!(json.id.version().to_string(), "1.2.0");
    assert!(
        json.features
            .values()
            .flatten()
            .any(|feature| feature == "serde")
    );
    assert!(
        graph
            .packages
            .iter()
            .all(|package| package.id.name() != "acme/win")
    );

    let encoded = graph.to_toml().expect("lock encodes");
    assert!(!encoded.contains(root.path().to_str().expect("utf8 temp path")));
    assert_eq!(
        LockGraph::from_toml(&encoded)
            .expect("lock round trips")
            .to_toml()
            .expect("lock re-encodes"),
        encoded
    );
}

#[cfg(target_os = "linux")]
#[test]
fn path_dependency_rejects_unrepresentable_canonical_source_instead_of_decoy() {
    use std::{
        ffi::OsString,
        os::unix::{ffi::OsStringExt, fs::symlink},
    };

    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        "[package]\nname = 'app'\n[dependencies]\ncore = { path = '../dep-link' }\n",
        &[("src/lib.gg", "")],
    );
    package(
        &root,
        "staging/core",
        "[package]\nname = 'core'\nversion = '1.0.0'\n",
        &[("src/lib.gg", "")],
    );
    let invalid = root.path().join(OsString::from_vec(b"bad\xff".to_vec()));
    std::fs::rename(root.path().join("staging"), &invalid).unwrap();
    symlink(invalid.join("core"), root.path().join("dep-link")).unwrap();
    // 丢失 bad\xff 分量的锁路径 ../core 恰好指向另一个版本的真实 package。
    package(
        &root,
        "core",
        "[package]\nname = 'core'\nversion = '9.0.0'\n",
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    let specs = project.dependency_specs();
    let resolution = project.resolve_dependencies(ResolveOptions::default());
    for error in [specs.as_ref().err(), resolution.as_ref().err()] {
        assert!(
            matches!(error, Some(crate::ProjectError::DependencyResolution { package, message })
            if package == "core" && message.contains("path source") && message.contains("UTF-8")),
            "不可表示的真实路径不得产生指向诱饵的锁身份：specs={specs:?}, resolution={resolution:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn path_dependency_keeps_valid_relative_identity_under_shared_non_utf8_root() {
    use std::{
        ffi::OsString,
        os::unix::{ffi::OsStringExt, fs::symlink},
    };

    let root = TempDir::new().unwrap();
    package(
        &root,
        "staging/app",
        "[package]\nname = 'app'\n[dependencies]\ncore = { path = '../dep-link' }\n",
        &[("src/lib.gg", "")],
    );
    package(
        &root,
        "staging/core",
        "[package]\nname = 'core'\nversion = '1.0.0'\n",
        &[("src/lib.gg", "")],
    );
    symlink("core", root.path().join("staging/dep-link")).unwrap();
    let shared = root.path().join(OsString::from_vec(b"shared\xff".to_vec()));
    std::fs::rename(root.path().join("staging"), &shared).unwrap();
    let project = Project::discover(shared.join("app")).unwrap();
    assert_eq!(project.dependency_specs().unwrap().len(), 1);
    let graph = project
        .resolve_dependencies(ResolveOptions::default())
        .unwrap();
    assert_eq!(graph.packages.len(), 2);
    for (name, expected) in [("app", "."), ("core", "../core")] {
        let package = graph.packages.iter().find(|p| p.id.name() == name).unwrap();
        assert_eq!(
            package.id.source(),
            &PackageSource::Path {
                path: expected.into()
            }
        );
    }
    let serialized = graph.to_toml().unwrap();
    assert_eq!(
        LockGraph::from_toml(&serialized)
            .unwrap()
            .to_toml()
            .unwrap(),
        serialized
    );
}

#[test]
fn optional_dependency_alias_is_a_selectable_feature_until_hidden() {
    let root = TempDir::new().unwrap();
    for (reference, exposed) in [("json_lib", true), ("dep:json_lib", false)] {
        let app = package(
            &root,
            "app",
            &format!(
                r#"
[package]
name = "app"
[dependencies]
"acme/json-lib" = {{ version = "1", optional = true }}
[features]
bundle = ["{reference}"]
"#
            ),
            &[("src/lib.gg", "")],
        );
        let project = Project::discover(app).unwrap();
        let package = project.current_package().unwrap();
        let selected =
            package.select_targets_in(&crate::TargetSelection::Lib, &["json_lib".into()]);
        assert_eq!(selected.is_ok(), exposed);
        let resolve = |feature: &str| {
            project.resolve_dependencies(ResolveOptions {
                root_features: [("app".to_owned(), vec![feature.to_owned()])].into(),
                default_registry: "public".to_owned(),
                registry_packages: vec![registry_candidate("acme/json-lib", "1.2.3")],
                ..ResolveOptions::default()
            })
        };
        assert_eq!(resolve("json_lib").is_ok(), exposed);
        assert!(resolve("dep:json_lib").is_err());
        let graph = resolve("bundle").unwrap();
        let app = graph
            .packages
            .iter()
            .find(|pkg| pkg.id.name() == "app")
            .unwrap();
        assert_eq!(app.dependencies.len(), 1);
        assert_eq!(app.dependencies[0].alias, "json_lib");
        assert_eq!(
            app.features[&DependencyDomain::Normal]
                .iter()
                .any(|feature| feature == "json_lib"),
            exposed
        );
    }
}

#[test]
fn forwarding_features_activates_the_optional_dependency_in_its_domain() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        r#"
[package]
name = "app"
[test-dependencies]
engine = { package = "acme/codec", version = "1", optional = true, default-features = false, features = ["base"] }
[features]
manual = ["dep:engine"]
fast = ["engine/simd"]
bundle = ["fast", "engine/portable"]
broken = ["engine/missing"]
"#,
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    let resolve = |feature: &str| {
        let mut codec = registry_candidate("acme/codec", "1.0.0");
        for name in ["base", "simd", "portable"] {
            codec.features.insert(name.into(), Vec::new());
        }
        project.resolve_dependencies(ResolveOptions {
            default_registry: "public".into(),
            registry_packages: vec![codec],
            root_features: [("app".into(), vec![feature.into()])].into(),
            ..ResolveOptions::default()
        })
    };
    assert_eq!(resolve("default").unwrap().packages.len(), 1);
    assert!(
        resolve("broken")
            .unwrap_err()
            .to_string()
            .contains("missing")
    );
    let graph = resolve("bundle").unwrap();
    let codec = graph
        .packages
        .iter()
        .find(|pkg| pkg.id.name() == "acme/codec")
        .unwrap();
    assert_eq!(codec.features.len(), 1);
    assert_eq!(
        codec.features[&DependencyDomain::Test],
        ["base", "portable", "simd"]
    );
    let app = graph
        .packages
        .iter()
        .find(|pkg| pkg.id.name() == "app")
        .unwrap();
    assert_eq!(app.dependencies.len(), 1);
    assert_eq!(app.dependencies[0].alias, "engine");
    assert_eq!(app.dependencies[0].features, ["base", "portable", "simd"]);
    assert_eq!(
        app.features[&DependencyDomain::Test],
        ["bundle", "default", "fast"]
    );
}

#[test]
fn explicit_feature_does_not_activate_a_dependency_just_because_the_names_match() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        r#"
[package]
name = "app"
[dependencies]
codec = { package = "acme/codec", version = "1", optional = true }
[features]
default = ["codec"]
codec = []
bundle = ["dep:codec"]
"#,
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    let graph = project
        .resolve_dependencies(ResolveOptions::default())
        .unwrap();
    assert_eq!(graph.packages.len(), 1);
    assert!(graph.packages[0].dependencies.is_empty());
    assert_eq!(
        graph.packages[0].features[&DependencyDomain::Normal],
        ["codec", "default"]
    );
}

#[test]
fn optional_feature_names_follow_workspace_overlays_and_conditional_tables() {
    let root = TempDir::new().unwrap();
    std::fs::write(
        root.path().join("gugu.toml"),
        r#"
[workspace]
members = ["app"]
[workspace.dependencies]
mock = { package = "acme/mock", version = "1", optional = true }
plain = { package = "acme/plain", version = "1", optional = true }
"#,
    )
    .unwrap();
    let app = package(
        &root,
        "app",
        r#"
[package]
name = "app"
[test-dependencies]
mock = { workspace = true }
plain = { workspace = true, optional = false }
[build.dependencies]
builder = { package = "acme/build", version = "1", optional = true }
[target.'cfg(target_os = "windows")'.dependencies]
ui = { package = "acme/ui", version = "1", optional = true }
[build.target.'cfg(target_os = "linux")'.dependencies]
codegen = { package = "acme/codegen", version = "1", optional = true }
"#,
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    assert_eq!(
        project.current_package().unwrap().declared_features(),
        ["builder", "codegen", "default", "mock", "ui"]
    );
}

#[test]
fn empty_root_features_still_resolve_required_edges_in_each_domain() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        r#"
[package]
name = "app"
[features]
default = ["dep:addon"]
[dependencies]
core = { package = "acme/core", version = "1" }
addon = { package = "acme/addon", version = "1", optional = true }
[test-dependencies]
checks = { package = "acme/checks", version = "1" }
[build.dependencies]
builder = { package = "acme/builder", version = "1" }
"#,
        &[("src/lib.gg", "")],
    );
    let project = Project::discover(app).unwrap();
    let graph = project
        .resolve_dependencies(ResolveOptions {
            root_default_features: [("app".to_owned(), false)].into(),
            default_registry: "public".to_owned(),
            registry_packages: ["acme/core", "acme/checks", "acme/builder"]
                .map(|name| registry_candidate(name, "1.0.0"))
                .into(),
            ..ResolveOptions::default()
        })
        .unwrap();
    let app = graph
        .packages
        .iter()
        .find(|pkg| pkg.id.name() == "app")
        .unwrap();
    assert!(app.features.values().all(Vec::is_empty));
    assert_eq!(app.dependencies.len(), 3);
    for (alias, domain) in [
        ("core", DependencyDomain::Normal),
        ("checks", DependencyDomain::Test),
        ("builder", DependencyDomain::Build),
    ] {
        assert!(
            app.dependencies
                .iter()
                .any(|dep| dep.alias == alias && dep.domain == domain)
        );
    }
}

#[test]
fn featureless_dependencies_keep_transitive_edges_and_cycle_checks() {
    let root = TempDir::new().unwrap();
    let link = |name: &str, child: &str| {
        let spec = format!(
            "[package]\nname = \"{name}\"\n[dependencies]\n{child} = {{ path = \"../{child}\", default-features = false }}\n"
        );
        package(&root, name, &spec, &[("src/lib.gg", "")])
    };
    let app = link("app", "core");
    link("core", "leaf");
    package(
        &root,
        "leaf",
        "[package]\nname = \"leaf\"\n",
        &[("src/lib.gg", "")],
    );
    std::fs::write(
        root.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"app\", \"core\", \"leaf\"]\n",
    )
    .unwrap();
    // 只选 app 为根，避免 workspace 根的默认 feature 掩盖传递依赖丢失。
    let resolve = || {
        Project::discover(&app)
            .unwrap()
            .resolve_dependencies(ResolveOptions {
                roots: vec!["app".to_owned()],
                ..ResolveOptions::default()
            })
    };
    let graph = resolve().unwrap();
    let core = graph
        .packages
        .iter()
        .find(|pkg| pkg.id.name() == "core")
        .unwrap();
    assert!(core.features.values().all(Vec::is_empty));
    assert_eq!(core.dependencies.len(), 1);
    assert_eq!(core.dependencies[0].package.name(), "leaf");
    assert!(!core.dependencies[0].default_features);
    link("leaf", "core");
    let error = resolve().unwrap_err();
    assert!(error.to_string().contains("循环"), "{error}");
}

#[test]
fn local_diamond_merges_features_and_keeps_both_incoming_edges() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        r#"[package]
name = "app"
[dependencies]
left = { path = "../left", default-features = false }
right = { path = "../right", default-features = false }
"#,
        &[("src/lib.gg", "")],
    );
    for (parent, alias, feature) in [
        ("left", "left_shared", "alpha"),
        ("right", "right_shared", "beta"),
    ] {
        let manifest = format!(
            "[package]\nname = \"{parent}\"\n[dependencies]\n{alias} = {{ package = \"shared\", path = \"../shared\", features = [\"{feature}\"], default-features = false }}\n"
        );
        package(&root, parent, &manifest, &[("src/lib.gg", "")]);
    }
    package(
        &root,
        "shared",
        "[package]\nname = \"shared\"\n[features]\nalpha = []\nbeta = []\n",
        &[("src/lib.gg", "")],
    );
    std::fs::write(
        root.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"app\", \"left\", \"right\", \"shared\"]\n",
    )
    .unwrap();

    let project = Project::discover(&app).unwrap();
    let graph = project
        .resolve_dependencies(ResolveOptions {
            roots: vec!["app".to_owned()],
            ..ResolveOptions::default()
        })
        .unwrap();
    let graph = LockGraph::from_toml(&graph.to_toml().unwrap()).unwrap();
    assert_eq!(
        graph
            .packages
            .iter()
            .map(|pkg| pkg.id.name())
            .collect::<Vec<_>>(),
        ["app", "left", "right", "shared"]
    );
    let find = |name| {
        graph
            .packages
            .iter()
            .find(|pkg| pkg.id.name() == name)
            .unwrap()
    };
    let shared = find("shared");
    assert_eq!(
        shared.features[&DependencyDomain::Normal],
        ["alpha", "beta"]
    );
    for (parent, alias, feature) in [
        ("left", "left_shared", "alpha"),
        ("right", "right_shared", "beta"),
    ] {
        let [edge] = find(parent).dependencies.as_slice() else {
            panic!("expected one edge for {parent}")
        };
        assert_eq!(edge.package, shared.id);
        assert_eq!(edge.alias, alias);
        assert_eq!(edge.domain, DependencyDomain::Normal);
        assert_eq!(edge.features, [feature]);
        assert!(!edge.default_features);
    }
}

fn cyclic_registry_candidate() -> PackageMetadata {
    registry_candidate("acme/core", "1.1.0").with_dependencies(vec![DependencySpec {
        alias: "loop_back".into(),
        package: "acme/core".into(),
        version: VersionReq::parse("=1.1.0").unwrap(),
        source: DependencySource::registry("public"),
        features: Vec::new(),
        default_features: false,
        optional: false,
        domain: DependencyDomain::Normal,
        target: None,
    }])
}

fn registry_cycle_project(root: &TempDir) -> Project {
    let app = package(
        root,
        "app",
        "[package]\nname = \"app\"\n[dependencies]\ncore = { package = \"acme/core\", version = \"^1\" }\n",
        &[("src/lib.gg", "")],
    );
    Project::discover(app).unwrap()
}

#[test]
fn registry_resolution_backtracks_from_cyclic_candidate() {
    let root = TempDir::new().unwrap();
    let project = registry_cycle_project(&root);
    let good = registry_candidate("acme/core", "1.0.0");
    let cyclic = cyclic_registry_candidate();
    let resolve = |candidates| {
        project
            .resolve_dependencies(ResolveOptions {
                registry_packages: candidates,
                default_registry: "public".into(),
                ..ResolveOptions::default()
            })
            .expect("存在无环的兼容版本，候选环不能使整体解析失败")
    };
    let graph = resolve(vec![good.clone(), cyclic.clone()]);
    let same = resolve(vec![cyclic, good]);
    assert_eq!(graph.to_toml().unwrap(), same.to_toml().unwrap());
    let cores = graph
        .packages
        .iter()
        .filter(|package| package.id.name() == "acme/core")
        .collect::<Vec<_>>();
    let [core] = cores.as_slice() else {
        panic!("各域应使用唯一的合法版本");
    };
    assert_eq!(core.id.version(), &Version::new(1, 0, 0));
    assert!(core.dependencies.is_empty());
    assert_eq!(
        core.features.keys().copied().collect::<Vec<_>>(),
        [DependencyDomain::Normal, DependencyDomain::Test]
    );
}

#[test]
fn registry_resolution_reports_cycle_when_no_acyclic_candidate_exists() {
    let root = TempDir::new().unwrap();
    let project = registry_cycle_project(&root);
    let error = project
        .resolve_dependencies(ResolveOptions {
            registry_packages: vec![cyclic_registry_candidate()],
            default_registry: "public".into(),
            ..ResolveOptions::default()
        })
        .expect_err("候选均有环时仍必须拒绝");
    assert!(matches!(error, crate::ProjectError::DependencyResolution {
        package, message
    } if package == "acme/core" && message == "依赖图包含循环"));
}

#[test]
fn rejects_dependency_cycles_and_unsatisfied_versions() {
    let root = TempDir::new().expect("tempdir");
    let app = package(
        &root,
        "app",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ncore = { path = \"../core\" }\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    package(
        &root,
        "core",
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n[dependencies]\napp = { path = \"../app\" }\n",
        &[("src/lib.gg", "fn core() {}\n")],
    );
    std::fs::write(
        root.path().join("gugu.toml"),
        "[workspace]\nmembers = [\"app\", \"core\"]\n",
    )
    .expect("workspace manifest");
    let project = Project::discover(&app).expect("project discovers");
    let cycle = project
        .resolve_dependencies(ResolveOptions::default())
        .expect_err("cycle fails");
    assert!(cycle.to_string().contains("循环"));

    let root = TempDir::new().expect("tempdir");
    let app = package(
        &root,
        "app",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\njson = { package = \"acme/json\", version = \"^1\" }\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    let project = Project::discover(&app).expect("project discovers");
    let options = ResolveOptions {
        registry_packages: vec![registry_candidate("acme/json", "2.0.0")],
        ..ResolveOptions::default()
    };
    let unsatisfied = project
        .resolve_dependencies(options)
        .expect_err("unsatisfied version fails");
    assert!(unsatisfied.to_string().contains("没有满足"));
}

#[test]
fn lock_toml_canonicalizes_only_wire_order_and_domain_features() {
    use DependencyDomain::{Build, Normal, Test};

    let id = |name, minor, path: &str| {
        PackageId::new(
            name,
            Version::new(1, minor, 0),
            PackageSource::Path { path: path.into() },
        )
    };
    let root = id("app", 0, "app");
    let low = id("core", 2, "legacy");
    let high = id("core", 10, "latest");
    let edge = |alias: &str, package: &PackageId, domain, target: Option<&str>| LockedDependency {
        alias: alias.into(),
        package: package.clone(),
        domain,
        target: target.map(str::to_owned),
        features: vec!["z".into(), "a".into(), "z".into()],
        default_features: target.is_none(),
    };
    let edges = [
        edge("z", &low, Build, None),
        edge("x", &high, Normal, None),
        edge("x", &low, Normal, Some(r#"cfg(target_os = "windows")"#)),
        edge("a", &high, Test, None),
        edge("x", &low, Normal, Some(r#"cfg(target_os = "linux")"#)),
        edge("a", &high, Normal, None),
    ];
    let package = |id, dependencies, features| LockedPackage {
        id,
        checksum: None,
        dependencies,
        features,
    };
    let graph = LockGraph {
        version: 1,
        packages: vec![
            package(high.clone(), vec![], Default::default()),
            package(
                root.clone(),
                edges.to_vec(),
                [
                    (Normal, vec!["z".into(), "a".into(), "z".into()]),
                    (Test, vec!["f".into(), "b".into()]),
                ]
                .into(),
            ),
            package(low.clone(), vec![], Default::default()),
        ],
    };
    let original = graph.clone();
    let text = graph.to_toml().unwrap();
    assert_eq!(graph, original);
    let decoded = LockGraph::from_toml(&text).unwrap();
    assert!(
        decoded
            .packages
            .iter()
            .map(|package| &package.id)
            .eq([&root, &low, &high])
    );
    let app = &decoded.packages[0];
    assert_eq!(
        app.dependencies,
        [5, 2, 4, 1, 3, 0].map(|i| edges[i].clone())
    );
    assert_eq!(app.features[&Normal], ["a", "z"]);
    assert_eq!(app.features[&Test], ["b", "f"]);
    assert!(app.features[&Build].is_empty());
    assert_eq!(decoded.to_toml().unwrap(), text);
}

#[test]
fn lock_graph_rejects_absolute_path_and_unknown_edges() {
    let absolute = "version = 1\n[[package]]\nname = \"app\"\nversion = \"1.0.0\"\nsource = \"path+/tmp/app\"\ndependencies = []\nfeatures = { normal = [], test = [], build = [] }\n";
    assert!(LockGraph::from_toml(absolute).is_err());

    let unknown = "version = 1\n[[package]]\nname = \"app\"\nversion = \"1.0.0\"\nsource = \"registry+public\"\ndependencies = [{ alias = \"missing\", package = \"missing\", version = \"1.0.0\", source = \"registry+public\", kind = \"normal\", features = [], default-features = true }]\nfeatures = { normal = [], test = [], build = [] }\n";
    assert!(LockGraph::from_toml(unknown).is_err());
}

fn registry_lock_with_target(target: &str) -> String {
    format!(
        r#"version = 1
[[package]]
name = "acme/app"
version = "1.0.0"
source = "registry+public"
dependencies = [{{ alias = "core", package = "acme/core", version = "1.0.0", source = "registry+public", kind = "normal", target = '{target}', features = [], default-features = false }}]
features = {{ normal = [], test = [], build = [] }}
[[package]]
name = "acme/core"
version = "1.0.0"
source = "registry+public"
dependencies = []
features = {{ normal = [], test = [], build = [] }}
"#
    )
}

#[test]
fn lock_read_rejects_malformed_target_conditions() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("gugu.lock");
    for (target, reason) in [
        (r#"cfg(unknown = "linux")"#, "未知 target cfg 名称"),
        ("cfg(not(true, false))", "not 只能有一个参数"),
        ("linux", "target 条件必须是 cfg"),
    ] {
        let text = registry_lock_with_target(target);
        let error = LockGraph::from_toml(&text).expect_err("无效 target 不能进入锁图");
        assert!(
            matches!(error, crate::ProjectError::DependencyResolution { package, message }
            if package == "gugu.lock" && message.contains("`core`") && message.contains(reason)),
            "{target}"
        );
        std::fs::write(&path, &text).unwrap();
        let error = LockGraph::read(&path).expect_err("文件读取也必须报告锁错误");
        assert!(
            matches!(error, crate::ProjectError::Lockfile { path: actual, message }
            if actual == path && message.contains("`core`") && message.contains(reason)),
            "{target}"
        );
    }
}

#[test]
fn lock_write_rejects_malformed_target_without_replacing_previous_contents() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("gugu.lock");
    let text = registry_lock_with_target(r#"cfg(target_os = "linux")"#);
    std::fs::write(&path, &text).unwrap();
    let mut graph = LockGraph::read(&path).unwrap();
    graph.packages[0].dependencies[0].target = Some("cfg(not(true, false))".into());
    for error in [
        graph.to_toml().unwrap_err(),
        graph.write(&path).unwrap_err(),
    ] {
        assert!(
            matches!(error, crate::ProjectError::DependencyResolution { package, message }
            if package == "gugu.lock" && message.contains("`core`") && message.contains("not 只能有一个参数"))
        );
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn lock_valid_target_preserves_wire_text_and_restores_candidate() {
    let target = r#"  cfg(all(target_os = "linux", true,))  "#;
    let graph = LockGraph::from_toml(&registry_lock_with_target(target)).unwrap();
    assert_eq!(
        graph.packages[0].dependencies[0].target.as_deref(),
        Some(target)
    );
    let serialized = graph.to_toml().unwrap();
    let decoded = LockGraph::from_toml(&serialized).unwrap();
    assert_eq!(decoded, graph);
    assert_eq!(decoded.to_toml().unwrap(), serialized);
    let (registry, git) = crate::candidates_from_lock(&decoded);
    assert!(git.is_empty());
    let app = registry
        .iter()
        .find(|metadata| metadata.id.name() == "acme/app")
        .unwrap();
    let [edge] = app.dependencies.as_slice() else {
        panic!("锁边必须恢复为唯一候选声明")
    };
    let restored = edge.target.as_ref().unwrap();
    assert_eq!(restored, &TargetCondition::parse(target).unwrap());
    assert!(restored.matches("x86_64-linux"));
    assert!(!restored.matches("x86_64-windows"));
}

#[test]
fn lock_paths_reject_drive_prefixes_on_every_host() {
    for (path, valid) in [
        ("C:dep", false),
        ("d:dep", false),
        ("C:/dep", false),
        ("d:/dep", false),
        ("C:", false),
        ("../dep", true),
        ("dep", true),
        (".", true),
    ] {
        let text = format!(
            "version = 1\n[[package]]\nname = \"dep\"\nversion = \"1.0.0\"\nsource = \"path+{path}\"\ndependencies = []\nfeatures = {{ normal = [], test = [], build = [] }}\n"
        );
        let result = LockGraph::from_toml(&text);
        if valid {
            let lock = result.expect("允许锁文件相对路径");
            assert_eq!(
                lock.packages[0].id.source(),
                &PackageSource::Path { path: path.into() },
            );
            assert!(lock.to_toml().is_ok());
        } else {
            assert!(
                result
                    .expect_err("拒绝锁文件盘符前缀")
                    .to_string()
                    .contains("锁文件 path source 不是规范相对路径"),
                "{path}",
            );
        }
    }
}

#[test]
fn git_source_selects_locked_commit_and_skips_yanked_candidate() {
    let root = TempDir::new().expect("tempdir");
    let app = package(
        &root,
        "app",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nparser = { package = \"acme/parser\", git = \"https://example.com/acme/parser.git\", rev = \"abc\" }\n",
        &[("src/main.gg", "fn main() {}\n")],
    );
    let project = Project::discover(&app).expect("project discovers");
    let source = |commit: &str, tree: &str| PackageSource::Git {
        url: "https://example.com/acme/parser.git".to_owned(),
        commit: commit.to_owned(),
        tree: tree.to_owned(),
    };
    let yanked = PackageMetadata::new(PackageId::new(
        "acme/parser",
        Version::new(2, 0, 0),
        source("abc", "old"),
    ))
    .with_yanked(true);
    let selected = PackageMetadata::new(PackageId::new(
        "acme/parser",
        Version::new(1, 4, 0),
        source("abc", "tree"),
    ));
    let graph = project
        .resolve_dependencies(ResolveOptions {
            git_packages: vec![yanked, selected],
            ..ResolveOptions::default()
        })
        .expect("git dependency resolves");
    let parser = graph
        .packages
        .iter()
        .find(|package| package.id.name() == "acme/parser")
        .expect("parser package");
    assert_eq!(parser.id.version().to_string(), "1.4.0");
    assert!(
        matches!(parser.id.source(), PackageSource::Git { commit, tree, .. } if commit == "abc" && tree == "tree")
    );
    assert!(
        graph
            .to_toml()
            .expect("lock encodes")
            .contains("commit=abc&tree=tree")
    );
}
