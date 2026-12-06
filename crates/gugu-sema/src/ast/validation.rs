//! 物化 AST 的稠密引用校验与会话源码位置重绑。

use super::*;
use crate::{Diagnostic, SourceMap, sema_prefix::invalid};
use std::cell::RefCell;

type Result = std::result::Result<(), Vec<Diagnostic>>;

struct Context<'a> {
    lengths: [usize; 30],
    nodes: u32,
    symbols: usize,
    tokens: usize,
    source_count: usize,
    sources: Option<&'a SourceMap>,
    graph: Option<RefCell<References>>,
}

struct References {
    // 三十张表按固定顺序拼接为稠密顶点；引用边按各表的元素顺序连续写入。
    bases: [usize; 31],
    offsets: Vec<usize>,
    edges: Vec<usize>,
}

impl References {
    fn new(lengths: &[usize; 30]) -> Self {
        let mut bases = [0; 31];
        for (index, &length) in lengths.iter().enumerate() {
            bases[index + 1] = bases[index] + length;
        }
        Self {
            bases,
            offsets: vec![0],
            edges: Vec::new(),
        }
    }

    fn verify_acyclic(&self) -> Result {
        let count = self.bases[30];
        debug_assert_eq!(self.offsets.len(), count + 1);
        let mut colors = vec![0_u8; count];
        let mut stack = Vec::new();
        for root in 0..count {
            if colors[root] != 0 {
                continue;
            }
            colors[root] = 1;
            stack.push((root, self.offsets[root]));
            while let Some((node, edge)) = stack.last_mut() {
                if *edge == self.offsets[*node + 1] {
                    colors[*node] = 2;
                    stack.pop();
                    continue;
                }
                let target = self.edges[*edge];
                *edge += 1;
                match colors[target] {
                    1 => return Err(invalid("内建解析表的 AST 引用形成循环")),
                    0 => {
                        colors[target] = 1;
                        stack.push((target, self.offsets[target]));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

impl Context<'_> {
    fn references(&self, table: usize, start: usize, len: usize) -> Result {
        let Some(graph) = &self.graph else {
            return Ok(());
        };
        require(
            start
                .checked_add(len)
                .is_some_and(|end| end <= self.lengths[table]),
        )?;
        let mut graph = graph.borrow_mut();
        let start = graph.bases[table] + start;
        graph.edges.extend(start..start + len);
        Ok(())
    }

    fn node_finished(&self) {
        if let Some(graph) = &self.graph {
            let mut graph = graph.borrow_mut();
            let end = graph.edges.len();
            graph.offsets.push(end);
        }
    }
}

trait Visit {
    fn visit(&mut self, context: &Context<'_>) -> Result;
}

trait Table {
    const INDEX: usize;
}

macro_rules! tables {
    ($($ty:ty => $index:literal),* $(,)?) => {$(
        impl Table for $ty { const INDEX: usize = $index; }
    )*};
}

tables! {
    Item => 0, Expr => 1, Stmt => 2, Pat => 3, Ty => 4, Path => 5,
    FnDecl => 6, Attribute => 7, PathSegment => 8, GenericArg => 9,
    GenericParam => 10, Bound => 11, Param => 12, Field => 13, Variant => 14,
    UseItem => 15, ItemId => 16, ExprId => 17, StmtId => 18, PatId => 19,
    TyId => 20, PathId => 21, FieldExpr => 22, FieldPat => 23, MatchArm => 24,
    SelectArm => 25, AsmOperand => 26, FStringPart => 27, Symbol => 28, u32 => 29,
}

fn require(condition: bool) -> Result {
    condition
        .then_some(())
        .ok_or_else(|| invalid("内建解析表含无效的 AST 引用或源码位置"))
}

impl AstArena {
    /// 解码时一次性校验全部稠密引用与引用图；不沿 Rust 调用栈递归遍历 AST。
    pub fn validate_structure(
        &mut self,
        file: &AstFile,
        symbols: usize,
        tokens: usize,
        source_count: usize,
    ) -> Result {
        let lengths = self.lengths();
        let context = Context {
            lengths,
            nodes: self.next_node,
            symbols,
            tokens,
            source_count,
            sources: None,
            graph: Some(RefCell::new(References::new(&lengths))),
        };
        require(lengths.iter().all(|&length| u32::try_from(length).is_ok()))?;
        file.clone().visit(&context)?;
        context
            .graph
            .as_ref()
            .expect("结构校验收集引用")
            .borrow_mut()
            .edges
            .clear();
        self.visit_tables(&context)?;
        context
            .graph
            .as_ref()
            .expect("结构校验收集引用")
            .borrow()
            .verify_acyclic()
    }

    /// 结构已验证的缓存对象仅遍历 Span；不重新构造引用图或扫描 token。
    pub fn rebind_spans(&mut self, sources: &SourceMap) -> Result {
        let context = Context {
            lengths: [0; 30],
            nodes: 0,
            symbols: 0,
            tokens: 0,
            source_count: 0,
            sources: Some(sources),
            graph: None,
        };
        self.visit_tables(&context)
    }

    fn lengths(&self) -> [usize; 30] {
        [
            self.items.len(),
            self.exprs.len(),
            self.stmts.len(),
            self.pats.len(),
            self.tys.len(),
            self.paths.len(),
            self.fns.len(),
            self.attrs.len(),
            self.segments.len(),
            self.generic_args.len(),
            self.generic_params.len(),
            self.bounds.len(),
            self.params.len(),
            self.fields.len(),
            self.variants.len(),
            self.use_items.len(),
            self.item_ids.len(),
            self.expr_ids.len(),
            self.stmt_ids.len(),
            self.pat_ids.len(),
            self.ty_ids.len(),
            self.path_ids.len(),
            self.field_exprs.len(),
            self.field_pats.len(),
            self.match_arms.len(),
            self.select_arms.len(),
            self.asm_operands.len(),
            self.fstring_parts.len(),
            self.symbols.len(),
            self.int_limbs.len(),
        ]
    }

    fn visit_tables(&mut self, context: &Context<'_>) -> Result {
        macro_rules! visit_tables {
            ($($field:ident),* $(,)?) => {$(
                for value in &mut self.$field {
                    value.visit(context)?;
                    context.node_finished();
                }
            )*};
        }
        visit_tables! {
            items, exprs, stmts, pats, tys, paths, fns, attrs, segments, generic_args,
            generic_params, bounds, params, fields, variants, use_items, item_ids, expr_ids,
            stmt_ids, pat_ids, ty_ids, path_ids, field_exprs, field_pats, match_arms,
            select_arms, asm_operands, fstring_parts, symbols, int_limbs,
        }
        Ok(())
    }
}

impl<T: Visit> Visit for Vec<T> {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        for value in self {
            value.visit(context)?;
        }
        Ok(())
    }
}

impl<T: Visit> Visit for Option<T> {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        if let Some(value) = self {
            value.visit(context)?;
        }
        Ok(())
    }
}

impl<T: Table> Visit for AstRange<T> {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        context.references(T::INDEX, self.start as usize, self.len as usize)
    }
}

impl Visit for Span {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        if let Some(sources) = context.sources {
            *self = sources
                .restore_span(self)
                .map_err(|_| invalid("内建解析表的 Span 超出源码或展开范围"))?;
        } else {
            require(self.file().index() < context.source_count)?;
        }
        Ok(())
    }
}

impl Visit for SourceFileId {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        require(context.graph.is_none() || self.index() < context.source_count)
    }
}

impl Visit for AstNodeId {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        self.file.visit(context)?;
        require(context.graph.is_none() || self.local < context.nodes)
    }
}

impl Visit for Symbol {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        require(context.graph.is_none() || self.index() < context.symbols)
    }
}

macro_rules! ids {
    ($($ty:ty => $index:literal),* $(,)?) => {$(
        impl Visit for $ty {
            fn visit(&mut self, context: &Context<'_>) -> Result {
                context.references($index, self.0 as usize, 1)
            }
        }
    )*};
}
ids! { ItemId => 0, ExprId => 1, StmtId => 2, PatId => 3, TyId => 4, PathId => 5, FnId => 6 }

macro_rules! plain {
    ($($ty:ty),* $(,)?) => {$(
        impl Visit for $ty {
            fn visit(&mut self, _: &Context<'_>) -> Result { Ok(()) }
        }
    )*};
}
plain! { bool, u8, u32, i32, char, Visibility, UnOp, BinOp, AssignOp, IntrinsicKind }

macro_rules! fields {
    ($ty:ty { $($field:ident),* $(,)? }) => {
        impl Visit for $ty {
            fn visit(&mut self, context: &Context<'_>) -> Result {
                // 穷尽解构使新增字段必须显式加入持久 AST 校验。
                let Self { $($field),* } = self;
                $( $field.visit(context)?; )*
                Ok(())
            }
        }
    };
}

fields!(Attribute { id, span, kind });
fields!(PathSegment {
    name,
    span,
    colon,
    args
});
impl Visit for Path {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        let Self { id, span, segments } = self;
        require(context.graph.is_none() || segments.len != 0)?;
        id.visit(context)?;
        span.visit(context)?;
        segments.visit(context)
    }
}
fields!(GenericParam { id, span, kind });
fields!(Bound { id, span, kind });
fields!(Param {
    attributes,
    id,
    span,
    comptime,
    variadic,
    variadic_name,
    variadic_name_span,
    pat,
    ty
});
fields!(FnDecl {
    id,
    span,
    unsafety,
    name,
    name_span,
    generics,
    params,
    return_ty,
    body,
    extern_abi,
    extern_import
});
fields!(Field {
    id,
    span,
    attributes,
    visibility,
    name,
    name_span,
    ty
});
fields!(Variant {
    id,
    span,
    attributes,
    name,
    name_span,
    kind,
    discriminant
});
fields!(UseItem {
    attributes,
    name,
    alias,
    span
});
fields!(Item {
    id,
    span,
    attributes,
    visibility,
    name,
    name_span,
    kind
});
fields!(FieldExpr {
    attributes,
    name,
    span,
    value
});
fields!(MatchArm {
    attributes,
    id,
    span,
    pat,
    guard,
    body
});
fields!(SelectArm {
    attributes,
    id,
    span,
    kind
});
fields!(AsmOperand { span, kind });
fields!(Expr {
    id,
    span,
    attributes,
    kind
});
fields!(Stmt {
    attributes,
    id,
    span,
    kind
});
fields!(RestPat { name, span });
fields!(FieldPat { name, span, pat });
fields!(Pat { id, span, kind });
fields!(Ty { id, span, kind });
fields!(AstFile {
    source,
    inner_attributes,
    items,
    eof_span
});

macro_rules! variants {
    ($ty:ty { $($variant:ident $( { $($field:ident),* } )? $( ( $value:ident ) )? ),* $(,)? }) => {
        impl Visit for $ty {
            fn visit(&mut self, context: &Context<'_>) -> Result {
                match self {
                    $(Self::$variant $({ $($field),* })? $(($value))? => {
                        $($( $field.visit(context)?; )*)?
                        $( $value.visit(context)?; )?
                    })*
                }
                Ok(())
            }
        }
    };
}

variants!(GenericArg { Type(ty), Expr(expr) });
variants!(GenericParamKind { Type { name, name_span, bounds, pack }, Comptime { name, name_span, ty } });
variants!(BoundKind { Path(path), Fn { params, ret } });
variants!(FnBody { Block(body), Eq(body), None });
variants!(VariantKind { Unit, Tuple(fields), Struct(fields) });
variants!(StructBody { Newtype(field), Record(fields) });
variants!(UseTreeKind { Path { path, alias }, Brace { path, items } });
variants!(ItemKind {
    Use(tree), Function(function), Struct { generics, body }, Enum { generics, variants },
    Union { generics, fields }, TypeAlias { generics, ty }, Const { ty, value }, Static { ty, value },
    Trait { unsafety, generics, items }, Impl { negative, unsafety, generics, self_ty, trait_ty, items },
    ExternBlock { abi, items }, GlobalAsm { template }, SourceMacro { body }, Error,
});
variants!(LitKind {
    Int { radix, limbs }, Float { digits, exp10 }, Bool(value), Char { value, text },
    ByteChar { value, text }, String { text }, ByteString { text }, CString { text }, RawString { text },
});
variants!(IndexKind { Expr(expr), Range { start, end } });
variants!(SelectArmKind {
    Send { chan, payload, body }, Recv { pat, chan, body }, Wait { pat, join, body }, Default { body }, Error,
});
variants!(AsmOperandKind { In { reg, expr }, Out { reg, place }, Lateout { reg, place }, Clobber { regs } });
variants!(FStringPart { Text { text, span }, Interp { span, expr, spec } });
variants!(ExprKind {
    Path(path), Literal(literal), Paren(expr), TypeCallee(ty), Tuple(exprs), Array(exprs),
    Repeat { elem, count }, Struct { path, fields }, Block { stmts, tail }, If { cond, then_block, else_branch },
    Match { scrutinee, arms }, Loop(body), While { cond, body }, For { pat, iter, body }, Try(body),
    Select { arms }, Async(body), Closure(function), Call { callee, type_args, args }, TypeApp { base, args },
    Field { base, name }, TupleField { base, index }, Index { base, index }, TryOp(expr), Unary { op, expr },
    Binary { op, lhs, rhs }, Range { start, end }, Unsafe(body), Comptime(body), SourceMacro { body },
    Intrinsic { kind, tys, args, field }, Asm { template, operands }, Return(expr), Break(expr),
    Continue, FString { parts }, Error,
});
variants!(StmtKind {
    Static { name, ty, value }, Let { pat, ty, init, else_block }, Assign { op, place, value },
    Defer { ret, body }, Yield, Expr { expr, discarded }, SourceMacro { body },
});
variants!(PatKind {
    Wildcard, Ident(name), Literal(literal), NegativeLiteral(literal), Ref(pat), Range { start, end },
    Tuple(pats), Array { prefix, rest, suffix }, Struct { path, fields, rest }, Constructor { path, fields },
    Or(pats), At { name, name_span, pat }, SourceMacro { body }, Error,
});
variants!(TyKind {
    Never, Infer, Path(path), Tuple(tys), Array { elem, len }, Slice(ty), Ref(ty), Ptr(ty),
    Fn { params, ret }, Dyn(paths), Impl(bounds), Chan(args), SourceMacro { body }, Error,
});

impl Visit for AttrKind {
    fn visit(&mut self, context: &Context<'_>) -> Result {
        if context.graph.is_none() {
            return Ok(());
        }
        match *self {
            Self::Outer {
                token_open,
                token_close,
            }
            | Self::Inner {
                token_open,
                token_close,
            } => require(
                u64::from(token_open) + 1 < u64::from(token_close)
                    && (token_close as usize) < context.tokens,
            ),
            Self::Doc { start, end } | Self::InnerDoc { start, end } => require(start <= end),
        }
    }
}
