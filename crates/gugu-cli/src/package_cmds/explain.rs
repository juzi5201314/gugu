//! 诊断目录、帮助和单条解释共用同一份登记表。

use std::fmt::{self, Write};

use gugu_compiler::DiagnosticCode;

use crate::{commands::fail, output::OutputFormat};

const CODED_LINTS: [(DiagnosticCode, &str); 8] = [
    (DiagnosticCode::LargeCopy, "large_copy"),
    (DiagnosticCode::UnusedMustUse, "unused_must_use"),
    (DiagnosticCode::MissingDocs, "missing_docs"),
    (DiagnosticCode::Unused, "unused"),
    (DiagnosticCode::DeadCode, "dead_code"),
    (DiagnosticCode::NonSnakeCase, "non_snake_case"),
    (DiagnosticCode::NonUpperCamelCase, "non_upper_camel_case"),
    (DiagnosticCode::NonScreamingCase, "non_screaming_case"),
];

const NAMED_LINTS: [(&str, &str); 3] = [
    (
        "bad_initialism",
        "名称中的 initialism 大小写不一致。请按命名规则统一缩写词的大小写。",
    ),
    (
        "long_line",
        "可拆分代码行超过 100 列或独立注释行超过 80 列。请合理换行，可用 gugu fmt 整理代码。",
    ),
    (
        "use_order",
        "use 区域不符合稳定排序规则。请运行 gugu fmt，或按模块路径与导入名称整理顺序。",
    ),
];

pub(crate) fn lint_help() -> String {
    let mut help = String::from("可用诊断码或 lint 名查询（不区分大小写）：");
    for (code, name) in CODED_LINTS {
        write!(help, "\n  {code}  {name}").expect("写入字符串");
    }
    help.push_str("\n\n仅用 lint 名查询：");
    for (name, _) in NAMED_LINTS {
        write!(help, "\n  {name}").expect("写入字符串");
    }
    help
}

#[derive(Clone, Copy)]
enum ExplanationName {
    Registered(DiagnosticCode),
    Named(&'static str),
}

impl fmt::Display for ExplanationName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registered(code) => fmt::Debug::fmt(code, formatter),
            Self::Named(name) => formatter.write_str(name),
        }
    }
}

impl serde::Serialize for ExplanationName {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

// 直接序列化时延续旧 JSON 对象的字段顺序。
#[derive(serde::Serialize)]
struct Explanation {
    code: &'static str,
    description: &'static str,
    lint: Option<&'static str>,
    name: ExplanationName,
}

impl Explanation {
    fn registered(code: DiagnosticCode) -> Self {
        Self {
            code: code.as_str(),
            description: code.description(),
            lint: CODED_LINTS
                .into_iter()
                .find_map(|(c, name)| (c == code).then_some(name)),
            name: ExplanationName::Registered(code),
        }
    }

    fn named((name, description): (&'static str, &'static str)) -> Self {
        Self {
            code: name,
            description,
            lint: Some(name),
            name: ExplanationName::Named(name),
        }
    }

    fn write_title(&self, output: &mut String) {
        if matches!(self.name, ExplanationName::Registered(_)) {
            output.push_str(self.code);
            output.push(' ');
        }
        write!(output, "{}", self.name).expect("写入字符串");
    }
}

#[derive(serde::Serialize)]
struct ExplanationReport {
    code: &'static str,
    description: &'static str,
    kind: &'static str,
    name: ExplanationName,
}

#[derive(serde::Serialize)]
struct ExplanationList {
    entries: ExplanationEntries,
    kind: &'static str,
}

struct ExplanationEntries;

impl serde::Serialize for ExplanationEntries {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(explanation_entries())
    }
}

fn explanation_entries() -> impl Iterator<Item = Explanation> {
    DiagnosticCode::ALL
        .into_iter()
        .map(Explanation::registered)
        .chain(NAMED_LINTS.into_iter().map(Explanation::named))
}

fn explain_code(query: &str) -> Option<DiagnosticCode> {
    let query = query.trim();
    CODED_LINTS
        .into_iter()
        .find_map(|(code, name)| name.eq_ignore_ascii_case(query).then_some(code))
        .or_else(|| {
            DiagnosticCode::ALL
                .into_iter()
                .find(|code| code.as_str().eq_ignore_ascii_case(query))
        })
}

fn explain_lint(query: &str) -> Option<Explanation> {
    NAMED_LINTS
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(query.trim()))
        .map(Explanation::named)
}

pub(crate) fn run_explain(code: Option<&str>, format: OutputFormat) -> i32 {
    let report = match code {
        Some(code) => explain_report(code, format),
        None => Ok(list_report(format)),
    };
    match report {
        Ok(Some(result)) => println!("{result}"),
        Ok(None) => {}
        Err(message) => return fail(format, 2, message),
    }
    0
}

fn explain_report(query: &str, format: OutputFormat) -> Result<Option<String>, String> {
    let entry = explain_code(query)
        .map(Explanation::registered)
        .or_else(|| explain_lint(query))
        .ok_or_else(|| format!("未登记的诊断码或 lint 名：`{query}`"))?;
    Ok(match format {
        OutputFormat::Text => {
            let mut text = String::new();
            entry.write_title(&mut text);
            text.push('\n');
            text.push_str(entry.description);
            Some(text)
        }
        OutputFormat::Json => Some(
            serde_json::to_string(&ExplanationReport {
                code: entry.code,
                description: entry.description,
                kind: "explain",
                name: entry.name,
            })
            .expect("序列化内置诊断说明"),
        ),
        OutputFormat::JsonDiagnosticShort => None,
    })
}

fn list_report(format: OutputFormat) -> Option<String> {
    match format {
        OutputFormat::Text => {
            let mut text = String::new();
            for (i, entry) in explanation_entries().enumerate() {
                if i != 0 {
                    text.push('\n');
                }
                entry.write_title(&mut text);
                if let (ExplanationName::Registered(_), Some(lint)) = (entry.name, entry.lint) {
                    write!(text, " ({lint})").expect("写入字符串");
                }
            }
            Some(text)
        }
        OutputFormat::Json => Some(
            serde_json::to_string(&ExplanationList {
                entries: ExplanationEntries,
                kind: "explain-list",
            })
            .expect("序列化内置诊断目录"),
        ),
        OutputFormat::JsonDiagnosticShort => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explain_does_not_load_build_config_but_keeps_usage_checks() {
        use crate::Cli;
        use clap::Parser;
        use std::ffi::OsString;

        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("broken.toml");
        std::fs::write(&config, "[build\n").unwrap();
        let root = [
            OsString::from("gugu"),
            OsString::from("--config"),
            config.into_os_string(),
            OsString::from("--format"),
            OsString::from("json"),
        ];
        let execute = |args: &[&str]| {
            let cli = Cli::try_parse_from(
                root.iter()
                    .cloned()
                    .chain(args.iter().copied().map(OsString::from)),
            )
            .unwrap();
            crate::execute(cli, false)
        };
        assert_eq!(execute(&["explain", "E0038"]), 0);
        assert_eq!(execute(&["explain", "--list"]), 0);
        assert_eq!(execute(&["explain", "E9999"]), 2);
        assert_eq!(execute(&["explain", "E0038", "-Z", "dump-gir"]), 2);
    }

    #[test]
    fn explanation_results_are_not_diagnostics() {
        for (query, heading) in [("e0063", "E0063 MissingDocs"), ("LONG_LINE", "long_line")] {
            let text = explain_report(query, OutputFormat::Text).unwrap().unwrap();
            let (title, description) = text.split_once('\n').unwrap();
            assert_eq!(title, heading);
            let json = explain_report(query, OutputFormat::Json).unwrap().unwrap();
            let result: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(result.to_string(), json);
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
            let padded = format!("\u{2003}{} \t", code.as_str().to_ascii_lowercase());
            assert_eq!(explain_code(&padded), Some(code));
            assert!(!code.description().is_empty(), "{code} 缺少解释");
        }
        let mut root = crate::help_tree();
        let help = root
            .find_subcommand_mut("explain")
            .unwrap()
            .render_help()
            .to_string();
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
            let label = format!("{code}  {lint}");
            assert!(help.lines().any(|line| line.trim() == label), "{label}");
            assert_eq!(
                explain_report(lint, OutputFormat::Json),
                explain_report(&code.to_string(), OutputFormat::Json)
            );
        }
        assert_eq!(explain_code(" e0038 "), Some(DiagnosticCode::InvalidType));
        assert!(explain_code("E9999").is_none());
        for lint in ["bad_initialism", "long_line", "use_order"] {
            assert!(
                !explain_lint(lint)
                    .expect("已登记 lint 有说明")
                    .description
                    .is_empty()
            );
            assert!(help.lines().any(|line| line.trim() == lint), "{lint}");
        }
        assert!(explain_lint("not_a_lint").is_none());
    }

    #[test]
    fn explain_list_is_complete_in_stable_order_and_round_trips_each_query() {
        let json = list_report(OutputFormat::Json).unwrap();
        let catalog: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(catalog.to_string(), json);
        assert_eq!(catalog["kind"], "explain-list");
        let entries = catalog["entries"].as_array().unwrap();
        let names = DiagnosticCode::ALL
            .into_iter()
            .map(|c| c.to_string())
            .chain(["bad_initialism", "long_line", "use_order"].map(String::from));
        assert!(
            entries
                .iter()
                .map(|e| e["code"].as_str().unwrap())
                .eq(names)
        );
        assert_eq!(entries.iter().filter(|e| !e["lint"].is_null()).count(), 11);
        for entry in entries {
            let code = entry["code"].as_str().unwrap();
            let query = entry["lint"].as_str().unwrap_or(code);
            let single = explain_report(query, OutputFormat::Json).unwrap().unwrap();
            let single: serde_json::Value = serde_json::from_str(&single).unwrap();
            for field in ["code", "name", "description"] {
                assert_eq!(single[field], entry[field], "{query} {field}");
            }
        }
        let text = list_report(OutputFormat::Text).unwrap();
        assert_eq!(text.lines().count(), entries.len());
        for (line, entry) in text.lines().zip(entries) {
            let code = entry["code"].as_str().unwrap();
            let name = entry["name"].as_str().unwrap();
            let expected = match (code == name, entry["lint"].as_str()) {
                (true, _) => name.to_owned(),
                (false, Some(lint)) => format!("{code} {name} ({lint})"),
                (false, None) => format!("{code} {name}"),
            };
            assert_eq!(line, expected);
        }
        assert!(text.starts_with("E0001 SourceRead\n"));
        assert!(text.contains("\nE0064 Unused (unused)\n"));
        assert!(text.ends_with("\nbad_initialism\nlong_line\nuse_order"));
        assert_eq!(list_report(OutputFormat::JsonDiagnosticShort), None);
    }

    #[test]
    fn explain_requires_exactly_one_of_code_and_list() {
        use crate::{Cli, Command};
        use clap::Parser;
        let cli = Cli::try_parse_from(["gugu", "explain", "--list", "--format", "json"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Explain {
                code: None,
                list: true
            })
        ));
        for args in [
            vec![],
            vec!["E0001", "--list"],
            vec!["--list", "unused"],
            vec!["--list", "--list"],
        ] {
            assert!(Cli::try_parse_from(["gugu", "explain"].into_iter().chain(args)).is_err());
        }
    }
}
