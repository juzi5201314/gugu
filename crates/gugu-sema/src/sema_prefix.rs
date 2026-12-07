//! 内建块前缀的语义层部分：名称、身份、HIR 片段、早期常量与类型检查表。
//!
//! 语义层只依赖这一部分；GIR 层的 body 与契约记录类型由上层 `prefix::BuiltinPrefix` 携带。
//! 物化表的结构校验与层 revision 比对由上层统一完成后才进入这里，因此本模块只解码并校验
//! 语义层各表。

use bytes::Bytes;
use gugu_base::SharedTable;
use gugu_compiler_core::RuntimePrebuiltV1;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};

use crate::ParsedModule;
use crate::names;
use crate::semantics::Identities;
use crate::{Diagnostic, DiagnosticCode};

/// names 表的层名：域摘要由层名派生，因此查指纹不依赖表的声明顺序。
const NAMES_TABLE: &str = "names";

/// 身份表的层名：`DefRef` 与 `HIR DefId` 的双向映射。
const IDENTITIES_TABLE: &str = "identities";

/// HIR 片段的层名：内建模块的全部 HIR 表。
const HIR_TABLE: &str = "hir.module";

/// 早期常量表的层名：内建顶层 const/static 的 comptime 求值结果。
const EARLY_TABLE: &str = "early.constants";

/// 类型检查表的层名：内建每个 body 的推断结果与义务证据。
const CHECKED_TABLE: &str = "checked.semantics";

struct ValidatedSemaSpans {
    source_identities: Vec<(String, [u8; 32])>,
    definition_spans: Vec<crate::Span>,
    import_spans: Vec<crate::Span>,
}

/// 物化 `CheckedSemantics` 中不可变前缀共享表的原始规范字节区间，用于零重编码拼接。
struct CheckedPrefixBytes {
    raw: Bytes,
    early_constants: Range<usize>,
    bodies: Range<usize>,
    initialization: Range<usize>,
}

/// 已解码并通过结构校验、与会话源码表无关的语义层基底。
pub struct DecodedSemaPrefix {
    names: names::NameResolution,
    /// 物化名称解析表引用到的最大源码文件编号；安装期只需 O(1) 核对源前缀长度。
    max_source_file: Option<u32>,
    /// 首次绑定校验后缓存已恢复路径与行列的 Span；同源后续会话只更新会话表 ID。
    validated_spans: OnceLock<ValidatedSemaSpans>,
    identities: Identities,
    /// 内建模块的 HIR 片段：定义、类型与各侧表整段接管，用户侧只追加。已通过 verifier。
    hir: Arc<crate::hir::Validated>,
    type_index: HashMap<crate::hir::Type, crate::hir::TypeId>,
    /// 按目标缓存已完成校验的内建前缀布局集，避免热编译重复遍历 10 万+ 内建表达式类型。
    prefix_layouts: Mutex<Vec<(crate::TargetName, Arc<crate::types::PrefixLayoutCache>)>>,
    /// 内建顶层 const/static 的 comptime 求值结果；用户定义照旧现算后追加。
    early_constants: crate::semantics::comptime::EarlyConstTable,
    /// 内建每个 body 的类型检查结果；用户 body 现算后按定义序追加。
    checked: crate::semantics::CheckedSemantics,
    checked_bytes: CheckedPrefixBytes,
    modules: Vec<String>,
    identity: [u8; 32],
}

/// 已校验的内建块语义层前缀：共享不可变基底与当前会话重绑的名称位置。
pub struct SemaPrefix {
    base: std::sync::Arc<DecodedSemaPrefix>,
    names: names::NameResolution,
}

impl SemaPrefix {
    /// 解码并校验语义层各表。
    ///
    /// 前置条件：调用方已完成物化表结构校验与层 revision 比对。`sources` 是本次会话安装的
    /// 内建源单元数（文件 ID 前缀长度）：物化表里的位置必须落在该前缀内，否则内建定义会引用
    /// 用户源码。表里只保存稳定字段，`Span` 携带的源码表身份是构建期会话的局部编号，因此在
    /// 加载时按当前源码表重建。
    pub fn decode(
        prebuilt: &RuntimePrebuiltV1,
        sources: usize,
        source_map: &crate::SourceMap,
    ) -> Result<Self, Vec<Diagnostic>> {
        let identity = installed_tables_digest(prebuilt);
        Self::install(
            DecodedSemaPrefix::decode(prebuilt, identity)?,
            sources,
            source_map,
        )
    }

    /// 把共享基底绑定到本次会话。Span 与源码前缀检查不能跨会话缓存。
    pub fn install(
        base: std::sync::Arc<DecodedSemaPrefix>,
        sources: usize,
        source_map: &crate::SourceMap,
    ) -> Result<Self, Vec<Diagnostic>> {
        if base
            .max_source_file
            .is_some_and(|file| (file as usize) >= sources)
        {
            return Err(invalid("内建定义或导入越出内建块前缀"));
        }
        let (definition_spans, import_spans) = if let Some(cached) =
            base.validated_spans.get().filter(|cached| {
                sources == cached.source_identities.len()
                    && source_map.snapshots().len() >= sources
                    && source_map.snapshots()[..sources]
                        .iter()
                        .zip(&cached.source_identities)
                        .all(|(actual, (path, digest))| {
                            actual.logical_path() == path && actual.content_hash() == *digest
                        })
            }) {
            let table = source_map.table();
            let mut def_spans = cached.definition_spans.clone();
            for span in &mut def_spans {
                span.rebind_table(table);
            }
            let mut imp_spans = cached.import_spans.clone();
            for span in &mut imp_spans {
                span.rebind_table(table);
            }
            let mut definition_spans = SharedTable::from(def_spans);
            definition_spans.share();
            let mut import_spans = SharedTable::from(imp_spans);
            import_spans.share();
            (definition_spans, import_spans)
        } else {
            let (def_vec, imp_vec) = rebind_spans_vec(&base.names, source_map)?;
            if source_map.snapshots().len() >= sources {
                let source_identities = source_map.snapshots()[..sources]
                    .iter()
                    .map(|snapshot| (snapshot.logical_path().to_owned(), snapshot.content_hash()))
                    .collect();
                let _ = base.validated_spans.set(ValidatedSemaSpans {
                    source_identities,
                    definition_spans: def_vec.clone(),
                    import_spans: imp_vec.clone(),
                });
            }
            let mut definition_spans = SharedTable::from(def_vec);
            definition_spans.share();
            let mut import_spans = SharedTable::from(imp_vec);
            import_spans.share();
            (definition_spans, import_spans)
        };
        let names = names::NameResolution::with_session_spans(
            base.names.definitions.clone(),
            base.names.imports.clone(),
            definition_spans,
            import_spans,
        );
        Ok(Self { base, names })
    }
}

/// 物化表全部九张表的内容摘要与整体内容身份；单次扫描供缓存键与表校验共用，消除冷启动双遍哈希。
#[derive(Clone, Copy, Debug)]
pub struct PrebuiltTableDigests {
    pub parsed: [u8; 32],
    pub mono: [u8; 32],
    pub names: [u8; 32],
    pub identities: [u8; 32],
    pub hir: [u8; 32],
    pub record_types: [u8; 32],
    pub early_constants: [u8; 32],
    pub checked: [u8; 32],
    pub gir_bodies: [u8; 32],
    pub identity: [u8; 32],
}

/// 单遍计算全部物化表的内容摘要与总身份。
pub fn compute_prebuilt_digests(prebuilt: &RuntimePrebuiltV1) -> PrebuiltTableDigests {
    let parsed = table_fingerprint("source.parsed", &[&prebuilt.parsed]).1;
    let mono = table_fingerprint("mono.instances", &[&prebuilt.mono]).1;
    let names = table_fingerprint(NAMES_TABLE, &[&prebuilt.names]).1;
    let identities = table_fingerprint(IDENTITIES_TABLE, &[&prebuilt.identities]).1;
    let hir = table_fingerprint(HIR_TABLE, &[&prebuilt.hir]).1;
    let record_types = table_fingerprint("record.types", &[&prebuilt.record_types]).1;
    let early_constants = table_fingerprint(EARLY_TABLE, &[&prebuilt.early_constants]).1;
    let checked = table_fingerprint(CHECKED_TABLE, &[&prebuilt.checked]).1;
    let mut gir_slices: Vec<&[u8]> = Vec::with_capacity(prebuilt.gir_bodies.len() + 1);
    gir_slices.push(&[]);
    gir_slices.extend(prebuilt.gir_bodies.iter().map(AsRef::as_ref));
    let gir_bodies = table_fingerprint("gir.bodies", &gir_slices).1;

    let mut hash = blake3::Hasher::new_derive_key("gugu-builtin-prefix-v1");
    hash.update(&prebuilt.schema.to_le_bytes());
    hash.update(&(prebuilt.revisions.len() as u64).to_le_bytes());
    for (layer, revision) in &prebuilt.revisions {
        hash.update(&(layer.len() as u64).to_le_bytes());
        hash.update(layer.as_bytes());
        hash.update(&revision.to_le_bytes());
    }
    hash.update(&(prebuilt.module_order.len() as u64).to_le_bytes());
    for module in &prebuilt.module_order {
        hash.update(&(module.len() as u64).to_le_bytes());
        hash.update(module.as_bytes());
    }
    hash.update(&(prebuilt.fingerprints.len() as u64).to_le_bytes());
    for (domain, content) in &prebuilt.fingerprints {
        hash.update(domain);
        hash.update(content);
    }
    hash.update(&(prebuilt.blocks.len() as u64).to_le_bytes());
    for block in &prebuilt.blocks {
        hash.update(&(block.path.len() as u64).to_le_bytes());
        hash.update(block.path.as_bytes());
        hash.update(&block.definitions.start.to_le_bytes());
        hash.update(&block.definitions.len.to_le_bytes());
        hash.update(&block.owners.start.to_le_bytes());
        hash.update(&block.owners.len.to_le_bytes());
    }
    for digest in [
        &parsed,
        &mono,
        &names,
        &identities,
        &hir,
        &record_types,
        &early_constants,
        &checked,
        &gir_bodies,
    ] {
        hash.update(digest);
    }
    let identity = *hash.finalize().as_bytes();
    PrebuiltTableDigests {
        parsed,
        mono,
        names,
        identities,
        hir,
        record_types,
        early_constants,
        checked,
        gir_bodies,
        identity,
    }
}

/// 校对已计算好的单表内容摘要是否与声明一致。
pub fn verify_digest(
    prebuilt: &RuntimePrebuiltV1,
    layer: &str,
    actual: [u8; 32],
) -> Result<(), Vec<Diagnostic>> {
    let declared = declared_content_digest(prebuilt, layer)
        .ok_or_else(|| invalid(&format!("内建块物化表缺少 {layer} 表指纹")))?;
    if actual != declared {
        return Err(invalid(&format!("内建块物化表的 {layer} 表内容摘要不符")));
    }
    Ok(())
}

impl DecodedSemaPrefix {
    /// 解码并校验不依赖会话的语义层表。
    pub fn decode(
        prebuilt: &RuntimePrebuiltV1,
        identity: [u8; 32],
    ) -> Result<std::sync::Arc<Self>, Vec<Diagnostic>> {
        Self::decode_inner(prebuilt, identity, None)
    }

    /// 复用已计算的单表摘要解码语义层表，避免对 100+ MB 物化字节做第二遍 BLAKE3。
    pub fn decode_with_digests(
        prebuilt: &RuntimePrebuiltV1,
        digests: &PrebuiltTableDigests,
    ) -> Result<std::sync::Arc<Self>, Vec<Diagnostic>> {
        Self::decode_inner(prebuilt, digests.identity, Some(digests))
    }

    fn decode_inner(
        prebuilt: &RuntimePrebuiltV1,
        identity: [u8; 32],
        digests: Option<&PrebuiltTableDigests>,
    ) -> Result<std::sync::Arc<Self>, Vec<Diagnostic>> {
        match digests {
            Some(digests) => verify_digest(prebuilt, NAMES_TABLE, digests.names)?,
            None => verify_table(prebuilt, NAMES_TABLE, &prebuilt.names)?,
        }
        let mut names: names::NameResolution = crate::canonical::from_slice(&prebuilt.names)
            .map_err(|_| invalid("内建块的名称解析表不能解码"))?;
        if !names::resolution_is_valid(&names) {
            return Err(invalid("内建块的名称解析表结构不自洽"));
        }
        let max_source_file = verify_static_positions(&names, prebuilt.module_order.len())?;
        names.definitions.share();
        names.imports.share();
        match digests {
            Some(digests) => verify_digest(prebuilt, IDENTITIES_TABLE, digests.identities)?,
            None => verify_table(prebuilt, IDENTITIES_TABLE, &prebuilt.identities)?,
        }
        let identities: Identities = crate::canonical::from_slice(&prebuilt.identities)
            .map_err(|_| invalid("内建块的 identities 表不能解码"))?;
        // HIR 片段在这里跑完整结构 verifier：定义稳定键唯一、侧表与 owner 下标自洽、类型与
        // 声明引用完整。表字节的摘要已在上面比对过，这里钉的是结构。
        match digests {
            Some(digests) => verify_digest(prebuilt, HIR_TABLE, digests.hir)?,
            None => verify_table(prebuilt, HIR_TABLE, &prebuilt.hir)?,
        }
        let hir =
            crate::hir::Validated::decode_shared_bytes(prebuilt.hir.clone()).map_err(|error| {
                match error {
                    crate::hir::DecodeError::Encoding => invalid("内建块的 hir.module 表不能解码"),
                    crate::hir::DecodeError::Verify(error) => {
                        invalid(&format!("内建块 HIR 片段结构非法：{error:?}"))
                    }
                }
            })?;
        let hir_types = &hir.module().types;
        let mut type_index = HashMap::with_capacity(hir_types.len());
        for (index, ty) in hir_types.iter().enumerate() {
            type_index.insert(
                ty.clone(),
                crate::hir::TypeId(u32::try_from(index).expect("HIR 类型表使用 u32 编号")),
            );
        }
        if hir.module().definitions.len() != identities.origins().len()
            || hir.module().opaques.len() != identities.opaques.len()
            || hir.module().interfaces.len() != identities.interfaces.len()
        {
            return Err(invalid("内建块物化表的 HIR 与身份表不同源"));
        }
        verify_blocks(prebuilt, &hir)?;
        match digests {
            Some(digests) => verify_digest(prebuilt, EARLY_TABLE, digests.early_constants)?,
            None => verify_table(prebuilt, EARLY_TABLE, &prebuilt.early_constants)?,
        }
        let mut early_constants: crate::semantics::comptime::EarlyConstTable =
            crate::canonical::from_slice(&prebuilt.early_constants)
                .map_err(|_| invalid("内建块的 early.constants 表不能解码"))?;
        early_constants.constants.share();
        match digests {
            Some(digests) => verify_digest(prebuilt, CHECKED_TABLE, digests.checked)?,
            None => verify_table(prebuilt, CHECKED_TABLE, &prebuilt.checked)?,
        }
        let (mut checked, checked_bytes) = decode_checked_with_layout(prebuilt.checked.clone())
            .map_err(|_| invalid("内建块的 checked.semantics 表不能解码"))?;
        checked.bodies.share();
        checked.initialization.share();
        checked.early_constants.constants.share();
        Ok(std::sync::Arc::new(Self {
            names,
            max_source_file,
            validated_spans: OnceLock::new(),
            identities,
            hir: Arc::new(hir),
            type_index,
            prefix_layouts: Mutex::new(Vec::new()),
            early_constants,
            checked,
            checked_bytes,
            modules: prebuilt.module_order.clone(),
            identity,
        }))
    }

    /// 返回内建模块的冻结 HIR 片段，供上层解码期一次性校验 GIR body 前缀。
    pub fn hir(&self) -> &crate::hir::Validated {
        &self.hir
    }

    /// 已验证的内建定义与 owner 身份，供上层安装单态化记录。
    pub fn identities(&self) -> &Identities {
        &self.identities
    }
}

impl SemaPrefix {
    /// 内建每个 body 的类型检查结果。
    pub fn checked(&self) -> &crate::semantics::CheckedSemantics {
        &self.base.checked
    }

    /// 若会话的 `CheckedSemantics` 共享内建前缀表，直接拼接前缀原始规范字节，跳过内建 body 重编码。
    pub(crate) fn encode_checked(
        &self,
        output: &crate::semantics::CheckedSemantics,
    ) -> Option<Vec<u8>> {
        let base = &self.base.checked;
        let bytes = &self.base.checked_bytes;
        let raw = &bytes.raw;
        let mut encoded = Vec::with_capacity(raw.len() + 16384);
        crate::canonical::encode_into(&mut encoded, &output.early_constants.registry_revision)
            .ok()?;
        crate::canonical::encode_into(&mut encoded, &output.early_constants.registry_summary)
            .ok()?;
        splice_shared_table(
            &mut encoded,
            &output.early_constants.constants,
            &base.early_constants.constants,
            raw,
            &bytes.early_constants,
        )
        .ok()?;
        splice_shared_table(
            &mut encoded,
            &output.bodies,
            &base.bodies,
            raw,
            &bytes.bodies,
        )
        .ok()?;
        splice_shared_table(
            &mut encoded,
            &output.initialization,
            &base.initialization,
            raw,
            &bytes.initialization,
        )
        .ok()?;
        crate::canonical::encode_into(&mut encoded, &output.input_fingerprint).ok()?;
        crate::canonical::encode_into(&mut encoded, &output.hidden_types).ok()?;
        crate::canonical::encode_into(&mut encoded, &output.foreign_definitions).ok()?;
        crate::canonical::encode_into(&mut encoded, &output.linkage).ok()?;
        Some(encoded)
    }

    /// 内建顶层 const/static 的早期常量表。
    pub fn early_constants(&self) -> &crate::semantics::comptime::EarlyConstTable {
        &self.base.early_constants
    }

    /// 内建模块的 HIR 片段：已通过 verifier，两条加载路径必须给出同一份。
    pub fn hir(&self) -> &crate::hir::Validated {
        &self.base.hir
    }

    /// 内建类型驻留索引：用户 lowering 只查找，不遍历或复制整张前缀类型表。
    pub fn type_index(&self) -> &HashMap<crate::hir::Type, crate::hir::TypeId> {
        &self.base.type_index
    }

    /// 取得对应目标已缓存的内建前缀布局集。
    pub(crate) fn cached_layouts(
        &self,
        target: crate::TargetName,
    ) -> Option<Arc<crate::types::PrefixLayoutCache>> {
        self.base
            .prefix_layouts
            .lock()
            .expect("前缀布局缓存锁中毒")
            .iter()
            .find(|(cached_target, _)| *cached_target == target)
            .map(|(_, cache)| Arc::clone(cache))
    }

    /// 登记通过完整校验的内建前缀布局集供后续同目标会话复用。
    pub(crate) fn store_layouts(
        &self,
        target: crate::TargetName,
        cache: Arc<crate::types::PrefixLayoutCache>,
    ) {
        let mut guard = self.base.prefix_layouts.lock().expect("前缀布局缓存锁中毒");
        if guard
            .iter()
            .any(|(cached_target, _)| *cached_target == target)
        {
            return;
        }
        guard.push((target, cache));
    }

    /// 安装表的内容身份：参与 query 键，缓存不能跨 artifact 复用。
    ///
    /// 世界身份（如 HIR `input_fingerprint`）只由源码与依赖决定，不带它；这里只保证会话内的
    /// 记忆化不会把另一份物化表的派生结果当成自己的。
    pub fn identity(&self) -> [u8; 32] {
        self.base.identity
    }

    /// 内建身份表：`DefRef` 与 `HIR DefId` 的映射，以及各 owner 的身份桶。
    pub fn identities(&self) -> &Identities {
        &self.base.identities
    }

    /// 名称解析前缀的定义数量：用户定义的 `names::DefId` 从它开始。
    pub fn definition_count(&self) -> u32 {
        u32::try_from(self.names.definitions.len()).expect("内建定义数量必须落在 u32")
    }

    /// 身份前缀的 `HIR DefId` 数量：用户定义的 HIR 编号从它开始。
    pub fn hir_definition_count(&self) -> u32 {
        u32::try_from(self.base.identities.origins().len()).expect("内建身份数量必须落在 u32")
    }

    /// 该模块路径是否由物化表覆盖；未覆盖的内建模块（探针源）追加在物化块之后派生。
    pub fn covers_module(&self, path: &str) -> bool {
        self.base
            .modules
            .binary_search_by(|candidate| candidate.as_str().cmp(path))
            .is_ok()
    }

    /// 内建名称解析片段。
    pub fn names(&self) -> &names::NameResolution {
        &self.names
    }

    /// 校验物化模块恰好占据模块表前缀。
    ///
    /// 前缀位置是物化表下标的全部依据：物化模块一旦被未覆盖的模块插到中间，表里的模块下标
    /// 就会指向别的模块。
    pub fn verify_installed(&self, modules: &[ParsedModule]) -> Result<(), Vec<Diagnostic>> {
        if modules.len() < self.base.modules.len() {
            return Err(invalid("模块表比内建块物化表短"));
        }
        for (index, path) in self.base.modules.iter().enumerate() {
            if &modules[index].path != path {
                return Err(invalid(&format!(
                    "物化模块 `{path}` 不在模块表前缀的第 {index} 位"
                )));
            }
        }
        // 身份桶按会话 AST 的 arena 尺寸取值：长度不合说明物化表与本次源码树不是同一份。
        for (index, parsed) in modules.iter().enumerate().take(self.base.modules.len()) {
            let fits = self.base.identities.items[index].len() == parsed.arena.items.len()
                && self.base.identities.functions[index].len() == parsed.arena.fns.len()
                && self.base.identities.asynchronous[index].len() == parsed.arena.exprs.len()
                && self.base.identities.local_statics[index].len() == parsed.arena.stmts.len();
            if !fits {
                return Err(invalid(&format!(
                    "物化身份表的 `{}` 行与会话 AST 尺寸不符",
                    parsed.path
                )));
            }
        }
        // 身份表里的定义下标必须落在前缀内。
        let definitions =
            u32::try_from(self.base.identities.origins().len()).expect("内建定义数量必须落在 u32");
        let buckets = self
            .base
            .identities
            .items
            .iter()
            .chain(&self.base.identities.functions)
            .chain(&self.base.identities.asynchronous)
            .chain(&self.base.identities.local_statics);
        if buckets
            .flatten()
            .flatten()
            .any(|definition| definition.index() >= definitions as usize)
        {
            return Err(invalid("物化身份表引用越出内建定义前缀"));
        }
        Ok(())
    }
}

/// 模块块必须逐段对应定义表与 owner 表：区间首尾相接、长度合计等于表长，且每个定义确实
/// 归属它所在块声明的模块编号。
fn verify_blocks(
    prebuilt: &RuntimePrebuiltV1,
    hir: &crate::hir::Validated,
) -> Result<(), Vec<Diagnostic>> {
    let mut definitions = 0_usize;
    let mut owners = 0_usize;
    for (index, block) in prebuilt.blocks.iter().enumerate() {
        definitions += block.definitions.len as usize;
        owners += block.owners.len as usize;
        if definitions > hir.module().definitions.len() || owners > hir.module().owners.len() {
            return Err(invalid("内建块物化表的模块块越出 HIR 表"));
        }
        let start = block.definitions.start as usize;
        let end = (block.definitions.start + block.definitions.len) as usize;
        if end > hir.module().definitions.len() {
            return Err(invalid("内建块物化表的定义块越出 HIR 定义表"));
        }
        for definition_index in start..end {
            let definition = &hir.module().definitions[definition_index];
            if definition.module as usize != index {
                return Err(invalid("内建块物化表的模块块与定义归属不一致"));
            }
        }
    }
    if definitions != hir.module().definitions.len() || owners != hir.module().owners.len() {
        return Err(invalid("内建块物化表的模块块没有覆盖整张表"));
    }
    Ok(())
}

fn rebind_spans_vec(
    names: &names::NameResolution,
    source_map: &crate::SourceMap,
) -> Result<(Vec<crate::Span>, Vec<crate::Span>), Vec<Diagnostic>> {
    let rebind = |span: &crate::Span| {
        source_map
            .span(
                span.file(),
                span.start() as usize,
                span.end() as usize,
                span.expansion(),
            )
            .map_err(|_| invalid("内建块物化表的源码位置不能在当前源码表里重建"))
    };
    let definition_spans = names
        .definitions
        .iter()
        .map(|definition| rebind(&definition.span))
        .collect::<Result<Vec<_>, _>>()?;
    let import_spans = names
        .imports
        .iter()
        .map(|import| rebind(&import.span))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((definition_spans, import_spans))
}

fn read_shared_table<T: DeserializeOwned>(
    reader: &mut crate::canonical::Reader<'_>,
) -> Result<(SharedTable<T>, Range<usize>), crate::canonical::Error> {
    let len = reader.read_seq_len()?;
    let start = reader.offset();
    let mut values = Vec::with_capacity(len.min(1024));
    for _ in 0..len {
        values.push(reader.read()?);
    }
    let end = reader.offset();
    Ok((SharedTable::from(values), start..end))
}

fn decode_checked_with_layout(
    raw: Bytes,
) -> Result<(crate::semantics::CheckedSemantics, CheckedPrefixBytes), crate::canonical::Error> {
    let mut reader = crate::canonical::Reader::new(&raw);
    let registry_revision = reader.read()?;
    let registry_summary = reader.read()?;
    let (constants, early_constants) = read_shared_table(&mut reader)?;
    let (bodies, bodies_range) = read_shared_table(&mut reader)?;
    let (initialization, init_range) = read_shared_table(&mut reader)?;
    let input_fingerprint = reader.read()?;
    let hidden_types = reader.read()?;
    let foreign_definitions = reader.read()?;
    let linkage = reader.read()?;
    reader.finish()?;
    let checked = crate::semantics::CheckedSemantics {
        early_constants: crate::semantics::comptime::EarlyConstTable {
            registry_revision,
            registry_summary,
            constants,
        },
        bodies,
        initialization,
        input_fingerprint,
        hidden_types,
        foreign_definitions,
        linkage,
    };
    let layout = CheckedPrefixBytes {
        raw,
        early_constants,
        bodies: bodies_range,
        initialization: init_range,
    };
    Ok((checked, layout))
}

fn splice_shared_table<T: serde::Serialize>(
    output: &mut Vec<u8>,
    table: &SharedTable<T>,
    prefix_table: &SharedTable<T>,
    raw: &[u8],
    range: &Range<usize>,
) -> Result<(), crate::canonical::Error> {
    if table.shares_prefix_with(prefix_table) {
        crate::canonical::write_len(output, table.len())?;
        output.extend_from_slice(&raw[range.clone()]);
        for item in table.suffix() {
            crate::canonical::encode_into(output, item)?;
        }
        Ok(())
    } else {
        crate::canonical::encode_into(output, table)
    }
}

/// 安装表的内容身份：容器 schema、层 revision 与各表内容摘要。
///
/// 覆盖全部安装表（含 GIR 层两张）：语义层 query 的记忆化同样不能跨 artifact 复用。
pub fn installed_tables_digest(prebuilt: &RuntimePrebuiltV1) -> [u8; 32] {
    compute_prebuilt_digests(prebuilt).identity
}

/// 解码一张物化表：先核对表内容摘要，再按当前 schema 解码。
pub fn decode_table<T: DeserializeOwned>(
    prebuilt: &RuntimePrebuiltV1,
    layer: &str,
    encoded: &[u8],
) -> Result<T, Vec<Diagnostic>> {
    verify_table(prebuilt, layer, encoded)?;
    crate::canonical::from_slice(encoded)
        .map_err(|_| invalid(&format!("内建块的 {layer} 表不能解码")))
}

fn verify_table(
    prebuilt: &RuntimePrebuiltV1,
    layer: &str,
    encoded: &[u8],
) -> Result<(), Vec<Diagnostic>> {
    let declared = declared_content_digest(prebuilt, layer)
        .ok_or_else(|| invalid(&format!("内建块物化表缺少 {layer} 表指纹")))?;
    if table_fingerprint(layer, &[encoded]).1 != declared {
        return Err(invalid(&format!("内建块物化表的 {layer} 表内容摘要不符")));
    }
    Ok(())
}

/// 解码期一次性校验与会话无关的模块/定义边界，并返回引用的最大源码文件编号。
fn verify_static_positions(
    names: &names::NameResolution,
    modules: usize,
) -> Result<Option<u32>, Vec<Diagnostic>> {
    let modules = u32::try_from(modules).expect("内建模块数量必须落在 u32");
    let mut max_source = None;
    for definition in &names.definitions {
        let module = u32::try_from(definition.module.index()).expect("模块编号必须落在 u32");
        if module >= modules {
            return Err(invalid("内建定义越出内建块前缀"));
        }
        let file = definition.span.file().as_u32();
        max_source = Some(max_source.map_or(file, |current: u32| current.max(file)));
    }
    for import in &names.imports {
        let module = u32::try_from(import.module.index()).expect("模块编号必须落在 u32");
        let target = match import.target {
            names::ResolvedTarget::Module(target) => {
                u32::try_from(target.index()).expect("模块编号必须落在 u32") >= modules
            }
            names::ResolvedTarget::Def(target) => {
                u32::try_from(target.index()).expect("定义编号必须落在 u32")
                    >= names.definitions.len() as u32
            }
            names::ResolvedTarget::External(_) => false,
        };
        if module >= modules || target {
            return Err(invalid("内建导入越出内建块前缀"));
        }
        let file = import.span.file().as_u32();
        max_source = Some(max_source.map_or(file, |current: u32| current.max(file)));
    }
    Ok(max_source)
}

/// 物化表校验失败：compiler invariant，不是用户诊断。
pub fn invalid(message: &str) -> Vec<Diagnostic> {
    vec![Diagnostic::error(
        DiagnosticCode::BackendInvariant,
        format!("内建块物化表校验失败：{message}"),
        None,
    )]
}

/// 表指纹：(标识域摘要, 内容摘要)。构建期物化与加载期安装共用同一口径。
pub fn table_fingerprint(layer: &str, content: &[&[u8]]) -> ([u8; 32], [u8; 32]) {
    (
        keyed_digest("gugu-prebuilt-table-domain-v1", &[layer.as_bytes()]),
        keyed_digest("gugu-prebuilt-table-content-v1", content),
    )
}

/// 物化表里为某一层声明的内容摘要；层名决定域摘要，因此查表不依赖表顺序。
pub fn declared_content_digest(prebuilt: &RuntimePrebuiltV1, layer: &str) -> Option<[u8; 32]> {
    let domain = keyed_digest("gugu-prebuilt-table-domain-v1", &[layer.as_bytes()]);
    prebuilt
        .fingerprints
        .iter()
        .find(|(candidate, _)| *candidate == domain)
        .map(|(_, content)| *content)
}

/// 域隔离摘要：分片按长度前缀拼接，避免不同分片边界得到同一摘要。
fn keyed_digest(domain: &str, parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key(domain);
    for part in parts {
        hasher.update(
            &u64::try_from(part.len())
                .expect("摘要分片长度必须落在 u64")
                .to_le_bytes(),
        );
        hasher.update(part);
    }
    *hasher.finalize().as_bytes()
}
