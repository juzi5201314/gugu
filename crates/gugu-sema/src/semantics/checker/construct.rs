use std::collections::btree_map::Entry;

use super::*;

fn duplicate_initializer_message(name: &str, previous: &Span, current: &Span) -> String {
    let line = previous.line();
    let column = previous.column();
    if previous.path() == current.path() {
        format!("重复初始化字段 `{name}`；首次初始化在 {line}:{column}")
    } else {
        format!(
            "重复初始化字段 `{name}`；首次初始化在 {}:{line}:{column}",
            previous.path().display()
        )
    }
}

fn missing_record_fields(
    ctor: &super::super::model::Constructor,
    seen: &BTreeMap<&str, &Span>,
    local: bool,
) -> String {
    // 按声明顺序提示，避免大记录挤满整行，也不枚举其它模块的私有字段。
    let mut names = Vec::new();
    let mut visible = 0;
    let mut hidden = false;
    for field in &ctor.fields {
        if seen.contains_key(field.name.as_str()) {
            continue;
        }
        if !local && !field.public {
            hidden = true;
        } else {
            visible += 1;
            if names.len() < 3 {
                names.push(format!("`{}`", field.name));
            }
        }
    }
    let mut parts = Vec::new();
    if !names.is_empty() {
        let suffix = if visible > names.len() {
            format!(" 等 {visible} 项")
        } else {
            String::new()
        };
        parts.push(format!("缺少字段 {}{suffix}", names.join("、")));
    }
    if hidden {
        parts.push(String::from("当前模块不能直接构造含私有字段的值"));
    }
    parts.join("；")
}

impl Checker<'_, '_> {
    fn nominal_path(&self, parts: &[&str]) -> Option<usize> {
        let def = self.model.resolve(self.module, parts).ok()?;
        self.model.nominal_index(def)
    }

    // 元组结构体与记录结构体的显式实参都属于类型路径，复用类型位置的种类和数量检查。
    fn written_product(&mut self, path: PathId) -> Ty {
        let span = &self.arena().paths[path.0 as usize].span;
        let scope = self.model.parameters_at(self.module, span);
        match self.model.form_kind(
            self.module,
            TyKind::Path(path),
            span,
            &scope,
            &mut Vec::new(),
        ) {
            Ok(ty) => ty,
            Err(error) => {
                self.errors.push(error);
                Ty::Error
            }
        }
    }

    pub(super) fn newtype_target(
        &mut self,
        path: PathId,
        parts: &[&str],
        call_args: AstRange<GenericArg>,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        let node = &self.arena().paths[path.0 as usize];
        let last = node.segments.as_slice(&self.arena().segments).last()?;
        if last.colon {
            return None;
        }
        if parts == ["Self"]
            && self
                .model
                .parameters_at(self.module, &node.span)
                .contains_key("Self")
        {
            if call_args.len != 0 || last.args.len != 0 {
                self.error(
                    DiagnosticCode::InvalidType,
                    "类型参数不能再接收泛型实参",
                    node.span.clone(),
                );
                return Some(Ty::Error);
            }
            return None;
        }
        let index = self.nominal_path(parts)?;
        let model = self.model;
        let owner = &model.nominal[index];
        if owner.is_enum || owner.variants.first()?.record {
            return None;
        }
        if call_args.len != 0 {
            self.error(
                DiagnosticCode::InvalidExpression,
                "构造器的泛型实参必须贴在类型名上",
                node.span.clone(),
            );
            return Some(Ty::Error);
        }
        if last.args.len != 0 {
            return Some(self.written_product(path));
        }
        if owner.params.is_empty() {
            return None;
        }
        if let Some(ty) = expected.map(|ty| self.resolve(ty))
            && matches!(ty.strip_refs(), Ty::Named(id, _) if *id == index)
        {
            return Some(ty);
        }
        Some(model.inferred_nominal(index, || self.fresh()))
    }

    // 形参可能还是待推断的 T，也可能已从更早的实参得到了具体类型。
    // 前者不能遮住源码中的构造器，后者则要继续约束字段里的字面量。
    fn record_target(&mut self, parts: &[&str], expected: Option<&Ty>) -> Option<Ty> {
        if let Some(ty) = expected.map(|ty| self.resolve(ty))
            && !matches!(ty, Ty::Var(_) | Ty::Dyn(_) | Ty::Opaque(..))
        {
            return Some(ty);
        }
        let model = self.model;
        let index = self
            .nominal_path(parts)
            .filter(|&id| !model.nominal[id].is_enum)
            .or_else(|| {
                let (&name, prefix) = parts.split_last()?;
                if prefix.is_empty() {
                    return None;
                }
                let index = model.nominal_index(model.resolve_type(self.module, prefix).ok()?)?;
                let owner = &model.nominal[index];
                (owner.is_enum
                    && owner
                        .variants
                        .iter()
                        .any(|ctor| ctor.record && ctor.name == name))
                .then_some(index)
            })?;
        Some(model.inferred_nominal(index, || self.fresh()))
    }

    // 只检查已经唯一选定的用户枚举构造器。变体不是第二层泛型函数；
    // 声明本身有同名成员时仍按原来的关联成员选择规则处理。
    pub(super) fn check_variant_arguments(
        &mut self,
        path: PathId,
        ty: &Ty,
        ctor: &super::super::model::Constructor,
        arguments: AstRange<GenericArg>,
    ) {
        let node = &self.arena().paths[path.0 as usize];
        if let Some(last) = node.segments.as_slice(&self.arena().segments).last()
            && last.colon
            && (arguments.len != 0 || last.args.len != 0 && !ctor.fields.is_empty())
            && !ctor.record
            && let Ty::Named(index, _) = ty
            && self.model.nominal[*index].is_enum
            && !self.model.has_associated_name(*index, &ctor.name)
        {
            self.error(
                DiagnosticCode::InvalidExpression,
                "枚举构造器的泛型实参必须写在枚举名上",
                node.span.clone(),
            );
        }
    }

    fn report_initializer_fields(
        &mut self,
        ty: &Ty,
        ctor: &super::super::model::Constructor,
        seen: &BTreeMap<&str, &Span>,
        unknown: Vec<(&str, Span)>,
        span: &Span,
    ) {
        let mut issue = if self.model.is_union(ty) {
            (seen.len() != 1).then(|| String::from("union 必须恰好选择一个字段"))
        } else if seen.len() - unknown.len() == ctor.fields.len() {
            None
        } else if ctor.record {
            Some(missing_record_fields(
                ctor,
                seen,
                self.model.def_module(ty) == Some(self.module),
            ))
        } else {
            Some(String::from("构造器形状或实参数量不符"))
        };
        for (name, site) in unknown {
            let mut message = format!("构造器没有字段 `{name}`");
            if let Some(note) = issue.take() {
                message.push('；');
                message.push_str(&note);
            }
            self.error(DiagnosticCode::InvalidExpression, message, site);
        }
        if let Some(note) = issue {
            self.error(DiagnosticCode::InvalidExpression, note, span.clone());
        }
    }

    pub(super) fn construct(
        &mut self,
        path: PathId,
        fields: AstRange<FieldExpr>,
        expected: Option<&Ty>,
        span: &Span,
    ) -> Ty {
        let parts = self.model.path(self.module, path);
        let arguments = self.arena().paths[path.0 as usize]
            .segments
            .as_slice(&self.arena().segments)
            .last()
            .expect("非空路径")
            .args;
        let target = if arguments.len != 0 {
            Some(self.written_product(path))
        } else if matches!(parts.as_slice(), ["Self"] | ["Self", _])
            && self
                .model
                .parameters_at(self.module, span)
                .contains_key("Self")
        {
            // 不要为同名的普通类型预先创建一组无人约束的实参。
            None
        } else {
            self.explicit_constructor_type(path, span)
                .or_else(|| self.record_target(&parts, expected))
        };
        if target == Some(Ty::Error) {
            return Ty::Error;
        }
        match self
            .model
            .constructor_at(self.module, path, &parts, target.as_ref())
        {
            Ok(Some((ty, ctor))) => {
                let mut seen = BTreeMap::new();
                let mut unknown = Vec::new();
                let lookup = ctor.field_lookup(fields.len);
                for f in self.model.modules[self.module].active_field_exprs(fields) {
                    let name = self.model.name(self.module, f.name);
                    let first = match seen.entry(name) {
                        Entry::Vacant(entry) => {
                            entry.insert(&f.span);
                            true
                        }
                        Entry::Occupied(entry) => {
                            self.error(
                                DiagnosticCode::InvalidExpression,
                                duplicate_initializer_message(name, entry.get(), &f.span),
                                f.span.clone(),
                            );
                            false
                        }
                    };
                    if let Some((_, field)) = lookup.find(name) {
                        if !field.public && self.model.def_module(&ty) != Some(self.module) {
                            self.error(
                                DiagnosticCode::InvalidExpression,
                                "不能构造私有字段",
                                f.span.clone(),
                            );
                        }
                        if let Some(value) = f.value {
                            self.expression(value, Some(&field.ty));
                        } else if let Some(value) = self.local(f.name, true, &f.span) {
                            self.unify(&value, &field.ty, &f.span);
                        } else {
                            self.error(
                                DiagnosticCode::InvalidDeclaration,
                                "字段简写引用未定义绑定",
                                f.span.clone(),
                            );
                        }
                    } else {
                        if first {
                            unknown.push((name, f.span.clone()));
                        }
                        if let Some(value) = f.value {
                            self.unmatched_argument(value);
                        }
                    }
                }
                self.report_initializer_fields(&ty, &ctor, &seen, unknown, span);
                ty
            }
            Ok(None) => {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "未知构造器",
                    span.clone(),
                );
                Ty::Error
            }
            Err(e) => {
                self.error(e.code(), e.message(), span.clone());
                Ty::Error
            }
        }
    }
}
