use super::super::super::ast::{ItemKind, Visibility};
use super::super::model::{CallableId, Model, Ty, substitute};
use super::{Implementation, Member, MemberKind, Method, Obligation, TraitRef};
use crate::Diagnostic;
use std::collections::BTreeMap;

/// 选中实现的下标与关联绑定。
type SelectedImpl = Option<(usize, BTreeMap<String, Ty>)>;

#[derive(Default)]
struct ProofStack {
    obligations: Vec<(Ty, TraitRef)>,
    projections: Vec<Ty>,
    recovering: bool,
}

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
        self.require_trait_inner(ty, interface, assumptions, &mut ProofStack::default())
    }
    // 只供已经有源错误的声明收集后续诊断，不返回可用于选择实现或生成代码的证明。
    pub(in super::super) fn additional_trait_diagnostic(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
    ) -> Option<Diagnostic> {
        let mut stack = ProofStack {
            recovering: true,
            ..ProofStack::default()
        };
        self.require_trait_inner(ty, interface, assumptions, &mut stack)
            .err()
    }
    fn require_trait_inner(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
        stack: &mut ProofStack,
    ) -> Result<(), Diagnostic> {
        // 跳过错误占位和最终未定的叶子，继续检查同一聚合的其它元素。
        if stack.recovering && matches!(ty, Ty::Error | Ty::Var(_)) {
            return Ok(());
        }
        if assumptions
            .iter()
            .any(|a| a.ty == *ty && a.interface == *interface)
        {
            return Ok(());
        }
        if stack
            .obligations
            .iter()
            .any(|(t, i)| t == ty && i == interface)
        {
            return Err(self.error(0, "trait 约束形成循环证明"));
        }
        // 投影归一化也会选择 impl；先登记当前义务，并在两条路径之间共享证明栈。
        stack.obligations.push((ty.clone(), interface.clone()));
        let result = self.prove_trait(ty, interface, assumptions, stack);
        stack.obligations.pop();
        result
    }

    fn prove_trait(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
        stack: &mut ProofStack,
    ) -> Result<(), Diagnostic> {
        let normalized = self.normalize_trait(interface, assumptions, stack)?;
        let interface = &normalized;
        if assumptions
            .iter()
            .any(|bound| bound.ty == *ty && bound.interface == *interface)
        {
            return Ok(());
        }
        if self.declared_trait_bounds(ty)?.contains(interface) {
            return Ok(());
        }
        let selected = self.select_impl_inner(ty, interface, assumptions, stack, false);
        // 诊断时跳过叶子并不证明其满足约束。不能因此选中条件否定 impl，
        // 或把原本不冲突的两个候选报成重叠；只保留严格选择也会给出的错误。
        if stack.recovering && selected.is_err() {
            // 复核时沿用当前证明栈，不丢失外层的循环检查。
            stack.recovering = false;
            let strict = self.select_impl_inner(ty, interface, assumptions, stack, false);
            stack.recovering = true;
            return strict.map(|_| ());
        }
        let name = self.traits.interfaces[interface.id].name.as_str();
        let elements = match (name, ty) {
            (
                "Clone" | "Eq" | "Default" | "Ord" | "Hash" | "StableHash" | "StableOrd" | "Print"
                | "Debug",
                Ty::Tuple(elements),
            ) => Some(elements.as_slice()),
            ("StableHash" | "StableOrd" | "Print" | "Debug", Ty::Array(element, _))
            | ("StableHash" | "StableOrd", Ty::Option(element)) => {
                Some(std::slice::from_ref(element.as_ref()))
            }
            _ => None,
        };
        if matches!(selected, Ok(None))
            && matches!(name, "StableHash" | "StableOrd")
            && let Ty::Result(value, error) = ty
        {
            self.require_trait_inner(value, interface, assumptions, stack)?;
            return self.require_trait_inner(error, interface, assumptions, stack);
        }
        if matches!(selected, Ok(None))
            && let Some(elements) = elements
        {
            let element_interface = self.aggregate_element_trait(interface);
            return elements.iter().try_for_each(|element| {
                self.require_trait_inner(element, &element_interface, assumptions, stack)
            });
        }
        if selected
            .as_ref()
            .is_ok_and(|selected| selected.is_some() || self.builtin_trait(ty, interface))
        {
            return Ok(());
        }
        let rejected = selected
            .err()
            .or_else(|| self.unsatisfied_impl_bound(ty, interface, assumptions, stack));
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
        stack: &mut ProofStack,
    ) -> Option<Diagnostic> {
        let interface = match self.normalize_trait(interface, assumptions, stack) {
            Ok(interface) => interface,
            Err(error) => return Some(error),
        };
        for implementation in &self.traits.implementations {
            let Some(candidate) = &implementation.interface else {
                continue;
            };
            if candidate.id != interface.id {
                continue;
            }
            let mut bindings = BTreeMap::new();
            if !matches(&implementation.self_ty, ty, &mut bindings) {
                continue;
            }
            match self.match_trait_arguments(
                &candidate.arguments,
                &interface.arguments,
                &mut bindings,
                assumptions,
                stack,
            ) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => return Some(error),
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
        self.select_impl_inner(
            ty,
            interface,
            assumptions,
            &mut ProofStack::default(),
            false,
        )
    }
    fn select_impl_inner(
        &self,
        ty: &Ty,
        interface: &TraitRef,
        assumptions: &[Obligation],
        stack: &mut ProofStack,
        defer_inference: bool,
    ) -> Result<SelectedImpl, Diagnostic> {
        let normalized = self.normalize_trait(interface, assumptions, stack)?;
        let interface = &normalized;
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
                // 投影依赖的义务失败只排除此候选，与下面的 bound 筛选保持一致。
                || !self
                    .match_trait_arguments(
                        &candidate.arguments,
                        &interface.arguments,
                        &mut bindings,
                        assumptions,
                        stack,
                    )
                    .unwrap_or(false)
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
                    return !self.bound_may_match(&ty, &interface, assumptions);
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

    fn match_trait_arguments(
        &self,
        pattern: &[Ty],
        concrete: &[Ty],
        bindings: &mut BTreeMap<String, Ty>,
        assumptions: &[Obligation],
        stack: &mut ProofStack,
    ) -> Result<bool, Diagnostic> {
        let arguments = pattern
            .iter()
            .map(|ty| self.normalize_inner(&substitute(ty, bindings), assumptions, stack))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(match_list(&arguments, concrete, bindings))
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
        self.normalize_inner(ty, assumptions, &mut ProofStack::default())
    }

    fn normalize_trait(
        &self,
        interface: &TraitRef,
        assumptions: &[Obligation],
        stack: &mut ProofStack,
    ) -> Result<TraitRef, Diagnostic> {
        Ok(TraitRef {
            id: interface.id,
            arguments: interface
                .arguments
                .iter()
                .map(|argument| self.normalize_inner(argument, assumptions, stack))
                .collect::<Result<_, _>>()?,
        })
    }
    fn normalize_inner(
        &self,
        ty: &Ty,
        assumptions: &[Obligation],
        stack: &mut ProofStack,
    ) -> Result<Ty, Diagnostic> {
        let recur = |ty: &Ty, stack: &mut ProofStack| self.normalize_inner(ty, assumptions, stack);
        Ok(match ty {
            Ty::Const(value @ super::super::model::ArrayLength::Arithmetic(..)) => {
                match value.evaluate().map_err(|message| self.error(0, message))? {
                    Some(value) => Ty::Const(super::super::model::ArrayLength::Known(
                        u64::try_from(value)
                            .map_err(|_| self.error(0, "comptime 泛型实参必须是非负整数"))?,
                    )),
                    None => ty.clone(),
                }
            }
            Ty::Projection(..) => {
                if stack.projections.contains(ty) {
                    return Err(self.error(0, "关联类型形成循环"));
                }
                stack.projections.push(ty.clone());
                let result = self.normalize_projection(ty, assumptions, stack);
                stack.projections.pop();
                return result;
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
            Ty::Named(id, ts) => {
                let normalized = Ty::Named(
                    *id,
                    ts.iter()
                        .map(|t| recur(t, stack))
                        .collect::<Result<_, _>>()?,
                );
                if let Some(value) = self.atomic_value(&normalized)
                    && !matches!(
                        value,
                        Ty::Bool
                            | Ty::Int { .. }
                            | Ty::Var(_)
                            | Ty::Param(_)
                            | Ty::Projection(..)
                            | Ty::Opaque(..)
                            | Ty::Error
                    )
                {
                    return Err(self.error(
                        self.nominal[*id].definition.module,
                        "原子值只能是 bool 或整数，不能含 GC 引用",
                    ));
                }
                normalized
            }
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

    fn normalize_projection(
        &self,
        ty: &Ty,
        assumptions: &[Obligation],
        stack: &mut ProofStack,
    ) -> Result<Ty, Diagnostic> {
        let Ty::Projection(base, interface, name) = ty else {
            unreachable!()
        };
        for (pattern, value) in &self.traits.projection_equalities {
            let mut bindings = BTreeMap::new();
            if matches(pattern, ty, &mut bindings) {
                return self.normalize_inner(&substitute(value, &bindings), assumptions, stack);
            }
        }
        if let Some((id, bindings)) =
            self.select_impl_inner(base, interface, assumptions, stack, false)?
        {
            let Some(Member {
                kind: MemberKind::Type(Some(value)),
                ..
            }) = self.traits.implementations[id].members.get(name)
            else {
                return Err(self.error(0, "impl 缺少关联类型"));
            };
            return self.normalize_inner(&substitute(value, &bindings), assumptions, stack);
        }
        if self.builtin_trait(base, interface) {
            return Ok(match (&**base, name.as_str()) {
                (_, "Output") => (**base).clone(),
                (Ty::Option(value) | Ty::Result(value, _), "Value") => (**value).clone(),
                (Ty::Option(_), "Error") => Ty::Unit,
                (Ty::Result(_, error), "Error") => (**error).clone(),
                _ => return Err(self.error(0, "语言 trait 没有此关联类型")),
            });
        }
        Ok(ty.clone())
    }
    pub fn method(
        &self,
        module: usize,
        ty: &Ty,
        interface: Option<&TraitRef>,
        name: &str,
        assumptions: &[Obligation],
    ) -> Result<Option<Method>, Diagnostic> {
        let mut missing_bound = None;
        let selected =
            self.probe_method(module, ty, interface, name, assumptions, &mut missing_bound)?;
        match (selected, missing_bound) {
            (None, Some(error)) => Err(error),
            (method, _) => Ok(method),
        }
    }

    /// 只查询当前接收者层。缺少约束时允许调用方继续解引用，歧义等错误仍需立即报告。
    pub(in super::super) fn probe_method(
        &self,
        module: usize,
        ty: &Ty,
        interface: Option<&TraitRef>,
        name: &str,
        assumptions: &[Obligation],
        missing_bound: &mut Option<Diagnostic>,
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
                            if !self.bound_may_match(&ty, &interface, assumptions) {
                                return true;
                            }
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
                        ("Clone" | "Eq" | "Default", Ty::Tuple(_))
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
            match self.select_impl_inner(
                ty,
                &interface,
                assumptions,
                &mut ProofStack::default(),
                true,
            ) {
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
                            ("Clone" | "Eq" | "Default" | "Ord" | "Hash", Ty::Tuple(_))
                                | ("Print" | "Debug", Ty::Tuple(_) | Ty::Array(..))
                        ) {
                        self.require_trait(ty, &interface, assumptions).err()
                    } else {
                        self.unsatisfied_impl_bound(
                            ty,
                            &interface,
                            assumptions,
                            &mut ProofStack::default(),
                        )
                    };
                    if let Some(error) = error {
                        missing_bound.get_or_insert(error);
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
                ("Clone" | "Eq" | "Default" | "Ord" | "Hash", Ty::Tuple(_))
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
