//! 覆盖矩阵按构造器和不相交标量区间分割，不枚举标量值。
use super::super::{ast::*, intern::Symbol};
use super::model::{ArrayLength, Model, Ty};
use super::numeric::{display_ordinal, domain, literal_ordinal, ordinal};
use crate::{Diagnostic, DiagnosticCode, Span};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone)]
pub struct Binding {
    pub name: Symbol,
    pub ty: Ty,
    pub span: Span,
}
pub struct CheckedPattern {
    pub bindings: Vec<Binding>,
    pub irrefutable: bool,
}
pub struct InvalidPattern {
    pub errors: Vec<Diagnostic>,
    pub bindings: Vec<Binding>,
}
#[derive(Clone, Debug)]
enum P {
    Any,
    Scalar(u128, u128),
    Ctor(String, Vec<P>),
    Or(Vec<P>),
    Seq(Vec<P>, Option<Vec<P>>),
}
struct C<'m, 'a> {
    model: &'m Model<'a>,
    module: usize,
    bindings: BTreeMap<Symbol, Binding>,
    recovering: bool,
    errors: Vec<Diagnostic>,
}
pub fn check(
    model: &Model<'_>,
    module: usize,
    pat: PatId,
    ty: &Ty,
    recovering: bool,
) -> Result<CheckedPattern, InvalidPattern> {
    let mut c = C {
        model,
        module,
        bindings: BTreeMap::new(),
        recovering,
        errors: Vec::new(),
    };
    let p = c.pattern(pat, ty);
    let mut bindings: Vec<_> = c.bindings.into_values().collect();
    bindings.sort_by_key(|binding| binding.span.start());
    if c.errors.is_empty() {
        Ok(CheckedPattern {
            bindings,
            irrefutable: !recovering && covered(model, std::slice::from_ref(ty), &[vec![p]]),
        })
    } else {
        Err(InvalidPattern {
            errors: c.errors,
            bindings,
        })
    }
}
pub fn missing_case(
    model: &Model<'_>,
    module: usize,
    ty: &Ty,
    arms: &[(PatId, bool)],
) -> Result<Option<String>, Vec<Diagnostic>> {
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    for &(pat, guarded) in arms {
        let mut c = C {
            model,
            module,
            bindings: BTreeMap::new(),
            recovering: false,
            errors: Vec::new(),
        };
        let p = c.pattern(pat, ty);
        errors.extend(c.errors);
        if !guarded {
            rows.push(vec![p]);
        }
    }
    if errors.is_empty() {
        let gap = first_gap(model, std::slice::from_ref(ty), &rows);
        Ok(gap.map(|gap| gap.message(model, ty.strip_refs(), rows.len() != arms.len())))
    } else {
        Err(errors)
    }
}
impl C<'_, '_> {
    fn evaluated_int(&self, expression: ExprId) -> Option<i128> {
        if let Some(value) = self.model.constant_types.shape(self.module, expression) {
            return Some(value);
        }
        let value = self.model.constant_int(self.module, expression).ok()?;
        self.model
            .constant_types
            .remember(self.module, expression, value);
        Some(value)
    }
    fn error(&mut self, message: &str, span: &Span) {
        self.errors.push(Diagnostic::error(
            DiagnosticCode::InvalidPattern,
            message,
            Some(span.clone()),
        ));
    }
    fn bind(&mut self, name: Symbol, ty: &Ty, span: &Span) {
        if self
            .bindings
            .insert(
                name,
                Binding {
                    name,
                    ty: ty.clone(),
                    span: span.clone(),
                },
            )
            .is_some()
        {
            self.error("模式重复绑定同一个名字", span);
        }
    }
    // 被匹配值本身已经报错。仅从模式恢复足够的形状来绑定名字；
    // 已知的具名构造器仍按声明检查字段、可见性和绑定类型。
    fn recover_target(&self, kind: &PatKind) -> Option<Ty> {
        let unknown = || Box::new(Ty::Error);
        match kind {
            PatKind::Tuple(fields) => Some(Ty::Tuple(vec![Ty::Error; fields.len as usize])),
            PatKind::Array { .. } => Some(Ty::Slice(unknown())),
            PatKind::Ref(_) => Some(Ty::Ref(unknown())),
            PatKind::Constructor { path, .. } | PatKind::Struct { path, .. } => {
                let parts = self.model.path(self.module, *path);
                if let Some((actual, _)) = self
                    .model
                    .constructor_at(self.module, *path, &parts, None)
                    .ok()?
                {
                    return Some(actual);
                }
                match parts.as_slice() {
                    ["Some"] | ["Option", "Some"] => Some(Ty::Option(unknown())),
                    ["Ok" | "Err"] | ["Result", "Ok" | "Err"] => {
                        Some(Ty::Result(unknown(), unknown()))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
    // 外层已报错，子模式缺少对应类型时只恢复其绑定形状，不影响后续有类型的兄弟节点。
    fn recover_unmatched(&mut self, id: PatId) {
        let previous = std::mem::replace(&mut self.recovering, true);
        self.pattern(id, &Ty::Error);
        self.recovering = previous;
    }

    fn recover_field(&mut self, field: &FieldPat) {
        if let Some(inner) = field.pat {
            self.recover_unmatched(inner);
        } else {
            self.bind(field.name, &Ty::Error, &field.span);
        }
    }

    fn field_hint<'a>(
        &self,
        ty: &Ty,
        ctor: &'a super::model::Constructor,
        written: &[FieldPat],
        name: &str,
    ) -> Option<&'a str> {
        let local = self.model.def_module(ty) == Some(self.module);
        let candidates = ctor
            .fields
            .iter()
            .filter(|field| local || field.public)
            .map(|field| field.name.as_str());
        let hint = crate::spelling::unique(name, candidates)?;
        // 同一模式中后面写出的字段也算已使用，不能建议重复匹配。
        let used = written
            .iter()
            .any(|field| self.model.name(self.module, field.name) == hint);
        (!used).then_some(hint)
    }

    fn pattern(&mut self, id: PatId, ty: &Ty) -> P {
        let a = &self.model.modules[self.module].arena;
        let pat = &a.pats[id.0 as usize];
        if self.recovering && *ty == Ty::Error {
            if let Some(hint) = self.recover_target(&pat.kind) {
                return self.pattern(id, &hint);
            }
            match pat.kind {
                PatKind::Ident(name) if self.model.name(self.module, name) == "None" => {
                    return P::Any;
                }
                PatKind::Literal(LitKind::Float { .. })
                | PatKind::NegativeLiteral(LitKind::Float { .. }) => {}
                PatKind::Literal(_) | PatKind::NegativeLiteral(_) => return P::Any,
                PatKind::Range { start, end } => {
                    let lower = self.model.constant_type(self.module, start);
                    let upper = self.model.constant_type(self.module, end);
                    if let (Ok(left), Ok(right)) = (lower, upper)
                        && left == right
                        && (left == Ty::Char || left == Ty::int())
                    {
                        return self.pattern(id, &left);
                    }
                    self.error("范围端点必须是同类型常量且下界小于上界", &pat.span);
                    return P::Any;
                }
                _ => {}
            }
        }
        if let PatKind::Ref(inner) = pat.kind {
            return if let Ty::Ref(t) = ty {
                self.pattern(inner, t)
            } else {
                self.error("引用模式要求引用类型", &pat.span);
                self.recover_unmatched(inner);
                P::Any
            };
        }
        if let PatKind::Ident(name) = pat.kind {
            let text = self.model.name(self.module, name);
            if let Ok(Some((_, ctor))) = self.model.constructor(self.module, &[text], Some(ty))
                && ctor.fields.is_empty()
            {
                return P::Ctor(ctor.name, vec![]);
            }
            self.bind(name, ty, &pat.span);
            return P::Any;
        }
        if let PatKind::At {
            name, pat: inner, ..
        } = pat.kind
        {
            self.bind(name, ty, &pat.span);
            return self.pattern(inner, ty);
        }
        let original_ty = ty;
        let ty = ty.strip_refs();
        match &pat.kind {
            PatKind::Wildcard => P::Any,
            PatKind::Ident(_) | PatKind::At { .. } => unreachable!("绑定保留原始引用类型"),
            PatKind::Or(alts) => {
                let baseline = self.bindings.clone();
                let mut arms = Vec::new();
                let mut common = None;
                let mut other_bindings = BTreeMap::new();
                for &alt in alts.as_slice(&a.pat_ids) {
                    self.bindings = baseline.clone();
                    arms.push(self.pattern(alt, original_ty));
                    if let Some(previous) = &common {
                        let previous: &BTreeMap<Symbol, Binding> = previous;
                        if previous.len() != self.bindings.len()
                            || previous.iter().any(|(k, v)| {
                                self.bindings.get(k).is_none_or(|other| other.ty != v.ty)
                            })
                        {
                            self.error("or 模式必须绑定相同名字及类型", &pat.span);
                            other_bindings.append(&mut self.bindings);
                        }
                    } else {
                        common = Some(self.bindings.clone());
                    }
                }
                self.bindings = common.unwrap_or(baseline);
                // 不让分支顺序决定后续哪些名字会被误报为未解析。
                for (name, binding) in other_bindings {
                    self.bindings.entry(name).or_insert(binding);
                }
                P::Or(arms)
            }
            PatKind::Literal(lit) | PatKind::NegativeLiteral(lit) => {
                match literal_ordinal(a, *lit, matches!(pat.kind, PatKind::NegativeLiteral(_)), ty)
                {
                    Some(value) => P::Scalar(value, value),
                    None => {
                        let message = if matches!(lit, LitKind::Float { .. }) {
                            "浮点字面量不能直接用作模式；可在 match 守卫中比较绑定的值"
                        } else {
                            "模式字面量与目标类型不兼容或超出范围"
                        };
                        self.error(message, &pat.span);
                        P::Any
                    }
                }
            }
            PatKind::Range { start, end } => {
                if !matches!(
                    ty,
                    Ty::Char
                        | Ty::Int {
                            signed: true,
                            bits: 64
                        }
                ) {
                    self.error("范围模式只支持 int 或 char", &pat.span);
                }
                if self.model.constant_type(self.module, *start).as_ref() != Ok(ty)
                    || self.model.constant_type(self.module, *end).as_ref() != Ok(ty)
                {
                    self.error("范围端点类型必须与被匹配类型相同", &pat.span);
                }
                let x = self.evaluated_int(*start);
                let y = self.evaluated_int(*end);
                match (x, y) {
                    (Some(x), Some(y))
                        if x < y && ordinal(x, ty).is_some() && ordinal(y, ty).is_some() =>
                    {
                        P::Scalar(
                            ordinal(x, ty).expect("已验证端点"),
                            ordinal(y, ty).expect("已验证端点") - 1,
                        )
                    }
                    _ => {
                        self.error("范围端点必须是同类型常量且下界小于上界", &pat.span);
                        P::Any
                    }
                }
            }
            PatKind::Tuple(ps) => {
                let fields: &[Ty] = match ty {
                    Ty::Tuple(ts) => ts,
                    Ty::Unit => &[],
                    _ => {
                        self.error("元组模式要求元组类型", &pat.span);
                        self.recover_unmatched(id);
                        return P::Any;
                    }
                };
                let ps = ps.as_slice(&a.pat_ids);
                if ps.len() != fields.len() {
                    self.error("元组模式长度不符", &pat.span);
                }
                let items = ps
                    .iter()
                    .zip(fields)
                    .map(|(&p, t)| self.pattern(p, t))
                    .collect();
                for &extra in ps.iter().skip(fields.len()) {
                    self.recover_unmatched(extra);
                }
                P::Ctor("tuple".into(), items)
            }
            PatKind::Array {
                prefix,
                rest,
                suffix,
            } => {
                let (elem, array_length) = match ty {
                    Ty::Array(t, n) => (t.as_ref(), Some(n)),
                    Ty::Slice(t) => (t.as_ref(), None),
                    _ => {
                        self.error("数组模式要求数组或切片", &pat.span);
                        self.recover_unmatched(id);
                        return P::Any;
                    }
                };
                let len = array_length.and_then(ArrayLength::known);
                let n = u64::from(prefix.len) + u64::from(suffix.len);
                if array_length.is_some() && len.is_none() && (rest.is_none() || n != 0) {
                    self.error("符号长度数组模式只支持无前后缀的 rest", &pat.span);
                    // 仍能按已知元素类型检查前后缀；无效模式不会建立匹配计划。
                }
                if let Some(len) = len
                    && (n > len || (rest.is_none() && n != len))
                {
                    self.error("数组模式长度不符", &pat.span);
                }
                if let Some(rest) = rest
                    && let Some(name) = rest.name
                {
                    let remaining = array_length.and_then(|length| {
                        length
                            .clone()
                            .rest_length(prefix.len, suffix.len, true)
                            // 已报告长度错误时仍恢复绑定，不因额外位置产生级联诊断。
                            .or_else(|| len.map(|len| ArrayLength::Known(len.saturating_sub(n))))
                    });
                    let rest_ty = remaining.map_or_else(
                        || Ty::Ref(Box::new(Ty::Slice(Box::new(elem.clone())))),
                        |length| Ty::Array(Box::new(elem.clone()), length),
                    );
                    self.bind(name, &rest_ty, &rest.span);
                }
                let pre = prefix
                    .as_slice(&a.pat_ids)
                    .iter()
                    .map(|&p| self.pattern(p, elem))
                    .collect();
                let suf = suffix
                    .as_slice(&a.pat_ids)
                    .iter()
                    .map(|&p| self.pattern(p, elem))
                    .collect::<Vec<_>>();
                if rest.is_some() {
                    P::Seq(pre, Some(suf))
                } else {
                    let mut ps: Vec<P> = pre;
                    ps.extend(suf);
                    P::Seq(ps, None)
                }
            }
            PatKind::Constructor { path, fields } => {
                let parts = self.model.path(self.module, *path);
                match self
                    .model
                    .constructor_at(self.module, *path, &parts, Some(ty))
                {
                    Ok(Some((actual, ctor))) => {
                        if &actual != ty || ctor.record {
                            self.error("构造器模式类型或形状不符", &pat.span);
                        }
                        let ps = fields.as_slice(&a.pat_ids);
                        if ps.len() != ctor.fields.len() {
                            self.error("构造器模式字段数不符", &pat.span);
                        }
                        let fields = ps
                            .iter()
                            .zip(&ctor.fields)
                            .map(|(&p, f)| {
                                if !f.public && self.model.def_module(ty) != Some(self.module) {
                                    self.error("不能匹配私有字段", &pat.span);
                                }
                                self.pattern(p, &f.ty)
                            })
                            .collect();
                        for &extra in ps.iter().skip(ctor.fields.len()) {
                            self.recover_unmatched(extra);
                        }
                        P::Ctor(ctor.name, fields)
                    }
                    _ => {
                        self.error("未知模式构造器", &pat.span);
                        for &inner in fields.as_slice(&a.pat_ids) {
                            self.recover_unmatched(inner);
                        }
                        P::Any
                    }
                }
            }
            PatKind::Struct { path, fields, rest } => {
                let parts = self.model.path(self.module, *path);
                match self
                    .model
                    .constructor_at(self.module, *path, &parts, Some(ty))
                {
                    Ok(Some((actual, ctor))) => {
                        if &actual != ty || !ctor.record {
                            self.error("结构体模式类型或形状不符", &pat.span);
                        }
                        let mut ps = vec![P::Any; ctor.fields.len()];
                        let lookup = ctor.field_lookup(fields.len);
                        let mut seen = BTreeSet::new();
                        let written = fields.as_slice(&a.field_pats);
                        for f in written {
                            let name = self.model.name(self.module, f.name);
                            if !seen.insert(name) {
                                self.error("模式重复字段", &f.span);
                            }
                            if let Some((i, field)) = lookup.find(name) {
                                if !field.public && self.model.def_module(ty) != Some(self.module) {
                                    self.error("模式不能点名私有字段", &f.span);
                                }
                                if let Some(p) = f.pat {
                                    ps[i] = self.pattern(p, &field.ty);
                                } else {
                                    self.bind(f.name, &field.ty, &f.span);
                                }
                            } else {
                                let mut message = format!("模式字段 `{name}` 不存在");
                                if &actual == ty
                                    && ctor.record
                                    && let Some(hint) = self.field_hint(ty, &ctor, written, name)
                                {
                                    message.push_str(&format!("；是否想写 `{hint}`？"));
                                }
                                self.error(&message, &f.span);
                                self.recover_field(f);
                            }
                        }
                        if !rest
                            && ctor
                                .fields
                                .iter()
                                .any(|field| !seen.contains(field.name.as_str()))
                        {
                            self.error("省略字段必须使用 ..", &pat.span);
                        }
                        P::Ctor(ctor.name, ps)
                    }
                    _ => {
                        self.error("未知结构体模式", &pat.span);
                        for field in fields.as_slice(&a.field_pats) {
                            self.recover_field(field);
                        }
                        P::Any
                    }
                }
            }
            PatKind::Ref(_) => unreachable!(),
            PatKind::SourceMacro { .. } | PatKind::Error => {
                self.error("模式尚未完成展开或解析", &pat.span);
                P::Any
            }
        }
    }
}
fn expand(rows: &[Vec<P>]) -> Vec<Vec<P>> {
    let mut out = Vec::new();
    for row in rows {
        match row.first() {
            Some(P::Or(alts)) => {
                for p in alts {
                    let mut next = row.clone();
                    next[0] = p.clone();
                    out.extend(expand(&[next]));
                }
            }
            _ => out.push(row.clone()),
        }
    }
    out
}
// 只保留本层的缺口，不能把载荷或其它列的例子当作整个被匹配值。
enum Gap {
    Other,
    Scalar(u128),
    Constructor { name: String, unit: bool },
    Slice(u64),
}

impl Gap {
    fn message(self, model: &Model<'_>, ty: &Ty, guarded: bool) -> String {
        let mut message = match self {
            Self::Scalar(value) => {
                format!("match 未穷尽：仍需覆盖 `{}`", display_ordinal(value, ty))
            }
            Self::Constructor { name, unit } => {
                let label = match ty {
                    Ty::Named(i, _) if model.nominal[*i].is_enum => {
                        format!("{}::{name}", model.nominal[*i].name)
                    }
                    _ => name,
                };
                if unit {
                    format!("match 未穷尽：仍需覆盖 `{label}`")
                } else {
                    format!("match 未穷尽：构造器 `{label}` 仍有未覆盖的值")
                }
            }
            Self::Slice(len) => format!("match 未穷尽：长度为 {len} 的切片仍有未覆盖的值"),
            Self::Other => String::from("match 未穷尽"),
        };
        if guarded {
            message.push_str("（带守卫的臂不计入覆盖）");
        }
        message
    }
}

fn covered(model: &Model<'_>, types: &[Ty], rows: &[Vec<P>]) -> bool {
    first_gap(model, types, rows).is_none()
}

fn first_gap(model: &Model<'_>, types: &[Ty], rows: &[Vec<P>]) -> Option<Gap> {
    if types.is_empty() {
        return rows.is_empty().then_some(Gap::Other);
    }
    if rows.iter().any(|r| r.iter().all(|p| matches!(p, P::Any))) {
        return None;
    }
    let ty = types[0].strip_refs();
    if rows.is_empty() {
        if types
            .iter()
            .any(|ty| uninhabited(model, ty, &mut Vec::new()))
        {
            return None;
        }
        return Some(if let Some((first, _)) = domain(ty) {
            Gap::Scalar(first)
        } else if matches!(ty, Ty::Slice(_)) {
            Gap::Slice(0)
        } else {
            Gap::Other
        });
    }
    let rows = expand(rows);
    if rows.iter().all(|row| matches!(row[0], P::Any)) {
        let remaining: Vec<_> = rows.iter().map(|row| row[1..].to_vec()).collect();
        // 这一列虽然无需检查，但整行仍需要对应类型的值才能构造。
        return (!covered(model, &types[1..], &remaining)
            && !uninhabited(model, &types[0], &mut Vec::new()))
        .then_some(Gap::Other);
    }
    if *ty == Ty::Never {
        return None;
    }
    let specialize = |name: &str, fields: &[Ty]| {
        let mut specialized = Vec::new();
        for row in &rows {
            let mut prefix = match &row[0] {
                P::Any => vec![P::Any; fields.len()],
                P::Ctor(n, ps) if n == name => ps.clone(),
                _ => continue,
            };
            prefix.extend_from_slice(&row[1..]);
            specialized.push(prefix);
        }
        let mut ts = fields.to_vec();
        ts.extend_from_slice(&types[1..]);
        covered(model, &ts, &specialized)
    };
    if let Some(variants) = model.variants(ty) {
        return variants.into_iter().find_map(|v| {
            let fields = v.fields.into_iter().map(|f| f.ty).collect::<Vec<_>>();
            (!specialize(&v.name, &fields)).then_some(Gap::Constructor {
                name: v.name,
                unit: fields.is_empty() && !v.record,
            })
        });
    }
    match ty {
        Ty::Tuple(ts) => return (!specialize("tuple", ts)).then_some(Gap::Other),
        Ty::Unit => return (!specialize("tuple", &[])).then_some(Gap::Other),
        Ty::Array(elem, _) | Ty::Slice(elem) => {
            let n = first_missing_length(model, &types[1..], &rows, ty, elem)?;
            return Some(if matches!(ty, Ty::Slice(_)) {
                Gap::Slice(n)
            } else {
                Gap::Other
            });
        }
        _ => {}
    }
    if let Some(bounds) = domain(ty) {
        return first_missing_scalar(model, &types[1..], &rows, ty, bounds).map(Gap::Scalar);
    }
    let rows: Vec<_> = rows
        .iter()
        .filter(|r| matches!(r[0], P::Any))
        .map(|r| r[1..].to_vec())
        .collect();
    (!covered(model, &types[1..], &rows)).then_some(Gap::Other)
}

fn first_missing_length(
    model: &Model<'_>,
    rest: &[Ty],
    rows: &[Vec<P>],
    ty: &Ty,
    elem: &Ty,
) -> Option<u64> {
    let fixed = if let Ty::Array(_, n) = ty {
        n.known()
    } else {
        None
    };
    let max = rows
        .iter()
        .filter_map(|r| match &r[0] {
            P::Seq(pre, suf) => Some(pre.len() + suf.as_ref().map_or(0, Vec::len)),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    // 模式触及的前缀和后缀各自至多 max；长度到 2*max 后不再相交。
    let lengths: Vec<u64> =
        fixed.map_or_else(|| (0..=(max as u64 * 2).max(1)).collect(), |n| vec![n]);
    lengths.into_iter().find(|&n| {
        let indices: Vec<u64> = (0..(max as u64).min(n))
            .chain(n.saturating_sub(max as u64)..n)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut specialized = Vec::new();
        for row in rows {
            let mut ps = match &row[0] {
                P::Any => vec![P::Any; indices.len()],
                P::Seq(pre, suf)
                    if suf
                        .as_ref()
                        .map_or(n == pre.len() as u64, |s| n >= (pre.len() + s.len()) as u64) =>
                {
                    indices
                        .iter()
                        .map(|&i| {
                            if i < pre.len() as u64 {
                                pre[i as usize].clone()
                            } else if let Some(suf) = suf {
                                if i >= n - suf.len() as u64 {
                                    suf[(i - (n - suf.len() as u64)) as usize].clone()
                                } else {
                                    P::Any
                                }
                            } else {
                                P::Any
                            }
                        })
                        .collect()
                }
                _ => continue,
            };
            ps.extend_from_slice(&row[1..]);
            specialized.push(ps);
        }
        let mut ts = vec![elem.clone(); indices.len()];
        ts.extend_from_slice(rest);
        // 仅有 [] 或 [..] 时没有投影列，不能因此假定非空长度可构造。
        !(covered(model, &ts, &specialized)
            || (n != 0 && indices.is_empty() && uninhabited(model, elem, &mut Vec::new())))
    })
}

fn first_missing_scalar(
    model: &Model<'_>,
    rest: &[Ty],
    rows: &[Vec<P>],
    ty: &Ty,
    (lo, hi): (u128, u128),
) -> Option<u128> {
    let mut points = BTreeSet::from([lo]);
    if *ty == Ty::Char {
        points.extend([0xD800, 0xE000]);
    }
    for row in rows {
        if let P::Scalar(a, b) = row[0] {
            points.insert(a);
            if b < hi {
                points.insert(b + 1);
            }
        }
    }
    let points: Vec<_> = points.into_iter().collect();
    points.iter().enumerate().find_map(|(i, &start)| {
        let end = points.get(i + 1).map_or(hi, |end| end - 1);
        if *ty == Ty::Char && start >= 0xD800 && end < 0xE000 {
            return None;
        }
        let rows: Vec<_> = rows
            .iter()
            .filter(|r| {
                matches!(r[0], P::Any) || matches!(r[0],P::Scalar(a,b) if a<=start && b>=end)
            })
            .map(|r| r[1..].to_vec())
            .collect();
        (!covered(model, rest, &rows)).then_some(start)
    })
}

fn uninhabited(model: &Model<'_>, ty: &Ty, active: &mut Vec<Ty>) -> bool {
    if active.contains(ty) {
        return false;
    }
    active.push(ty.clone());
    let result = match ty {
        Ty::Never => true,
        Ty::Ref(t) => uninhabited(model, t, active),
        Ty::Tuple(ts) => ts.iter().any(|t| uninhabited(model, t, active)),
        Ty::Array(t, n) => n.known().is_some_and(|n| n != 0) && uninhabited(model, t, active),
        _ => model.variants(ty).is_some_and(|vs| {
            vs.iter()
                .all(|v| v.fields.iter().any(|f| uninhabited(model, &f.ty, active)))
        }),
    };
    active.pop();
    result
}
