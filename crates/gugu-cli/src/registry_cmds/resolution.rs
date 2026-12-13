//! 普通解析和精确更新必须使用相同的 registry 身份与候选合并规则。
use std::collections::BTreeMap;

use gugu_compiler::{
    LockGraph, PackageMetadata, PackageSource, Project, ResolveOptions, TargetName,
};

use super::RegistryFetch;
use crate::{GlobalArgs, lock_scope};

impl RegistryFetch {
    pub(crate) fn resolution_request(
        &mut self,
        target: TargetName,
        aliases: BTreeMap<String, String>,
        mut registry_packages: Vec<PackageMetadata>,
        git_packages: Vec<PackageMetadata>,
    ) -> ResolveOptions {
        // 刷新只替换同一 registry 和包名的锁候选，不能误删其他源上的同名记录。
        registry_packages.retain(|metadata| {
            !matches!(
                metadata.id.source(),
                PackageSource::Registry { registry }
                    if self.refreshed.contains(&(registry.clone(), metadata.id.name().to_owned()))
            )
        });
        registry_packages.append(&mut self.candidates);
        ResolveOptions {
            target: target.to_string(),
            host: TargetName::host().unwrap_or(target).to_string(),
            registry_aliases: aliases,
            registry_packages,
            git_packages,
            default_registry: self.default_identity.clone(),
            ..ResolveOptions::default()
        }
    }
}

pub(super) fn precise_graph(
    project: &Project,
    options: &GlobalArgs,
    package_name: &str,
    version: &str,
    mut request: ResolveOptions,
    existing: Option<&LockGraph>,
) -> Result<lock_scope::Resolution, String> {
    if options.offline
        && !request
            .registry_packages
            .iter()
            .any(|metadata| metadata.id.name() == package_name)
    {
        return Err(lock_scope::missing_locked_registry_package(package_name));
    }
    request.registry_packages.retain(|metadata| {
        metadata.id.name() != package_name || metadata.id.version().to_string() == version
    });
    if !request
        .registry_packages
        .iter()
        .any(|metadata| metadata.id.name() == package_name)
    {
        return Err(format!("registry 中没有 `{package_name}@{version}` 候选"));
    }
    // -p 在此指定依赖，工作区成员仍全部作为根，feature 选择与普通解析保持一致。
    let roots = project.packages().iter().collect::<Vec<_>>();
    let resolution = lock_scope::resolve(project, &roots, options, request, existing, true)?;
    let selected = resolution.graph.packages.iter().find(|package| {
        package.id.name() == package_name
            && matches!(package.id.source(), PackageSource::Registry { .. })
    });
    match selected {
        Some(package) if package.id.version().to_string() == version => Ok(resolution),
        Some(package) => Err(format!(
            "解析结果 `{package_name}@{}` 与 --precise {version} 不一致",
            package.id.version()
        )),
        None => Err(format!("registry package `{package_name}` 不在解析图中")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gugu_compiler::{DependencyDomain, PackageId, Version};
    use std::fs;

    const TEAM: &str = "https://test.example.invalid/team/";
    const OTHER: &str = "https://test.example.invalid/other/";

    fn candidate(registry: &str, minor: u64) -> PackageMetadata {
        PackageMetadata::new(PackageId::new(
            "acme/core",
            Version::new(1, minor, 0),
            PackageSource::Registry {
                registry: registry.to_owned(),
            },
        ))
        .with_checksum("a".repeat(64))
    }

    fn request() -> ResolveOptions {
        let mut fetch = RegistryFetch {
            candidates: vec![candidate(TEAM, 8), candidate(TEAM, 9)],
            default_identity: OTHER.to_owned(),
            yanked: Default::default(),
            refreshed: [(TEAM.to_owned(), "acme/core".to_owned())].into(),
        };
        fetch.resolution_request(
            TargetName::parse("x86_64-linux").unwrap(),
            [("team".to_owned(), TEAM.to_owned())].into(),
            vec![candidate(TEAM, 7), candidate(OTHER, 6)],
            Vec::new(),
        )
    }

    fn project(spec: &str) -> (tempfile::TempDir, Project) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.gg"), "").unwrap();
        fs::write(dir.path().join("gugu.toml"), spec).unwrap();
        let project = Project::discover(dir.path()).unwrap();
        (dir, project)
    }

    #[test]
    fn precise_updates_share_registry_identity_and_root_feature_selection() {
        let (_dir, project) = project(
            r#"
[package]
name = "app"
[features]
simd = []
[dependencies]
core = { package = "acme/core", registry = "team", version = "1.2", default-features = false }
"#,
        );
        let options = GlobalArgs {
            features: Some("simd".into()),
            no_default_features: true,
            ..GlobalArgs::default()
        };
        let request = request();
        assert_eq!(request.registry_packages.len(), 3);
        assert!(request.registry_packages.contains(&candidate(OTHER, 6)));
        assert!(!request.registry_packages.contains(&candidate(TEAM, 7)));
        let graph = precise_graph(
            &project,
            &options,
            "acme/core",
            "1.8.0",
            request.clone(),
            None,
        )
        .unwrap()
        .graph;
        let root = graph
            .packages
            .iter()
            .find(|pkg| pkg.id.name() == "app")
            .unwrap();
        assert_eq!(root.features[&DependencyDomain::Normal], ["simd"]);
        assert_eq!(root.dependencies[0].package, candidate(TEAM, 8).id);
        assert!(precise_graph(&project, &options, "acme/core", "1.6.0", request, None).is_err());
    }

    #[test]
    fn readonly_precise_update_rejects_different_versions_before_persisting() {
        let (_dir, project) = project(
            "[package]\nname = \"app\"\n[dependencies]\ncore = { package = \"acme/core\", registry = \"team\", version = \"1\" }\n",
        );
        let initial = precise_graph(
            &project,
            &GlobalArgs::default(),
            "acme/core",
            "1.8.0",
            request(),
            None,
        )
        .unwrap();
        let path = project.lock_path();
        let source = format!("# 保留\n{}", initial.graph.to_toml().unwrap());
        fs::write(&path, &source).unwrap();
        let options = GlobalArgs {
            locked: true,
            ..GlobalArgs::default()
        };
        let existing = lock_scope::read_existing(&path, true).unwrap();
        let update = |version| {
            precise_graph(
                &project,
                &options,
                "acme/core",
                version,
                request(),
                existing.as_ref(),
            )
        };
        update("1.8.0").unwrap().persist(&path, &options).unwrap();
        assert!(update("1.9.0").unwrap_err().contains("--locked"));
        assert_eq!(fs::read_to_string(path).unwrap(), source);
    }

    #[test]
    fn offline_coverage_follows_active_edges_and_distinguishes_version_conflicts() {
        let (_dir, project) = project(
            r#"
[package]
name = "app"
[features]
extras = ["dep:core"]
[dependencies]
core = { package = "acme/core", registry = "team", version = "2", optional = true }
"#,
        );
        let mut options = GlobalArgs {
            offline: true,
            ..GlobalArgs::default()
        };
        let resolve = |options: &GlobalArgs, request| {
            lock_scope::resolve_roots(&project, project.packages(), options, request)
        };
        let mut missing = request();
        // 别的 registry 有同名包也不等于当前源已有候选。
        missing.registry_packages = vec![candidate(OTHER, 6)];
        assert_eq!(
            resolve(&options, missing.clone()).unwrap().packages.len(),
            1
        );
        options.features = Some("extras".into());
        let error = resolve(&options, missing).unwrap_err();
        assert!(
            error.contains("offline-missing") && error.contains("acme/core"),
            "{error}"
        );
        let conflict = resolve(&options, request()).unwrap_err();
        assert!(
            conflict.contains("没有满足") && !conflict.contains("offline-missing"),
            "{conflict}"
        );
    }

    #[test]
    fn path_package_cannot_satisfy_a_precise_registry_request() {
        let (_dir, project) =
            project("[package]\nname = \"core\"\nowner = \"acme\"\nversion = \"1.8.0\"\n");
        let error = precise_graph(
            &project,
            &GlobalArgs::default(),
            "acme/core",
            "1.8.0",
            request(),
            None,
        )
        .unwrap_err();
        assert!(
            error.contains("registry") && error.contains("不在解析图中"),
            "{error}"
        );
    }
}
