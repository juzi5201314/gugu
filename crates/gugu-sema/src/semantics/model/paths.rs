use super::{DefRef, ItemKind, Model, Namespace, Ty, Visibility};
use crate::ast::PathSegment;
use crate::{Diagnostic, DiagnosticCode};

impl Model<'_> {
    /// 类型标注和关联调用的前缀共享预导入类型的形成规则。
    pub(in super::super) fn prelude_type(
        &self,
        parts: &[&str],
        args: &[Ty],
        span: &crate::Span,
    ) -> Result<Option<Ty>, Diagnostic> {
        let ty = match (parts, args) {
            (["Option"], [t]) => Ty::Option(Box::new(t.clone())),
            (["Result"], [t, e]) => Ty::Result(Box::new(t.clone()), Box::new(e.clone())),
            (["Join"], [t]) => Ty::Join(Box::new(t.clone())),
            (["ChanClosed"], []) => Ty::ChanClosed,
            (["TrySendErr"], []) => Ty::TrySendErr,
            (["TryRecvErr"], []) => Ty::TryRecvErr,
            (["Panic"], []) => Ty::Panic,
            _ => return Ok(None),
        };
        if args.iter().any(|ty| matches!(ty, Ty::Const(_))) {
            return Err(self.error_at(span, "类型与 comptime 泛型实参种类不符"));
        }
        Ok(Some(ty))
    }

    pub(super) fn local_definition(
        &self,
        module: usize,
        name: &str,
        preferred: Option<Namespace>,
    ) -> Option<DefRef> {
        let items = self.local_items_by_name[module].get(name)?;
        let parsed = &self.modules[module];
        let mut fallback = None;
        for &id in items {
            let index = id.0 as usize;
            let item = &parsed.arena.items[index];
            if !parsed.configured.item_active(id)
                || (!matches!(item.kind, ItemKind::Trait { .. })
                    && self
                        .traits
                        .owners
                        .get(module)
                        .and_then(|owners| owners.get(index))
                        .is_some_and(Option::is_some))
            {
                continue;
            }
            let definition = DefRef { module, item: id };
            if items.len() == 1
                || preferred.is_none()
                || crate::names::item_namespace(&item.kind) == preferred
            {
                return Some(definition);
            }
            // 只有另一类同名声明时沿用原诊断，不把它改报为名字不存在。
            fallback.get_or_insert(definition);
        }
        fallback
    }

    // 找不到关联项时，不能把 Tag::CODE 当作同名 static 的 Tag.CODE。
    pub(in super::super) fn value_path_at(
        &self,
        module: usize,
        path: &[&str],
        segments: &[PathSegment],
    ) -> Result<(DefRef, usize), Diagnostic> {
        debug_assert_eq!(path.len(), segments.len());
        if PathSegment::local_root(segments).is_none() {
            return self.resolve(module, path).map(|def| (def, path.len()));
        }
        self.value_path_root(module, path)
    }

    pub(in super::super) fn value_path_root(
        &self,
        module: usize,
        path: &[&str],
    ) -> Result<(DefRef, usize), Diagnostic> {
        let error = match self.resolve_in(module, path, Some(Namespace::Value)) {
            Ok(definition) => return Ok((definition, path.len())),
            Err(error) => error,
        };
        for length in (1..path.len()).rev() {
            if let Ok(definition) = self.resolve_in(module, &path[..length], Some(Namespace::Value))
                && matches!(
                    self.modules[definition.module].arena.items[definition.item.0 as usize].kind,
                    crate::ast::ItemKind::Static { .. } | crate::ast::ItemKind::Const { .. }
                )
            {
                return Ok((definition, length));
            }
        }
        Err(error)
    }

    pub(super) fn resolve_std_path(
        &self,
        module: usize,
        path: &[&str],
    ) -> Result<DefRef, Diagnostic> {
        let module_path = path[..path.len() - 1].join(".");
        if crate::names::private_builtin_module(&module_path) && !self.modules[module].builtin {
            return Err(Diagnostic::error(
                DiagnosticCode::ReservedName,
                format!("`{module_path}` 是 std 的私有实现模块，不是 package API"),
                Some(self.modules[module].file.eof_span.clone()),
            ));
        }
        let target = self
            .builtin_module_path_index
            .get(module_path.as_str())
            .copied()
            .ok_or_else(|| self.error(module, format!("未解析名称 `{}`", path.join("."))))?;
        let name = path[path.len() - 1];
        self.resolve_exported(module, target, name)
    }

    pub(super) fn resolve_package_path(
        &self,
        module: usize,
        path: &[&str],
    ) -> Result<Option<DefRef>, Diagnostic> {
        let Some(package) = &self.modules[module].package else {
            return Ok(None);
        };
        let prefix = &path[..path.len() - 1];
        let target = match package.dependencies.get(prefix[0]) {
            Some((_, entry)) if prefix.len() == 1 => entry.clone(),
            Some((namespace, _)) => format!("{namespace}.{}", prefix[1..].join(".")),
            None => package.module_path(&prefix.join(".")),
        };
        let Some(target) = self.module_path_index.get(target.as_str()).copied() else {
            return Ok(None);
        };
        self.resolve_exported(module, target, path[path.len() - 1])
            .map(Some)
    }

    fn resolve_exported(
        &self,
        module: usize,
        target: usize,
        name: &str,
    ) -> Result<DefRef, Diagnostic> {
        let definition = self.resolve(target, &[name])?;
        let item = &self.modules[definition.module].arena.items[definition.item.0 as usize];
        let exported = definition.module == target
            || self.imports_by_alias[target]
                .get(name)
                .is_some_and(|imports| {
                    imports
                        .iter()
                        .any(|&index| self.names.imports[index].public)
                });
        if item.visibility != Visibility::Pub || !exported {
            return Err(self.error(module, "不能访问私有声明"));
        }
        Ok(definition)
    }
}
