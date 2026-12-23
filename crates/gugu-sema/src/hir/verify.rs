use super::*;
use crate::{Diagnostic, DiagnosticCode};
mod array_init;
mod body;
mod cleanup;

fn invalid(message: &str) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::InvalidType,
        format!("HIR 冻结失败：{message}"),
        None,
    )
}

impl Module {
    pub fn verify(&self) -> Result<(), Diagnostic> {
        self.verify_with_prefix(None)
    }

    pub(crate) fn verify_with_prefix(&self, prefix: Option<&Validated>) -> Result<(), Diagnostic> {
        // 源码表镜像 `SourceMap`：内建源单元占据文件 ID 前缀，用户源码按逻辑路径排序追加在后。
        // 顺序由 `SourceMap` 保证，HIR 这里只要求路径唯一——它是 `Location.source` 下标与逻辑
        // 路径之间的双射，也是缓存命中重绑定位置的前提。
        let mut paths: Vec<&str> = self
            .sources
            .iter()
            .map(|source| source.path.as_str())
            .collect();
        paths.sort_unstable();
        if paths.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(invalid("源码路径不是唯一序列"));
        }
        let trusted_prefix = prefix.filter(|prefix| {
            let base = prefix.module();
            self.sources.len() >= base.sources.len()
                && self.sources[..base.sources.len()] == base.sources[..]
                && self.expansions.len() >= base.expansions.len()
                && self.expansions[..base.expansions.len()] == base.expansions[..]
        });
        let prefix_defs = trusted_prefix
            .filter(|prefix| {
                self.definitions
                    .shares_prefix_with(&prefix.module().definitions)
            })
            .map_or(0, |prefix| prefix.module().definitions.len());
        // 定义表按「内建前缀（物化顺序）+ 用户追加」定序，不再是全局按键排序；键仍是跨块引用
        // 身份，因此这里校验键唯一性，owner 表仍必须按定义下标递增。
        let unique_keys = if let Some(layout) = trusted_prefix
            .and_then(Validated::prebuilt_layout)
            .filter(|_| prefix_defs > 0)
        {
            let mut suffix_keys: Vec<[u8; 32]> = self
                .definitions
                .suffix()
                .iter()
                .map(|definition| definition.key)
                .collect();
            suffix_keys.sort_unstable();
            !suffix_keys.windows(2).any(|pair| pair[0] == pair[1])
                && !suffix_keys
                    .iter()
                    .any(|key| layout.sorted_definition_keys.binary_search(key).is_ok())
        } else {
            let mut keys: Vec<[u8; 32]> = self
                .definitions
                .iter()
                .map(|definition| definition.key)
                .collect();
            keys.sort_unstable();
            !keys.windows(2).any(|pair| pair[0] == pair[1])
        };
        let modules_monotonic = if prefix_defs > 0 {
            let boundary_ok = self
                .definitions
                .suffix()
                .first()
                .is_none_or(|first| self.definitions[prefix_defs - 1].module <= first.module);
            boundary_ok
                && self
                    .definitions
                    .suffix()
                    .windows(2)
                    .all(|pair| pair[0].module <= pair[1].module)
        } else {
            self.definitions
                .iter()
                .zip(self.definitions.iter().skip(1))
                .all(|(left, right)| left.module <= right.module)
        };
        if !unique_keys
            || !self
                .owners
                .windows(2)
                .all(|pair| pair[0].definition < pair[1].definition)
            || !modules_monotonic
        {
            return Err(invalid("定义及 owner 身份不是规范唯一序列"));
        }
        let expansion_start = trusted_prefix.map_or(0, |prefix| prefix.module().expansions.len());
        for (index, expansion) in self.expansions.iter().enumerate().skip(expansion_start) {
            if expansion.parent as usize > index
                || expansion.call.expansion != expansion.parent
                || !self.location(&expansion.call)
                || !self.location(&expansion.definition)
                || self
                    .sources
                    .get(expansion.source as usize)
                    .is_none_or(|source| source.hash != expansion.hash)
            {
                return Err(invalid("展开记录没有合法的父上下文及源码摘要"));
            }
        }
        // 每个定义只有一个父节点，三色状态使归属校验为 O(定义数)，不逐节点重走整条祖先链。
        for (offset, definition) in self.definitions.iter().skip(prefix_defs).enumerate() {
            let index = prefix_defs + offset;
            if definition.parent.is_some_and(|parent| !self.definition(parent) || parent.index() == index)
                || definition.location.as_ref().is_some_and(|location| !self.location(location))
                || definition.signature.is_some_and(|ty| !self.ty(ty))
                || definition.parameters.iter().any(|parameter| matches!(parameter.kind, ParameterKind::Comptime(ty) if !self.ty(ty)))
                || definition.obligations.iter().any(|bound| !self.obligation(bound)) {
                return Err(invalid("定义签名、位置或泛型约束越界"));
            }
        }
        self.verify_parents(prefix_defs)?;
        let prefix_types = trusted_prefix
            .filter(|prefix| {
                prefix_defs > 0
                    && self.types.shares_prefix_with(&prefix.module().types)
                    && self
                        .interfaces
                        .shares_prefix_with(&prefix.module().interfaces)
            })
            .map_or(0, |prefix| prefix.module().types.len());
        for (offset, ty) in self.types.iter().skip(prefix_types).enumerate() {
            let index = prefix_types + offset;
            if !self.type_shape(ty, index) {
                return Err(invalid("驻留类型包含未形成引用或子类型循环"));
            }
        }
        self.verify_declarations(trusted_prefix.filter(|_| prefix_defs > 0))?;
        let prefix_owners = trusted_prefix
            .filter(|prefix| {
                let base = prefix.module();
                prefix_defs > 0
                    && prefix_types > 0
                    && self.aggregates.shares_prefix_with(&base.aggregates)
                    && self.owners.len() >= base.owners.len()
                    && self.owners[..base.owners.len()]
                        .iter()
                        .zip(&base.owners)
                        .all(|(current, previous)| current.shares_structure_with(previous))
            })
            .map_or(0, |prefix| prefix.module().owners.len());
        if prefix_owners < self.owners.len() {
            // DefId 稠密；按定义索引聚合表使 field_count/variant_fields 为 O(1)。
            let mut aggregate_by_def = vec![u32::MAX; self.definitions.len()];
            for (index, aggregate) in self.aggregates.iter().enumerate() {
                if aggregate_by_def[aggregate.definition.index()] == u32::MAX {
                    aggregate_by_def[aggregate.definition.index()] = index as u32;
                }
            }
            for owner in &self.owners[prefix_owners..] {
                self.verify_owner(owner, &aggregate_by_def)?;
            }
        }
        if let Some(entry) = self.entry
            && (!self.definition(entry)
                || self.definitions[entry.index()].kind != DefinitionKind::Function
                || self
                    .owners
                    .binary_search_by_key(&entry, |owner| owner.definition)
                    .is_err())
        {
            return Err(invalid("入口没有已验证函数 body"));
        }
        let init_start = trusted_prefix
            .filter(|prefix| {
                prefix_defs > 0
                    && self
                        .initialization
                        .shares_prefix_with(&prefix.module().initialization)
            })
            .map_or(0, |prefix| prefix.module().initialization.len());
        for initialization in self.initialization.iter().skip(init_start) {
            if !self.definition(initialization.definition) {
                return Err(invalid("初始化顺序引用未知定义"));
            }
        }
        let link_start = trusted_prefix
            .filter(|prefix| {
                prefix_defs > 0 && self.linkage.shares_prefix_with(&prefix.module().linkage)
            })
            .map_or(0, |prefix| prefix.module().linkage.len());
        for linkage in self.linkage.iter().skip(link_start) {
            if !self.definition(linkage.definition)
                || linkage
                    .export_name
                    .iter()
                    .chain(&linkage.import_name)
                    .chain(&linkage.section)
                    .any(|name| name.is_empty() || name.contains('\0'))
            {
                return Err(invalid("链接记录没有有效的声明身份或名称"));
            }
        }
        Ok(())
    }

    fn verify_declarations(&self, prefix: Option<&Validated>) -> Result<(), Diagnostic> {
        let agg_start = prefix
            .filter(|prefix| {
                self.aggregates
                    .shares_prefix_with(&prefix.module().aggregates)
                    && self.types.shares_prefix_with(&prefix.module().types)
            })
            .map_or(0, |prefix| prefix.module().aggregates.len());
        for aggregate in self.aggregates.iter().skip(agg_start) {
            if !self.definition(aggregate.definition)
                || !matches!(
                    self.definitions[aggregate.definition.index()].kind,
                    DefinitionKind::Struct | DefinitionKind::Enum | DefinitionKind::Union
                )
                || aggregate.representation.flags & !7 != 0
                || !aggregate.representation.align.is_power_of_two()
                || aggregate
                    .variants
                    .iter()
                    .flat_map(|variant| &variant.fields)
                    .any(|field| !self.ty(field.ty))
            {
                return Err(invalid("聚合字段或布局属性不完整"));
            }
            let is_enum =
                self.definitions[aggregate.definition.index()].kind == DefinitionKind::Enum;
            if (is_enum && aggregate.discriminants.len() != aggregate.variants.len())
                || (!is_enum && !aggregate.discriminants.is_empty())
            {
                return Err(invalid("聚合判别值表与变体不一致"));
            }
        }
        let iface_start = prefix
            .filter(|prefix| {
                self.interfaces
                    .shares_prefix_with(&prefix.module().interfaces)
                    && self.types.shares_prefix_with(&prefix.module().types)
            })
            .map_or(0, |prefix| prefix.module().interfaces.len());
        for interface in self.interfaces.iter().skip(iface_start) {
            if !self.definition(interface.definition)
                || self.definitions[interface.definition.index()].kind != DefinitionKind::Trait
                || !self.members(&interface.members)
            {
                return Err(invalid("接口成员表不完整"));
            }
        }
        let impl_start = prefix
            .filter(|prefix| {
                self.implementations
                    .shares_prefix_with(&prefix.module().implementations)
                    && self.types.shares_prefix_with(&prefix.module().types)
            })
            .map_or(0, |prefix| prefix.module().implementations.len());
        for implementation in self.implementations.iter().skip(impl_start) {
            if !self.definition(implementation.definition)
                || !self.ty(implementation.self_ty)
                || implementation
                    .interface
                    .as_ref()
                    .is_some_and(|interface| !self.trait_ref(interface))
                || !self.members(&implementation.members)
            {
                return Err(invalid("实现头或关联成员不完整"));
            }
        }
        let opaque_start = prefix
            .filter(|prefix| {
                self.opaques.shares_prefix_with(&prefix.module().opaques)
                    && self.types.shares_prefix_with(&prefix.module().types)
            })
            .map_or(0, |prefix| prefix.module().opaques.len());
        for opaque in self.opaques.iter().skip(opaque_start) {
            if !self.definition(opaque.definition) || opaque.hidden.is_some_and(|ty| !self.ty(ty)) {
                return Err(invalid("隐藏类型引用越界"));
            }
        }
        Ok(())
    }

    fn members(&self, members: &[Member]) -> bool {
        members.windows(2).all(|pair| pair[0].name < pair[1].name)
            && members.iter().all(|member| {
                member
                    .definition
                    .is_none_or(|definition| self.definition(definition))
                    && match &member.kind {
                        MemberKind::Method { signature, .. } => self.ty(*signature),
                        MemberKind::Type(ty) => ty.is_none_or(|ty| self.ty(ty)),
                        MemberKind::Constant { ty, .. } => self.ty(*ty),
                    }
            })
    }

    fn definition(&self, id: DefId) -> bool {
        id.index() < self.definitions.len()
    }
    fn ty(&self, id: TypeId) -> bool {
        id.index() < self.types.len()
    }
    fn location(&self, location: &Location) -> bool {
        location.start <= location.end
            && self
                .sources
                .get(location.source as usize)
                .is_some_and(|source| location.end <= source.length)
            && (location.expansion == 0
                || self
                    .expansions
                    .get(location.expansion as usize - 1)
                    .is_some_and(|expansion| expansion.source == location.source))
    }
    fn trait_ref(&self, interface: &TraitRef) -> bool {
        self.definition(interface.definition)
            && self.definitions[interface.definition.index()].kind == DefinitionKind::Trait
            && interface.arguments.iter().all(|&ty| self.ty(ty))
    }
    fn obligation(&self, obligation: &Obligation) -> bool {
        match obligation {
            Obligation::Trait { ty, interface } => self.ty(*ty) && self.trait_ref(interface),
            Obligation::Callable { ty, signature } => self.ty(*ty) && self.ty(*signature),
            Obligation::Equal { left, right } => self.ty(*left) && self.ty(*right),
        }
    }
    fn type_shape(&self, ty: &Type, index: usize) -> bool {
        let child = |ty: TypeId| ty.index() < index;
        let children = |types: &[TypeId]| types.iter().copied().all(child);
        match ty {
            Type::Never
            | Type::Unit
            | Type::Bool
            | Type::Char
            | Type::String
            | Type::TypeId
            | Type::Range
            | Type::ChanClosed
            | Type::TrySendErr
            | Type::TryRecvErr
            | Type::Panic
            | Type::Formatter => true,
            Type::Int { bits, .. } => matches!(bits, 8 | 16 | 32 | 64 | 128),
            Type::Float(bits) => matches!(bits, 32 | 64),
            Type::Const(length) => self.array_length(length),
            Type::Array(ty, length) => child(*ty) && self.array_length(length),
            Type::Ref(ty)
            | Type::Ptr(ty)
            | Type::Slice(ty)
            | Type::Option(ty)
            | Type::Chan(ty)
            | Type::Join(ty)
            | Type::MaybeUninit(ty) => child(*ty),
            Type::Tuple(types) => children(types),
            Type::Function { parameters, result } => children(parameters) && child(*result),
            Type::Callable {
                definition,
                arguments,
                signature,
            } => self.definition(*definition) && children(arguments) && child(*signature),
            Type::Named {
                definition,
                arguments,
            }
            | Type::Opaque {
                definition,
                arguments,
            } => self.definition(*definition) && children(arguments),
            Type::Parameter { owner, index } => self
                .definitions
                .get(owner.index())
                .is_some_and(|definition| (*index as usize) < definition.parameters.len()),
            Type::Projection {
                self_ty,
                interface,
                member,
            } => {
                child(*self_ty)
                    && self.trait_ref(interface)
                    && children(&interface.arguments)
                    && self
                        .interfaces
                        .iter()
                        .find(|entry| entry.definition == interface.definition)
                        .is_some_and(|entry| (*member as usize) < entry.members.len())
            }
            Type::Dyn(interfaces) => interfaces
                .iter()
                .all(|interface| self.trait_ref(interface) && children(&interface.arguments)),
            Type::Result(value, error) => child(*value) && child(*error),
        }
    }

    pub(super) fn array_length(&self, length: &ArrayLength) -> bool {
        match length {
            ArrayLength::Known(_) | ArrayLength::Constant(_) => true,
            ArrayLength::Arithmetic(op, operands) => {
                op.is_valid() && self.array_length(&operands.0) && self.array_length(&operands.1)
            }
            ArrayLength::Param((owner, index)) => {
                self.definitions
                    .get(owner.index())
                    .is_some_and(|definition| {
                        definition
                            .parameters
                            .get(*index as usize)
                            .is_some_and(|parameter| {
                                matches!(parameter.kind, ParameterKind::Comptime(_))
                            })
                    })
            }
        }
    }
}

impl Module {
    fn verify_parents(&self, prefix_defs: usize) -> Result<(), Diagnostic> {
        let mut states = vec![0u8; self.definitions.len()];
        // 前缀定义均已校验无环且只引用前缀内父节点，直接标为已完成。
        states[..prefix_defs].fill(2);
        let mut trail = Vec::new();
        for start in prefix_defs..states.len() {
            if states[start] == 2 {
                continue;
            }
            let mut next = Some(DefId(start as u32));
            while let Some(id) = next {
                match states[id.index()] {
                    2 => break,
                    1 => return Err(invalid("定义归属形成循环")),
                    _ => {}
                }
                states[id.index()] = 1;
                trail.push(id);
                next = self.definitions[id.index()].parent;
            }
            for id in trail.drain(..) {
                states[id.index()] = 2;
            }
        }
        Ok(())
    }
}
