use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    path::{Component, Path, PathBuf},
};

use super::{
    PackageFiles,
    error::ProjectError,
    manifest::{RawManifest, RawPackage, RawTarget, validate_feature_name},
    model::{Target, TargetKind},
    sorted_entries,
};

#[path = "target_inputs.rs"]
mod inputs;
use inputs::TargetInput;

pub(crate) fn discover_targets(
    root: &Path,
    package: &RawPackage,
    raw: &RawManifest,
    manifest: &Path,
) -> Result<Vec<Target>, ProjectError> {
    let mut targets = Vec::new();
    let input = TargetInput::filesystem(root, manifest);
    let lib_name = package.name.as_deref().unwrap_or("lib").replace('-', "_");
    if let Some(lib) = raw.lib.as_ref() {
        targets.push(explicit_target(
            &input,
            TargetKind::Lib,
            lib.path.clone(),
            Some(lib_name),
            Vec::new(),
            true,
        )?);
    } else if package.auto_lib.unwrap_or(true) {
        add_auto_file(
            &mut targets,
            &input,
            TargetKind::Lib,
            AutoFile {
                name: &lib_name,
                path: Path::new("src/lib.gg"),
                required_features: Vec::new(),
                harness: true,
            },
        )?;
    }
    discover_executable_targets(&mut targets, &input, package, raw)?;
    targets.sort_by(|left, right| {
        (left.kind(), left.name(), left.entry()).cmp(&(right.kind(), right.name(), right.entry()))
    });
    check_target_duplicates(&targets, manifest)?;
    // 源码根由 target 持有；保留有序去重，不为每个 target 重建路径。
    let mut source_roots = BTreeSet::new();
    for target in &targets {
        source_roots.insert(target.source_root());
    }
    for source_root in source_roots {
        check_module_conflicts(source_root, manifest)?;
    }
    Ok(targets)
}

/// 校验已验证输入中的文件入口写法；叶文件的存在性和扩展名由调用方检查。
pub(crate) fn verified_entry_path(
    files: &PackageFiles,
    path: &Path,
    manifest: &Path,
) -> Result<String, ProjectError> {
    TargetInput::verified(files, manifest).logical_entry(path)
}

pub(crate) fn verified_executable_targets(
    files: &PackageFiles,
    raw: &RawManifest,
    manifest: &Path,
) -> Result<Vec<Target>, ProjectError> {
    let input = TargetInput::verified(files, manifest);
    let mut targets = Vec::new();
    discover_executable_targets(
        &mut targets,
        &input,
        raw.package.as_ref().unwrap_or(&RawPackage::default()),
        raw,
    )?;
    Ok(targets)
}

fn discover_executable_targets(
    targets: &mut Vec<Target>,
    input: &TargetInput<'_>,
    package: &RawPackage,
    raw: &RawManifest,
) -> Result<(), ProjectError> {
    if package.auto_bins.unwrap_or(true) {
        add_auto_file(
            targets,
            input,
            TargetKind::Bin,
            AutoFile {
                name: package.name.as_deref().unwrap_or("main"),
                path: Path::new("src/main.gg"),
                required_features: Vec::new(),
                harness: true,
            },
        )?;
        discover_directory_targets(targets, input, TargetKind::Bin, Path::new("src/bin"), true)?;
    }
    add_explicit_targets(targets, input, TargetKind::Bin, &raw.bin, true)?;
    if package.auto_tests.unwrap_or(true) {
        discover_directory_targets(targets, input, TargetKind::Test, Path::new("tests"), true)?;
    }
    add_explicit_targets(targets, input, TargetKind::Test, &raw.test, true)?;
    if package.auto_benches.unwrap_or(true) {
        discover_directory_targets(
            targets,
            input,
            TargetKind::Bench,
            Path::new("benches"),
            true,
        )?;
    }
    add_explicit_targets(targets, input, TargetKind::Bench, &raw.bench, true)?;
    if package.auto_examples.unwrap_or(true) {
        discover_directory_targets(
            targets,
            input,
            TargetKind::Example,
            Path::new("examples"),
            true,
        )?;
    }
    add_explicit_targets(targets, input, TargetKind::Example, &raw.example, true)?;
    if package.auto_build.unwrap_or(true) {
        add_auto_file(
            targets,
            input,
            TargetKind::Build,
            AutoFile {
                name: "build",
                path: Path::new("build.gg"),
                required_features: Vec::new(),
                harness: true,
            },
        )?;
    }
    Ok(())
}

fn add_explicit_targets(
    targets: &mut Vec<Target>,
    input: &TargetInput<'_>,
    kind: TargetKind,
    definitions: &[RawTarget],
    default_harness: bool,
) -> Result<(), ProjectError> {
    for definition in definitions {
        let default_name = definition
            .path
            .as_deref()
            .and_then(Path::file_stem)
            .and_then(|value| value.to_str())
            .unwrap_or("target");
        let name = definition
            .name
            .clone()
            .unwrap_or_else(|| default_name.to_owned());
        let path = definition
            .path
            .clone()
            .unwrap_or_else(|| default_target_path(kind, Some(&name)));
        if !input.includes_explicit(&path)? {
            continue;
        }
        validate_target_name(&name, input.manifest)?;
        targets.push(explicit_target(
            input,
            kind,
            Some(path),
            Some(name),
            definition.required_features.clone(),
            definition.harness.unwrap_or(default_harness),
        )?);
    }
    Ok(())
}

fn explicit_target(
    input: &TargetInput<'_>,
    kind: TargetKind,
    path: Option<PathBuf>,
    name: Option<String>,
    required_features: Vec<String>,
    harness: bool,
) -> Result<Target, ProjectError> {
    let path = path.unwrap_or_else(|| default_target_path(kind, name.as_deref()));
    let entry = input.resolve_entry(&path)?;
    let name = name.unwrap_or_else(|| default_target_name(&entry, input.root));
    validate_target_name(&name, input.manifest)?;
    for feature in &required_features {
        validate_feature_name(
            feature,
            format_args!("{kind} `{name}` 的 `required-features`"),
            input.manifest,
        )?;
    }
    Ok(Target::new(
        kind,
        name,
        entry.clone(),
        input.source_root(&entry, kind)?,
        normalize_features(required_features),
        harness,
    ))
}

struct AutoFile<'a> {
    name: &'a str,
    path: &'a Path,
    required_features: Vec<String>,
    harness: bool,
}

fn add_auto_file(
    targets: &mut Vec<Target>,
    input: &TargetInput<'_>,
    kind: TargetKind,
    file: AutoFile<'_>,
) -> Result<(), ProjectError> {
    if !input.is_file(&input.root.join(file.path)) {
        return Ok(());
    }
    targets.push(explicit_target(
        input,
        kind,
        Some(file.path.to_path_buf()),
        Some(file.name.to_owned()),
        file.required_features,
        file.harness,
    )?);
    Ok(())
}

fn discover_directory_targets(
    targets: &mut Vec<Target>,
    input: &TargetInput<'_>,
    kind: TargetKind,
    directory: &Path,
    harness: bool,
) -> Result<(), ProjectError> {
    let root = input.root;
    let manifest = input.manifest;
    let directory = root.join(directory);
    if !input.is_dir(&directory) {
        return Ok(());
    }
    let entries = input.entries(&directory)?;
    let mut names = BTreeSet::new();
    for entry in entries {
        let file_name = entry.name();
        let file_type = entry.kind()?;
        if file_type.directory && ignored_source_name(file_name) {
            continue;
        }
        let Some(file_name) = file_name.to_str() else {
            return Err(ProjectError::TargetDiscovery {
                package: manifest.to_path_buf(),
                message: "target 名必须是 UTF-8".to_owned(),
            });
        };
        let (name, path) = if file_type.file
            && let Some(name) = file_name.strip_suffix(".gg")
        {
            (name.to_owned(), entry.path())
        } else if file_type.directory {
            let main = entry.path().join("main.gg");
            if !input.is_file(&main) {
                continue;
            }
            (file_name.to_owned(), main)
        } else {
            continue;
        };
        validate_target_name(&name, manifest)?;
        if !names.insert(name.clone()) {
            return Err(ProjectError::TargetDiscovery {
                package: manifest.to_path_buf(),
                message: format!("{kind} target `{name}` 同时存在文件和目录入口"),
            });
        }
        let relative_path = path
            .strip_prefix(root)
            .map_err(|_| ProjectError::TargetDiscovery {
                package: manifest.to_path_buf(),
                message: format!("target 入口 `{}` 越过 package 根", path.display()),
            })?
            .to_str()
            .ok_or_else(|| ProjectError::TargetDiscovery {
                package: manifest.to_path_buf(),
                message: "target 入口必须是 UTF-8".to_owned(),
            })?
            .replace(std::path::MAIN_SEPARATOR, "/");
        targets.push(explicit_target(
            input,
            kind,
            Some(PathBuf::from(relative_path)),
            Some(name),
            Vec::new(),
            harness,
        )?);
    }
    Ok(())
}

fn resolve_entry(root: &Path, path: &Path, manifest: &Path) -> Result<PathBuf, ProjectError> {
    validate_entry_path(path, manifest)?;
    let candidate = root.join(path);
    let entry = fs::canonicalize(&candidate).map_err(|error| ProjectError::TargetDiscovery {
        package: manifest.to_path_buf(),
        message: format!("无法读取 target 入口 `{}`：{error}", path.display()),
    })?;
    if !entry.starts_with(root) || !entry.is_file() {
        return Err(ProjectError::TargetDiscovery {
            package: manifest.to_path_buf(),
            message: format!("target 入口 `{}` 不在 package 内或不是文件", path.display()),
        });
    }
    Ok(entry)
}

fn validate_entry_path(path: &Path, manifest: &Path) -> Result<(), ProjectError> {
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
        || path.to_string_lossy().contains('\\')
    {
        return Err(ProjectError::TargetDiscovery {
            package: manifest.to_path_buf(),
            message: format!("target 入口 `{}` 不是 package 内相对路径", path.display()),
        });
    }
    Ok(())
}

fn source_root(
    root: &Path,
    entry: &Path,
    kind: TargetKind,
    manifest: &Path,
) -> Result<PathBuf, ProjectError> {
    if kind == TargetKind::Build {
        return Ok(root.to_path_buf());
    }
    let relative = entry
        .strip_prefix(root)
        .map_err(|_| ProjectError::TargetDiscovery {
            package: manifest.to_path_buf(),
            message: format!("入口 `{}` 越过 package 根", entry.display()),
        })?;
    let Some(first) = relative.components().next() else {
        return Err(ProjectError::TargetDiscovery {
            package: manifest.to_path_buf(),
            message: "target 入口缺少源码根".to_owned(),
        });
    };
    // 源码根取入口的第一层目录；入口直接位于 package 根时（如 `main.gg`），
    // 首分量是文件，源码根回退为 package 本身。
    let first_path = root.join(first.as_os_str());
    let source_root = if first_path.is_file() {
        root.to_path_buf()
    } else {
        first_path
    };
    fs::canonicalize(&source_root).map_err(|error| ProjectError::TargetDiscovery {
        package: manifest.to_path_buf(),
        message: format!(
            "无法读取 target 源码根 `{}`：{error}",
            source_root.display()
        ),
    })
}

fn check_target_duplicates(targets: &[Target], manifest: &Path) -> Result<(), ProjectError> {
    for pair in targets.windows(2) {
        if pair[0].kind() == pair[1].kind() && pair[0].name() == pair[1].name() {
            return Err(ProjectError::TargetDiscovery {
                package: manifest.to_path_buf(),
                message: format!("{} target `{}` 重名", pair[0].kind(), pair[0].name()),
            });
        }
    }
    Ok(())
}

fn check_module_conflicts(root: &Path, manifest: &Path) -> Result<(), ProjectError> {
    let mut files = BTreeSet::new();
    collect_source_files(root, &mut files, manifest)?;
    for file in &files {
        let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".gg") else {
            continue;
        };
        if stem == "mod" {
            continue;
        }
        let directory_form = file.with_file_name(stem).join("mod.gg");
        if files.contains(&directory_form) {
            return Err(ProjectError::TargetDiscovery {
                package: manifest.to_path_buf(),
                message: format!(
                    "模块 `{}` 与 `{}` 同时存在",
                    file.display(),
                    directory_form.display()
                ),
            });
        }
    }
    Ok(())
}

// 自动发现与模块冲突检查必须跳过相同的输出目录和隐藏目录。
fn ignored_source_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with('.') || name == "target"
}

fn collect_source_files(
    directory: &Path,
    files: &mut BTreeSet<PathBuf>,
    manifest: &Path,
) -> Result<(), ProjectError> {
    for (file_name, entry) in sorted_entries(directory, manifest)? {
        if ignored_source_name(&file_name) {
            continue;
        }
        let file_type = entry.file_type().map_err(|error| ProjectError::Io {
            path: entry.path(),
            message: error.to_string(),
        })?;
        if file_type.is_symlink() {
            return Err(ProjectError::TargetDiscovery {
                package: manifest.to_path_buf(),
                message: format!("源码树不允许符号链接 `{}`", entry.path().display()),
            });
        }
        if file_type.is_dir() {
            collect_source_files(&entry.path(), files, manifest)?;
        } else if file_type.is_file() && entry.path().extension().is_some_and(|ext| ext == "gg") {
            files.insert(entry.path());
        }
    }
    Ok(())
}

fn default_target_path(kind: TargetKind, name: Option<&str>) -> PathBuf {
    match kind {
        TargetKind::Lib => PathBuf::from("src/lib.gg"),
        TargetKind::Bin => name.map_or_else(
            || PathBuf::from("src/main.gg"),
            |name| PathBuf::from(format!("src/bin/{name}.gg")),
        ),
        TargetKind::Test => PathBuf::from(format!("tests/{}.gg", name.unwrap_or("test"))),
        TargetKind::Bench => PathBuf::from(format!("benches/{}.gg", name.unwrap_or("bench"))),
        TargetKind::Example => PathBuf::from(format!("examples/{}.gg", name.unwrap_or("example"))),
        TargetKind::Build => PathBuf::from("build.gg"),
    }
}

fn default_target_name(entry: &Path, root: &Path) -> String {
    entry
        .strip_prefix(root)
        .ok()
        .and_then(|path| path.file_stem())
        .and_then(|value| value.to_str())
        .unwrap_or("target")
        .to_owned()
}

fn normalize_features(mut features: Vec<String>) -> Vec<String> {
    features.sort();
    features.dedup();
    features
}

fn validate_target_name(name: &str, manifest: &Path) -> Result<(), ProjectError> {
    let valid = !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if valid {
        Ok(())
    } else {
        Err(ProjectError::TargetDiscovery {
            package: manifest.to_path_buf(),
            message: format!("target 名 `{name}` 不是合法名称"),
        })
    }
}

#[cfg(test)]
#[path = "targets_tests.rs"]
mod tests;
