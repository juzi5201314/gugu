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
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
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

/// 只有完整 verifier 可以创建；反序列化得到的 Module 必须重新验证，不直接恢复此凭据。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Validated {
    module: std::sync::Arc<Module>,
    fingerprint: [u8; 32],
}

#[derive(Debug)]
pub(crate) enum DecodeError {
    Encoding,
    Verify(crate::Diagnostic),
}

impl Validated {
    pub fn freeze(module: Module) -> Result<(Self, Vec<u8>), crate::Diagnostic> {
        module.verify()?;
        let bytes = crate::canonical::to_vec(&module).expect("HIR schema 序列化");
        Ok((Self::from_verified(module, &bytes), bytes))
    }

    /// 解码物化 HIR，完整验证后共享各表；原规范字节直接参与指纹，不再编码整张表。
    pub(crate) fn decode_shared(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut module: Module =
            crate::canonical::from_slice(bytes).map_err(|_| DecodeError::Encoding)?;
        module.verify().map_err(DecodeError::Verify)?;
        module.share();
        Ok(Self::from_verified(module, bytes))
    }

    // 仅由已验证且持有同一份规范编码的入口调用；共享表示不改变 HIR 编码。
    fn from_verified(module: Module, bytes: &[u8]) -> Self {
        let fingerprint = *blake3::Hasher::new_derive_key("gugu-validated-hir-v2")
            .update(bytes)
            .finalize()
            .as_bytes();
        Self {
            module: std::sync::Arc::new(module),
            fingerprint,
        }
    }
    pub fn module(&self) -> &Module {
        &self.module
    }
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }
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
}
