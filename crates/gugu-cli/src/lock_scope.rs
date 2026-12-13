//! 保留有效的工作区锁，同时只把所选根的解析结果交给当前命令。
use std::{collections::BTreeMap, path::Path};

use gugu_compiler::{LockGraph, Package, Project, ResolveOptions};

use crate::{GlobalArgs, enabled_features};

pub(super) fn read_existing(path: &Path, locked: bool) -> Result<Option<LockGraph>, String> {
    if path
        .try_exists()
        .map_err(|error| format!("读取 `{}` 失败：{error}", path.display()))?
    {
        return LockGraph::read(path)
            .map(Some)
            .map_err(|error| error.to_string());
    }
    if locked {
        return Err(format!("--locked 要求锁文件存在：`{}`", path.display()));
    }
    Ok(None)
}

#[derive(Debug)]
pub(super) struct Resolution {
    pub(super) graph: LockGraph,
    keep_workspace_lock: bool,
}

impl Resolution {
    pub(super) fn persist(&self, path: &Path, options: &GlobalArgs) -> Result<(), String> {
        if !options.locked && !self.keep_workspace_lock {
            self.graph.write(path).map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

pub(super) fn resolve(
    project: &Project,
    selected: &[&Package],
    options: &GlobalArgs,
    request: ResolveOptions,
    existing: Option<&LockGraph>,
    refresh: bool,
) -> Result<Resolution, String> {
    let may_reuse = !refresh && existing.is_some() && selected.len() < project.packages().len();
    let full_request = may_reuse.then(|| request.clone());
    let graph = resolve_roots(project, selected.iter().copied(), options, request)?;
    let mut keep_workspace_lock = false;
    if let Some(locked) = existing {
        let actual = locked.to_toml().map_err(|error| error.to_string())?;
        let expected = graph.to_toml().map_err(|error| error.to_string())?;
        if actual != expected {
            keep_workspace_lock = full_request.is_some_and(|request| {
                // 只验证全图与当前清单仍一致的锁，不能把任意旧锁当作可用超集。
                covers(locked, &graph)
                    && resolve_roots(project, project.packages(), options, request)
                        .and_then(|full| full.to_toml().map_err(|error| error.to_string()))
                        .is_ok_and(|full| full == actual)
            });
            if options.locked && !keep_workspace_lock {
                return Err("--locked 要求 gugu.lock 与当前清单、目标和 feature 一致".to_owned());
            }
        }
    }
    Ok(Resolution {
        graph,
        keep_workspace_lock,
    })
}

pub(super) fn resolve_roots<'a>(
    project: &Project,
    roots: impl IntoIterator<Item = &'a Package>,
    options: &GlobalArgs,
    mut request: ResolveOptions,
) -> Result<LockGraph, String> {
    for package in roots {
        let name = package.package_name();
        let enabled = enabled_features(options, package);
        let use_default = enabled.iter().any(|feature| feature == "default");
        request.root_features.insert(
            name.clone(),
            enabled
                .into_iter()
                .filter(|feature| feature != "default")
                .collect(),
        );
        request
            .root_default_features
            .insert(name.clone(), use_default);
        request.roots.push(name);
    }
    project
        .resolve_dependencies(request)
        .map_err(|error| match &error {
            gugu_compiler::ProjectError::MissingRegistryPackage { package, .. }
                if options.offline =>
            {
                missing_locked_registry_package(package)
            }
            _ => error.to_string(),
        })
}

pub(super) fn missing_locked_registry_package(package: &str) -> String {
    gugu_registry::offline_missing(format!("--offline 且 package `{package}` 不在锁文件中"))
        .to_string()
}

fn covers(locked: &LockGraph, selected: &LockGraph) -> bool {
    let packages: BTreeMap<_, _> = locked.packages.iter().map(|pkg| (&pkg.id, pkg)).collect();
    selected.packages.iter().all(|pkg| {
        let Some(full) = packages.get(&pkg.id) else {
            return false;
        };
        full.checksum == pkg.checksum
            && pkg
                .dependencies
                .iter()
                .all(|dep| full.dependencies.contains(dep))
            && pkg.features.iter().all(|(domain, features)| {
                features.iter().all(|feature| {
                    full.features
                        .get(domain)
                        .is_some_and(|all| all.contains(feature))
                })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gugu_compiler::DependencyDomain;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, Project, LockGraph) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("gugu.toml"),
            "[workspace]\nmembers = [\"app\", \"core\", \"extra\"]\n",
        )
        .unwrap();
        for name in ["app", "core", "extra"] {
            let path = root.join(name);
            fs::create_dir_all(path.join("src")).unwrap();
            fs::write(path.join("src/lib.gg"), "").unwrap();
            let mut spec = format!("[package]\nname = \"{name}\"\n");
            if name == "app" {
                spec.push_str("[dependencies]\ncore = { path = \"../core\" }\n");
            }
            fs::write(path.join("gugu.toml"), spec).unwrap();
        }
        let project = Project::discover(root).unwrap();
        let all = project
            .resolve_dependencies(ResolveOptions::default())
            .unwrap();
        let lock = LockGraph::from_toml(&all.to_toml().unwrap()).unwrap();
        (dir, project, lock)
    }

    #[test]
    fn readonly_refresh_requires_a_current_lock_and_preserves_its_original_text() {
        let (_dir, project, lock) = fixture();
        let path = project.lock_path();
        let options = GlobalArgs {
            locked: true,
            ..GlobalArgs::default()
        };
        assert!(read_existing(&path, true).unwrap_err().contains("--locked"));
        assert!(read_existing(&path, false).unwrap().is_none());
        let source = format!("# 手工注释\n{}", lock.to_toml().unwrap());
        fs::write(&path, &source).unwrap();
        let existing = read_existing(&path, true).unwrap();
        let refresh = |roots: &[&Package]| {
            resolve(
                &project,
                roots,
                &options,
                ResolveOptions::default(),
                existing.as_ref(),
                true,
            )
        };
        let full = project.select_packages(None, true).unwrap();
        refresh(&full).unwrap().persist(&path, &options).unwrap();
        let app = project.select_packages(Some("app"), false).unwrap();
        assert!(refresh(&app).unwrap_err().contains("--locked"));
        assert_eq!(fs::read_to_string(path).unwrap(), source);
    }

    #[test]
    fn complete_workspace_lock_serves_member_without_enabling_extra_roots() {
        let (_dir, project, lock) = fixture();
        let selected = project.select_packages(Some("app"), false).unwrap();
        for locked in [true, false] {
            let options = GlobalArgs {
                locked,
                ..GlobalArgs::default()
            };
            let result = resolve(
                &project,
                &selected,
                &options,
                ResolveOptions::default(),
                Some(&lock),
                false,
            )
            .unwrap();
            assert!(result.keep_workspace_lock);
            let packages = &result.graph.packages;
            assert_eq!(
                packages.iter().map(|p| p.id.name()).collect::<Vec<_>>(),
                ["app", "core"]
            );
            let core = &packages[1];
            assert!(
                core.features
                    .get(&DependencyDomain::Build)
                    .is_none_or(Vec::is_empty)
            );
        }
        let update = resolve(
            &project,
            &selected,
            &GlobalArgs::default(),
            ResolveOptions::default(),
            Some(&lock),
            true,
        )
        .unwrap();
        assert!(!update.keep_workspace_lock);
    }

    #[test]
    fn stale_workspace_or_changed_selection_is_not_accepted_as_a_superset() {
        let (_dir, project, lock) = fixture();
        let selected = project.select_packages(Some("app"), false).unwrap();
        let locked = GlobalArgs {
            locked: true,
            ..GlobalArgs::default()
        };
        let check = |candidate, options| {
            resolve(
                &project,
                &selected,
                options,
                ResolveOptions::default(),
                Some(candidate),
                false,
            )
        };
        let mut stale = lock.clone();
        let extra = stale
            .packages
            .iter_mut()
            .find(|p| p.id.name() == "extra")
            .unwrap();
        extra
            .features
            .entry(DependencyDomain::Build)
            .or_default()
            .push("obsolete".to_owned());
        assert!(check(&stale, &locked).is_err());
        let changed = GlobalArgs {
            no_default_features: true,
            ..locked.clone()
        };
        assert!(check(&lock, &changed).is_err());
        let mut missing = lock.clone();
        missing
            .packages
            .iter_mut()
            .find(|p| p.id.name() == "app")
            .unwrap()
            .dependencies
            .clear();
        assert!(!covers(&missing, &lock));
        assert!(check(&missing, &locked).is_err());
    }
}
