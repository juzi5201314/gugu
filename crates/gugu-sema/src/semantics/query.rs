//! query 身份包含源码和 cfg 输入，缓存诊断只保存逻辑位置并重绑定当前 SourceMap。
use super::{CheckedSemantics, checker, model::Model, output::SCHEMA_VERSION};
use crate::query::{QueryEngine, QueryError, QueryKey, QueryKind};
use crate::{Diagnostic, DiagnosticCode, SourceMap};

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredDiagnostic {
    severity: crate::Severity,
    sequence: u32,
    code: DiagnosticCode,
    message: String,
    location: Option<(String, u32, u32, u32)>,
}

fn check_values(
    model: &mut Model<'_>,
    sources: &SourceMap,
    cfg: &super::super::cfg::CfgContext,
    queries: &QueryEngine,
    installed: Option<&crate::sema_prefix::SemaPrefix>,
) -> Result<(CheckedSemantics, crate::query::DependencyFingerprint), Vec<Diagnostic>> {
    // 检查器按需请求数组长度等形状，不先求用户初始化器，也不回读计算中的 TypeCheck。
    let mut output = checker::check(model, sources, installed, cfg.target())?;
    model.constant_types.finish(&output.bodies);
    let (mut early, dependency) =
        super::comptime::evaluate(model, &output, sources, cfg, queries, installed)?;
    if let Some(prefix) = installed {
        let mut constants = prefix.early_constants().constants.clone();
        constants.extend(early.constants.suffix_mut().drain(..));
        early.constants = constants;
        early.verify().map_err(|error| vec![error])?;
    }
    output.early_constants = early;
    Ok((output, dependency))
}

pub(super) fn check(
    model: &mut Model<'_>,
    sources: &SourceMap,
    cfg: &super::super::cfg::CfgContext,
    queries: &QueryEngine,
    installed: Option<&crate::sema_prefix::SemaPrefix>,
) -> Result<(CheckedSemantics, crate::query::DependencyFingerprint), Vec<Diagnostic>> {
    // 动态嵌入路径属于输入，必须在构造包含它们的查询键之前完成实际读取。
    let prechecked = model
        .reads_embedded_files()
        .then(|| check_values(model, sources, cfg, queries, installed));
    let mut hash = blake3::Hasher::new_derive_key("gugu-type-check-input-v2");
    let configuration = format!("{cfg:?}");
    hash.update(configuration.as_bytes());
    for source in sources.snapshots() {
        hash.update(&(source.logical_path().len() as u64).to_le_bytes());
        hash.update(source.logical_path().as_bytes());
        hash.update(&source.content_hash());
    }
    hash.update(&model.name_fingerprint());
    hash.update(&super::comptime::registry::summary());
    if let Some(embed) = &model.embed {
        embed.hash_recorded_inputs(&mut hash);
    }
    // 类型检查的输出在两条加载路径上完全相同（内建 body 取自前缀、用户 body 现算），
    // 因此查询键只由世界身份决定；把前缀折进键会让依赖指纹带着模式差异流进下游内容。
    let input_fingerprint = *hash.finalize().as_bytes();
    let key = QueryKey::new(QueryKind::TypeCheck, SCHEMA_VERSION, input_fingerprint);
    let mut fresh = None;
    let result = queries.compute(key.clone(), |context| {
        for source in sources.snapshots() {
            context.record_dependency(
                QueryKey::new(QueryKind::SourceSnapshot, 1, source.logical_path()),
                source.content_hash(),
            );
        }
        context.record_dependency(
            QueryKey::new(QueryKind::Configure, 1, b"cfg"),
            *blake3::hash(configuration.as_bytes()).as_bytes(),
        );
        context.record_dependency(
            QueryKey::new(
                QueryKind::ResolveImports,
                crate::names::IMPORT_SCHEMA,
                b"names",
            ),
            model.name_fingerprint(),
        );
        match prechecked.unwrap_or_else(|| check_values(model, sources, cfg, queries, installed)) {
            Ok((mut output, early_dependency)) => {
                context.record_dependency(
                    early_dependency.key().clone(),
                    early_dependency.fingerprint(),
                );
                output.input_fingerprint = input_fingerprint;
                let payload = installed
                    .and_then(|prefix| prefix.encode_checked(&output))
                    .unwrap_or_else(|| {
                        crate::canonical::to_vec(&output).expect("语义 schema 编码")
                    });
                fresh = Some(output);
                Ok((payload, Vec::new()))
            }
            Err(errors) => Err(store_errors(&errors)),
        }
    });
    match result {
        Ok(result) => {
            let output = match fresh {
                // checker 已完整验证现算结果；仅缓存解码需要重新验证。
                Some(output) => output,
                None => {
                    let output: CheckedSemantics = crate::canonical::from_slice(result.payload())
                        .map_err(|_| {
                        vec![Diagnostic::error(
                            DiagnosticCode::InvalidType,
                            "类型 query 缓存 schema 不合法",
                            None,
                        )]
                    })?;
                    output.verify(model, sources).map_err(|error| vec![error])?;
                    model.constant_types.finish(&output.bodies);
                    model.constant_types.restore_shapes(&output.early_constants);
                    output
                }
            };
            Ok((
                output,
                crate::query::DependencyFingerprint::new(key, result.fingerprint()),
            ))
        }
        Err(error) => Err(restore_errors(error, sources)),
    }
}

pub fn store_errors(errors: &[Diagnostic]) -> QueryError {
    let stored: Vec<_> = errors
        .iter()
        .map(|error| StoredDiagnostic {
            severity: error.severity(),
            sequence: error.sequence(),
            code: error.code(),
            message: error.message().to_owned(),
            location: error.span().map(|span| {
                (
                    span.path().to_string_lossy().into_owned(),
                    span.start(),
                    span.end(),
                    span.expansion().as_u32(),
                )
            }),
        })
        .collect();
    QueryError::Failed(serde_json::to_string(&stored).expect("诊断 schema 序列化"))
}

pub fn restore_errors(error: QueryError, sources: &SourceMap) -> Vec<Diagnostic> {
    let QueryError::Failed(stored) = error else {
        return vec![Diagnostic::error(
            DiagnosticCode::InvalidType,
            error.to_string(),
            None,
        )];
    };
    let Ok(errors) = serde_json::from_str::<Vec<StoredDiagnostic>>(&stored) else {
        return vec![Diagnostic::error(
            DiagnosticCode::InvalidType,
            "查询诊断缓存 schema 不合法",
            None,
        )];
    };
    errors
        .into_iter()
        .map(|error| {
            let span = match error.location {
                Some((path, start, end, expansion)) => {
                    let Some(file) = sources.file_id(&path) else {
                        return Diagnostic::error(
                            DiagnosticCode::InvalidType,
                            "查询诊断引用未知源码",
                            None,
                        );
                    };
                    match sources.span(
                        file,
                        start as usize,
                        end as usize,
                        crate::ExpansionId::new(expansion),
                    ) {
                        Ok(span) => Some(span),
                        Err(_) => {
                            return Diagnostic::error(
                                DiagnosticCode::InvalidType,
                                "查询诊断源码位置不合法",
                                None,
                            );
                        }
                    }
                }
                None => None,
            };
            Diagnostic::new(
                error.severity,
                error.code,
                error.message,
                span,
                error.sequence,
            )
        })
        .collect()
}
