//! 字段读取与写入共用可见性检查。只有无法查找字段时才生成拼写提示。
use super::*;

// 标识符仅允许 ASCII。跳过公共前缀后，剩余部分必须只相隔一次
// 插入、删除、替换或相邻交换，不构造候选字符串或编辑距离矩阵。
fn one_edit(left: &str, right: &str) -> bool {
    if left.len().abs_diff(right.len()) > 1 {
        return false;
    }
    let common = left
        .bytes()
        .zip(right.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let left = &left.as_bytes()[common..];
    let right = &right.as_bytes()[common..];
    match (left, right) {
        ([_, tail @ ..], other) if tail == other => true,
        (other, [_, tail @ ..]) if tail == other => true,
        ([_, a @ ..], [_, b @ ..]) if a == b => true,
        ([a, b, rest @ ..], [x, y, other @ ..]) => a == y && b == x && rest == other,
        _ => false,
    }
}

impl Checker<'_, '_> {
    fn field_suggestion(&self, ty: &Ty, name: &str) -> Option<&str> {
        let Ty::Named(index, _) = ty.strip_refs() else {
            return None;
        };
        let nominal = &self.model.nominal[*index];
        if nominal.is_enum || name.len() < 3 {
            return None;
        }
        let local = nominal.definition.module == self.module;
        let mut candidates = nominal
            .variants
            .first()?
            .fields
            .iter()
            .filter(|field| field.public || local)
            .map(|field| field.name.as_str())
            .filter(|field| field.len() >= 3 && one_edit(name, field));
        let unique = candidates.next()?;
        candidates.next().is_none().then_some(unique)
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
