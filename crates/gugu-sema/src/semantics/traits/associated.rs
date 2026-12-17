use super::super::super::ast::{
    AstRange, BoundKind, GenericParam, GenericParamKind, ItemKind, PathId,
};
use super::super::model::{ConstantValue, DefRef, Model, Ty, substitute};
use super::select::{match_list, matches};
use super::{Member, MemberKind, Obligation, Owner, TraitRef};
use crate::Diagnostic;
use std::collections::BTreeMap;

impl Model<'_> {
    /// 泛型关联常量沿已检查的 trait 实例选择实现，复用 impl 收集阶段的常量结果。
    pub fn associated_constant_value(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        name: &str,
    ) -> Result<(DefRef, &ConstantValue), Diagnostic> {
        let (implementation, _) = self.select_impl(ty, interface, &[])?.ok_or_else(|| {
            self.trait_error(
                self.traits.interfaces[interface.id]
                    .definition
                    .expect("关联常量属于具名 trait"),
                "关联常量没有具体 trait 实现",
            )
        })?;
        let implementation = &self.traits.implementations[implementation];
        let Some(Member {
            kind: MemberKind::Const {
                value: Some(value), ..
            },
            ..
        }) = implementation
            .members
            .get(name)
            .or_else(|| self.traits.interfaces[interface.id].members.get(name))
        else {
            return Err(self.trait_error(implementation.definition, "关联常量没有已求值结果"));
        };
        Ok((implementation.definition, value))
    }

    /// 方法调用可以为省略实参的名义类型引入推断变量；类型投影与关联常量仍要求确定的前缀。
    pub(in super::super) fn type_prefix(
        &self,
        module: usize,
        path: PathId,
        parts: &[&str],
        params: &BTreeMap<String, Ty>,
        infer: Option<&mut dyn FnMut() -> Ty>,
    ) -> Result<Option<Ty>, Diagnostic> {
        if parts.len() < 2 {
            return Ok(None);
        }
        let prefix = &parts[..parts.len() - 1];
        let arena = &self.modules[module].arena;
        let node = &arena.paths[path.0 as usize];
        let segments = node.segments.as_slice(&arena.segments);
        let arguments = segments[parts.len() - 2].args.as_slice(&arena.generic_args);
        if let [name] = prefix {
            if let Some(ty) = params.get(*name) {
                if matches!(ty, Ty::Const(_)) {
                    return Err(self.error_at(&node.span, "comptime 泛型参数不是类型"));
                }
                if !arguments.is_empty() {
                    return Err(self.error_at(&node.span, "类型参数不能再接收泛型实参"));
                }
                return Ok(Some(ty.clone()));
            }
            if let Some(ty) = Ty::primitive(name) {
                if !arguments.is_empty() {
                    return Err(self.error_at(&node.span, "基础类型不能接收泛型实参"));
                }
                return Ok(Some(ty));
            }
        }
        let args = arguments
            .iter()
            .enumerate()
            .map(|(position, &arg)| {
                let slot = self.type_argument_namespace(module, prefix, position, arg);
                self.form_scoped_argument(module, arg, params, slot.map(|(_, ns)| ns))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(ty) = self.prelude_type(prefix, &args, &node.span)? {
            return Ok(Some(ty));
        }
        let Ok(def) = self.resolve_type(module, prefix) else {
            // 没有同名显式导入时，预导入枚举上写错的实参数量不能被调用上下文掩盖。
            if !args.is_empty() && matches!(prefix, ["Option" | "Result"]) {
                return Err(self.error_at(&node.span, "关联路径的类型实参数量不符"));
            }
            return Ok(None);
        };
        if let Some(id) = self.nominal_index(def) {
            let count = self.nominal[id].params.len();
            if args.is_empty()
                && let Some(fresh) = infer
            {
                return Ok(Some(self.inferred_nominal(id, fresh)));
            }
            if count != args.len() {
                return Err(self.error_at(&node.span, "关联路径的类型实参数量不符"));
            }
            self.check_generic_kinds(def, &args, &node.span)?;
            return Ok(Some(Ty::Named(id, args)));
        }
        if let ItemKind::TypeAlias {
            ty: Some(ty),
            generics,
        } = self.modules[def.module].arena.items[def.item.0 as usize].kind
        {
            let generics = generics.as_slice(&self.modules[def.module].arena.generic_params);
            if generics.len() != args.len() {
                return Err(self.error_at(&node.span, "类型别名实参数量不符"));
            }
            self.check_generic_kinds(def, &args, &node.span)?;
            let bindings = generics
                .iter()
                .zip(args)
                .map(|(generic, ty)| (self.generic_binding(def.module, &generic.kind).0, ty))
                .collect();
            return self
                .form_inner(def.module, ty, &bindings, &mut vec![def])
                .map(Some);
        }
        Ok(None)
    }
    pub(in super::super) fn association_head(
        &self,
        module: usize,
        path: PathId,
        params: &BTreeMap<String, Ty>,
        assumptions: &[Obligation],
    ) -> Result<Option<(Ty, Option<TraitRef>)>, Diagnostic> {
        let parts = self.path(module, path);
        if let Some(ty) = self.type_prefix(module, path, &parts, params, None)? {
            return Ok(Some((ty, None)));
        }
        let prefix = &parts[..parts.len() - 1];
        let definition = self.resolve_type(module, prefix).ok();
        let Some((id, interface)) =
            self.traits
                .interfaces
                .iter()
                .enumerate()
                .find(|(_, interface)| match interface.definition {
                    Some(def) => Some(def) == definition,
                    None => prefix.len() == 1 && interface.name == prefix[0],
                })
        else {
            return Ok(None);
        };
        let arena = &self.modules[module].arena;
        let segments = arena.paths[path.0 as usize]
            .segments
            .as_slice(&arena.segments);
        let arguments = segments[segments.len() - 2]
            .args
            .as_slice(&arena.generic_args)
            .iter()
            .map(|arg| self.form_arg(module, *arg, params, &mut Vec::new()))
            .collect::<Result<Vec<_>, _>>()?;
        if arguments.len() != interface.parameters.len() {
            return Err(self.error_at(
                &arena.paths[path.0 as usize].span,
                "关联路径的 trait 实参数量不符",
            ));
        }
        let interface = TraitRef { id, arguments };
        let mut candidates: Vec<Ty> = assumptions
            .iter()
            .filter(|bound| bound.interface == interface)
            .map(|bound| bound.ty.clone())
            .collect();
        for implementation in &self.traits.implementations {
            let Some(pattern) = &implementation.interface else {
                continue;
            };
            let mut bindings = BTreeMap::new();
            if pattern.id != id
                || implementation.negative
                || !match_list(&pattern.arguments, &interface.arguments, &mut bindings)
                || implementation
                    .parameters
                    .keys()
                    .any(|name| !bindings.contains_key(name))
            {
                continue;
            }
            let candidate = substitute(&implementation.self_ty, &bindings);
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
        candidates.sort();
        candidates.dedup();
        match candidates.len() {
            1 => Ok(Some((candidates.pop().expect("唯一候选"), Some(interface)))),
            _ => Err(self.error_at(
                &arena.paths[path.0 as usize].span,
                "trait 限定关联项不能唯一确定 Self",
            )),
        }
    }
    pub(in super::super) fn projected_type(
        &self,
        module: usize,
        path: PathId,
        params: &BTreeMap<String, Ty>,
        stack: &mut Vec<DefRef>,
    ) -> Result<Option<Ty>, Diagnostic> {
        let arena = &self.modules[module].arena;
        let node = &arena.paths[path.0 as usize];
        let segments = node.segments.as_slice(&arena.segments);
        if segments.len() < 2 || !segments.last().expect("非空路径").colon {
            return Ok(None);
        }
        let name = self.name(module, segments.last().expect("非空路径").name);
        let mut assumptions = Vec::new();
        for (index, item) in arena.items.iter().enumerate() {
            if let ItemKind::Impl { generics, .. } = item.kind
                && item.span.contains(&node.span)
            {
                if let Some(Owner::Implementation(id)) = self.traits.owners[module][index] {
                    assumptions.extend(self.traits.implementations[id].obligations.iter().map(
                        |bound| Obligation {
                            ty: substitute(&bound.ty, params),
                            interface: bound.interface.substitute(params),
                            span: bound.span.clone(),
                        },
                    ));
                } else {
                    assumptions
                        .extend(self.projection_obligations(module, generics, path, params)?);
                }
            }
        }
        for function in &arena.fns {
            if function.span.contains(&node.span) {
                assumptions.extend(self.generic_obligations(module, function.generics, params)?);
            }
        }
        let Some((base, qualified)) = self.association_head(module, path, params, &assumptions)?
        else {
            return Ok(None);
        };
        let mut candidates = Vec::new();
        let mut seen = Vec::new();
        for obligation in &assumptions {
            if obligation.ty == base
                && qualified
                    .as_ref()
                    .is_none_or(|interface| *interface == obligation.interface)
                && self.traits.interfaces[obligation.interface.id]
                    .members
                    .get(name)
                    .is_some_and(|m| matches!(m.kind, MemberKind::Type(_)))
            {
                let projection = Ty::Projection(
                    Box::new(base.clone()),
                    obligation.interface.clone(),
                    name.to_owned(),
                );
                if !candidates.contains(&projection) {
                    candidates.push(projection);
                }
                seen.push(obligation.interface.clone());
            }
        }
        for implementation in &self.traits.implementations {
            let mut bindings = BTreeMap::new();
            if !matches(&implementation.self_ty, &base, &mut bindings) {
                continue;
            }
            let Some(member) = implementation.members.get(name) else {
                continue;
            };
            if !matches!(member.kind, MemberKind::Type(_)) {
                continue;
            }
            if let Some(interface) = &implementation.interface {
                let interface = interface.substitute(&bindings);
                if qualified
                    .as_ref()
                    .is_some_and(|wanted| *wanted != interface)
                {
                    continue;
                }
                if seen.contains(&interface) {
                    continue;
                }
                seen.push(interface.clone());
                let Some((selected, mut matched)) =
                    self.select_impl(&base, &interface, &assumptions)?
                else {
                    continue;
                };
                let member =
                    if let Some(member) = self.traits.implementations[selected].members.get(name) {
                        member
                    } else {
                        let definition = &self.traits.interfaces[interface.id];
                        matched = definition
                            .parameters
                            .iter()
                            .cloned()
                            .zip(interface.arguments.iter().cloned())
                            .collect();
                        &definition.members[name]
                    };
                matched.insert("Self".into(), base.clone());
                let projection = self.resolve_type_member(member, &matched, stack, &node.span)?;
                candidates.push(projection);
            } else if member.definition.is_some() {
                if qualified.is_some() {
                    continue;
                }
                bindings.insert("Self".into(), base.clone());
                candidates.push(self.resolve_type_member(member, &bindings, stack, &node.span)?);
            }
        }
        match candidates.len() {
            0 => Ok(None),
            1 => Ok(candidates.pop()),
            _ => Err(self.error_at(&node.span, "关联类型候选不唯一，需要 trait 约束消歧")),
        }
    }

    fn projection_obligations(
        &self,
        module: usize,
        generics: AstRange<GenericParam>,
        path: PathId,
        params: &BTreeMap<String, Ty>,
    ) -> Result<Vec<Obligation>, Diagnostic> {
        let arena = &self.modules[module].arena;
        let node = &arena.paths[path.0 as usize];
        let segments = node.segments.as_slice(&arena.segments);
        let member = self.name(module, segments.last().expect("非空路径").name);
        let base = if segments.len() == 2 {
            params.get(self.name(module, segments[0].name))
        } else {
            None
        };
        let mut obligations = Vec::new();
        for generic in generics.as_slice(&arena.generic_params) {
            let GenericParamKind::Type { name, bounds, .. } = generic.kind else {
                continue;
            };
            let ty = &params[self.name(module, name)];
            if base.is_some_and(|base| base != ty) {
                continue;
            }
            for bound in bounds.as_slice(&arena.bounds) {
                let BoundKind::Path(bound_path) = bound.kind else {
                    continue;
                };
                let interface = &self.traits.interfaces[self.trait_id(module, bound_path)?];
                // 只形成能提供该投影的约束，避免无关 bound 的实参再次形成当前投影。
                if interface
                    .members
                    .get(member)
                    .is_some_and(|item| matches!(item.kind, MemberKind::Type(_)))
                    && !bound.span.contains(&node.span)
                {
                    obligations.push(Obligation {
                        ty: ty.clone(),
                        interface: self.trait_ref(module, bound_path, params)?,
                        span: bound.span.clone(),
                    });
                }
            }
        }
        self.expand_requirements(&mut obligations);
        Ok(obligations)
    }

    fn resolve_type_member(
        &self,
        member: &Member,
        bindings: &BTreeMap<String, Ty>,
        stack: &mut Vec<DefRef>,
        span: &crate::Span,
    ) -> Result<Ty, Diagnostic> {
        if let MemberKind::Type(Some(ty)) = &member.kind {
            return Ok(substitute(ty, bindings));
        }
        let definition = member
            .definition
            .ok_or_else(|| self.error_at(span, "关联类型缺少实现"))?;
        if stack.contains(&definition) {
            return Err(self.trait_error(definition, "关联类型形成循环"));
        }
        let ItemKind::TypeAlias { ty: Some(ty), .. } =
            self.modules[definition.module].arena.items[definition.item.0 as usize].kind
        else {
            return Err(self.trait_error(definition, "关联类型缺少具体定义"));
        };
        stack.push(definition);
        let result = self.form_inner(definition.module, ty, bindings, stack);
        stack.pop();
        result
    }
    pub(in super::super) fn constant_member(
        &self,
        module: usize,
        path: PathId,
    ) -> Result<Option<Member>, Diagnostic> {
        let arena = &self.modules[module].arena;
        let node = &arena.paths[path.0 as usize];
        let segments = node.segments.as_slice(&arena.segments);
        if segments.len() < 2 || !segments.last().expect("非空路径").colon {
            return Ok(None);
        }
        let name = self.name(module, segments.last().expect("非空路径").name);
        let params = self.parameters_at(module, &node.span);
        let assumptions = self.assumptions_at(module, &node.span)?;
        let Some((base, qualified)) = self.association_head(module, path, &params, &assumptions)?
        else {
            return Ok(None);
        };
        let mut candidates = Vec::new();
        let mut seen = Vec::new();
        for implementation in &self.traits.implementations {
            let mut bindings = BTreeMap::new();
            if !matches(&implementation.self_ty, &base, &mut bindings) {
                continue;
            }
            let selected = if let Some(interface) = &implementation.interface {
                let interface = interface.substitute(&bindings);
                if qualified
                    .as_ref()
                    .is_some_and(|wanted| *wanted != interface)
                {
                    continue;
                }
                if seen.contains(&interface) {
                    continue;
                }
                seen.push(interface.clone());
                let Some((id, matched)) = self.select_impl(&base, &interface, &assumptions)? else {
                    continue;
                };
                bindings = matched;
                &self.traits.implementations[id]
            } else {
                if qualified.is_some() {
                    continue;
                }
                implementation
            };
            if let Some(member) = selected.members.get(name).or_else(|| {
                selected
                    .interface
                    .as_ref()
                    .and_then(|interface| self.traits.interfaces[interface.id].members.get(name))
            }) && let MemberKind::Const { ty, value } = &member.kind
            {
                candidates.push(Member {
                    definition: member.definition,
                    kind: MemberKind::Const {
                        ty: substitute(ty, &bindings),
                        value: value.clone(),
                    },
                });
            }
        }
        for Obligation { ty, interface, .. } in assumptions {
            if ty == base
                && candidates.is_empty()
                && qualified.as_ref().is_none_or(|wanted| *wanted == interface)
                && let Some(member) = self.traits.interfaces[interface.id].members.get(name)
                && let MemberKind::Const { ty, .. } = &member.kind
            {
                // 约束只确定声明；默认值必须等待具体 impl 的覆盖选择。
                candidates.push(Member {
                    definition: member.definition,
                    kind: MemberKind::Const {
                        ty: ty.clone(),
                        value: None,
                    },
                });
            }
        }
        match candidates.len() {
            0 => Ok(None),
            1 => Ok(candidates.pop()),
            _ => Err(self.error_at(&node.span, "关联常量候选不唯一")),
        }
    }
}
