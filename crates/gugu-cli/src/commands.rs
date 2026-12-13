//! 其余子命令的端到端编排。
//!
//! 所有命令复用与 `build` 相同的项目发现、锁解析、build task、
//! 权限门与物化路径；退出码遵循规范：0 成功、1 目标操作失败、
//! 2 用法错误、101 内部错误。

use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
};

use gugu_compiler::{
    Compiler, DependencyInput, EMBEDDED_ARTIFACTS, LockGraph, Package, Project, Target, TargetKind,
    TargetName, TargetSelection,
};
use serde_json::json;

use crate::{
    Command, GlobalArgs, RootResolution, RunDomain, compile_package, materialize,
    output::{OutputFormat, emit_cli_error},
    resolve_project_lock,
};

pub(crate) fn dispatch(command: &Command, options: &GlobalArgs) -> i32 {
    if let Err(message) = crate::registry_cmds::validate_mode(command, options.offline) {
        return fail(format_of(options), 2, message);
    }
    match command {
        Command::New { path } => run_new(path, options),
        Command::Init => run_init(options),
        Command::Run { target_name, args } => run_run(target_name.as_deref(), args, options),
        Command::Test { args } => run_test_or_bench(true, args, options),
        Command::Bench { args } => run_test_or_bench(false, args, options),
        Command::Add {
            package_name,
            dev,
            build,
            default_features,
            optional,
            path,
            git,
            rev,
            branch,
            tag,
        } => crate::package_cmds::run_add(
            package_name,
            *dev,
            *build,
            *default_features,
            *optional,
            path.as_deref(),
            git.as_deref(),
            rev.as_deref(),
            branch.as_deref(),
            tag.as_deref(),
            options,
        ),
        Command::Remove {
            package_name,
            normal,
            dev,
            build,
        } => crate::package_cmds::run_remove(package_name, *normal, *dev, *build, options),
        Command::Update { precise } => crate::package_cmds::run_update(precise.as_deref(), options),
        Command::Tree {
            depth,
            duplicates,
            invert,
        } => crate::package_cmds::run_tree(*depth, *duplicates, invert.as_deref(), options),
        Command::Vendor => crate::package_cmds::run_vendor(options),
        Command::Package { list } => crate::package_cmds::run_package(*list, options),
        Command::Publish {
            dry_run,
            registry,
            sign,
        } => crate::registry_cmds::run_publish(
            *dry_run,
            registry.as_deref(),
            sign.as_deref(),
            options,
        ),
        Command::Yank {
            package_name,
            version,
            undo,
        } => crate::registry_cmds::run_yank(package_name, version, *undo, options),
        Command::Login {
            registry,
            token_stdin,
        } => crate::package_cmds::run_login(registry, *token_stdin, options),
        Command::Explain { code } => crate::package_cmds::run_explain(code, options),
        _ => unreachable!("dispatch 只接收未在 execute 提前分支的命令"),
    }
}

pub(crate) fn format_of(options: &GlobalArgs) -> OutputFormat {
    options.format.unwrap_or_default()
}

pub(crate) fn fail(format: OutputFormat, code: i32, message: impl std::fmt::Display) -> i32 {
    emit_cli_error(format, &message.to_string());
    code
}

// ---------------------------------------------------------------------------
// new / init
// ---------------------------------------------------------------------------

/// 目录名转合法 package 名：小写字母、数字、`-`（与清单校验一致，不允许下划线）。
fn package_name_from(path: &Path) -> Option<String> {
    let base = path.file_name()?.to_str()?;
    let name: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let mut name = name.trim_matches('-').to_owned();
    // 清单校验要求 name <= 64 字节；截断后重新去掉尾部 `-`。
    if name.len() > 64 {
        name.truncate(64);
        name = name.trim_end_matches('-').to_owned();
    }
    if name.is_empty() || name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(name)
}

/// 以 create_new 语义写文件：目标已存在（含符号链接）时不覆盖，返回 false。
fn write_new(path: &Path, body: &str) -> Result<bool, String> {
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(body.as_bytes())
                .map_err(|e| format!("写入 `{}` 失败：{e}", path.display()))?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(format!("写入 `{}` 失败：{e}", path.display())),
    }
}

/// 写入前先校验骨架类型；纯工作区没有 package 名。
fn scaffold_package_name(dir: &Path, options: &GlobalArgs) -> Result<Option<String>, String> {
    if options.workspace {
        if options.lib || options.bin.is_some() {
            return Err("`--workspace` 不能与 `--lib` 或 `--bin` 同用".to_owned());
        }
        return Ok(None);
    }
    if matches!(options.bin, Some(Some(_))) {
        return Err("`new` 和 `init` 的 `--bin` 不接收目标名".to_owned());
    }
    let name = package_name_from(dir)
        .ok_or_else(|| format!("无法从目录名推导合法 package 名：`{}`", dir.display()))?;
    if name == "std" {
        return Err("package 名 `std` 是保留名称，请使用其他目录名".to_owned());
    }
    Ok(Some(name))
}

/// 生成 package 骨架（`--bin`/`--lib`/`--workspace`）。
fn scaffold(dir: &Path, options: &GlobalArgs) -> Result<Vec<PathBuf>, String> {
    let mut written = Vec::new();
    let Some(name) = scaffold_package_name(dir, options)? else {
        fs::create_dir_all(dir).map_err(|e| format!("创建 `{}` 失败：{e}", dir.display()))?;
        let manifest = dir.join("gugu.toml");
        // `*` 也匹配 Git 元数据、本地配置和构建输出目录。
        write_new(
            &manifest,
            "# Gugu workspace\n[workspace]\nmembers = [\"*\"]\nexclude = [\"target\", \"vendor\", \".*\"]\n",
        )?;
        written.push(manifest);
        return Ok(written);
    };
    let src = dir.join("src");
    fs::create_dir_all(&src).map_err(|e| format!("创建 `{}` 失败：{e}", src.display()))?;
    let manifest = dir.join("gugu.toml");
    write_new(
        &manifest,
        &format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\n"),
    )?;
    written.push(manifest);
    let (entry, body) = if options.lib {
        (
            src.join("lib.gg"),
            "//! 示例库。\n/// 返回示例值 42。\npub fn answer() int {\n    return 42\n}\n",
        )
    } else {
        (src.join("main.gg"), "fn main() {}\n")
    };
    // init 进已有源码的目录时不覆盖入口；占位符号链接同样不穿透。
    if write_new(&entry, body)? {
        written.push(entry);
    }
    Ok(written)
}

fn scaffold_report(format: OutputFormat, created: &[PathBuf]) -> Vec<String> {
    match format {
        OutputFormat::Text => created
            .iter()
            .map(|file| format!("created {}", file.display()))
            .collect(),
        OutputFormat::Json => {
            // 保留 new 已有的顶层字段，与标准信封共用一条记录。
            let (kind, result) = ("scaffold", "ok");
            vec![
                json!({
                    "reason": kind,
                    "payload": { "result": result },
                    "kind": kind,
                    "result": result,
                })
                .to_string(),
            ]
        }
        OutputFormat::JsonDiagnosticShort => Vec::new(),
    }
}

fn print_scaffold(format: OutputFormat, created: &[PathBuf]) -> i32 {
    for line in scaffold_report(format, created) {
        println!("{line}");
    }
    0
}

fn run_new(path: &Path, options: &GlobalArgs) -> i32 {
    let format = format_of(options);
    if path.exists() && path.read_dir().is_ok_and(|mut d| d.next().is_some()) {
        return fail(
            format,
            2,
            format!("目标目录已存在且非空：`{}`", path.display()),
        );
    }
    match scaffold(path, options) {
        Ok(written) => print_scaffold(format, &written),
        Err(message) => fail(format, 2, message),
    }
}

fn run_init(options: &GlobalArgs) -> i32 {
    let format = format_of(options);
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("gugu.toml").exists() {
        return fail(format, 2, "当前目录已存在 `gugu.toml`");
    }
    match scaffold(&cwd, options) {
        Ok(_) => print_scaffold(format, &[]),
        Err(message) => fail(format, 2, message),
    }
}

// ---------------------------------------------------------------------------
// 项目装载（run / test / bench / tree / vendor / update 共用）
// ---------------------------------------------------------------------------

pub(crate) struct ProjectContext {
    pub(crate) project: Project,
    pub(crate) lock: LockGraph,
    pub(crate) inputs: Vec<DependencyInput>,
}

pub(crate) fn discover(options: &GlobalArgs) -> Result<(Project, Vec<Package>), i32> {
    let format = format_of(options);
    let start = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let project = Project::discover(start).map_err(|error| fail(format, 2, error.to_string()))?;
    let selected: Vec<Package> = project
        .select_packages(options.package.as_deref(), options.workspace)
        .map_err(|error| fail(format, 2, error.to_string()))?
        .into_iter()
        .cloned()
        .collect();
    Ok((project, selected))
}

pub(crate) fn load_project(
    options: &GlobalArgs,
    target: TargetName,
    refresh: bool,
) -> Result<(ProjectContext, Vec<Package>), i32> {
    let format = format_of(options);
    let (project, packages) = discover(options)?;
    let refs = packages.iter().collect::<Vec<_>>();
    let (lock, inputs) =
        resolve_project_lock(&project, &refs, options, target, format, refresh).map_err(|()| 2)?;
    Ok((
        ProjectContext {
            project,
            lock,
            inputs,
        },
        packages,
    ))
}

pub(crate) fn parse_target_or_exit(options: &GlobalArgs) -> Result<TargetName, i32> {
    let format = format_of(options);
    match options.target.as_deref() {
        Some(name) => TargetName::parse(name).map_err(|e| fail(format, 2, e.to_string())),
        None => TargetName::host().ok_or_else(|| fail(format, 2, "当前宿主不是已登记的 Gugu 目标")),
    }
}

fn host_only(options: &GlobalArgs, target: TargetName) -> Result<(), i32> {
    let host = TargetName::host();
    if Some(target) == host {
        return Ok(());
    }
    Err(fail(
        format_of(options),
        2,
        format!("可执行子命令只能在宿主目标上运行，`{target}` 不是宿主"),
    ))
}

// ---------------------------------------------------------------------------
// run / test / bench：编译 + 执行
// ---------------------------------------------------------------------------

/// 运行编译完成的 image 并透传退出码。
fn spawn_image(path: &Path, args: &[OsString], format: OutputFormat) -> i32 {
    // test/bench 域下 lib target 的产物也是可执行镜像，但物化按 Lib 权限写盘，
    // 执行前在此补执行位。
    if materialize::make_executable(path, format).is_err() {
        return 1;
    }
    let status = std::process::Command::new(path)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();
    match status {
        Ok(status) => {
            if !status.success() {
                emit_cli_error(format, &format!("执行 `{}` 失败：{status}", path.display()));
            }
            status.code().unwrap_or(1)
        }
        Err(error) => fail(
            format,
            1,
            format!("执行 `{}` 失败：{error}", path.display()),
        ),
    }
}

fn merge_exit_codes(current: i32, next: i32) -> i32 {
    if current == 0 { next } else { current }
}

/// 编译选定 target 集并逐个执行产物；保留首个失败退出码。
#[expect(clippy::too_many_arguments, reason = "编排需要完整的编译与执行上下文")]
fn compile_and_exec(
    context: &ProjectContext,
    packages: &[Package],
    options: &GlobalArgs,
    target: TargetName,
    selection: &TargetSelection,
    domain: RunDomain,
    exec_kinds: &[TargetKind],
    args: &[OsString],
    mut emit_report: impl FnMut(&str),
) -> i32 {
    let format = format_of(options);
    let root = context.project.workspace().root().to_path_buf();
    let target_root = options
        .target_dir
        .clone()
        .unwrap_or_else(|| root.join("target"));
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let mut written = BTreeSet::new();
    let mut exit_code = 0;
    let mut executed = false;
    for package in packages {
        let resolved = RootResolution::new(&context.lock, &root, package, options, domain);
        let selected = match resolved.targets(selection) {
            Ok(selected) => selected,
            Err(error) => {
                // 收集式选择（test/bench 全量、--all-targets、--lib）在工作区里
                // 允许成员没有对应 target；显式名或单 target 选择（run）必须报错。
                let collective = matches!(
                    selection,
                    TargetSelection::All
                        | TargetSelection::Lib
                        | TargetSelection::Test(None)
                        | TargetSelection::Bench(None)
                        | TargetSelection::Example(None)
                );
                if collective
                    && matches!(error, gugu_compiler::ProjectError::TargetSelection { .. })
                    && exec_kinds.iter().all(|kind| {
                        package.targets().iter().all(|target| {
                            target.kind() != *kind
                                || !target.features_enabled(resolved.features(*kind))
                        })
                    })
                {
                    continue;
                }
                return fail(format, 2, error.to_string());
            }
        };
        if selected.is_empty() {
            continue;
        }
        let compiled = compile_package(
            &root,
            package,
            options,
            target,
            false,
            &compiler,
            &context.lock,
            &context.inputs,
            format,
            &mut written,
            selection,
            domain,
        );
        let compile_code = match compiled {
            Ok(code) => code,
            Err(()) => return 2,
        };
        if compile_code != 0 {
            return compile_code;
        }
        for package_target in selected {
            if !exec_kinds.contains(&package_target.kind()) {
                continue;
            }
            // 重新编译结果不在此缓存；artifact_path 只按命名规则推导路径。
            let Some(path) = materialize::artifact_path(&target_root, target, package_target)
            else {
                continue;
            };
            if !path.is_file() {
                return fail(
                    format,
                    1,
                    format!("期望的可执行产物不存在：`{}`", path.display()),
                );
            }
            let child = spawn_image(&path, args, format);
            executed = true;
            exit_code = merge_exit_codes(exit_code, child);
        }
    }
    if !executed && let Some(report) = crate::output::empty_suite_report(domain, format) {
        emit_report(&report);
    }
    exit_code
}

fn default_run_name(package: &Package) -> Option<String> {
    let text = fs::read_to_string(package.manifest()).ok()?;
    let value: toml::Value = toml::from_str(&text).ok()?;
    value
        .get("package")?
        .get("default-run")?
        .as_str()
        .map(str::to_owned)
}

/// 解析 run 的 bin：显式参数 > `--bin` > default-run > 唯一 bin。
fn resolve_run_name(
    package: &Package,
    positional: Option<&str>,
    options: &GlobalArgs,
) -> Result<String, String> {
    if let Some(name) = positional {
        return Ok(name.to_owned());
    }
    if let Some(Some(name)) = &options.bin {
        return Ok(name.clone());
    }
    let bins: Vec<&Target> = package
        .targets()
        .iter()
        .filter(|target| target.kind() == TargetKind::Bin)
        .collect();
    if let Some(name) = default_run_name(package) {
        if bins.iter().any(|target| target.name() == name) {
            return Ok(name);
        }
        return Err(format!("default-run `{name}` 不是已发现的 bin target"));
    }
    match bins.len() {
        1 => Ok(bins[0].name().to_owned()),
        0 => Err(format!(
            "package `{}` 没有 bin target",
            package.package_name()
        )),
        _ => Err(format!(
            "package `{}` 有多个 bin target，请用 `gugu run <name>` 指定",
            package.package_name()
        )),
    }
}

fn run_run(positional: Option<&str>, args: &[OsString], options: &GlobalArgs) -> i32 {
    let format = format_of(options);
    let target = match parse_target_or_exit(options) {
        Ok(target) => target,
        Err(code) => return code,
    };
    if let Err(code) = host_only(options, target) {
        return code;
    }
    let (context, packages) = match load_project(options, target, false) {
        Ok(value) => value,
        Err(code) => return code,
    };
    if packages.len() != 1 {
        return fail(
            format,
            2,
            "gugu run 需要唯一 package；workspace 请用 -p 指定",
        );
    }
    let (selection, kind) = match run_target_selection(&packages[0], positional, options) {
        Ok(selected) => selected,
        Err(message) => return fail(format, 2, message),
    };
    compile_and_exec(
        &context,
        &packages,
        options,
        target,
        &selection,
        RunDomain::Default,
        &[kind],
        args,
        |report| println!("{report}"),
    )
}

fn run_target_selection(
    package: &Package,
    positional: Option<&str>,
    options: &GlobalArgs,
) -> Result<(TargetSelection, TargetKind), String> {
    if let Some(example) = options.example.as_deref() {
        if positional.is_some() {
            return Err("gugu run 的位置 target 与 --example 不能同时使用".to_owned());
        }
        return Ok((
            TargetSelection::Example(Some(example.to_owned())),
            TargetKind::Example,
        ));
    }
    let name = resolve_run_name(package, positional, options)?;
    Ok((TargetSelection::Bin(Some(name)), TargetKind::Bin))
}

fn run_test_or_bench(test: bool, args: &[OsString], options: &GlobalArgs) -> i32 {
    let target = match parse_target_or_exit(options) {
        Ok(target) => target,
        Err(code) => return code,
    };
    if let Err(code) = host_only(options, target) {
        return code;
    }
    let (context, packages) = match load_project(options, target, false) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let (selection, domain, kinds) = if test {
        if options.lib {
            (TargetSelection::Lib, RunDomain::Test, vec![TargetKind::Lib])
        } else if options.all_targets {
            (
                TargetSelection::All,
                RunDomain::Test,
                vec![TargetKind::Lib, TargetKind::Test],
            )
        } else {
            (
                TargetSelection::Test(options.test.clone()),
                RunDomain::Test,
                vec![TargetKind::Lib, TargetKind::Test],
            )
        }
    } else if options.lib {
        (
            TargetSelection::Lib,
            RunDomain::Bench,
            vec![TargetKind::Lib],
        )
    } else if options.all_targets {
        (
            TargetSelection::All,
            RunDomain::Bench,
            vec![TargetKind::Lib, TargetKind::Test, TargetKind::Bench],
        )
    } else {
        (
            TargetSelection::Bench(options.bench.clone()),
            RunDomain::Bench,
            vec![TargetKind::Lib, TargetKind::Test, TargetKind::Bench],
        )
    };
    compile_and_exec(
        &context,
        &packages,
        options,
        target,
        &selection,
        domain,
        &kinds,
        args,
        |report| println!("{report}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_result_preserves_the_first_failure_including_windows_exceptions() {
        let access_violation = 0xc0000005_u32 as i32;
        for (codes, expected) in [
            ([0, 0, 0], 0),
            ([0, access_violation, 0], access_violation),
            ([access_violation, 1, 0], access_violation),
            ([7, access_violation, 0], 7),
        ] {
            assert_eq!(codes.into_iter().fold(0, merge_exit_codes), expected);
        }
    }

    #[test]
    fn package_name_sanitizes_dir_basename() {
        assert_eq!(
            package_name_from(Path::new("/tmp/hello-world")),
            Some("hello-world".to_owned())
        );
        assert_eq!(
            package_name_from(Path::new("/tmp/My.Crate")),
            Some("my-crate".to_owned())
        );
        assert_eq!(package_name_from(Path::new("/tmp/9lives")), None);
        assert_eq!(package_name_from(Path::new("/tmp/---")), None);
    }

    fn package_with_example() -> Package {
        Package::new(
            PathBuf::from("/pkg"),
            PathBuf::from("/pkg/gugu.toml"),
            None,
            "demo".to_owned(),
            "0.1.0".to_owned(),
            Vec::new(),
            vec![Target::new(
                TargetKind::Example,
                "demo".to_owned(),
                PathBuf::from("/pkg/examples/demo.gg"),
                PathBuf::from("/pkg/examples"),
                Vec::new(),
                true,
            )],
        )
    }

    #[test]
    fn run_target_selection_honors_example() {
        let package = package_with_example();
        let options = GlobalArgs {
            example: Some("demo".to_owned()),
            ..GlobalArgs::default()
        };
        assert_eq!(
            run_target_selection(&package, None, &options),
            Ok((
                TargetSelection::Example(Some("demo".to_owned())),
                TargetKind::Example
            ))
        );
        assert!(
            run_target_selection(&package, Some("bin"), &options)
                .unwrap_err()
                .contains("不能同时使用")
        );
    }

    #[test]
    fn empty_test_and_bench_targets_emit_one_workspace_summary() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("gugu.toml"),
            "[workspace]\nmembers = [\"first\", \"second\"]\n",
        )
        .unwrap();
        for name in ["first", "second"] {
            let package = directory.path().join(name);
            fs::create_dir_all(package.join("src")).unwrap();
            fs::write(
                package.join("gugu.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\n"),
            )
            .unwrap();
            fs::write(package.join("src/main.gg"), "fn main() {}\n").unwrap();
        }
        let context = ProjectContext {
            project: Project::discover(directory.path()).unwrap(),
            lock: LockGraph {
                version: 1,
                packages: Vec::new(),
            },
            inputs: Vec::new(),
        };
        for workspace in [false, true] {
            let options = GlobalArgs {
                workspace,
                ..GlobalArgs::default()
            };
            let packages = context
                .project
                .select_packages((!workspace).then_some("first"), workspace)
                .unwrap()
                .into_iter()
                .cloned()
                .collect::<Vec<_>>();
            for (domain, selection, kinds, expected) in [
                (
                    RunDomain::Test,
                    TargetSelection::Test(None),
                    vec![TargetKind::Lib, TargetKind::Test],
                    "test result: ok. 0 passed; 0 failed; 0 ignored",
                ),
                (
                    RunDomain::Test,
                    TargetSelection::Lib,
                    vec![TargetKind::Lib],
                    "test result: ok. 0 passed; 0 failed; 0 ignored",
                ),
                (
                    RunDomain::Bench,
                    TargetSelection::Bench(None),
                    vec![TargetKind::Lib, TargetKind::Test, TargetKind::Bench],
                    "bench result: ok. 0 measured; 0 failed",
                ),
                (
                    RunDomain::Bench,
                    TargetSelection::Lib,
                    vec![TargetKind::Lib],
                    "bench result: ok. 0 measured; 0 failed",
                ),
            ] {
                let mut reports = Vec::new();
                let code = compile_and_exec(
                    &context,
                    &packages,
                    &options,
                    TargetName::X86_64Linux,
                    &selection,
                    domain,
                    &kinds,
                    &[],
                    |report| reports.push(report.to_owned()),
                );
                assert_eq!(code, 0, "{selection:?}, workspace={workspace}");
                assert_eq!(reports, [expected]);
            }
            for (domain, selection, kind) in [
                (
                    RunDomain::Test,
                    TargetSelection::Test(Some("missing".into())),
                    TargetKind::Test,
                ),
                (
                    RunDomain::Bench,
                    TargetSelection::Bench(Some("missing".into())),
                    TargetKind::Bench,
                ),
            ] {
                let code = compile_and_exec(
                    &context,
                    &packages,
                    &options,
                    TargetName::X86_64Linux,
                    &selection,
                    domain,
                    &[kind],
                    &[],
                    |_| panic!("无效目标不能报告零测试成功"),
                );
                assert_eq!(code, 2);
            }
        }
        let options = GlobalArgs {
            features: Some("missing".into()),
            ..GlobalArgs::default()
        };
        let package = context
            .project
            .select_packages(Some("first"), false)
            .unwrap()[0]
            .clone();
        assert_eq!(
            compile_and_exec(
                &context,
                &[package],
                &options,
                TargetName::X86_64Linux,
                &TargetSelection::Test(None),
                RunDomain::Test,
                &[TargetKind::Test],
                &[],
                |_| panic!("无效 feature 不能报告零测试成功"),
            ),
            2
        );
    }

    #[test]
    fn only_workspace_roots_can_skip_package_name_derivation() {
        let numeric = Path::new("123-team");
        let workspace = GlobalArgs {
            workspace: true,
            ..GlobalArgs::default()
        };
        assert_eq!(scaffold_package_name(numeric, &workspace), Ok(None));
        assert!(scaffold_package_name(numeric, &GlobalArgs::default()).is_err());
        let root = Path::new("My.Crate");
        let bin = GlobalArgs {
            bin: Some(None),
            ..GlobalArgs::default()
        };
        assert_eq!(
            scaffold_package_name(root, &bin),
            Ok(Some("my-crate".to_owned()))
        );
        for options in [
            GlobalArgs {
                lib: true,
                ..workspace.clone()
            },
            GlobalArgs {
                bin: Some(None),
                ..workspace
            },
            GlobalArgs {
                bin: Some(Some("target".to_owned())),
                ..GlobalArgs::default()
            },
        ] {
            assert!(scaffold_package_name(root, &options).is_err());
        }
    }

    #[test]
    fn workspace_scaffold_keeps_metadata_out_of_member_discovery() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join(".git")).unwrap();
        let workspace = GlobalArgs {
            workspace: true,
            ..GlobalArgs::default()
        };
        scaffold(root, &workspace).unwrap();
        scaffold(&root.join("app"), &GlobalArgs::default()).unwrap();
        for dir in [".github", ".gugu", ".vscode", "target", "vendor"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        let project = Project::discover(root).unwrap();
        let members = project.select_packages(None, true).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].name(), "app");

        // 普通子目录仍需有清单，避免误吞拼错的成员路径。
        fs::create_dir(root.join("notes")).unwrap();
        assert!(Project::discover(root).is_err());
    }

    #[test]
    fn library_scaffold_exports_a_documented_function_without_warnings() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("core");
        let options = GlobalArgs {
            lib: true,
            ..GlobalArgs::default()
        };
        scaffold(&dir, &options).unwrap();
        let entry = fs::read_to_string(dir.join("src/lib.gg")).unwrap();
        assert_eq!(
            gugu_compiler::format_source("src/lib.gg", &entry).unwrap(),
            entry
        );
        let project = Project::discover(&dir).unwrap();
        let package = project.current_package().unwrap();
        let target = package
            .targets()
            .iter()
            .find(|target| target.kind() == TargetKind::Lib)
            .unwrap();
        let request = gugu_compiler::CompileRequest::project_target(
            package,
            target,
            package.package_name(),
            TargetName::X86_64Linux,
            Vec::new(),
            Default::default(),
        );
        let output =
            Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_frontend_for_test(request);
        let diagnostics = output.diagnostics().items();
        assert!(
            output.is_success() && diagnostics.is_empty(),
            "{diagnostics:?}"
        );
        let module = output
            .docs()
            .unwrap()
            .modules
            .iter()
            .find(|module| module.path == "lib")
            .unwrap();
        assert!(!module.docs.is_empty());
        let answer = module
            .items
            .iter()
            .find(|item| item.name == "answer")
            .unwrap();
        assert_eq!(answer.kind, "function");
        assert!(answer.docs.contains("42"));
    }

    #[test]
    fn scaffold_success_preserves_text_and_emits_only_one_json_event() {
        let files = [PathBuf::from("gugu.toml"), PathBuf::from("src/lib.gg")];
        assert_eq!(
            scaffold_report(OutputFormat::Text, &files),
            ["created gugu.toml", "created src/lib.gg"]
        );
        assert!(scaffold_report(OutputFormat::Text, &[]).is_empty());
        for listing in [files.as_slice(), &[]] {
            assert!(scaffold_report(OutputFormat::JsonDiagnosticShort, listing).is_empty());
            let report = scaffold_report(OutputFormat::Json, listing);
            assert_eq!(report.len(), 1);
            let event: serde_json::Value = serde_json::from_str(&report[0]).unwrap();
            assert_eq!(event["reason"], "scaffold");
            assert_eq!(event["payload"]["result"], "ok");
            assert_eq!(event["kind"], event["reason"]);
            assert_eq!(event["result"], event["payload"]["result"]);
        }
    }

    #[test]
    fn reserved_scaffold_name_is_rejected_before_writing() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["std", "STD", "._Std-."] {
            let path = temp.path().join(name);
            let message = scaffold(&path, &GlobalArgs::default()).unwrap_err();
            assert!(message.contains("`std`"));
            assert!(!path.exists());
        }
        let dir = temp.path().join("std");
        fs::create_dir(&dir).unwrap();
        let lib = GlobalArgs {
            lib: true,
            ..GlobalArgs::default()
        };
        assert!(scaffold(&dir, &lib).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let workspace = GlobalArgs {
            workspace: true,
            ..GlobalArgs::default()
        };
        assert_eq!(scaffold(&dir, &workspace).unwrap(), [dir.join("gugu.toml")]);
    }

    #[test]
    fn scaffold_writes_bin_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("My-App");
        let written = scaffold(&dir, &GlobalArgs::default()).unwrap();
        let manifest = fs::read_to_string(dir.join("gugu.toml")).unwrap();
        assert!(manifest.contains("[package]"));
        assert!(manifest.contains("name = \"my-app\""));
        assert!(written.iter().any(|path| path.ends_with("main.gg")));
        let entry = fs::read_to_string(dir.join("src/main.gg")).unwrap();
        assert_eq!(entry, "fn main() {}\n");
        assert_eq!(
            gugu_compiler::format_source("src/main.gg", &entry).unwrap(),
            entry
        );
    }
}
