use super::*;
use crate::query::{DependencyFingerprint, QueryEngine, QueryKey, QueryKind};

/// `LowerHir` 的记录 schema；键内容变化时递增。
pub const LOWER_SCHEMA: u32 = 23;

#[expect(
    clippy::too_many_arguments,
    reason = "HIR lowering 需要语义结果、依赖指纹与 query 上下文"
)]
pub(super) fn lower(
    model: &Model<'_>,
    names: &NameResolution,
    checked: &CheckedSemantics,
    sources: &SourceMap,
    entry: Option<CallableId>,
    dependency: &DependencyFingerprint,
    queries: &QueryEngine,
    prefix: Option<&crate::sema_prefix::SemaPrefix>,
) -> Result<(hir::Validated, identity::Identities, DependencyFingerprint), Vec<Diagnostic>> {
    let mut hash = blake3::Hasher::new_derive_key("gugu-lower-hir-input-v1");
    hash.update(&dependency.fingerprint());
    if let Some(entry) = entry {
        hash.update(model.modules[entry.module].path.as_bytes());
        hash.update(b"main");
    }
    for expansion in sources.expansions() {
        hash.update(&expansion.parent().as_u32().to_le_bytes());
        hash.update(&expansion.source_hash());
        hash.update(expansion.macro_call().path().as_os_str().as_encoded_bytes());
        hash.update(&expansion.macro_call().start().to_le_bytes());
        hash.update(&expansion.macro_call().end().to_le_bytes());
    }
    let lower_input_fingerprint = *hash.finalize().as_bytes();
    // 世界身份只由源码与依赖决定；物化前缀进记忆化键，不进世界身份——两条加载路径必须给出
    // 同一种编号无关指纹，而缓存仍不能把另一份物化表的派生结果当成自己的。
    let mut key_hash = blake3::Hasher::new_derive_key("gugu-lower-hir-key-v1");
    key_hash.update(&lower_input_fingerprint);
    key_hash.update(&prefix.map_or([0u8; 32], |prefix| prefix.identity()));
    let key_fingerprint = *key_hash.finalize().as_bytes();
    let key = QueryKey::new(QueryKind::LowerHir, LOWER_SCHEMA, key_fingerprint);
    let (definitions, identities, builtin) =
        identity::collect(model, names, checked, sources, prefix).map_err(|error| vec![error])?;
    let mut fresh = None;
    let result = queries.compute(key.clone(), |context| {
        context.record_dependency(dependency.key().clone(), dependency.fingerprint());
        match Builder::new(
            model,
            &identities,
            definitions,
            checked,
            sources,
            entry,
            InstalledBlock {
                fragment: prefix.map(|prefix| prefix.hir()),
                type_index: prefix.map(|prefix| prefix.type_index()),
                builtin,
            },
        )
        .and_then(Builder::build)
        {
            Ok(mut module) => {
                module.input_fingerprint = lower_input_fingerprint;
                let (validated, canonical) =
                    hir::Validated::freeze_with_prefix(module, prefix.map(|prefix| prefix.hir()))
                        .map_err(|error| super::super::query::store_errors(&[error]))?;
                fresh = Some(validated);
                Ok((canonical, Vec::new()))
            }
            Err(error) => Err(super::super::query::store_errors(&[error])),
        }
    });
    let result = result.map_err(|error| super::super::query::restore_errors(error, sources))?;
    let dependency = DependencyFingerprint::new(key, result.fingerprint());
    if let Some(validated) = fresh {
        return Ok((validated, identities, dependency));
    }
    let module: hir::Module = crate::canonical::from_slice(result.payload())
        .map_err(|_| vec![invalid("HIR query 缓存 schema 不合法")])?;
    if module.input_fingerprint != lower_input_fingerprint {
        return Err(vec![invalid("HIR query 输入身份不匹配")]);
    }
    let (validated, canonical) = hir::Validated::freeze(module).map_err(|error| vec![error])?;
    if canonical != result.payload() {
        return Err(vec![invalid("HIR query 结果不是规范序列化")]);
    }
    Ok((validated, identities, dependency))
}

fn invalid(message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::InvalidType, message, None)
}
