//! 类型形成时只求当前请求的约束；值级求值复用完整检查结果，不重复推断局部绑定。
use super::{Checker, DefRef, ExprId, ExprKind, ItemKind, Model, StmtKind, TargetName, Ty};
use crate::semantics::{
    CheckedBody,
    comptime::{
        EarlyConstTable,
        eval::{ConstantValue, shift::Width},
    },
    model::ArrayLength,
};
use crate::{Diagnostic, DiagnosticCode, Span, ast::LitKind};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Request {
    Item(DefRef),
    Expression(usize, u32),
}

#[derive(Default)]
struct Pending {
    visiting: HashMap<Request, Vec<DefRef>>,
    initializers: HashMap<(usize, u32), DefRef>,
    inferred: BTreeMap<(usize, u32), Ty>,
    complete: HashSet<Request>,
    widths: BTreeMap<(usize, u32), NumericWidth>,
    inference_sites: HashMap<usize, Vec<Span>>,
}

impl Pending {
    // 局部绑定的后续用法和聚合中的浮点字面量都可能依赖周围约束。
    // 每个模块只索引一次，不能为每个长度请求反复扫描整份 AST。
    fn needs_context(&mut self, module: usize, arena: &crate::ast::AstArena, span: &Span) -> bool {
        let sites = self.inference_sites.entry(module).or_insert_with(|| {
            let bindings = arena
                .stmts
                .iter()
                .filter(|stmt| matches!(stmt.kind, StmtKind::Let { ty: None, .. }))
                .map(|stmt| stmt.span.clone());
            let literals = arena
                .exprs
                .iter()
                .filter(|expr| matches!(expr.kind, ExprKind::Literal(LitKind::Float { .. })))
                .map(|expr| expr.span.clone());
            let mut sites: Vec<_> = bindings.chain(literals).collect();
            sites.sort_unstable_by_key(Span::start);
            sites
        });
        let first = sites.partition_point(|site| site.start() < span.start());
        sites[first..]
            .iter()
            .take_while(|site| site.start() <= span.end())
            .any(|site| span.contains(site))
    }
}

#[derive(Default)]
pub(in crate::semantics) struct ConstantTypes {
    forming: Option<(TargetName, RefCell<Pending>)>,
    resolved: Vec<Vec<Option<NumericWidth>>>,
    inferred: BTreeMap<(usize, u32), Ty>,
    shapes: RefCell<BTreeMap<(usize, u32), i128>>,
}

#[derive(Clone, Copy)]
enum NumericWidth {
    Integer(Width),
    Float(u16),
}

fn width(ty: &Ty) -> Option<NumericWidth> {
    match *ty {
        Ty::Int { signed, bits } => Some(NumericWidth::Integer(Width { signed, bits })),
        Ty::Float(bits) => Some(NumericWidth::Float(bits)),
        _ => None,
    }
}

impl ConstantTypes {
    pub(in crate::semantics) fn begin(
        &mut self,
        target: TargetName,
        modules: &[crate::ParsedModule],
    ) {
        // 只索引正在编译的模块常量，不把关联项或未启用的初始化器当成独立声明。
        let mut pending = Pending::default();
        for (module, parsed) in modules.iter().enumerate() {
            for &item in parsed.file.items.as_slice(&parsed.arena.item_ids) {
                if parsed.configured.item_active(item)
                    && let ItemKind::Const {
                        ty: None,
                        value: Some(value),
                    } = parsed.arena.items[item.0 as usize].kind
                {
                    pending
                        .initializers
                        .insert((module, value.0), DefRef { module, item });
                }
            }
        }
        self.forming = Some((target, RefCell::new(pending)));
    }

    // 现算和恢复缓存都只从已检查的表达式表建立同一份按 AST 编号索引的位宽。
    pub(in crate::semantics) fn finish<'a>(
        &mut self,
        bodies: impl IntoIterator<Item = &'a CheckedBody>,
    ) {
        let Some((_, requests)) = self.forming.take() else {
            return;
        };
        // 丢弃临时请求得到的类型；现算和缓存命中都以最终 CheckedBody 为准。
        let roots: HashMap<_, _> = requests
            .into_inner()
            .initializers
            .into_iter()
            .map(|((_, expr), def)| (def, expr))
            .collect();
        for body in bodies {
            let module = body.definition.module;
            let root = roots.get(&body.definition).copied();
            for (id, ty) in &body.expressions {
                if root == Some(id.0) {
                    self.inferred.insert((module, id.0), ty.clone());
                }
                let Some(width) = width(ty) else { continue };
                if self.resolved.len() <= module {
                    self.resolved.resize_with(module + 1, Vec::new);
                }
                let row = &mut self.resolved[module];
                let index = id.0 as usize;
                if row.len() <= index {
                    row.resize(index + 1, None);
                }
                row[index] = Some(width);
            }
        }
    }

    pub(in crate::semantics) fn get(&self, module: usize, id: ExprId) -> Option<Ty> {
        let width = match &self.forming {
            Some((_, requests)) => *requests.borrow().widths.get(&(module, id.0))?,
            None => self
                .resolved
                .get(module)?
                .get(id.0 as usize)
                .copied()
                .flatten()?,
        };
        Some(match width {
            NumericWidth::Integer(Width { signed, bits }) => Ty::Int { signed, bits },
            NumericWidth::Float(bits) => Ty::Float(bits),
        })
    }

    pub(in crate::semantics) fn shape(&self, module: usize, expr: ExprId) -> Option<i128> {
        self.shapes.borrow().get(&(module, expr.0)).copied()
    }

    pub(in crate::semantics) fn remember(&self, module: usize, expr: ExprId, value: i128) {
        if self.forming.is_some() {
            self.shapes.borrow_mut().insert((module, expr.0), value);
        }
    }

    pub(in crate::semantics) fn restore_shapes(&mut self, table: &EarlyConstTable) {
        let shapes = self.shapes.get_mut();
        for entry in &table.constants {
            if entry.key.expr != u32::MAX
                && let ConstantValue::Int(n) = entry.value
            {
                shapes.insert((entry.key.module as usize, entry.key.expr), n);
            }
        }
    }

    pub(in crate::semantics) fn shapes(&self) -> BTreeMap<(usize, u32), i128> {
        self.shapes.borrow().clone()
    }

    pub(in crate::semantics) fn hash(&self, hash: &mut blake3::Hasher) {
        hash.update(&crate::canonical::to_vec(&self.inferred).expect("已推断的常量类型可编码"));
        for (module, row) in self.resolved.iter().enumerate() {
            for (index, width) in row.iter().enumerate() {
                if let Some(width) = width {
                    hash.update(&(module as u64).to_le_bytes());
                    hash.update(&(index as u64).to_le_bytes());
                    let (kind, bits) = match *width {
                        NumericWidth::Integer(Width { signed, bits }) => (u8::from(signed), bits),
                        NumericWidth::Float(bits) => (2, bits),
                    };
                    hash.update(&[kind]);
                    hash.update(&bits.to_le_bytes());
                }
            }
        }
    }
}

impl Model<'_> {
    // 只读初始化表达式收敛后的结果，不能把函数声明中的 T 或 n 直接当成调用结果。
    pub(in crate::semantics) fn inferred_constant_type(
        &self,
        module: usize,
        expr: ExprId,
        inputs: &[DefRef],
    ) -> Result<Option<Ty>, Diagnostic> {
        let key = (module, expr.0);
        let Some((_, requests)) = &self.constant_types.forming else {
            return Ok(self.constant_types.inferred.get(&key).cloned());
        };
        let Some(def) = requests.borrow().initializers.get(&key).copied() else {
            return Ok(None);
        };
        if let Err(error) = self.require_constant_item(def, inputs) {
            // 普通值路径只预查成功的类型；失败时沿用语法恢复，让声明自身报告约束错误。
            // 形成长度和嵌套请求则必须保留失败，不能发布未完成的推断。
            if inputs.is_empty() && requests.borrow().visiting.is_empty() {
                return Ok(None);
            }
            return Err(error);
        }
        Ok(requests.borrow().inferred.get(&key).cloned())
    }

    pub(in crate::semantics) fn require_constant_item(
        &self,
        def: DefRef,
        inputs: &[DefRef],
    ) -> Result<(), Diagnostic> {
        self.request_types(Request::Item(def), inputs)
    }

    pub(in crate::semantics) fn require_constant_expression(
        &self,
        module: usize,
        id: ExprId,
        inputs: &[DefRef],
    ) -> Result<(), Diagnostic> {
        if self.constant_types.forming.is_none() {
            return Ok(());
        }
        if matches!(
            self.modules[module].arena.exprs[id.0 as usize].kind,
            ExprKind::Literal(_) | ExprKind::Path(_)
        ) {
            return Ok(());
        }
        self.request_types(Request::Expression(module, id.0), inputs)
    }

    // 函数体可在声明签名完全形成前只读取数组元素或 .len()，不能为推断局部
    // 整数位宽反过来求一次正在计算的长度。此符号只活在临时检查器里，不作为
    // 实参绑定或已知长度发布；常规检查仍形成并验证完整的形参类型。
    pub(in crate::semantics) fn pending_parameter_length(
        &self,
        module: usize,
        expression: ExprId,
    ) -> Option<ArrayLength> {
        let (_, requests) = self.constant_types.forming.as_ref()?;
        let pending = requests.borrow();
        if pending.visiting.is_empty() {
            return None;
        }
        let arena = &self.modules[module].arena;
        let node = &arena.exprs[expression.0 as usize];
        if matches!(node.kind, ExprKind::Literal(_))
            || !arena.params.iter().any(|param| {
                param
                    .ty
                    .is_some_and(|ty| arena.tys[ty.0 as usize].span.contains(&node.span))
            })
        {
            return None;
        }
        let required = |path| {
            self.resolve(module, &self.path(module, path))
                .is_ok_and(|def| {
                    pending.visiting.contains_key(&Request::Item(def))
                        || pending
                            .visiting
                            .values()
                            .any(|inputs| inputs.contains(&def))
                })
        };
        let deferred = match node.kind {
            ExprKind::Path(path) => required(path),
            _ => arena.exprs.iter().any(|expr| {
                node.span.contains(&expr.span)
                    && matches!(expr.kind, ExprKind::Path(path) if required(path))
            }),
        };
        deferred.then(|| ArrayLength::Param(format!("$pending-length:{module}:{}", expression.0)))
    }

    fn request_types(&self, request: Request, inputs: &[DefRef]) -> Result<(), Diagnostic> {
        let Some((target, requests)) = &self.constant_types.forming else {
            return Ok(());
        };
        let (module, span) = match request {
            Request::Item(def) => (
                def.module,
                &self.modules[def.module].arena.items[def.item.0 as usize].span,
            ),
            Request::Expression(module, id) => {
                (module, &self.modules[module].arena.exprs[id as usize].span)
            }
        };
        {
            let mut pending = requests.borrow_mut();
            if pending.complete.contains(&request) {
                return Ok(());
            }
            // 已有签名和表达式提示足够时，不为一个常量路径顺带要求整个调用签名就绪。
            let arena = &self.modules[module].arena;
            let infer_initializer = matches!(request, Request::Item(def)
                if matches!(arena.items[def.item.0 as usize].kind,
                    ItemKind::Const { ty: None, value: Some(value) }
                        if pending.initializers.contains_key(&(module, value.0))));
            if !infer_initializer && !pending.needs_context(module, arena, span) {
                pending.complete.insert(request);
                return Ok(());
            }
            if pending.visiting.contains_key(&request) {
                return Err(Diagnostic::error(
                    DiagnosticCode::InvalidDeclaration,
                    "形成类型所需的常量存在循环依赖",
                    Some(span.clone()),
                ));
            }
            pending.visiting.insert(request, inputs.to_vec());
        }
        // 避免跨嵌套类型请求持有借用。只复用检查器收敛的结果，不发布临时值。
        let mut checker = Checker::new(self, module, *target);
        match request {
            Request::Item(def) => {
                checker.check_item(&self.modules[module].arena.items[def.item.0 as usize].kind)
            }
            Request::Expression(_, expr) => {
                checker.expression(ExprId(expr), Some(&Ty::int()));
            }
        }
        checker.finish_inference();
        let mut pending = requests.borrow_mut();
        pending.visiting.remove(&request);
        if let Some(error) = checker.errors.into_iter().next() {
            return Err(error);
        }
        if checker.vars.iter().any(Option::is_none) {
            return Err(Diagnostic::error(
                DiagnosticCode::InvalidType,
                "声明中的类型变量未能唯一收敛",
                Some(span.clone()),
            ));
        }
        for (id, ty) in checker.expressions {
            let key = (module, id.0);
            if let Some(width) = width(&ty) {
                pending.widths.insert(key, width);
            }
            if let Request::Item(def) = request
                && pending.initializers.get(&key) == Some(&def)
            {
                pending.inferred.entry(key).or_insert(ty);
            }
        }
        pending.complete.insert(request);
        Ok(())
    }
}
