//! 同类型的分支或数组元素共同约束数值类型。这里只读取源码类型，不执行分支。
use super::*;

// 不能提前把字面量定为 int，也不能把显式的 int 当成可任意改宽的字面量。
#[derive(Clone)]
pub(super) enum Evidence {
    Integer,
    Float,
    // [] 给出长度 0，但不能单独决定元素类型。保留源码位置供最终诊断。
    MissingElement(ExprId),
    Fixed(Ty),
    Tuple(Vec<Self>),
    Array(Box<Self>, ArrayLength),
}

impl Evidence {
    pub(super) fn fixed(ty: Ty) -> Self {
        match ty {
            Ty::Tuple(parts) => Self::Tuple(parts.into_iter().map(Self::fixed).collect()),
            Ty::Array(item, len) => Self::Array(Box::new(Self::fixed(*item)), len),
            ty => Self::Fixed(ty),
        }
    }

    pub(super) fn element(self, index: usize) -> Option<Self> {
        match self {
            Self::Tuple(items) => items.into_iter().nth(index),
            Self::Array(item, _) => Some(*item),
            Self::Fixed(Ty::Slice(item)) => Some(Self::fixed(*item)),
            _ => None,
        }
    }

    pub(super) fn concrete(self) -> Option<Ty> {
        match self {
            Self::Integer | Self::Float => None,
            other => other.finish().ok(),
        }
    }

    fn finish(self) -> Result<Ty, ExprId> {
        Ok(match self {
            Self::Integer => Ty::int(),
            Self::Float => Ty::Float(64),
            Self::MissingElement(source) => return Err(source),
            Self::Fixed(ty) => ty,
            Self::Tuple(parts) => Ty::Tuple(
                parts
                    .into_iter()
                    .map(Self::finish)
                    .collect::<Result<_, _>>()?,
            ),
            Self::Array(item, len) => Ty::Array(Box::new(item.finish()?), len),
        })
    }

    fn merge(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::Fixed(Ty::Never), other) | (other, Self::Fixed(Ty::Never)) => Some(other),
            (Self::MissingElement(_), other) | (other, Self::MissingElement(_)) => Some(other),
            (Self::Float, Self::Float) => Some(Self::Float),
            (Self::Float, typed @ Self::Fixed(Ty::Float(_)))
            | (typed @ Self::Fixed(Ty::Float(_)), Self::Float) => Some(typed),
            (Self::Integer, Self::Integer) => Some(Self::Integer),
            (Self::Integer, typed @ Self::Fixed(Ty::Int { .. }))
            | (typed @ Self::Fixed(Ty::Int { .. }), Self::Integer) => Some(typed),
            (Self::Fixed(a), Self::Fixed(b)) if a == b => Some(Self::Fixed(a)),
            (Self::Array(a, n), Self::Array(b, m)) if n == m => {
                Some(Self::Array(Box::new(a.merge(*b)?), n))
            }
            (Self::Tuple(a), Self::Tuple(b)) if a.len() == b.len() => a
                .into_iter()
                .zip(b)
                .map(|(x, y)| x.merge(y))
                .collect::<Option<_>>()
                .map(Self::Tuple),
            _ => None,
        }
    }
}

impl Model<'_> {
    pub(super) fn finish_evidence(
        &self,
        module: usize,
        evidence: Evidence,
    ) -> Result<Ty, Diagnostic> {
        evidence.finish().map_err(|empty| {
            self.error_at(
                &self.modules[module].arena.exprs[empty.0 as usize].span,
                "无法推断空数组常量元素类型",
            )
        })
    }

    pub(super) fn common_evidence(
        &self,
        module: usize,
        group: ExprId,
        mut expressions: impl Iterator<Item = ExprId>,
        stack: &mut Vec<DefRef>,
    ) -> Result<Evidence, Diagnostic> {
        let arena = &self.modules[module].arena;
        let group = &arena.exprs[group.0 as usize];
        let span = &group.span;
        let first = expressions
            .next()
            .ok_or_else(|| self.error_at(span, "无法推断空分支的常量类型"))?;
        let mut common = self.type_evidence(module, first, stack)?;
        for expr in expressions {
            common =
                common
                    .merge(self.type_evidence(module, expr, stack)?)
                    .ok_or_else(|| match group.kind {
                        ExprKind::Array(_) => self
                            .error_at(&arena.exprs[expr.0 as usize].span, "常量数组元素类型不一致"),
                        ExprKind::If { .. } => self.error_at(span, "常量条件分支类型不一致"),
                        ExprKind::Binary { .. } => self.error_at(span, "常量操作数类型不一致"),
                        _ => self
                            .error_at(&arena.exprs[expr.0 as usize].span, "常量匹配分支类型不一致"),
                    })?;
        }
        Ok(common)
    }

    pub(super) fn type_evidence(
        &self,
        module: usize,
        expr: ExprId,
        stack: &mut Vec<DefRef>,
    ) -> Result<Evidence, Diagnostic> {
        let arena = &self.modules[module].arena;
        let current = &arena.exprs[expr.0 as usize];
        match current.kind {
            ExprKind::Paren(inner)
            | ExprKind::Comptime(inner)
            | ExprKind::Unsafe(inner)
            | ExprKind::Block {
                tail: Some(inner), ..
            } => self.type_evidence(module, inner, stack),
            ExprKind::Return(_) | ExprKind::Break(_) | ExprKind::Continue => {
                Ok(Evidence::Fixed(Ty::Never))
            }
            ExprKind::If {
                then_block,
                else_branch: Some(other),
                ..
            } => self.common_evidence(module, expr, [then_block, other].into_iter(), stack),
            ExprKind::Match { arms, .. } => self.common_evidence(
                module,
                expr,
                self.modules[module]
                    .active_match_arms(arms)
                    .map(|arm| arm.body),
                stack,
            ),
            ExprKind::Tuple(items) => {
                let parts = self.modules[module]
                    .active_exprs(items)
                    .map(|item| self.type_evidence(module, item, stack))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(if parts.is_empty() {
                    Evidence::Fixed(Ty::Unit)
                } else {
                    Evidence::Tuple(parts)
                })
            }
            ExprKind::Array(items) => {
                let items = self.modules[module].active_exprs(items);
                let count = items.clone().count();
                let item = if count == 0 {
                    Evidence::MissingElement(expr)
                } else {
                    self.common_evidence(module, expr, items, stack)?
                };
                Ok(Evidence::Array(
                    Box::new(item),
                    ArrayLength::Known(count as u64),
                ))
            }
            ExprKind::Repeat { elem, count } => {
                if let ExprKind::Literal(lit) = arena.exprs[count.0 as usize].kind
                    && let Some(n) =
                        numeric::magnitude(arena, lit).and_then(|n| u64::try_from(n).ok())
                {
                    return Ok(Evidence::Array(
                        Box::new(self.type_evidence(module, elem, stack)?),
                        ArrayLength::Known(n),
                    ));
                }
                // 非字面量长度也保留元素的未定型证据；只为取得长度沿用当前依赖链。
                Ok(Evidence::Array(
                    Box::new(self.type_evidence(module, elem, stack)?),
                    self.array_length_with_context(module, count, &BTreeMap::new(), stack)?,
                ))
            }
            _ if hint::untyped(self, module, expr) => Ok(Evidence::Integer),
            _ if hint::untyped_float(self, module, expr) => Ok(Evidence::Float),
            // 通过表达式本身所在的词法作用域找绑定，避免外层同名变量覆盖模式或块内绑定。
            _ => self
                .constant_type_scoped(module, expr, stack, &mut Vec::new(), true)
                .map(Evidence::fixed),
        }
    }
}
