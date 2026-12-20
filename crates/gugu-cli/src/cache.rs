//! `gugu clean` 与 `gugu cache`：目标产物与编译缓存的生命周期管理。
//!
//! `gugu clean` 默认只删当前 workspace 的 `target/`，不触碰全局依赖缓存；
//! `--cache` 删除编译缓存（action record store），`--registry` 只删依赖缓存中
//! registry 来源的条目，`--all` 删除全部三类。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use gugu_compiler::{ActionStore, CacheError, DependencyCache, Project, ProjectError};

use crate::{CacheCommand, OutputFormat, emit_cli_error};

/// `gugu clean [--cache|--registry|--all]`。
pub(crate) fn run_clean(
    options: &crate::GlobalArgs,
    cache: bool,
    registry: bool,
    all: bool,
) -> i32 {
    let format = options.format.unwrap_or_default();
    let mut removed: Vec<String> = Vec::new();
    // 默认与 --all 都删除 workspace target/；需要 workspace 发现成功。
    if !cache && !registry || all {
        match workspace_root() {
            Ok(root) => {
                if let Some(target_dir) = clean_target_dir(&root, options, format, &mut removed)
                    && let Err(error) = remove_dir(&target_dir)
                {
                    emit_cli_error(format, &format!("删除 `target/` 失败：{error}"));
                    return 2;
                }
            }
            Err(error) => {
                emit_cli_error(format, &error.to_string());
                return 2;
            }
        }
    }
    if cache || all {
        match ActionStore::new(cache_root(options)).clean() {
            Ok(freed) => removed.push(format!("compile cache（{freed} bytes）")),
            Err(error) => {
                emit_cli_error(format, &error.to_string());
                return 2;
            }
        }
    }
    if registry || all {
        match clean_registry_entries(&cache_root(options)) {
            Ok(count) => removed.push(format!("registry 缓存条目 ×{count}")),
            Err(error) => {
                emit_cli_error(format, &error.to_string());
                return 2;
            }
        }
    }
    if format == OutputFormat::Text && !options.quiet {
        if removed.is_empty() {
            println!("nothing to clean");
        } else {
            println!("cleaned: {}", removed.join("、"));
        }
    }
    0
}

/// `gugu clean --dry-run` 只读取构建目录的存在状态。
pub(crate) fn run_clean_preview(options: &crate::GlobalArgs) -> i32 {
    let format = options.format.unwrap_or_default();
    let root = match workspace_root() {
        Ok(root) => root,
        Err(error) => {
            emit_cli_error(format, &error.to_string());
            return 2;
        }
    };
    let dir = build_dir_for_clean(&root, options);
    if let Some(result) = clean_preview_report(&dir, dir.exists(), format) {
        println!("{result}");
    }
    0
}

fn clean_preview_report(dir: &Path, exists: bool, format: OutputFormat) -> Option<String> {
    match format {
        OutputFormat::Text => {
            let status = if exists { "would clean" } else { "nothing to clean" };
            Some(format!("{status}: {}", dir.display()))
        }
        OutputFormat::Json => Some(
            serde_json::json!({
                "reason": "clean-preview", "payload": { "dir": dir.display().to_string(), "exists": exists },
            })
            .to_string(),
        ),
        OutputFormat::JsonDiagnosticShort => None,
    }
}

/// `gugu cache <dir|clean|gc|verify>`。
pub(crate) fn run_cache(options: &crate::GlobalArgs, command: &CacheCommand) -> i32 {
    let format = options.format.unwrap_or_default();
    let store = ActionStore::new(cache_root(options));
    let summary = match command {
        CacheCommand::Dir => {
            if let Some(result) = cache_dir_report(store.root(), format) {
                println!("{result}");
            }
            return 0;
        }
        CacheCommand::Clean => store
            .clean()
            .map(|freed_bytes| CacheSummary::Clean { freed_bytes }),
        CacheCommand::Gc => store
            .gc(ActionStore::capacity())
            .map(|gc| CacheSummary::Gc {
                evicted: gc.evicted,
                freed_bytes: gc.freed_bytes,
                remaining_bytes: gc.remaining_bytes,
            }),
        CacheCommand::Verify => store.verify().map(|verify| CacheSummary::Verify {
            checked: verify.checked,
            quarantined: verify.quarantined,
        }),
    };
    let summary = match summary {
        Ok(summary) => summary,
        Err(error) => return report(format, &error),
    };
    if let Some(result) = summary.render(format, options.quiet) {
        println!("{result}");
    }
    if let CacheSummary::Verify { quarantined, .. } = summary
        && quarantined > 0
    {
        if format == OutputFormat::JsonDiagnosticShort {
            emit_cli_error(
                format,
                &format!("编译缓存校验失败，已隔离 {quarantined} 条记录"),
            );
        }
        return 1;
    }
    0
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(tag = "reason", content = "payload")]
enum CacheSummary {
    #[serde(rename = "cache-clean")]
    Clean { freed_bytes: u64 },
    #[serde(rename = "cache-gc")]
    Gc {
        evicted: u32,
        freed_bytes: u64,
        remaining_bytes: u64,
    },
    #[serde(rename = "cache-verify")]
    Verify { checked: u32, quarantined: u32 },
}

impl CacheSummary {
    fn render(self, format: OutputFormat, quiet: bool) -> Option<String> {
        use serde_json::json;
        match format {
            OutputFormat::JsonDiagnosticShort => None,
            OutputFormat::Text if quiet => None,
            OutputFormat::Text => Some(match self {
                Self::Clean { freed_bytes } => {
                    format!("cleaned compile cache（{freed_bytes} bytes）")
                }
                Self::Gc {
                    evicted,
                    freed_bytes,
                    remaining_bytes,
                } => format!(
                    "gc: evicted {evicted} entries（{freed_bytes} bytes），remaining {remaining_bytes} bytes"
                ),
                Self::Verify {
                    checked,
                    quarantined,
                } => {
                    format!("verify: checked {checked} entries，quarantined {quarantined}")
                }
            }),
            OutputFormat::Json => Some(json!(self).to_string()),
        }
    }
}

fn cache_dir_report(root: &Path, format: OutputFormat) -> Option<String> {
    match format {
        OutputFormat::Text => Some(root.display().to_string()),
        OutputFormat::Json => Some(
            serde_json::json!({
                "reason": "cache-dir", "payload": { "dir": root.display().to_string() },
            })
            .to_string(),
        ),
        OutputFormat::JsonDiagnosticShort => None,
    }
}

fn report(format: OutputFormat, error: &CacheError) -> i32 {
    emit_cli_error(format, &error.to_string());
    2
}

fn workspace_root() -> Result<PathBuf, ProjectError> {
    Project::discover(env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .map(|project| project.workspace().root().to_path_buf())
}

fn build_dir_for_clean(root: &Path, options: &crate::GlobalArgs) -> PathBuf {
    options
        .target_dir
        .clone()
        .unwrap_or_else(|| root.join("target"))
}

fn clean_target_dir(
    root: &Path,
    options: &crate::GlobalArgs,
    format: OutputFormat,
    removed: &mut Vec<String>,
) -> Option<PathBuf> {
    let target_dir = build_dir_for_clean(root, options);
    if target_dir.exists() {
        removed.push(format!("target/（{}）", target_dir.display()));
        Some(target_dir)
    } else {
        let _ = format;
        None
    }
}

/// 删除依赖缓存中 registry 来源的条目；path/git 来源不动。
fn clean_registry_entries(cache_root: &Path) -> Result<u32, CacheError> {
    let cache = DependencyCache::new(cache_root.to_path_buf());
    let packages = cache.root().join("dependencies/v1/packages");
    let mut count = 0;
    if !packages.is_dir() {
        return Ok(0);
    }
    for entry in fs::read_dir(&packages).map_err(|e| io_cache(&packages, e))? {
        let dir = entry.map_err(|e| io_cache(&packages, e))?.path();
        let record = dir.join("record.toml");
        let text = match fs::read_to_string(&record) {
            Ok(text) => text,
            Err(_) => continue,
        };
        if registry_source(&text) {
            fs::remove_dir_all(&dir).map_err(|e| io_cache(&dir, e))?;
            count += 1;
        }
    }
    Ok(count)
}

fn registry_source(record_text: &str) -> bool {
    record_text
        .lines()
        .map(str::trim)
        .any(|line| line.starts_with("source") && line.contains("\"registry+"))
}

fn io_cache(path: &Path, error: std::io::Error) -> CacheError {
    CacheError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

fn remove_dir(dir: &Path) -> Result<(), std::io::Error> {
    fs::remove_dir_all(dir)
}

pub(crate) fn cache_root(options: &crate::GlobalArgs) -> PathBuf {
    options
        .cache_dir
        .clone()
        .unwrap_or_else(gugu_compiler::default_cache_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_maintenance_emits_one_numeric_summary_only_in_full_json() {
        use serde_json::{Value, json};
        for (summary, reason, payload) in [
            (
                CacheSummary::Clean { freed_bytes: 15 },
                "cache-clean",
                json!({"freed_bytes":15}),
            ),
            (
                CacheSummary::Gc {
                    evicted: 2,
                    freed_bytes: 19,
                    remaining_bytes: 5,
                },
                "cache-gc",
                json!({"evicted":2,"freed_bytes":19,"remaining_bytes":5}),
            ),
            (
                CacheSummary::Verify {
                    checked: 7,
                    quarantined: 1,
                },
                "cache-verify",
                json!({"checked":7,"quarantined":1}),
            ),
        ] {
            for quiet in [true, false] {
                let event = summary.render(OutputFormat::Json, quiet).unwrap();
                assert_eq!(
                    serde_json::from_str::<Value>(&event).unwrap(),
                    json!({"reason":reason,"payload":payload})
                );
                assert!(
                    summary
                        .render(OutputFormat::JsonDiagnosticShort, quiet)
                        .is_none()
                );
                assert_eq!(summary.render(OutputFormat::Text, quiet).is_some(), !quiet);
            }
        }
    }

    #[test]
    fn cache_dir_reports_the_effective_store_path_only_in_full_formats() {
        let store = ActionStore::new(Path::new("缓存 目录"));
        let path = store.root();
        let text = cache_dir_report(path, OutputFormat::Text).unwrap();
        assert_eq!(text, path.display().to_string());
        let event = cache_dir_report(path, OutputFormat::Json).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&event).unwrap(),
            serde_json::json!({"reason":"cache-dir","payload":{"dir":text}})
        );
        assert!(cache_dir_report(path, OutputFormat::JsonDiagnosticShort).is_none());
    }

    #[test]
    fn clean_preview_reports_the_same_build_directory_without_writing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let missing = root.join("target");
        let custom = root.join("chosen output");
        fs::create_dir(&custom).unwrap();
        let existing = custom.join("keep.txt");
        fs::write(&existing, b"keep").unwrap();
        for (target_dir, expected, exists, message) in [
            (None, &missing, false, "nothing to clean"),
            (Some(custom.clone()), &custom, true, "would clean"),
        ] {
            let ordinary = crate::GlobalArgs {
                target_dir,
                ..crate::GlobalArgs::default()
            };
            let selected = build_dir_for_clean(root, &ordinary);
            assert_eq!(&selected, expected);
            assert_eq!(selected.exists(), exists);
            assert_eq!(
                clean_preview_report(&selected, exists, OutputFormat::Text).unwrap(),
                format!("{message}: {}", selected.display())
            );
            let json = clean_preview_report(&selected, exists, OutputFormat::Json).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&json).unwrap(),
                serde_json::json!({
                    "reason": "clean-preview",
                    "payload": { "dir": expected.display().to_string(), "exists": exists }
                })
            );
            assert!(
                clean_preview_report(&selected, exists, OutputFormat::JsonDiagnosticShort)
                    .is_none()
            );
        }
        assert!(!missing.exists());
        assert_eq!(fs::read(existing).unwrap(), b"keep");
    }
}
