//! registry 操作的结果事件；短诊断模式只接收错误和警告。
use std::collections::BTreeSet;

use gugu_compiler::{LockGraph, LockedPackage, PackageId, PackageSource};
use gugu_registry::{YankOutcome, normalize_index_url};
use serde_json::{Value, json};

use super::RegistryFetch;
use crate::output::{OutputFormat, emit_event};
use crate::{GlobalArgs, commands::format_of};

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

impl RegistryFetch {
    /// 只在锁文件检查、必要的输入校验和写回都成功后报告最终结果。
    /// 精确更新只处理元数据，不应将它误报为缓存或 vendor 命中。
    pub(crate) fn emit_resolved(
        &self,
        graph: &LockGraph,
        options: &GlobalArgs,
        downloaded: Option<&BTreeSet<PackageId>>,
    ) {
        if format_of(options) != OutputFormat::Json {
            return;
        }
        for package in &graph.packages {
            if let Some(payload) = self.resolved_payload(package, options.vendor, downloaded) {
                emit_event("package-resolve", payload);
            }
        }
    }

    fn resolved_payload(
        &self,
        package: &LockedPackage,
        vendor: bool,
        downloaded: Option<&BTreeSet<PackageId>>,
    ) -> Option<Value> {
        let id = &package.id;
        let PackageSource::Registry { registry } = id.source() else {
            return None;
        };
        let input = match downloaded {
            None => "metadata",
            Some(_) if vendor => "vendor",
            Some(ids) if ids.contains(id) => "download",
            Some(_) => "cache",
        };
        let name = id.name();
        let version = id.version().to_string();
        let yanked = self
            .refreshed
            .contains(&(registry.clone(), name.to_owned()))
            .then(|| {
                self.yanked
                    .contains(&(registry.clone(), name.to_owned(), version.clone()))
            });
        // 只展示规范 registry 身份，不把来源不明的旧锁字段原样写入事件。
        let source = match normalize_index_url(registry) {
            Ok(identity) if &identity == registry => id.source().to_string(),
            _ => "registry+<redacted>".to_owned(),
        };
        Some(json!({
            "package_id": format!("{name}@{version} ({source})"),
            "name": name,
            "version": version,
            "source": source,
            "checksum": package.checksum,
            "yanked": yanked,
            "input": input,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_events_distinguish_inputs_and_unknown_yanked_status() {
        use gugu_compiler::Version;

        let registry = "https://test.example.invalid/registry/".to_owned();
        let package = LockedPackage {
            id: PackageId::new(
                "acme/core",
                Version::new(1, 2, 3),
                PackageSource::Registry {
                    registry: registry.clone(),
                },
            ),
            checksum: Some("a".repeat(64)),
            dependencies: Vec::new(),
            features: Default::default(),
        };
        let mut fetch = RegistryFetch {
            default_identity: registry.clone(),
            candidates: Vec::new(),
            refreshed: BTreeSet::new(),
            yanked: BTreeSet::new(),
        };
        let empty = BTreeSet::new();
        let downloaded = [package.id.clone()].into();
        for (vendor, ids, input) in [
            (false, Some(&empty), "cache"),
            (false, Some(&downloaded), "download"),
            (true, Some(&empty), "vendor"),
            (true, None, "metadata"),
        ] {
            let payload = fetch.resolved_payload(&package, vendor, ids).unwrap();
            assert_eq!(payload["input"], input);
            assert!(payload["yanked"].is_null());
            assert_eq!(payload["package_id"], package.id.to_string());
            assert_eq!(payload["source"], format!("registry+{registry}"));
            assert_eq!(payload["checksum"], "a".repeat(64));
        }
        fetch
            .refreshed
            .insert((registry.clone(), "acme/core".into()));
        let yanked = |fetch: &RegistryFetch| {
            fetch.resolved_payload(&package, false, None).unwrap()["yanked"].as_bool()
        };
        assert_eq!(yanked(&fetch), Some(false));
        fetch
            .yanked
            .insert((registry, "acme/core".into(), "1.2.3".into()));
        assert_eq!(yanked(&fetch), Some(true));
    }

    #[test]
    fn resolution_reports_never_print_unrecognized_registry_fields_or_local_paths() {
        use gugu_compiler::Version;
        let fetch = RegistryFetch {
            default_identity: String::new(),
            candidates: Vec::new(),
            refreshed: BTreeSet::new(),
            yanked: BTreeSet::new(),
        };
        let mut package = LockedPackage {
            id: PackageId::new(
                "acme/core",
                Version::new(1, 0, 0),
                PackageSource::Registry {
                    registry: "legacy-origin".into(),
                },
            ),
            checksum: Some("a".repeat(64)),
            dependencies: Vec::new(),
            features: Default::default(),
        };
        let payload = fetch.resolved_payload(&package, false, None).unwrap();
        assert_eq!(payload["source"], "registry+<redacted>");
        assert!(!payload.to_string().contains("legacy-origin"));
        package.id = PackageId::new(
            "app",
            Version::new(1, 2, 3),
            PackageSource::Path { path: ".".into() },
        );
        assert!(fetch.resolved_payload(&package, false, None).is_none());
    }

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
