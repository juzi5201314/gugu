//! 执行命令先检查选择器，再解析项目。不能忽略用户点名的目标而执行默认集合。
use std::fs;

use gugu_compiler::{Package, TargetKind, TargetSelection};

use crate::{GlobalArgs, RunDomain, target_selection};

#[derive(Debug)]
pub(super) enum RunSelector {
    Bin(Option<String>),
    Example(String),
}

impl RunSelector {
    pub(super) fn parse(
        positional: Option<&str>,
        options: &GlobalArgs,
    ) -> Result<Self, &'static str> {
        let explicit = positional.map(str::to_owned);
        match target_selection(options) {
            TargetSelection::DefaultBuild => Ok(Self::Bin(explicit)),
            TargetSelection::Bin(Some(name)) if positional.is_some_and(|value| value != name) => {
                Err("gugu run 的位置目标与 --bin 指定的名称不一致")
            }
            TargetSelection::Bin(name) => Ok(Self::Bin(explicit.or(name))),
            TargetSelection::Example(Some(name)) if explicit.is_none() => Ok(Self::Example(name)),
            TargetSelection::Example(_) => Err("gugu run 的位置 target 与 --example 不能同时使用"),
            TargetSelection::Lib => Err("gugu run 不支持 --lib"),
            TargetSelection::Test(_) => Err("gugu run 不支持 --test"),
            TargetSelection::Bench(_) => Err("gugu run 不支持 --bench"),
            TargetSelection::All => Err("gugu run 不支持 --all-targets"),
        }
    }

    pub(super) fn resolve(
        self,
        package: &Package,
    ) -> Result<(TargetSelection, TargetKind), String> {
        match self {
            Self::Example(name) => Ok((TargetSelection::Example(Some(name)), TargetKind::Example)),
            Self::Bin(explicit) => {
                let name = match explicit {
                    Some(name) => name,
                    None => default_bin(package)?,
                };
                Ok((TargetSelection::Bin(Some(name)), TargetKind::Bin))
            }
        }
    }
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

/// 没有位置参数和显式 bin 名时，先用 default-run，再尝试唯一 bin。
fn default_bin(package: &Package) -> Result<String, String> {
    let bins = package
        .targets()
        .iter()
        .filter(|target| target.kind() == TargetKind::Bin)
        .collect::<Vec<_>>();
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

#[derive(Debug)]
pub(super) struct SuiteSelection {
    pub(super) targets: TargetSelection,
    pub(super) domain: RunDomain,
    pub(super) kinds: &'static [TargetKind],
}

impl SuiteSelection {
    pub(super) fn parse(test: bool, options: &GlobalArgs) -> Result<Self, String> {
        use TargetKind::{Bench, Lib, Test};
        let command = if test { "test" } else { "bench" };
        let targets = match target_selection(options) {
            TargetSelection::DefaultBuild if test => TargetSelection::Test(None),
            TargetSelection::DefaultBuild => TargetSelection::Bench(None),
            TargetSelection::Bin(_) => return Err(format!("gugu {command} 不支持 --bin")),
            TargetSelection::Example(_) => return Err(format!("gugu {command} 不支持 --example")),
            TargetSelection::Bench(_) if test => return Err("gugu test 不支持 --bench".to_owned()),
            selection => selection,
        };
        let kinds: &'static [TargetKind] = match (&targets, test) {
            (TargetSelection::Lib, _) => &[Lib],
            (_, true) => &[Lib, Test],
            (_, false) => &[Lib, Test, Bench],
        };
        Ok(Self {
            targets,
            domain: if test {
                RunDomain::Test
            } else {
                RunDomain::Bench
            },
            kinds,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn options(command: &str, args: &[&str]) -> GlobalArgs {
        crate::Cli::try_parse_from(["gugu", command].into_iter().chain(args.iter().copied()))
            .unwrap()
            .global
    }

    #[test]
    fn execution_help_lists_exactly_the_supported_target_selectors() {
        for command in ["run", "test", "bench"] {
            let help = crate::Cli::try_parse_from(["gugu", command, "--help"])
                .unwrap_err()
                .to_string();
            for args in [
                &["--lib"][..],
                &["--bin", "app"],
                &["--test", "unit"],
                &["--bench", "speed"],
                &["--example", "demo"],
                &["--all-targets"],
            ] {
                let opts = options(command, args);
                let accepted = if command == "run" {
                    RunSelector::parse(None, &opts).is_ok()
                } else {
                    SuiteSelection::parse(command == "test", &opts).is_ok()
                };
                let listed = help
                    .lines()
                    .any(|line| line.split_whitespace().next() == Some(args[0]));
                assert_eq!(listed, accepted, "{command}: {args:?}");
            }
        }
    }

    #[test]
    fn incompatible_execution_selectors_do_not_fall_back_to_default_targets() {
        for args in [
            &["--lib"][..],
            &["--test", "unit"],
            &["--bench", "speed"],
            &["--all-targets"],
        ] {
            let error = RunSelector::parse(None, &options("run", args)).unwrap_err();
            assert!(error.contains(args[0]));
        }
        for (command, test) in [("test", true), ("bench", false)] {
            for args in [&["--bin"][..], &["--bin", "demo"], &["--example", "demo"]] {
                let error = SuiteSelection::parse(test, &options(command, args)).unwrap_err();
                assert!(error.contains(args[0]));
            }
        }
        let opts = options("test", &["--bench", "speed"]);
        assert!(
            SuiteSelection::parse(true, &opts)
                .unwrap_err()
                .contains("--bench")
        );
    }

    #[test]
    fn run_never_ignores_a_conflicting_named_bin() {
        for (args, conflict) in [
            (&["run", "app", "--bin", "other"][..], true),
            (&["run", "--bin", "other", "app"], true),
            (&["--bin", "other", "run", "app"], true),
            (&["run", "app", "--bin", "app"], false),
            (&["run", "app", "--bin"], false),
            (&["run", "app", "--", "--bin", "other"], false),
            (&["run", "--bin", "app"], false),
        ] {
            let mut cli =
                crate::Cli::try_parse_from(["gugu"].into_iter().chain(args.iter().copied()))
                    .unwrap();
            cli.global.normalize_bin();
            let Some(crate::Command::Run { target_name, .. }) = cli.command else {
                panic!("应解析为 run 命令");
            };
            let selector = RunSelector::parse(target_name.as_deref(), &cli.global);
            if conflict {
                assert!(selector.unwrap_err().contains("--bin"), "{args:?}");
            } else {
                assert!(
                    matches!(selector, Ok(RunSelector::Bin(Some(name))) if name == "app"),
                    "{args:?}"
                );
            }
        }
    }

    #[test]
    fn named_test_targets_can_run_in_either_suite_without_widening_the_selection() {
        for (command, test, domain) in [
            ("test", true, RunDomain::Test),
            ("bench", false, RunDomain::Bench),
        ] {
            let selected =
                SuiteSelection::parse(test, &options(command, &["--test", "unit"])).unwrap();
            assert_eq!(selected.targets, TargetSelection::Test(Some("unit".into())));
            assert_eq!(selected.domain, domain);
            let lib = SuiteSelection::parse(test, &options(command, &["--lib"])).unwrap();
            assert_eq!(lib.kinds, [TargetKind::Lib]);
            let all = SuiteSelection::parse(test, &options(command, &["--all-targets"])).unwrap();
            assert_eq!(all.targets, TargetSelection::All);
            assert_eq!(all.kinds.contains(&TargetKind::Bench), !test);
        }
    }
}
