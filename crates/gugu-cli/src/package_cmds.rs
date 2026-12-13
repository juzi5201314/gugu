//! 依赖、包管理与查询类子命令：explain/tree/update/vendor/package/login/add/remove。
//!
//! 与 `commands.rs` 共享项目装载与退出码约定。

mod tree;
pub(crate) use tree::run_tree;

use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
};

use gugu_compiler::{DependencyInput, DiagnosticCode, Project};
use serde_json::json;

use crate::{
    GlobalArgs,
    commands::{discover, fail, format_of, load_project, parse_target_or_exit},
    output::OutputFormat,
};

// ---------------------------------------------------------------------------
// explain
// ---------------------------------------------------------------------------

fn explain_code(code: &str) -> Option<DiagnosticCode> {
    let normalized = code.trim().to_ascii_uppercase();
    match normalized.as_str() {
        "LARGE_COPY" => Some(DiagnosticCode::LargeCopy),
        "UNUSED_MUST_USE" => Some(DiagnosticCode::UnusedMustUse),
        "MISSING_DOCS" => Some(DiagnosticCode::MissingDocs),
        "UNUSED" => Some(DiagnosticCode::Unused),
        "DEAD_CODE" => Some(DiagnosticCode::DeadCode),
        "NON_SNAKE_CASE" => Some(DiagnosticCode::NonSnakeCase),
        "NON_UPPER_CAMEL_CASE" => Some(DiagnosticCode::NonUpperCamelCase),
        "NON_SCREAMING_CASE" => Some(DiagnosticCode::NonScreamingCase),
        _ => DiagnosticCode::ALL
            .iter()
            .copied()
            .find(|entry| entry.to_string() == normalized),
    }
}

fn explain_lint(name: &str) -> Option<&'static str> {
    Some(match name {
        "bad_initialism" => "名称中的 initialism 大小写不一致。请按命名规则统一缩写词的大小写。",
        "long_line" => {
            "可拆分代码行超过 100 列或独立注释行超过 80 列。请合理换行，可用 gugu fmt 整理代码。"
        }
        "use_order" => {
            "use 区域不符合稳定排序规则。请运行 gugu fmt，或按模块路径与导入名称整理顺序。"
        }
        _ => return None,
    })
}

pub(crate) fn run_explain(code: &str, options: &GlobalArgs) -> i32 {
    let format = format_of(options);
    match explain_report(code, format) {
        Ok(Some(result)) => println!("{result}"),
        Ok(None) => {}
        Err(message) => return fail(format, 2, message),
    }
    0
}

fn explain_report(code: &str, format: OutputFormat) -> Result<Option<String>, String> {
    let (code, name, description) = if let Some(registered) = explain_code(code) {
        (
            registered.to_string(),
            format!("{registered:?}"),
            registered.description(),
        )
    } else {
        let normalized = code.trim().to_ascii_lowercase();
        let Some(description) = explain_lint(&normalized) else {
            return Err(format!("未登记的诊断码或 lint 名：`{code}`"));
        };
        (normalized.clone(), normalized, description)
    };
    Ok(match format {
        OutputFormat::Text if code == name => Some(format!("{code}\n{description}")),
        OutputFormat::Text => Some(format!("{code} {name}\n{description}")),
        OutputFormat::Json => Some(
            json!({
                "kind": "explain", "code": code, "name": name, "description": description,
            })
            .to_string(),
        ),
        OutputFormat::JsonDiagnosticShort => None,
    })
}

// ---------------------------------------------------------------------------
// update / vendor
// ---------------------------------------------------------------------------

pub(crate) fn run_update(precise: Option<&str>, options: &GlobalArgs) -> i32 {
    if let Some(version) = precise {
        return crate::registry_cmds::run_update_precise(version, options);
    }
    let target = match parse_target_or_exit(options) {
        Ok(target) => target,
        Err(code) => return code,
    };
    // update 允许改写锁文件：屏蔽 --locked 的只读检查。
    let mut relaxed = options.clone();
    relaxed.locked = false;
    // update 重新抓取索引：锁覆盖不阻止看到新版本候选。
    match load_project(&relaxed, target, true) {
        Ok(_) => 0,
        Err(code) => code,
    }
}

pub(crate) fn run_vendor(options: &GlobalArgs) -> i32 {
    let format = format_of(options);
    let target = match parse_target_or_exit(options) {
        Ok(target) => target,
        Err(code) => return code,
    };
    let (context, _packages) = match load_project(options, target, false) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let vendor_root = context.project.workspace().root().join("vendor");
    // materialize_vendor 的输入集合必须与锁图的外部（非 path）package 一致；
    // workspace 成员自身是 path 输入，不进入 vendor。
    let external: Vec<DependencyInput> = context
        .inputs
        .iter()
        .filter(|input| {
            !matches!(
                input.package().source(),
                gugu_compiler::PackageSource::Path { .. }
            )
        })
        .cloned()
        .collect();
    if let Err(error) = gugu_compiler::materialize_vendor(&vendor_root, &context.lock, &external) {
        return fail(format, 1, error.to_string());
    }
    if format == OutputFormat::Text {
        println!("vendored to {}", vendor_root.display());
    }
    0
}

// ---------------------------------------------------------------------------
// package / login
// ---------------------------------------------------------------------------

pub(crate) fn run_package(list: bool, options: &GlobalArgs) -> i32 {
    let format = format_of(options);
    let (project, packages) = match discover(options) {
        Ok(value) => value,
        Err(code) => return code,
    };
    if packages.len() != 1 {
        return fail(
            format,
            2,
            "gugu package 需要唯一 package；workspace 请用 -p 指定",
        );
    }
    match package_report(&project, &packages[0], list, options) {
        Ok(Some(report)) => println!("{report}"),
        Ok(None) => {}
        Err(message) => return fail(format, 1, message),
    }
    0
}

fn package_report(
    project: &Project,
    package: &gugu_compiler::Package,
    list: bool,
    options: &GlobalArgs,
) -> Result<Option<String>, String> {
    let format = format_of(options);
    let collected = gugu_compiler::PackageFiles::from_directory(package.root())
        .map_err(|error| error.to_string())?;
    let files = filter_archive_files(package, &collected)?;
    if list {
        let paths: Vec<_> = files.files().keys().map(String::as_str).collect();
        return Ok(match format {
            OutputFormat::Text => Some(paths.join("\n")),
            OutputFormat::Json => Some(
                json!({
                    "reason": "package-list",
                    "payload": { "files": paths },
                })
                .to_string(),
            ),
            OutputFormat::JsonDiagnosticShort => None,
        });
    }
    let checksum = files.checksum();
    let out_dir = options
        .target_dir
        .clone()
        .unwrap_or_else(|| project.workspace().root().join("target"))
        .join("package");
    fs::create_dir_all(&out_dir)
        .map_err(|error| format!("创建 `{}` 失败：{error}", out_dir.display()))?;
    let file_name = format!("{}-{}.tar.gz", package.name(), package.version());
    let output = out_dir.join(&file_name);
    write_archive(&files, &output)?;
    Ok(match format {
        OutputFormat::Text => Some(format!("packaged {} (sha256 {checksum})", output.display())),
        OutputFormat::Json => Some(
            json!({
                "kind": "package", "path": output.display().to_string(), "sha256": checksum,
            })
            .to_string(),
        ),
        OutputFormat::JsonDiagnosticShort => None,
    })
}

/// 归档内容规则（publishing-ecosystem 规范）：默认排除产物/凭据/锁文件；
/// `include` 替换候选集合，`exclude` 随后删减，但不能删掉清单、选中 target 或 build task。
pub(crate) fn filter_archive_files(
    package: &gugu_compiler::Package,
    files: &gugu_compiler::PackageFiles,
) -> Result<gugu_compiler::PackageFiles, String> {
    let manifest_path = package.root().join("gugu.toml");
    let raw: toml::Value = toml::from_str(
        &fs::read_to_string(&manifest_path)
            .map_err(|e| format!("读取 `{}` 失败：{e}", manifest_path.display()))?,
    )
    .map_err(|e| format!("解析 `{}` 失败：{e}", manifest_path.display()))?;
    let read_list = |key: &str| -> Vec<String> {
        raw.get("package")
            .and_then(|package| package.get(key))
            .and_then(toml::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let include = read_list("include");
    let exclude = read_list("exclude");
    // 受保护集合：清单、build task、所有选中 target 的入口与源码根。
    let mut protected: Vec<PathBuf> = vec![PathBuf::from("gugu.toml"), PathBuf::from("build.gg")];
    for target in package.targets() {
        for absolute in [target.entry(), target.source_root()] {
            if let Ok(relative) = absolute.strip_prefix(package.root()) {
                protected.push(relative.to_path_buf());
            }
        }
    }
    let is_protected = |path: &str| {
        protected
            .iter()
            .any(|guard| Path::new(path) == guard || Path::new(path).starts_with(guard))
    };
    let filtered: std::collections::BTreeMap<String, Vec<u8>> = files
        .files()
        .iter()
        .filter(|(path, _)| {
            // 默认排除（锁文件/临时文件/凭据）优先于保护与 include：
            // 宽匹配 include 不算显式收编凭据的意图。
            if default_excluded(path) {
                return false;
            }
            if is_protected(path) {
                return true;
            }
            if !include.is_empty() && !include.iter().any(|p| glob_match(p, path)) {
                return false;
            }
            !exclude.iter().any(|p| glob_match(p, path))
        })
        .map(|(path, bytes)| (path.clone(), bytes.clone()))
        .collect();
    gugu_compiler::PackageFiles::new(filtered).map_err(|error| error.to_string())
}

/// 默认排除：锁文件、编辑器临时文件、系统文件与常见凭据文件。
fn default_excluded(path: &str) -> bool {
    let name = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    name == "gugu.lock"
        || name == ".DS_Store"
        || name == "Thumbs.db"
        || name.ends_with('~')
        || name.ends_with(".swp")
        || name.ends_with(".swo")
        || name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".p12")
        || name.ends_with(".pfx")
        || name == "id_rsa"
        || name == "id_dsa"
        || name == "id_ecdsa"
        || name == "id_ed25519"
}

/// 组件级 glob：`**` 匹配任意深度，`*`/`?` 匹配组件内字符；pattern 是路径前缀即命中子树。
fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    glob_components(&pattern, &path)
}

fn glob_components(pattern: &[&str], path: &[&str]) -> bool {
    if pattern.is_empty() {
        return true;
    }
    if path.is_empty() {
        return pattern.iter().all(|component| *component == "**");
    }
    if pattern[0] == "**" {
        return glob_components(&pattern[1..], path) || glob_components(pattern, &path[1..]);
    }
    glob_component(pattern[0], path[0]) && glob_components(&pattern[1..], &path[1..])
}

fn glob_component(pattern: &str, name: &str) -> bool {
    let mut pattern = pattern.chars();
    let mut name = name.chars().peekable();
    let mut star = None;
    while let Some(&ch) = name.peek() {
        match pattern.next() {
            Some('*') => star = Some((pattern.clone(), name.clone())),
            Some(token) if token == '?' || token == ch => {
                name.next();
            }
            _ => {
                // 最近的 * 多接收一个完整字符，再尝试匹配星号后的模式。
                let Some((suffix, start)) = &mut star else {
                    return false;
                };
                start.next();
                name = start.clone();
                pattern = suffix.clone();
            }
        }
    }
    pattern.all(|token| token == '*')
}

/// 规范归档字节流：普通文件 0644、mtime 0、无 owner/group。
pub(crate) fn archive_bytes(files: &gugu_compiler::PackageFiles) -> Result<Vec<u8>, String> {
    use flate2::{Compression, write::GzEncoder};
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (path, bytes) in files.files() {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        builder
            .append_data(&mut header, path, bytes.as_slice())
            .map_err(|error| format!("写归档 `{path}` 失败：{error}"))?;
    }
    builder
        .into_inner()
        .map_err(|error| format!("写归档失败：{error}"))?
        .finish()
        .map_err(|error| format!("完成 gzip 失败：{error}"))
}

/// 按规范写规范 tar header：普通文件 0644、mtime 0、无 owner/group。
fn write_archive(files: &gugu_compiler::PackageFiles, output: &Path) -> Result<(), String> {
    let bytes = archive_bytes(files)?;
    fs::write(output, bytes).map_err(|error| format!("写归档 `{}` 失败：{error}", output.display()))
}

pub(crate) fn run_login(registry: &str, token_stdin: bool, options: &GlobalArgs) -> i32 {
    let format = format_of(options);
    let token = if token_stdin {
        let mut buffer = String::new();
        match std::io::stdin().read_to_string(&mut buffer) {
            Ok(_) => buffer.trim().to_owned(),
            Err(error) => return fail(format, 101, format!("读取 stdin 失败：{error}")),
        }
    } else {
        match env::var("GUGU_REGISTRY_TOKEN") {
            Ok(token) => token,
            Err(_) => {
                return fail(
                    format,
                    2,
                    "非交互环境请用 `--token-stdin` 或设置 GUGU_REGISTRY_TOKEN",
                );
            }
        }
    };
    if token.is_empty() {
        return fail(format, 2, "token 为空");
    }
    let Some(path) = crate::config::user_config_file() else {
        return fail(format, 101, "无法定位用户配置目录");
    };
    let mut root = if path.is_file() {
        match fs::read_to_string(&path)
            .ok()
            .and_then(|text| toml::from_str::<toml::Value>(&text).ok())
        {
            Some(value) => value,
            None => {
                return fail(format, 1, format!("解析 `{}` 失败", path.display()));
            }
        }
    } else {
        toml::Value::Table(toml::map::Map::new())
    };
    let table = root
        .as_table_mut()
        .expect("用户配置根必须是 table")
        .entry("registries")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    let registries = table.as_table_mut().expect("registries 必须是 table");
    let entry = registries
        .entry(registry.to_owned())
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    entry
        .as_table_mut()
        .expect("registry 配置必须是 table")
        .insert("token".to_owned(), toml::Value::String(token));
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        return fail(
            format,
            1,
            format!("创建 `{}` 失败：{error}", parent.display()),
        );
    }
    match fs::write(&path, toml::to_string(&root).unwrap_or_default()) {
        Ok(()) => {}
        Err(error) => {
            return fail(
                format,
                1,
                format!("写入 `{}` 失败：{error}", path.display()),
            );
        }
    }
    // token 是 bearer 凭据：配置文件只许属主读写。
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
            return fail(
                format,
                1,
                format!("设置 `{}` 权限失败：{error}", path.display()),
            );
        }
    }
    if format == OutputFormat::Text {
        println!("token saved for `{registry}` in {}", path.display());
    }
    0
}

// ---------------------------------------------------------------------------
// add / remove：manifest 编辑
// ---------------------------------------------------------------------------

fn manifest_path(options: &GlobalArgs) -> Result<PathBuf, i32> {
    let format = format_of(options);
    let start = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let project = Project::discover(start).map_err(|error| fail(format, 2, error.to_string()))?;
    let packages = project
        .select_packages(options.package.as_deref(), options.workspace)
        .map_err(|error| fail(format, 2, error.to_string()))?;
    if packages.len() != 1 {
        return Err(fail(
            format,
            2,
            "manifest 编辑需要唯一 package；workspace 请用 -p 指定",
        ));
    }
    Ok(packages[0].manifest().to_path_buf())
}

fn deps_table_name(dev: bool, build: bool) -> Result<&'static str, String> {
    match (dev, build) {
        (true, true) => Err("`--dev` 与 `--build` 互斥".to_owned()),
        (true, false) => Ok("test-dependencies"),
        (false, true) => Ok("build.dependencies"),
        (false, false) => Ok("dependencies"),
    }
}

fn nested_table<'a>(
    root: &'a mut toml::map::Map<String, toml::Value>,
    dotted: &str,
) -> &'a mut toml::map::Map<String, toml::Value> {
    let mut current = root;
    for (index, key) in dotted.split('.').enumerate() {
        let _ = index;
        let entry = current
            .entry(key.to_owned())
            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
        let next = match entry {
            toml::Value::Table(table) => table,
            _ => {
                *entry = toml::Value::Table(toml::map::Map::new());
                match entry {
                    toml::Value::Table(table) => table,
                    _ => unreachable!(),
                }
            }
        };
        current = next;
    }
    current
}

/// 按点分路径返回已存在的子表；任何一段缺失返回 None（不创建）。
fn table_at<'a>(
    root: &'a mut toml::map::Map<String, toml::Value>,
    dotted: &str,
) -> Option<&'a mut toml::map::Map<String, toml::Value>> {
    let mut current = root;
    for key in dotted.split('.') {
        current = current.get_mut(key)?.as_table_mut()?;
    }
    Some(current)
}

fn split_dependency<'a>(
    package: &'a str,
    path: Option<&Path>,
    git: Option<&str>,
) -> (&'a str, Option<&'a str>) {
    match package.split_once('@') {
        Some((name, version)) if !version.is_empty() => (name, Some(version)),
        _ if path.is_some() || git.is_some() => (package, None),
        _ => (package, Some("*")),
    }
}

fn git_reference<'a>(
    git: Option<&str>,
    rev: Option<&'a str>,
    branch: Option<&'a str>,
    tag: Option<&'a str>,
) -> Result<Option<(&'static str, &'a str)>, &'static str> {
    let reference = match (rev, branch, tag) {
        (None, None, None) => return Ok(None),
        (Some(value), None, None) => ("rev", value),
        (None, Some(value), None) => ("branch", value),
        (None, None, Some(value)) => ("tag", value),
        _ => return Err("`--rev`、`--branch`、`--tag` 最多设置一个"),
    };
    if git.is_none() {
        return Err("`--rev`、`--branch`、`--tag` 只能与 `--git` 一起使用");
    }
    Ok(Some(reference))
}

fn dependency_flags(
    options: &GlobalArgs,
    default_features: bool,
    optional: bool,
) -> Result<toml::map::Map<String, toml::Value>, &'static str> {
    if default_features && options.no_default_features {
        return Err("`--default-features` 与 `--no-default-features` 互斥");
    }
    let mut entry = toml::map::Map::new();
    let features = crate::merge_explicit_features(options, Vec::new());
    if !features.is_empty() {
        entry.insert(
            "features".to_owned(),
            toml::Value::Array(features.into_iter().map(toml::Value::String).collect()),
        );
    }
    if default_features || options.no_default_features {
        entry.insert(
            "default-features".to_owned(),
            toml::Value::Boolean(default_features),
        );
    }
    if optional {
        entry.insert("optional".to_owned(), toml::Value::Boolean(true));
    }
    Ok(entry)
}

#[expect(
    clippy::too_many_arguments,
    reason = "add 的标志集合与 clap 声明一一对应"
)]
pub(crate) fn run_add(
    package: &str,
    dev: bool,
    build: bool,
    default_features: bool,
    optional: bool,
    path: Option<&Path>,
    git: Option<&str>,
    rev: Option<&str>,
    branch: Option<&str>,
    tag: Option<&str>,
    options: &GlobalArgs,
) -> i32 {
    let format = format_of(options);
    let table_name = match deps_table_name(dev, build) {
        Ok(name) => name,
        Err(message) => return fail(format, 2, message),
    };
    if path.is_some() && git.is_some() {
        return fail(format, 2, "`--path` 与 `--git` 互斥");
    }
    let reference = match git_reference(git, rev, branch, tag) {
        Ok(reference) => reference,
        Err(message) => return fail(format, 2, message),
    };
    let mut entry = match dependency_flags(options, default_features, optional) {
        Ok(entry) => entry,
        Err(message) => return fail(format, 2, message),
    };
    let manifest = match manifest_path(options) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let text = match fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(error) => {
            return fail(
                format,
                2,
                format!("读取 `{}` 失败：{error}", manifest.display()),
            );
        }
    };
    let mut root: toml::Value = match toml::from_str(&text) {
        Ok(root) => root,
        Err(error) => {
            return fail(
                format,
                2,
                format!("解析 `{}` 失败：{error}", manifest.display()),
            );
        }
    };
    let (alias, version) = split_dependency(package, path, git);
    if let Some(version) = version {
        entry.insert(
            "version".to_owned(),
            toml::Value::String(version.to_owned()),
        );
    }
    if let Some(path) = path {
        entry.insert(
            "path".to_owned(),
            toml::Value::String(path.display().to_string()),
        );
    } else if let Some(url) = git {
        entry.insert("git".to_owned(), toml::Value::String(url.to_owned()));
        if let Some((key, value)) = reference {
            entry.insert(key.to_owned(), toml::Value::String(value.to_owned()));
        }
    }
    let table = nested_table(
        root.as_table_mut().expect("manifest 根必须是 table"),
        table_name,
    );
    table.insert(alias.to_owned(), toml::Value::Table(entry));
    if let Err(code) = write_manifest(&manifest, &root, format) {
        return code;
    }
    if format == OutputFormat::Text {
        println!("added `{alias}` to [{table_name}]");
    }
    0
}

pub(crate) fn run_remove(package: &str, options: &GlobalArgs) -> i32 {
    let format = format_of(options);
    let manifest = match manifest_path(options) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let text = match fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(error) => {
            return fail(
                format,
                2,
                format!("读取 `{}` 失败：{error}", manifest.display()),
            );
        }
    };
    let mut root: toml::Value = match toml::from_str(&text) {
        Ok(root) => root,
        Err(error) => {
            return fail(
                format,
                2,
                format!("解析 `{}` 失败：{error}", manifest.display()),
            );
        }
    };
    // remove 不创建空表：只在已存在的依赖表里删条目。
    let mut removed = false;
    for table_name in ["dependencies", "test-dependencies", "build.dependencies"] {
        if let Some(table) = table_at(
            root.as_table_mut().expect("manifest 根必须是 table"),
            table_name,
        ) {
            removed |= table.remove(package).is_some();
        }
    }
    if !removed {
        return fail(format, 1, format!("manifest 中没有依赖 `{package}`"));
    }
    if let Err(code) = write_manifest(&manifest, &root, format) {
        return code;
    }
    if format == OutputFormat::Text {
        println!("removed `{package}`");
    }
    0
}

fn write_manifest(manifest: &Path, root: &toml::Value, format: OutputFormat) -> Result<(), i32> {
    let text = toml::to_string_pretty(root)
        .map_err(|error| fail(format, 101, format!("序列化 manifest 失败：{error}")))?;
    fs::write(manifest, text).map_err(|error| {
        fail(
            format,
            1,
            format!("写入 `{}` 失败：{error}", manifest.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deps_table_selects_manifest_section() {
        assert_eq!(deps_table_name(false, false).unwrap(), "dependencies");
        assert_eq!(deps_table_name(true, false).unwrap(), "test-dependencies");
        assert_eq!(deps_table_name(false, true).unwrap(), "build.dependencies");
        assert!(deps_table_name(true, true).is_err());
    }

    #[test]
    fn git_selectors_require_a_git_source_and_preserve_the_selected_field() {
        let git = Some("https://example.invalid/acme/core");
        assert_eq!(git_reference(None, None, None, None).unwrap(), None);
        assert_eq!(git_reference(git, None, None, None).unwrap(), None);
        for (rev, branch, tag, expected) in [
            (Some("abc"), None, None, ("rev", "abc")),
            (None, Some("main"), None, ("branch", "main")),
            (None, None, Some("v1"), ("tag", "v1")),
        ] {
            let error = git_reference(None, rev, branch, tag).unwrap_err();
            assert!(error.contains("--git"));
            assert_eq!(
                git_reference(git, rev, branch, tag).unwrap(),
                Some(expected)
            );
        }
        let value = Some("x");
        for (rev, branch, tag) in [
            (value, value, None),
            (value, None, value),
            (None, value, value),
            (value, value, value),
        ] {
            assert!(git_reference(git, rev, branch, tag).is_err());
        }
    }

    #[test]
    fn add_writes_only_explicit_features_and_dependency_flags() {
        let options = GlobalArgs {
            features: Some("yaml, simd, ,simd, yaml".to_owned()),
            no_default_features: true,
            ..GlobalArgs::default()
        };
        let entry = dependency_flags(&options, false, true).unwrap();
        assert_eq!(
            entry["features"],
            toml::Value::Array(vec![
                toml::Value::String("simd".to_owned()),
                toml::Value::String("yaml".to_owned()),
            ])
        );
        assert_eq!(entry["default-features"], toml::Value::Boolean(false));
        assert_eq!(entry["optional"], toml::Value::Boolean(true));
        assert!(dependency_flags(&options, true, false).is_err());
    }

    #[test]
    fn add_does_not_inject_root_defaults_into_dependency_features() {
        let options = GlobalArgs::default();
        assert!(dependency_flags(&options, false, false).unwrap().is_empty());
        let enabled = dependency_flags(&options, true, false).unwrap();
        assert_eq!(enabled.len(), 1);
        assert_eq!(enabled["default-features"], toml::Value::Boolean(true));
        let explicit = GlobalArgs {
            features: Some("simd,simd".to_owned()),
            ..GlobalArgs::default()
        };
        let flags = dependency_flags(&explicit, false, false).unwrap();
        assert_eq!(flags.len(), 1);
        assert_eq!(
            flags["features"],
            toml::Value::Array(vec![toml::Value::String("simd".to_owned())])
        );
        assert_eq!(
            crate::merge_explicit_features(&explicit, vec!["default".to_owned()]),
            ["default", "simd"]
        );
    }

    #[test]
    fn split_dependency_parses_version_suffix() {
        assert_eq!(
            split_dependency("owner/name@1.2.3", None, None),
            ("owner/name", Some("1.2.3"))
        );
        assert_eq!(
            split_dependency("owner/name", None, None),
            ("owner/name", Some("*"))
        );
        assert_eq!(
            split_dependency("owner/name@", None, None),
            ("owner/name@", Some("*"))
        );
    }

    #[test]
    fn path_and_git_keep_explicit_versions_without_inventing_a_wildcard() {
        for (path, git) in [
            (Some(Path::new("../core")), None),
            (None, Some("https://example.invalid/acme/core")),
        ] {
            assert_eq!(split_dependency("core", path, git), ("core", None));
            assert_eq!(split_dependency("core@*", path, git), ("core", Some("*")));
            assert_eq!(
                split_dependency("core@~1.2", path, git),
                ("core", Some("~1.2"))
            );
        }
    }

    #[test]
    fn member_archive_uses_the_workspace_target_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let member = root.join("core");
        fs::create_dir_all(member.join("src")).unwrap();
        let workspace = "[workspace]\nmembers = [\"core\"]\n";
        fs::write(root.join("gugu.toml"), workspace).unwrap();
        fs::write(member.join("gugu.toml"), "[package]\nname = \"core\"\n").unwrap();
        fs::write(member.join("src/lib.gg"), "").unwrap();
        let project = Project::discover(&member).unwrap();
        let package = project.current_package().unwrap();
        package_report(&project, package, false, &GlobalArgs::default()).unwrap();
        assert!(root.join("target/package/core-0.0.0.tar.gz").is_file());
        assert!(!member.join("target").exists());
    }

    #[test]
    fn package_list_matches_archive_contents_without_writing_the_archive() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::create_dir(root.join("docs")).unwrap();
        fs::write(
            root.join("gugu.toml"),
            "[package]\nname = \"core\"\nversion = \"0.1.0\"\ninclude = [\"docs/**\"]\nexclude = [\"docs/draft.md\"]\n",
        ).unwrap();
        for path in ["src/lib.gg", "docs/说明.md", "docs/draft.md", "notes.txt"] {
            fs::write(root.join(path), "").unwrap();
        }
        let project = Project::discover(root).unwrap();
        let package = project.current_package().unwrap();
        let report = |list, format| {
            package_report(
                &project,
                package,
                list,
                &GlobalArgs {
                    format: Some(format),
                    quiet: true,
                    ..GlobalArgs::default()
                },
            )
            .unwrap()
        };
        let expected = ["docs/说明.md", "gugu.toml", "src/lib.gg"];
        assert_eq!(
            report(true, OutputFormat::Text).unwrap(),
            expected.join("\n")
        );
        let json = report(true, OutputFormat::Json).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap(),
            json!({"reason": "package-list", "payload": { "files": expected }})
        );
        assert!(report(true, OutputFormat::JsonDiagnosticShort).is_none());
        assert!(!root.join("target").exists());
        assert!(report(false, OutputFormat::JsonDiagnosticShort).is_none());
        let file = fs::File::open(root.join("target/package/core-0.1.0.tar.gz")).unwrap();
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let names = archive
            .entries()
            .unwrap()
            .map(|entry| entry.unwrap().path_bytes().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, expected.map(str::as_bytes));
    }

    #[test]
    fn archive_globs_count_unicode_scalars_within_each_component() {
        for name in ["a", "é", "文", "🙂"] {
            assert!(glob_match("docs/?.md", &format!("docs/{name}.md")));
        }
        assert!(!glob_match("docs/?.md", "docs/说明.md"));
        assert!(!glob_match("docs/?.md", "docs/e\u{301}.md"));
        assert!(glob_match("docs/??.md", "docs/e\u{301}.md"));
        assert!(!glob_match("docs/?.md", "docs/zh/文.md"));
        assert!(glob_match("docs/**/?.md", "docs/zh/文.md"));
        assert!(glob_match("*文?.md", "文读文🚀.md"));
        assert!(!glob_match("*文?.md", "文读文🚀例.md"));
        assert!(glob_match("?*书*", "🦀书"));
        assert!(!glob_match("???", "文"));
    }

    #[test]
    fn glob_match_prefix_and_star() {
        assert!(glob_match("docs", "docs/guide.md"));
        assert!(glob_match("*.pem", "cert.pem"));
        assert!(glob_match("**/*.pem", "keys/a/cert.pem"));
        assert!(glob_match("src/*.gg", "src/lib.gg"));
        assert!(!glob_match("*.pem", "keys/cert.pem"));
        assert!(!glob_match("a*c", "ax"));
        assert!(glob_match("a*c", "axxxc"));
    }

    #[test]
    fn explanation_results_are_not_diagnostics() {
        for (query, heading) in [("e0063", "E0063 MissingDocs"), ("LONG_LINE", "long_line")] {
            let text = explain_report(query, OutputFormat::Text).unwrap().unwrap();
            let (title, description) = text.split_once('\n').unwrap();
            assert_eq!(title, heading);
            let json = explain_report(query, OutputFormat::Json).unwrap().unwrap();
            let result: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(result["kind"], "explain");
            assert_eq!(result["description"], description);
            assert_eq!(
                explain_report(query, OutputFormat::JsonDiagnosticShort),
                Ok(None)
            );
        }
        assert!(explain_report("E9999", OutputFormat::JsonDiagnosticShort).is_err());
    }

    #[test]
    fn explain_covers_registered_codes_and_lint_aliases() {
        for code in DiagnosticCode::ALL {
            assert_eq!(explain_code(&code.to_string()), Some(code));
            assert!(!code.description().is_empty(), "{code} 缺少解释");
        }
        for (lint, code) in [
            ("missing_docs", DiagnosticCode::MissingDocs),
            ("large_copy", DiagnosticCode::LargeCopy),
            ("unused_must_use", DiagnosticCode::UnusedMustUse),
            ("unused", DiagnosticCode::Unused),
            ("dead_code", DiagnosticCode::DeadCode),
            ("non_snake_case", DiagnosticCode::NonSnakeCase),
            ("non_upper_camel_case", DiagnosticCode::NonUpperCamelCase),
            ("non_screaming_case", DiagnosticCode::NonScreamingCase),
        ] {
            assert_eq!(explain_code(lint), Some(code));
            assert_eq!(explain_code(&lint.to_ascii_uppercase()), Some(code));
        }
        assert_eq!(explain_code(" e0038 "), Some(DiagnosticCode::InvalidType));
        assert!(explain_code("E9999").is_none());
        for lint in ["bad_initialism", "long_line", "use_order"] {
            assert!(!explain_lint(lint).expect("已登记 lint 有说明").is_empty());
        }
        assert!(explain_lint("not_a_lint").is_none());
    }
}
