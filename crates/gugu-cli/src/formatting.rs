use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use gugu_compiler::{Diagnostic, FormatError, Package, Project, format_source};
use serde_json::{Value, json};

use crate::{
    GlobalArgs,
    output::{OutputFormat, emit_cli_error, emit_diagnostic, should_color},
};

fn select_packages<'a>(
    project: &'a Project,
    all: bool,
    options: &GlobalArgs,
) -> Result<Vec<&'a Package>, String> {
    if let Some(message) = crate::SelectionScope::Format.conflict(options) {
        return Err(message);
    }
    let all = all || options.workspace;
    if all && options.package.is_some() {
        return Err("gugu fmt 的 `-p` 不能与 `--all` 或 `--workspace` 同用".to_owned());
    }
    if all || options.package.is_some() {
        return project
            .select_packages(options.package.as_deref(), all)
            .map_err(|error| error.to_string());
    }
    project
        .current_package()
        .map(|package| vec![package])
        .ok_or_else(|| {
            "当前目录没有 package，请使用 `gugu fmt -p <package>` 或 `gugu fmt --all`".to_owned()
        })
}

pub(crate) fn run(check: bool, all: bool, options: &GlobalArgs) -> i32 {
    let format = options.format.unwrap_or_default();
    let root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let project = match Project::discover(&root) {
        Ok(project) => project,
        Err(error) => {
            emit_cli_error(format, &error.to_string());
            return 2;
        }
    };
    let packages = match select_packages(&project, all, options) {
        Ok(packages) => packages,
        Err(message) => {
            emit_cli_error(format, &message);
            return 2;
        }
    };
    let ignored = generated_directories(&project, options);
    let mut files = Vec::new();
    for package in packages {
        let start = files.len();
        if let Err(error) = collect_gg(package.root(), &ignored, &mut files) {
            emit_cli_error(format, &error);
            return 1;
        }
        files[start..].sort();
    }
    let Ok(changed) = format_files(&files, project.workspace().root(), check, options) else {
        return 1;
    };
    if format == OutputFormat::Json {
        let result = format_event("fmt-result", json!({ "changed": changed, "check": check }));
        println!("{result}");
    }
    if check { i32::from(changed) } else { 0 }
}

fn source_io_error(relative: &Path, operation: &str, error: std::io::Error) -> String {
    let path = relative.to_string_lossy().replace('\\', "/");
    format!("{operation}源文件 `{path}` 失败：{error}")
}

fn read_source(path: &Path, relative: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|error| source_io_error(relative, "读取", error))?;
    String::from_utf8(bytes).map_err(|error| {
        // 仅在解码失败时借用前端的快照诊断，正常输入不重复构建行索引。
        gugu_compiler::SourceSnapshot::from_bytes(relative, error.as_bytes())
            .expect_err("非法 UTF-8 不能创建源码快照")
            .to_string()
    })
}

struct FormatEdit<'a> {
    path: &'a Path,
    relative: &'a Path,
    source: String,
    rendered: String,
    position: (usize, usize),
}

impl FormatEdit<'_> {
    fn report(&self, format: OutputFormat, check: bool) {
        if let Some(report) = difference_report(format, self.relative, self.position, check) {
            println!("{report}");
        }
    }

    fn apply(self, format: OutputFormat) -> Result<(), ()> {
        let write_error =
            |error| emit_cli_error(format, &source_io_error(self.relative, "写回", error));
        let temporary = prepare_replacement(self.path, &self.rendered).map_err(write_error)?;
        // 预检整个工作区可能耗时。先准备好临时文件，到替换前再核对原文。
        let current = fs::read(self.path).map_err(|error| {
            emit_cli_error(format, &source_io_error(self.relative, "读取", error))
        })?;
        if current != self.source.as_bytes() {
            let path = self.relative.to_string_lossy().replace('\\', "/");
            emit_cli_error(
                format,
                &format!("源文件 `{path}` 在格式化期间已更改，请重新运行 gugu fmt"),
            );
            return Err(());
        }
        temporary
            .persist(self.path)
            .map_err(|error| write_error(error.error))?;
        self.report(format, false);
        Ok(())
    }
}

fn format_files(
    files: &[PathBuf],
    root: &Path,
    check: bool,
    options: &GlobalArgs,
) -> Result<bool, ()> {
    let format = options.format.unwrap_or_default();
    let mut changed = false;
    let mut edits = Vec::new();
    for path in files {
        let Some(edit) = plan_edit(path, root, options)? else {
            continue;
        };
        changed = true;
        if check {
            edit.report(format, true);
        } else {
            edits.push(edit);
        }
    }
    for edit in edits {
        edit.apply(format)?;
    }
    Ok(changed)
}

fn plan_edit<'a>(
    path: &'a Path,
    root: &Path,
    options: &GlobalArgs,
) -> Result<Option<FormatEdit<'a>>, ()> {
    let format = options.format.unwrap_or_default();
    let relative = path
        .strip_prefix(root)
        .map_err(|error| emit_cli_error(format, &error.to_string()))?;
    let source = read_source(path, relative).map_err(|error| emit_cli_error(format, &error))?;
    let rendered = format_source(relative, &source).map_err(|error| {
        if let Some(diagnostic) = machine_diagnostic(format, &error) {
            emit_diagnostic(diagnostic, format);
        } else if format == OutputFormat::Text {
            let color = should_color(options.color.unwrap_or_default());
            eprintln!("{}", error.render_human(color));
        } else {
            emit_cli_error(format, &error.message());
        }
    })?;
    Ok(
        first_difference(&source, &rendered).map(|position| FormatEdit {
            path,
            relative,
            source,
            rendered,
            position,
        }),
    )
}

fn prepare_replacement(path: &Path, rendered: &str) -> io::Result<tempfile::NamedTempFile> {
    let directory = path.parent().expect("源码文件必须位于目录中");
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(rendered.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        // 仅保留普通读写执行位，不把特殊权限位转移给替换后的文件。
        let mode = fs::metadata(path)?.permissions().mode() & 0o777;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(mode))?;
    }
    Ok(temporary)
}

fn machine_diagnostic(format: OutputFormat, error: &FormatError) -> Option<&Diagnostic> {
    match (format, error) {
        (
            OutputFormat::Json | OutputFormat::JsonDiagnosticShort,
            FormatError::Diagnostic { diagnostic, .. },
        ) => Some(diagnostic),
        _ => None,
    }
}

// 比较共同前缀；若只是补末尾换行，首处差异就是原文末尾。
fn first_difference(source: &str, rendered: &str) -> Option<(usize, usize)> {
    if source == rendered {
        return None;
    }
    let (mut line, mut column) = (1, 1);
    let mut after_cr = false;
    for (old, new) in source.chars().zip(rendered.chars()) {
        if old != new {
            break;
        }
        match old {
            '\n' if after_cr => {}
            '\n' | '\r' => {
                line += 1;
                column = 1;
            }
            _ => column += 1,
        }
        after_cr = old == '\r';
    }
    Some((line, column))
}

fn difference_report(
    format: OutputFormat,
    relative: &Path,
    (line, column): (usize, usize),
    check: bool,
) -> Option<String> {
    match format {
        OutputFormat::Text => Some(format!("格式差异：{}:{line}:{column}", relative.display())),
        OutputFormat::Json => {
            let payload = json!({
                "path": relative.to_string_lossy().replace('\\', "/"),
                "line": line,
                "column": column,
                "changed": true,
                "check": check,
            });
            Some(format_event("fmt-diff", payload).to_string())
        }
        OutputFormat::JsonDiagnosticShort => None,
    }
}

// 旧版脚本读取顶层字段。与全局信封共用一份载荷，避免重复发送同一事件。
fn format_event(reason: &str, payload: Value) -> Value {
    let mut event = payload.clone();
    event["event"] = json!(reason);
    event["reason"] = json!(reason);
    event["payload"] = payload;
    event
}

fn generated_directories(project: &Project, options: &GlobalArgs) -> Vec<PathBuf> {
    let cache = crate::cache::cache_root(options);
    [options.target_dir.as_deref(), Some(cache.as_path())]
        .into_iter()
        .flatten()
        .filter_map(|path| path.canonicalize().ok())
        .filter(|dir| {
            // 用户可能把输出放在包根或 src 中；别把显式选择的源码入口隐藏掉。
            !project
                .packages()
                .iter()
                .flat_map(Package::targets)
                .any(|target| target.entry().starts_with(dir))
        })
        .collect()
}

fn collect_gg(root: &Path, ignored: &[PathBuf], files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_dir() {
            let name = entry.file_name();
            if ignored.contains(&path)
                || name.to_str().is_some_and(|name| {
                    matches!(name, "target" | "vendor" | ".gugu")
                        || gugu_compiler::PackageFiles::is_vcs_directory(name)
                })
            {
                continue;
            }
            // 子包只由外层的 package 选择逻辑纳入，不能随父包递归处理。
            if path
                .join("gugu.toml")
                .try_exists()
                .map_err(|error| error.to_string())?
            {
                continue;
            }
            collect_gg(&path, ignored, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|extension| extension == "gg") {
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatter_workspace() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let write = |name: &str, source: &str| {
            let path = root.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
        };
        write(
            "gugu.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"packages/*\"]\nexclude = [\"packages/old\"]\n",
        );
        for (dir, name) in [
            ("packages/util", "util"),
            ("packages/old", "old"),
            ("standalone", "local"),
            ("packages/util/nested", "nested"),
        ] {
            write(
                &format!("{dir}/gugu.toml"),
                &format!("[package]\nname = \"{name}\"\n"),
            );
            write(&format!("{dir}/src/lib.gg"), "fn count() int = 1\n");
        }
        for name in [
            "build.gg",
            "src/main.gg",
            "src/sub/helper.gg",
            "target/skip.gg",
            "vendor/skip.gg",
            ".git/skip.gg",
        ] {
            write(name, "fn main() {}\n");
        }
        root
    }

    #[test]
    fn formatter_respects_package_and_workspace_selectors_before_scanning() {
        let dir = formatter_workspace();
        let project = Project::discover(dir.path()).unwrap();
        let selected = |package: Option<&str>, all, workspace| {
            let options = GlobalArgs {
                package: package.map(str::to_owned),
                workspace,
                ..GlobalArgs::default()
            };
            select_packages(&project, all, &options)
                .map(|packages| packages.into_iter().map(Package::name).collect::<Vec<_>>())
        };
        assert_eq!(selected(None, false, false).unwrap(), ["app"]);
        assert_eq!(selected(Some("util"), false, false).unwrap(), ["util"]);
        assert_eq!(selected(None, true, false).unwrap(), ["app", "util"]);
        assert_eq!(selected(None, false, true).unwrap(), ["app", "util"]);
        assert!(selected(Some("old"), false, false).is_err());
        assert!(selected(Some("util"), true, false).is_err());
        assert!(selected(Some("util"), false, true).is_err());
    }

    #[test]
    fn formatter_rejects_target_and_feature_filters_before_scanning() {
        use clap::Parser;

        let dir = formatter_workspace();
        let project = Project::discover(dir.path()).unwrap();
        for args in [
            &["--lib"][..],
            &["--bin"],
            &["--bin", "app"],
            &["--test", "basic"],
            &["--bench", "speed"],
            &["--example", "demo"],
            &["--all-targets"],
            &["--features", "extra"],
            &["--all-features"],
            &["--no-default-features"],
        ] {
            let cli =
                crate::Cli::try_parse_from(["gugu", "fmt"].into_iter().chain(args.iter().copied()))
                    .unwrap();
            for all in [false, true] {
                let error = select_packages(&project, all, &cli.global).unwrap_err();
                assert!(error.contains(args[0]), "{args:?}: {error}");
            }
        }
    }

    #[test]
    fn formatter_requires_an_explicit_selection_at_a_virtual_root() {
        let dir = formatter_workspace();
        fs::write(
            dir.path().join("gugu.toml"),
            "[workspace]\nmembers = [\"packages/util\"]\ndefault-members = [\"packages/util\"]\n",
        )
        .unwrap();
        let project = Project::discover(dir.path()).unwrap();
        let mut options = GlobalArgs::default();
        assert!(select_packages(&project, false, &options).is_err());
        options.package = Some("util".to_owned());
        assert_eq!(
            select_packages(&project, false, &options).unwrap()[0].name(),
            "util"
        );
    }

    #[test]
    fn package_sources_stop_at_nested_manifests() {
        let root = formatter_workspace();
        let project = Project::discover(root.path()).unwrap();
        let sources = |dir: &Path| {
            let mut files = Vec::new();
            collect_gg(dir, &[], &mut files).unwrap();
            files.sort();
            files
        };
        let workspace = project.workspace().root();
        let mut expected = vec![
            workspace.join("build.gg"),
            workspace.join("src/main.gg"),
            workspace.join("src/sub/helper.gg"),
        ];
        assert_eq!(sources(project.current_package().unwrap().root()), expected);
        expected.push(workspace.join("packages/util/src/lib.gg"));
        let all = project
            .packages()
            .iter()
            .flat_map(|package| sources(package.root()))
            .collect::<Vec<_>>();
        assert_eq!(all, expected);
    }

    #[test]
    fn formatter_ignores_only_effective_generated_paths_and_vcs_directories() {
        let dir = formatter_workspace();
        let project = Project::discover(dir.path()).unwrap();
        let root = project.workspace().root();
        for relative in [
            ".gugu/skip.gg",
            "out/skip.gg",
            "cache/skip.gg",
            "src/.jj/skip.gg",
            ".hg/skip.gg",
            "docs/.svn/skip.gg",
            "CVS/skip.gg",
            "src/out/keep.gg",
            "out-old/keep.gg",
        ] {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let options = GlobalArgs {
            cache_dir: Some(root.join("cache")),
            target_dir: Some(root.join("src/../out")),
            ..GlobalArgs::default()
        };
        let mut files = Vec::new();
        collect_gg(root, &generated_directories(&project, &options), &mut files).unwrap();
        files.sort();
        assert_eq!(
            files,
            [
                "build.gg",
                "out-old/keep.gg",
                "src/main.gg",
                "src/out/keep.gg",
                "src/sub/helper.gg"
            ]
            .map(|p| root.join(p))
        );
        let overlap = GlobalArgs {
            target_dir: Some(root.join("src")),
            ..options
        };
        assert!(!generated_directories(&project, &overlap).contains(&root.join("src")));
    }

    #[test]
    fn writeback_checks_all_selected_files_before_the_first_replacement() {
        let workspace = formatter_workspace();
        let root = workspace.path();
        let files = [
            root.join("src/main.gg"),
            root.join("packages/util/src/lib.gg"),
        ];
        let options = GlobalArgs {
            format: Some(OutputFormat::JsonDiagnosticShort),
            ..GlobalArgs::default()
        };
        let first = "fn main() {}";
        fs::write(&files[0], first).unwrap();
        for invalid in [b"fn broken( {".as_slice(), b"\xff"] {
            fs::write(&files[1], invalid).unwrap();
            assert!(format_files(&files, root, false, &options).is_err());
            assert_eq!(fs::read_to_string(&files[0]).unwrap(), first);
            assert_eq!(fs::read(&files[1]).unwrap(), invalid);
        }
        fs::write(&files[1], "fn count() int = 1").unwrap();
        assert!(format_files(&files, root, true, &options).unwrap());
        assert_eq!(fs::read_to_string(&files[0]).unwrap(), first);
        assert!(format_files(&files, root, false, &options).unwrap());
        assert_eq!(fs::read_to_string(&files[0]).unwrap(), "fn main() {}\n");
        assert_eq!(
            fs::read_to_string(&files[1]).unwrap(),
            "fn count() int = 1\n"
        );
        assert!(!format_files(&files, root, true, &options).unwrap());
    }

    #[test]
    fn writeback_keeps_an_edit_saved_after_preflight() {
        let dir = formatter_workspace();
        let path = dir.path().join("src/main.gg");
        fs::write(&path, "fn main() {}").unwrap();
        let edit = plan_edit(&path, dir.path(), &GlobalArgs::default())
            .unwrap()
            .unwrap();
        let saved = "fn main() { /* saved */ }\n";
        fs::write(&path, saved).unwrap();
        let entries = || fs::read_dir(path.parent().unwrap()).unwrap().count();
        let before = entries();
        assert!(edit.apply(OutputFormat::JsonDiagnosticShort).is_err());
        assert_eq!(entries(), before, "跳过写回后应清理临时文件");
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
    }

    #[cfg(unix)]
    #[test]
    fn writeback_preserves_source_mode_and_skips_unchanged_files() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let path = root.join("main.gg");
        let options = GlobalArgs {
            format: Some(OutputFormat::JsonDiagnosticShort),
            ..GlobalArgs::default()
        };
        for mode in [0o600, 0o640, 0o750] {
            fs::write(&path, "fn main() {}").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let before = fs::metadata(&path).unwrap();
            let files = std::slice::from_ref(&path);
            assert!(format_files(files, root, true, &options).unwrap());
            assert_eq!(fs::metadata(&path).unwrap().ino(), before.ino());
            assert!(format_files(files, root, false, &options).unwrap());
            assert!(fs::read_to_string(&path).unwrap().ends_with('\n'));
            let after = fs::metadata(&path).unwrap();
            assert_eq!(after.mode() & 0o777, mode);
            assert!(!format_files(files, root, false, &options).unwrap());
            assert_eq!(fs::metadata(&path).unwrap().ino(), after.ino());
            assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        }
    }

    #[test]
    fn source_read_errors_identify_the_workspace_file() {
        let root = tempfile::tempdir().unwrap();
        let relative = Path::new("packages/demo/src/main.gg");
        let missing = read_source(&root.path().join(relative), relative).unwrap_err();
        assert!(missing.contains("packages/demo/src/main.gg"), "{missing}");
        assert!(!missing.contains(&root.path().display().to_string()));
        let write = source_io_error(relative, "写回", std::io::Error::other("busy"));
        assert_eq!(write, "写回源文件 `packages/demo/src/main.gg` 失败：busy");
    }

    #[test]
    fn source_read_errors_report_the_original_byte_offset() {
        let root = tempfile::tempdir().unwrap();
        let relative = Path::new("packages/demo/src/坏文件.gg");
        let path = root.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for (bytes, offset) in [
            (b"\xff".as_slice(), 0),
            (b"\xe6\xa9\x98\xff", 3),
            (b"ok\r\n\xe2\x82", 4),
        ] {
            fs::write(&path, bytes).unwrap();
            let message = read_source(&path, relative).unwrap_err();
            assert!(message.contains("packages/demo/src/坏文件.gg"), "{message}");
            assert!(message.contains("UTF-8"), "{message}");
            assert!(message.contains(&format!("字节 {offset}")), "{message}");
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        fs::write(&path, "//! 橘子\r\nfn main() {}\r\n").unwrap();
        assert_eq!(
            read_source(&path, relative).unwrap(),
            "//! 橘子\r\nfn main() {}\r\n"
        );
    }

    #[test]
    fn machine_format_errors_preserve_compiler_codes_and_source_positions() {
        for (source, code, line, column) in [
            ("fn main( {\n", "E0020", 1, 10),
            ("fn main() {\n    let n=00\n}\n", "E0012", 2, 11),
            ("fn main() {\n    let s = \"橘子\" + )\n}\n", "E0020", 2, 20),
        ] {
            let error = format_source("src/main.gg", source).unwrap_err();
            assert!(machine_diagnostic(OutputFormat::Text, &error).is_none());
            for format in [OutputFormat::Json, OutputFormat::JsonDiagnosticShort] {
                let diagnostic = machine_diagnostic(format, &error).expect("保留编译诊断");
                let span = diagnostic.span().expect("诊断有源码位置");
                assert_eq!(diagnostic.code().to_string(), code);
                assert_eq!(span.path(), Path::new("src/main.gg"));
                assert_eq!((span.line(), span.column()), (line, column));
            }
        }
        let error = FormatError::Source("文件编码错误".to_owned());
        assert!(machine_diagnostic(OutputFormat::Json, &error).is_none());
        assert!(machine_diagnostic(OutputFormat::JsonDiagnosticShort, &error).is_none());
    }

    #[test]
    fn first_difference_uses_original_scalar_positions_and_eof() {
        for (before, after, expected) in [
            ("", "", None),
            ("abc\n", "abc\n", None),
            ("", "\n", Some((1, 1))),
            ("橘子🍊", "橘子🍊\n", Some((1, 4))),
            ("a\n\t中=x", "a\n\t中 = x", Some((2, 3))),
            ("a\r\nb", "a\nb", Some((1, 2))),
            ("a\r\nb", "a\r\nb\n", Some((2, 2))),
            ("a\rb", "a\rc", Some((2, 1))),
            ("a\n\n", "a\n", Some((2, 1))),
        ] {
            assert_eq!(first_difference(before, after), expected, "{before:?}");
        }
    }

    #[test]
    fn formatter_reports_one_difference_in_the_selected_channel() {
        let path = Path::new("src/main.gg");
        let report = |format| difference_report(format, path, (2, 21), true);
        assert_eq!(
            report(OutputFormat::Text).as_deref(),
            Some("格式差异：src/main.gg:2:21")
        );
        assert_eq!(report(OutputFormat::JsonDiagnosticShort), None);
        let line = report(OutputFormat::Json).unwrap();
        let diff: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(diff["reason"], "fmt-diff");
        assert_eq!(diff["event"], diff["reason"]);
        assert_eq!(diff["path"], "src/main.gg");
        assert_eq!(
            diff["payload"],
            json!({
                "path": "src/main.gg", "line": 2, "column": 21, "changed": true, "check": true,
            })
        );
        let result = format_event("fmt-result", json!({"changed": false, "check": true}));
        assert_eq!(result["reason"], "fmt-result");
        assert_eq!(result["event"], result["reason"]);
        assert_eq!(result["check"], true);
        assert_eq!(result["changed"], false);
        assert_eq!(result["payload"], json!({"changed": false, "check": true}));
    }
}
