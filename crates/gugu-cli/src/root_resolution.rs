//! 按根包的精确身份读取锁图，在选择 target 和构造编译请求时使用同一域。
use std::{cell::OnceCell, collections::BTreeSet, path::Path};

use gugu_compiler::{
    DependencyDomain, LockGraph, LockedPackage, Package, PackageSource, ProjectError, Target,
    TargetKind, TargetSelection,
};

use crate::{GlobalArgs, RunDomain, enabled_features};

pub(crate) struct RootResolution<'a> {
    package: &'a Package,
    locked: Option<&'a LockedPackage>,
    run: RunDomain,
    options: &'a GlobalArgs,
    requested: OnceCell<Vec<String>>,
}

impl<'a> RootResolution<'a> {
    pub(crate) fn new(
        lock: &'a LockGraph,
        root: &Path,
        package: &'a Package,
        options: &'a GlobalArgs,
        run: RunDomain,
    ) -> Self {
        let relative = package
            .root()
            .strip_prefix(root)
            .expect("workspace package 必须位于项目根内");
        let locked = lock.packages.iter().find(|record| {
            package.has_package_name(record.id.name())
                && record.id.version().to_string() == package.version()
                && matches!(
                    record.id.source(),
                    PackageSource::Path { path }
                        if (path == "." && relative.as_os_str().is_empty())
                            || Path::new(path) == relative
                )
        });
        Self {
            package,
            locked,
            run,
            options,
            requested: OnceCell::new(),
        }
    }

    fn domain(&self, kind: TargetKind) -> DependencyDomain {
        if kind == TargetKind::Build {
            DependencyDomain::Build
        } else if matches!(
            kind,
            TargetKind::Test | TargetKind::Bench | TargetKind::Example
        ) || matches!(self.run, RunDomain::Test | RunDomain::Bench)
        {
            DependencyDomain::Test
        } else {
            DependencyDomain::Normal
        }
    }

    pub(crate) fn features(&self, kind: TargetKind) -> &[String] {
        self.locked
            .and_then(|record| record.features.get(&self.domain(kind)))
            .map_or_else(
                || {
                    // 预选或缺失该域时才准备命令行回退；已解析的空集合不是缺失。
                    self.requested
                        .get_or_init(|| enabled_features(self.options, self.package))
                        .as_slice()
                },
                Vec::as_slice,
            )
    }

    pub(crate) fn targets(
        &self,
        selection: &TargetSelection,
    ) -> Result<Vec<&'a Target>, ProjectError> {
        let normal = self.features(TargetKind::Lib);
        let test = self.features(TargetKind::Test);
        let active = match selection {
            TargetSelection::All | TargetSelection::Test(None) | TargetSelection::Bench(None)
                if normal != test =>
            {
                // 混合选择先取候选，再按各自的域过滤，不能用测试依赖打开普通 bin。
                let union = normal.iter().chain(test).cloned().collect::<Vec<_>>();
                let mut targets = self.package.select_targets_in(selection, &union)?;
                targets.retain(|target| target.features_enabled(self.features(target.kind())));
                return Ok(targets);
            }
            TargetSelection::Test(_) | TargetSelection::Bench(_) | TargetSelection::Example(_) => {
                test
            }
            _ => normal,
        };
        self.package.select_targets_in(selection, active)
    }

    pub(crate) fn dependencies(&self, kind: TargetKind) -> (String, BTreeSet<String>) {
        let locked = self
            .locked
            .expect("已解析锁图必须包含当前 package 的精确 source identity");
        let domain = self.domain(kind);
        let aliases = locked
            .dependencies
            .iter()
            .filter(|dep| {
                dep.domain == domain
                    || (domain == DependencyDomain::Test && dep.domain == DependencyDomain::Normal)
            })
            .map(|dep| dep.alias.clone())
            .collect();
        (locked.id.to_string(), aliases)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock_scope;
    use gugu_compiler::{PackageId, Project, ResolveOptions, Version};
    use std::fs;

    #[test]
    fn locked_features_require_the_full_root_package_identity() {
        let workspace = Path::new("workspace");
        let version = "1.2.3-rc.1+ci";
        let record = |name: &str, version: &str, path: &str, feature: &str| LockedPackage {
            id: PackageId::new(
                name,
                Version::parse(version).unwrap(),
                PackageSource::Path {
                    path: path.to_owned(),
                },
            ),
            checksum: None,
            dependencies: Vec::new(),
            features: [(DependencyDomain::Normal, vec![feature.to_owned()])].into(),
        };
        for source in [".", "apps/app"] {
            let root = if source == "." {
                workspace.to_path_buf()
            } else {
                workspace.join(source)
            };
            let package = Package::new(
                root.clone(),
                root.join("gugu.toml"),
                Some("acme".to_owned()),
                "app".to_owned(),
                version.to_owned(),
                vec!["default".to_owned(), "picked".to_owned()],
                Vec::new(),
            );
            let mut lock = LockGraph {
                version: 1,
                packages: vec![
                    record("app", version, source, "wrong-short-name"),
                    record("acme-tools/app", version, source, "wrong-owner"),
                    record("acme/app", "1.2.3-rc.1+other", source, "wrong-version"),
                    record("acme/app", version, "tools/app", "wrong-path"),
                    record("acme/app", version, source, "picked"),
                ],
            };
            let options = GlobalArgs::default();
            let view =
                RootResolution::new(&lock, workspace, &package, &options, RunDomain::Default);
            assert_eq!(view.features(TargetKind::Lib), ["picked"]);
            assert!(lock.packages.pop().is_some());
            let view =
                RootResolution::new(&lock, workspace, &package, &options, RunDomain::Default);
            assert_eq!(view.features(TargetKind::Lib), ["default"]);
        }
    }

    #[test]
    fn requested_features_are_materialized_once_only_for_missing_domains() {
        let root = Path::new("workspace");
        let package = Package::new(
            root.to_path_buf(),
            root.join("gugu.toml"),
            None,
            "app".to_owned(),
            "1.0.0".to_owned(),
            ["alpha", "suite", "zeta"].map(str::to_owned).into(),
            Vec::new(),
        );
        let lock = LockGraph {
            version: 1,
            packages: vec![LockedPackage {
                id: PackageId::new(
                    "app",
                    Version::new(1, 0, 0),
                    PackageSource::Path {
                        path: ".".to_owned(),
                    },
                ),
                checksum: None,
                dependencies: Vec::new(),
                features: [
                    (DependencyDomain::Normal, vec![]),
                    (DependencyDomain::Test, vec!["suite".to_owned()]),
                ]
                .into(),
            }],
        };
        let options = GlobalArgs {
            no_default_features: true,
            features: Some(" zeta, alpha, , zeta ".to_owned()),
            ..GlobalArgs::default()
        };
        let view = RootResolution::new(&lock, root, &package, &options, RunDomain::Default);
        assert!(view.requested.get().is_none());
        assert!(view.features(TargetKind::Lib).is_empty());
        assert_eq!(view.features(TargetKind::Test), ["suite"]);
        assert!(view.requested.get().is_none());
        let build = view.features(TargetKind::Build);
        assert_eq!(build, ["alpha", "zeta"]);
        assert!(std::ptr::eq(build, view.features(TargetKind::Build)));
        assert!(view.requested.get().is_some());
        assert!(view.features(TargetKind::Lib).is_empty());
        assert_eq!(view.features(TargetKind::Example), ["suite"]);
    }

    #[test]
    fn indirect_root_features_match_lock_for_named_and_default_targets() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("demo.gg"), "fn main() {}\n").unwrap();
        fs::write(
            dir.path().join("gugu.toml"),
            r#"
[package]
name = "app"
[features]
default = ["bundle"]
bundle = ["cli"]
cli = []
[[bin]]
name = "demo"
path = "demo.gg"
required-features = ["cli"]
"#,
        )
        .unwrap();
        let project = Project::discover(dir.path()).unwrap();
        let package = project.current_package().unwrap();
        for (disable, feature, allowed) in [
            (false, None, true),
            (true, None, false),
            (true, Some("bundle"), true),
            (true, Some("default"), true),
        ] {
            let options = GlobalArgs {
                no_default_features: disable,
                features: feature.map(str::to_owned),
                ..GlobalArgs::default()
            };
            let graph =
                lock_scope::resolve_roots(&project, [package], &options, ResolveOptions::default())
                    .unwrap();
            let root = RootResolution::new(
                &graph,
                project.workspace().root(),
                package,
                &options,
                RunDomain::Default,
            );
            assert_eq!(
                root.targets(&TargetSelection::Bin(Some("demo".to_owned())))
                    .is_ok(),
                allowed
            );
            assert_eq!(
                !root
                    .targets(&TargetSelection::DefaultBuild)
                    .unwrap()
                    .is_empty(),
                allowed
            );
            for kind in [TargetKind::Bin, TargetKind::Test, TargetKind::Build] {
                assert_eq!(root.features(kind).iter().any(|f| f == "cli"), allowed);
            }
        }
    }

    #[test]
    fn mixed_targets_cannot_import_test_or_build_features_into_normal_code() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("gugu.toml"),
            "[workspace]\nmembers = [\"app\", \"core\"]\n",
        )
        .unwrap();
        for member in ["app", "core"] {
            fs::create_dir_all(root.join(member).join("src")).unwrap();
            fs::write(root.join(member).join("src/lib.gg"), "").unwrap();
        }
        fs::write(
            root.join("app/gugu.toml"),
            r#"
[package]
name = "app"
[test-dependencies]
checks = { package = "core", path = "../core", features = ["testing"] }
[build.dependencies]
tools = { package = "core", path = "../core", features = ["host"] }
"#,
        )
        .unwrap();
        fs::write(
            root.join("core/gugu.toml"),
            r#"
[package]
name = "core"
[features]
testing = []
host = []
[[bin]]
name = "tool"
path = "tool.gg"
required-features = ["testing"]
[[test]]
name = "suite"
path = "suite.gg"
required-features = ["testing"]
"#,
        )
        .unwrap();
        for file in ["tool.gg", "suite.gg"] {
            fs::write(root.join("core").join(file), "").unwrap();
        }
        let project = Project::discover(root.join("core")).unwrap();
        let package = project.current_package().unwrap();
        let graph = project
            .resolve_dependencies(ResolveOptions::default())
            .unwrap();
        let options = GlobalArgs::default();
        let view = RootResolution::new(
            &graph,
            project.workspace().root(),
            package,
            &options,
            RunDomain::Default,
        );
        assert_eq!(view.features(TargetKind::Lib), ["default"]);
        assert_eq!(view.features(TargetKind::Test), ["default", "testing"]);
        assert_eq!(view.features(TargetKind::Build), ["default", "host"]);
        assert_eq!(
            view.targets(&TargetSelection::Bin(Some("tool".into())))
                .unwrap_err(),
            ProjectError::TargetRequiresFeatures {
                package: "core".to_owned(),
                kind: TargetKind::Bin,
                name: "tool".to_owned(),
                missing: vec!["testing".to_owned()],
            }
        );
        let all = view.targets(&TargetSelection::All).unwrap();
        assert!(all.iter().any(|target| target.name() == "suite"));
        assert!(!all.iter().any(|target| target.name() == "tool"));
    }
}
