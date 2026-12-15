//! 字段读取与写入共用可见性检查。只有无法查找字段时才生成拼写提示。
use super::*;

impl Checker<'_, '_> {
    fn field_suggestion(&self, ty: &Ty, name: &str) -> Option<&str> {
        let Ty::Named(index, _) = ty.strip_refs() else {
            return None;
        };
        let nominal = &self.model.nominal[*index];
        if nominal.is_enum {
            return None;
        }
        let local = nominal.definition.module == self.module;
        let candidates = nominal
            .variants
            .first()?
            .fields
            .iter()
            .filter(|field| field.public || local)
            .map(|field| field.name.as_str());
        super::spelling::unique(name, candidates)
    }

    pub(super) fn field(&mut self, ty: &Ty, name: &str, span: &Span) -> Ty {
        if matches!(ty.strip_refs(), Ty::Error) && self.has_errors() {
            return Ty::Error;
        }
        if self.model.is_union(ty) && self.unsafe_depth == 0 {
            self.error(
                DiagnosticCode::InvalidExpression,
                "union 字段访问必须处于 unsafe 块中",
                span.clone(),
            );
        }
        if let Ty::Tuple(ts) = ty.strip_refs()
            && let Ok(i) = name.parse::<usize>()
            && let Some(ty) = ts.get(i)
        {
            return ty.clone();
        }
        if let Some((_, field, public)) = self.model.find_field(ty, name) {
            if !public && self.model.def_module(ty) != Some(self.module) {
                self.error(
                    DiagnosticCode::InvalidExpression,
                    "不能访问私有字段",
                    span.clone(),
                );
            }
            return field;
        }
        let mut message = format!("类型没有字段 `{name}`");
        if let Some(candidate) = self.field_suggestion(ty, name) {
            message.push_str(&format!("；是否想写 `{candidate}`？"));
        }
        self.error(DiagnosticCode::InvalidExpression, message, span.clone());
        Ty::Error
    }
}
