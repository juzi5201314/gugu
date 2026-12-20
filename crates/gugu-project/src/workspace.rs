use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

use super::{
    error::ProjectError,
    manifest::{RawManifest, RawWorkspace},
    model::Package,
};

/// 仅在一次项目发现中共享名称。精确分量用同一份实际目录名查找，
/// 不直接拼接用户输入，以保留大小写匹配和不跟随符号链接的规则。
pub(crate) struct WorkspaceDirectories<'a> {
    root: &'a Path,
    names: BTreeMap<PathBuf, Vec<String>>,
}

impl<'a> WorkspaceDirectories<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self {
            root,
            names: BTreeMap::new(),
        }
    }

    fn matching_children(
        &mut self,
        directory: &Path,
        component: &str,
    ) -> Result<Vec<PathBuf>, ProjectError> {
        let names = match self.names.entry(directory.to_path_buf()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(child_names(self.root, directory)?),
        };
        if !component.contains('*') {
            // 沿用 sorted_entries 的平台文件名顺序，过滤不改变顺序。
            return Ok(names
                .binary_search_by(|name| OsStr::new(name).cmp(OsStr::new(component)))
                .into_iter()
                .map(|index| directory.join(&names[index]))
                .collect());
        }
        Ok(names
            .iter()
            .filter(|name| component == "**" || wildcard_component(component, name))
            .map(|name| directory.join(name))
            .collect())
    }
}

fn child_names(root: &Path, directory: &Path) -> Result<Vec<String>, ProjectError> {
    let mut names = Vec::new();
    for entry in super::sorted_entries(directory, directory)? {
        let file_type = entry.file_type().map_err(|error| ProjectError::Io {
            path: entry.path(),
            message: error.to_string(),
        })?;
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        if let Ok(name) = entry.file_name().into_string()
            && entry.path().starts_with(root)
        {
            names.push(name);
        }
    }
    Ok(names)
}

pub(crate) fn discover_workspace_members(
    directories: &mut WorkspaceDirectories<'_>,
    workspace: &RawWorkspace,
) -> Result<BTreeSet<PathBuf>, ProjectError> {
    let root = directories.root;
    // exclude 必须在要求清单之前生效：target/、vendor/ 等被排除目录
    // 不含 gugu.toml，不能在 member glob 展开时报错。
    let mut excluded = BTreeSet::new();
    for pattern in &workspace.exclude {
        for directory in expand_exclude_pattern(directories, pattern)? {
            excluded.insert(fs::canonicalize(&directory).unwrap_or(directory));
        }
    }
    let mut members = BTreeSet::new();
    for pattern in &workspace.members {
        for directory in expand_directory_pattern(directories, pattern)? {
            if excluded.contains(&fs::canonicalize(&directory).unwrap_or(directory.clone())) {
                continue;
            }
            let manifest = directory.join("gugu.toml");
            if !manifest.is_file() {
                return Err(ProjectError::WorkspaceMember {
                    path: directory,
                    workspace: root.to_path_buf(),
                });
            }
            members.insert(
                fs::canonicalize(manifest).map_err(|error| ProjectError::Io {
                    path: directory,
                    message: error.to_string(),
                })?,
            );
        }
    }
    Ok(members)
}

pub(crate) fn resolve_default_members(
    directories: &mut WorkspaceDirectories<'_>,
    workspace_manifest: &RawManifest,
    packages: &[Package],
) -> Result<Vec<PathBuf>, ProjectError> {
    let Some(workspace) = workspace_manifest.workspace.as_ref() else {
        return Ok(Vec::new());
    };
    if workspace.default_members.is_empty() {
        return Ok(Vec::new());
    }
    // packages 已按规范相对路径排序；Path 的分量序并不等价（如 a-b 和 a/b）。
    let positions: BTreeMap<_, _> = packages
        .iter()
        .enumerate()
        .map(|(index, package)| (package.root(), index))
        .collect();
    let mut defaults = BTreeMap::new();
    for pattern in &workspace.default_members {
        for directory in expand_directory_pattern(directories, pattern)? {
            let Some(&index) = positions.get(directory.as_path()) else {
                return Err(ProjectError::WorkspaceMember {
                    path: directory,
                    workspace: directories.root.to_path_buf(),
                });
            };
            defaults.insert(index, directory);
        }
    }
    Ok(defaults.into_values().collect())
}

fn expand_directory_pattern(
    directories: &mut WorkspaceDirectories<'_>,
    pattern: &str,
) -> Result<Vec<PathBuf>, ProjectError> {
    let matches = expand_exclude_pattern(directories, pattern)?;
    if matches.is_empty() {
        return Err(ProjectError::WorkspaceMember {
            path: directories.root.join(pattern),
            workspace: directories.root.to_path_buf(),
        });
    }
    Ok(matches)
}

fn expand_exclude_pattern(
    directories: &mut WorkspaceDirectories<'_>,
    pattern: &str,
) -> Result<Vec<PathBuf>, ProjectError> {
    let root = directories.root;
    let components = split_pattern(pattern).ok_or_else(|| ProjectError::WorkspaceMember {
        path: root.join(pattern),
        workspace: root.to_path_buf(),
    })?;
    let mut matches = Vec::new();
    let mut expanded_roots = BTreeMap::new();
    match_directories(
        directories,
        root,
        &components,
        0,
        &mut expanded_roots,
        &mut matches,
    )?;
    // 完整规范路径顺序也决定配置错误的首个位置，不能使用 Path 的分量序。
    matches.sort_by_cached_key(|path| relative_path(root, path));
    Ok(matches)
}

/// 按 pattern 分量逐段匹配，只下钻可能匹配的前缀目录，避免全树扫描。
///
/// `**` 匹配零层或任意层：先消费掉 `**` 的零层匹配（继续匹配剩余
/// pattern），再对每个子目录保留 `**` 继续下钻。
fn match_directories(
    directories: &mut WorkspaceDirectories<'_>,
    directory: &Path,
    pattern: &[String],
    index: usize,
    expanded_roots: &mut BTreeMap<PathBuf, usize>,
    matches: &mut Vec<PathBuf>,
) -> Result<(), ProjectError> {
    if index == pattern.len() {
        matches.push(directory.to_path_buf());
        return Ok(());
    }
    let current = &pattern[index];
    let recursive = current == "**";
    let subdirectories = directories.matching_children(directory, current)?;
    if recursive {
        // 零层：跳过 `**`，直接匹配剩余 pattern。
        match_directories(
            directories,
            directory,
            pattern,
            index + 1,
            expanded_roots,
            matches,
        )?;
    }
    // 下钻一层时保留 **，其它分量则移到下一项。
    let next = if recursive { index } else { index + 1 };
    // 首个 ** 之后，才可能以不同前缀进入同一个递归后缀。
    let starts_suffix = !recursive
        && pattern.get(next).is_some_and(|part| part == "**")
        && pattern[..index].iter().any(|part| part == "**");
    for path in subdirectories {
        // 零层优先。如果这个子树已经用更靠后的 ** 展开过，从更早的
        // 分量进入也必须经过该 **，不可能再匹配出其它目录。
        if expanded_roots.get(&path).is_some_and(|&done| next <= done) {
            continue;
        }
        match_directories(directories, &path, pattern, next, expanded_roots, matches)?;
        if starts_suffix {
            expanded_roots.insert(path, next);
        }
    }
    Ok(())
}

fn split_pattern(pattern: &str) -> Option<Vec<String>> {
    if pattern.is_empty() || pattern.starts_with('/') || pattern.contains('\\') {
        return None;
    }
    let mut components = Vec::new();
    for component in pattern.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return None;
        }
        // 两个相邻的 ** 与单个 ** 可匹配的目录层数完全相同。
        if component == "**" && components.last().is_some_and(|last| last == "**") {
            continue;
        }
        components.push(component.to_owned());
    }
    Some(components)
}

fn wildcard_component(pattern: &str, value: &str) -> bool {
    let pattern = pattern.as_bytes();
    let value = value.as_bytes();
    let mut pattern_index = 0;
    let mut value_index = 0;
    let mut star = None;
    let mut star_value = 0;
    while value_index < value.len() {
        // 通配符由模式决定。即使目录名的当前位置本身也是星号，也要记录回溯点。
        if pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
            star = Some(pattern_index);
            pattern_index += 1;
            star_value = value_index;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == value[value_index] {
            pattern_index += 1;
            value_index += 1;
        } else if let Some(star_index) = star {
            pattern_index = star_index + 1;
            star_value += 1;
            value_index = star_value;
        } else {
            return false;
        }
    }
    while pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

pub(crate) fn relative_path(root: &Path, path: &Path) -> String {
    let path = path.strip_prefix(root).unwrap_or(path);
    let mut components = path
        .components()
        .filter_map(|component| component.as_os_str().to_str());
    let Some(first) = components.next() else {
        return String::new();
    };
    let mut key = String::with_capacity(path.as_os_str().len());
    key.push_str(first);
    for component in components {
        key.push('/');
        key.push_str(component);
    }
    key
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
