// image-plan 的 JSON 信封字段数量接近宏展开上界，显式提高递归上限；
// SharedHeap 段落追加后键数继续增长，因此上界同步调高。
#![recursion_limit = "1024"]

mod build_task;
mod cache;
mod commands;
mod config;
mod doc;
mod formatting;
mod lock_scope;
mod materialize;
mod output;
mod package_cmds;
mod registry_cmds;
mod root_resolution;

#[cfg(test)]
mod args_tests;

#[cfg(all(test, feature = "slow-tests"))]
#[path = "main_tests.rs"]
mod tests;

use clap::{ArgAction, Args, CommandFactory, FromArgMatches, Parser, Subcommand, error::ErrorKind};
use gugu_compiler::{
    CachePolicy, CompileRequest, Compiler, DependencyCache, DependencyInput, EMBEDDED_ARTIFACTS,
    LockGraph, OptimizationGoal, Package, Project, TargetKind, TargetName, TargetSelection,
    candidates_from_lock, default_cache_root, prepare_dependency_inputs,
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::{
    config::{ConfigValues, environment_flag, environment_path, environment_text, load_config},
    output::{
        ColorMode, CompilationReport, OutputFormat, emit_cli_error, parse_color, print_compilation,
    },
    root_resolution::RootResolution,
};
#[derive(Clone, Debug, Default, Args)]
pub(crate) struct GlobalArgs {
    /// 优化取向：speed（默认，-O）或 size（-Os）。
    #[arg(long, global = true, value_name = "speed|size")]
    pub(crate) opt_level: Option<OptimizationGoal>,
    /// 输出格式。
    #[arg(long, value_enum, global = true)]
    pub(crate) format: Option<OutputFormat>,
    /// 颜色输出策略。
    #[arg(long, value_enum, global = true)]
    pub(crate) color: Option<ColorMode>,
    /// 只输出错误与最终结果。
    #[arg(
        short = 'q',
        long,
        action = ArgAction::SetTrue,
        global = true,
        conflicts_with = "verbose"
    )]
    pub(crate) quiet: bool,
    /// 输出详细进度。
    #[arg(
        short = 'v',
        long,
        action = ArgAction::SetTrue,
        global = true,
        conflicts_with = "quiet"
    )]
    pub(crate) verbose: bool,
    /// 禁止工具链网络访问。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) offline: bool,
    /// 要求锁文件保持最新。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) locked: bool,
    /// 等价于 --locked --offline。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) frozen: bool,
    /// 从 workspace vendor 目录读取依赖。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) vendor: bool,
    /// 要求 registry package 使用有效签名。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) require_signature: bool,
    /// 拒绝锁图中的 yanked package。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) deny_yanked: bool,
    /// 目标名称。
    #[arg(long, global = true)]
    pub(crate) target: Option<String>,
    /// 选择 package。
    #[arg(short = 'p', long, value_name = "owner/name", global = true)]
    pub(crate) package: Option<String>,
    /// 选择整个 workspace。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) workspace: bool,
    /// 选择 lib target。
    #[arg(
        long,
        action = ArgAction::SetTrue,
        global = true,
        conflicts_with_all = ["bin", "test", "bench", "example", "all_targets"]
    )]
    pub(crate) lib: bool,
    /// 选择 bin target；在 new/init 中表示创建 bin package。
    #[arg(
        long,
        value_name = "name",
        num_args = 0..=1,
        default_missing_value = "",
        global = true,
        conflicts_with_all = ["lib", "test", "bench", "example", "all_targets"]
    )]
    pub(crate) bin: Option<Option<String>>,
    /// 选择 test target。
    #[arg(
        long,
        global = true,
        conflicts_with_all = ["lib", "bin", "bench", "example", "all_targets"]
    )]
    pub(crate) test: Option<String>,
    /// 选择 bench target。
    #[arg(
        long,
        global = true,
        conflicts_with_all = ["lib", "bin", "test", "example", "all_targets"]
    )]
    pub(crate) bench: Option<String>,
    /// 选择 example target。
    #[arg(
        long,
        global = true,
        conflicts_with_all = ["lib", "bin", "test", "bench", "all_targets"]
    )]
    pub(crate) example: Option<String>,
    /// 选择所有 target。
    #[arg(
        long,
        action = ArgAction::SetTrue,
        global = true,
        conflicts_with_all = ["lib", "bin", "test", "bench", "example"]
    )]
    pub(crate) all_targets: bool,
    /// 启用逗号分隔的 feature。
    #[arg(long, global = true, conflicts_with = "all_features")]
    pub(crate) features: Option<String>,
    /// 禁用默认 feature。
    #[arg(
        long,
        action = ArgAction::SetTrue,
        global = true,
        conflicts_with = "all_features"
    )]
    pub(crate) no_default_features: bool,
    /// 启用全部 feature。
    #[arg(
        long,
        action = ArgAction::SetTrue,
        global = true,
        conflicts_with_all = ["features", "no_default_features"]
    )]
    pub(crate) all_features: bool,
    /// 对最终镜像执行 strip。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) strip: bool,
    /// 启用 build.gg 权限门。
    #[arg(long, action = ArgAction::SetTrue, global = true)]
    pub(crate) permission: bool,
    /// 允许 build.gg 执行全部操作。
    #[arg(short = 'A', action = ArgAction::SetTrue, global = true)]
    pub(crate) allow_all: bool,
    /// 预授权读路径。
    #[arg(long, action = ArgAction::Append, global = true)]
    pub(crate) read_allows: Vec<PathBuf>,
    /// 预授权写路径。
    #[arg(long, action = ArgAction::Append, global = true)]
    pub(crate) write_allows: Vec<PathBuf>,
    /// 预授权环境变量。
    #[arg(long, action = ArgAction::Append, global = true)]
    pub(crate) env_allows: Vec<String>,
    /// 预授权网络主机。
    #[arg(long, action = ArgAction::Append, global = true)]
    pub(crate) net_allows: Vec<String>,
    /// 预授权进程执行路径。
    #[arg(long, action = ArgAction::Append, global = true)]
    pub(crate) run_allows: Vec<String>,
    /// 追加配置文件。
    #[arg(long, action = ArgAction::Append, global = true)]
    pub(crate) config: Vec<PathBuf>,
    /// 覆盖缓存目录。
    #[arg(long, global = true)]
    pub(crate) cache_dir: Option<PathBuf>,
    /// 覆盖 target 目录。
    #[arg(long, global = true)]
    pub(crate) target_dir: Option<PathBuf>,
    /// 编译器内部开发开关；正式 CLI 未启用 `GUGU_INTERNAL_OPTIONS=1` 时拒绝。
    #[arg(short = 'Z', value_name = "FLAG", action = ArgAction::Append, global = true)]
    pub(crate) z: Vec<String>,
}

#[derive(Debug, Parser)]
#[command(
    name = "gugu",
    version,
    about = "Gugu 编译器 bootstrap",
    disable_help_subcommand = true,
    disable_version_flag = true
)]
struct Cli {
    #[command(flatten)]
    global: GlobalArgs,
    /// 打印版本信息并退出。
    #[arg(long = "version", action = ArgAction::SetTrue)]
    version_flag: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

// 保留不兼容参数的解析与诊断，只从对应子命令的帮助中移除。
fn hide_options(mut command: clap::Command, ids: &[&str]) -> clap::Command {
    for &id in ids {
        command = command.mut_arg(id, |arg| arg.hide(true));
    }
    command
}

fn execution_options(command: clap::Command) -> clap::Command {
    match command.get_name() {
        "run" => hide_options(command, &["lib", "test", "bench", "all_targets"])
            .mut_arg("bin", |arg| {
                arg.help("选择要运行的 bin target，可省略名称。")
            }),
        "test" => hide_options(command, &["bin", "bench", "example"])
            .mut_arg("all_targets", |arg| {
                arg.help("编译所有 target，只运行库和 test 的测试。")
            }),
        "bench" => hide_options(command, &["bin", "example"])
            .mut_arg("test", |arg| arg.help("只运行指定 test target 中的基准。"))
            .mut_arg("all_targets", |arg| {
                arg.help("编译所有 target，只运行库、test 和 bench 的基准。")
            }),
        _ => command,
    }
}

fn doc_options(command: clap::Command) -> clap::Command {
    hide_options(command, &["test", "bench", "example", "all_targets"])
        .mut_arg("lib", |arg| arg.help("只生成所选包的库文档。"))
        .mut_arg("bin", |arg| {
            arg.help("生成指定 bin 的文档；省略名称时须有唯一可用的 bin。")
        })
}

// 骨架命令和 fmt 都不按已有的目标或特性筛选源码。
fn package_options(command: clap::Command) -> clap::Command {
    let command = hide_options(
        command,
        &[
            "test",
            "bench",
            "example",
            "all_targets",
            "features",
            "no_default_features",
            "all_features",
        ],
    );
    if command.get_name() == "fmt" {
        return hide_options(command, &["lib", "bin"]);
    }
    // 骨架命令复用 --bin 指定包类型，不能吞掉 new 的路径。
    command
        .mut_arg("package", |arg| arg.hide(true))
        .mut_arg("bin", |arg| {
            arg.num_args(0)
                .value_name(None)
                .help("创建可执行包（默认），不接收目标名。")
        })
        .mut_arg("lib", |arg| arg.help("创建库包。"))
        .mut_arg("workspace", |arg| {
            arg.help("创建工作区根目录，不能与 --lib 或 --bin 同用。")
        })
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// 创建新 package 或 workspace。
    #[command(defer = package_options)]
    New { path: PathBuf },
    /// 在当前目录初始化 package 或 workspace。
    #[command(defer = package_options)]
    Init,
    /// 编译一个单文件入口或空 package。
    Build { file: Option<PathBuf> },
    /// 执行编译检查但不准备镜像计划。
    Check { file: Option<PathBuf> },
    /// 编译并运行 bin target；--example <name> 运行指定示例。
    #[command(defer = execution_options)]
    Run {
        #[arg(value_name = "target")]
        target_name: Option<String>,
        /// `--` 后原样传给程序的实参。
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    /// 运行测试，可用 --lib、--test <name> 或 --all-targets。
    #[command(defer = execution_options)]
    Test {
        /// 名称筛选词。用 `--` 分隔运行器选项，如 `-- --list` 或 `-- --exact basic.advances`。
        /// `--ignored` 只运行忽略用例；`--include-ignored` 连同普通用例一起运行。
        args: Vec<OsString>,
    },
    /// 运行基准，可用 --lib、--test <name>、--bench <name> 或 --all-targets。
    #[command(defer = execution_options)]
    Bench {
        /// 内建运行器用 `-- --list` 只列出，`-- --exact lib.measured` 按完整身份筛选。
        args: Vec<OsString>,
    },
    /// 默认格式化当前包；-p 选择成员，--all 或 --workspace 选择全部成员。
    #[command(defer = package_options)]
    Fmt {
        /// 只检查，不写回；发现格式差异时退出码为 1。
        #[arg(long)]
        check: bool,
        /// 处理工作区的全部成员，可与 --check 同用。
        #[arg(long)]
        all: bool,
    },
    /// 生成 API 文档，默认入口为 target/doc/index.html。
    #[command(defer = doc_options)]
    Doc {
        /// 生成后用系统浏览器打开文档总览。
        #[arg(long)]
        open: bool,
        /// 只为所选包生成文档，不额外生成依赖包页面。
        #[arg(long)]
        no_deps: bool,
    },
    /// 默认删除构建目录（通常是工作区的 target/，可由 --target-dir 覆盖）。
    Clean {
        /// 清理编译缓存。可与 --registry 合用，保留构建目录。
        #[arg(long)]
        cache: bool,
        /// 清理 registry 依赖缓存，保留 path 和 Git 来源的依赖条目。
        #[arg(long)]
        registry: bool,
        /// 删除构建目录，同时清理编译缓存和 registry 依赖缓存。
        #[arg(long)]
        all: bool,
    },
    /// 把依赖写入 gugu.toml，使用 --features 指定依赖的 feature。
    Add {
        /// 依赖名，可用 name@version 指定约束；--path 和 --git 也保留此约束。
        #[arg(value_name = "package")]
        package_name: String,
        /// 写入 [test-dependencies]。
        #[arg(long)]
        dev: bool,
        /// 写入 [build.dependencies]。
        #[arg(long)]
        build: bool,
        /// 显式启用依赖的默认 feature，与 --no-default-features 互斥。
        #[arg(long)]
        default_features: bool,
        /// 标记为可选依赖。
        #[arg(long)]
        optional: bool,
        /// 使用本地相对路径，与 --git 互斥。
        #[arg(long)]
        path: Option<PathBuf>,
        /// 使用 Git 仓库，最多指定一个提交、分支或标签。
        #[arg(long)]
        git: Option<String>,
        /// 指定 Git 提交，必须和 --git 一起使用。
        #[arg(long)]
        rev: Option<String>,
        /// 指定 Git 分支，必须和 --git 一起使用。
        #[arg(long)]
        branch: Option<String>,
        /// 指定 Git 标签，必须和 --git 一起使用。
        #[arg(long)]
        tag: Option<String>,
    },
    /// 移除依赖。默认移除普通、测试和构建表中的同名条目。
    Remove {
        /// 清单中使用的依赖名或别名。
        #[arg(value_name = "package")]
        package_name: String,
        /// 只移除 [dependencies] 中的条目。
        #[arg(long, conflicts_with_all = ["dev", "build"])]
        normal: bool,
        /// 只移除 [test-dependencies] 中的条目。
        #[arg(long, conflicts_with = "build")]
        dev: bool,
        /// 只移除 [build.dependencies] 中的条目。
        #[arg(long)]
        build: bool,
    },
    /// 更新锁文件。
    Update {
        /// 与 -p 一起使用，指定完整的 SemVer（如 1.2.3），不接受版本范围。
        #[arg(long, value_parser = exact_version)]
        precise: Option<String>,
    },
    /// 打印依赖树。
    Tree {
        /// 从根开始限制依赖层数，0 只显示根。
        #[arg(long)]
        depth: Option<u32>,
        /// 只显示存在多个版本的包，并反向列出各版本的依赖方。
        #[arg(long)]
        duplicates: bool,
        /// 以指定包为根，逐层显示哪些包依赖它。
        #[arg(long, value_name = "PACKAGE")]
        invert: Option<String>,
    },
    /// 生成 vendor 目录。
    Vendor,
    /// 生成 package 发布归档。
    Package {
        /// 只列出将打包的文件，不写入归档。
        #[arg(long)]
        list: bool,
    },
    /// 发布 package；离线模式只允许 --dry-run。
    Publish {
        /// 只做发布预检，不上传。需要完全离线时同时指定 --offline。
        #[arg(long)]
        dry_run: bool,
        /// 选择已配置的 registry；默认使用 registry.default。
        #[arg(long)]
        registry: Option<String>,
        /// 使用指定的密钥文件签名后再上传。
        #[arg(long)]
        sign: Option<PathBuf>,
    },
    /// 撤回 registry 中的精确版本；撤回和恢复都需要联网。
    Yank {
        /// 要操作的包，格式为 owner/name。
        #[arg(value_name = "package")]
        package_name: String,
        /// 要撤回或恢复的完整 SemVer（如 1.2.3）。
        #[arg(long, value_parser = exact_version)]
        version: String,
        /// 恢复已撤回的版本。
        #[arg(long)]
        undo: bool,
    },
    /// 保存 registry 凭据。
    Login {
        /// 已配置的 registry 名称。
        registry: String,
        /// 从标准输入读取 token，而不是从 GUGU_REGISTRY_TOKEN 读取。
        #[arg(long)]
        token_stdin: bool,
    },
    #[command(subcommand, about = "管理编译缓存")]
    Cache(CacheCommand),
    /// 解释诊断码或 lint 名。
    Explain { code: String },
    /// 打印版本信息。
    Version,
    /// 按命令路径显示帮助，例如 gugu help cache dir。
    Help {
        #[arg(value_name = "COMMAND")]
        path: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum CacheCommand {
    /// 清空编译缓存。
    Clean,
    /// 按 LRU 回收编译缓存。
    Gc,
    /// 校验缓存完整性。
    Verify,
    /// 打印缓存目录。
    Dir,
}

fn exact_version(input: &str) -> Result<String, String> {
    gugu_compiler::Version::parse(input)
        .map(|version| version.to_string())
        .map_err(|message| format!("必须指定完整的 SemVer（如 1.2.3）：{message}"))
}

fn main() {
    let exit_code = run_process();
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

fn run_process() -> i32 {
    let arguments = env::args_os().collect::<Vec<_>>();
    let format = format_hint(&arguments);
    match parse_arguments(arguments) {
        Ok(cli) => execute(cli, internal_options_enabled()),
        Err(error) => {
            let exit_code = match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
                _ => 2,
            };
            if exit_code == 0 || format == OutputFormat::Text {
                if error.print().is_err() {
                    return 101;
                }
            } else {
                emit_cli_error(format, &error.to_string());
            }
            exit_code
        }
    }
}

/// `-Os` 是一个完整的优化选项；分隔符之后是程序实参，必须逐字保留。
fn parse_arguments(arguments: impl IntoIterator<Item = OsString>) -> Result<Cli, clap::Error> {
    let mut program_args = false;
    let mut optimization_selected = false;
    let mut normalized = Vec::new();
    for argument in arguments {
        if argument == "--" {
            program_args = true;
        }
        if !program_args
            && (argument == "-O"
                || argument == "-Os"
                || argument == "--opt-level"
                || argument
                    .to_str()
                    .is_some_and(|text| text.starts_with("--opt-level=")))
        {
            if optimization_selected {
                return Err(clap::Error::raw(
                    clap::error::ErrorKind::ArgumentConflict,
                    "优化档位只能指定一次",
                ));
            }
            optimization_selected = true;
        }
        normalized.push(if !program_args && argument == "-O" {
            OsString::from("--opt-level=speed")
        } else if !program_args && argument == "-Os" {
            OsString::from("--opt-level=size")
        } else {
            argument
        });
    }
    let mut command = Cli::command();
    let mut matches = command.try_get_matches_from_mut(normalized)?;
    validate_global_conflicts(&command, &matches)?;
    Cli::from_arg_matches_mut(&mut matches).map_err(|error| error.format(&mut command))
}

// clap 在各层分别校验冲突，之后才合并全局参数。复用原有声明检查合并结果，
// 避免子命令两侧的互斥选项同时生效；默认值和分隔符后的程序实参不参与。
fn validate_global_conflicts(
    command: &clap::Command,
    matches: &clap::ArgMatches,
) -> Result<(), clap::Error> {
    let explicit = |arg: &clap::Arg| {
        matches.value_source(arg.get_id().as_str()) == Some(clap::parser::ValueSource::CommandLine)
    };
    for arg in command
        .get_arguments()
        .filter(|arg| arg.is_global_set() && explicit(arg))
    {
        if let Some(other) = command
            .get_arg_conflicts_with(arg)
            .into_iter()
            .find(|other| explicit(other))
        {
            return Err(clap::Error::raw(
                ErrorKind::ArgumentConflict,
                format!("{arg} 与 {other} 不能同时使用\n"),
            ));
        }
    }
    Ok(())
}

fn format_hint(arguments: &[OsString]) -> OutputFormat {
    let mut explicit = None;
    let mut iterator = arguments.iter().skip(1);
    while let Some(argument) = iterator.next() {
        let argument = argument.to_string_lossy();
        if argument == "--" {
            break;
        }
        if argument == "--format" {
            explicit = iterator
                .next()
                .map(|value| value.to_string_lossy().into_owned());
        } else if let Some(value) = argument.strip_prefix("--format=") {
            explicit = Some(value.to_owned());
        }
    }
    if let Some(value) = explicit {
        return OutputFormat::parse(&value).unwrap_or_default();
    }
    environment_text("GUGU_FORMAT")
        .ok()
        .flatten()
        .and_then(|value| OutputFormat::parse(&value).ok())
        .unwrap_or_default()
}

fn internal_options_enabled() -> bool {
    env::var("GUGU_INTERNAL_OPTIONS").ok().as_deref() == Some("1")
}

fn validate_internal_flags(options: &GlobalArgs, internal: bool) -> Result<(), String> {
    for flag in &options.z {
        if !internal {
            return Err(format!("内部选项 `-Z{flag}` 未启用"));
        }
        if !matches!(
            flag.as_str(),
            "dump-gir" | "dump-lir" | "dump-runtime" | "dump-x64"
        ) {
            return Err(format!("未知内部选项 `-Z{flag}`"));
        }
    }
    Ok(())
}

fn execute(cli: Cli, internal: bool) -> i32 {
    if cli.version_flag {
        let format = match resolve_format(&cli.global) {
            Ok(format) => format,
            Err(error) => {
                emit_cli_error(OutputFormat::Text, &error);
                return 2;
            }
        };
        print_version(format);
        return 0;
    }
    let Some(command) = cli.command else {
        return print_help(&[], &cli.global);
    };

    match command {
        Command::Help { path } => return print_help(&path, &cli.global),
        Command::Version => {
            let format = match resolve_format(&cli.global) {
                Ok(format) => format,
                Err(error) => {
                    emit_cli_error(OutputFormat::Text, &error);
                    return 2;
                }
            };
            print_version(format);
            return 0;
        }
        _ => {}
    }

    let options = match resolve_global(&cli.global) {
        Ok(options) => options,
        Err(error) => {
            let format = resolve_format(&cli.global).unwrap_or_default();
            emit_cli_error(format, &error);
            return 2;
        }
    };
    if let Err(error) = validate_internal_flags(&options, internal) {
        emit_cli_error(options.format.unwrap_or_default(), &error);
        return 2;
    }

    match command {
        Command::Build { file } => run_compile(file, &options, false),
        Command::Check { file } => run_compile(file, &options, true),
        Command::Clean {
            cache,
            registry,
            all,
        } => cache::run_clean(&options, cache, registry, all),
        Command::Cache(command) => cache::run_cache(&options, &command),
        Command::Fmt { check, all } => formatting::run(check, all, &options),
        Command::Doc { open, no_deps } => doc::run(&options, open, no_deps),
        command => commands::dispatch(&command, &options),
    }
}

fn resolve_format(raw: &GlobalArgs) -> Result<OutputFormat, String> {
    if let Some(format) = raw.format {
        return Ok(format);
    }
    match environment_text("GUGU_FORMAT")? {
        Some(value) => OutputFormat::parse(&value),
        None => Ok(OutputFormat::default()),
    }
}

fn resolve_color(raw: Option<ColorMode>) -> Result<ColorMode, String> {
    if let Some(color) = raw {
        return Ok(color);
    }
    match environment_text("GUGU_COLOR")? {
        Some(value) => parse_color(&value),
        None => Ok(ColorMode::default()),
    }
}

fn apply_permission_options(options: &mut GlobalArgs, config: &ConfigValues) {
    options.permission = options.permission || config.permission.unwrap_or(false);
    if options.read_allows.is_empty() {
        options.read_allows = config.read_allows.clone();
    }
    if options.write_allows.is_empty() {
        options.write_allows = config.write_allows.clone();
    }
    if options.env_allows.is_empty() {
        options.env_allows = config.env_allows.clone();
    }
    if options.net_allows.is_empty() {
        options.net_allows = config.net_allows.clone();
    }
    if options.run_allows.is_empty() {
        options.run_allows = config.run_allows.clone();
    }
}

impl GlobalArgs {
    fn offline_requested(&self) -> bool {
        self.frozen || self.offline
    }

    // clap 用空字符串表示未带名称的 --bin。保留外层标记，避免把它当作空名称。
    fn normalize_bin(&mut self) {
        self.bin = self
            .bin
            .take()
            .map(|name| name.filter(|value| !value.is_empty()));
    }
}

fn resolve_global(raw: &GlobalArgs) -> Result<GlobalArgs, String> {
    let (config, config_files) = load_config(&raw.config)?;
    let mut options = raw.clone();
    options.format = Some(resolve_format(raw)?);
    options.color = Some(resolve_color(raw.color)?);
    let environment_target = environment_text("GUGU_BUILD_TARGET")?;
    let environment_cache_dir = environment_path("GUGU_CACHE_DIR");
    let environment_target_dir = environment_path("GUGU_TARGET_DIR");

    options.offline = raw.offline_requested() || environment_flag("GUGU_OFFLINE");
    options.locked = raw.frozen || raw.locked || environment_flag("GUGU_LOCKED");
    options.require_signature = raw.require_signature
        || environment_flag("GUGU_REGISTRY_REQUIRE_SIGNATURE")
        || config.require_signature.unwrap_or(false);
    options.deny_yanked = raw.deny_yanked
        || environment_flag("GUGU_REGISTRY_DENY_YANKED")
        || config.deny_yanked.unwrap_or(false);
    apply_permission_options(&mut options, &config);
    options.target = raw.target.clone().or(environment_target).or(config.target);
    options.opt_level = Some(raw.opt_level.or(config.opt_level).unwrap_or_default());
    options.normalize_bin();
    options.config = config_files;
    options.cache_dir = raw
        .cache_dir
        .clone()
        .or(environment_cache_dir)
        .or(config.cache_dir);
    options.target_dir = raw
        .target_dir
        .clone()
        .or(environment_target_dir)
        .or(config.target_dir);
    Ok(options)
}

fn help_tree() -> clap::Command {
    // 在选取子命令之前构建整棵树，让 clap 传递完整调用路径和全局选项。
    let mut root = Cli::command();
    root.build();
    root
}

fn help_topic<'a>(
    mut command: &'a mut clap::Command,
    path: &[String],
) -> Result<&'a mut clap::Command, String> {
    for name in path {
        command = command
            .find_subcommand_mut(name)
            .ok_or_else(|| format!("未知帮助主题 `{}`", path.join(" ")))?;
    }
    Ok(command)
}

fn print_help(path: &[String], options: &GlobalArgs) -> i32 {
    let mut root = help_tree();
    let command = match help_topic(&mut root, path) {
        Ok(command) => command,
        Err(error) => return commands::fail(resolve_format(options).unwrap_or_default(), 2, error),
    };
    if command.print_help().is_err() {
        return commands::fail(
            resolve_format(options).unwrap_or_default(),
            101,
            "无法输出帮助",
        );
    }
    0
}

fn version_identity() -> (String, String, String, String) {
    let version = env!("CARGO_PKG_VERSION").to_owned();
    let commit = option_env!("GUGU_COMMIT").unwrap_or("unknown").to_owned();
    let commit_date = option_env!("GUGU_COMMIT_DATE")
        .unwrap_or("unknown")
        .to_owned();
    let host = TargetName::host()
        .map(|target| target.to_string())
        .unwrap_or_else(|| "unknown".to_owned());
    (version, commit, commit_date, host)
}

pub(crate) fn version_text_lines() -> Vec<String> {
    let (version, commit, commit_date, host) = version_identity();
    vec![
        format!("gugu {version} (commit {commit} {commit_date})"),
        format!("host: {host}"),
        format!("unicode: {}", gugu_compiler::UNICODE_VERSION),
        "llvm: not-used".to_owned(),
    ]
}

fn print_version(format: OutputFormat) {
    let (version, commit, commit_date, host) = version_identity();
    match format {
        OutputFormat::Text => {
            for line in version_text_lines() {
                println!("{line}");
            }
        }
        OutputFormat::Json => println!(
            "{}",
            json!({
                "version": version,
                "commit": commit,
                "commit-date": commit_date,
                "host": host,
                "unicode": gugu_compiler::UNICODE_VERSION,
                "llvm": "not-used"
            })
        ),
        OutputFormat::JsonDiagnosticShort => {}
    }
}

fn run_compile(file: Option<PathBuf>, options: &GlobalArgs, check_only: bool) -> i32 {
    let format = options.format.unwrap_or_default();
    let target = match options.target.as_deref() {
        Some(target) => match TargetName::parse(target) {
            Ok(target) => target,
            Err(error) => {
                emit_cli_error(format, &error.to_string());
                return 2;
            }
        },
        None => match TargetName::host() {
            Some(target) => target,
            None => {
                emit_cli_error(format, "当前宿主不是已登记的 Gugu 目标");
                return 2;
            }
        },
    };

    let Some(file) = file else {
        return run_project_compile(options, target, check_only);
    };
    if let Some(message) = SelectionScope::SingleFile.conflict(options) {
        emit_cli_error(format, &message);
        return 2;
    }
    let source = file;
    #[expect(
        clippy::disallowed_methods,
        reason = "CLI build/check 需要完整编译结果和镜像计划"
    )]
    let compilation = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile(
        CompileRequest::single_file_path(source.clone(), target)
            .with_optimization_goal(options.opt_level.unwrap_or_default()),
    );
    print_compilation(
        &compilation,
        CompilationReport::standalone(check_only),
        options,
        target,
    );
    if materialize::materialize_single_file(
        &source,
        &compilation,
        options,
        target,
        check_only,
        format,
    )
    .is_err()
    {
        return 2;
    }
    compilation.exit_code()
}

/// 不按已有编译目标或特性选择源码的命令。
enum SelectionScope {
    SingleFile,
    Scaffold,
    Format,
}

impl SelectionScope {
    fn conflict(&self, options: &GlobalArgs) -> Option<String> {
        let scaffold = matches!(self, Self::Scaffold);
        let conflicts = [
            (!matches!(self, Self::Format) && options.package.is_some()).then_some("-p/--package"),
            (matches!(self, Self::SingleFile) && options.workspace).then_some("--workspace"),
            (!scaffold && options.lib).then_some("--lib"),
            (!scaffold && options.bin.is_some()).then_some("--bin"),
            options.test.is_some().then_some("--test"),
            options.bench.is_some().then_some("--bench"),
            options.example.is_some().then_some("--example"),
            options.all_targets.then_some("--all-targets"),
            options.features.is_some().then_some("--features"),
            options
                .no_default_features
                .then_some("--no-default-features"),
            options.all_features.then_some("--all-features"),
        ];
        let names = conflicts
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("、");
        let mode = match self {
            Self::SingleFile => "单文件编译模式",
            Self::Scaffold => "`new` 和 `init`",
            Self::Format => "`gugu fmt` 只按包选择源码，",
        };
        (!names.is_empty()).then(|| format!("{mode}不支持参数：{names}"))
    }
}

/// 执行子命令的解析域覆盖：`test --lib`/`bench --lib` 在对应域下编译 lib。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RunDomain {
    #[default]
    Default,
    Test,
    Bench,
}

pub(crate) fn target_selection(options: &GlobalArgs) -> TargetSelection {
    if options.all_targets {
        return TargetSelection::All;
    }
    if options.lib {
        return TargetSelection::Lib;
    }
    if let Some(name) = options.test.as_deref() {
        return TargetSelection::Test(Some(name.to_owned()));
    }
    if let Some(name) = options.bench.as_deref() {
        return TargetSelection::Bench(Some(name.to_owned()));
    }
    if let Some(name) = options.example.as_deref() {
        return TargetSelection::Example(Some(name.to_owned()));
    }
    match &options.bin {
        // --bin 不带名字表示选择全部 bin。
        Some(None) => return TargetSelection::Bin(None),
        Some(Some(name)) => return TargetSelection::Bin(Some(name.clone())),
        None => {}
    }
    TargetSelection::DefaultBuild
}

/// 根据全局参数与 package 声明解析启用 feature 集合。
///
/// 返回值按名称排序去重；`--all-features` 启用全部声明，
/// `default` 在未禁用默认 feature 时启用，`--features` 追加显式名称。
pub(crate) fn enabled_features(options: &GlobalArgs, package: &Package) -> Vec<String> {
    let features = if options.all_features {
        package.declared_features().to_vec()
    } else if options.no_default_features {
        Vec::new()
    } else {
        vec!["default".to_owned()]
    };
    merge_explicit_features(options, features)
}

/// 在调用方的初始集合上合并命令行显式指定的 feature，不隐式添加 default。
fn merge_explicit_features(options: &GlobalArgs, mut features: Vec<String>) -> Vec<String> {
    if let Some(list) = options.features.as_deref() {
        for name in list.split(',') {
            let name = name.trim();
            if !name.is_empty() {
                features.push(name.to_owned());
            }
        }
    }
    features.sort();
    features.dedup();
    features
}

#[expect(
    clippy::too_many_arguments,
    reason = "单包编译需要项目根、包、全局选项与共享编译器"
)]
pub(crate) fn compile_package(
    project_root: &Path,
    package: &Package,
    options: &GlobalArgs,
    target: TargetName,
    report: CompilationReport,
    compiler: &Compiler,
    lock: &LockGraph,
    inputs: &[DependencyInput],
    format: OutputFormat,
    written: &mut BTreeSet<PathBuf>,
    selection: &TargetSelection,
    domain: RunDomain,
) -> Result<i32, ()> {
    let check_only = report == CompilationReport::Check;
    let resolved = RootResolution::new(lock, project_root, package, options, domain);
    let selected = match resolved.targets(selection) {
        Ok(selected) => selected,
        Err(error) => {
            emit_cli_error(format, &error.to_string());
            return Err(());
        }
    };
    // build task 在任何 target 源码编译前运行一次；输出注入所有 target。
    let (build_identity, build_externals) = resolved.dependencies(TargetKind::Build);
    let build_output = build_task::run_build_task(
        project_root,
        package,
        compiler,
        options,
        target,
        resolved.features(TargetKind::Build),
        format,
        build_externals,
        build_identity,
        lock,
        inputs,
    )?;
    let mut exit_code = 0;
    for package_target in selected {
        let (package_identity, external_packages) = resolved.dependencies(package_target.kind());
        let mut request = CompileRequest::project_target(
            package,
            package_target,
            package_identity,
            target,
            resolved.features(package_target.kind()).to_vec(),
            external_packages,
        )
        .with_dependencies(lock, inputs)
        .with_optimization_goal(options.opt_level.unwrap_or_default());
        // test/bench 域覆盖：`gugu test --lib` / `gugu bench --lib` 在对应域下
        // 编译 lib 内部 #[test]/#[bench] 项；对已是该域的 target 是幂等的。
        request = match (domain, package_target.kind()) {
            (RunDomain::Test, TargetKind::Lib | TargetKind::Test) => request.with_test_domain(),
            (RunDomain::Bench, TargetKind::Lib | TargetKind::Test) => request.with_bench_domain(),
            _ => request,
        };
        if let Some(output) = &build_output {
            request = request
                .with_custom_cfg(output.defines.clone())
                .with_generated_modules(output.modules.clone())
                .with_native_link(output.native_link());
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "CLI build 需要完整编译结果和镜像计划"
        )]
        let compilation = compiler.compile(request);
        // 头行只属于 text 输出；json 与 json-diagnostic-short 保持纯事件流。
        if !options.quiet && format == OutputFormat::Text {
            println!(
                "package `{}` target `{}` ({})",
                package.package_name(),
                package_target.name(),
                package_target.kind()
            );
        }
        print_compilation(&compilation, report, options, target);
        if materialize::materialize_target(
            project_root,
            package_target,
            &compilation,
            options,
            target,
            check_only,
            format,
            written,
        )
        .is_err()
        {
            return Err(());
        }
        exit_code = exit_code.max(compilation.exit_code());
    }
    Ok(exit_code)
}

/// `refresh`：`gugu update` 时即使锁已覆盖也重新抓取索引候选。
pub(crate) fn resolve_project_lock(
    project: &Project,
    packages: &[&Package],
    options: &GlobalArgs,
    target: TargetName,
    format: OutputFormat,
    refresh: bool,
) -> Result<(LockGraph, Vec<DependencyInput>), ()> {
    let path = project.lock_path();
    let existing = lock_scope::read_existing(&path, options.locked)
        .map_err(|message| emit_cli_error(format, &message))?;
    let (registry_packages, git_packages) = existing
        .as_ref()
        .map(candidates_from_lock)
        .unwrap_or_default();
    // registry Protocol v1：按清单声明做索引候选的不动点收集；
    // 锁已覆盖或 --offline 时不产生网络请求。
    let session = registry_cmds::RegistrySession::load(options).map_err(|_| ())?;
    let specs = project.dependency_specs().map_err(|error| {
        emit_cli_error(format, &error.to_string());
    })?;
    let mut fetch = session
        .gather_candidates(&specs, &registry_packages, options.offline, refresh)
        .map_err(|error| {
            emit_cli_error(format, &error.to_string());
        })?;
    let request =
        fetch.resolution_request(target, session.aliases(), registry_packages, git_packages);
    let resolution = lock_scope::resolve(
        project,
        packages,
        options,
        request,
        existing.as_ref(),
        refresh,
    )
    .map_err(|message| emit_cli_error(format, &message))?;
    let cache_root = options.cache_dir.clone().unwrap_or_else(default_cache_root);
    let cache = DependencyCache::new(cache_root);
    let policy = CachePolicy {
        offline: options.offline,
        locked: options.locked,
        vendor: options.vendor,
    };
    // 缺失的 registry 归档按锁 checksum 下载入库；--deny-yanked 在此生效。
    let downloaded = registry_cmds::ensure_registry_inputs(
        &session,
        &resolution.graph,
        &cache,
        &fetch.yanked,
        options.offline,
        options.vendor,
        format,
    )
    .map_err(|_| ())?;
    let inputs = prepare_dependency_inputs(
        &resolution.graph,
        &cache,
        project.workspace().root(),
        &project.workspace().root().join("vendor"),
        policy,
    )
    .map_err(|error| {
        emit_cli_error(format, &error.to_string());
    })?;
    resolution
        .persist(&path, options)
        .map_err(|message| emit_cli_error(format, &message))?;
    if refresh {
        fetch.emit_resolved(&resolution.graph, options, Some(&downloaded));
    }
    Ok((resolution.graph, inputs))
}

fn run_project_compile(options: &GlobalArgs, target: TargetName, check_only: bool) -> i32 {
    let format = options.format.unwrap_or_default();
    let start = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let project = match Project::discover(start) {
        Ok(project) => project,
        Err(error) => {
            emit_cli_error(format, &error.to_string());
            return 2;
        }
    };
    let packages = match project.select_packages(options.package.as_deref(), options.workspace) {
        Ok(packages) => packages,
        Err(error) => {
            emit_cli_error(format, &error.to_string());
            return 2;
        }
    };
    let (lock, inputs) =
        match resolve_project_lock(&project, &packages, options, target, format, false) {
            Ok(resolved) => resolved,
            Err(()) => return 2,
        };
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let mut exit_code = 0;
    let mut written = BTreeSet::new();
    for package in packages {
        match compile_package(
            project.workspace().root(),
            package,
            options,
            target,
            CompilationReport::standalone(check_only),
            &compiler,
            &lock,
            &inputs,
            format,
            &mut written,
            &target_selection(options),
            RunDomain::Default,
        ) {
            Ok(package_exit_code) => exit_code = exit_code.max(package_exit_code),
            Err(()) => return 2,
        }
    }
    exit_code
}
