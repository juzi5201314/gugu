//! 发布与撤回共用的结果事件；短诊断模式只接收错误和警告。
use gugu_registry::YankOutcome;
use serde_json::{Value, json};

use crate::output::{OutputFormat, emit_event};

pub(super) enum Report<'a> {
    Publish {
        package: &'a str,
        checksum: &'a str,
        archive_bytes: usize,
        dry_run: bool,
        idempotent: bool,
    },
    Yank(&'a YankOutcome),
}

impl Report<'_> {
    pub(super) fn emit(self, format: OutputFormat, registry: &str) {
        if let Some((reason, payload)) = self.event(format, registry) {
            emit_event(reason, payload);
        }
    }

    fn event(&self, format: OutputFormat, registry: &str) -> Option<(&'static str, Value)> {
        if format == OutputFormat::JsonDiagnosticShort {
            return None;
        }
        Some(match self {
            Self::Publish {
                package,
                checksum,
                archive_bytes,
                dry_run,
                idempotent,
            } => (
                "publish-result",
                json!({ "registry": registry, "package": package, "checksum": checksum,
                    "archive_bytes": archive_bytes, "dry_run": dry_run, "idempotent": idempotent }),
            ),
            Self::Yank(outcome) => (
                "yank-result",
                json!({ "registry": registry, "package": format!("{}@{}", outcome.name, outcome.vers),
                    "yanked": outcome.yanked }),
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_results_keep_their_fields_but_not_in_short_diagnostic_mode() {
        let registry = "https://registry.example.invalid/index/";
        let package = "acme/core@1.2.3";
        for (dry_run, idempotent) in [(true, false), (false, false), (false, true)] {
            let report = Report::Publish {
                package,
                checksum: "abc",
                archive_bytes: 123,
                dry_run,
                idempotent,
            };
            let expected = json!({"registry":registry, "package":package, "checksum":"abc",
                "archive_bytes":123, "dry_run":dry_run, "idempotent":idempotent});
            for format in [OutputFormat::Text, OutputFormat::Json] {
                assert_eq!(
                    report.event(format, registry),
                    Some(("publish-result", expected.clone()))
                );
            }
            assert_eq!(
                report.event(OutputFormat::JsonDiagnosticShort, registry),
                None
            );
        }
        for yanked in [true, false] {
            let outcome = YankOutcome {
                name: "acme/core".into(),
                vers: "1.2.3".into(),
                yanked,
            };
            let report = Report::Yank(&outcome);
            let expected = json!({"registry":registry, "package":package, "yanked":yanked});
            for format in [OutputFormat::Text, OutputFormat::Json] {
                assert_eq!(
                    report.event(format, registry),
                    Some(("yank-result", expected.clone()))
                );
            }
            assert_eq!(
                report.event(OutputFormat::JsonDiagnosticShort, registry),
                None
            );
        }
    }
}
