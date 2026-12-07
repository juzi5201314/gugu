//! 构建期保存完成 cfg 与源码展开的内建 AST，加载期只安装源码身份与解析结果。

use crate::ast::{AstArena, AstFile, ItemId, ItemKind};
use crate::cfg::ConfiguredAst;
use crate::expand::ExpansionInputs;
use crate::sema_prefix::invalid;
use crate::source::{
    ExpansionId, ExpansionInput, SourceFileId, SourceMap, SourceSlot, SourceSnapshot, Span,
};
use crate::token::{TokenBuffer, TokenKind};
use crate::{Diagnostic, ParsedModule, canonical};
use std::sync::OnceLock;

/// 展开后解析表的持久编码与安装规则版本。
pub const SCHEMA: u32 = 1;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct BuiltinModule {
    path: String,
    file: AstFile,
    arena: AstArena,
    tokens: TokenBuffer,
    configured: ConfiguredAst,
    derived_impls: Vec<(ItemId, ItemId)>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SourceIdentity {
    path: String,
    digest: [u8; 32],
}

#[derive(serde::Serialize, serde::Deserialize)]
struct GeneratedSource {
    path: String,
    text: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RecordedExpansion {
    parent: ExpansionId,
    #[serde(with = "crate::ast::span_encoding")]
    call: Span,
    #[serde(with = "crate::ast::span_encoding")]
    definition: Span,
    generated: SourceFileId,
    kind: SourceSlot,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct EncodedParsedPrefix {
    modules: Vec<BuiltinModule>,
    sources: Vec<SourceIdentity>,
    generated: Vec<GeneratedSource>,
    expansions: Vec<RecordedExpansion>,
    inputs: ExpansionInputs,
}

struct ValidatedExpansion {
    parent: ExpansionId,
    call: Span,
    definition: Span,
    generated: SourceFileId,
    kind: SourceSlot,
}

struct ValidatedParsedPrefix {
    modules: Vec<ParsedModule>,
    expansions: Vec<ValidatedExpansion>,
}

/// 已解码的表与生成源码快照由上层内建前缀缓存持有，跨会话只克隆可变 AST。
pub struct DecodedParsedPrefix {
    encoded: EncodedParsedPrefix,
    generated: Vec<SourceSnapshot>,
    /// 首次绑定校验后缓存已恢复路径与行列的模块和展开记录；同源后续会话仅重绑表 ID。
    validated: OnceLock<ValidatedParsedPrefix>,
}

/// 记录展开后的解析前缀；原始内建源与生成源必须依次占据当前源码表。
pub fn record(
    modules: &[ParsedModule],
    sources: &SourceMap,
    inputs: &ExpansionInputs,
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    if modules
        .iter()
        .any(|module| !module.builtin || module.package.is_some())
    {
        return Err(invalid("解析前缀只能包含独立内建模块"));
    }
    let original = sources
        .snapshots()
        .len()
        .checked_sub(sources.expansions().len())
        .ok_or_else(|| invalid("内建展开数量超过源码数量"))?;
    let encoded = EncodedParsedPrefix {
        modules: modules
            .iter()
            .map(|module| BuiltinModule {
                path: module.path.clone(),
                file: module.file.clone(),
                arena: module.arena.clone(),
                tokens: module.tokens.clone(),
                configured: module.configured.clone(),
                derived_impls: module.derived_impls.clone(),
            })
            .collect(),
        sources: sources.snapshots()[..original]
            .iter()
            .map(|source| SourceIdentity {
                path: source.logical_path().to_owned(),
                digest: source.content_hash(),
            })
            .collect(),
        generated: sources.snapshots()[original..]
            .iter()
            .map(|source| GeneratedSource {
                path: source.logical_path().to_owned(),
                text: source.content().to_owned(),
            })
            .collect(),
        expansions: sources
            .expansions()
            .iter()
            .map(|expansion| RecordedExpansion {
                parent: expansion.parent(),
                call: expansion.macro_call().clone(),
                definition: expansion.macro_definition().clone(),
                generated: expansion.generated_source(),
                kind: expansion.fragment_kind(),
            })
            .collect(),
        inputs: inputs.clone(),
    };
    canonical::to_vec(&encoded).map_err(|_| invalid("内建解析前缀无法编码"))
}

type InstalledSources = (Vec<Vec<SourceFileId>>, Vec<ValidatedExpansion>);

impl DecodedParsedPrefix {
    pub fn decode(encoded: &[u8], module_order: &[String]) -> Result<Self, Vec<Diagnostic>> {
        let mut encoded: EncodedParsedPrefix =
            canonical::from_slice(encoded).map_err(|_| invalid("内建解析前缀无法解码"))?;
        if !encoded
            .modules
            .iter()
            .map(|module| &module.path)
            .eq(module_order)
            || encoded.sources.len() != encoded.modules.len()
            || encoded.generated.len() != encoded.expansions.len()
        {
            return Err(invalid("内建解析前缀的模块或展开数量不一致"));
        }
        let source_count = encoded.sources.len() + encoded.generated.len();
        for module in &mut encoded.modules {
            validate_structure(module, encoded.sources.len(), source_count)?;
        }
        let generated = encoded
            .generated
            .iter()
            .map(|source| {
                SourceSnapshot::from_str(&source.path, &source.text)
                    .map_err(|_| invalid("内建解析前缀的生成源码非法"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            encoded,
            generated,
            validated: OnceLock::new(),
        })
    }

    /// 调用时只有原始内建源码；生成源和展开按构建期顺序接入，同一文件 ID 不重排。
    pub fn install(
        &self,
        sources: &mut SourceMap,
    ) -> Result<(Vec<ParsedModule>, ExpansionInputs), Vec<Diagnostic>> {
        self.verify_original_sources(sources)?;
        if let Some(cached) = self.validated.get() {
            let table = sources.table();
            for (snapshot, expansion) in self.generated.iter().zip(&cached.expansions) {
                let file = sources
                    .push_snapshot(snapshot.clone())
                    .map_err(|_| invalid("内建生成源码不能接入当前源码表"))?;
                if file != expansion.generated {
                    return Err(invalid("内建展开记录的文件或父展开身份不一致"));
                }
                let mut macro_call = expansion.call.clone();
                macro_call.rebind_table(table);
                let mut macro_definition = expansion.definition.clone();
                macro_definition.rebind_table(table);
                sources
                    .register_expansion(ExpansionInput {
                        parent: expansion.parent,
                        macro_call,
                        macro_definition,
                        generated_source: file,
                        fragment_kind: expansion.kind,
                        round: 0,
                        fragment_order: 0,
                    })
                    .map_err(|_| invalid("内建展开记录无法安装"))?;
            }
            let mut modules = cached.modules.clone();
            for module in &mut modules {
                module.file.eof_span.rebind_table(table);
                module.arena.rebind_table(table);
            }
            return Ok((modules, self.encoded.inputs.clone()));
        }
        let (token_files, validated_expansions) = self.install_sources(sources)?;
        let mut modules = Vec::with_capacity(self.encoded.modules.len());
        for stored in &self.encoded.modules {
            let mut module = ParsedModule {
                path: stored.path.clone(),
                package: None,
                file: stored.file.clone(),
                arena: stored.arena.clone(),
                tokens: stored.tokens.clone(),
                configured: stored.configured.clone(),
                derived_impls: stored.derived_impls.clone(),
                builtin: true,
            };
            validate_module(
                &mut module,
                sources,
                self.encoded.sources.len(),
                &token_files,
            )?;
            modules.push(module);
        }
        let inputs = self.encoded.inputs.clone();
        for (path, digest) in &inputs.macros {
            if !sources
                .file_id(path)
                .and_then(|file| sources.snapshot(file))
                .is_some_and(|source| source.content_hash() == *digest)
            {
                return Err(invalid("内建宏输入与生成源码摘要不一致"));
            }
        }
        let _ = self.validated.set(ValidatedParsedPrefix {
            modules: modules.clone(),
            expansions: validated_expansions,
        });
        Ok((modules, inputs))
    }

    fn verify_original_sources(&self, sources: &SourceMap) -> Result<(), Vec<Diagnostic>> {
        if !sources.expansions().is_empty()
            || sources.snapshots().len() != self.encoded.sources.len()
            || sources
                .snapshots()
                .iter()
                .zip(&self.encoded.sources)
                .any(|(actual, expected)| {
                    actual.logical_path() != expected.path
                        || actual.content_hash() != expected.digest
                })
        {
            return Err(invalid("内建解析前缀与当前源码身份不一致"));
        }
        Ok(())
    }

    fn install_sources(
        &self,
        sources: &mut SourceMap,
    ) -> Result<InstalledSources, Vec<Diagnostic>> {
        // 文件 ID 在原始源及生成源中稠密；每个生成片段都归属于调用文件所在的原始模块。
        let mut owners: Vec<_> = (0..self.encoded.sources.len()).collect();
        let mut token_files: Vec<_> = (0..owners.len())
            .map(|file| vec![SourceFileId::new(file as u32)])
            .collect();
        let mut validated = Vec::with_capacity(self.encoded.expansions.len());
        for (snapshot, expansion) in self.generated.iter().zip(&self.encoded.expansions) {
            let owner = *owners
                .get(expansion.call.file().index())
                .ok_or_else(|| invalid("内建展开引用尚未登记的调用文件"))?;
            let file = sources
                .push_snapshot(snapshot.clone())
                .map_err(|_| invalid("内建生成源码不能接入当前源码表"))?;
            if file != expansion.generated || expansion.parent != expansion.call.expansion() {
                return Err(invalid("内建展开记录的文件或父展开身份不一致"));
            }
            let macro_call = rebind(&expansion.call, sources)?;
            let macro_definition = rebind(&expansion.definition, sources)?;
            validated.push(ValidatedExpansion {
                parent: expansion.parent,
                call: macro_call.clone(),
                definition: macro_definition.clone(),
                generated: file,
                kind: expansion.kind,
            });
            sources
                .register_expansion(ExpansionInput {
                    parent: expansion.parent,
                    macro_call,
                    macro_definition,
                    generated_source: file,
                    fragment_kind: expansion.kind,
                    round: 0,
                    fragment_order: 0,
                })
                .map_err(|_| invalid("内建展开记录无法安装"))?;
            owners.push(owner);
            token_files[owner].push(file);
        }
        Ok((token_files, validated))
    }
}

fn rebind(span: &Span, sources: &SourceMap) -> Result<Span, Vec<Diagnostic>> {
    sources
        .restore_span(span)
        .map_err(|_| invalid("内建解析前缀位置无法重绑"))
}

fn validate_module(
    module: &mut ParsedModule,
    sources: &SourceMap,
    original: usize,
    token_files: &[Vec<SourceFileId>],
) -> Result<(), Vec<Diagnostic>> {
    if module.file.source.index() >= original
        || module.tokens.file != Some(module.file.source)
        || module.file.eof_span.file() != module.file.source
    {
        return Err(invalid("内建解析模块的源码、配置或派生编号非法"));
    }
    let source = sources
        .snapshot(module.file.source)
        .expect("原始文件编号已校验");
    if crate::modules::logical_to_module_path(source.logical_path()).as_ref() != Some(&module.path)
    {
        return Err(invalid("内建解析模块路径与源码不一致"));
    }
    module.file.eof_span = sources
        .restore_span(&module.file.eof_span)
        .map_err(|_| invalid("内建解析前缀文件结束位置无法重绑"))?;
    module.arena.rebind_spans(sources)?;
    validate_tokens(
        &module.tokens,
        &token_files[module.file.source.index()],
        sources,
    )?;
    Ok(())
}

fn validate_structure(
    module: &mut BuiltinModule,
    original: usize,
    source_count: usize,
) -> Result<(), Vec<Diagnostic>> {
    if module.file.source.index() >= original
        || module.tokens.file != Some(module.file.source)
        || module.file.eof_span.file() != module.file.source
        || !module.configured.validate_lengths(&module.arena)
        || !valid_derived_impls(module)
    {
        return Err(invalid("内建解析模块的源码、配置或派生编号非法"));
    }
    module.arena.validate_structure(
        &module.file,
        module.tokens.intern.len(),
        module.tokens.tokens.len(),
        source_count,
    )
}

fn valid_derived_impls(module: &BuiltinModule) -> bool {
    // ItemId 是 arena 内稠密编号，每个生成 impl 只归属于一个派生声明。
    let mut seen = vec![false; module.arena.items.len()];
    module.derived_impls.iter().all(|&(derived, origin)| {
        let Some(implementation) = module.arena.items.get(derived.0 as usize) else {
            return false;
        };
        let Some(declaration) = module.arena.items.get(origin.0 as usize) else {
            return false;
        };
        debug_assert!((derived.0 as usize) < seen.len());
        !std::mem::replace(&mut seen[derived.0 as usize], true)
            && module.configured.item_active(derived)
            && module.configured.item_active(origin)
            && matches!(
                implementation.kind,
                ItemKind::Impl {
                    trait_ty: Some(_),
                    negative: false,
                    ..
                }
            )
            && declaration.name.is_some()
            && matches!(
                declaration.kind,
                ItemKind::Struct { .. } | ItemKind::Enum { .. }
            )
    })
}

fn validate_tokens(
    tokens: &TokenBuffer,
    files: &[SourceFileId],
    sources: &SourceMap,
) -> Result<(), Vec<Diagnostic>> {
    let mut segment = 0;
    let mut trivia_end = 0;
    for token in &tokens.tokens {
        let source = files
            .get(segment)
            .and_then(|&file| sources.snapshot(file))
            .ok_or_else(|| invalid("内建 token 段数量超过源码段数量"))?;
        let end = token
            .trivia_start
            .checked_add(token.trivia_len)
            .ok_or_else(|| invalid("内建 trivia 区间溢出"))? as usize;
        let trivia = tokens
            .trivia
            .get(token.trivia_start as usize..end)
            .filter(|_| token.trivia_start as usize == trivia_end)
            .ok_or_else(|| invalid("内建 trivia 区间不连续或越界"))?;
        if token.kind.is_error()
            || source
                .content()
                .get(token.start as usize..token.end as usize)
                .is_none()
            || token
                .symbol
                .is_some_and(|symbol| symbol.index() >= tokens.intern.len())
            || trivia.iter().any(|trivia| {
                source
                    .content()
                    .get(trivia.start as usize..trivia.end as usize)
                    .is_none()
            })
        {
            return Err(invalid("内建 token 或 trivia 越出对应源码"));
        }
        trivia_end = end;
        if token.kind == TokenKind::Eof {
            if token.start != token.end || token.end as usize != source.content().len() {
                return Err(invalid("内建 token 段的结束位置不符"));
            }
            segment += 1;
        }
    }
    if segment != files.len() || trivia_end != tokens.trivia.len() {
        return Err(invalid("内建 token 或 trivia 未完整覆盖源码段"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
