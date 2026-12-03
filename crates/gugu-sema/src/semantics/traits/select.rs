use super::super::super::ast::{ItemKind, Visibility};
use super::super::model::{CallableId, Model, Ty, substitute};
use super::{Implementation, Member, MemberKind, Method, Obligation, TraitRef};
use crate::Diagnostic;
use std::collections::BTreeMap;

/// 选中实现的下标与关联绑定。
type SelectedImpl = Option<(usize, BTreeMap<String, Ty>)>;

pub fn matches(pattern: &Ty, concrete: &Ty, bindings: &mut BTreeMap<String, Ty>) -> bool {
    if let Ty::Param(name) = pattern {
        if let Some(previous) = bindings.get(name) {
            return previous == concrete;
        }
        bindings.insert(name.clone(), concrete.clone());
        return true;
    }
    match (pattern, concrete) {
        (Ty::Ref(a), Ty::Ref(b))
        | (Ty::Ptr(a), Ty::Ptr(b))
        | (Ty::Slice(a), Ty::Slice(b))
        | (Ty::Option(a), Ty::Option(b))
        | (Ty::Chan(a), Ty::Chan(b))
        | (Ty::Join(a), Ty::Join(b))
        | (Ty::MaybeUninit(a), Ty::MaybeUninit(b)) => matches(a, b, bindings),
        (Ty::Array(a, n), Ty::Array(b, m)) => {
            matches(&Ty::Const(n.clone()), &Ty::Const(m.clone()), bindings)
                && matches(a, b, bindings)
        }
        (Ty::Const(super::super::model::ArrayLength::Param(name)), Ty::Const(_)) => {
            if let Some(previous) = bindings.get(name) {
                previous == concrete
            } else {
                bindings.insert(name.clone(), concrete.clone());
                true
            }
        }
        (Ty::Tuple(a), Ty::Tuple(b)) => match_list(a, b, bindings),
        (Ty::Named(i, a), Ty::Named(j, b)) => i == j && match_list(a, b, bindings),
        (Ty::Opaque(i, a), Ty::Opaque(j, b)) => i == j && match_list(a, b, bindings),
        (Ty::Dyn(a), Ty::Dyn(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(a, b)| a.id == b.id && match_list(&a.arguments, &b.arguments, bindings))
        }
        (Ty::Result(a, e), Ty::Result(b, f)) => matches(a, b, bindings) && matches(e, f, bindings),
        (Ty::Function(a, r), Ty::Function(b, s)) => {
            match_list(a, b, bindings) && matches(r, s, bindings)
        }
        (Ty::Callable(a, aa, sa), Ty::Callable(b, ab, sb)) => {
            a == b && match_list(aa, ab, bindings) && matches(sa, sb, bindings)
        }
        (Ty::Projection(a, t, n), Ty::Projection(b, u, m)) => {
            t.id == u.id
                && n == m
                && matches(a, b, bindings)
                && match_list(&t.arguments, &u.arguments, bindings)
        }
        _ => pattern == concrete,
    }
}
pub(super) fn match_list(a: &[Ty], b: &[Ty], bindings: &mut BTreeMap<String, Ty>) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| matches(a, b, bindings))
}
pub(super) fn covers(
    general: &Implementation,
    specific: &Implementation,
) -> Option<BTreeMap<String, Ty>> {
    let mut bindings = BTreeMap::new();
    if !matches(&general.self_ty, &specific.self_ty, &mut bindings) {
        return None;
    }
    match (&general.interface, &specific.interface) {
        (Some(a), Some(b))
            if a.id == b.id && match_list(&a.arguments, &b.arguments, &mut bindings) =>
        {
            Some(bindings)
        }
        (None, None) => Some(bindings),
        _ => None,
    }
}
impl Model<'_> {
    pub(in super::super) fn require_trait(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
    ) -> Result<(), Diagnostic> {
        self.require_trait_inner(ty, interface, assumptions, &mut Vec::new())
    }
    fn require_trait_inner(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
        stack: &mut Vec<(Ty, TraitRef)>,
    ) -> Result<(), Diagnostic> {
        if assumptions
            .iter()
            .any(|a| a.ty == *ty && a.interface == *interface)
        {
            return Ok(());
        }
        if self.declared_trait_bounds(ty)?.contains(interface) {
            return Ok(());
        }
        if stack.iter().any(|(t, i)| t == ty && i == interface) {
            return Err(self.error(0, "trait 约束形成循环证明"));
        }
        stack.push((ty.clone(), interface.clone()));
        let selected = self.select_impl_inner(ty, interface, assumptions, stack, false);
        let name = self.traits.interfaces[interface.id].name.as_str();
        let elements = match (name, ty) {
            ("Clone" | "Eq" | "Hash" | "Print" | "Debug", Ty::Tuple(elements)) => {
                Some(elements.as_slice())
            }
            ("Print" | "Debug", Ty::Array(element, _)) => {
                Some(std::slice::from_ref(element.as_ref()))
            }
            _ => None,
        };
        if matches!(selected, Ok(None))
            && let Some(elements) = elements
        {
            let element_interface = self.aggregate_element_trait(interface);
            let result = elements.iter().try_for_each(|element| {
                self.require_trait_inner(element, &element_interface, assumptions, stack)
            });
            stack.pop();
            return result;
        }
        if selected
            .as_ref()
            .is_ok_and(|selected| selected.is_some() || self.builtin_trait(ty, interface))
        {
            stack.pop();
            return Ok(());
        }
        let rejected = selected
            .err()
            .or_else(|| self.unsatisfied_impl_bound(ty, interface, assumptions, stack));
        stack.pop();
        if let Some(error) = rejected {
            return Err(error);
        }
        Err(self.error(
            0,
            format!(
                "{} 不满足 trait {}",
                self.describe(ty),
                self.traits.interfaces[interface.id].name
            ),
        ))
    }

    fn unsatisfied_impl_bound(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
        stack: &mut Vec<(Ty, TraitRef)>,
    ) -> Option<Diagnostic> {
        for implementation in &self.traits.implementations {
            let Some(candidate) = &implementation.interface else {
                continue;
            };
            if candidate.id != interface.id {
                continue;
            }
            let mut bindings = BTreeMap::new();
            if !matches(&implementation.self_ty, ty, &mut bindings)
                || !match_list(&candidate.arguments, &interface.arguments, &mut bindings)
            {
                continue;
            }
            for bound in &implementation.obligations {
                if let Err(error) = self.require_trait_inner(
                    &substitute(&bound.ty, &bindings),
                    &bound.interface.substitute(&bindings),
                    assumptions,
                    stack,
                ) {
                    return Some(error);
                }
            }
        }
        None
    }
    pub fn select_impl(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
    ) -> Result<SelectedImpl, Diagnostic> {
        self.select_impl_inner(ty, interface, assumptions, &mut Vec::new(), false)
    }
    fn select_impl_inner(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
        stack: &mut Vec<(Ty, TraitRef)>,
        defer_inference: bool,
    ) -> Result<SelectedImpl, Diagnostic> {
        let mut selected: SelectedImpl = None;
        for (id, implementation) in self.traits.implementations.iter().enumerate() {
            let Some(candidate) = &implementation.interface else {
                continue;
            };
            if candidate.id != interface.id {
                continue;
            }
            let mut bindings = BTreeMap::new();
            if !matches(&implementation.self_ty, ty, &mut bindings)
                || !match_list(&candidate.arguments, &interface.arguments, &mut bindings)
            {
                continue;
            }
            if implementation.obligations.iter().any(|bound| {
                let ty = substitute(&bound.ty, &bindings);
                let interface = bound.interface.substitute(&bindings);
                if defer_inference
                    && (ty.contains_inference()
                        || interface.arguments.iter().any(Ty::contains_inference))
                {
                    return false;
                }
                self.require_trait_inner(&ty, &interface, assumptions, stack)
                    .is_err()
            }) {
                continue;
            }
            if let Some((previous, _)) = &selected {
                let old = &self.traits.implementations[*previous];
                if covers(old, implementation).is_some() && covers(implementation, old).is_none() {
                    selected = Some((id, bindings));
                } else if covers(implementation, old).is_none() {
                    return Err(self.trait_error(
                        implementation.definition,
                        "trait 实现选择存在不可比较的重叠",
                    ));
                }
            } else {
                selected = Some((id, bindings));
            }
        }
        if let Some((id, _)) = selected.as_ref() {
            let implementation = &self.traits.implementations[*id];
            if implementation.negative {
                return Err(self.trait_error(
                    implementation.definition,
                    format!(
                        "否定 impl 禁止 {} 实现 {}",
                        self.describe(ty),
                        self.traits.interfaces[interface.id].name
                    ),
                ));
            }
        }
        if self.forbids_float_remainder(ty, interface) {
            return Err(self.error(0, "浮点不能实现 Rem 或 RemAssign"));
        }
        Ok(selected)
    }
    pub(super) fn forbids_float_remainder(&self, ty: &Ty, interface: &TraitRef) -> bool {
        let definition = &self.traits.interfaces[interface.id];
        definition.definition.is_none()
            && matches!(ty, Ty::Float(_))
            && matches!(definition.name.as_str(), "Rem" | "RemAssign")
    }

    pub(super) fn builtin_trait(&self, ty: &Ty, interface: &TraitRef) -> bool {
        let definition = &self.traits.interfaces[interface.id];
        if definition.definition.is_some() {
            return false;
        }
        let name = definition.name.as_str();
        if name == "Any" {
            return !matches!(
                ty,
                Ty::Never | Ty::MaybeUninit(_) | Ty::Var(_) | Ty::Error | Ty::Param(_)
            );
        }
        if let Some(satisfied) = self.builtin_core_trait(ty, interface, name) {
            return satisfied;
        }
        if matches!(name, "Clone" | "Eq" | "Ord" | "StableOrd" | "StableHash") {
            return match ty {
                Ty::Unit | Ty::Bool | Ty::Int { .. } | Ty::Char | Ty::String | Ty::TypeId => true,
                Ty::Float(_) => name == "Clone",
                Ty::Array(t, _) | Ty::Option(t) => self.builtin_trait(t, interface),
                Ty::Tuple(ts) => ts.iter().all(|t| self.builtin_trait(t, interface)),
                Ty::Result(t, e) => {
                    self.builtin_trait(t, interface) && self.builtin_trait(e, interface)
                }
                _ => false,
            };
        }
        if name == "Try" {
            return matches!(ty, Ty::Option(_) | Ty::Result(_, _));
        }
        if !matches!(interface.arguments.as_slice(), [rhs] if rhs == ty) {
            return false;
        }
        match ty {
            Ty::Int { .. } => matches!(
                name,
                "Add"
                    | "Sub"
                    | "Mul"
                    | "Div"
                    | "Rem"
                    | "BitAnd"
                    | "BitOr"
                    | "BitXor"
                    | "Shl"
                    | "Shr"
                    | "AddAssign"
                    | "SubAssign"
                    | "MulAssign"
                    | "DivAssign"
                    | "RemAssign"
                    | "BitAndAssign"
                    | "BitOrAssign"
                    | "BitXorAssign"
                    | "ShlAssign"
                    | "ShrAssign"
            ),
            Ty::Float(_) => matches!(
                name,
                "Add"
                    | "Sub"
                    | "Mul"
                    | "Div"
                    | "AddAssign"
                    | "SubAssign"
                    | "MulAssign"
                    | "DivAssign"
            ),
            Ty::String => matches!(name, "Add" | "AddAssign"),
            _ => false,
        }
    }
    fn builtin_core_trait(&self, ty: &Ty, interface: &TraitRef, name: &str) -> Option<bool> {
        let algebraic = |model: &Self| match ty {
            Ty::Array(element, _) | Ty::Option(element) => {
                Some(model.builtin_trait(element, interface))
            }
            Ty::Tuple(elements) => Some(
                elements
                    .iter()
                    .all(|element| model.builtin_trait(element, interface)),
            ),
            Ty::Result(value, error) => {
                Some(model.builtin_trait(value, interface) && model.builtin_trait(error, interface))
            }
            _ => None,
        };
        match name {
            "Print" | "Debug" => {
                if core_scalar(ty, true) {
                    return Some(true);
                }
                let element_interface = self.aggregate_element_trait(interface);
                Some(match ty {
                    Ty::Array(element, _) => {
                        self.require_trait(element, &element_interface, &[]).is_ok()
                    }
                    Ty::Tuple(elements) => elements.iter().all(|element| {
                        self.require_trait(element, &element_interface, &[]).is_ok()
                    }),
                    _ => false,
                })
            }
            "Hash" => {
                if matches!(ty, Ty::Float(_)) {
                    return Some(false);
                }
                if core_scalar(ty, false) {
                    return Some(true);
                }
                algebraic(self)
            }
            "Default" => Some(match ty {
                Ty::Unit | Ty::Bool | Ty::Int { .. } | Ty::Char | Ty::String | Ty::Option(_) => {
                    true
                }
                Ty::Array(element, _) => self.builtin_trait(element, interface),
                Ty::Tuple(elements) => elements
                    .iter()
                    .all(|element| self.builtin_trait(element, interface)),
                _ => false,
            }),
            "Binary" | "Octal" | "LowerHex" | "UpperHex" => Some(matches!(ty, Ty::Int { .. })),
            "LowerExp" | "UpperExp" => Some(matches!(ty, Ty::Float(_))),
            "Error" => Some(false),
            _ => None,
        }
    }
    fn aggregate_element_trait(&self, interface: &TraitRef) -> TraitRef {
        if self.traits.interfaces[interface.id].name != "Print" {
            return interface.clone();
        }
        TraitRef {
            id: self
                .traits
                .interfaces
                .iter()
                .position(|item| item.definition.is_none() && item.name == "Debug")
                .expect("语言 Debug trait 已注册"),
            arguments: Vec::new(),
        }
    }
    pub fn normalize(&self, ty: &Ty, assumptions: &[Obligation]) -> Result<Ty, Diagnostic> {
        self.normalize_inner(ty, assumptions, &mut Vec::new())
    }
    fn normalize_inner(
        &self,
        ty: &Ty,
        assumptions: &[Obligation],
        stack: &mut Vec<Ty>,
    ) -> Result<Ty, Diagnostic> {
        let recur = |ty: &Ty, stack: &mut Vec<Ty>| self.normalize_inner(ty, assumptions, stack);
        Ok(match ty {
            Ty::Projection(base, interface, name) => {
                for (pattern, value) in &self.traits.projection_equalities {
                    let mut bindings = BTreeMap::new();
                    if matches(pattern, ty, &mut bindings) {
                        return recur(&substitute(value, &bindings), stack);
                    }
                }
                if stack.contains(ty) {
                    return Err(self.error(0, "关联类型形成循环"));
                }
                stack.push(ty.clone());
                let result = if let Some((id, bindings)) =
                    self.select_impl(base, interface, assumptions)?
                {
                    let Some(Member {
                        kind: MemberKind::Type(Some(value)),
                        ..
                    }) = self.traits.implementations[id].members.get(name)
                    else {
                        return Err(self.error(0, "impl 缺少关联类型"));
                    };
                    recur(&substitute(value, &bindings), stack)?
                } else if self.builtin_trait(base, interface) {
                    match (&**base, name.as_str()) {
                        (_, "Output") => (**base).clone(),
                        (Ty::Option(value) | Ty::Result(value, _), "Value") => (**value).clone(),
                        (Ty::Option(_), "Error") => Ty::Unit,
                        (Ty::Result(_, error), "Error") => (**error).clone(),
                        _ => return Err(self.error(0, "语言 trait 没有此关联类型")),
                    }
                } else {
                    ty.clone()
                };
                stack.pop();
                result
            }
            Ty::Ref(t) => Ty::Ref(Box::new(recur(t, stack)?)),
            Ty::Ptr(t) => Ty::Ptr(Box::new(recur(t, stack)?)),
            Ty::Slice(t) => Ty::Slice(Box::new(recur(t, stack)?)),
            Ty::Array(t, n) => Ty::Array(Box::new(recur(t, stack)?), n.clone()),
            Ty::Option(t) => Ty::Option(Box::new(recur(t, stack)?)),
            Ty::Chan(t) => Ty::Chan(Box::new(recur(t, stack)?)),
            Ty::Join(t) => Ty::Join(Box::new(recur(t, stack)?)),
            Ty::MaybeUninit(t) => Ty::MaybeUninit(Box::new(recur(t, stack)?)),
            Ty::Result(t, e) => Ty::Result(Box::new(recur(t, stack)?), Box::new(recur(e, stack)?)),
            Ty::Tuple(ts) => Ty::Tuple(
                ts.iter()
                    .map(|t| recur(t, stack))
                    .collect::<Result<_, _>>()?,
            ),
            Ty::Named(id, ts) => Ty::Named(
                *id,
                ts.iter()
                    .map(|t| recur(t, stack))
                    .collect::<Result<_, _>>()?,
            ),
            Ty::Function(ts, ret) => Ty::Function(
                ts.iter()
                    .map(|t| recur(t, stack))
                    .collect::<Result<_, _>>()?,
                Box::new(recur(ret, stack)?),
            ),
            Ty::Callable(id, arguments, signature) => Ty::Callable(
                *id,
                arguments
                    .iter()
                    .map(|ty| recur(ty, stack))
                    .collect::<Result<_, _>>()?,
                Box::new(recur(signature, stack)?),
            ),
            Ty::Opaque(id, arguments) => Ty::Opaque(
                *id,
                arguments
                    .iter()
                    .map(|ty| recur(ty, stack))
                    .collect::<Result<_, _>>()?,
            ),
            Ty::Dyn(interfaces) => Ty::Dyn(
                interfaces
                    .iter()
                    .map(|interface| {
                        Ok(TraitRef {
                            id: interface.id,
                            arguments: interface
                                .arguments
                                .iter()
                                .map(|ty| recur(ty, stack))
                                .collect::<Result<_, Diagnostic>>()?,
                        })
                    })
                    .collect::<Result<_, Diagnostic>>()?,
            ),
            _ => ty.clone(),
        })
    }
    pub fn method(
        &self,
        module: usize,
        ty: &Ty,
        interface: Option<&TraitRef>,
        name: &str,
        assumptions: &[Obligation],
    ) -> Result<Option<Method>, Diagnostic> {
        if let Some(method) = self.dynamic_method(module, ty, interface, name)? {
            return Ok(Some(method));
        }
        if interface.is_none() {
            let mut inherent = Vec::new();
            for implementation in &self.traits.implementations {
                if implementation.interface.is_some() {
                    continue;
                }
                let mut bindings = BTreeMap::new();
                if matches(&implementation.self_ty, ty, &mut bindings) {
                    let mut obligations = Vec::new();
                    if implementation.obligations.iter().any(|bound| {
                        let ty = substitute(&bound.ty, &bindings);
                        let interface = bound.interface.substitute(&bindings);
                        if ty.contains_inference()
                            || interface.arguments.iter().any(Ty::contains_inference)
                        {
                            obligations.push(Obligation {
                                ty,
                                interface,
                                span: bound.span.clone(),
                            });
                            return false;
                        }
                        self.require_trait(&ty, &interface, assumptions).is_err()
                    }) {
                        continue;
                    }
                    if let Some(member) = implementation.members.get(name) {
                        let mut method =
                            self.resolved_method(module, member, &bindings, assumptions, false)?;
                        method.obligations = obligations;
                        inherent.push(method);
                    }
                }
            }
            if inherent.len() == 1 {
                return Ok(inherent.pop());
            }
            if inherent.len() > 1 {
                return Err(self.error(module, "固有方法候选不唯一"));
            }
        }
        let mut interfaces = Vec::new();
        let declared = self.declared_trait_bounds(ty)?;
        if let Some(interface) = interface {
            interfaces.push(interface.clone());
        } else {
            interfaces.extend(declared.iter().cloned());
            for (id, definition) in
                self.traits
                    .interfaces
                    .iter()
                    .enumerate()
                    .filter(|(_, definition)| {
                        definition.definition.is_none() && definition.members.contains_key(name)
                    })
            {
                let arguments = if definition.parameters.is_empty() {
                    Vec::new()
                } else {
                    vec![ty.clone()]
                };
                let interface = TraitRef { id, arguments };
                if self.builtin_method_trait(ty, &interface, assumptions)
                    || matches!(
                        (definition.name.as_str(), ty),
                        ("Clone" | "Eq", Ty::Tuple(_))
                    )
                {
                    interfaces.push(interface);
                }
            }
            for bound in assumptions.iter().filter(|bound| bound.ty == *ty) {
                interfaces.push(bound.interface.clone());
            }
            for implementation in &self.traits.implementations {
                if let Some(interface) = &implementation.interface {
                    let mut bindings = BTreeMap::new();
                    if matches(&implementation.self_ty, ty, &mut bindings) {
                        interfaces.push(interface.substitute(&bindings));
                    }
                }
            }
        }
        interfaces.sort();
        interfaces.dedup();
        let mut methods = Vec::new();
        let mut rejected = None;
        for interface in interfaces {
            let previous = methods.len();
            let definition = &self.traits.interfaces[interface.id];
            if definition.definition.is_some_and(|def| {
                def.module != module
                    && self.modules[def.module].arena.items[def.item.0 as usize].visibility
                        != Visibility::Pub
            }) {
                continue;
            }
            let Some(member) = definition.members.get(name) else {
                continue;
            };
            let mut bindings: BTreeMap<_, _> = definition
                .parameters
                .iter()
                .cloned()
                .zip(interface.arguments.iter().cloned())
                .collect();
            bindings.insert("Self".into(), ty.clone());
            match self.select_impl_inner(ty, &interface, assumptions, &mut Vec::new(), true) {
                Ok(Some((id, matched))) => {
                    let implementation = &self.traits.implementations[id];
                    let obligations: Vec<_> = implementation
                        .obligations
                        .iter()
                        .map(|bound| Obligation {
                            ty: substitute(&bound.ty, &matched),
                            interface: bound.interface.substitute(&matched),
                            span: bound.span.clone(),
                        })
                        .filter(|bound| {
                            bound.ty.contains_inference()
                                || bound.interface.arguments.iter().any(Ty::contains_inference)
                        })
                        .collect();
                    // 关联类型可借助待验证约束形成签名；调用方必须在推断完成后验证这些约束。
                    let mut available = assumptions.to_vec();
                    available.extend(obligations.iter().cloned());
                    let (member, bindings) = implementation
                        .members
                        .get(name)
                        .map_or((member, &bindings), |member| (member, &matched));
                    let mut method =
                        self.resolved_method(module, member, bindings, &available, true)?;
                    method.implementation = Some(implementation.definition);
                    method.obligations = obligations;
                    methods.push(method);
                }
                Ok(None)
                    if assumptions
                        .iter()
                        .any(|b| b.ty == *ty && b.interface == interface)
                        || declared.contains(&interface)
                        || self.builtin_method_trait(ty, &interface, assumptions) =>
                {
                    let mut method =
                        self.resolved_method(module, member, &bindings, assumptions, true)?;
                    if ty.contains_inference() {
                        method.obligations.push(Obligation {
                            ty: ty.clone(),
                            interface: interface.clone(),
                            span: self.modules[module].file.eof_span.clone(),
                        });
                    }
                    methods.push(method);
                }
                Err(error) => rejected = Some(error),
                Ok(None) => {
                    let error = if definition.definition.is_none()
                        && matches!(
                            (definition.name.as_str(), ty),
                            ("Clone" | "Eq" | "Hash", Ty::Tuple(_))
                                | ("Print" | "Debug", Ty::Tuple(_) | Ty::Array(..))
                        ) {
                        self.require_trait(ty, &interface, assumptions).err()
                    } else {
                        self.unsatisfied_impl_bound(ty, &interface, assumptions, &mut Vec::new())
                    };
                    if let Some(error) = error {
                        rejected = Some(error);
                    }
                }
            }
            if methods.len() != previous {
                let method = methods.last_mut().expect("刚刚插入方法");
                method.interface = Some(interface.clone());
                method.member = Some(
                    definition
                        .members
                        .keys()
                        .position(|key| key == name)
                        .expect("已有成员") as u32,
                );
            }
        }
        match methods.len() {
            1 => Ok(methods.pop()),
            0 => rejected.map_or(Ok(None), Err),
            _ => Err(self.error(module, "trait 方法候选不唯一，需要 UFCS 消歧")),
        }
    }
    fn builtin_method_trait(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
    ) -> bool {
        self.builtin_trait(ty, interface)
            || (matches!(
                (self.traits.interfaces[interface.id].name.as_str(), ty),
                ("Clone" | "Eq" | "Hash", Ty::Tuple(_))
                    | ("Print" | "Debug", Ty::Tuple(_) | Ty::Array(..))
            ) && (ty.contains_inference()
                || self.require_trait(ty, interface, assumptions).is_ok()))
    }

    pub(in super::super) fn resolved_method(
        &self,
        module: usize,
        member: &Member,
        bindings: &BTreeMap<String, Ty>,
        assumptions: &[Obligation],
        trait_member: bool,
    ) -> Result<Method, Diagnostic> {
        let MemberKind::Method {
            signature,
            receiver,
            ..
        } = &member.kind
        else {
            return Err(self.error(module, "关联项不是函数"));
        };
        let callable = member.definition.and_then(|def| {
            if let ItemKind::Function(id) =
                self.modules[def.module].arena.items[def.item.0 as usize].kind
            {
                Some(CallableId {
                    module: def.module,
                    function: id.0,
                })
            } else {
                None
            }
        });
        if !trait_member
            && member.definition.is_some_and(|def| {
                def.module != module
                    && self.modules[def.module].arena.items[def.item.0 as usize].visibility
                        != Visibility::Pub
            })
        {
            return Err(self.error(module, "不能访问私有固有方法"));
        }
        let implementation = member.definition.and_then(|def| {
            match self.traits.owners[def.module][def.item.0 as usize] {
                Some(super::Owner::Implementation(id)) => {
                    Some(self.traits.implementations[id].definition)
                }
                _ => None,
            }
        });
        let arguments = callable
            .map(|id| {
                self.callable_context(id)
                    .into_values()
                    .map(|ty| substitute(&ty, bindings))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Method {
            callable,
            arguments,
            signature: self.normalize(&substitute(signature, bindings), assumptions)?,
            receiver: *receiver,
            implementation,
            interface: None,
            member: None,
            dynamic: false,
            unsafety: self.member_is_unsafe(member),
            obligations: Vec::new(),
        })
    }
}

fn core_scalar(ty: &Ty, float: bool) -> bool {
    matches!(
        ty,
        Ty::Unit | Ty::Bool | Ty::Int { .. } | Ty::Char | Ty::String | Ty::TypeId
    ) || (float && matches!(ty, Ty::Float(_)))
}
