use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read},
    path::{Component, Path},
};

use flate2::read::GzDecoder;
use gugu_base::source::has_windows_drive_prefix;
use sha2::{Digest, Sha256};
use tar::Archive;

use super::{CacheError, MAX_CACHE_PATH_BYTES, hex_encode, invalid_error, io_error, update_u64_be};

/// 经过路径检查的 package 文件集合。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageFiles {
    files: BTreeMap<String, Vec<u8>>,
}

impl PackageFiles {
    /// 版本控制工具的管理目录名；不含 .gitignore 等项目文件。
    pub fn is_vcs_directory(name: &str) -> bool {
        matches!(
            name,
            ".git" | ".hg" | ".svn" | ".bzr" | ".jj" | ".pijul" | "_darcs" | "CVS"
        )
    }

    /// 从规范相对路径和原始文件字节构造文件集合。
    pub fn new(files: BTreeMap<String, Vec<u8>>) -> Result<Self, CacheError> {
        for path in files.keys() {
            validate_file_path(path)?;
        }
        Ok(Self { files })
    }

    /// 从 package 目录读取普通文件。
    pub fn from_directory(root: impl AsRef<Path>) -> Result<Self, CacheError> {
        Self::from_directory_filtered(root, |_| true)
    }

    /// 文件路径通过检查后，仅读取被选中的普通文件。参数是以 / 分隔的包内相对路径。
    pub fn from_directory_filtered(
        root: impl AsRef<Path>,
        include: impl Fn(&str) -> bool,
    ) -> Result<Self, CacheError> {
        let root = root.as_ref();
        let mut files = BTreeMap::new();
        collect_directory_files(root, root, &include, &mut files, CollectionMode::Dependency)?;
        Self::new(files)
    }

    /// 只收集当前包，生成不依赖工作区布局的归档清单副本。
    pub fn collect_for_archive(
        workspace: &crate::Workspace,
        package: &crate::Package,
        include: impl Fn(&str) -> bool,
    ) -> Result<Self, crate::ProjectError> {
        let root = package.root();
        let mut files = BTreeMap::new();
        collect_directory_files(root, root, &include, &mut files, CollectionMode::Archive)?;
        let manifest = files
            .get_mut("gugu.toml")
            .ok_or_else(|| invalid_error(root, "归档中缺少 gugu.toml"))?;
        crate::dependencies::normalize_archive_manifest(workspace.root(), package, manifest)?;
        let invalid = |message| crate::ProjectError::InvalidManifest {
            path: package.manifest().to_owned(),
            message,
        };
        if let Some(path) = package.readme()
            && (has_windows_drive_prefix(path) || !files.contains_key(path))
        {
            return Err(invalid(format!(
                "[package].readme `{path}` 未进入当前包归档，请指定包内的普通文件"
            )));
        }
        for target in package.targets() {
            let entry = target.entry();
            let path = entry
                .strip_prefix(root)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(|| invalid("target 入口必须位于包目录内".to_owned()))?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if !files.contains_key(&path) {
                return Err(invalid(format!("target 入口 `{path}` 未进入当前包归档")));
            }
        }
        Ok(Self::new(files)?)
    }

    /// 返回按 UTF-8 字节序排列的文件。
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// 按 package checksum 规范计算 SHA-256。
    pub fn checksum(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"gugu-package-v1\n");
        for (path, bytes) in &self.files {
            update_u64_be(
                &mut hasher,
                u64::try_from(path.len()).expect("path length fits u64"),
            );
            hasher.update(path.as_bytes());
            update_u64_be(
                &mut hasher,
                u64::try_from(bytes.len()).expect("file length fits u64"),
            );
            hasher.update(bytes);
        }
        hex_encode(&hasher.finalize())
    }
}

pub(super) fn parse_archive(bytes: &[u8]) -> Result<PackageFiles, CacheError> {
    let decoder = GzDecoder::new(Cursor::new(bytes));
    let mut archive = Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| invalid_error(Path::new("<archive>"), error))?;
    let mut files = BTreeMap::new();
    for entry in entries {
        let mut entry = entry.map_err(|error| invalid_error(Path::new("<archive>"), error))?;
        let path_bytes = entry.path_bytes();
        let path = std::str::from_utf8(&path_bytes)
            .map_err(|_| invalid_error(Path::new("<archive>"), "归档路径不是 UTF-8"))?
            .to_owned();
        if entry.header().entry_type().is_dir() {
            if path.len() > MAX_CACHE_PATH_BYTES {
                return Err(invalid_error(Path::new(&path), "路径不是规范相对路径"));
            }
            validate_file_path(path.strip_suffix('/').unwrap_or(&path))?;
            continue;
        }
        validate_file_path(&path)?;
        if !entry.header().entry_type().is_file() {
            return Err(invalid_error(Path::new("<archive>"), "归档包含非普通文件"));
        }
        let mut content = Vec::new();
        entry
            .read_to_end(&mut content)
            .map_err(|error| invalid_error(Path::new("<archive>"), error))?;
        if files.insert(path, content).is_some() {
            return Err(invalid_error(Path::new("<archive>"), "归档包含重复文件"));
        }
    }
    PackageFiles::new(files)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CollectionMode {
    Dependency,
    Archive,
}

fn collect_directory_files(
    root: &Path,
    directory: &Path,
    include: &impl Fn(&str) -> bool,
    files: &mut BTreeMap<String, Vec<u8>>,
    mode: CollectionMode,
) -> Result<(), CacheError> {
    let entries = fs::read_dir(directory).map_err(|error| io_error(directory, error))?;
    let mut entries = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| io_error(directory, error))?;
    // 在读取任何子包内容前判定边界，不能依赖 gugu.toml 在目录内的排序。
    if mode == CollectionMode::Archive
        && directory != root
        && let Some(manifest) = entries
            .iter()
            .find(|entry| entry.file_name() == "gugu.toml")
        && manifest
            .file_type()
            .map_err(|error| io_error(&manifest.path(), error))?
            .is_file()
    {
        return Ok(());
    }
    // 较宽目录只取一次排序键，避免比较时反复分配文件名。小目录不另建键表。
    if entries.len() <= 4 {
        entries.sort_by_key(fs::DirEntry::file_name);
    } else {
        entries.sort_by_cached_key(fs::DirEntry::file_name);
    }
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| invalid_error(&path, "文件名不是 UTF-8"))?;
        if name == "target" || name == "vendor" || name == ".git" || name == ".gugu" {
            continue;
        }
        let file_type = entry.file_type().map_err(|error| io_error(&path, error))?;
        if file_type.is_symlink() {
            return Err(invalid_error(&path, "依赖输入不能包含符号链接"));
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| invalid_error(&path, "无法计算 package 相对路径"))?;
        if file_type.is_dir() {
            if mode == CollectionMode::Archive && PackageFiles::is_vcs_directory(name) {
                continue;
            }
            collect_directory_files(root, &path, include, files, mode)?;
        } else if file_type.is_file() {
            let logical = relative
                .to_str()
                .ok_or_else(|| invalid_error(&path, "路径不是 UTF-8"))?
                .replace(std::path::MAIN_SEPARATOR, "/");
            validate_file_path(&logical)?;
            if !include(&logical) {
                continue;
            }
            let bytes = fs::read(&path).map_err(|error| io_error(&path, error))?;
            files.insert(logical, bytes);
        } else {
            return Err(invalid_error(&path, "依赖输入包含非普通文件"));
        }
    }
    Ok(())
}

pub(super) fn validate_file_path(path: &str) -> Result<(), CacheError> {
    if path.is_empty()
        || path.len() > MAX_CACHE_PATH_BYTES
        || has_windows_drive_prefix(path)
        || path.contains('\0')
        || path.contains('\\')
        // Path::components 会消除中间的 . 和末尾分隔符，必须先检查原始分量。
        || path
            .split('/')
            .any(|component| matches!(component, "" | "." | ".."))
    {
        return Err(invalid_error(Path::new(path), "路径不是规范相对路径"));
    }
    let path = Path::new(path);
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(invalid_error(path, "路径包含非法分量"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn directory_order_is_independent_of_creation_order_and_filtering() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("b")).unwrap();
        for name in [
            "资料.md",
            "z.md",
            "b/02.md",
            "b-post.md",
            "f.md",
            "a.md",
            "b/01.md",
        ] {
            fs::write(root.path().join(name), name).unwrap();
        }
        let visited = RefCell::new(Vec::new());
        let files = PackageFiles::from_directory_filtered(root.path(), |path| {
            visited.borrow_mut().push(path.to_owned());
            path != "b/02.md"
        })
        .unwrap();
        assert_eq!(
            visited.into_inner(),
            [
                "a.md",
                "b/01.md",
                "b/02.md",
                "b-post.md",
                "f.md",
                "z.md",
                "资料.md"
            ]
        );
        assert_eq!(
            files.files().keys().map(String::as_str).collect::<Vec<_>>(),
            ["a.md", "b-post.md", "b/01.md", "f.md", "z.md", "资料.md"]
        );
        assert_eq!(files.files()["资料.md"], "资料.md".as_bytes());
    }
}
