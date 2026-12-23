//! 在读取源码快照前划分同一个 package 下不同 target 的入口和模块。
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use gugu_base::source::target_module_directory;

use crate::{LoadInputError, Package, Target, TargetKind};

#[derive(Clone, Debug)]
pub(super) struct ProjectSources {
    pub(super) package_root: PathBuf,
    pub(super) source_root: PathBuf,
    pub(super) entry: PathBuf,
    pub(super) excluded: BTreeSet<PathBuf>,
}

impl ProjectSources {
    pub(super) fn new(package: &Package, selected: &Target) -> Self {
        Self {
            package_root: package.root().to_owned(),
            source_root: selected.source_root().to_owned(),
            entry: selected.entry().to_owned(),
            excluded: other_target_paths(package, selected),
        }
    }

    pub(super) fn paths(&self, build_task: bool) -> Result<Vec<PathBuf>, LoadInputError> {
        let mut paths = Vec::new();
        collect_source_paths(&self.source_root, &mut paths)?;
        if build_task {
            // build task 闭包只含入口 build.gg 与 build 依赖。
            paths.retain(|path| path == &self.entry);
        } else if !self.excluded.is_empty() {
            paths.retain(|path| !path.ancestors().any(|part| self.excluded.contains(part)));
        }
        Ok(paths)
    }
}

fn other_target_paths(package: &Package, selected: &Target) -> BTreeSet<PathBuf> {
    let library = package
        .targets()
        .iter()
        .find(|target| target.kind() == TargetKind::Lib);
    let shared = |path: &std::path::Path| {
        selected.entry().starts_with(path)
            || library.is_some_and(|lib| lib.entry().starts_with(path))
    };
    let current = target_module_directory(selected.entry());
    let mut excluded = BTreeSet::new();
    for target in package.targets() {
        let entry = target.entry();
        if target.kind() == TargetKind::Lib
            || !entry.starts_with(selected.source_root())
            || shared(entry)
        {
            continue;
        }
        excluded.insert(entry.to_owned());
        let directory = target_module_directory(entry);
        // src/main.gg 的父目录是共享源码根，不能把所有普通模块一并剪掉。
        if directory != target.source_root() && directory != current && !shared(&directory) {
            excluded.insert(directory);
        }
    }
    excluded
}

pub(super) fn ignored_source_name(name: &str) -> bool {
    name.starts_with('.') || name == "target"
}

fn collect_source_paths(directory: &Path, paths: &mut Vec<PathBuf>) -> Result<(), LoadInputError> {
    let mut entries = fs::read_dir(directory)
        .map_err(|error| LoadInputError::Read {
            path: directory.to_path_buf(),
            error,
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| LoadInputError::Read {
            path: directory.to_path_buf(),
            error,
        })?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if ignored_source_name(&name) {
            continue;
        }
        let kind = entry.file_type().map_err(|error| LoadInputError::Read {
            path: entry.path(),
            error,
        })?;
        if kind.is_symlink() {
            return Err(LoadInputError::SourceStructure {
                path: entry.path(),
                message: "target 源码树不允许符号链接".to_owned(),
            });
        }
        if kind.is_dir() {
            collect_source_paths(&entry.path(), paths)?;
        } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "gg") {
            paths.push(entry.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::{CompileRequest, Project, TargetName, load_input};

    fn snapshots(manifest: &str, files: &[&str], chosen: &str) -> Vec<String> {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(
            root.join("gugu.toml"),
            format!("[package]\nname = \"demo\"\n{manifest}"),
        )
        .unwrap();
        for file in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let project = Project::discover(root).unwrap();
        let package = project.current_package().unwrap();
        let target = package
            .targets()
            .iter()
            .find(|target| target.entry() == package.root().join(chosen))
            .unwrap();
        let request = CompileRequest::project_target(
            package,
            target,
            "demo",
            TargetName::X86_64Linux,
            vec![],
            Default::default(),
        );
        let input = load_input(request.input, request.target).unwrap();
        input
            .source_map
            .snapshots()
            .iter()
            .map(|file| file.logical_path().to_owned())
            .collect()
    }

    #[test]
    fn named_suite_loads_only_its_own_and_shared_modules() {
        let files = [
            "tests/one.gg",
            "tests/one/helper.gg",
            "tests/two/main.gg",
            "tests/two/helper.gg",
            "tests/common/mod.gg",
        ];
        assert_eq!(
            snapshots("", &files, "tests/one.gg"),
            ["tests/common/mod.gg", "tests/one.gg", "tests/one/helper.gg"]
        );
        assert_eq!(
            snapshots("", &files, "tests/two/main.gg"),
            [
                "tests/common/mod.gg",
                "tests/two/helper.gg",
                "tests/two/main.gg"
            ]
        );
    }

    #[test]
    fn binaries_keep_library_and_shared_modules_but_not_other_entries() {
        let files = [
            "src/lib.gg",
            "src/main.gg",
            "src/bin/tool.gg",
            "src/util.gg",
            "src/extra.gg",
        ];
        let manifest = "[[bin]]\nname = \"extra\"\npath = \"src/extra.gg\"\n";
        for entry in [
            "src/main.gg",
            "src/bin/tool.gg",
            "src/extra.gg",
            "src/lib.gg",
        ] {
            let mut expected = vec!["src/lib.gg", "src/util.gg", entry];
            expected.sort();
            expected.dedup();
            assert_eq!(snapshots(manifest, &files, entry), expected);
        }
    }

    #[test]
    fn explicit_targets_can_share_the_same_entry() {
        let manifest = "[[test]]\nname = \"also\"\npath = \"src/main.gg\"\n";
        assert_eq!(
            snapshots(manifest, &["src/main.gg", "src/shared.gg"], "src/main.gg"),
            ["src/main.gg", "src/shared.gg"]
        );
    }
}
