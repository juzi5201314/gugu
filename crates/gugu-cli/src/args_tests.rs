use super::{Cli, Command};
use clap::Parser;

#[test]
fn offline_registry_commands_allow_local_checks_but_not_publication_or_yank() {
    for mode in ["--offline", "--frozen"] {
        for (args, allowed) in [
            (vec!["publish"], false),
            (vec!["publish", "--dry-run"], true),
            (vec!["yank", "acme/core", "--version", "1.2.3"], false),
            (
                vec!["yank", "acme/core", "--version", "1.2.3", "--undo"],
                false,
            ),
            (vec!["package"], true),
            (vec!["update"], true),
            (vec!["login", "team", "--token-stdin"], true),
        ] {
            let cli = Cli::try_parse_from(["gugu", mode].into_iter().chain(args.iter().copied()))
                .unwrap();
            let command = cli.command.unwrap();
            let result =
                super::registry_cmds::validate_mode(&command, cli.global.offline_requested());
            assert_eq!(result.is_ok(), allowed, "{args:?} {mode}");
            assert!(super::registry_cmds::validate_mode(&command, false).is_ok());
        }
    }
}

#[test]
fn precise_and_yank_parse_exact_semver_before_dispatch() {
    for args in [
        vec!["update", "-p", "acme/core", "--precise"],
        vec!["yank", "acme/core", "--version"],
        vec!["yank", "acme/core", "--undo", "--version"],
    ] {
        let parse = |version| {
            Cli::try_parse_from(
                ["gugu"]
                    .into_iter()
                    .chain(args.iter().copied())
                    .chain([version]),
            )
        };
        for version in [
            "1",
            "1.2",
            "^1.2.3",
            "1.*",
            "01.2.3",
            "1.2.3-pre.01",
            "1.2.3+",
        ] {
            let error = parse(version).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
            assert!(error.to_string().contains("SemVer"));
        }
        for version in ["0.0.0", "1.2.3", "1.2.3-rc.1+build.01"] {
            match parse(version).unwrap().command.unwrap() {
                Command::Update {
                    precise: Some(parsed),
                }
                | Command::Yank {
                    version: parsed, ..
                } => assert_eq!(parsed, version),
                command => panic!("unexpected {command:?}"),
            }
        }
    }
}

#[test]
fn registry_help_explains_offline_preflight_and_version_recovery() {
    for (command, terms) in [
        ("publish", ["--dry-run", "--offline", "不上传"]),
        ("yank", ["--undo", "--version", "需要联网"]),
        (
            "login",
            ["--token-stdin", "GUGU_REGISTRY_TOKEN", "标准输入"],
        ),
    ] {
        let help = Cli::try_parse_from(["gugu", command, "--help"])
            .unwrap_err()
            .to_string();
        for term in terms {
            assert!(help.contains(term), "{command}: {term}");
        }
    }
}

#[test]
fn remove_accepts_at_most_one_dependency_section() {
    let flags = ["--normal", "--dev", "--build"];
    for flag in flags {
        let cli = Cli::try_parse_from(["gugu", "remove", "acme/core", flag]).unwrap();
        let Some(Command::Remove {
            package_name,
            normal,
            dev,
            build,
        }) = cli.command
        else {
            panic!("expected remove");
        };
        assert_eq!(package_name, "acme/core");
        assert_eq!([normal, dev, build], flags.map(|item| item == flag));
        for other in flags {
            if other != flag {
                let err = Cli::try_parse_from(["gugu", "remove", "core", flag, other]).unwrap_err();
                assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
            }
        }
    }
}

#[test]
fn named_help_matches_direct_help_for_every_subcommand() {
    let mut root = super::help_tree();
    for topic in root.get_subcommands_mut() {
        let name = topic.get_name().to_owned();
        let direct = Cli::try_parse_from(["gugu", &name, "--help"]).unwrap_err();
        assert_eq!(direct.kind(), clap::error::ErrorKind::DisplayHelp, "{name}");
        let named = topic.render_help().to_string();
        assert_eq!(named, direct.to_string(), "{name}");
    }
}

#[test]
fn nested_help_uses_the_same_command_and_global_options_as_direct_help() {
    let mut root = super::help_tree();
    for leaf in ["clean", "gc", "verify", "dir"] {
        let cli = Cli::try_parse_from(["gugu", "help", "cache", leaf]).unwrap();
        let Some(Command::Help { path }) = cli.command else {
            panic!("帮助查询不应分发到缓存操作");
        };
        assert_eq!(path, ["cache", leaf]);
        let topic = super::help_topic(&mut root, &path).unwrap();
        let named = topic.render_help().to_string();
        let direct = Cli::try_parse_from(["gugu", "cache", leaf, "--help"]).unwrap_err();
        assert_eq!(direct.kind(), clap::error::ErrorKind::DisplayHelp);
        assert_eq!(named, direct.to_string());
        assert!(named.contains(&format!("Usage: gugu cache {leaf}")));
        assert!(named.contains("--format"));
    }
}

#[test]
fn help_reports_the_entire_unknown_topic_instead_of_falling_back_to_an_ancestor() {
    let mut root = super::help_tree();
    assert_eq!(
        super::help_topic(&mut root, &[]).unwrap().get_name(),
        "gugu"
    );
    for invalid in ["unknown", "cache unknown", "cache dir extra", "fmt extra"] {
        let path = invalid
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let error = super::help_topic(&mut root, &path).unwrap_err();
        assert_eq!(error, format!("未知帮助主题 `{invalid}`"));
    }
}

#[test]
fn scaffold_bin_is_a_flag_without_a_target_name() {
    for arguments in [
        ["gugu", "new", "--bin", "demo"],
        ["gugu", "new", "demo", "--bin"],
    ] {
        let cli = Cli::try_parse_from(arguments).unwrap();
        assert!(cli.global.bin.is_some());
        assert!(
            matches!(cli.command, Some(Command::New { path }) if path == std::path::Path::new("demo"))
        );
    }
    let init = Cli::try_parse_from(["gugu", "init", "--bin"]).unwrap();
    assert!(init.global.bin.is_some());
    assert!(matches!(init.command, Some(Command::Init)));
    for args in [
        vec!["gugu", "new", "--bin"],
        vec!["gugu", "new", "--bin", "one", "two"],
        vec!["gugu", "new", "--bin=worker", "demo"],
        vec!["gugu", "init", "--bin=worker"],
        vec!["gugu", "new", "--lib", "--bin", "demo"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
    let build = Cli::try_parse_from(["gugu", "build", "--bin", "worker"]).unwrap();
    assert_eq!(build.global.bin, Some(Some("worker".to_owned())));
    let run = Cli::try_parse_from(["gugu", "run", "--bin", "new"]).unwrap();
    assert_eq!(run.global.bin, Some(Some("new".to_owned())));
}

#[test]
fn scaffolding_help_describes_package_types_instead_of_target_selection() {
    let mut root = super::help_tree();
    for name in ["new", "init"] {
        let command = root.find_subcommand_mut(name).unwrap();
        let help = command.render_help().to_string();
        assert!(help.contains("创建可执行包"));
        assert!(help.contains("创建库包"));
        assert!(help.contains("创建工作区根目录"));
        assert!(!help.contains("--bin [<name>]"));
        for flag in [
            "--package",
            "--test",
            "--bench",
            "--example",
            "--all-targets",
            "--features",
            "--no-default-features",
            "--all-features",
        ] {
            assert!(!help.contains(flag), "{name}: {flag}");
        }
    }
    let build = root
        .find_subcommand_mut("build")
        .unwrap()
        .render_help()
        .to_string();
    assert!(build.contains("--test") && build.contains("--features"));
}

#[test]
fn fmt_help_explains_read_only_check_and_workspace_selection() {
    let mut root = super::help_tree();
    let fmt = root.find_subcommand_mut("fmt").unwrap();
    let help = fmt.render_help().to_string();
    for detail in ["不写回", "退出码为 1", "工作区的全部成员"] {
        assert!(help.contains(detail), "缺少 {detail}：{help}");
    }
    for flag in [
        "--lib",
        "--bin",
        "--test",
        "--bench",
        "--example",
        "--all-targets",
        "--features",
        "--all-features",
        "--no-default-features",
    ] {
        assert!(!help.contains(flag), "{flag}: {help}");
    }
    for flags in [["--check", "--all"], ["--all", "--check"]] {
        let cli = Cli::try_parse_from(["gugu", "fmt", flags[0], flags[1]]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Fmt {
                check: true,
                all: true
            })
        ));
    }
}

#[test]
fn package_list_is_opt_in_and_keeps_the_package_selector() {
    let normal = Cli::try_parse_from(["gugu", "package"]).unwrap();
    assert!(matches!(
        normal.command,
        Some(Command::Package { list: false })
    ));
    let preview = Cli::try_parse_from(["gugu", "package", "--list", "-p", "core"]).unwrap();
    assert!(matches!(
        preview.command,
        Some(Command::Package { list: true })
    ));
    assert_eq!(preview.global.package.as_deref(), Some("core"));
}

#[test]
fn doc_help_clarifies_the_index_and_selected_packages() {
    let mut root = super::help_tree();
    let help = root
        .find_subcommand_mut("doc")
        .unwrap()
        .render_help()
        .to_string();
    for detail in ["target/doc/index.html", "系统浏览器", "所选包", "依赖包"] {
        assert!(help.contains(detail), "缺少 {detail}：{help}");
    }
    for flag in ["--lib", "--bin", "--features"] {
        assert!(help.contains(flag), "{flag}: {help}");
    }
    for flag in ["--test", "--bench", "--example", "--all-targets"] {
        assert!(!help.contains(flag), "{flag}: {help}");
    }
    let cli = Cli::try_parse_from(["gugu", "doc", "--workspace", "--open", "--no-deps"]).unwrap();
    assert!(cli.global.workspace);
    assert!(matches!(
        cli.command,
        Some(Command::Doc {
            open: true,
            no_deps: true
        })
    ));
}

#[test]
fn clean_help_distinguishes_build_outputs_from_both_caches() {
    let mut root = super::help_tree();
    let clean = root.find_subcommand_mut("clean").unwrap();
    let about = clean.get_about().unwrap().to_string();
    assert!(
        about.contains("构建目录") && about.contains("target/"),
        "{about}"
    );
    let option = |name: &str| {
        clean
            .get_arguments()
            .find(|arg| arg.get_long() == Some(name))
            .and_then(|arg| arg.get_help())
            .expect("清理选项需要说明作用范围")
            .to_string()
    };
    assert!(option("cache").contains("编译缓存"));
    assert!(option("registry").contains("registry 依赖缓存"));
    let all = option("all");
    for scope in ["构建目录", "编译缓存", "registry 依赖缓存"] {
        assert!(all.contains(scope), "缺少 {scope}：{all}");
    }

    let cli = Cli::try_parse_from(["gugu", "clean", "--cache", "--registry"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::Clean {
            dry_run: false,
            cache: true,
            registry: true,
            all: false
        })
    ));
}

#[test]
fn clean_dry_run_rejects_any_cache_cleanup_flag() {
    let cli = Cli::try_parse_from(["gugu", "clean", "--dry-run"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::Clean {
            dry_run: true,
            cache: false,
            registry: false,
            all: false
        })
    ));
    for flag in ["--cache", "--registry", "--all"] {
        let error = Cli::try_parse_from(["gugu", "clean", "--dry-run", flag]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
        assert!(error.to_string().contains(flag), "{error}");
    }
}

#[test]
fn global_conflicts_apply_across_subcommand_boundaries() {
    use super::parse_arguments;
    let parse = |args: &[&str]| parse_arguments(args.iter().map(std::ffi::OsString::from));
    let selectors = [
        "--lib",
        "--bin=app",
        "--test=unit",
        "--bench=speed",
        "--example=demo",
        "--all-targets",
    ];
    for left in selectors {
        for right in selectors {
            if left != right {
                let error = parse(&["gugu", left, "check", right]).unwrap_err();
                assert_eq!(
                    error.kind(),
                    clap::error::ErrorKind::ArgumentConflict,
                    "{left} {right}"
                );
            }
        }
    }
    for args in [
        &["gugu", "-q", "version", "-v"][..],
        &["gugu", "--features=x", "test", "--all-features"],
        &["gugu", "--all-features", "doc", "--no-default-features"],
        &["gugu", "cache", "--verbose", "dir", "--quiet"],
    ] {
        assert_eq!(
            parse(args).unwrap_err().kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "{args:?}"
        );
    }
    assert!(parse(&["gugu", "--features=x", "check", "--no-default-features"]).is_ok());
    let cli = parse(&["gugu", "-q", "run", "--bin=app", "--", "-v", "--lib"]).unwrap();
    let Some(Command::Run { args, .. }) = cli.command else {
        panic!("expected run")
    };
    assert_eq!(args, ["-v", "--lib"]);
}

#[test]
fn single_value_globals_do_not_overwrite_each_other_across_commands() {
    use super::parse_arguments;
    let parse = |args: &[&str]| parse_arguments(args.iter().map(std::ffi::OsString::from));
    for args in [
        &["gugu", "-p", "left", "fmt", "--package=right"][..],
        &["gugu", "-qpleft", "fmt", "-pright"],
        &["gugu", "--package=left", "fmt", "-p", "left"],
        &["gugu", "--bin=first", "run", "--bin", "second"],
        &["gugu", "--features=a", "build", "--features=b"],
        &["gugu", "--target=one", "check", "--target=two"],
        &["gugu", "--format=json", "cache", "dir", "--format=text"],
        &["gugu", "cache", "--cache-dir=one", "dir", "--cache-dir=two"],
    ] {
        let error = parse(args).unwrap_err();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "{args:?}"
        );
        assert!(
            error.to_string().contains("只能指定一次"),
            "{args:?}: {error}"
        );
    }

    let cli = parse(&[
        "gugu",
        "-qppoppy",
        "run",
        "--bin=app",
        "--",
        "-pleft",
        "--bin=x",
    ])
    .unwrap();
    assert_eq!(cli.global.package.as_deref(), Some("poppy"));
    assert!(cli.global.quiet);
    let Some(Command::Run { args, .. }) = cli.command else {
        panic!("expected run")
    };
    assert_eq!(args, ["-pleft", "--bin=x"]);
    assert!(parse(&["gugu", "fmt", "--config=one", "--config=two", "-pleft"]).is_ok());
    assert!(parse(&["gugu", "--config=--package=x", "check", "--package=y"]).is_ok());
}

#[test]
fn explicit_config_paths_accumulate_in_command_line_order_across_levels() {
    use super::parse_arguments;
    use std::{ffi::OsString, path::PathBuf};
    let parse = |args: &[&str]| parse_arguments(args.iter().map(OsString::from)).unwrap();
    let nested = parse(&[
        "gugu",
        "--config",
        "one",
        "cache",
        "--config=二",
        "dir",
        "--config",
        "one",
        "--config=a=b",
    ]);
    assert_eq!(
        nested.global.config,
        ["one", "二", "one", "a=b"].map(PathBuf::from)
    );
    let run = parse(&[
        "gugu",
        "--config=--package=x",
        "run",
        "--config",
        "new",
        "--",
        "--config=program",
        "--config",
        "argument",
    ]);
    assert_eq!(run.global.config, ["--package=x", "new"].map(PathBuf::from));
    let Some(Command::Run { args, .. }) = run.command else {
        panic!("expected run")
    };
    assert_eq!(args, ["--config=program", "--config", "argument"]);
}

#[cfg(unix)]
#[test]
fn attached_config_paths_preserve_non_utf8_bytes_before_the_subcommand() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf};
    let path = OsString::from_vec(b"local-\xff.toml".to_vec());
    let mut attached = OsString::from("--config=");
    attached.push(&path);
    let cli = super::parse_arguments([
        OsString::from("gugu"),
        attached,
        OsString::from("check"),
        OsString::from("--config=two"),
    ])
    .unwrap();
    assert_eq!(
        cli.global.config,
        [PathBuf::from(path), PathBuf::from("two")]
    );
}

#[cfg(unix)]
#[test]
fn attached_native_paths_keep_their_bytes_and_single_value_conflict() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf};

    let path = OsString::from_vec(b"build-\xff=local".to_vec());
    let mut attached = OsString::from("--target-dir=");
    attached.push(&path);
    let cli = super::parse_arguments([
        OsString::from("gugu"),
        attached.clone(),
        OsString::from("check"),
    ])
    .unwrap();
    assert_eq!(cli.global.target_dir, Some(PathBuf::from(path)));

    let repeated = super::parse_arguments([
        OsString::from("gugu"),
        attached,
        OsString::from("check"),
        OsString::from("--target-dir"),
        OsString::from("other"),
    ])
    .unwrap_err();
    assert_eq!(repeated.kind(), clap::error::ErrorKind::ArgumentConflict);
    assert!(repeated.to_string().contains("只能指定一次"));
}

#[test]
fn optimization_aliases_and_conflicts() {
    use super::{OptimizationGoal, parse_arguments};
    let parse = |args: &[&str]| parse_arguments(args.iter().map(std::ffi::OsString::from));
    for (flag, goal) in [
        ("-O", OptimizationGoal::Speed),
        ("-Os", OptimizationGoal::Size),
        ("--opt-level=speed", OptimizationGoal::Speed),
        ("--opt-level=size", OptimizationGoal::Size),
    ] {
        for args in [vec!["gugu", flag, "build"], vec!["gugu", "build", flag]] {
            assert_eq!(parse(&args).unwrap().global.opt_level, Some(goal));
        }
    }
    assert_eq!(parse(&["gugu", "build"]).unwrap().global.opt_level, None);
    for args in [
        vec!["gugu", "-O", "build", "-Os"],
        vec!["gugu", "build", "-O", "--opt-level=speed"],
        vec!["gugu", "build", "--opt-level=fast"],
    ] {
        assert!(parse(&args).is_err(), "{args:?}");
    }
    let cli = parse(&["gugu", "run", "-Os", "--", "-O", "--opt-level=size"]).unwrap();
    assert_eq!(cli.global.opt_level, Some(OptimizationGoal::Size));
    let Some(Command::Run { args, .. }) = cli.command else {
        panic!("应解析为 run");
    };
    assert_eq!(args, ["-O", "--opt-level=size"]);
}

#[test]
fn test_help_distinguishes_ignored_only_from_including_ignored() {
    let help = Cli::try_parse_from(["gugu", "test", "--help"])
        .unwrap_err()
        .to_string();
    for term in ["--ignored", "--include-ignored", "--exact", "--list"] {
        assert!(help.contains(term), "{term}: {help}");
    }
}

#[test]
fn missing_format_does_not_consume_the_separator_or_another_option() {
    use super::{OutputFormat, format_hint};
    use std::ffi::OsString;

    let fallback = format_hint(&[OsString::from("gugu")]);
    for command in ["run", "test", "bench"] {
        let mut args = ["gugu", command, "--format", "--", "--format", "text"].map(OsString::from);
        assert_eq!(format_hint(&args), fallback);
        args[5] = "json".into();
        assert_eq!(format_hint(&args), fallback);
        assert!(super::parse_arguments(args).is_err());
        for tail in [&[][..], &["--"], &["--offline"], &["--", "--format=text"]] {
            let args = ["gugu", "--format=json", command, "--format"]
                .into_iter()
                .chain(tail.iter().copied())
                .map(OsString::from)
                .collect::<Vec<_>>();
            assert_eq!(format_hint(&args), OutputFormat::Json);
            assert!(super::parse_arguments(args).is_err());
        }
        let args = [
            "gugu",
            command,
            "--format",
            "--format=json-diagnostic-short",
        ]
        .map(OsString::from);
        assert_eq!(format_hint(&args), OutputFormat::JsonDiagnosticShort);
        assert!(super::parse_arguments(args).is_err());
    }
}

#[test]
fn suite_filters_do_not_swallow_later_tool_options() {
    use super::{OptimizationGoal, OutputFormat, parse_arguments};

    for command in ["test", "bench"] {
        let cli = parse_arguments(
            [
                "gugu",
                command,
                "chosen",
                "--test",
                "suite",
                "-p",
                "app",
                "--format",
                "json",
                "-Os",
                "--",
                "--test",
                "forwarded",
                "--format",
                "text",
                "-O",
            ]
            .into_iter()
            .map(std::ffi::OsString::from),
        )
        .unwrap();
        assert_eq!(cli.global.test.as_deref(), Some("suite"));
        assert_eq!(cli.global.package.as_deref(), Some("app"));
        assert_eq!(cli.global.format, Some(OutputFormat::Json));
        assert_eq!(cli.global.opt_level, Some(OptimizationGoal::Size));
        let Some(Command::Test { args } | Command::Bench { args }) = cli.command else {
            panic!("应解析为测试或基准命令");
        };
        assert_eq!(
            args,
            ["chosen", "--test", "forwarded", "--format", "text", "-O"]
        );
        for flag in ["--test", "--format", "--unknown"] {
            assert!(Cli::try_parse_from(["gugu", command, "chosen", flag]).is_err());
        }
    }
}

#[cfg(unix)]
#[test]
fn suite_separator_preserves_non_utf8_arguments() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    let raw = OsString::from_vec(vec![0xff, b'a']);
    for command in ["test", "bench"] {
        let cli = Cli::try_parse_from([
            OsString::from("gugu"),
            OsString::from(command),
            OsString::from("--"),
            raw.clone(),
        ])
        .unwrap();
        let Some(Command::Test { args } | Command::Bench { args }) = cli.command else {
            panic!("应解析为测试或基准命令");
        };
        assert_eq!(args.as_slice(), std::slice::from_ref(&raw));
    }
}

#[test]
fn run_separator_keeps_program_arguments_out_of_target_selection() {
    for (arguments, expected_target, expected_args) in [
        (vec!["gugu", "run"], None, vec![]),
        (vec!["gugu", "run", "--"], None, vec![]),
        (
            vec!["gugu", "run", "--", "a1", "a2"],
            None,
            vec!["a1", "a2"],
        ),
        (
            vec!["gugu", "run", "app", "--", "a1", "--format", "json"],
            Some("app"),
            vec!["a1", "--format", "json"],
        ),
        (
            vec!["gugu", "run", "--example", "demo", "--", "--", "--help"],
            None,
            vec!["--", "--help"],
        ),
    ] {
        let cli = Cli::try_parse_from(&arguments).expect("run 参数应能解析");
        assert!(cli.global.format.is_none());
        let Some(Command::Run { target_name, args }) = cli.command else {
            panic!("应解析为 run 命令");
        };
        assert_eq!(target_name.as_deref(), expected_target, "{arguments:?}");
        assert_eq!(args, expected_args, "{arguments:?}");
    }
}

#[cfg(unix)]
#[test]
fn run_separator_preserves_non_utf8_program_arguments() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let argument = OsString::from_vec(vec![0xff, b'a']);
    let cli = Cli::try_parse_from([
        OsString::from("gugu"),
        OsString::from("run"),
        OsString::from("--"),
        argument.clone(),
    ])
    .expect("程序实参不要求 UTF-8");
    let Some(Command::Run { target_name, args }) = cli.command else {
        panic!("应解析为 run 命令");
    };
    assert!(target_name.is_none());
    assert_eq!(args, [argument]);
}
