use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use gugu_base::source::has_windows_drive_prefix;

use super::super::{
    error::ProjectError,
    manifest::{self, RawManifest, validate_feature_name},
    model::Package,
};
use super::{
    dependency_model::*,
    semver::{Version, VersionReq},
};

pub(super) fn package_metadata(
    workspace_root: &Path,
    package: &Package,
    workspace_dependencies: &BTreeMap<String, toml::Value>,
) -> Result<PackageMetadata, ProjectError> {
    let raw = manifest::read_manifest(package.manifest())?;
    let version = Version::parse(package.version())
        .map_err(|message| invalid_manifest(package.manifest(), message))?;
    let name = package.package_name();
    let path = relative_path(workspace_root, package.root()).ok_or_else(|| {
        dependency_error(
            &name,
            format!(
                "path source `{}` 的规范相对路径包含非 UTF-8 分量",
                package.root().display()
            ),
        )
    })?;
    let id = PackageId::new(name, version, PackageSource::Path { path });
    parse_manifest_metadata(package.manifest(), &raw, id, workspace_dependencies)
}

fn parse_manifest_metadata(
    manifest_path: &Path,
    raw: &RawManifest,
    id: PackageId,
    workspace_dependencies: &BTreeMap<String, toml::Value>,
) -> Result<PackageMetadata, ProjectError> {
    let mut metadata = PackageMetadata::new(id);
    metadata.features = raw.features.clone().unwrap_or_default();
    let mut aliases = BTreeMap::new();
    visit_declarations(raw, manifest_path, |alias, entry, domain, condition| {
        let value = inherited_value(alias, entry, workspace_dependencies, manifest_path)?;
        let dependency = parse_dependency(
            alias,
            value.as_ref(),
            domain,
            condition.cloned(),
            manifest_path,
        )?;
        let scope = (domain, dependency.target.clone(), dependency.alias.clone());
        if let Some(previous) = aliases.insert(scope, alias.to_owned()) {
            return Err(invalid_manifest(
                manifest_path,
                format!(
                    "依赖 `{previous}` 与 `{alias}` 在 {domain} 域的 `{}` 条件下规范化别名 `{}` 冲突，必须显式改名",
                    condition.map_or("无条件", TargetCondition::expression),
                    dependency.alias
                ),
            ));
        }
        metadata.dependencies.push(dependency);
        Ok(())
    })?;
    metadata.dependencies.sort();
    Ok(metadata)
}

/// 目标选择与依赖解析必须遍历同一组普通、测试、构建和条件依赖表。
fn visit_declarations(
    raw: &RawManifest,
    path: &Path,
    mut visit: impl FnMut(
        &str,
        &toml::Value,
        DependencyDomain,
        Option<&TargetCondition>,
    ) -> Result<(), ProjectError>,
) -> Result<(), ProjectError> {
    use DependencyDomain::{Build, Normal, Test};
    for (table, domain) in [(&raw.dependencies, Normal), (&raw.test_dependencies, Test)] {
        for (alias, entry) in table.iter().flatten() {
            visit(alias, entry, domain, None)?;
        }
    }
    let build = raw.build.as_ref().and_then(toml::Value::as_table);
    if let Some(table) = build.and_then(|build| build.get("dependencies")) {
        for (alias, entry) in required_table(table, "build.dependencies", path)? {
            visit(alias, entry, Build, None)?;
        }
    }
    visit_conditional(
        raw.target.as_ref(),
        "target",
        &[("dependencies", Normal), ("test-dependencies", Test)],
        path,
        &mut visit,
    )?;
    visit_conditional(
        build.and_then(|build| build.get("target")),
        "build.target",
        &[("dependencies", Build)],
        path,
        &mut visit,
    )
}

fn required_table<'a>(
    value: &'a toml::Value,
    label: &str,
    path: &Path,
) -> Result<&'a toml::Table, ProjectError> {
    value
        .as_table()
        .ok_or_else(|| invalid_manifest(path, format!("`{label}` 必须是 TOML 表")))
}

fn visit_conditional(
    target: Option<&toml::Value>,
    label: &str,
    keys: &[(&str, DependencyDomain)],
    path: &Path,
    visit: &mut impl FnMut(
        &str,
        &toml::Value,
        DependencyDomain,
        Option<&TargetCondition>,
    ) -> Result<(), ProjectError>,
) -> Result<(), ProjectError> {
    let Some(target) = target else {
        return Ok(());
    };
    for (condition, scope) in required_table(target, label, path)? {
        let condition =
            TargetCondition::parse(condition).map_err(|error| invalid_manifest(path, error))?;
        let prefix = format!("{label}.'{condition}'");
        let scope = required_table(scope, &prefix, path)?;
        for &(key, domain) in keys {
            if let Some(table) = scope.get(key) {
                for (alias, entry) in required_table(table, &format!("{prefix}.{key}"), path)? {
                    visit(alias, entry, domain, Some(&condition))?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn exposes_optional_alias(
    features: &BTreeMap<String, Vec<String>>,
    alias: &str,
) -> bool {
    !features.contains_key(alias)
        && !features
            .values()
            .flatten()
            .any(|reference| reference.strip_prefix("dep:") == Some(alias))
}

/// 发现阶段只读取可选标记；完整的依赖字段校验仍由 dependency_specs 与 resolver 执行。
pub(crate) fn declared_features(
    raw: &RawManifest,
    path: &Path,
    workspace: Option<&BTreeMap<String, toml::Value>>,
) -> Result<Vec<String>, ProjectError> {
    let empty = BTreeMap::new();
    let features = raw.features.as_ref().unwrap_or(&empty);
    for (name, references) in features {
        validate_feature_name(name, "[features]", path)?;
        for reference in references {
            // dep: 后只有依赖别名，转发引用中也只有斜杠后面是 feature 名。
            if reference.starts_with("dep:") {
                continue;
            }
            let feature = reference
                .split_once('/')
                .map_or(reference.as_str(), |(_, feature)| feature);
            validate_feature_name(feature, format_args!("[features].{name}"), path)?;
        }
    }
    let mut names = features.keys().cloned().collect::<Vec<_>>();
    names.push("default".to_owned());
    visit_declarations(raw, path, |key, entry, _, _| {
        let optional = entry.get("optional").or_else(|| {
            if entry.get("workspace")?.as_bool()? {
                workspace?.get(key)?.get("optional")
            } else {
                None
            }
        });
        if optional.and_then(toml::Value::as_bool) == Some(true) {
            let alias = normalize_alias(key, path)?;
            if exposes_optional_alias(features, &alias) {
                validate_feature_name(&alias, format_args!("可选依赖 `{key}`"), path)?;
                names.push(alias);
            }
        }
        Ok(())
    })?;
    names.sort();
    names.dedup();
    Ok(names)
}

/// 在归档副本中展开 workspace 继承，保留 registry 回退而不携带相应的本地路径。
pub(crate) fn normalize_archive_manifest(
    workspace_root: &Path,
    package: &Package,
    bytes: &mut Vec<u8>,
) -> Result<(), ProjectError> {
    let path = package.manifest();
    let invalid = |error: toml::de::Error| invalid_manifest(path, error.to_string());
    let text =
        std::str::from_utf8(bytes).map_err(|error| invalid_manifest(path, error.to_string()))?;
    let mut source: toml::Table = text.parse().map_err(invalid)?;
    let workspace = source.remove("workspace");
    let mut changed = workspace.is_some();
    let root = if let Some(table) = workspace {
        Some(
            table
                .try_into::<manifest::RawWorkspace>()
                .map_err(invalid)?,
        )
    } else if workspace_root != package.root() {
        manifest::read_manifest(&workspace_root.join("gugu.toml"))?.workspace
    } else {
        None
    };
    if let Some(fields) = source
        .get_mut("package")
        .and_then(toml::Value::as_table_mut)
    {
        let defaults = root.as_ref().and_then(|root| root.package.as_ref());
        changed |= manifest::expand_package_fields(fields, defaults, path)?;
    }
    let inherited = root.and_then(|root| root.dependencies).unwrap_or_default();
    let mut edit = |alias: &str, entry: &mut toml::Value| {
        if entry.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
            *entry = inherited_value(alias, entry, &inherited, path)?.into_owned();
            changed = true;
        }
        if entry.get("path").is_some() && entry.get("version").is_some() {
            DependencySpec::validate_manifest_entry(alias, entry, path)?;
            entry
                .as_table_mut()
                .expect("含 path 的依赖条目是表")
                .remove("path");
            changed = true;
        }
        Ok(())
    };
    edit_dependency_tables(
        &mut source,
        &["dependencies", "test-dependencies"],
        &mut edit,
    )?;
    if let Some(build) = source.get_mut("build").and_then(toml::Value::as_table_mut) {
        edit_dependency_tables(build, &["dependencies"], &mut edit)?;
    }
    if changed {
        *bytes = toml::to_string(&source)
            .map_err(|error| invalid_manifest(path, error.to_string()))?
            .into_bytes();
    }
    Ok(())
}

fn edit_dependency_tables(
    parent: &mut toml::Table,
    keys: &[&str],
    edit: &mut impl FnMut(&str, &mut toml::Value) -> Result<(), ProjectError>,
) -> Result<(), ProjectError> {
    let mut visit = |scope: &mut toml::Table| -> Result<(), ProjectError> {
        for &key in keys {
            if let Some(table) = scope.get_mut(key).and_then(toml::Value::as_table_mut) {
                for (alias, entry) in table {
                    edit(alias, entry)?;
                }
            }
        }
        Ok(())
    };
    visit(parent)?;
    if let Some(targets) = parent.get_mut("target").and_then(toml::Value::as_table_mut) {
        for scope in targets
            .iter_mut()
            .filter_map(|(_, value)| value.as_table_mut())
        {
            visit(scope)?;
        }
    }
    Ok(())
}

/// 普通依赖借用当前清单条目；显式继承才合并为新表。
fn inherited_value<'a>(
    alias: &str,
    value: &'a toml::Value,
    workspace_dependencies: &BTreeMap<String, toml::Value>,
    manifest_path: &Path,
) -> Result<Cow<'a, toml::Value>, ProjectError> {
    let Some(table) = value.as_table() else {
        return Ok(Cow::Borrowed(value));
    };
    if !table
        .get("workspace")
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(Cow::Borrowed(value));
    }
    let inherited = workspace_dependencies.get(alias).ok_or_else(|| {
        invalid_manifest(
            manifest_path,
            format!("workspace dependency `{alias}` 不存在"),
        )
    })?;
    let mut merged = match inherited {
        toml::Value::Table(table) => {
            validate_dependency_fields(alias, table, manifest_path)?;
            table.clone()
        }
        toml::Value::String(_) => {
            toml::map::Map::from_iter([("version".to_owned(), inherited.clone())])
        }
        _ => {
            return Err(invalid_manifest(
                manifest_path,
                format!("workspace 依赖 `{alias}` 必须是版本字符串或表"),
            ));
        }
    };
    for (key, local) in table {
        if key == "workspace" {
            continue;
        }
        if matches!(
            key.as_str(),
            "package" | "version" | "registry" | "path" | "git" | "rev" | "tag" | "branch"
        ) {
            return Err(invalid_manifest(
                manifest_path,
                format!("继承 workspace 依赖 `{alias}` 时不能覆盖 `{key}`"),
            ));
        }
        if key == "features"
            && let (Some(base), Some(extra)) = (
                merged.get_mut(key).and_then(toml::Value::as_array_mut),
                local.as_array(),
            )
        {
            base.extend(extra.iter().cloned());
            continue;
        }
        merged.insert(key.clone(), local.clone());
    }
    Ok(Cow::Owned(toml::Value::Table(merged)))
}

fn validate_dependency_fields(
    alias: &str,
    table: &toml::Table,
    manifest_path: &Path,
) -> Result<(), ProjectError> {
    for (key, value) in table {
        let (valid, expected) = match key.as_str() {
            "package" | "registry" | "path" | "git" | "rev" | "branch" | "tag" => {
                (value.is_str(), "字符串")
            }
            "default-features" | "optional" | "workspace" => (value.is_bool(), "布尔值"),
            "features" => (
                value
                    .as_array()
                    .is_some_and(|values| values.iter().all(toml::Value::is_str)),
                "字符串数组",
            ),
            "version" => continue, // 与字符串简写一起由 dependency_version 校验。
            _ => {
                return Err(invalid_manifest(
                    manifest_path,
                    format!("依赖 `{alias}` 包含未知字段 `{key}`"),
                ));
            }
        };
        if !valid {
            return Err(invalid_manifest(
                manifest_path,
                format!("依赖 `{alias}` 的 `{key}` 必须是{expected}"),
            ));
        }
    }
    Ok(())
}

fn dependency_version(
    alias: &str,
    value: &toml::Value,
    manifest_path: &Path,
) -> Result<VersionReq, ProjectError> {
    let requirement = match value {
        toml::Value::String(version) => version.as_str(),
        toml::Value::Table(entry) => match entry.get("version") {
            None => "*",
            Some(version) => version.as_str().ok_or_else(|| {
                invalid_manifest(
                    manifest_path,
                    format!("依赖 `{alias}` 的 version 必须是字符串"),
                )
            })?,
        },
        _ => {
            return Err(invalid_manifest(
                manifest_path,
                format!("依赖 `{alias}` 必须是版本字符串或表"),
            ));
        }
    };
    VersionReq::parse(requirement).map_err(|message| {
        invalid_manifest(
            manifest_path,
            format!("依赖 `{alias}` 的版本约束无效：{message}"),
        )
    })
}

impl DependencySpec {
    /// 复用清单解析器校验待写入的独立依赖项。不展开 workspace 继承，也不访问磁盘或 registry。
    pub fn validate_manifest_entry(
        alias: &str,
        value: &toml::Value,
        manifest_path: &Path,
    ) -> Result<(), ProjectError> {
        // 声明域和目标条件只标记来源，不改变条目语法。
        parse_dependency(alias, value, DependencyDomain::Normal, None, manifest_path).map(|_| ())
    }
}

fn parse_dependency(
    alias: &str,
    value: &toml::Value,
    domain: DependencyDomain,
    target: Option<TargetCondition>,
    manifest_path: &Path,
) -> Result<DependencySpec, ProjectError> {
    let table = value.as_table();
    if let Some(table) = table {
        validate_dependency_fields(alias, table, manifest_path)?;
    }
    let package = table
        .and_then(|table| table.get("package"))
        .and_then(toml::Value::as_str)
        .unwrap_or(alias)
        .to_owned();
    let (owner, name) = package
        .split_once('/')
        .map_or((None, package.as_str()), |(owner, name)| {
            (Some(owner), name)
        });
    manifest::validate_package_identity(owner, name, manifest_path)?;
    let version = dependency_version(alias, value, manifest_path)?;
    let path = table
        .and_then(|table| table.get("path"))
        .and_then(toml::Value::as_str);
    let git = table
        .and_then(|table| table.get("git"))
        .and_then(toml::Value::as_str);
    if path.is_some() && git.is_some() {
        return Err(invalid_manifest(
            manifest_path,
            format!("依赖 `{alias}` 不能同时设置 path 和 git"),
        ));
    }
    let source = if let Some(path) = path {
        if Path::new(path).is_absolute()
            || has_windows_drive_prefix(path)
            || path.contains('\\')
            || path.contains('\0')
        {
            return Err(invalid_manifest(
                manifest_path,
                format!("依赖 `{alias}` 的 path 不是规范相对路径"),
            ));
        }
        DependencySource::Path {
            path: PathBuf::from(path),
        }
    } else if let Some(url) = git {
        let rev = table
            .and_then(|table| table.get("rev"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let tag = table
            .and_then(|table| table.get("tag"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let branch = table
            .and_then(|table| table.get("branch"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        if usize::from(rev.is_some()) + usize::from(tag.is_some()) + usize::from(branch.is_some())
            > 1
        {
            return Err(invalid_manifest(
                manifest_path,
                format!("依赖 `{alias}` 的 Git 引用最多设置一个"),
            ));
        }
        DependencySource::Git {
            url: url.to_owned(),
            rev,
            tag,
            branch,
        }
    } else {
        DependencySource::Registry {
            registry: table
                .and_then(|table| table.get("registry"))
                .and_then(toml::Value::as_str)
                .unwrap_or("default")
                .to_owned(),
        }
    };
    let features = table
        .and_then(|table| table.get("features"))
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .map(|value| {
            let name = value.as_str().expect("features 已校验为字符串数组");
            validate_feature_name(
                name,
                format_args!("依赖 `{alias}` 的 `features`"),
                manifest_path,
            )?;
            Ok(name.to_owned())
        })
        .collect::<Result<_, ProjectError>>()?;
    let default_features = table
        .and_then(|table| table.get("default-features"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    let optional = table
        .and_then(|table| table.get("optional"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    Ok(DependencySpec {
        alias: normalize_alias(alias, manifest_path)?,
        package,
        version,
        source,
        features,
        default_features,
        optional,
        domain,
        target,
    })
}

fn normalize_alias(alias: &str, manifest_path: &Path) -> Result<String, ProjectError> {
    let alias = alias.rsplit('/').next().unwrap_or(alias).replace('-', "_");
    if alias == "std" {
        return Err(invalid_manifest(
            manifest_path,
            "package 不能声明保留依赖别名 `std`",
        ));
    }
    let mut bytes = alias.bytes();
    if !alias.is_empty()
        && (alias.starts_with('_') || bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic()))
        && alias
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Ok(alias);
    }
    Err(invalid_manifest(
        manifest_path,
        format!("依赖别名 `{alias}` 不是合法 Gugu 标识符"),
    ))
}

pub(super) fn canonical_path(
    parent: &Path,
    path: &Path,
    package: &str,
) -> Result<PathBuf, ProjectError> {
    fs::canonicalize(parent.join(path)).map_err(|error| {
        dependency_error(
            package,
            format!("path source `{}` 不可读取：{error}", path.display()),
        )
    })
}

fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let root = root.components().collect::<Vec<_>>();
    let path = path.components().collect::<Vec<_>>();
    let common = root
        .iter()
        .zip(&path)
        .take_while(|(left, right)| left == right)
        .count();
    let mut result = Vec::new();
    result.extend(std::iter::repeat_n("..", root.len() - common));
    // 只有实际写入锁文件的目标后缀必须可编码；共有祖先与替换成 `..`
    // 的起点分量可以是任意宿主文件名。绝不能丢失不可编码的目标分量。
    for component in &path[common..] {
        result.push(component.as_os_str().to_str()?);
    }
    Some(if result.is_empty() {
        ".".to_owned()
    } else {
        result.join("/")
    })
}

#[cfg(unix)]
#[test]
fn relative_path_only_requires_utf8_for_emitted_target_suffix() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    let shared = Path::new("/workspace").join(OsString::from_vec(b"bad\xff".to_vec()));
    let app = shared.join("app");
    let core = shared.join("core");
    assert_eq!(relative_path(&app, &app).as_deref(), Some("."));
    assert_eq!(relative_path(&app, &core).as_deref(), Some("../core"));
    assert_eq!(
        relative_path(&app, Path::new("/workspace/core")).as_deref(),
        Some("../../core")
    );
    assert_eq!(relative_path(Path::new("/workspace/app"), &core), None);
    assert_eq!(
        relative_path(
            Path::new("/workspace/app"),
            Path::new("/workspace/文档/core")
        )
        .as_deref(),
        Some("../文档/core")
    );
}

pub(super) fn dependency_error(package: &str, message: impl Into<String>) -> ProjectError {
    ProjectError::DependencyResolution {
        package: package.to_owned(),
        message: message.into(),
    }
}

fn invalid_manifest(path: &Path, message: impl Into<String>) -> ProjectError {
    ProjectError::InvalidManifest {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

#[test]
fn invalid_dependency_fields_identify_the_alias_and_field() {
    let manifest = Path::new("gugu.toml");
    for (field, value) in [
        ("package", "false"),
        ("registry", "[1]"),
        ("path", "7"),
        ("git", "false"),
        ("rev", "1"),
        ("branch", "true"),
        ("tag", "7"),
        ("workspace", r#""false""#),
        ("optional", "2"),
        ("default-features", r#""false""#),
        ("features", r#""json""#),
        ("features", r#"["json", false]"#),
    ] {
        let entry: toml::Value = toml::from_str(&format!("{field} = {value}")).unwrap();
        let error = DependencySpec::validate_manifest_entry("core", &entry, manifest).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("`core`") && message.contains(&format!("`{field}`")),
            "{message}"
        );
    }
}

#[test]
fn local_dependency_values_are_borrowed_and_only_inheritance_is_merged() {
    let manifest = Path::new("gugu.toml");
    let workspace: BTreeMap<String, toml::Value> = BTreeMap::from([(
        "core".to_owned(),
        toml::from_str("path = \"../root-core\"\nfeatures = [\"base\"]").unwrap(),
    )]);
    for entry in [
        toml::Value::String("1.2".to_owned()),
        toml::from_str("path = \"../local-core\"").unwrap(),
        toml::from_str("workspace = false\nfeatures = [\"local\"]").unwrap(),
    ] {
        let resolved = inherited_value("core", &entry, &workspace, manifest).unwrap();
        assert!(matches!(resolved, Cow::Borrowed(value) if std::ptr::eq(value, &entry)));
    }
    let entry = toml::from_str("workspace = true\nfeatures = [\"extra\"]").unwrap();
    let Cow::Owned(resolved) = inherited_value("core", &entry, &workspace, manifest).unwrap()
    else {
        panic!("继承的依赖必须是新的合并条目");
    };
    let expected: toml::Value =
        toml::from_str("path = \"../root-core\"\nfeatures = [\"base\", \"extra\"]").unwrap();
    assert_eq!(resolved, expected);
    assert_eq!(workspace["core"]["features"].as_array().unwrap().len(), 1);
}

#[test]
fn local_feature_array_cannot_mask_an_invalid_workspace_feature_list() {
    let manifest = Path::new("gugu.toml");
    let base = toml::from_str("features = \"bad\"").unwrap();
    let inherited = BTreeMap::from([("core".into(), base)]);
    let member = toml::from_str("workspace = true\nfeatures = [\"json\"]").unwrap();
    let error = inherited_value("core", &member, &inherited, manifest).unwrap_err();
    assert!(error.to_string().contains("`features`"));
}

#[test]
fn dependency_paths_reject_drive_prefixes_on_every_host() {
    for (path, valid) in [
        ("C:dep", false),
        ("d:dep", false),
        ("C:/dep", false),
        ("d:/dep", false),
        ("C:", false),
        ("../dep", true),
        ("./dep", true),
        ("dep", true),
    ] {
        let value = toml::Value::Table(toml::map::Map::from_iter([(
            "path".to_owned(),
            toml::Value::String(path.to_owned()),
        )]));
        let result = parse_dependency(
            "dep",
            &value,
            DependencyDomain::Normal,
            None,
            Path::new("gugu.toml"),
        );
        if valid {
            assert_eq!(
                result.expect("允许清单相对路径").source,
                DependencySource::Path { path: path.into() },
            );
        } else {
            assert!(
                matches!(result, Err(ProjectError::InvalidManifest { message, .. })
                    if message.contains("path 不是规范相对路径")),
                "{path}",
            );
        }
    }
}

#[test]
fn dependency_alias_and_package_name_are_checked_independently() {
    let manifest = Path::new("gugu.toml");
    let entry: toml::Value =
        toml::from_str("package = \"acme/json-lib\"\nversion = \"1.2\"").unwrap();
    DependencySpec::validate_manifest_entry("json_v1", &entry, manifest).unwrap();
    assert!(DependencySpec::validate_manifest_entry("std", &entry, manifest).is_err());
    let version = toml::Value::String("1.2".to_owned());
    for invalid in [
        "owner/std",
        "bad.owner/lib",
        "acme/lib/extra",
        "name-",
        "9bad",
    ] {
        assert!(
            DependencySpec::validate_manifest_entry(invalid, &version, manifest).is_err(),
            "{invalid}"
        );
    }
}
