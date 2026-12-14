use super::super::output::{CheckKind, RuntimeCheck};
use super::*;

impl Checker<'_, '_> {
    pub(super) fn record_check(&mut self, expression: ExprId, kind: CheckKind) {
        self.runtime_checks.push(RuntimeCheck { expression, kind });
    }

    /// 显式调用内建整数 trait 方法和使用运算符语法必须检查同一份右操作数。
    pub(super) fn check_integer_method(
        &mut self,
        callee: ExprId,
        target: &Ty,
        name: &str,
        args: &[ExprId],
    ) {
        let Some(&rhs) = args.last() else { return };
        if !matches!(target, Ty::Int { .. }) {
            return;
        }
        let op = match name {
            "div" | "div_assign" => BinOp::Div,
            "rem" | "rem_assign" => BinOp::Rem,
            "shl" | "shl_assign" => BinOp::Shl,
            "shr" | "shr_assign" => BinOp::Shr,
            _ => return,
        };
        self.check_integer_op(callee, op, target, rhs);
    }

    fn check_integer_op(&mut self, id: ExprId, op: BinOp, ty: &Ty, rhs: ExprId) {
        let kind = match op {
            BinOp::Div | BinOp::Rem => CheckKind::IntegerDivision {
                ty: ty.clone(),
                divisor: rhs,
            },
            BinOp::Shl | BinOp::Shr => CheckKind::Shift {
                ty: ty.clone(),
                amount: rhs,
            },
            _ => return,
        };
        self.record_check(id, kind);
    }

    pub(super) fn binary(
        &mut self,
        id: ExprId,
        op: BinOp,
        lhs: ExprId,
        rhs: ExprId,
        expected: Option<&Ty>,
    ) -> Ty {
        let first_var = self.vars.len();
        let comparison = matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        );
        let hint = if matches!(op, BinOp::And | BinOp::Or) {
            Some(Ty::Bool)
        } else {
            expected
                .filter(|ty| !matches!(self.resolve(ty), Ty::Dyn(_)))
                .filter(|_| !comparison)
                .cloned()
        };
        let left = self.expression(
            lhs,
            if matches!(
                self.arena().exprs[lhs.0 as usize].kind,
                ExprKind::Literal(_) | ExprKind::Unary { op: UnOp::Neg, .. }
            ) {
                hint.as_ref()
            } else {
                None
            },
        );
        let before = self.state.clone();
        let right = self.expression(
            rhs,
            if matches!(op, BinOp::Shl | BinOp::Shr)
                || left == Ty::Never
                || !(self.is_number(&left)
                    || self.builtin_comparable(&left)
                    || matches!(self.resolve(&left), Ty::Var(_)))
            {
                None
            } else {
                Some(&left)
            },
        );
        if matches!(op, BinOp::And | BinOp::Or) {
            let after = self.state.clone();
            self.merge(&before, &[before.clone(), after]);
        }
        let span = &self.arena().exprs[id.0 as usize].span;
        if matches!(op, BinOp::And | BinOp::Or) {
            self.unify(&left, &Ty::Bool, span);
            self.unify(&right, &Ty::Bool, span);
            return if left == Ty::Never {
                Ty::Never
            } else {
                Ty::Bool
            };
        }
        if (left == Ty::Error || right == Ty::Error)
            && left != Ty::Never
            && right != Ty::Never
            && self.has_errors()
        {
            if comparison {
                let peer = if left == Ty::Error { &right } else { &left };
                self.failed_comparison_inputs(peer, first_var);
            }
            // 右侧未知时，已知左侧仍能单独判定 Eq / Ord 或内置移位的整数要求。
            let invalid_shift = matches!(op, BinOp::Shl | BinOp::Shr)
                && self.builtin_comparable(&left)
                && !self.is_integer(&left);
            if left == Ty::Error || !comparison && !invalid_shift {
                return Ty::Error;
            }
        }
        self.operation_type(id, op, &left, (rhs, &right), span)
    }

    pub(super) fn operation_type(
        &mut self,
        id: ExprId,
        op: BinOp,
        left: &Ty,
        right: (ExprId, &Ty),
        span: &Span,
    ) -> Ty {
        let (rhs, right) = right;
        if *left == Ty::Never || *right == Ty::Never {
            return Ty::Never;
        }
        if !self.is_number(left)
            && !self.builtin_comparable(left)
            && !matches!(op, BinOp::And | BinOp::Or)
        {
            return self.trait_operator(id, op, left, right, span);
        }
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            if self.is_integer(left) && self.is_integer(right) {
                self.check_integer_op(id, op, right, rhs);
                return left.clone();
            }
            self.error(
                DiagnosticCode::InvalidExpression,
                "移位要求两个整数操作数",
                span.clone(),
            );
            Ty::Error
        } else {
            let ty = self.binary_type(op, left, right, span);
            if matches!(op, BinOp::Div | BinOp::Rem) && self.is_integer(&ty) {
                self.check_integer_op(id, op, &ty, rhs);
            }
            ty
        }
    }
    pub(super) fn dispatch_index(&mut self, id: ExprId, ty: &Ty, write: bool, span: &Span) -> Ty {
        if matches!(ty.strip_refs(), Ty::Error) && self.has_errors() {
            return Ty::Error;
        }
        let name = if write { "index_set" } else { "index" };
        if let Some(module) = self.model.vec_module(ty) {
            let name = match (write, self.unsafe_depth == 0) {
                (false, true) => "index",
                (true, true) => "index_set",
                (false, false) => "index_unchecked",
                (true, false) => "index_set_unchecked",
            };
            // Vec 的身份已经由内建模块核验；私有固有方法只供语言下标选择。
            match self.model.method(module, ty.strip_refs(), None, name, &[]) {
                Ok(Some(method)) => {
                    self.record_operation_dispatch(id, ty.strip_refs(), &method);
                    let (parameters, result) = method.signature.signature().expect("Vec 下标签名");
                    return if write {
                        parameters[2].clone()
                    } else {
                        result.clone()
                    };
                }
                Ok(None) => self.error(
                    DiagnosticCode::InvalidType,
                    "标准库 Vec 缺少下标实现",
                    span.clone(),
                ),
                Err(error) => self.error(error.code(), error.message(), span.clone()),
            }
            return Ty::Error;
        }
        let Some(method) =
            self.language_method(id, ty.strip_refs(), "Index", Vec::new(), name, span)
        else {
            return Ty::Error;
        };
        let (parameters, ret) = method.signature.signature().expect("Index 方法签名");
        if write {
            parameters[2].clone()
        } else {
            ret.clone()
        }
    }

    pub(super) fn compound_trait(
        &mut self,
        id: ExprId,
        op: AssignOp,
        left: &Ty,
        right: &Ty,
        span: &Span,
    ) {
        let left = self.resolve(left);
        // 目标本身不是合法的槽时，右侧已经单独检查，不能再要求错误占位实现赋值 trait。
        if left == Ty::Error {
            return;
        }
        let (interface, method) = match op {
            AssignOp::Add => ("AddAssign", "add_assign"),
            AssignOp::Sub => ("SubAssign", "sub_assign"),
            AssignOp::Mul => ("MulAssign", "mul_assign"),
            AssignOp::Div => ("DivAssign", "div_assign"),
            AssignOp::Rem => ("RemAssign", "rem_assign"),
            AssignOp::BitAnd => ("BitAndAssign", "bitand_assign"),
            AssignOp::BitOr => ("BitOrAssign", "bitor_assign"),
            AssignOp::BitXor => ("BitXorAssign", "bitxor_assign"),
            AssignOp::Shl => ("ShlAssign", "shl_assign"),
            AssignOp::Shr => ("ShrAssign", "shr_assign"),
            AssignOp::Assign => unreachable!("直接赋值不走操作符 trait"),
        };
        let right = self.pattern_type(right);
        if let Some(method) =
            self.language_method(id, &left, interface, vec![right.clone()], method, span)
        {
            let (params, ret) = method.signature.signature().expect("复合赋值签名");
            self.unify(&right, &params[1], span);
            self.unify(ret, &Ty::Unit, span);
        }
    }

    /// 为 Vec 元素的内联子槽记录额外写回；读取和取引用仍然只选择读取派发。
    pub(super) fn assignment_place(&mut self, id: ExprId, read: bool, span: &Span) -> Ty {
        let first_type = self.expressions.len();
        let first_dispatch = self.dispatches.len();
        let ty = self.place(id, read);
        if self.dispatches[first_dispatch..]
            .iter()
            .any(|dispatch| self.model.vec_module(&dispatch.self_ty).is_some())
        {
            self.projected_vec_writeback(id, first_type, span);
        }
        ty
    }

    fn projected_vec_writeback(&mut self, mut id: ExprId, first: usize, span: &Span) {
        let mut projected = false;
        let mut types = self.expressions[first..].iter().rev();
        loop {
            let (base, indexed) = match self.arena().exprs[id.0 as usize].kind {
                ExprKind::Paren(inner) => {
                    id = inner;
                    continue;
                }
                ExprKind::Field { base, .. } | ExprKind::TupleField { base, .. } => (base, false),
                ExprKind::Index { base, .. } => (base, true),
                _ => return,
            };
            let Some((_, ty)) = types.find(|(expr, _)| *expr == base) else {
                return;
            };
            let ty = self.resolve(ty);
            if indexed && self.model.vec_module(&ty).is_some() {
                if projected {
                    self.dispatch_index(id, &ty, true, span);
                }
                return;
            }
            // 经过引用、切片或另一集合后，修改的是它指向的槽，不是外层 Vec 的元素值。
            if matches!(ty, Ty::Ref(_) | Ty::Ptr(_) | Ty::Slice(_))
                || indexed && !matches!(ty, Ty::Array(..))
            {
                return;
            }
            projected = true;
            id = base;
        }
    }

    pub(super) fn index_writeback(&mut self, id: ExprId, span: &Span) {
        let target = self
            .dispatches
            .iter()
            .find(|dispatch| {
                dispatch.expression == id
                    && (self.model.vec_module(&dispatch.self_ty).is_some()
                        || dispatch.interface.as_ref().is_some_and(|interface| {
                            self.model.traits.interfaces[interface.id].name == "Index"
                        }))
            })
            .map(|dispatch| dispatch.self_ty.clone());
        if let Some(target) = target {
            self.dispatch_index(id, &target, true, span);
        }
    }

    pub(super) fn language_method(
        &mut self,
        id: ExprId,
        ty: &Ty,
        name: &str,
        arguments: Vec<Ty>,
        method: &str,
        span: &Span,
    ) -> Option<super::super::traits::Method> {
        let interface = super::super::traits::TraitRef {
            id: self
                .model
                .traits
                .interfaces
                .iter()
                .position(|t| t.definition.is_none() && t.name == name)
                .expect("语言 trait 已注册"),
            arguments,
        };
        let selected = self.assumptions(span).and_then(|assumptions| {
            self.model
                .method(self.module, ty, Some(&interface), method, &assumptions)
                .map(|method| (method, assumptions))
        });
        let (selected, assumptions) = match selected {
            Ok((Some(method), assumptions)) => (method, assumptions),
            Ok((None, _)) => {
                self.error(
                    DiagnosticCode::InvalidType,
                    format!("没有适用的 {name} 实现"),
                    span.clone(),
                );
                return None;
            }
            Err(error) => {
                self.error(error.code(), error.message(), span.clone());
                return None;
            }
        };
        self.trait_constraints
            .extend(selected.obligations.iter().cloned().map(|mut obligation| {
                obligation.span = span.clone();
                (obligation, assumptions.clone())
            }));
        self.record_operation_dispatch(id, ty, &selected);
        Some(selected)
    }

    fn record_operation_dispatch(
        &mut self,
        id: ExprId,
        ty: &Ty,
        selected: &super::super::traits::Method,
    ) {
        if let Some(callable) = selected.callable
            && let Some(def) = self.model.function_definition(callable)
            && !self.dependencies.contains(&def)
        {
            self.dependencies.push(def);
        }
        self.dispatches.push(super::super::output::Dispatch {
            expression: id,
            callable: selected.callable,
            implementation: selected.implementation,
            interface: selected.interface.clone(),
            member: selected.member,
            self_ty: ty.clone(),
            signature: selected.signature.clone(),
            dereferences: 0,
            borrow: selected.receiver
                && selected
                    .signature
                    .signature()
                    .is_some_and(|(params, _)| matches!(params.first(), Some(Ty::Ref(_)))),
            implicit_receiver: selected.receiver,
            dynamic: selected.dynamic,
        });
    }
    pub(super) fn try_parts(&mut self, ty: &Ty, span: &Span) -> (Ty, Ty) {
        let ty = self.resolve(ty);
        match &ty {
            Ty::Option(value) => return ((**value).clone(), Ty::Unit),
            Ty::Result(value, error) => return ((**value).clone(), (**error).clone()),
            Ty::Error => return (Ty::Error, Ty::Error),
            _ => {}
        }
        let interface = super::super::traits::TraitRef {
            id: self
                .model
                .traits
                .interfaces
                .iter()
                .position(|interface| interface.definition.is_none() && interface.name == "Try")
                .expect("Try 已登记"),
            arguments: Vec::new(),
        };
        let result = self.assumptions(span).and_then(|assumptions| {
            self.model.require_trait(&ty, &interface, &assumptions)?;
            let value = self.model.normalize(
                &Ty::Projection(Box::new(ty.clone()), interface.clone(), "Value".into()),
                &assumptions,
            )?;
            let error = self.model.normalize(
                &Ty::Projection(Box::new(ty.clone()), interface, "Error".into()),
                &assumptions,
            )?;
            Ok((value, error))
        });
        match result {
            Ok(parts) => parts,
            Err(error) => {
                self.error(error.code(), error.message(), span.clone());
                (Ty::Error, Ty::Error)
            }
        }
    }

    pub(super) fn user_iterator(&mut self, expression: ExprId, ty: &Ty) -> Ty {
        let span = &self.arena().exprs[expression.0 as usize].span;
        let Some(into_iter) =
            self.language_method(expression, ty, "IntoIter", Vec::new(), "into_iter", span)
        else {
            return Ty::Error;
        };
        let (_, iterator) = into_iter.signature.signature().expect("IntoIter 签名");
        let Some(next) =
            self.language_method(expression, iterator, "Iter", Vec::new(), "next", span)
        else {
            return Ty::Error;
        };
        let (_, result) = next.signature.signature().expect("Iter 签名");
        let Ty::Option(element) = result else {
            unreachable!("Iter 契约已验证")
        };
        (**element).clone()
    }
}
