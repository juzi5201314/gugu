use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use super::{error::ProjectError, model::Package, targets::discover_targets};

#[allow(dead_code)]
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct RawManifest {
    #[serde(default, deserialize_with = "deserialize_package")]
    pub(crate) package: Option<RawPackage>,
    pub(crate) workspace: Option<RawWorkspace>,
    pub(crate) lib: Option<RawLib>,
    pub(crate) bin: Vec<RawTarget>,
    pub(crate) test: Vec<RawTarget>,
    pub(crate) bench: Vec<RawTarget>,
    pub(crate) example: Vec<RawTarget>,
    pub(crate) dependencies: Option<BTreeMap<String, toml::Value>>,
    #[serde(rename = "test-dependencies")]
    pub(crate) test_dependencies: Option<BTreeMap<String, toml::Value>>,
    pub(crate) build: Option<toml::Value>,
    pub(crate) target: Option<toml::Value>,
    pub(crate) features: Option<BTreeMap<String, Vec<String>>>,
    pub(crate) patch: Option<toml::Value>,
    pub(crate) metadata: Option<BTreeMap<String, toml::Value>>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct RawPackage {
    // 只有包含继承标记的包需要保留原始字段，待找到工作区后再按同一结构校验。
    #[serde(skip)]
    pending_fields: Option<toml::Table>,
    pub(crate) owner: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) license: Option<String>,
    pub(crate) repository: Option<String>,
    pub(crate) homepage: Option<String>,
    pub(crate) documentation: Option<String>,
    pub(crate) readme: Option<String>,
    pub(crate) authors: Vec<String>,
    pub(crate) keywords: Vec<String>,
    pub(crate) categories: Vec<String>,
    pub(crate) publish: Option<bool>,
    #[serde(rename = "default-run")]
    pub(crate) default_run: Option<String>,
    pub(crate) include: Vec<String>,
    pub(crate) exclude: Vec<String>,
    #[serde(rename = "auto-lib")]
    pub(crate) auto_lib: Option<bool>,
    #[serde(rename = "auto-bins")]
    pub(crate) auto_bins: Option<bool>,
    #[serde(rename = "auto-tests")]
    pub(crate) auto_tests: Option<bool>,
    #[serde(rename = "auto-benches")]
    pub(crate) auto_benches: Option<bool>,
    #[serde(rename = "auto-examples")]
    pub(crate) auto_examples: Option<bool>,
    #[serde(rename = "auto-build")]
    pub(crate) auto_build: Option<bool>,
    pub(crate) metadata: Option<BTreeMap<String, toml::Value>>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct RawWorkspace {
    pub(crate) members: Vec<String>,
    pub(crate) exclude: Vec<String>,
    #[serde(rename = "default-members")]
    pub(crate) default_members: Vec<String>,
    pub(crate) package: Option<toml::Value>,
    pub(crate) dependencies: Option<BTreeMap<String, toml::Value>>,
    pub(crate) lints: Option<BTreeMap<String, toml::Value>>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct RawLib {
    pub(crate) path: Option<PathBuf>,
    pub(crate) artifacts: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct RawTarget {
    pub(crate) name: Option<String>,
    pub(crate) path: Option<PathBuf>,
    #[serde(rename = "required-features")]
    pub(crate) required_features: Vec<String>,
    pub(crate) harness: Option<bool>,
}

fn inherited_package_fields(fields: &toml::Table) -> Result<Vec<&'static str>, String> {
    const ALLOWED: &[&str] = &[
        "owner",
        "version",
        "description",
        "license",
        "repository",
        "homepage",
        "documentation",
        "readme",
        "authors",
        "keywords",
        "categories",
    ];
    let mut selected = Vec::new();
    for &key in ALLOWED {
        let Some(marker) = fields.get(key).and_then(toml::Value::as_table) else {
            continue;
        };
        if marker.len() != 1 || marker.get("workspace").and_then(toml::Value::as_bool) != Some(true)
        {
            return Err(format!(
                "[package].{key} 继承标记必须是 {{ workspace = true }}"
            ));
        }
        selected.push(key);
    }
    Ok(selected)
}

fn deserialize_package<'de, D>(deserializer: D) -> Result<Option<RawPackage>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let mut fields = toml::Table::deserialize(deserializer)?;
    let selected = inherited_package_fields(&fields).map_err(D::Error::custom)?;
    let pending = (!selected.is_empty()).then(|| fields.clone());
    for key in selected {
        fields.remove(key);
    }
    let mut package: RawPackage = toml::Value::Table(fields)
        .try_into()
        .map_err(D::Error::custom)?;
    package.pending_fields = pending;
    Ok(Some(package))
}

/// 项目发现与归档使用同一套显式继承规则，不把工作区全部默认值复制给成员。
pub(crate) fn expand_package_fields(
    fields: &mut toml::Table,
    defaults: Option<&toml::Value>,
    manifest: &Path,
) -> Result<bool, ProjectError> {
    let invalid = |message| ProjectError::InvalidManifest {
        path: manifest.to_owned(),
        message,
    };
    let selected = inherited_package_fields(fields).map_err(invalid)?;
    for &key in &selected {
        let value = defaults.and_then(|table| table.get(key)).ok_or_else(|| {
            invalid(format!(
                "[package].{key} 要求工作区提供 [workspace.package].{key}"
            ))
        })?;
        fields.insert(key.to_owned(), value.clone());
    }
    Ok(!selected.is_empty())
}

fn inherited_package(
    raw: &RawManifest,
    manifest: &Path,
    known_root: Option<&RawManifest>,
) -> Result<Option<RawPackage>, ProjectError> {
    let Some(mut fields) = raw
        .package
        .as_ref()
        .and_then(|package| package.pending_fields.clone())
    else {
        return Ok(None);
    };
    // 已确定继承来源的成员不再读根；独立加载的路径依赖仍按自己的祖先查找。
    let parent = if known_root.is_none() {
        find_workspace_parent(manifest, raw)?
    } else {
        None
    };
    let root = known_root
        .or_else(|| parent.as_ref().map(|(_, root)| root))
        .unwrap_or(raw);
    let defaults = root
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.package.as_ref());
    expand_package_fields(&mut fields, defaults, manifest)?;
    toml::Value::Table(fields)
        .try_into()
        .map(Some)
        .map_err(|error| ProjectError::InvalidManifest {
            path: manifest.to_owned(),
            message: format!("从 [workspace.package] 继承的字段无效：{error}"),
        })
}

// discover 已将目录或文件转换为规范化的搜索起点。不要在向上查找时改写它。
pub(crate) fn find_manifest(directory: &Path) -> Result<PathBuf, ProjectError> {
    directory
        .ancestors()
        .map(|parent| parent.join("gugu.toml"))
        .find(|path| path.is_file())
        .ok_or_else(|| ProjectError::ManifestNotFound {
            start: directory.to_path_buf(),
        })
}

pub(crate) fn find_workspace_parent(
    local_manifest: &Path,
    local: &RawManifest,
) -> Result<Option<(PathBuf, RawManifest)>, ProjectError> {
    if local.workspace.is_some() {
        return Ok(None);
    }
    find_workspace_before(local_manifest, None)
}

fn find_workspace_before(
    local_manifest: &Path,
    boundary: Option<&Path>,
) -> Result<Option<(PathBuf, RawManifest)>, ProjectError> {
    // 调用者已检查当前清单，因此从它所在目录的上一级开始。
    for directory in local_manifest.ancestors().skip(2) {
        let candidate = directory.join("gugu.toml");
        if boundary == Some(candidate.as_path()) {
            break;
        }
        if candidate.is_file() {
            let raw = read_manifest(&candidate)?;
            if raw.workspace.is_some() {
                return Ok(Some((candidate, raw)));
            }
        }
    }
    Ok(None)
}

pub(crate) fn read_manifest(path: &Path) -> Result<RawManifest, ProjectError> {
    let source = fs::read_to_string(path).map_err(|error| ProjectError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    toml::from_str(&source).map_err(|error| ProjectError::InvalidManifest {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

pub(crate) fn build_package(
    manifest: &Path,
    workspace_dependencies: Option<&BTreeMap<String, toml::Value>>,
) -> Result<Package, ProjectError> {
    build_loaded_package(
        manifest,
        &read_manifest(manifest)?,
        workspace_dependencies,
        None,
    )
}

/// 其它成员仍按自身祖先确定继承来源，但走到已装入的工作区根时复用原清单。
pub(crate) fn build_workspace_member(
    manifest: &Path,
    workspace_manifest: &Path,
    workspace_raw: &RawManifest,
    workspace_dependencies: Option<&BTreeMap<String, toml::Value>>,
) -> Result<Package, ProjectError> {
    let raw = read_manifest(manifest)?;
    let below_root = workspace_manifest
        .parent()
        .is_some_and(|root| manifest.parent() != Some(root) && manifest.starts_with(root));
    if !below_root
        || raw.workspace.is_some()
        || raw
            .package
            .as_ref()
            .is_none_or(|p| p.pending_fields.is_none())
    {
        return build_loaded_package(manifest, &raw, workspace_dependencies, None);
    }
    let nearer = find_workspace_before(manifest, Some(workspace_manifest))?;
    let root = nearer.as_ref().map_or(workspace_raw, |(_, root)| root);
    build_loaded_package(manifest, &raw, workspace_dependencies, Some(root))
}

pub(crate) fn build_loaded_package(
    manifest: &Path,
    raw: &RawManifest,
    workspace_dependencies: Option<&BTreeMap<String, toml::Value>>,
    known_root: Option<&RawManifest>,
) -> Result<Package, ProjectError> {
    let inherited = inherited_package(raw, manifest, known_root)?;
    let package = inherited.as_ref().or(raw.package.as_ref()).ok_or_else(|| {
        ProjectError::InvalidManifest {
            path: manifest.to_path_buf(),
            message: "workspace 成员必须包含 [package]".to_owned(),
        }
    })?;
    let name = package
        .name
        .as_ref()
        .ok_or_else(|| ProjectError::InvalidManifest {
            path: manifest.to_path_buf(),
            message: "[package].name 是必填字段".to_owned(),
        })?
        .clone();
    validate_package_identity(package.owner.as_deref(), &name, manifest)?;
    if let Some(version) = &package.version {
        super::Version::parse(version).map_err(|reason| ProjectError::InvalidManifest {
            path: manifest.to_owned(),
            message: format!("[package].version 必须是完整的 SemVer：{reason}"),
        })?;
    }
    reject_std_dependency(raw, manifest)?;
    let root = manifest.parent().expect("manifest has a parent");
    let root = fs::canonicalize(root).map_err(|error| ProjectError::Io {
        path: root.to_path_buf(),
        message: error.to_string(),
    })?;
    let manifest = root.join("gugu.toml");
    let targets = discover_targets(&root, package, raw, &manifest)?;
    let declared_features =
        crate::dependencies::declared_features(raw, &manifest, workspace_dependencies)?;
    Ok(Package::new(
        root,
        manifest,
        package.owner.clone(),
        name,
        package
            .version
            .clone()
            .unwrap_or_else(|| "0.0.0".to_owned()),
        declared_features,
        targets,
    )
    .with_readme(package.readme.clone())
    .with_default_run(package.default_run.clone()))
}

pub(crate) fn validate_feature_name(
    name: &str,
    field: impl std::fmt::Display,
    manifest: &Path,
) -> Result<(), ProjectError> {
    if !name.is_empty()
        && !name.starts_with(['-', '_'])
        && !name.ends_with(['-', '_'])
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
    {
        return Ok(());
    }
    Err(ProjectError::InvalidManifest {
        path: manifest.to_owned(),
        message: format!(
            "{field} 中的 feature 名 `{name}` 非法：只允许小写 ASCII 字母、数字、_ 和 -，首尾必须是字母或数字"
        ),
    })
}

pub(crate) fn validate_package_identity(
    owner: Option<&str>,
    name: &str,
    manifest: &Path,
) -> Result<(), ProjectError> {
    validate_package_component(name, "package.name", manifest)?;
    if name == "std" {
        return Err(ProjectError::InvalidManifest {
            path: manifest.to_path_buf(),
            message: "package 名 `std` 是保留名称".to_owned(),
        });
    }
    if let Some(owner) = owner {
        validate_package_component(owner, "package.owner", manifest)?;
    }
    Ok(())
}

fn validate_package_component(
    value: &str,
    field: &str,
    manifest: &Path,
) -> Result<(), ProjectError> {
    let valid = !value.is_empty()
        && value.len() <= 64
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if valid {
        Ok(())
    } else {
        Err(ProjectError::InvalidManifest {
            path: manifest.to_path_buf(),
            message: format!("{field} `{value}` 不是合法 package 名"),
        })
    }
}

fn reject_std_dependency(raw: &RawManifest, manifest: &Path) -> Result<(), ProjectError> {
    let has_std = raw
        .dependencies
        .as_ref()
        .is_some_and(|dependencies| dependencies.contains_key("std"))
        || raw
            .test_dependencies
            .as_ref()
            .is_some_and(|dependencies| dependencies.contains_key("std"));
    if has_std {
        return Err(ProjectError::InvalidManifest {
            path: manifest.to_path_buf(),
            message: "package 不能声明保留依赖别名 `std`".to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "manifest_tests.rs"]
mod tests;
