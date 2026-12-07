//! `StableTypeKey`、`MonoKey` 的规范编码与 interner。
//!
//! 编码遵循 GBC1：小端定宽整数、`u16` 枚举 tag、长度前缀序列；全部经
//! `gugu-mono-v1` 域哈希。session-local 的 `DefId`/`TyId` 不进入编码，名义类型只
//! 携带 `Definition.key` 稳定键。

use crate::{
    Diagnostic, DiagnosticCode, SourceMap,
    hash::hash_domain,
    hir::{self, Module},
    semantics::{CallableId, DefRef, Identities, Model, TraitRef, Ty},
    target::TargetName,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// 调用 ABI：Gugu 内部或 C。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MonoCallAbi {
    Gugu,
    C,
}

/// 实例化的定义种类；与 HIR `DefinitionKind` 对应，仅供计划与摘要投影使用，
/// 不进入 `MonoKey`（definition 稳定键本身已区分种类）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MonoKind {
    Function,
    Closure,
    Async,
    StaticInit,
    GlobalAsm,
}

/// 单态化实例的规范身份；字段与规范一一对应。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MonoKey {
    pub definition: [u8; 32],
    pub type_arguments: Vec<StableTypeKey>,
    pub const_arguments: Vec<Vec<u8>>,
    pub selected_impls: Vec<[u8; 32]>,
    pub call_abi: MonoCallAbi,
    pub target: String,
    pub harness_mode: bool,
    pub instrumentation_mode: u32,
}

impl MonoKey {
    /// 把 GBC1 规范字节追加到调用方缓冲中；相同字段值必须逐字节一致。
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.definition);
        encode_u64(
            out,
            u64::try_from(self.type_arguments.len()).expect("类型实参数量适配 GBC1"),
        );
        for argument in &self.type_arguments {
            out.extend_from_slice(argument);
        }
        encode_byte_sequences(out, &self.const_arguments);
        encode_u64(
            out,
            u64::try_from(self.selected_impls.len()).expect("impl 数量适配 GBC1"),
        );
        for key in &self.selected_impls {
            out.extend_from_slice(key);
        }
        let abi = match self.call_abi {
            MonoCallAbi::Gugu => 0u16,
            MonoCallAbi::C => 1,
        };
        out.extend_from_slice(&abi.to_le_bytes());
        encode_string(out, &self.target);
        out.push(u8::from(self.harness_mode));
        out.extend_from_slice(&self.instrumentation_mode.to_le_bytes());
    }

    /// GBC1 规范字节；相同字段值必须逐字节一致。
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            64 + self.type_arguments.len() * 32
                + self.selected_impls.len() * 32
                + self.target.len(),
        );
        self.encode_into(&mut out);
        out
    }

    /// `gugu-mono-v1` 域摘要；流式喂入 blake3，不分配临时字节缓冲。
    pub fn digest(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"gugu-mono-v1");
        hasher.update(&[0]);
        hasher.update(&self.definition);
        hasher.update(
            &u64::try_from(self.type_arguments.len())
                .expect("类型实参数量适配 GBC1")
                .to_le_bytes(),
        );
        for argument in &self.type_arguments {
            hasher.update(argument);
        }
        hasher.update(&(self.const_arguments.len() as u64).to_le_bytes());
        for sequence in &self.const_arguments {
            hasher.update(&(sequence.len() as u64).to_le_bytes());
            hasher.update(sequence);
        }
        hasher.update(
            &u64::try_from(self.selected_impls.len())
                .expect("impl 数量适配 GBC1")
                .to_le_bytes(),
        );
        for key in &self.selected_impls {
            hasher.update(key);
        }
        let abi = match self.call_abi {
            MonoCallAbi::Gugu => 0u16,
            MonoCallAbi::C => 1,
        };
        hasher.update(&abi.to_le_bytes());
        hasher.update(&(self.target.len() as u64).to_le_bytes());
        hasher.update(self.target.as_bytes());
        hasher.update(&[u8::from(self.harness_mode)]);
        hasher.update(&self.instrumentation_mode.to_le_bytes());
        *hasher.finalize().as_bytes()
    }
}

/// 稳定类型键：类型规范字节的 `gugu-mono-v1` 域摘要。
pub type StableTypeKey = [u8; 32];

/// 摘要 interner：digest -> 规范字节；同摘要不同字节是内部错误，不得合并。
#[derive(Default)]
pub struct MonoInterner {
    keys: HashMap<[u8; 32], Vec<u8>>,
    types: HashMap<StableTypeKey, Vec<u8>>,
    scratch: Vec<u8>,
}

impl MonoInterner {
    /// 登记 `MonoKey`，返回域摘要；冲突立即报错停止。
    pub fn intern_key(&mut self, key: &MonoKey) -> Result<[u8; 32], Diagnostic> {
        self.scratch.clear();
        key.encode_into(&mut self.scratch);
        let digest = hash_domain("gugu-mono-v1", &self.scratch);
        intern_ref(&mut self.keys, digest, &self.scratch, "MonoKey")
    }

    /// 登记规范类型字节，返回稳定类型键。
    pub fn intern_type(&mut self, canonical: Vec<u8>) -> Result<StableTypeKey, Diagnostic> {
        let digest = hash_domain("gugu-mono-v1", &canonical);
        intern(&mut self.types, digest, canonical, "StableTypeKey")
    }

    /// 以切片方式登记规范类型字节，命中缓存时不克隆。
    pub fn intern_type_ref(&mut self, canonical: &[u8]) -> Result<StableTypeKey, Diagnostic> {
        let digest = hash_domain("gugu-mono-v1", canonical);
        intern_ref(&mut self.types, digest, canonical, "StableTypeKey")
    }

    /// 登记已在内建前缀解码期验证过摘要的 `MonoKey` 规范字节，跳过重复编码与哈希。
    pub(super) fn intern_known_key(
        &mut self,
        digest: [u8; 32],
        canonical: &[u8],
    ) -> Result<[u8; 32], Diagnostic> {
        debug_assert!(!canonical.is_empty());
        intern_ref(&mut self.keys, digest, canonical, "MonoKey")
    }

    /// 登记已在内建前缀解码期验证过摘要的规范类型字节，跳过重复哈希。
    pub(super) fn intern_known_type(
        &mut self,
        digest: StableTypeKey,
        canonical: &[u8],
    ) -> Result<StableTypeKey, Diagnostic> {
        debug_assert!(!canonical.is_empty());
        intern_ref(&mut self.types, digest, canonical, "StableTypeKey")
    }
}

fn intern_ref(
    table: &mut HashMap<[u8; 32], Vec<u8>>,
    digest: [u8; 32],
    canonical: &[u8],
    kind: &str,
) -> Result<[u8; 32], Diagnostic> {
    match table.get(&digest) {
        Some(existing) if existing.as_slice() == canonical => Ok(digest),
        Some(_) => Err(Diagnostic::error(
            DiagnosticCode::DefinitionHashCollision,
            format!("{kind} 摘要冲突：相同 digest 的规范字节不同"),
            None,
        )),
        None => {
            table.insert(digest, canonical.to_vec());
            Ok(digest)
        }
    }
}

fn intern(
    table: &mut HashMap<[u8; 32], Vec<u8>>,
    digest: [u8; 32],
    canonical: Vec<u8>,
    kind: &str,
) -> Result<[u8; 32], Diagnostic> {
    match table.get(&digest) {
        Some(existing) if *existing == canonical => Ok(digest),
        Some(_) => Err(Diagnostic::error(
            DiagnosticCode::DefinitionHashCollision,
            format!("{kind} 摘要冲突：相同 digest 的规范字节不同"),
            None,
        )),
        None => {
            table.insert(digest, canonical);
            Ok(digest)
        }
    }
}

fn encode_string(out: &mut Vec<u8>, value: &str) {
    encode_u64(out, value.len() as u64);
    out.extend_from_slice(value.as_bytes());
}

fn encode_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn encode_byte_sequences(out: &mut Vec<u8>, sequences: &[Vec<u8>]) {
    encode_u64(out, sequences.len() as u64);
    for sequence in sequences {
        encode_u64(out, sequence.len() as u64);
        out.extend_from_slice(sequence);
    }
}

/// 类型编码与单态化收集共享的只读上下文。
pub struct MonoContext<'a> {
    pub model: &'a Model<'a>,
    pub checked: &'a crate::semantics::CheckedSemantics,
    pub identities: &'a Identities,
    pub module: &'a Module,
    pub sources: &'a SourceMap,
    pub target: TargetName,
    pub harness: bool,
    /// 构建期函数表录制与进程内解释保留 runtime 标记入口及其依赖。
    pub retain_runtime_roots: bool,
    /// 调用方显式声明的 runtime 源路径与函数名，复用同一执行依赖闭包。
    pub runtime_entries: &'a [(&'a str, &'a str)],
    /// DefId 在本次 HIR 中连续；按定义直接索引 owner 与 callable。
    pub owner_of: Vec<Option<usize>>,
    pub callable_of: Vec<Option<CallableId>>,
    pub nominal_of: Vec<Option<usize>>,
    pub interface_of: Vec<Option<usize>>,
    pub opaque_of: Vec<Option<u32>>,
    /// 每个闭合上下文独占该惰性类型表；不同编译 action 不共享 session-local 类型。
    pub semantic_types: Vec<std::cell::OnceCell<Ty>>,
    /// DefId -> 声明 `DefRef`；匿名/合成定义为 `None`。
    pub definition_ref: Vec<Option<DefRef>>,
    /// DefId -> 源模块下标。
    pub definition_module: Vec<usize>,
    /// DefId 在当前 HIR 中稠密；每个 callable 保留首次 capture 的类型参数切片。
    pub(super) capture_parameters: Vec<Option<&'a [String]>>,
    /// 与固定 GLUE_DEFS 登记次序一一对应；命中和缺失都只在当前不可变 world 内求值一次。
    pub(crate) glue_definitions: Vec<std::cell::OnceCell<Option<hir::DefId>>>,
    /// 已验证内建编号前缀的实例派生；存在前缀外 impl 时保持当前 world 独立计算。
    pub(super) builtin: Option<super::builtin::InstalledBuiltin<'a>>,
}

impl<'a> MonoContext<'a> {
    pub fn new(
        model: &'a Model<'a>,
        checked: &'a crate::semantics::CheckedSemantics,
        identities: &'a Identities,
        module: &'a Module,
        sources: &'a SourceMap,
        target: TargetName,
        harness: bool,
    ) -> Self {
        let mut owner_of = vec![None; module.definitions.len()];
        let mut callable_of = vec![None; module.definitions.len()];
        let mut nominal_of = vec![None; module.definitions.len()];
        let mut interface_of = vec![None; module.definitions.len()];
        let mut opaque_of = vec![None; module.definitions.len()];
        let mut definition_ref = vec![None; module.definitions.len()];
        let mut definition_module = vec![0usize; module.definitions.len()];
        let mut capture_parameters = vec![None; module.definitions.len()];
        for (module_index, table) in identities.items.iter().enumerate() {
            for (item, definition) in table.iter().enumerate() {
                if let Some(definition) = definition {
                    let index = definition.index();
                    definition_module[index] = module_index;
                    definition_ref[index] = Some(DefRef {
                        module: module_index,
                        item: crate::ast::ItemId(
                            u32::try_from(item).expect("AST 项编号不超过 u32"),
                        ),
                    });
                }
            }
        }
        for (module_index, functions) in identities.functions.iter().enumerate() {
            for (function, definition) in functions.iter().enumerate() {
                if let Some(definition) = definition {
                    callable_of[definition.index()] = Some(CallableId {
                        module: module_index,
                        function: u32::try_from(function).expect("FnId 不超过 u32"),
                    });
                    definition_module[definition.index()] = module_index;
                }
            }
        }
        for capture in checked.bodies.iter().flat_map(|body| &body.captures) {
            if let Some(callable) = capture.function {
                let index = identities.function(callable).index();
                debug_assert!(index < capture_parameters.len());
                capture_parameters[index].get_or_insert(capture.type_parameters.as_slice());
            }
        }
        for (index, owner) in module.owners.iter().enumerate() {
            debug_assert!(owner.definition.index() < owner_of.len());
            owner_of[owner.definition.index()] = Some(index);
            let mut definition = owner.definition;
            while definition_ref[definition.index()].is_none() {
                definition = module.definitions[definition.index()]
                    .parent
                    .expect("匿名 owner 具有具名祖先");
            }
            definition_module[owner.definition.index()] = definition_module[definition.index()];
        }
        for (index, nominal) in model.nominal.iter().enumerate() {
            nominal_of[identities.item(nominal.definition).index()] = Some(index);
        }
        for (index, definition) in identities.interfaces.iter().enumerate() {
            interface_of[definition.index()] = Some(index);
        }
        for (index, definition) in identities.opaques.iter().enumerate() {
            opaque_of[definition.index()] =
                Some(u32::try_from(index).expect("不透明声明编号不超过 u32"));
        }
        Self {
            model,
            checked,
            identities,
            module,
            target,
            sources,
            harness,
            retain_runtime_roots: false,
            runtime_entries: &[],
            definition_ref,
            owner_of,
            callable_of,
            nominal_of,
            interface_of,
            opaque_of,
            semantic_types: (0..module.types.len())
                .map(|_| std::cell::OnceCell::new())
                .collect(),
            definition_module,
            capture_parameters,
            glue_definitions: (0..crate::runtime::GLUE_DEFS.len())
                .map(|_| std::cell::OnceCell::new())
                .collect(),
            builtin: None,
        }
    }

    pub fn definition_key(&self, definition: hir::DefId) -> [u8; 32] {
        self.module.definitions[definition.index()].key
    }

    pub fn item_key(&self, definition: DefRef) -> [u8; 32] {
        self.definition_key(self.identities.item(definition))
    }

    pub fn function_key(&self, id: CallableId) -> [u8; 32] {
        self.definition_key(self.identities.function(id))
    }

    /// 规范类型字节：具体类型不得含参数、投影或未收敛变量。
    pub fn encode_type(&self, ty: &Ty) -> Result<Vec<u8>, Diagnostic> {
        let mut out = Vec::new();
        self.encode_type_into(ty, &mut out)?;
        Ok(out)
    }

    /// 类型的唯一稳定键：规范类型字节的 `gugu-mono-v1` 域摘要。
    ///
    /// 冻结类型表（`late::universe`）、具体 GIR 类型表与 LIR 符号地址共用本函数，
    /// 不允许任何调用方对同一 `Ty` 走第二条编码路径——否则 `TypeId`、类型描述符与
    /// `universe.record` 无法互相解析。
    pub fn type_key(&self, ty: &Ty) -> Result<StableTypeKey, Diagnostic> {
        thread_local! {
            static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        SCRATCH.with(|cell| {
            if let Ok(mut buffer) = cell.try_borrow_mut() {
                buffer.clear();
                self.encode_type_into(ty, &mut buffer)?;
                Ok(hash_domain("gugu-mono-v1", &buffer))
            } else {
                Ok(hash_domain("gugu-mono-v1", &self.encode_type(ty)?))
            }
        })
    }

    fn encode_type_into(&self, ty: &Ty, out: &mut Vec<u8>) -> Result<(), Diagnostic> {
        let invalid = || {
            Err(Diagnostic::error(
                DiagnosticCode::MonoDivergence,
                "具体类型不能包含泛型参数、投影或未收敛类型变量",
                None,
            ))
        };
        match ty {
            Ty::Error | Ty::Var(_) | Ty::Param(_) | Ty::Projection(..) => invalid()?,
            Ty::Never => out.extend_from_slice(&1u16.to_le_bytes()),
            Ty::Unit => out.extend_from_slice(&2u16.to_le_bytes()),
            Ty::Bool => out.extend_from_slice(&3u16.to_le_bytes()),
            Ty::Int { signed, bits } => {
                out.extend_from_slice(&4u16.to_le_bytes());
                out.push(u8::from(*signed));
                out.extend_from_slice(&bits.to_le_bytes());
            }
            Ty::Float(bits) => {
                out.extend_from_slice(&5u16.to_le_bytes());
                out.extend_from_slice(&bits.to_le_bytes());
            }
            Ty::Char => out.extend_from_slice(&6u16.to_le_bytes()),
            Ty::String => out.extend_from_slice(&7u16.to_le_bytes()),
            Ty::TypeId => out.extend_from_slice(&8u16.to_le_bytes()),
            Ty::Range => out.extend_from_slice(&9u16.to_le_bytes()),
            Ty::Ref(inner) => {
                out.extend_from_slice(&10u16.to_le_bytes());
                self.encode_type_into(inner, out)?;
            }
            Ty::Ptr(inner) => {
                out.extend_from_slice(&11u16.to_le_bytes());
                self.encode_type_into(inner, out)?;
            }
            Ty::Slice(inner) => {
                out.extend_from_slice(&12u16.to_le_bytes());
                self.encode_type_into(inner, out)?;
            }
            Ty::Array(inner, length) => {
                out.extend_from_slice(&13u16.to_le_bytes());
                encode_u64(
                    out,
                    length.known().ok_or_else(|| {
                        crate::Diagnostic::error(
                            crate::DiagnosticCode::InvalidType,
                            "数组长度尚未实例化",
                            None,
                        )
                    })?,
                );
                self.encode_type_into(inner, out)?;
            }
            Ty::Const(length) => {
                out.extend_from_slice(&40u16.to_le_bytes());
                encode_u64(
                    out,
                    length.known().ok_or_else(|| {
                        Diagnostic::error(
                            DiagnosticCode::InvalidType,
                            "comptime 参数尚未实例化",
                            None,
                        )
                    })?,
                );
            }
            Ty::Tuple(parts) => {
                out.extend_from_slice(&14u16.to_le_bytes());
                encode_u64(out, parts.len() as u64);
                for part in parts {
                    self.encode_type_into(part, out)?;
                }
            }
            Ty::Function(parameters, result) => {
                out.extend_from_slice(&15u16.to_le_bytes());
                encode_u64(out, parameters.len() as u64);
                for parameter in parameters {
                    self.encode_type_into(parameter, out)?;
                }
                self.encode_type_into(result, out)?;
            }
            Ty::Callable(id, arguments, signature) => {
                out.extend_from_slice(&16u16.to_le_bytes());
                out.extend_from_slice(&self.function_key(*id));
                out.extend_from_slice(
                    &(self.call_abi(self.identities.function(*id)) as u16).to_le_bytes(),
                );
                encode_u64(out, arguments.len() as u64);
                for argument in arguments {
                    self.encode_type_into(argument, out)?;
                }
                self.encode_type_into(signature, out)?;
            }
            Ty::Named(index, arguments) => {
                let nominal = self
                    .model
                    .nominal
                    .get(*index)
                    .ok_or_else(|| internal("名义类型索引越界"))?;
                out.extend_from_slice(&17u16.to_le_bytes());
                out.extend_from_slice(&self.item_key(nominal.definition));
                out.push(nominal.repr.flags());
                encode_u64(out, nominal.repr.align);
                match nominal.repr.tag {
                    Some((signed, bits)) => {
                        out.push(1);
                        out.push(u8::from(signed));
                        out.extend_from_slice(&bits.to_le_bytes());
                    }
                    None => out.push(0),
                }
                encode_u64(out, nominal.discriminants.len() as u64);
                for discriminant in &nominal.discriminants {
                    out.extend_from_slice(&discriminant.to_le_bytes());
                }
                encode_u64(out, arguments.len() as u64);
                for argument in arguments {
                    self.encode_type_into(argument, out)?;
                }
            }
            Ty::Opaque(..) => {
                let hidden = self.model.hidden_type(ty, &self.checked.hidden_types)?;
                self.encode_type_into(&hidden, out)?;
            }
            Ty::Dyn(interfaces) => {
                out.extend_from_slice(&19u16.to_le_bytes());
                let mut canonical = interfaces
                    .iter()
                    .map(|interface| {
                        let mut bytes = Vec::new();
                        self.encode_trait_ref_into(interface, &mut bytes)?;
                        Ok(bytes)
                    })
                    .collect::<Result<Vec<_>, Diagnostic>>()?;
                canonical.sort_unstable();
                canonical.dedup();
                encode_u64(out, canonical.len() as u64);
                for bytes in canonical {
                    out.extend_from_slice(&bytes);
                }
            }
            Ty::Option(inner) => {
                out.extend_from_slice(&20u16.to_le_bytes());
                self.encode_type_into(inner, out)?;
            }
            Ty::Result(value, error) => {
                out.extend_from_slice(&21u16.to_le_bytes());
                self.encode_type_into(value, out)?;
                self.encode_type_into(error, out)?;
            }
            Ty::Chan(inner) => {
                out.extend_from_slice(&22u16.to_le_bytes());
                self.encode_type_into(inner, out)?;
            }
            Ty::Join(inner) => {
                out.extend_from_slice(&23u16.to_le_bytes());
                self.encode_type_into(inner, out)?;
            }
            Ty::MaybeUninit(inner) => {
                out.extend_from_slice(&24u16.to_le_bytes());
                self.encode_type_into(inner, out)?;
            }
            Ty::ChanClosed => out.extend_from_slice(&25u16.to_le_bytes()),
            Ty::TrySendErr => out.extend_from_slice(&26u16.to_le_bytes()),
            Ty::TryRecvErr => out.extend_from_slice(&27u16.to_le_bytes()),
            Ty::Panic => out.extend_from_slice(&28u16.to_le_bytes()),
            Ty::Formatter => out.extend_from_slice(&29u16.to_le_bytes()),
        }
        Ok(())
    }

    /// 规范 trait 引用：接口稳定键 + 实参。
    pub fn encode_trait_ref_into(
        &self,
        interface: &TraitRef,
        out: &mut Vec<u8>,
    ) -> Result<(), Diagnostic> {
        let definition = self
            .identities
            .interfaces
            .get(interface.id)
            .ok_or_else(|| internal("接口索引越界"))?;
        out.extend_from_slice(&self.definition_key(*definition));
        encode_u64(out, interface.arguments.len() as u64);
        for argument in &interface.arguments {
            self.encode_type_into(argument, out)?;
        }
        Ok(())
    }
}

/// 规范类型树节点数：叶计 1，构造器计 1 并递归；u64 饱和。
pub fn type_structure_size(ty: &Ty) -> u64 {
    fn size(ty: &Ty) -> u64 {
        let children = |types: &[Ty]| types.iter().map(size).fold(0u64, u64::saturating_add);
        match ty {
            Ty::Ref(t)
            | Ty::Ptr(t)
            | Ty::Slice(t)
            | Ty::Array(t, _)
            | Ty::Option(t)
            | Ty::Chan(t)
            | Ty::Join(t)
            | Ty::MaybeUninit(t) => 1u64.saturating_add(size(t)),
            Ty::Tuple(ts) => 1u64.saturating_add(children(ts)),
            Ty::Function(ts, ret) => 1u64.saturating_add(children(ts)).saturating_add(size(ret)),
            Ty::Callable(_, args, sig) => 1u64
                .saturating_add(children(args))
                .saturating_add(size(sig)),
            Ty::Named(_, args) | Ty::Opaque(_, args) => 1u64.saturating_add(children(args)),
            Ty::Dyn(interfaces) => 1u64.saturating_add(
                interfaces
                    .iter()
                    .map(|interface| 1u64.saturating_add(children(&interface.arguments)))
                    .fold(0u64, u64::saturating_add),
            ),
            Ty::Result(t, e) => 1u64.saturating_add(size(t)).saturating_add(size(e)),
            _ => 1,
        }
    }
    size(ty)
}

/// 以声明签名为模式，从实际签名解出泛型实参绑定。
///
/// 声明侧 `Param` 按名绑定；结构不匹配视为单态化内部不一致。
pub fn unify(
    declared: &Ty,
    actual: &Ty,
    bindings: &mut BTreeMap<String, Ty>,
) -> Result<(), Diagnostic> {
    if crate::semantics::traits::select::matches(declared, actual, bindings) {
        Ok(())
    } else {
        Err(internal("实例化签名与已经检查的调用点不一致"))
    }
}

fn internal(message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::InvalidType, message, None)
}
