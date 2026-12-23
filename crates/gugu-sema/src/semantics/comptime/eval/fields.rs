//! 常量与局部记录的点分路径与括号字段表达式采用相同的静态字段和求值规则。
use super::*;
use crate::ast::PathId;
use crate::intern::Symbol;

impl Model<'_> {
    pub(super) fn plain_root_name(&self, module: usize, path: PathId) -> Option<Symbol> {
        let arena = &self.modules[module].arena;
        let segments = arena.paths[path.0 as usize]
            .segments
            .as_slice(&arena.segments);
        let (first, fields) = segments.split_first()?;
        if !fields.is_empty()
            && (first.args.len != 0 || fields.iter().any(|part| part.colon || part.args.len != 0))
        {
            return None;
        }
        Some(first.name)
    }

    pub(super) fn local_root_type(
        &self,
        module: usize,
        expr: ExprId,
        path: PathId,
        stack: &mut Vec<DefRef>,
        locals: &[(Symbol, Ty)],
        lexical: bool,
    ) -> Result<Option<Ty>, Diagnostic> {
        let Some(root) = self.plain_root_name(module, path) else {
            return Ok(None);
        };
        if let Some((_, ty)) = locals.iter().rev().find(|(name, _)| *name == root) {
            return Ok(Some(ty.clone()));
        }
        if lexical {
            return self.lexical_constant_type(module, expr, root, stack);
        }
        Ok(None)
    }

    // 只有普通点分路径允许从局部槽或模块常量继续投影，不能把关联项当成字段。
    pub(in super::super) fn constant_path_root(
        &self,
        module: usize,
        path: PathId,
        names: &[&str],
    ) -> Result<(DefRef, usize), Diagnostic> {
        if self.plain_root_name(module, path).is_some() {
            self.value_path_root(module, names)
        } else {
            self.resolve(module, names).map(|def| (def, names.len()))
        }
    }

    pub(super) fn constant_path_type(
        &self,
        module: usize,
        expr: ExprId,
        path: PathId,
        stack: &mut Vec<DefRef>,
        locals: &[(Symbol, Ty)],
        lexical: bool,
    ) -> Result<Ty, Diagnostic> {
        let span = &self.modules[module].arena.exprs[expr.0 as usize].span;
        let names = self.path(module, path);
        let (ty, offset) = if let Some(root) =
            self.local_root_type(module, expr, path, stack, locals, lexical)?
        {
            (root, 1)
        } else if names.len() == 1 && self.const_parameter_at(module, span, names[0]).is_some() {
            (Ty::int(), 1)
        } else {
            let (def, end) = match self
                .constant_member(module, path)?
                .and_then(|member| member.definition)
            {
                Some(def) => (def, names.len()),
                None => self
                    .constant_path_root(module, path, &names)
                    .map_err(|error| {
                        Diagnostic::error(error.code(), error.message(), Some(span.clone()))
                    })?,
            };
            (self.declared_constant_type(def, span, stack)?, end)
        };
        self.project_constant_field_type(module, span, ty, &names[offset..])
    }

    // 路径末段是方法名，只投影接收者的字段；不能把同名的自由函数或普通方法当作反射。
    pub(in super::super) fn type_id_method_path(
        &self,
        module: usize,
        callee: ExprId,
        path: PathId,
        stack: &mut Vec<DefRef>,
        locals: &[(Symbol, Ty)],
        lexical: bool,
    ) -> bool {
        let parts = self.path(module, path);
        let Some((_, names)) = parts.split_last() else {
            return false;
        };
        if names.is_empty() || self.plain_root_name(module, path).is_none() {
            return false;
        }
        let span = &self.modules[module].arena.exprs[callee.0 as usize].span;
        let (ty, offset) = match self.local_root_type(module, callee, path, stack, locals, lexical)
        {
            Ok(Some(ty)) => (ty, 1),
            Ok(None) => {
                let Some((def, end)) = self.constant_receiver_definition(module, names) else {
                    return false;
                };
                let Ok(ty) = self.declared_constant_type(def, span, stack) else {
                    return false;
                };
                (ty, end)
            }
            Err(_) => return false,
        };
        self.project_constant_field_type(module, span, ty, &names[offset..])
            .is_ok_and(|ty| ty.strip_refs() == &Ty::TypeId)
    }

    fn project_constant_field_type(
        &self,
        module: usize,
        span: &crate::Span,
        mut ty: Ty,
        fields: &[&str],
    ) -> Result<Ty, Diagnostic> {
        for field in fields {
            let Some((_, field_ty, public)) = self.find_field(&ty, field) else {
                return Err(self.error_at(span, "常量类型没有该字段"));
            };
            if !public && self.def_module(&ty) != Some(module) {
                return Err(self.error_at(span, "不能访问私有字段"));
            }
            ty = field_ty;
        }
        Ok(ty)
    }

    fn declared_constant_type(
        &self,
        def: DefRef,
        span: &crate::Span,
        stack: &mut Vec<DefRef>,
    ) -> Result<Ty, Diagnostic> {
        if stack.contains(&def) {
            return Err(self.error_at(span, "常量类型推断形成循环"));
        }
        match self.modules[def.module].arena.items[usize::try_from(def.item.0).expect("项下标")]
            .kind
        {
            ItemKind::Const { ty: Some(ty), .. } | ItemKind::Static { ty, .. } => {
                self.form_with_context(def.module, ty, stack)
            }
            ItemKind::Const {
                value: Some(value), ..
            } => {
                stack.push(def);
                let ty = self.constant_type_inner(def.module, value, stack);
                stack.pop();
                ty
            }
            _ => Err(self.error_at(span, "端点不是常量")),
        }
    }

    pub(super) fn project_constant_fields(
        &self,
        module: usize,
        expression: ExprId,
        mut value: ConstantValue,
        fields: &[&str],
    ) -> EvalResult<ConstantValue> {
        for field in fields {
            let ConstantValue::Struct(mut values) = value else {
                return Err(self.fail(module, expression, "comptime 字段接收者不是结构体"));
            };
            value = values
                .remove(*field)
                .ok_or_else(|| self.fail(module, expression, "comptime 记录缺少字段"))?;
        }
        Ok(value)
    }
}
