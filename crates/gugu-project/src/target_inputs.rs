//! target 发现只读取入口清单；依赖输入不回退宿主文件系统。

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
};

use crate::{PackageFiles, ProjectError, TargetKind};

pub(super) struct TargetInput<'a> {
    pub(super) root: &'a Path,
    pub(super) manifest: &'a Path,
    files: Option<&'a PackageFiles>,
}

impl<'a> TargetInput<'a> {
    pub(super) fn filesystem(root: &'a Path, manifest: &'a Path) -> Self {
        Self {
            root,
            manifest,
            files: None,
        }
    }

    pub(super) fn verified(files: &'a PackageFiles, manifest: &'a Path) -> Self {
        Self {
            root: Path::new(""),
            manifest,
            files: Some(files),
        }
    }

    pub(super) fn is_file(&self, path: &Path) -> bool {
        self.files.map_or_else(
            || path.is_file(),
            |files| files.files().contains_key(&logical(path)),
        )
    }

    pub(super) fn is_dir(&self, path: &Path) -> bool {
        self.files.map_or_else(
            || path.is_dir(),
            |files| {
                let prefix = directory_prefix(path);
                files.files().keys().any(|path| path.starts_with(&prefix))
            },
        )
    }

    pub(super) fn entries(&self, directory: &Path) -> Result<Vec<TargetEntry>, ProjectError> {
        let Some(files) = self.files else {
            return Ok(crate::sorted_entries(directory, self.manifest)?
                .map(|(name, entry)| TargetEntry::Filesystem { name, entry })
                .collect());
        };
        let prefix = directory_prefix(directory);
        let mut children: BTreeMap<OsString, (PathBuf, EntryKind)> = BTreeMap::new();
        for path in files.files().keys() {
            let Some(relative) = path.strip_prefix(&prefix) else {
                continue;
            };
            let (name, directory) = relative
                .split_once('/')
                .map_or((relative, false), |(name, _)| (name, true));
            let (_, kind) = children.entry(name.into()).or_insert_with(|| {
                // 不用 Path::join 重新解释原本位于路径内部的盘符样式名字。
                (
                    PathBuf::from(format!("{prefix}{name}")),
                    EntryKind::default(),
                )
            });
            kind.directory |= directory;
            kind.file |= !directory;
        }
        Ok(children
            .into_iter()
            .map(|(name, (path, kind))| TargetEntry::Verified { name, path, kind })
            .collect())
    }

    pub(super) fn includes_explicit(&self, path: &Path) -> Result<bool, ProjectError> {
        let Some(files) = self.files else {
            // 本地发现仍先校验 target 名，再解析入口，保留原有错误顺序。
            return Ok(true);
        };
        Ok(files.files().contains_key(&self.logical_entry(path)?))
    }

    pub(super) fn resolve_entry(&self, path: &Path) -> Result<PathBuf, ProjectError> {
        let Some(files) = self.files else {
            return super::resolve_entry(self.root, path, self.manifest);
        };
        let logical = self.logical_entry(path)?;
        if !files.files().contains_key(&logical) {
            return Err(ProjectError::TargetDiscovery {
                package: self.manifest.to_owned(),
                message: format!("target 入口 `{logical}` 不在已验证输入中"),
            });
        }
        Ok(PathBuf::from(logical))
    }

    pub(super) fn logical_entry(&self, path: &Path) -> Result<String, ProjectError> {
        super::validate_entry_path(path, self.manifest)?;
        let not_file = || ProjectError::TargetDiscovery {
            package: self.manifest.to_owned(),
            message: format!("target 入口 `{}` 不是文件路径", path.display()),
        };
        if path
            .to_str()
            .is_some_and(|path| path.ends_with('/') || path.ends_with("/."))
        {
            return Err(not_file());
        }
        let logical = gugu_base::source::normalize_logical_path(path).map_err(|error| {
            ProjectError::TargetDiscovery {
                package: self.manifest.to_owned(),
                message: error.to_string(),
            }
        })?;
        if self.files.is_some_and(|files| {
            logical
                .match_indices('/')
                .any(|(end, _)| files.files().contains_key(&logical[..end]))
        }) {
            return Err(not_file());
        }
        Ok(logical)
    }

    pub(super) fn source_root(
        &self,
        entry: &Path,
        kind: TargetKind,
    ) -> Result<PathBuf, ProjectError> {
        if self.files.is_none() {
            return super::source_root(self.root, entry, kind, self.manifest);
        }
        if kind == TargetKind::Build
            || entry
                .parent()
                .is_none_or(|parent| parent.as_os_str().is_empty())
        {
            return Ok(PathBuf::new());
        }
        Ok(PathBuf::from(
            entry
                .components()
                .next()
                .expect("已解析入口非空")
                .as_os_str(),
        ))
    }
}

fn logical(path: &Path) -> String {
    path.to_str()
        .expect("已验证的 target 路径是 UTF-8")
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn directory_prefix(path: &Path) -> String {
    let path = logical(path);
    if path.is_empty() {
        path
    } else {
        format!("{path}/")
    }
}

pub(super) enum TargetEntry {
    Filesystem {
        name: OsString,
        entry: fs::DirEntry,
    },
    Verified {
        name: OsString,
        path: PathBuf,
        kind: EntryKind,
    },
}

impl TargetEntry {
    pub(super) fn name(&self) -> &OsStr {
        match self {
            Self::Filesystem { name, .. } | Self::Verified { name, .. } => name,
        }
    }

    pub(super) fn path(&self) -> PathBuf {
        match self {
            Self::Filesystem { entry, .. } => entry.path(),
            Self::Verified { path, .. } => path.clone(),
        }
    }

    pub(super) fn kind(&self) -> Result<EntryKind, ProjectError> {
        match self {
            Self::Filesystem { entry, .. } => {
                // 排序后才逐项读取类型，不能让后项 I/O 抢先盖过前项的无效名字。
                let kind = entry.file_type().map_err(|error| ProjectError::Io {
                    path: entry.path(),
                    message: error.to_string(),
                })?;
                Ok(EntryKind {
                    file: kind.is_file(),
                    directory: kind.is_dir(),
                })
            }
            Self::Verified { kind, .. } => Ok(*kind),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct EntryKind {
    pub(super) file: bool,
    pub(super) directory: bool,
}
