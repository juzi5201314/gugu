#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Gugu 项目模型：manifest、workspace、依赖解析、包缓存与编译 action 身份。
//!
//! 只依赖 `gugu-base`，不依赖任何编译阶段；driver 用它发现项目并计算 action key。

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

mod cache;
mod dependencies;
mod error;
mod manifest;
mod model;
mod targets;
mod workspace;

#[cfg(test)]
mod support;

pub use cache::candidates_from_lock;
pub use cache::{
    ActionInputs, ActionKey, ActionMeta, ActionStore, CacheError, CachePolicy, DependencyCache,
    DependencyInput, GcReport, LibraryConfiguration, PackageFiles, TargetArtifact, TargetView,
    VerifyReport, default_cache_root, materialize_vendor, prepare_dependency_inputs,
};
pub use dependencies::{
    DependencyDomain, DependencySource, DependencySpec, LockGraph, LockedDependency, LockedPackage,
    PackageId, PackageMetadata, PackageSource, ResolveOptions, TargetCondition, Version,
    VersionReq,
};
pub use error::ProjectError;
pub use model::{Package, Target, TargetKind, TargetSelection, Workspace};

/// 从当前路径发现的完整项目模型。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Project {
    workspace: Workspace,
    packages: Vec<Package>,
    current_package: Option<PathBuf>,
    started_at_root: bool,
}

impl Project {
    /// 从目录或源码文件向父目录查找最近的 `gugu.toml` 并建立项目模型。
    pub fn discover(start: impl AsRef<Path>) -> Result<Self, ProjectError> {
        let mut start = fs::canonicalize(start.as_ref()).map_err(|error| ProjectError::Io {
            path: start.as_ref().to_path_buf(),
            message: error.to_string(),
        })?;
        let metadata = fs::metadata(&start).map_err(|error| ProjectError::Io {
            path: start.clone(),
            message: error.to_string(),
        })?;
        if metadata.is_file() && !start.pop() {
            return Err(ProjectError::ManifestNotFound { start });
        }
        let manifest_path = manifest::find_manifest(&start)?;
        let local = manifest::read_manifest(&manifest_path)?;
        let parent = manifest::find_workspace_parent(&manifest_path, &local)?;
        let (workspace_manifest, workspace_raw) = match &parent {
            Some((path, raw)) => (path.clone(), raw),
            None => (manifest_path.clone(), &local),
        };
        Self::from_manifests(
            &start,
            manifest_path,
            &local,
            workspace_manifest,
            workspace_raw,
        )
    }

    fn from_manifests(
        start: &Path,
        manifest_path: PathBuf,
        local: &manifest::RawManifest,
        workspace_manifest: PathBuf,
        workspace_raw: &manifest::RawManifest,
    ) -> Result<Self, ProjectError> {
        let workspace_root = workspace_manifest
            .parent()
            .expect("manifest always has a parent")
            .to_path_buf();
        let started_at_root = start == workspace_root;
        let mut directories = workspace::WorkspaceDirectories::new(&workspace_root);
        let mut manifest_paths = workspace_raw
            .workspace
            .as_ref()
            .map(|raw| workspace::discover_workspace_members(&mut directories, raw))
            .transpose()?
            .unwrap_or_default();

        // workspace 根清单同时是 package 时，无论从根还是成员目录启动，
        // 都把它作为 workspace 的保留 package 纳入模型（根 package 本身也是成员）。
        if workspace_raw.package.is_some() {
            manifest_paths.insert(workspace_manifest.clone());
        }
        if manifest_path != workspace_manifest
            && local.package.is_some()
            && !manifest_paths.contains(&manifest_path)
        {
            return Err(ProjectError::WorkspaceMember {
                path: manifest_path,
                workspace: workspace_root,
            });
        }
        if workspace_raw.workspace.is_none() && local.package.is_none() {
            return Err(ProjectError::InvalidManifest {
                path: workspace_manifest,
                message: "清单必须包含 [package] 或 [workspace]".to_owned(),
            });
        }

        let workspace_dependencies = workspace_raw
            .workspace
            .as_ref()
            .and_then(|ws| ws.dependencies.as_ref());
        let mut packages = manifest_paths
            .into_iter()
            .map(|path| {
                let raw = if path == manifest_path {
                    local
                } else if path == workspace_manifest {
                    workspace_raw
                } else {
                    return manifest::build_workspace_member(
                        &path,
                        &workspace_manifest,
                        workspace_raw,
                        workspace_dependencies,
                    );
                };
                manifest::build_loaded_package(
                    &path,
                    raw,
                    workspace_dependencies,
                    Some(workspace_raw),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let sort_key =
            |package: &Package| workspace::relative_path(&workspace_root, package.root());
        match packages.as_mut_slice() {
            [] | [_] => {}
            [left, right] => {
                // 一次比较不需要为排序键分配单独的存储。
                if sort_key(left) > sort_key(right) {
                    std::mem::swap(left, right);
                }
            }
            // 比较完整相对路径；每个包只构造一次键。
            many => many.sort_by_cached_key(sort_key),
        }
        let default_members =
            workspace::resolve_default_members(&mut directories, workspace_raw, &packages)?;
        let current_package = packages
            .iter()
            .find(|package| package.manifest() == manifest_path)
            .map(|package| package.root().to_path_buf());
        if manifest_path != workspace_manifest && current_package.is_none() {
            return Err(ProjectError::WorkspaceMember {
                path: manifest_path,
                workspace: workspace_root,
            });
        }
        Ok(Self {
            workspace: Workspace::new(workspace_root, default_members),
            packages,
            current_package,
            started_at_root,
        })
    }

    /// 返回 workspace 信息。
    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    /// 返回按 workspace 相对路径排序的 package。
    pub fn packages(&self) -> &[Package] {
        &self.packages
    }

    /// 全部 workspace package 的依赖声明（含 workspace.dependencies 合并），
    /// 用于 registry 候选收集；与 `resolve_dependencies` 使用同一份清单解析。
    pub fn dependency_specs(&self) -> Result<Vec<DependencySpec>, ProjectError> {
        let metadata = dependencies::dependency_metadata(self.workspace.root(), &self.packages)?;
        Ok(metadata
            .into_iter()
            .flat_map(|package| package.dependencies)
            .collect())
    }

    /// 按 target、host、feature 和 source index 解析 workspace 依赖。
    pub fn resolve_dependencies(&self, options: ResolveOptions) -> Result<LockGraph, ProjectError> {
        dependencies::resolve_project(self.workspace.root(), &self.packages, options)
    }

    /// 返回 workspace 根锁文件路径。
    pub fn lock_path(&self) -> PathBuf {
        self.workspace.root().join("gugu.lock")
    }
    /// 返回从起始目录找到的当前 package（虚拟 workspace 根没有当前 package）。
    pub fn current_package(&self) -> Option<&Package> {
        self.current_package
            .as_ref()
            .and_then(|root| self.packages.iter().find(|package| package.root() == root))
    }

    /// 按 package 选择规则返回要构建的 package。
    pub fn select_packages(
        &self,
        requested: Option<&str>,
        whole_workspace: bool,
    ) -> Result<Vec<&Package>, ProjectError> {
        if let Some(requested) = requested {
            let mut matches = self.packages.iter().filter(|package| {
                package.name() == requested || package.has_package_name(requested)
            });
            let package = matches
                .next()
                .ok_or_else(|| ProjectError::PackageSelection {
                    requested: requested.to_owned(),
                })?;
            if matches.next().is_some() {
                return Err(ProjectError::AmbiguousPackage {
                    requested: requested.to_owned(),
                });
            }
            return Ok(vec![package]);
        }
        if whole_workspace {
            return Ok(self.packages.iter().collect());
        }
        // 成员目录启动：只构建当前 package，不使用 default-members。
        if !self.started_at_root {
            if let Some(current) = self.current_package() {
                return Ok(vec![current]);
            }
            return Ok(self.packages.iter().collect());
        }
        // workspace 根启动：依次使用 default-members、根 package 或全部成员。
        if !self.workspace.default_members().is_empty() {
            // 发现时已按 packages 的顺序验证、去重；不要为每个默认成员从头查找。
            let mut packages = self.packages.iter();
            return Ok(self
                .workspace
                .default_members()
                .iter()
                .map(|root| {
                    packages
                        .find(|package| package.root() == root)
                        .expect("默认成员是有序的工作区子集")
                })
                .collect());
        }
        if let Some(root_package) = self
            .packages
            .iter()
            .find(|package| package.root() == self.workspace.root())
        {
            return Ok(vec![root_package]);
        }
        Ok(self.packages.iter().collect())
    }

    /// 按 package 与 target 选择器返回可编译 target。
    pub fn select_targets(
        &self,
        requested_package: Option<&str>,
        whole_workspace: bool,
        selection: &TargetSelection,
    ) -> Result<Vec<(&Package, &Target)>, ProjectError> {
        self.select_targets_in(requested_package, whole_workspace, selection, &[])
    }

    /// 按 package、target 选择器与启用的 feature 返回可编译 target。
    pub fn select_targets_in(
        &self,
        requested_package: Option<&str>,
        whole_workspace: bool,
        selection: &TargetSelection,
        enabled_features: &[String],
    ) -> Result<Vec<(&Package, &Target)>, ProjectError> {
        let mut selected = Vec::new();
        for package in self.select_packages(requested_package, whole_workspace)? {
            selected.extend(
                package
                    .select_targets_in(selection, enabled_features)?
                    .into_iter()
                    .map(|target| (package, target)),
            );
        }
        Ok(selected)
    }
}

pub(crate) fn sorted_entries(
    directory: &Path,
    manifest: &Path,
) -> Result<impl Iterator<Item = (OsString, fs::DirEntry)>, ProjectError> {
    let mut entries = fs::read_dir(directory)
        .map_err(|error| ProjectError::Io {
            path: directory.to_path_buf(),
            message: error.to_string(),
        })?
        .map(|entry| entry.map(Some))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| ProjectError::Io {
            path: manifest.to_path_buf(),
            message: error.to_string(),
        })?;
    let mut names = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            (
                entry
                    .as_ref()
                    .expect("unconsumed directory entry")
                    .file_name(),
                index,
            )
        })
        .collect::<Vec<_>>();
    // 用枚举下标打破同名的平局，保留与稳定按名字排序相同的顺序。
    names.sort_unstable();
    Ok(names.into_iter().map(move |(name, index)| {
        (
            name,
            entries[index]
                .take()
                .expect("each sorted entry index occurs once"),
        )
    }))
}
