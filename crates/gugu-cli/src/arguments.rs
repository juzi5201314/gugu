//! 统一处理分隔符前的优化别名和跨子命令层级的全局参数约束。
use super::Cli;
use clap::{ArgAction, CommandFactory, FromArgMatches, error::ErrorKind};
use std::{collections::BTreeSet, ffi::OsString};

pub(super) fn parse_arguments(
    arguments: impl IntoIterator<Item = OsString>,
) -> Result<Cli, clap::Error> {
    let mut normalized: Vec<_> = arguments.into_iter().collect();
    for arg in normalized.iter_mut().skip(1) {
        if arg == "--" {
            break;
        }
        if arg == "-O" {
            *arg = "--opt-level=speed".into();
        } else if arg == "-Os" {
            *arg = "--opt-level=size".into();
        }
    }
    let mut command = Cli::command();
    let mut matches = command.try_get_matches_from_mut(&normalized)?;
    validate_single_values(&command, &normalized)?;
    validate_global_conflicts(&command, &matches)?;
    let mut cli =
        Cli::from_arg_matches_mut(&mut matches).map_err(|error| error.format(&mut command))?;
    if !cli.global.config.is_empty() {
        restore_config_order(&mut command, &normalized, &mut cli)?;
    }
    Ok(cli)
}

// clap 会合并同一层的 Append 参数，但跨层时只留下最深一层的值。
// 原命令已经通过语法检查；需要补齐时，把所有 --config 原样交回同一个解析器，
// 避免自行拆解等号形式的非 UTF-8 路径，也不碰 -- 后的程序实参。
fn restore_config_order(
    command: &mut clap::Command,
    arguments: &[OsString],
    cli: &mut Cli,
) -> Result<(), clap::Error> {
    let mut configs = vec![&arguments[0]];
    let mut count = 0;
    let mut args = arguments.iter().skip(1).take_while(|arg| *arg != "--");
    while let Some(arg) = args.next() {
        if arg == "--config" {
            configs.push(arg);
            configs.extend(args.next());
        } else if arg.as_encoded_bytes().starts_with(b"--config=") {
            configs.push(arg);
        } else {
            continue;
        }
        count += 1;
    }
    if count > cli.global.config.len() {
        let mut parsed = command.try_get_matches_from_mut(configs)?;
        cli.global.config = parsed.remove_many("config").into_iter().flatten().collect();
    }
    Ok(())
}

fn long_option_name(argument: &[u8]) -> Option<&[u8]> {
    // ASCII 分隔符不依赖宿主编码；附着的路径值不需要转成文本。
    argument
        .strip_prefix(b"--")?
        .split(|&byte| byte == b'=')
        .next()
}

// clap 合并全局参数时只保留较深层的值，不能靠合并后的 ArgMatches 发现同名覆盖。
// 语法已经由 clap 验证；这里只按声明识别选项名，不解析选项值或程序实参。
fn validate_single_values(
    command: &clap::Command,
    arguments: &[OsString],
) -> Result<(), clap::Error> {
    let mut seen = BTreeSet::new();
    let mut record = |arg: &clap::Arg| {
        if arg.is_global_set()
            && matches!(arg.get_action(), ArgAction::Set)
            && !seen.insert(arg.get_id().clone())
        {
            return Err(clap::Error::raw(
                ErrorKind::ArgumentConflict,
                format!("{arg} 只能指定一次\n"),
            ));
        }
        Ok(())
    };
    for argument in arguments.iter().skip(1).take_while(|arg| *arg != "--") {
        let bytes = argument.as_encoded_bytes();
        if let Some(name) = long_option_name(bytes) {
            if let Some(arg) = command
                .get_arguments()
                .find(|arg| arg.get_long().map(str::as_bytes) == Some(name))
            {
                record(arg)?;
            }
        } else if bytes.starts_with(b"-") {
            for flag in argument.to_string_lossy().chars().skip(1) {
                let Some(arg) = command
                    .get_arguments()
                    .find(|arg| arg.get_short() == Some(flag))
                else {
                    break;
                };
                record(arg)?;
                // -qpleft 中 p 之后的部分是包名，不是其它短选项。
                if arg.get_action().takes_values() {
                    break;
                }
            }
        }
    }
    Ok(())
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
