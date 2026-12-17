//! 执行命令先检查选择器，再解析项目。不能忽略用户点名的目标而执行默认集合。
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

/// 没有位置参数和显式 bin 名时，先用 default-run，再尝试唯一 bin。
fn default_bin(package: &Package) -> Result<String, String> {
    let mut bins = package
        .targets()
        .iter()
        .filter(|target| target.kind() == TargetKind::Bin);
    if let Some(name) = package.default_run() {
        if bins.any(|target| target.name() == name) {
            return Ok(name.to_owned());
        }
        return Err(format!("default-run `{name}` 不是已发现的 bin target"));
    }
    match bins.next() {
        Some(bin) if bins.next().is_none() => Ok(bin.name().to_owned()),
        None => Err(format!(
            "package `{}` 没有 bin target",
            package.package_name()
        )),
        Some(_) => Err(format!(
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

    #[test]
    fn default_run_and_bins_come_from_the_same_project_discovery() {
        use gugu_compiler::Project;
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write_manifest = |name: &str| {
            fs::write(
                root.join("gugu.toml"),
                format!("[package]\nname = \"app\"\ndefault-run = \"{name}\"\n"),
            )
            .unwrap();
        };
        fs::create_dir_all(root.join("src/bin")).unwrap();
        for name in ["left", "right"] {
            fs::write(root.join(format!("src/bin/{name}.gg")), "fn main() {}\n").unwrap();
        }
        write_manifest("left");
        let old = Project::discover(root).unwrap();
        write_manifest("right");
        let new = Project::discover(root).unwrap();
        for (project, expected) in [(&old, "left"), (&new, "right")] {
            let package = project.current_package().unwrap();
            assert_eq!(default_bin(package).unwrap(), expected);
        }
        write_manifest("missing");
        let invalid = Project::discover(root).unwrap();
        let package = invalid.current_package().unwrap();
        assert!(default_bin(package).unwrap_err().contains("missing"));
        let explicit = RunSelector::Bin(Some("left".to_owned()));
        assert_eq!(
            explicit.resolve(package).unwrap().0,
            TargetSelection::Bin(Some("left".to_owned()))
        );
    }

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
