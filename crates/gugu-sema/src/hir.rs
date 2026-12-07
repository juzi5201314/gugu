//! HIR 只保存已选择的语义操作与 owner-local 索引，不持有 token、AST 或可变名称环境。
use gugu_base::shared_table::SharedTable;
use serde::{Deserialize, Serialize};

mod body;
mod types;
mod verify;
pub use body::*;
pub use types::*;

macro_rules! ids {
    ($($name:ident),* $(,)?) => { $(
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
        pub struct $name(pub u32);
        impl $name {
            pub fn index(self) -> usize { self.0 as usize }
        }
    )* };
}
ids!(DefId, TypeId, ExprId, StmtId, PatternId, ScopeId, LocalId);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Location {
    pub source: u32,
    pub start: u32,
    pub end: u32,
    pub expansion: u32,
}

impl Location {
    pub fn from_span(span: &crate::source::Span) -> Self {
        Self {
            source: span.file().as_u32(),
            start: span.start(),
            end: span.end(),
            expansion: span.expansion().as_u32(),
        }
    }

    /// HIR 与当前编译会话共享源码编号；恢复诊断时保留宏展开身份。
    pub fn span(&self, sources: &crate::source::SourceMap) -> crate::source::Span {
        sources
            .span(
                crate::source::SourceFileId::new(self.source),
                self.start as usize,
                self.end as usize,
                crate::source::ExpansionId::new(self.expansion),
            )
            .expect("已验证 HIR 位置属于当前源码表")
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub hash: [u8; 32],
    pub length: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Expansion {
    pub parent: u32,
    pub call: Location,
    pub definition: Location,
    pub source: u32,
    pub slot: crate::source::SourceSlot,
    pub hash: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Definition {
    pub key: [u8; 32],
    /// 定义所属的会话模块编号；定义表按模块连续排列，分块安装据此切段。
    pub module: u32,
    pub name: String,
    pub parent: Option<DefId>,
    pub location: Option<Location>,
    pub kind: DefinitionKind,
    pub signature: Option<TypeId>,
    pub parameters: Vec<Parameter>,
    pub obligations: Vec<Obligation>,
    pub public: bool,
    /// `#[track_caller]`：`caller()` 在该函数体内读到的是其调用者的位置；
    /// 由 callsite 追加的隐藏形参携带。
    pub track_caller: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum DefinitionKind {
    Function,
    Closure,
    Async,
    Constant,
    Static,
    LocalStatic,
    Struct,
    Enum,
    Union,
    Trait,
    Impl,
    TypeAlias,
    Opaque,
    ExternBlock,
    GlobalAsm,
    Field,
    Variant,
    Builtin,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Module {
    pub sources: Vec<Source>,
    pub expansions: Vec<Expansion>,
    pub definitions: SharedTable<Definition>,
    pub types: SharedTable<Type>,
    pub aggregates: SharedTable<Aggregate>,
    pub interfaces: SharedTable<Interface>,
    pub implementations: SharedTable<Implementation>,
    pub opaques: SharedTable<Opaque>,
    pub owners: Vec<Owner>,
    pub initialization: SharedTable<Initialization>,
    pub linkage: SharedTable<Linkage>,
    pub entry: Option<DefId>,
    pub input_fingerprint: [u8; 32],
}

impl Module {
    /// 沿捕获源身份查找局部静态声明；嵌套闭包始终引用同一个声明槽。
    pub fn local_static(&self, owner: &Owner, local: LocalId) -> Option<DefId> {
        if let Some(capture) = owner.captures.iter().find(|capture| capture.local == local) {
            let source = self
                .owners
                .iter()
                .find(|owner| owner.definition == capture.owner)?;
            return self.local_static(source, capture.source);
        }
        owner
            .statements
            .iter()
            .find_map(|statement| match statement.kind {
                StatementKind::Static {
                    local: source,
                    definition,
                } if source == local => Some(definition),
                _ => None,
            })
    }

    /// 把物化 HIR 的不可变表固化为共享前缀，之后只允许会话侧追加。
    pub fn share(&mut self) {
        self.types.share();
        self.definitions.share();
        self.aggregates.share();
        self.interfaces.share();
        self.implementations.share();
        self.opaques.share();
        self.initialization.share();
        self.linkage.share();
        for owner in &mut self.owners {
            owner.share();
        }
    }
}

/// 物化 HIR 片段中各共享表的原始规范字节区间，用于会话侧零重编码拼接。
#[derive(Debug)]
pub(crate) struct PrebuiltHirLayout {
    raw: bytes::Bytes,
    definitions: std::ops::Range<usize>,
    types: std::ops::Range<usize>,
    aggregates: std::ops::Range<usize>,
    interfaces: std::ops::Range<usize>,
    implementations: std::ops::Range<usize>,
    opaques: std::ops::Range<usize>,
    owners: std::ops::Range<usize>,
    /// 每个前缀 owner 尾部 32 字节 `input_fingerprint` 相对于 `owners.start` 的偏移。
    owner_fingerprint_offsets: Vec<usize>,
    initialization: std::ops::Range<usize>,
    linkage: std::ops::Range<usize>,
    /// 已排序的前缀定义稳定键，供增量校验以 O(后缀 × log 前缀) 核对全局键唯一性。
    pub(crate) sorted_definition_keys: Vec<[u8; 32]>,
}

/// 只有完整 verifier 可以创建；反序列化得到的 Module 必须重新验证，不直接恢复此凭据。
#[derive(Clone, Debug)]
pub struct Validated {
    module: std::sync::Arc<Module>,
    fingerprint: [u8; 32],
    prebuilt: Option<std::sync::Arc<PrebuiltHirLayout>>,
}

impl PartialEq for Validated {
    fn eq(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint && self.module == other.module
    }
}

impl Eq for Validated {}

#[derive(Debug)]
pub(crate) enum DecodeError {
    Encoding,
    Verify(crate::Diagnostic),
}

impl Validated {
    pub fn freeze(module: Module) -> Result<(Self, Vec<u8>), crate::Diagnostic> {
        Self::freeze_with_prefix(module, None)
    }

    /// 利用已验证的不可变物化前缀进行增量校验与逐字节前缀拼接，产出与 `freeze` 逐字节一致。
    pub fn freeze_with_prefix(
        module: Module,
        prefix: Option<&Validated>,
    ) -> Result<(Self, Vec<u8>), crate::Diagnostic> {
        module.verify_with_prefix(prefix)?;
        let bytes = encode_module_with_prefix(&module, prefix)
            .unwrap_or_else(|| crate::canonical::to_vec(&module).expect("HIR schema 序列化"));
        Ok((Self::from_verified(module, &bytes, None), bytes))
    }

    /// 解码物化 HIR，完整验证后共享各表；原规范字节直接参与指纹，不再编码整张表。
    #[cfg(test)]
    pub(crate) fn decode_shared(bytes: &[u8]) -> Result<Self, DecodeError> {
        Self::decode_shared_bytes(bytes::Bytes::copy_from_slice(bytes))
    }

    /// 从共享 `Bytes` 解码物化 HIR，同步记录各共享表与 owner 指纹的原始字节偏移。
    pub(crate) fn decode_shared_bytes(raw: bytes::Bytes) -> Result<Self, DecodeError> {
        let (mut module, layout) =
            decode_module_with_layout(raw.clone()).map_err(|_| DecodeError::Encoding)?;
        module.verify().map_err(DecodeError::Verify)?;
        module.share();
        let mut sorted_definition_keys: Vec<[u8; 32]> = module
            .definitions
            .iter()
            .map(|definition| definition.key)
            .collect();
        sorted_definition_keys.sort_unstable();
        let prebuilt = PrebuiltHirLayout {
            sorted_definition_keys,
            ..layout
        };
        Ok(Self::from_verified(
            module,
            &raw,
            Some(std::sync::Arc::new(prebuilt)),
        ))
    }

    pub(crate) fn prebuilt_layout(&self) -> Option<&PrebuiltHirLayout> {
        self.prebuilt.as_deref()
    }

    // 仅由已验证且持有同一份规范编码的入口调用；共享表示不改变 HIR 编码。
    fn from_verified(
        module: Module,
        bytes: &[u8],
        prebuilt: Option<std::sync::Arc<PrebuiltHirLayout>>,
    ) -> Self {
        let fingerprint = *blake3::Hasher::new_derive_key("gugu-validated-hir-v2")
            .update(bytes)
            .finalize()
            .as_bytes();
        Self {
            module: std::sync::Arc::new(module),
            fingerprint,
            prebuilt,
        }
    }
    pub fn module(&self) -> &Module {
        &self.module
    }
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }
}

fn read_table_with_range<T: serde::de::DeserializeOwned>(
    reader: &mut crate::canonical::Reader<'_>,
) -> Result<(SharedTable<T>, std::ops::Range<usize>), crate::canonical::Error> {
    let len = reader.read_seq_len()?;
    let start = reader.offset();
    let mut values = Vec::with_capacity(len.min(1024));
    for _ in 0..len {
        values.push(reader.read()?);
    }
    let end = reader.offset();
    Ok((SharedTable::from(values), start..end))
}

fn decode_module_with_layout(
    raw: bytes::Bytes,
) -> Result<(Module, PrebuiltHirLayout), crate::canonical::Error> {
    let mut reader = crate::canonical::Reader::new(&raw);
    let sources = reader.read()?;
    let expansions = reader.read()?;
    let (definitions, definitions_range) = read_table_with_range(&mut reader)?;
    let (types, types_range) = read_table_with_range(&mut reader)?;
    let (aggregates, aggregates_range) = read_table_with_range(&mut reader)?;
    let (interfaces, interfaces_range) = read_table_with_range(&mut reader)?;
    let (implementations, implementations_range) = read_table_with_range(&mut reader)?;
    let (opaques, opaques_range) = read_table_with_range(&mut reader)?;
    let owner_len = reader.read_seq_len()?;
    let owners_start = reader.offset();
    let mut owners = Vec::with_capacity(owner_len.min(1024));
    let mut owner_fingerprint_offsets = Vec::with_capacity(owner_len.min(1024));
    for _ in 0..owner_len {
        let owner: Owner = reader.read()?;
        let owner_end = reader.offset();
        // `Owner::input_fingerprint` 是结构体尾字段，编码尾 32 字节即为指纹原值。
        let fp_offset = owner_end - 32;
        debug_assert_eq!(&raw[fp_offset..owner_end], &owner.input_fingerprint);
        owner_fingerprint_offsets.push(fp_offset - owners_start);
        owners.push(owner);
    }
    let owners_end = reader.offset();
    let (initialization, initialization_range) = read_table_with_range(&mut reader)?;
    let (linkage, linkage_range) = read_table_with_range(&mut reader)?;
    let entry = reader.read()?;
    let input_fingerprint = reader.read()?;
    reader.finish()?;
    let module = Module {
        sources,
        expansions,
        definitions,
        types,
        aggregates,
        interfaces,
        implementations,
        opaques,
        owners,
        initialization,
        linkage,
        entry,
        input_fingerprint,
    };
    let layout = PrebuiltHirLayout {
        raw,
        definitions: definitions_range,
        types: types_range,
        aggregates: aggregates_range,
        interfaces: interfaces_range,
        implementations: implementations_range,
        opaques: opaques_range,
        owners: owners_start..owners_end,
        owner_fingerprint_offsets,
        initialization: initialization_range,
        linkage: linkage_range,
        sorted_definition_keys: Vec::new(),
    };
    Ok((module, layout))
}

fn splice_table<T: Serialize>(
    output: &mut Vec<u8>,
    table: &SharedTable<T>,
    prefix_table: &SharedTable<T>,
    raw: &[u8],
    range: &std::ops::Range<usize>,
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

fn encode_module_with_prefix(module: &Module, prefix: Option<&Validated>) -> Option<Vec<u8>> {
    let prefix = prefix?;
    let layout = prefix.prebuilt.as_deref()?;
    let base = prefix.module();
    let raw = &layout.raw;
    let prefix_owners_match = module.owners.len() >= base.owners.len()
        && module.owners[..base.owners.len()]
            .iter()
            .zip(&base.owners)
            .all(|(current, previous)| current.shares_structure_with(previous));
    let mut output = Vec::with_capacity(raw.len() + 65536);
    crate::canonical::encode_into(&mut output, &module.sources).ok()?;
    crate::canonical::encode_into(&mut output, &module.expansions).ok()?;
    splice_table(
        &mut output,
        &module.definitions,
        &base.definitions,
        raw,
        &layout.definitions,
    )
    .ok()?;
    splice_table(&mut output, &module.types, &base.types, raw, &layout.types).ok()?;
    splice_table(
        &mut output,
        &module.aggregates,
        &base.aggregates,
        raw,
        &layout.aggregates,
    )
    .ok()?;
    splice_table(
        &mut output,
        &module.interfaces,
        &base.interfaces,
        raw,
        &layout.interfaces,
    )
    .ok()?;
    splice_table(
        &mut output,
        &module.implementations,
        &base.implementations,
        raw,
        &layout.implementations,
    )
    .ok()?;
    splice_table(
        &mut output,
        &module.opaques,
        &base.opaques,
        raw,
        &layout.opaques,
    )
    .ok()?;
    if prefix_owners_match {
        crate::canonical::write_len(&mut output, module.owners.len()).ok()?;
        let base_offset = output.len();
        output.extend_from_slice(&raw[layout.owners.clone()]);
        for (owner, &fp_rel) in module.owners[..base.owners.len()]
            .iter()
            .zip(&layout.owner_fingerprint_offsets)
        {
            let start = base_offset + fp_rel;
            output[start..start + 32].copy_from_slice(&owner.input_fingerprint);
        }
        for owner in &module.owners[base.owners.len()..] {
            crate::canonical::encode_into(&mut output, owner).ok()?;
        }
    } else {
        crate::canonical::encode_into(&mut output, &module.owners).ok()?;
    }
    splice_table(
        &mut output,
        &module.initialization,
        &base.initialization,
        raw,
        &layout.initialization,
    )
    .ok()?;
    splice_table(
        &mut output,
        &module.linkage,
        &base.linkage,
        raw,
        &layout.linkage,
    )
    .ok()?;
    crate::canonical::encode_into(&mut output, &module.entry).ok()?;
    crate::canonical::encode_into(&mut output, &module.input_fingerprint).ok()?;
    Some(output)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Initialization {
    pub definition: DefId,
    pub domain: StorageDomain,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum StorageDomain {
    Constant,
    Process,
    Coroutine,
    OsThread,
    Lazy,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Linkage {
    pub definition: DefId,
    pub export_name: Option<String>,
    pub import_name: Option<String>,
    pub section: Option<String>,
    pub used: bool,
    pub root_kind: super::semantics::linkage::RootLinkageKind,
    pub foreign: Option<super::semantics::foreign::ForeignEffect>,
    pub naked: bool,
}

#[cfg(test)]
mod validated_tests {
    use super::{DecodeError, Module, Source, Type, TypeId, Validated};
    use crate::canonical;

    #[test]
    fn decoded_shared_hir_matches_frozen_bytes_and_fingerprint() {
        let module = Module {
            sources: vec![Source {
                path: "内建.gg".to_owned(),
                hash: [7; 32],
                length: 12,
            }],
            types: vec![
                Type::Unit,
                Type::Ptr(TypeId(0)),
                Type::Tuple(vec![TypeId(0), TypeId(1)]),
            ]
            .into(),
            ..Module::default()
        };
        let (frozen, bytes) = Validated::freeze(module).expect("冻结合法 HIR");
        let decoded = Validated::decode_shared(&bytes).expect("解码合法 HIR");
        assert_eq!(decoded, frozen);
        assert_eq!(canonical::to_vec(decoded.module()).unwrap(), bytes);

        let mut session = decoded.module().clone();
        assert!(std::ptr::eq(&session.types[0], &decoded.module().types[0]));
        session.types.push(Type::Bool);
        assert_eq!(decoded.module().types.len(), 3);
        assert_eq!(session.types.len(), 4);
    }

    #[test]
    fn decoded_shared_hir_rejects_invalid_structure_and_encoding() {
        let invalid = Module {
            types: vec![Type::Ptr(TypeId(0))].into(),
            ..Module::default()
        };
        let bytes = canonical::to_vec(&invalid).unwrap();
        let Err(DecodeError::Verify(error)) = Validated::decode_shared(&bytes) else {
            panic!("解码 HIR 必须拒绝类型自引用");
        };
        assert_eq!(error, Validated::freeze(invalid).unwrap_err());

        let (_, mut bytes) = Validated::freeze(Module::default()).unwrap();
        assert!(matches!(
            Validated::decode_shared(&bytes[..bytes.len() - 1]),
            Err(DecodeError::Encoding)
        ));
        bytes.push(0);
        assert!(matches!(
            Validated::decode_shared(&bytes),
            Err(DecodeError::Encoding)
        ));
    }

    #[test]
    fn freeze_with_prefix_matches_full_freeze_byte_for_byte() {
        use super::{
            DefId, Definition, DefinitionKind, Effects, ExprId, ExprKind, Expression, Literal,
            Location, Owner, Scope, ScopeId, ScopeKind,
        };
        let location = Location {
            source: 0,
            start: 0,
            end: 1,
            expansion: 0,
        };
        let make_owner = |definition: DefId, fingerprint: [u8; 32]| Owner {
            definition,
            parameters: Vec::new().into(),
            body: ExprId(0),
            expressions: vec![Expression {
                location,
                scope: ScopeId(0),
                unwind_plan: 0,
                kind: ExprKind::Literal(Literal::Bool(true)),
                adjustments: 0..0,
                effects: Effects::new(0),
            }]
            .into(),
            expression_types: vec![TypeId(0)].into(),
            expression_inputs: vec![TypeId(0)].into(),
            statements: Vec::new().into(),
            patterns: Vec::new().into(),
            locals: Vec::new().into(),
            scopes: vec![Scope {
                parent: None,
                kind: ScopeKind::Function,
                location,
                unwind_plan: 0,
            }]
            .into(),
            expression_ids: Vec::new().into(),
            statement_ids: Vec::new().into(),
            pattern_ids: Vec::new().into(),
            scope_ids: Vec::new().into(),
            arms: Vec::new().into(),
            select_arms: Vec::new().into(),
            fields: Vec::new().into(),
            pattern_fields: Vec::new().into(),
            string_parts: Vec::new().into(),
            dispatches: Vec::new().into(),
            adjustments: Vec::new().into(),
            checks: Vec::new().into(),
            captures: Vec::new().into(),
            variadic_calls: Vec::new().into(),
            borrow_constraints: Vec::new().into(),
            foreign_calls: Vec::new().into(),
            cleanup: Vec::new().into(),
            cleanup_plans: vec![
                super::CleanupPlan {
                    exit: super::ExitKind::Unwind(ScopeId(0)),
                    actions: 0..0,
                    destination: None,
                },
                super::CleanupPlan {
                    exit: super::ExitKind::Return,
                    actions: 0..0,
                    destination: None,
                },
            ]
            .into(),
            cleanup_actions: Vec::new().into(),
            return_plan: 1,
            assembly: Vec::new().into(),
            input_fingerprint: fingerprint,
        };
        let base = Module {
            sources: vec![Source {
                path: "builtin.gg".to_owned(),
                hash: [1; 32],
                length: 10,
            }],
            definitions: vec![Definition {
                key: [2; 32],
                module: 0,
                name: "f".to_owned(),
                parent: None,
                location: Some(location),
                kind: DefinitionKind::Function,
                signature: Some(TypeId(0)),
                parameters: Vec::new(),
                obligations: Vec::new(),
                public: true,
                track_caller: false,
            }]
            .into(),
            types: vec![Type::Unit].into(),
            owners: vec![make_owner(DefId(0), [3; 32])],
            input_fingerprint: [4; 32],
            ..Module::default()
        };
        let (_, base_bytes) = Validated::freeze(base).expect("基线 HIR 冻结");
        let prefix = Validated::decode_shared(&base_bytes).expect("解码基线 HIR");
        let mut session = prefix.module().clone();
        session.sources.push(Source {
            path: "user.gg".to_owned(),
            hash: [5; 32],
            length: 8,
        });
        session.definitions.push(Definition {
            key: [6; 32],
            module: 1,
            name: "main".to_owned(),
            parent: None,
            location: Some(Location {
                source: 1,
                start: 0,
                end: 1,
                expansion: 0,
            }),
            kind: DefinitionKind::Function,
            signature: Some(TypeId(1)),
            parameters: Vec::new(),
            obligations: Vec::new(),
            public: true,
            track_caller: false,
        });
        session.types.push(Type::Bool);
        session.owners[0].input_fingerprint = [9; 32];
        session.owners.push(make_owner(DefId(1), [8; 32]));
        session.entry = Some(DefId(1));
        session.input_fingerprint = [7; 32];
        let full_copy = session.clone();
        let (fast, fast_bytes) =
            Validated::freeze_with_prefix(session, Some(&prefix)).expect("前缀冻结");
        let (full, full_bytes) = Validated::freeze(full_copy).expect("全量冻结");
        assert_eq!(fast_bytes, full_bytes);
        assert_eq!(fast, full);
    }
}
