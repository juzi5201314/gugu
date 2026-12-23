//! 早期 comptime evaluator 与受限脚本解释器。
//!
//! 每次求值持有独立的 `EvalState`：fuel、确定性 comptime heap 字节账本、调用链、
//! 深度上限与常量循环栈。能力调用在求值前按封闭 registry 校验执行域；未登记或
//! 域不符直接产生 `comptime-capability` 编译错误，不得用空结果继续。

use std::collections::BTreeMap;

use super::super::super::ast::{
    AssignOp, AstRange, BinOp, ExprId, ExprKind, FStringPart, FnBody, IndexKind, ItemKind, LitKind,
    PatId, PatKind, StmtId, StmtKind, UnOp,
};
use super::super::model::{ArrayLength, DefRef, Model, Ty};
use super::super::numeric;
use super::super::traits::MemberKind;
use super::registry::{self, Domain};
use crate::query::{QueryEngine, QueryKey, QueryKind};
use crate::source::{ExpansionId, SourceMap, SourceSlot, SourceSnapshot};
use crate::string;
use crate::{Diagnostic, DiagnosticCode};
mod arguments;
mod array_init;
mod assignment;
pub mod comparison;
mod conversion;
mod fields;
mod generics;
mod group;
mod hint;
mod iteration;
mod operations;
pub mod shift;
use hint::Hint;
pub use operations::{
    checked_array_index, divide as integer_divide, integer_arithmetic, integer_overflow,
    integer_panic,
};
#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod tests;

/// ParseSource query 的 schema 版本。语法判定或返回给脚本的错误位置变化时递增；
/// 源码宏展开键也依赖此版本，避免命中旧展开后跳过新版解析。
pub const PARSE_SOURCE_SCHEMA_VERSION: u32 = 9;

/// 单次求值的确定性资源边界，由 compiler profile 固定并进入编译输入。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EvalProfile {
    /// 求值步数上限。
    pub fuel: u64,
    /// comptime heap 字节上限。
    pub heap_bytes: u64,
    /// 用户函数调用与常量展开的深度上限。
    pub depth: u32,
}

impl Default for EvalProfile {
    fn default() -> Self {
        Self {
            fuel: 1_000_000,
            heap_bytes: 4 * 1024 * 1024,
            depth: 128,
        }
    }
}

/// 规范的早期常量值；离开 evaluator 前必须归一化为该表示。
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
pub enum ConstantValue {
    Unit,
    Int(i128),
    Float(u64),
    Bool(bool),
    String(String),
    Array(Vec<ConstantValue>),
    Tuple(Vec<ConstantValue>),
    Struct(BTreeMap<String, ConstantValue>),
    /// 早期类型身份，不包含当前镜像的数字编号。
    Type(Ty),
    /// `std.syntax.parse_*` 产生的已解析片段；只在 SourceExpand 域出现。
    ParsedSource(ParsedFragment),
    /// `Ok(...)` 构造值；只在 SourceExpand 域出现。
    ResultOk(Box<ConstantValue>),
    /// `Err(...)` 构造值；只在 SourceExpand 域出现。
    ResultErr(Box<ConstantValue>),
    Float32(u32),
}

impl ConstantValue {
    // 规范账本为每个聚合槽固定计 64 字节，并递归计算拥有的动态负载；不依赖宿主布局。
    fn elements_heap_bytes(values: &[Self]) -> u64 {
        values.iter().fold(0u64, |size, value| {
            size.saturating_add(64).saturating_add(value.heap_bytes())
        })
    }

    fn heap_bytes(&self) -> u64 {
        match self {
            Self::String(text) => u64::try_from(text.len()).expect("字符串长度可编码"),
            Self::ParsedSource(fragment) => {
                u64::try_from(fragment.text.len()).expect("片段长度可编码")
            }
            Self::Array(values) | Self::Tuple(values) => Self::elements_heap_bytes(values),
            Self::Struct(fields) => fields.iter().fold(0u64, |size, (name, value)| {
                size.saturating_add(64)
                    .saturating_add(u64::try_from(name.len()).expect("字段名长度可编码"))
                    .saturating_add(value.heap_bytes())
            }),
            Self::ResultOk(value) | Self::ResultErr(value) => {
                64u64.saturating_add(value.heap_bytes())
            }
            _ => 0,
        }
    }
}

// 只绑定整个数组的 rest 能保留原长度参数；其余形状需要已知的长度。
fn array_rest_length(
    length: ArrayLength,
    prefix: u32,
    suffix: u32,
    has_rest: bool,
) -> Option<ArrayLength> {
    let fixed = u64::from(prefix) + u64::from(suffix);
    if has_rest && fixed == 0 {
        return Some(length);
    }
    let count = length.known()?.checked_sub(fixed)?;
    (has_rest || count == 0).then_some(ArrayLength::Known(count))
}

/// 不透明 `ParsedSource` 的内部表示：生成文本与片段类别。
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct ParsedFragment {
    /// 片段类别（与解析入口一致）。
    pub slot: SourceSlot,
    /// 通过语法闸门的生成文本。
    pub text: String,
}

/// SourceExpand 域求值的外部上下文。
pub struct ExpandHost<'a> {
    /// query 引擎，用于 `ParseSource` 解析闸门。
    pub queries: &'a QueryEngine,
}

/// 一次源码宏脚本求值的结果与资源用量。
pub struct MacroEval {
    /// 脚本终值。
    pub value: ConstantValue,
    /// 消耗的 fuel 步数。
    pub fuel_used: u64,
    /// 记账的 comptime heap 字节。
    pub heap_used: u64,
}

/// 求值中未完成的控制流出口。
#[derive(Debug)]
enum Unwind {
    Break(ConstantValue),
    Continue,
    Return(ConstantValue),
}

#[derive(Debug)]
enum EvalError {
    Diagnostic(Diagnostic),
    Unwind(Unwind),
}

type EvalResult<T> = Result<T, EvalError>;

impl From<Diagnostic> for EvalError {
    fn from(error: Diagnostic) -> Self {
        Self::Diagnostic(error)
    }
}

impl EvalError {
    fn diagnostic(self, span: &crate::Span) -> Diagnostic {
        match self {
            Self::Diagnostic(error) => error,
            Self::Unwind(_) => Diagnostic::error(
                DiagnosticCode::InvalidExpression,
                "comptime 控制流出口超出所属函数或循环",
                Some(span.clone()),
            ),
        }
    }
}

/// 一次 comptime 求值的独立状态。
pub(super) struct EvalState<'a> {
    domain: Domain,
    profile: EvalProfile,
    fuel: u64,
    heap: u64,
    depth: u32,
    calls: Vec<String>,
    const_stack: Vec<DefRef>,
    frames: Vec<Vec<(String, ConstantValue)>>,
    arithmetic_widths: BTreeMap<(usize, u32, u32), shift::Width>,
    /// 函数与常量初始化只访问自身词法帧，不可读取调用者局部槽。
    frame_bases: Vec<usize>,
    const_arguments: Vec<BTreeMap<String, Option<ConstantValue>>>,
    runtime_parameters: Vec<Vec<usize>>,
    masked_runtime_base: Option<usize>,
    return_ty: Option<crate::ast::TyId>,
    /// SourceExpand 域的插入上下文与 query 访问；其它域为空。
    expand: Option<ExpandState<'a>>,
    /// `embed_file` 的编译输入根；无文件系统边界的输入为空。
    embed: Option<&'a super::embed::EmbedHost>,
}

/// SourceExpand 域的求值上下文。
struct ExpandState<'a> {
    /// 当前源码宏的插入 source slot。
    slot: SourceSlot,
    /// query 引擎。
    queries: &'a QueryEngine,
}

impl<'a> EvalState<'a> {
    fn new(domain: Domain, profile: EvalProfile) -> Self {
        Self {
            domain,
            profile,
            fuel: profile.fuel,
            heap: 0,
            depth: 0,
            calls: Vec::new(),
            const_stack: Vec::new(),
            frames: Vec::new(),
            arithmetic_widths: BTreeMap::new(),
            frame_bases: Vec::new(),
            const_arguments: Vec::new(),
            runtime_parameters: Vec::new(),
            masked_runtime_base: None,
            return_ty: None,
            expand: None,
            embed: None,
        }
    }

    fn source_expand(
        domain: Domain,
        profile: EvalProfile,
        slot: SourceSlot,
        host: &ExpandHost<'a>,
    ) -> Self {
        let queries = host.queries;
        let mut state = Self::new(domain, profile);
        state.expand = Some(ExpandState { slot, queries });
        state
    }

    fn step(&mut self, span: &crate::Span) -> Result<(), Diagnostic> {
        self.fuel = self
            .fuel
            .checked_sub(1)
            .ok_or_else(|| budget_error(span, &self.calls, "comptime 求值步数超过 fuel 上限"))?;
        Ok(())
    }

    fn alloc(&mut self, bytes: u64, span: &crate::Span) -> Result<(), Diagnostic> {
        self.heap = self
            .heap
            .checked_add(bytes)
            .ok_or_else(|| budget_error(span, &self.calls, "comptime heap 账本溢出"))?;
        if self.heap > self.profile.heap_bytes {
            return Err(budget_error(
                span,
                &self.calls,
                "comptime heap 分配超过字节上限",
            ));
        }
        Ok(())
    }

    fn enter(&mut self, name: &str, span: &crate::Span) -> Result<(), Diagnostic> {
        self.depth += 1;
        if self.depth > self.profile.depth {
            return Err(budget_error(span, &self.calls, "comptime 求值深度超过上限"));
        }
        self.calls.push(name.to_owned());
        self.frame_bases.push(self.frames.len());
        self.frames.push(Vec::new());
        self.const_arguments.push(BTreeMap::new());
        self.runtime_parameters.push(Vec::new());
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
        self.calls.pop();
        self.frames.pop();
        self.frame_bases.pop();
        self.const_arguments.pop();
        self.runtime_parameters.pop();
    }

    fn bind(&mut self, name: String, value: ConstantValue) {
        self.frames
            .last_mut()
            .expect("局部帧随 enter/leave 配对")
            .push((name, value));
    }

    fn lookup(
        &mut self,
        name: &str,
        span: &crate::Span,
    ) -> Result<Option<ConstantValue>, Diagnostic> {
        let Some((frame, slot)) = self.slot(name) else {
            if self
                .const_arguments
                .last()
                .is_some_and(|arguments| matches!(arguments.get(name), Some(None)))
            {
                return Err(capability_error(
                    span,
                    "早期求值 const 泛型调用需要显式 ::[...] const 实参".to_owned(),
                ));
            }
            return Ok(None);
        };
        self.alloc(self.frames[frame][slot].1.heap_bytes(), span)?;
        Ok(Some(self.frames[frame][slot].1.clone()))
    }

    fn slot(&self, name: &str) -> Option<(usize, usize)> {
        let base = self.frame_bases.last().copied().unwrap_or(0);
        let excluded = self
            .runtime_parameters
            .last()
            .filter(|_| self.masked_runtime_base == Some(base));
        self.frames[base..]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(frame, values)| {
                values
                    .iter()
                    .enumerate()
                    .rfind(|(slot, (bound, _))| {
                        bound == name
                            && (frame != 0 || !excluded.is_some_and(|slots| slots.contains(slot)))
                    })
                    .map(|(slot, _)| (base + frame, slot))
            })
    }

    // 失败只撤销本次模式追加的名字，不撤销初始化器对外层槽的写入。
    fn try_bind(&mut self, bind: impl FnOnce(&mut Self) -> EvalResult<bool>) -> EvalResult<bool> {
        let saved = self.frames.last().expect("模式绑定帧").len();
        let result = bind(self);
        if !matches!(result, Ok(true)) {
            self.frames.last_mut().expect("模式绑定帧").truncate(saved);
        }
        result
    }

    fn with_scope<T, E>(&mut self, run: impl FnOnce(&mut Self) -> Result<T, E>) -> Result<T, E> {
        self.frames.push(Vec::new());
        let result = run(self);
        self.frames.pop();
        result
    }
}

fn budget_error(span: &crate::Span, calls: &[String], reason: &str) -> Diagnostic {
    let chain = if calls.is_empty() {
        String::new()
    } else {
        format!("，调用链：{}", calls.join(" -> "))
    };
    Diagnostic::error(
        DiagnosticCode::ComptimeBudget,
        format!("{reason}{chain}"),
        Some(span.clone()),
    )
}

fn capability_error(span: &crate::Span, message: String) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::ComptimeCapability,
        message,
        Some(span.clone()),
    )
}

impl Model<'_> {
    pub(super) fn eval_profile(&self) -> EvalProfile {
        self.eval_profile
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_eval_profile(&mut self, profile: EvalProfile) {
        self.eval_profile = profile;
    }

    pub fn constant_type(&self, module: usize, expr: ExprId) -> Result<Ty, Diagnostic> {
        self.constant_type_inner(module, expr, &mut Vec::new())
    }

    fn constant_receiver_definition(
        &self,
        module: usize,
        segments: &[&str],
    ) -> Option<(DefRef, usize)> {
        for end in (1..=segments.len()).rev() {
            let Ok(def) = self.resolve(module, &segments[..end]) else {
                continue;
            };
            if matches!(
                self.modules[def.module].arena.items[def.item.0 as usize].kind,
                ItemKind::Const { .. }
            ) {
                return Some((def, end));
            }
        }
        None
    }

    pub(super) fn constant_type_inner(
        &self,
        module: usize,
        expr: ExprId,
        stack: &mut Vec<DefRef>,
    ) -> Result<Ty, Diagnostic> {
        if let Some(ty) = self.inferred_constant_type(module, expr, stack)? {
            return Ok(ty);
        }
        self.constant_type_scoped(module, expr, stack, &mut Vec::new(), false)
    }

    // 阶段扫描不持有求值帧，必须从词法上下文恢复形参和局部绑定的类型。
    pub(super) fn phase_operand_type(
        &self,
        module: usize,
        expr: ExprId,
        const_stack: &[DefRef],
    ) -> Result<Ty, Diagnostic> {
        self.constant_type_scoped(
            module,
            expr,
            &mut const_stack.to_vec(),
            &mut Vec::new(),
            true,
        )
    }

    fn constant_type_scoped(
        &self,
        module: usize,
        expr: ExprId,
        stack: &mut Vec<DefRef>,
        locals: &mut Vec<(crate::intern::Symbol, Ty)>,
        lexical: bool,
    ) -> Result<Ty, Diagnostic> {
        let span = &self.modules[module].arena.exprs[expr.0 as usize].span;
        match self.modules[module].arena.exprs[usize::try_from(expr.0).expect("表达式下标")].kind
        {
            ExprKind::Array(_) | ExprKind::If { else_branch: Some(_), .. } | ExprKind::Match { .. } => {
                self.finish_evidence(module, self.type_evidence(module, expr, stack)?)
            }
            ExprKind::Literal(LitKind::Int { .. }) => Ok(Ty::int()),
            ExprKind::Literal(LitKind::Char { .. }) => Ok(Ty::Char),
            ExprKind::Literal(LitKind::ByteChar { .. }) => Ok(Ty::Int {
                signed: false,
                bits: 8,
            }),
            ExprKind::Literal(LitKind::Bool(_)) => Ok(Ty::Bool),
            ExprKind::Literal(LitKind::Float { .. }) => Ok(Ty::Float(64)),
            ExprKind::Literal(LitKind::String { .. } | LitKind::RawString { .. }) | ExprKind::FString { .. } => Ok(Ty::String),
            ExprKind::Paren(inner) | ExprKind::Unary { expr: inner, .. } => {
                self.constant_type_scoped(module, inner, stack, locals, lexical)
            }
            ExprKind::Binary { lhs, rhs, op } if comparison::is_comparison(op) => {
                let operands = self.common_evidence(module, expr, [lhs, rhs].into_iter(), stack)?;
                self.finish_evidence(module, operands)?;
                Ok(Ty::Bool)
            }
            ExprKind::Binary { lhs, rhs, op } => {
                let left = self.constant_type_scoped(module, lhs, stack, locals, lexical)?;
                let right = self.constant_type_scoped(module, rhs, stack, locals, lexical)?;
                if matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!((&left, &right), (Ty::Int { .. }, Ty::Int { .. }))
                {
                    return Ok(left);
                }
                let untyped_operand = |operand| match (&left, &right) {
                    (Ty::Float(_), Ty::Float(_)) if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) => {
                        hint::untyped_float(self, module, operand)
                    }
                    (Ty::Int { .. }, Ty::Int { .. }) if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul
                        | BinOp::Div | BinOp::Rem | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor) => {
                        hint::untyped(self, module, operand)
                    }
                    _ => false,
                };
                if left == right || untyped_operand(rhs) {
                    Ok(left)
                } else if untyped_operand(lhs) {
                    Ok(right)
                } else {
                    Err(self.error_at(span, "常量操作数类型不一致"))
                }
            }
            ExprKind::Path(path) => {
                self.constant_path_type(module, expr, path, stack, locals, lexical)
            }
            ExprKind::Intrinsic {
                kind: crate::ast::IntrinsicKind::TypeId,
                ..
            } => Ok(Ty::TypeId),
            ExprKind::Intrinsic { .. } => Ok(Ty::int()),
            ExprKind::Comptime(inner) | ExprKind::Unsafe(inner) => {
                self.constant_type_scoped(module, inner, stack, locals, lexical)
            }
            ExprKind::Block { stmts, tail } => {
                let base = locals.len();
                let result = self.constant_block_type(module, stmts, tail, stack, locals, lexical);
                locals.truncate(base);
                result
            }
            ExprKind::If { then_block, else_branch: None, .. } => {
                if self.constant_type_scoped(module, then_block, stack, locals, lexical)? != Ty::Unit {
                    return Err(self.error_at(span, "常量条件分支类型不一致"));
                }
                Ok(Ty::Unit)
            }
            ExprKind::Tuple(elements) => {
                let parts = self.modules[module].active_exprs(elements)
                    .map(|item| self.constant_type_scoped(module, item, stack, locals, lexical))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(if parts.is_empty() { Ty::Unit } else { Ty::Tuple(parts) })
            }
            ExprKind::Repeat { elem, count } => {
                let element = self.constant_type_scoped(module, elem, stack, locals, lexical)?;
                // 长度求值继承当前依赖链，显式类型与函数调用也不能切断循环检测。
                Ok(Ty::Array(
                    Box::new(element),
                    self.array_length_with_context(module, count, &BTreeMap::new(), stack)?,
                ))
            }
            ExprKind::TupleField { base, index } => {
                let Ty::Tuple(elements) =
                    self.constant_type_scoped(module, base, stack, locals, lexical)?
                else {
                    return Err(self.error_at(span, "常量元组字段要求元组类型"));
                };
                elements
                    .into_iter()
                    .nth(index as usize)
                    .ok_or_else(|| self.error_at(span, "常量元组字段越界"))
            }
            ExprKind::Index { base, index } => {
                let ty = self.constant_type_scoped(module, base, stack, locals, lexical)?;
                match (ty, index) {
                    (Ty::String, IndexKind::Range { .. }) => Ok(Ty::String),
                    (Ty::Array(element, _), IndexKind::Expr(_)) => Ok(*element),
                    _ => Err(self.error_at(span, "常量索引要求数组下标或字符串范围")),
                }
            }
            ExprKind::Struct { path, .. } => self
                .constructor(module, &self.path(module, path), None)?
                .map(|(ty, _)| ty)
                .filter(|ty| matches!(ty, Ty::Named(index, _) if !self.nominal[*index].is_enum && !self.is_union(ty)))
                .ok_or_else(|| self.error_at(span, "无法形成常量类型")),
            ExprKind::Field { base, name } => {
                let base = self.constant_type_scoped(module, base, stack, locals, lexical)?;
                self.find_field(&base, self.name(module, name))
                    .map(|(_, ty, _)| ty)
                    .ok_or_else(|| self.error_at(span, "常量类型没有该字段"))
            }
            ExprKind::Call { callee, .. } => {
                if let Some(ty) = self.constant_conversion_type(module, callee, stack)? {
                    return Ok(ty);
                }
                match self.modules[module].arena.exprs[callee.0 as usize].kind {
                    ExprKind::Field { base, name } => {
                        // len 的结果类型不依赖数组长度；接收者与参数由求值路径校验。
                        if self.name(module, name) == "len" {
                            return Ok(Ty::int());
                        }
                        let receiver =
                            self.constant_type_scoped(module, base, stack, locals, lexical)?;
                        if receiver != Ty::TypeId {
                            return Err(self.error_at(span, "无法形成常量调用类型"));
                        }
                        match self.name(module, name) {
                            "name" => Ok(Ty::String),
                            "as_int" => Ok(Ty::int()),
                            _ => Err(self.error_at(span, "未知 TypeId 方法")),
                        }
                    }
                    ExprKind::Path(path) => {
                        let segments = self.path(module, path);
                        if self.canonical_item_path(module, &segments).as_deref()
                            == Some("std.mem.embed_file")
                        {
                            let byte = Ty::Int {
                                signed: false,
                                bits: 8,
                            };
                            let ConstantValue::Array(bytes) = self.eval_early_const_with_context(
                                module,
                                expr,
                                &Ty::Slice(Box::new(byte.clone())),
                                &BTreeMap::new(),
                                stack,
                            )?
                            else {
                                return Err(self.error_at(span, "embed_file 求值结果不是 [byte]"));
                            };
                            return Ok(Ty::Array(
                                Box::new(byte),
                                ArrayLength::Known(bytes.len() as u64),
                            ));
                        }
                        if let Some(method @ ("name" | "as_int")) = segments.last().copied()
                            && self.type_id_method_path(module, callee, path, stack, locals, lexical)
                        {
                            return Ok(if method == "name" { Ty::String } else { Ty::int() });
                        }
                        if segments.len() >= 2
                            && segments[segments.len() - 1] == "len"
                            && (self
                                .local_root_type(module, callee, path, stack, locals, lexical)?
                                .is_some()
                                || self
                                .constant_receiver_definition(
                                    module,
                                    &segments[..segments.len() - 1],
                                )
                                .is_some())
                        {
                            return Ok(Ty::int());
                        }
                        let def = self.resolve(module, &segments).map_err(|error| {
                            Diagnostic::error(
                                error.code(),
                                error.message(),
                                Some(
                                    self.modules[module].arena.paths[path.0 as usize]
                                        .span
                                        .clone(),
                                ),
                            )
                        })?;
                        let signature = self.value_type_at(
                            def,
                            &self.modules[module].arena.paths[path.0 as usize].span,
                        )?;
                        Ok(signature
                            .signature()
                            .ok_or_else(|| self.error_at(span, "常量函数没有签名"))?
                            .1
                            .clone())
                    }
                    _ => Err(self.error_at(span, "无法形成常量调用类型")),
                }
            }
            _ => Err(self.error_at(span, "无法形成常量类型")),
        }
    }

    fn constant_block_type(
        &self,
        module: usize,
        stmts: AstRange<StmtId>,
        tail: Option<ExprId>,
        stack: &mut Vec<DefRef>,
        locals: &mut Vec<(crate::intern::Symbol, Ty)>,
        lexical: bool,
    ) -> Result<Ty, Diagnostic> {
        let arena = &self.modules[module].arena;
        for statement in self.modules[module].active_statements(stmts) {
            let statement = &arena.stmts[statement.0 as usize];
            if let StmtKind::Let { pat, ty, init, .. } = statement.kind {
                let ty = match (ty, init) {
                    (Some(ty), _) => self.form_with_context(module, ty, stack)?,
                    (None, Some(init)) => {
                        self.constant_type_scoped(module, init, stack, locals, lexical)?
                    }
                    (None, None) => {
                        return Err(self.error_at(&statement.span, "常量局部绑定缺少类型或初始值"));
                    }
                };
                self.bind_constant_type(module, pat, ty, locals)?;
            }
        }
        tail.map(|tail| self.constant_type_scoped(module, tail, stack, locals, lexical))
            .transpose()
            .map(|ty| ty.unwrap_or(Ty::Unit))
    }

    fn bind_constant_type(
        &self,
        module: usize,
        pattern: PatId,
        ty: Ty,
        locals: &mut Vec<(crate::intern::Symbol, Ty)>,
    ) -> Result<(), Diagnostic> {
        let arena = &self.modules[module].arena;
        let pattern = &arena.pats[pattern.0 as usize];
        match (&pattern.kind, ty) {
            (
                PatKind::Wildcard
                | PatKind::Literal(_)
                | PatKind::NegativeLiteral(_)
                | PatKind::Range { .. },
                _,
            ) => Ok(()),
            (PatKind::At { name, pat, .. }, ty) => {
                locals.push((*name, ty.clone()));
                self.bind_constant_type(module, *pat, ty, locals)
            }
            (PatKind::Or(parts), ty) => {
                // 类型检查保证每个备选模式引入相同的绑定。
                let first = parts
                    .as_slice(&arena.pat_ids)
                    .first()
                    .ok_or_else(|| self.error_at(&pattern.span, "常量模式缺少备选项"))?;
                self.bind_constant_type(module, *first, ty, locals)
            }
            (PatKind::Ident(name), ty) => {
                locals.push((*name, ty));
                Ok(())
            }
            (PatKind::Tuple(patterns), Ty::Unit) if patterns.len == 0 => Ok(()),
            (PatKind::Tuple(patterns), Ty::Tuple(elements))
                if patterns.len as usize == elements.len() =>
            {
                for (&pattern, ty) in patterns.as_slice(&arena.pat_ids).iter().zip(elements) {
                    self.bind_constant_type(module, pattern, ty, locals)?;
                }
                Ok(())
            }
            (
                PatKind::Array {
                    prefix,
                    rest,
                    suffix,
                },
                Ty::Array(element, length),
            ) => {
                let remaining =
                    array_rest_length(length, prefix.len, suffix.len, rest.is_some())
                        .ok_or_else(|| self.error_at(&pattern.span, "常量数组模式长度不符"))?;
                for &part in prefix
                    .as_slice(&arena.pat_ids)
                    .iter()
                    .chain(suffix.as_slice(&arena.pat_ids))
                {
                    self.bind_constant_type(module, part, (*element).clone(), locals)?;
                }
                if let Some(name) = rest.as_ref().and_then(|item| item.name) {
                    locals.push((name, Ty::Array(element, remaining)));
                }
                Ok(())
            }
            _ => Err(self.error_at(&pattern.span, "常量局部模式与类型不匹配")),
        }
    }

    pub fn constant_int(&self, module: usize, expression: ExprId) -> Result<i128, Diagnostic> {
        self.constant_int_with_context(module, expression, &[])
    }

    pub(in super::super) fn constant_int_with_context(
        &self,
        module: usize,
        expression: ExprId,
        const_stack: &[DefRef],
    ) -> Result<i128, Diagnostic> {
        match self.eval_early_const_raw_with_context(
            module,
            expression,
            &Ty::int(),
            &BTreeMap::new(),
            const_stack,
        )? {
            ConstantValue::Int(value) => Ok(value),
            _ => Err(self.error_at(
                &self.modules[module].arena.exprs[expression.0 as usize].span,
                "需要整数常量",
            )),
        }
    }

    pub(in super::super) fn constant_value(
        &self,
        module: usize,
        expression: ExprId,
        ty: &Ty,
    ) -> Result<ConstantValue, Diagnostic> {
        self.eval_early_const(module, expression, ty)
    }

    /// 以独立的 `EvalState` 在早期域求值一个常量表达式。
    pub fn eval_early_const(
        &self,
        module: usize,
        expression: ExprId,
        ty: &Ty,
    ) -> Result<ConstantValue, Diagnostic> {
        self.eval_early_const_with_bindings(module, expression, ty, &BTreeMap::new())
    }

    pub fn eval_early_const_with_bindings(
        &self,
        module: usize,
        expression: ExprId,
        ty: &Ty,
        bindings: &BTreeMap<String, Option<ConstantValue>>,
    ) -> Result<ConstantValue, Diagnostic> {
        self.eval_early_const_with_context(module, expression, ty, bindings, &[])
    }

    fn eval_early_const_with_context(
        &self,
        module: usize,
        expression: ExprId,
        ty: &Ty,
        bindings: &BTreeMap<String, Option<ConstantValue>>,
        const_stack: &[DefRef],
    ) -> Result<ConstantValue, Diagnostic> {
        self.eval_early_const_raw_with_context(module, expression, ty, bindings, const_stack)
            .map(|value| in_type(value, ty))
    }

    /// 类型提示仍约束未定型的表达式，但形状/实参边界必须先检查实际值，不能隐式窄化。
    pub(in crate::semantics) fn eval_early_const_raw_with_context(
        &self,
        module: usize,
        expression: ExprId,
        ty: &Ty,
        bindings: &BTreeMap<String, Option<ConstantValue>>,
        const_stack: &[DefRef],
    ) -> Result<ConstantValue, Diagnostic> {
        if self.depends_on_late_with_stack(module, expression, const_stack) {
            return Err(Diagnostic::error(
                DiagnosticCode::LateComptime,
                "late 值不能用于早期类型、布局、泛型实参或源码宏",
                Some(
                    self.modules[module].arena.exprs[expression.0 as usize]
                        .span
                        .clone(),
                ),
            ));
        }
        // 作用域里尚未求值的局部名只是遮蔽信息，不能阻止实参块自己的局部类型收敛。
        if ty == &Ty::int() && bindings.values().all(Option::is_none) {
            self.require_constant_expression(module, expression, const_stack)?;
        }
        let mut state = EvalState::new(Domain::EARLY_CONST, self.eval_profile());
        state.embed = self.embed.as_ref();
        state.const_stack.extend_from_slice(const_stack);
        if !bindings.is_empty() {
            let span = &self.modules[module].arena.exprs[expression.0 as usize].span;
            state.enter("const argument", span)?;
            *state.const_arguments.last_mut().expect("常量环境帧") = bindings.clone();
            for (name, value) in bindings {
                if let Some(value) = value {
                    state.alloc(value.heap_bytes(), span)?;
                    state.bind(name.clone(), value.clone());
                }
            }
        }
        self.hinted_value(module, expression, &mut state, Hint::Known(ty))
            .map_err(|error| {
                error.diagnostic(&self.modules[module].arena.exprs[expression.0 as usize].span)
            })
    }

    /// 在 SourceExpand 域执行一个源码宏脚本，返回脚本终值与资源用量。
    ///
    /// 顶层 `?` 与 `return` 通过 `Unwind::Return` 传出；`break`/`continue` 属于
    /// 脚本错误。终值可以是 `ParsedSource`、`Ok(...)`/`Err(...)` 或其它
    /// 编译期值，由宏边界进一步判定。
    pub fn eval_source_macro(
        &self,
        module: usize,
        body: ExprId,
        slot: SourceSlot,
        host: &ExpandHost<'_>,
    ) -> Result<MacroEval, Diagnostic> {
        let profile = self.eval_profile();
        let mut state = EvalState::source_expand(Domain::SOURCE_EXPAND, profile, slot, host);
        state.embed = self.embed.as_ref();
        let result = self.value(module, body, &mut state);
        let fuel_used = profile.fuel - state.fuel;
        let heap_used = state.heap;
        match result {
            Ok(value) | Err(EvalError::Unwind(Unwind::Return(value))) => Ok(value),
            Err(error) => {
                Err(error.diagnostic(&self.modules[module].arena.exprs[body.0 as usize].span))
            }
        }
        .map(|value| MacroEval {
            value,
            fuel_used,
            heap_used,
        })
    }

    fn fail(&self, module: usize, expression: ExprId, message: &str) -> EvalError {
        Diagnostic::error(
            DiagnosticCode::InvalidExpression,
            message.to_owned(),
            Some(
                self.modules[module].arena.exprs[expression.0 as usize]
                    .span
                    .clone(),
            ),
        )
        .into()
    }

    fn value(
        &self,
        module: usize,
        expression: ExprId,
        state: &mut EvalState,
    ) -> EvalResult<ConstantValue> {
        self.hinted_value(module, expression, state, Hint::None)
    }

    fn hinted_value(
        &self,
        module: usize,
        expression: ExprId,
        state: &mut EvalState,
        hint: Hint<'_>,
    ) -> EvalResult<ConstantValue> {
        let arena = &self.modules[module].arena;
        let span = arena.exprs[expression.0 as usize].span.clone();
        state.step(&span)?;
        let fail = || self.fail(module, expression, "需要可求值的编译期表达式");
        let checked = match arena.exprs[expression.0 as usize].kind {
            ExprKind::Literal(LitKind::Float { .. })
            | ExprKind::Binary { .. }
            | ExprKind::Unary { .. } => self.constant_types.get(module, expression),
            _ => None,
        };
        let hint = checked.as_ref().map_or(hint, Hint::Known);
        match arena.exprs[expression.0 as usize].kind {
            ExprKind::Literal(lit) => {
                let value = self.literal_value(module, lit).ok_or_else(fail)?;
                // 先把操作数舍入到目标精度，再逐步进行浮点运算，不能等到整条表达式返回。
                if matches!(value, ConstantValue::Float(_))
                    && let Some(ty @ Ty::Float(32)) = hint.resolve(self, module, state)
                {
                    return Ok(in_type(value, &ty));
                }
                // 已确定的整数上下文与检查器共用范围判断，不能先截断字面量再做运算。
                // 未定型局部值和显式转换的实参没有目标提示，不在这里猜默认 int。
                if matches!(lit, LitKind::Int { .. })
                    && let Some(ty @ Ty::Int { .. }) = hint.resolve(self, module, state)
                    && numeric::literal_ordinal(arena, lit, false, &ty).is_none()
                {
                    return Err(self.fail(module, expression, "整数字面量超出目标类型范围"));
                }
                if let ConstantValue::String(text) = &value {
                    state.alloc(text.len() as u64, &span)?;
                }
                Ok(value)
            }
            ExprKind::Paren(inner)
            | ExprKind::Comptime(inner)
            | ExprKind::Unsafe(inner)
            | ExprKind::TypeApp { base: inner, .. } => {
                self.hinted_value(module, inner, state, hint)
            }
            ExprKind::Unary { op, expr } => {
                let negative_literal = op == UnOp::Neg
                    && matches!(
                        arena.exprs[expr.0 as usize].kind,
                        ExprKind::Literal(LitKind::Int { .. })
                    );
                if negative_literal
                    && let ExprKind::Literal(literal) = arena.exprs[expr.0 as usize].kind
                    && let Some(ty @ Ty::Int { .. }) = hint.resolve(self, module, state)
                    && numeric::literal_ordinal(arena, literal, true, &ty).is_none()
                {
                    return Err(self.fail(module, expression, "整数字面量超出目标类型范围"));
                }
                let operand_ty = if !negative_literal && matches!(op, UnOp::Neg | UnOp::BitNot) {
                    hint.unary_operand(self, module, expr, state)
                } else {
                    None
                };
                // char 也以 Int 承载值，不能据此获得整数一元运算能力。
                match (op, &operand_ty) {
                    (UnOp::Neg, Some(Ty::Int { signed: false, .. } | Ty::Char)) => {
                        return Err(self.fail(module, expression, "负号要求有符号整数或浮点数"));
                    }
                    (UnOp::BitNot, Some(Ty::Char)) => {
                        return Err(self.fail(module, expression, "一元运算符与操作数类型不兼容"));
                    }
                    _ => {}
                }
                let operand_hint = if negative_literal { Hint::None } else { hint };
                let inner = self.hinted_value(module, expr, state, operand_hint)?;
                match (op, inner) {
                    (UnOp::Not, ConstantValue::Bool(value)) => Ok(ConstantValue::Bool(!value)),
                    // 只有紧贴负号的整数字面量能以 2^127 的幅值表示 i128 最小值。
                    // 对已求出的最小值再次取负仍须检查溢出。
                    (UnOp::Neg, ConstantValue::Int(i128::MIN)) if negative_literal => {
                        Ok(ConstantValue::Int(i128::MIN))
                    }
                    (UnOp::Neg, ConstantValue::Int(value)) => {
                        if value < 0
                            && value.unsigned_abs().is_power_of_two()
                            && let Some(Ty::Int { signed: true, bits }) = operand_ty
                                .or_else(|| Hint::Operand(expr).resolve(self, module, state))
                            && value == i128::MIN >> (128 - bits)
                        {
                            return Err(integer_overflow(Some(span.clone())).into());
                        }
                        value
                            .checked_neg()
                            .map(ConstantValue::Int)
                            .ok_or_else(|| integer_overflow(Some(span.clone())).into())
                    }
                    (UnOp::BitNot, ConstantValue::Int(value)) => {
                        let value = ConstantValue::Int(!value);
                        Ok(if let Some(ty @ Ty::Int { .. }) = operand_ty {
                            in_type(value, &ty)
                        } else {
                            value
                        })
                    }
                    (UnOp::Neg, ConstantValue::Float(bits)) => {
                        Ok(ConstantValue::Float((-f64::from_bits(bits)).to_bits()))
                    }
                    (UnOp::Neg, ConstantValue::Float32(bits)) => {
                        Ok(ConstantValue::Float32((-f32::from_bits(bits)).to_bits()))
                    }
                    _ => Err(fail()),
                }
            }
            ExprKind::Binary { lhs, rhs, op } => {
                let shifting = matches!(op, BinOp::Shl | BinOp::Shr);
                let compared = comparison::is_comparison(op);
                let from_peer =
                    compared || (!shifting && matches!(hint, Hint::None | Hint::Declared(None)));
                let left_hint = if from_peer { Hint::Peer(rhs) } else { hint };
                let left = self.hinted_value(module, lhs, state, left_hint)?;
                if matches!(
                    (&left, op),
                    (ConstantValue::Bool(false), BinOp::And)
                        | (ConstantValue::Bool(true), BinOp::Or)
                ) {
                    return Ok(left);
                }
                let right_hint = if shifting {
                    Hint::None
                } else if from_peer {
                    Hint::Peer(lhs)
                } else {
                    hint
                };
                let right = self.hinted_value(module, rhs, state, right_hint)?;
                charge_concat(op, &left, &right, state, &span)?;
                self.checked_binary_value(module, [lhs, rhs], op, [left, right], state, hint)?
                    .ok_or_else(fail)
            }
            ExprKind::Path(path) => self.path_value(module, expression, path, state),
            ExprKind::Call { callee, args, .. } => {
                self.call_value(module, expression, callee, args, state)
            }
            ExprKind::Tuple(elements) => {
                let cached = std::cell::OnceCell::new();
                let hint = Hint::Group(&hint, expression, &cached);
                let elements =
                    self.hinted_values(module, elements, state, |i| Hint::Element(&hint, i))?;
                Ok(if elements.is_empty() {
                    ConstantValue::Unit
                } else {
                    ConstantValue::Tuple(elements)
                })
            }
            ExprKind::Array(elements) => {
                let cached = std::cell::OnceCell::new();
                let hint = Hint::Group(&hint, expression, &cached);
                let elements =
                    self.hinted_values(module, elements, state, |i| Hint::Element(&hint, i))?;
                Ok(ConstantValue::Array(elements))
            }
            ExprKind::Repeat { elem, count } => {
                let element = self.hinted_value(module, elem, state, Hint::Element(&hint, 0))?;
                let count = self.int_operand(module, count, state)?;
                let count = usize::try_from(count).map_err(|_| {
                    budget_error(&span, &state.calls, "comptime 数组长度超出宿主可表示范围")
                })?;
                let bytes = u64::try_from(count)
                    .expect("数组长度可编码")
                    .saturating_mul(64u64.saturating_add(element.heap_bytes()));
                state.alloc(bytes, &span)?;
                Ok(ConstantValue::Array(vec![element; count]))
            }
            ExprKind::Struct { fields, .. } => {
                let mut value = BTreeMap::new();
                for field in self.modules[module].active_field_exprs(fields) {
                    let name = self.name(module, field.name).to_owned();
                    let field_value = match field.value {
                        Some(value) => self.hinted_value(
                            module,
                            value,
                            state,
                            Hint::Field(expression, field.name),
                        )?,
                        None => match state.lookup(&name, &span)? {
                            Some(value) => value,
                            None => self.module_const(module, &[&name], &field.span, state)?,
                        },
                    };
                    state.alloc(
                        64 + u64::try_from(name.len()).expect("字段名长度可编码"),
                        &span,
                    )?;
                    value.insert(name, field_value);
                }
                Ok(ConstantValue::Struct(value))
            }
            ExprKind::Field { base, name } => {
                let base = self.value(module, base, state)?;
                match base {
                    ConstantValue::Struct(mut fields) => {
                        fields.remove(self.name(module, name)).ok_or_else(fail)
                    }
                    _ => Err(fail()),
                }
            }
            ExprKind::TupleField { base, index } => {
                let base = self.value(module, base, state)?;
                match base {
                    ConstantValue::Tuple(elements) => {
                        elements.into_iter().nth(index as usize).ok_or_else(fail)
                    }
                    _ => Err(fail()),
                }
            }
            ExprKind::Index {
                base,
                index: IndexKind::Range { start, end },
            } => {
                let ConstantValue::String(text) = self.value(module, base, state)? else {
                    return Err(fail());
                };
                // 先保留接收者，再从左到右取完两个端点；端点可能修改原绑定。
                let mut bound = |part: Option<ExprId>, default| match part {
                    Some(id) => self.int_operand(module, id, state),
                    None => Ok(default),
                };
                let start = bound(start, 0)?;
                let end = bound(end, text.len() as i128)?;
                let invalid = |reason: &str| {
                    Diagnostic::error(
                        DiagnosticCode::ComptimePanic,
                        format!("编译期求值 panic：字符串切片{reason}"),
                        Some(span.clone()),
                    )
                };
                if start < 0 || start > end || end > text.len() as i128 {
                    return Err(invalid("越界").into());
                }
                let value = text
                    .get(start as usize..end as usize)
                    .ok_or_else(|| invalid("端点不在 UTF-8 字符边界"))?;
                state.alloc(value.len() as u64, &span)?;
                Ok(ConstantValue::String(value.to_owned()))
            }
            ExprKind::Index {
                base,
                index: IndexKind::Expr(index),
            } => {
                if let Some(place) =
                    self.local_place(module, expression, state, assignment::PlaceUse::Read)?
                {
                    let bytes = place.target(state, &span)?.heap_bytes();
                    state.alloc(bytes, &span)?;
                    return Ok(place.target(state, &span)?.clone());
                }
                let base = self.value(module, base, state)?;
                let raw = self.int_operand(module, index, state)?;
                match base {
                    ConstantValue::Array(mut elements) => {
                        let index = checked_array_index(raw, elements.len(), || {
                            Some(arena.exprs[index.0 as usize].span.clone())
                        })?;
                        Ok(elements.swap_remove(index))
                    }
                    ConstantValue::Tuple(elements) => {
                        let index = usize::try_from(raw).map_err(|_| fail())?;
                        elements.into_iter().nth(index).ok_or_else(fail)
                    }
                    _ => Err(fail()),
                }
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let cached = std::cell::OnceCell::new();
                let hint = Hint::Group(&hint, expression, &cached);
                let selected = state.with_scope(|state| {
                    if self.condition(module, cond, state)? {
                        self.hinted_value(module, then_block, state, hint).map(Some)
                    } else {
                        Ok(None)
                    }
                })?;
                if let Some(value) = selected {
                    Ok(value)
                } else if let Some(else_branch) = else_branch {
                    self.hinted_value(module, else_branch, state, hint)
                } else {
                    Ok(ConstantValue::Unit)
                }
            }
            ExprKind::While { cond, body } => {
                loop {
                    let again = state.with_scope(|state| {
                        if !self.condition(module, cond, state)? {
                            return Ok(false);
                        }
                        state.step(&span)?;
                        match self.value(module, body, state) {
                            Ok(_) | Err(EvalError::Unwind(Unwind::Continue)) => Ok(true),
                            Err(EvalError::Unwind(Unwind::Break(_))) => Ok(false),
                            Err(error) => Err(error),
                        }
                    })?;
                    if !again {
                        break;
                    }
                }
                Ok(ConstantValue::Unit)
            }
            ExprKind::Loop(body) => loop {
                state.step(&span)?;
                match self.value(module, body, state) {
                    Ok(_) | Err(EvalError::Unwind(Unwind::Continue)) => {}
                    Err(EvalError::Unwind(Unwind::Break(value))) => return Ok(value),
                    Err(error) => return Err(error),
                }
            },
            ExprKind::For { pat, iter, body } => {
                let mut items = self.for_items(module, iter, state)?;
                while let Some(item) = items.next(state, &span)? {
                    state.step(&span)?;
                    let result = state.with_scope(|state| {
                        self.bind_pattern(module, pat, &item, state)?;
                        self.value(module, body, state)
                    });
                    match result {
                        Ok(_) | Err(EvalError::Unwind(Unwind::Continue)) => {}
                        Err(EvalError::Unwind(Unwind::Break(_))) => break,
                        Err(error) => return Err(error),
                    }
                }
                Ok(ConstantValue::Unit)
            }
            ExprKind::Block { stmts, tail } => {
                state.with_scope(|state| self.block(module, stmts, tail, state, hint))
            }
            ExprKind::Match { scrutinee, arms } => {
                let cached = std::cell::OnceCell::new();
                self.match_value(
                    module,
                    expression,
                    scrutinee,
                    arms,
                    state,
                    Hint::Group(&hint, expression, &cached),
                )
            }
            ExprKind::TryOp(inner) => match self.value(module, inner, state)? {
                ConstantValue::ResultOk(value) => Ok(*value),
                ConstantValue::ResultErr(error) => Err(EvalError::Unwind(Unwind::Return(
                    ConstantValue::ResultErr(error),
                ))),
                _ => Err(fail()),
            },
            ExprKind::FString { parts } => self.fstring(module, parts, state),
            ExprKind::Return(value) => {
                let value = match value {
                    Some(value) => {
                        self.hinted_value(module, value, state, Hint::Declared(state.return_ty))?
                    }
                    None => ConstantValue::Unit,
                };
                Err(EvalError::Unwind(Unwind::Return(value)))
            }
            ExprKind::Break(value) => {
                let value = match value {
                    Some(value) => self.value(module, value, state)?,
                    None => ConstantValue::Unit,
                };
                Err(EvalError::Unwind(Unwind::Break(value)))
            }
            ExprKind::Continue => Err(EvalError::Unwind(Unwind::Continue)),
            ExprKind::Intrinsic { kind, tys, .. } => {
                use crate::ast::IntrinsicKind;
                match kind {
                    IntrinsicKind::TypeId => {
                        let [argument] = tys.as_slice(&arena.generic_args) else {
                            return Err(fail());
                        };
                        let ty = self.form_argument(module, *argument)?;
                        if matches!(ty, Ty::Never | Ty::MaybeUninit(_)) {
                            return Err(self.fail(module, expression, "该类型没有 TypeId"));
                        }
                        Ok(ConstantValue::Type(ty))
                    }
                    IntrinsicKind::TypeIdCount => Err(Diagnostic::error(
                        DiagnosticCode::LateComptime,
                        "type_id_count 只能在类型集合冻结后求值",
                        Some(span),
                    )
                    .into()),
                    _ => Err(capability_error(
                        &span,
                        "该 intrinsic 尚无可用的早期求值结果".to_owned(),
                    )
                    .into()),
                }
            }
            ExprKind::Asm { .. }
            | ExprKind::Select { .. }
            | ExprKind::Async(_)
            | ExprKind::Closure(_)
            | ExprKind::SourceMacro { .. }
            | ExprKind::Try(_)
            | ExprKind::TypeCallee(_) => Err(fail()),
            _ => Err(fail()),
        }
    }

    fn value_list(
        &self,
        module: usize,
        elements: AstRange<ExprId>,
        state: &mut EvalState,
    ) -> EvalResult<Vec<ConstantValue>> {
        self.hinted_values(module, elements, state, |_| Hint::None)
    }

    fn hinted_values<'h>(
        &self,
        module: usize,
        elements: AstRange<ExprId>,
        state: &mut EvalState,
        hint: impl Fn(usize) -> Hint<'h>,
    ) -> EvalResult<Vec<ConstantValue>> {
        let parsed = &self.modules[module];
        let active = parsed.active_exprs(elements);
        let count = active.clone().count();
        state.alloc((count as u64).saturating_mul(64), &parsed.file.eof_span)?;
        let mut values = Vec::with_capacity(count);
        for (i, element) in active.enumerate() {
            values.push(self.hinted_value(module, element, state, hint(i))?);
        }
        Ok(values)
    }

    /// 复用当前求值状态求整数操作数；局部绑定与 fuel 账本保持共享。
    fn int_operand(
        &self,
        module: usize,
        expression: ExprId,
        state: &mut EvalState,
    ) -> EvalResult<i128> {
        match self.value(module, expression, state)? {
            ConstantValue::Int(value) => Ok(value),
            _ => Err(self.fail(module, expression, "需要整数常量")),
        }
    }

    fn condition(
        &self,
        module: usize,
        expression: ExprId,
        state: &mut EvalState,
    ) -> EvalResult<bool> {
        let arena = &self.modules[module].arena;
        if let Some(part) = arena.condition_part(expression) {
            state.step(&arena.exprs[expression.0 as usize].span)?;
            return match part {
                crate::ast::ConditionPart::Let { pat, init } => {
                    let value = self.value(module, init, state)?;
                    self.match_pattern(module, pat, &value, state)
                }
                crate::ast::ConditionPart::And { lhs, rhs } => Ok(self
                    .condition(module, lhs, state)?
                    && self.condition(module, rhs, state)?),
            };
        }
        match self.value(module, expression, state)? {
            ConstantValue::Bool(value) => Ok(value),
            _ => Err(self.fail(module, expression, "comptime 条件必须是 bool")),
        }
    }

    fn match_value(
        &self,
        module: usize,
        expression: ExprId,
        scrutinee: ExprId,
        arms: AstRange<super::super::super::ast::MatchArm>,
        state: &mut EvalState,
        hint: Hint<'_>,
    ) -> EvalResult<ConstantValue> {
        let scrutinee = self.value(module, scrutinee, state)?;
        for arm in self.modules[module].active_match_arms(arms) {
            let selected = state.with_scope(|state| {
                if self.match_pattern(module, arm.pat, &scrutinee, state)?
                    && arm
                        .guard
                        .map_or(Ok(true), |guard| self.condition(module, guard, state))?
                {
                    self.hinted_value(module, arm.body, state, hint).map(Some)
                } else {
                    Ok(None)
                }
            })?;
            if let Some(value) = selected {
                return Ok(value);
            }
        }
        Err(self.fail(module, expression, "comptime match 没有匹配分支"))
    }

    fn match_pattern(
        &self,
        module: usize,
        pat: PatId,
        value: &ConstantValue,
        state: &mut EvalState,
    ) -> EvalResult<bool> {
        let arena = &self.modules[module].arena;
        let span = arena.pats[pat.0 as usize].span.clone();
        let fail = |message: &str| {
            Diagnostic::error(
                DiagnosticCode::InvalidPattern,
                message.to_owned(),
                Some(span.clone()),
            )
            .into()
        };
        Ok(match arena.pats[pat.0 as usize].kind {
            PatKind::Wildcard => true,
            PatKind::Ident(name) => {
                state.alloc(value.heap_bytes(), &span)?;
                state.bind(self.name(module, name).to_owned(), value.clone());
                true
            }
            PatKind::Literal(lit) => match (self.literal_value(module, lit), value) {
                (Some(ConstantValue::Float(bits)), ConstantValue::Float32(value)) => {
                    f32::from_bits(*value) == f64::from_bits(bits) as f32
                }
                (literal, _) => literal.as_ref() == Some(value),
            },
            PatKind::NegativeLiteral(lit) => match (self.literal_value(module, lit), value) {
                (Some(ConstantValue::Int(inner)), ConstantValue::Int(value)) => {
                    inner.wrapping_neg() == *value
                }
                (Some(ConstantValue::Float(bits)), ConstantValue::Float(value)) => {
                    f64::from_bits(*value) == -f64::from_bits(bits)
                }
                (Some(ConstantValue::Float(bits)), ConstantValue::Float32(value)) => {
                    f32::from_bits(*value) == -(f64::from_bits(bits) as f32)
                }
                _ => false,
            },
            PatKind::Ref(inner) => self.match_pattern(module, inner, value, state)?,
            PatKind::Range { start, end } => {
                let ConstantValue::Int(value) = value else {
                    return Err(fail("范围模式要求整数标量"));
                };
                let ConstantValue::Int(start) = self.value(module, start, state)? else {
                    return Err(fail("范围模式端点必须是整数"));
                };
                let ConstantValue::Int(end) = self.value(module, end, state)? else {
                    return Err(fail("范围模式端点必须是整数"));
                };
                start <= *value && *value < end
            }
            PatKind::Tuple(patterns)
                if patterns.len == 0 && matches!(value, ConstantValue::Unit) =>
            {
                true
            }
            PatKind::Tuple(patterns) => {
                let ConstantValue::Tuple(elements) = value else {
                    return Err(fail("元组模式要求元组值"));
                };
                let patterns = patterns.as_slice(&arena.pat_ids);
                if patterns.len() != elements.len() {
                    return Ok(false);
                }
                for (pattern, element) in patterns.iter().zip(elements) {
                    if !self.match_pattern(module, *pattern, element, state)? {
                        return Ok(false);
                    }
                }
                true
            }
            PatKind::Array {
                prefix,
                ref rest,
                suffix,
            } => {
                let ConstantValue::Array(values) = value else {
                    return Err(fail("数组模式要求数组值"));
                };
                let prefix = prefix.as_slice(&arena.pat_ids);
                let suffix = suffix.as_slice(&arena.pat_ids);
                let fixed = prefix.len() + suffix.len();
                if fixed > values.len() || (rest.is_none() && fixed != values.len()) {
                    return Ok(false);
                }
                let end = values.len() - suffix.len();
                for (&part, item) in prefix
                    .iter()
                    .zip(values)
                    .chain(suffix.iter().zip(&values[end..]))
                {
                    if !self.match_pattern(module, part, item, state)? {
                        return Ok(false);
                    }
                }
                // 两端都匹配后才复制具名中段；匿名 .. 无需分配。
                if let Some(rest) = rest
                    && let Some(name) = rest.name
                {
                    let middle = &values[prefix.len()..end];
                    state.alloc(ConstantValue::elements_heap_bytes(middle), &rest.span)?;
                    state.bind(
                        self.name(module, name).to_owned(),
                        ConstantValue::Array(middle.to_vec()),
                    );
                }
                true
            }
            PatKind::Or(patterns) => {
                for &part in patterns.as_slice(&arena.pat_ids) {
                    if state.try_bind(|state| self.match_pattern(module, part, value, state))? {
                        return Ok(true);
                    }
                }
                false
            }
            PatKind::At { name, pat, .. } => {
                state.alloc(value.heap_bytes(), &span)?;
                state.bind(self.name(module, name).to_owned(), value.clone());
                self.match_pattern(module, pat, value, state)?
            }
            PatKind::Constructor { path, fields } => {
                let segments = self.path(module, path);
                let fields = fields.as_slice(&arena.pat_ids);
                match (segments.as_slice(), value) {
                    (["Ok"], ConstantValue::ResultOk(inner)) => {
                        if fields.len() != 1 {
                            return Err(fail("Ok 模式需要恰好一个绑定"));
                        }
                        self.match_pattern(module, fields[0], inner, state)?
                    }
                    (["Err"], ConstantValue::ResultErr(inner)) => {
                        if fields.len() != 1 {
                            return Err(fail("Err 模式需要恰好一个绑定"));
                        }
                        self.match_pattern(module, fields[0], inner, state)?
                    }
                    (_, ConstantValue::ResultOk(_)) | (_, ConstantValue::ResultErr(_)) => false,
                    _ => return Err(fail("构造器模式只能匹配 Result 值")),
                }
            }
            _ => return Err(fail("comptime match 只支持标量、元组、数组与 Result 模式")),
        })
    }

    fn literal_value(&self, module: usize, lit: LitKind) -> Option<ConstantValue> {
        match lit {
            LitKind::Bool(value) => Some(ConstantValue::Bool(value)),
            LitKind::Char { value, .. } => Some(ConstantValue::Int(i128::from(value as u32))),
            LitKind::ByteChar { value, .. } => Some(ConstantValue::Int(i128::from(value))),
            LitKind::Int { .. } => {
                // 先解码完整幅值，由类型检查器按字面量所在的有符号/无符号域验证范围。
                let magnitude = numeric::magnitude(&self.modules[module].arena, lit)?;
                Some(ConstantValue::Int(magnitude as i128))
            }
            LitKind::Float { digits, exp10 } => {
                let value = format!("{}e{exp10}", self.name(module, digits))
                    .parse::<f64>()
                    .ok()?;
                Some(ConstantValue::Float(value.to_bits()))
            }
            LitKind::String { text } | LitKind::RawString { text } => Some(ConstantValue::String(
                string::decode_string(self.name(module, text)).into_owned(),
            )),
            _ => None,
        }
    }

    fn fstring(
        &self,
        module: usize,
        parts: AstRange<FStringPart>,
        state: &mut EvalState,
    ) -> EvalResult<ConstantValue> {
        let arena = &self.modules[module].arena;
        let span = self.modules[module].file.eof_span.clone();
        let mut output = String::new();
        for part in parts.as_slice(&arena.fstring_parts) {
            match *part {
                FStringPart::Text { text, .. } => {
                    let text = string::decode_fstring_text(self.name(module, text));
                    state.alloc(u64::try_from(text.len()).expect("文本长度可编码"), &span)?;
                    output.push_str(&text);
                }
                FStringPart::Interp { expr, spec, .. } => {
                    let value = self.value(module, expr, state)?;
                    if matches!(value, ConstantValue::ParsedSource(_)) {
                        return Err(self.fail(module, expr, "f-string 不能插值 ParsedSource"));
                    }
                    let text = match (spec, value) {
                        (None, ConstantValue::String(text)) => text,
                        (None, ConstantValue::Type(_)) => "TypeId".to_owned(),
                        (None, ConstantValue::Struct(_)) => "…".to_owned(),
                        (spec, value) => {
                            let resolved = match spec {
                                Some(spec) => self.format_spec(module, expr, spec, state)?,
                                None => crate::string::fmt::ResolvedSpec::default(),
                            };
                            let ty = Hint::Operand(expr).resolve(self, module, state);
                            super::format::render(&value, ty.as_ref(), &resolved)
                                .map_err(|message| self.fail(module, expr, message))?
                        }
                    };
                    state.alloc(u64::try_from(text.len()).expect("插值长度可编码"), &span)?;
                    output.push_str(&text);
                }
            }
        }
        Ok(ConstantValue::String(output))
    }

    /// 带格式码的插值：说明在编译期解析，`name$` 计数引用当前作用域的 int 绑定，
    /// 负计数是 comptime panic，标志或格式码与值不兼容是编译错误。
    fn format_spec(
        &self,
        module: usize,
        expr: ExprId,
        spec: crate::intern::Symbol,
        state: &mut EvalState,
    ) -> EvalResult<crate::string::fmt::ResolvedSpec> {
        // FormatSpec token 保留起始冒号；语法解析只消费冒号后的说明。
        let parsed = string::parse_format(&self.name(module, spec)[1..])
            .map_err(|message| self.fail(module, expr, message))?;
        let span = self.modules[module].arena.exprs[expr.0 as usize]
            .span
            .clone();
        let out_of_range = || self.fail(module, expr, "格式宽度或精度超出 int 范围");
        let counted = parsed.try_map(|count| -> EvalResult<i64> {
            match count {
                string::ParsedCount::Fixed(value) => {
                    i64::try_from(value).map_err(|_| out_of_range())
                }
                string::ParsedCount::Name(name) => match state.lookup(name, &span)? {
                    Some(ConstantValue::Int(value)) => {
                        i64::try_from(value).map_err(|_| out_of_range())
                    }
                    _ => Err(self.fail(module, expr, "格式计数必须引用当前作用域的 int 绑定")),
                },
            }
        })?;
        let resolved = crate::string::fmt::resolve_counts(counted).map_err(|_| {
            Diagnostic::error(
                DiagnosticCode::ComptimePanic,
                "编译期求值 panic：格式宽度或精度为负",
                Some(span.clone()),
            )
        })?;
        Ok(resolved)
    }

    fn module_const(
        &self,
        module: usize,
        segments: &[&str],
        span: &crate::Span,
        state: &mut EvalState,
    ) -> EvalResult<ConstantValue> {
        let def = self
            .resolve(module, segments)
            .map_err(|_| self.error_at(span, "未解析的编译期名称"))?;
        self.item_const_value(def, state)
    }

    fn item_const_value(&self, def: DefRef, state: &mut EvalState) -> EvalResult<ConstantValue> {
        let span = self.modules[def.module].arena.items[def.item.0 as usize]
            .span
            .clone();
        if state.const_stack.contains(&def) {
            return Err(Diagnostic::error(
                DiagnosticCode::InvalidDeclaration,
                "常量初始化形成循环",
                Some(span),
            )
            .into());
        }
        let ItemKind::Const {
            ty: declared,
            value: Some(value),
            ..
        } = self.modules[def.module].arena.items[def.item.0 as usize].kind
        else {
            return Err(Diagnostic::error(
                DiagnosticCode::InvalidExpression,
                "端点不是可求值的常量",
                Some(span),
            )
            .into());
        };
        self.require_constant_item(def, &state.const_stack)?;
        state.enter("<常量初始化>", &span)?;
        state.const_stack.push(def);
        let declared = match declared {
            Some(ty) => self.form_with_context(def.module, ty, &mut state.const_stack),
            None => self.constant_type_inner(def.module, value, &mut state.const_stack),
        };
        let result = match declared {
            Ok(ty) => self
                .hinted_value(def.module, value, state, Hint::Known(&ty))
                .map(|value| in_type(value, &ty)),
            Err(error) => Err(error.into()),
        };
        state.const_stack.pop();
        state.leave();
        result
    }

    fn path_value(
        &self,
        module: usize,
        expression: ExprId,
        path: super::super::super::ast::PathId,
        state: &mut EvalState,
    ) -> EvalResult<ConstantValue> {
        let segments = self.path(module, path);
        let span = self.modules[module].arena.exprs[expression.0 as usize]
            .span
            .clone();
        if segments.len() == 1
            && let Some(value) = state.lookup(segments[0], &span)?
        {
            return Ok(value);
        }
        self.check_capability(module, &segments, &span, state)?;
        if segments.len() > 1
            && self.plain_root_name(module, path).is_some()
            && let Some(root) = state.lookup(segments[0], &span)?
        {
            return self.project_constant_fields(module, expression, root, &segments[1..]);
        }
        if let Some(member) = self.constant_member(module, path)? {
            if let MemberKind::Const {
                value: Some(value), ..
            } = &member.kind
            {
                state.alloc(value.heap_bytes(), &span)?;
                return Ok(value.clone());
            }
            if let Some(def) = member.definition {
                return self.item_const_value(def, state);
            }
        }
        let (def, offset) = self
            .constant_path_root(module, path, &segments)
            .map_err(|_| self.fail(module, expression, "未解析的编译期名称"))?;
        match self.modules[def.module].arena.items[def.item.0 as usize].kind {
            ItemKind::Function(_) => {
                return Err(self.fail(module, expression, "函数值不是可物化的编译期常量"));
            }
            ItemKind::Static { .. } => {
                return Err(self.fail(
                    module,
                    expression,
                    "当前编译期表达式无法读取这个 static 的值",
                ));
            }
            _ => {}
        }
        let root = self.item_const_value(def, state)?;
        self.project_constant_fields(module, expression, root, &segments[offset..])
    }

    /// 求值前按封闭 registry 校验路径身份；未登记或执行域不符立即失败。
    fn check_capability(
        &self,
        module: usize,
        segments: &[&str],
        span: &crate::Span,
        state: &EvalState,
    ) -> Result<(), Diagnostic> {
        let canonical = lang_item_identity(segments)
            .or_else(|| self.external_path(module, segments))
            .or_else(|| {
                self.canonical_item_path(module, segments)
                    .filter(|path| path.starts_with("std.src.") || path == "std.mem.embed_file")
            });
        let Some(canonical) = canonical else {
            return Ok(());
        };
        let Some(entry) = registry::lookup(&canonical) else {
            return Err(capability_error(
                span,
                format!("标准库能力 `{canonical}` 未在 comptime capability registry 登记"),
            ));
        };
        if !entry.domains.allows(state.domain) {
            return Err(capability_error(
                span,
                format!(
                    "能力 `{canonical}` 不允许在 {} 执行域调用",
                    state.domain.name()
                ),
            ));
        }
        Ok(())
    }

    fn constant_receiver(
        &self,
        module: usize,
        expression: ExprId,
        segments: &[&str],
        state: &mut EvalState,
    ) -> EvalResult<Option<ConstantValue>> {
        let Some((def, end)) = self.constant_receiver_definition(module, segments) else {
            return Ok(None);
        };
        let root = self.item_const_value(def, state)?;
        self.project_constant_fields(module, expression, root, &segments[end..])
            .map(Some)
    }

    fn builtin_method_value(
        &self,
        module: usize,
        expression: ExprId,
        receiver: &ConstantValue,
        name: &str,
        arguments: &[ConstantValue],
    ) -> EvalResult<ConstantValue> {
        if let ConstantValue::Type(ty) = receiver {
            if !arguments.is_empty() {
                return Err(self.fail(module, expression, "TypeId 方法不接收参数"));
            }
            return match name {
                "name" => Ok(ConstantValue::String(self.describe(ty))),
                "as_int" => Err(Diagnostic::error(
                    DiagnosticCode::LateComptime,
                    "TypeId.as_int 只能在类型集合冻结后求值",
                    Some(
                        self.modules[module].arena.exprs[expression.0 as usize]
                            .span
                            .clone(),
                    ),
                )
                .into()),
                _ => Err(self.fail(module, expression, "未知 TypeId 方法")),
            };
        }
        let len = match (name, receiver) {
            ("len", ConstantValue::String(text)) => text.len(),
            ("len", ConstantValue::Array(values)) => values.len(),
            _ => {
                return Err(self.fail(
                    module,
                    expression,
                    &format!("无法在编译期调用方法 `{name}`"),
                ));
            }
        };
        if !arguments.is_empty() {
            return Err(self.fail(module, expression, "len 方法不接收参数"));
        }
        Ok(ConstantValue::Int(i128::try_from(len).map_err(|_| {
            self.fail(module, expression, "comptime 长度超出 int 可表示范围")
        })?))
    }

    fn call_value(
        &self,
        module: usize,
        expression: ExprId,
        callee: ExprId,
        args: AstRange<ExprId>,
        state: &mut EvalState,
    ) -> EvalResult<ConstantValue> {
        let arena = &self.modules[module].arena;
        let span = arena.exprs[expression.0 as usize].span.clone();
        let mut callee = callee;
        while let ExprKind::Paren(inner) = arena.exprs[callee.0 as usize].kind {
            callee = inner;
        }
        if let ExprKind::Path(path) = arena.exprs[callee.0 as usize].kind {
            let parts = self.path(module, path);
            if let [name] = parts.as_slice()
                && Ty::primitive(name).is_none()
                && state.slot(name).is_some()
            {
                return Err(self.fail(module, expression, "comptime 局部值不是可调用函数"));
            }
        }
        if let Some(target) =
            self.constant_conversion_type(module, callee, &mut state.const_stack)?
        {
            let mut active = self.modules[module].active_exprs(args);
            let (Some(argument), None) = (active.next(), active.next()) else {
                return Err(self.fail(module, expression, "类型转换需要一个实参"));
            };
            let value = self.value(module, argument, state)?;
            let unsigned = matches!((&value, &target), (ConstantValue::Int(_), Ty::Float(_)))
                && matches!(
                    self.constant_type_scoped(
                        module,
                        argument,
                        &mut state.const_stack,
                        &mut Vec::new(),
                        true
                    )?,
                    Ty::Int { signed: false, .. }
                );
            return conversion::convert(value, &target, unsigned)
                .map_err(|message| self.fail(module, expression, message));
        }
        if let ExprKind::Field { base, name } = arena.exprs[callee.0 as usize].kind {
            let method = self.name(module, name);
            let receiver = self.value(module, base, state)?;
            let arguments = self.value_list(module, args, state)?;
            return self.builtin_method_value(module, expression, &receiver, method, &arguments);
        }
        let ExprKind::Path(path) = arena.exprs[callee.0 as usize].kind else {
            return Err(self.fail(module, expression, "comptime 只支持直接路径调用"));
        };
        let segments = self.path(module, path);
        if segments.len() >= 2 {
            let receiver = if let Some(root) = state.lookup(segments[0], &span)? {
                Some(self.project_constant_fields(
                    module,
                    expression,
                    root,
                    &segments[1..segments.len() - 1],
                )?)
            } else {
                self.constant_receiver(module, expression, &segments[..segments.len() - 1], state)?
            };
            if let Some(receiver) = receiver {
                let method = segments[segments.len() - 1];
                let arguments = self.value_list(module, args, state)?;
                return self
                    .builtin_method_value(module, expression, &receiver, method, &arguments);
            }
        }
        if segments == ["panic"] {
            return self.comptime_panic(module, args, &span, state);
        }
        if state.domain == Domain::SOURCE_EXPAND && matches!(segments.as_slice(), ["Ok"] | ["Err"])
        {
            let arguments = self.value_list(module, args, state)?;
            if arguments.len() != 1 {
                return Err(self.fail(module, expression, "构造器实参数量不符"));
            }
            state.alloc(64u64.saturating_add(arguments[0].heap_bytes()), &span)?;
            let payload = Box::new(arguments[0].clone());
            return Ok(if segments == ["Ok"] {
                ConstantValue::ResultOk(payload)
            } else {
                ConstantValue::ResultErr(payload)
            });
        }
        if state.lookup(segments[0], &span)?.is_some() {
            return Err(self.fail(module, expression, "comptime 局部值不是可调用函数"));
        }
        self.check_capability(module, &segments, &span, state)?;
        if let Some(value) = self.src_builtin(module, expression, &segments, args, &span)? {
            return Ok(value);
        }
        let definition = self.resolve(module, &segments);
        let generics = if let Ok(def) = &definition
            && matches!(
                self.modules[def.module].arena.items[def.item.0 as usize].kind,
                ItemKind::Function(_)
            ) {
            self.call_const_arguments(module, expression, *def, state)?
        } else {
            BTreeMap::new()
        };
        let arguments = self.hinted_values(module, args, state, |i| match &definition {
            Ok(def) => Hint::Argument(*def, i),
            Err(_) => Hint::None,
        })?;
        if let Some(value) =
            self.embed_builtin(module, expression, &segments, &arguments, &span, state)?
        {
            return Ok(value);
        }
        if state.domain == Domain::SOURCE_EXPAND
            && let Some(value) =
                self.expand_builtin(module, expression, &segments, &arguments, &span, state)?
        {
            return Ok(value);
        }
        let def =
            definition.map_err(|_| self.fail(module, expression, "无法在编译期解析被调函数"))?;
        if !matches!(
            self.modules[def.module].arena.items[def.item.0 as usize].kind,
            ItemKind::Function(_)
        ) {
            return Err(self.fail(module, expression, "被调端点不是函数"));
        }
        self.check_const_array_arguments(def, &arguments, &generics, &span)?;
        self.interpret_function(def, &arguments, &generics, &span, state)
    }

    /// `std.src.file`/`line`/`column` 的内建求值：折叠为调用表达式的
    /// 物理位置，不经被调函数体，EarlyConst 与 SourceExpand 两域共用。
    fn src_builtin(
        &self,
        module: usize,
        expression: ExprId,
        segments: &[&str],
        args: AstRange<ExprId>,
        span: &crate::Span,
    ) -> EvalResult<Option<ConstantValue>> {
        let Some(canonical) = self.canonical_item_path(module, segments) else {
            return Ok(None);
        };
        let kind = match canonical.as_str() {
            "std.src.file" => 0,
            "std.src.line" => 1,
            "std.src.column" => 2,
            _ => return Ok(None),
        };
        if self.modules[module].active_exprs(args).next().is_some() {
            return Err(self.fail(module, expression, "std.src 源位置查询不接收参数"));
        }
        Ok(Some(match kind {
            0 => ConstantValue::String(span.path().to_string_lossy().into_owned()),
            1 => ConstantValue::Int(i128::from(span.line())),
            _ => ConstantValue::Int(i128::from(span.column())),
        }))
    }

    /// `std.mem.embed_file` 的内建求值：相对路径按调用源文件的逻辑目录
    /// 经 `EmbedHost` 映射回物理文件并读为 `[byte]` 值；越界、缺宿主与
    /// 读失败都是编译错误，文件内容随常量成为编译输入。
    fn embed_builtin(
        &self,
        module: usize,
        expression: ExprId,
        segments: &[&str],
        arguments: &[ConstantValue],
        span: &crate::Span,
        state: &mut EvalState,
    ) -> EvalResult<Option<ConstantValue>> {
        let Some(canonical) = self.canonical_item_path(module, segments) else {
            return Ok(None);
        };
        if canonical != "std.mem.embed_file" {
            return Ok(None);
        }
        let [ConstantValue::String(relative)] = arguments else {
            return Err(self.fail(module, expression, "embed_file 需要恰好一个 string 参数"));
        };
        let Some(host) = state.embed else {
            return Err(self.fail(
                module,
                expression,
                "embed_file 需要带文件系统边界的编译输入（内存源码不支持）",
            ));
        };
        let caller_dir = span
            .path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new(""));
        let bytes = host
            .resolve(caller_dir, relative)
            .map_err(|message| self.fail(module, expression, &message))?;
        state.alloc(64u64.saturating_add(bytes.len() as u64), span)?;
        Ok(Some(ConstantValue::Array(
            bytes
                .into_iter()
                .map(|byte| ConstantValue::Int(i128::from(byte)))
                .collect(),
        )))
    }

    /// SourceExpand 域的内建调用：`std.syntax.parse_*` 解析闸门。
    ///
    /// 返回 `None` 表示不是内建，沿普通调用路径继续。解析闸门把生成文本经
    /// `ParseSource` query 送入主 lexer/parser；失败返回 `Err(SyntaxError)`
    /// 值，由脚本自行捕获或传播到宏边界。
    fn expand_builtin(
        &self,
        module: usize,
        expression: ExprId,
        segments: &[&str],
        arguments: &[ConstantValue],
        span: &crate::Span,
        state: &mut EvalState,
    ) -> EvalResult<Option<ConstantValue>> {
        let canonical = self.external_path(module, segments);
        let Some(canonical) = canonical else {
            return Ok(None);
        };
        let slot = match canonical.as_str() {
            "std.syntax.parse_source" => state
                .expand
                .as_ref()
                .map(|expand| expand.slot)
                .ok_or_else(|| {
                    capability_error(
                        span,
                        "parse_source 需要源码宏插入上下文，请使用 parse_expr 等明确入口"
                            .to_owned(),
                    )
                })?,
            "std.syntax.parse_items" => SourceSlot::Item,
            "std.syntax.parse_expr" => SourceSlot::Expression,
            "std.syntax.parse_type" => SourceSlot::Type,
            "std.syntax.parse_pattern" => SourceSlot::Pattern,
            _ => return Ok(None),
        };
        let fail = |message: &str| self.fail(module, expression, message);
        let [ConstantValue::String(text)] = arguments else {
            return Err(fail("parse_* 需要恰好一个 string 参数"));
        };
        let queries = state
            .expand
            .as_ref()
            .map(|expand| expand.queries)
            .ok_or_else(|| capability_error(span, "parse_* 只能在源码宏脚本中调用".to_owned()))?;
        let mut key = blake3::Hasher::new_derive_key("gugu-parse-source-input-v1");
        key.update(&[slot_byte(slot)]);
        key.update(&(text.len() as u64).to_le_bytes());
        key.update(text.as_bytes());
        let input_fingerprint = *key.finalize().as_bytes();
        let query = QueryKey::new(
            QueryKind::ParseSource,
            PARSE_SOURCE_SCHEMA_VERSION,
            input_fingerprint,
        );
        let result = queries.compute(query, |_| match validate_source_fragment(text, slot) {
            Ok(()) => Ok((
                serde_json::to_vec(&ParseSourceOutcome {
                    ok: true,
                    message: String::new(),
                    offset: 0,
                })
                .expect("ParseSource 结果 schema 序列化"),
                Vec::new(),
            )),
            Err(error) => Ok((
                serde_json::to_vec(&ParseSourceOutcome {
                    ok: false,
                    message: error.0,
                    offset: error.1,
                })
                .expect("ParseSource 结果 schema 序列化"),
                Vec::new(),
            )),
        });
        let payload = result
            .map_err(|error| {
                Diagnostic::error(
                    DiagnosticCode::InvalidExpression,
                    format!("解析闸门 query 失败：{error}"),
                    Some(span.clone()),
                )
            })?
            .payload()
            .to_vec();
        let outcome: ParseSourceOutcome = serde_json::from_slice(&payload).map_err(|_| {
            Diagnostic::error(
                DiagnosticCode::InvalidExpression,
                "ParseSource query 缓存 schema 不合法",
                Some(span.clone()),
            )
        })?;
        if outcome.ok {
            state.alloc(
                64 + u64::try_from(text.len()).expect("源码长度可编码"),
                span,
            )?;
            return Ok(Some(ConstantValue::ResultOk(Box::new(
                ConstantValue::ParsedSource(ParsedFragment {
                    slot,
                    text: text.clone(),
                }),
            ))));
        }
        state.alloc(
            192 + 13 + u64::try_from(outcome.message.len()).expect("错误长度可编码"),
            span,
        )?;
        let mut fields = BTreeMap::new();
        fields.insert("message".to_owned(), ConstantValue::String(outcome.message));
        fields.insert(
            "offset".to_owned(),
            ConstantValue::Int(i128::from(outcome.offset)),
        );
        Ok(Some(ConstantValue::ResultErr(Box::new(
            ConstantValue::Struct(fields),
        ))))
    }

    fn comptime_panic(
        &self,
        module: usize,
        args: AstRange<ExprId>,
        span: &crate::Span,
        state: &mut EvalState,
    ) -> EvalResult<ConstantValue> {
        let arguments = self.value_list(module, args, state)?;
        let message = match arguments.as_slice() {
            [ConstantValue::String(message)] => message.as_str(),
            _ => "comptime panic",
        };
        Err(Diagnostic::error(
            DiagnosticCode::ComptimePanic,
            format!("编译期求值 panic：{message}"),
            Some(span.clone()),
        )
        .into())
    }

    fn interpret_function(
        &self,
        def: DefRef,
        arguments: &[ConstantValue],
        generics: &BTreeMap<String, Option<ConstantValue>>,
        span: &crate::Span,
        state: &mut EvalState,
    ) -> EvalResult<ConstantValue> {
        let parsed = &self.modules[def.module];
        let ItemKind::Function(function) = parsed.arena.items[def.item.0 as usize].kind else {
            unreachable!("interpret_function 只处理函数项");
        };
        let declaration = &parsed.arena.fns[function.0 as usize];
        let name = declaration
            .name
            .map(|symbol| self.name(def.module, symbol))
            .unwrap_or("<匿名函数>")
            .to_owned();
        let body = match declaration.body {
            FnBody::None => {
                return Err(capability_error(
                    span,
                    format!("外部函数 `{name}` 不能在 comptime 求值"),
                )
                .into());
            }
            FnBody::Eq(body) | FnBody::Block(body) => body,
        };
        self.require_constant_item(def, &state.const_stack)?;
        state.enter(&name, span)?;
        *state.const_arguments.last_mut().expect("函数帧已进入") = generics.clone();
        for (name, value) in generics {
            if let Some(value) = value {
                state.bind(name.clone(), value.clone());
            }
        }
        let saved_return_ty = std::mem::replace(&mut state.return_ty, declaration.return_ty);
        let result = self
            .bind_parameters(def.module, function, arguments, span, state)
            .map_err(EvalError::from)
            .and_then(|()| {
                self.hinted_value(
                    def.module,
                    body,
                    state,
                    Hint::Declared(declaration.return_ty),
                )
            });
        state.return_ty = saved_return_ty;
        state.leave();
        match result {
            Ok(value) | Err(EvalError::Unwind(Unwind::Return(value))) => Ok(value),
            Err(error) => Err(error.diagnostic(span).into()),
        }
    }

    fn bind_parameters(
        &self,
        module: usize,
        function: super::super::super::ast::FnId,
        arguments: &[ConstantValue],
        span: &crate::Span,
        state: &mut EvalState,
    ) -> Result<(), Diagnostic> {
        let parsed = &self.modules[module];
        let declaration = &parsed.arena.fns[function.0 as usize];
        let mut bound = 0;
        for param in parsed.active_params(declaration.params) {
            let Some(value) = arguments.get(bound) else {
                return Err(self.error_at(span, "comptime 调用实参数量不足"));
            };
            bound += 1;
            let Some(pat) = param.pat else {
                return Err(self.error_at(&param.span, "comptime 调用的参数缺少绑定模式"));
            };
            let start = state.frames.last().expect("函数参数帧").len();
            self.bind_pattern(module, pat, value, state)?;
            if !param.comptime {
                let end = state.frames.last().expect("函数参数帧").len();
                state
                    .runtime_parameters
                    .last_mut()
                    .expect("函数参数帧")
                    .extend(start..end);
            }
        }
        if bound != arguments.len() {
            return Err(self.error_at(span, "comptime 调用实参数量不符"));
        }
        Ok(())
    }

    fn bind_pattern(
        &self,
        module: usize,
        pat: PatId,
        value: &ConstantValue,
        state: &mut EvalState,
    ) -> Result<(), Diagnostic> {
        let arena = &self.modules[module].arena;
        let span = arena.pats[pat.0 as usize].span.clone();
        let fail = |message: &str| {
            Diagnostic::error(
                DiagnosticCode::InvalidPattern,
                message.to_owned(),
                Some(span.clone()),
            )
        };
        match arena.pats[pat.0 as usize].kind {
            PatKind::Wildcard => Ok(()),
            PatKind::Ident(name) => {
                state.alloc(value.heap_bytes(), &span)?;
                state.bind(self.name(module, name).to_owned(), value.clone());
                Ok(())
            }
            PatKind::Tuple(patterns)
                if patterns.len == 0 && matches!(value, ConstantValue::Unit) =>
            {
                Ok(())
            }
            PatKind::Tuple(patterns) => {
                let ConstantValue::Tuple(elements) = value else {
                    return Err(fail("comptime 解构要求元组值"));
                };
                let patterns = patterns.as_slice(&arena.pat_ids);
                if patterns.len() != elements.len() {
                    return Err(fail("comptime 解构的元组长度不一致"));
                }
                for (pattern, element) in patterns.iter().zip(elements) {
                    self.bind_pattern(module, *pattern, element, state)?;
                }
                Ok(())
            }
            PatKind::Array { .. } => {
                if self
                    .match_pattern(module, pat, value, state)
                    .map_err(|error| error.diagnostic(&span))?
                {
                    Ok(())
                } else {
                    Err(fail("comptime 解构的数组长度不一致"))
                }
            }
            _ => Err(fail("comptime 求值只支持标识符、通配、元组与数组绑定模式")),
        }
    }

    fn block(
        &self,
        module: usize,
        stmts: AstRange<StmtId>,
        tail: Option<ExprId>,
        state: &mut EvalState,
        hint: Hint<'_>,
    ) -> EvalResult<ConstantValue> {
        for statement in self.modules[module].active_statements(stmts) {
            state.step(&self.modules[module].file.eof_span)?;
            self.statement(module, statement, state)?;
        }
        match tail {
            Some(tail) => self.hinted_value(module, tail, state, hint),
            _ => Ok(ConstantValue::Unit),
        }
    }

    fn statement(&self, module: usize, statement: StmtId, state: &mut EvalState) -> EvalResult<()> {
        let arena = &self.modules[module].arena;
        let span = arena.stmts[statement.0 as usize].span.clone();
        let unsupported = |message: &str| {
            Diagnostic::error(
                DiagnosticCode::InvalidExpression,
                message.to_owned(),
                Some(span.clone()),
            )
            .into()
        };
        match arena.stmts[statement.0 as usize].kind {
            StmtKind::Let {
                pat,
                init,
                ty,
                else_block,
            } => {
                let value = match init {
                    Some(init) => self.hinted_value(module, init, state, Hint::Declared(ty))?,
                    None => self.uninitialized_array(module, ty, state)?,
                };
                if let Some(otherwise) = else_block {
                    if state.try_bind(|state| self.match_pattern(module, pat, &value, state))? {
                        return Ok(());
                    }
                    self.value(module, otherwise, state)?;
                    return Err(unsupported("comptime let-else 失败分支必须发散"));
                }
                self.bind_pattern(module, pat, &value, state)
                    .map_err(EvalError::from)
            }
            StmtKind::Assign { op, place, value } => self.assign(module, place, op, value, state),
            StmtKind::Expr { expr, .. } => {
                self.value(module, expr, state)?;
                Ok(())
            }
            StmtKind::Static { .. } | StmtKind::Defer { .. } | StmtKind::Yield => {
                Err(unsupported("comptime 求值不支持该语句"))
            }
            StmtKind::SourceMacro { .. } => Err(unsupported("comptime source 属于源码宏展开域")),
        }
    }
}

fn charge_concat(
    op: BinOp,
    left: &ConstantValue,
    right: &ConstantValue,
    state: &mut EvalState,
    span: &crate::Span,
) -> Result<(), Diagnostic> {
    if op == BinOp::Add
        && matches!(
            (left, right),
            (ConstantValue::String(_), ConstantValue::String(_))
        )
    {
        state.alloc(left.heap_bytes().saturating_add(right.heap_bytes()), span)?;
    }
    Ok(())
}

/// `ParseSource` query 的确定性结果。
#[derive(serde::Serialize, serde::Deserialize)]
struct ParseSourceOutcome {
    ok: bool,
    message: String,
    offset: u32,
}

/// source slot 的稳定字节编码。
pub fn slot_byte(slot: SourceSlot) -> u8 {
    match slot {
        SourceSlot::Item => 1,
        SourceSlot::Statement => 2,
        SourceSlot::Expression => 3,
        SourceSlot::Type => 4,
        SourceSlot::Pattern => 5,
    }
}

/// 把生成文本送入主 lexer/parser 的解析闸门；失败返回首个语法错误与字节偏移。
///
/// 使用一次性源码表独立解析，成功只代表语法有效；语义正确性由拼接后的
/// 主前端链保证。
fn validate_source_fragment(text: &str, slot: SourceSlot) -> Result<(), (String, u32)> {
    let kind = match slot {
        SourceSlot::Item => crate::parse::FragmentKind::Items,
        SourceSlot::Statement => crate::parse::FragmentKind::Statements,
        SourceSlot::Expression => crate::parse::FragmentKind::Expression,
        SourceSlot::Type => crate::parse::FragmentKind::Type,
        SourceSlot::Pattern => crate::parse::FragmentKind::Pattern,
    };
    let snapshot = SourceSnapshot::from_str(std::path::Path::new("<parsed-source>"), text)
        .map_err(|_| ("生成文本不是合法 UTF-8 源码".to_owned(), 0_u32))?;
    let mut sources = SourceMap::empty();
    let file = sources
        .push_snapshot(snapshot)
        .map_err(|_| ("生成文本无法注册源码快照".to_owned(), 0_u32))?;
    let snapshot = sources.snapshot(file).expect("快照已注册");
    let lexed = crate::lex::lex_in_expansion(snapshot, &sources, file, ExpansionId::ROOT);
    if let Some(first) = lexed.diagnostics.first() {
        return Err((
            first.message().to_owned(),
            first.span().map_or(0, |s| s.start()),
        ));
    }
    let mut buffer = lexed.buffer;
    if buffer.has_error_tokens() {
        return Err(("生成文本包含词法错误记号".to_owned(), 0));
    }
    let (_, _, diagnostics) = crate::parse::parse_fragment(
        text,
        &sources,
        file,
        ExpansionId::ROOT,
        kind,
        Default::default(),
        &mut buffer,
    );
    match diagnostics.first() {
        Some(first) => Err((
            first.message().to_owned(),
            first.span().map_or(0, |s| s.start()),
        )),
        None => Ok(()),
    }
}

/// 裸 lang item 身份；其余 std 身份由导入解析给出。
fn lang_item_identity(segments: &[&str]) -> Option<String> {
    match segments {
        ["panic"] => Some("panic".to_owned()),
        ["size_of"] => Some("size_of".to_owned()),
        ["align_of"] => Some("align_of".to_owned()),
        ["offset_of"] => Some("offset_of".to_owned()),
        ["type_id"] => Some("type_id".to_owned()),
        ["type_id_count"] => Some("type_id_count".to_owned()),
        _ => None,
    }
}

pub fn in_type(value: ConstantValue, ty: &Ty) -> ConstantValue {
    match (value, ty) {
        (ConstantValue::Float(bits), Ty::Float(32)) => {
            ConstantValue::Float32((f64::from_bits(bits) as f32).to_bits())
        }
        (ConstantValue::Float32(bits), Ty::Float(64)) => {
            ConstantValue::Float(f64::from(f32::from_bits(bits)).to_bits())
        }
        (ConstantValue::Int(value), Ty::Int { signed, bits }) if *bits < 128 => {
            debug_assert!(*bits > 0, "整数类型至少占一位");
            let value = if *signed {
                (value << (128 - bits)) >> (128 - bits)
            } else {
                value & ((1i128 << bits) - 1)
            };
            ConstantValue::Int(value)
        }
        (value, _) => value,
    }
}

pub fn evaluate(op: BinOp, a: ConstantValue, b: ConstantValue) -> Option<ConstantValue> {
    if comparison::is_comparison(op) {
        return comparison::early(op, &a, &b, [None; 2]);
    }
    Some(match (a, b) {
        (ConstantValue::Int(a), ConstantValue::Int(b)) => match op {
            BinOp::Add => ConstantValue::Int(a.checked_add(b)?),
            BinOp::Sub => ConstantValue::Int(a.checked_sub(b)?),
            BinOp::Mul => ConstantValue::Int(a.checked_mul(b)?),
            BinOp::Div | BinOp::Rem => ConstantValue::Int(operations::divide(op, a, b, None)?),
            BinOp::BitAnd => ConstantValue::Int(a & b),
            BinOp::BitOr => ConstantValue::Int(a | b),
            BinOp::BitXor => ConstantValue::Int(a ^ b),
            // 移位必须有明确的整数位宽，由调用方走 shift::constant。
            BinOp::Shl | BinOp::Shr => return None,
            _ => return None,
        },
        (ConstantValue::Bool(a), ConstantValue::Bool(b)) => match op {
            BinOp::And => ConstantValue::Bool(a && b),
            BinOp::Or => ConstantValue::Bool(a || b),
            _ => return None,
        },
        (ConstantValue::String(mut a), ConstantValue::String(b)) => match op {
            BinOp::Add => {
                a.push_str(&b);
                ConstantValue::String(a)
            }
            _ => return None,
        },
        (ConstantValue::Float32(a), ConstantValue::Float(b)) => {
            return evaluate(
                op,
                ConstantValue::Float32(a),
                ConstantValue::Float32((f64::from_bits(b) as f32).to_bits()),
            );
        }
        (ConstantValue::Float(a), ConstantValue::Float32(b)) => {
            return evaluate(
                op,
                ConstantValue::Float32((f64::from_bits(a) as f32).to_bits()),
                ConstantValue::Float32(b),
            );
        }
        (ConstantValue::Float32(a), ConstantValue::Float32(b)) => {
            let (a, b) = (f32::from_bits(a), f32::from_bits(b));
            match op {
                BinOp::Add => ConstantValue::Float32((a + b).to_bits()),
                BinOp::Sub => ConstantValue::Float32((a - b).to_bits()),
                BinOp::Mul => ConstantValue::Float32((a * b).to_bits()),
                BinOp::Div => ConstantValue::Float32((a / b).to_bits()),
                _ => return None,
            }
        }
        (ConstantValue::Float(a), ConstantValue::Float(b)) => {
            let (a, b) = (f64::from_bits(a), f64::from_bits(b));
            match op {
                BinOp::Add => ConstantValue::Float((a + b).to_bits()),
                BinOp::Sub => ConstantValue::Float((a - b).to_bits()),
                BinOp::Mul => ConstantValue::Float((a * b).to_bits()),
                BinOp::Div => ConstantValue::Float((a / b).to_bits()),
                _ => return None,
            }
        }
        _ => return None,
    })
}
