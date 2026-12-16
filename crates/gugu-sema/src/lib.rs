#![forbid(unsafe_code)]

//! 语义层：词法、语法、cfg、源码宏展开、名称解析、类型检查、早期 comptime 与 HIR 冻结。
//!
//! 本 crate 的产物止于冻结 HIR 与类型检查表（`semantics::SemaWorld`）；generic GIR、单态化、
//! late comptime、全程序分析与后端都在上层。内建块的 sema 层物化表由 [`sema_prefix::SemaPrefix`]
//! 安装，GIR 层物化表不进入本层。只依赖 `gugu-base` 与 `gugu-runtime-abi`。

use gugu_base::{canonical, diagnostics, query, source, target};

use diagnostics::{Diagnostic, DiagnosticCode, Severity};
use source::{ExpansionId, SourceFileId, SourceMap, Span};
use target::TargetName;

pub mod array_length;
pub mod ast;
pub mod attr;
pub mod cfg;
pub mod docs;
pub mod expand;
pub mod format;
pub mod hir;
pub mod intern;
pub mod lex;
pub mod modules;
pub mod names;
pub mod parse;
pub mod parsed_prefix;
pub mod sema_prefix;
pub mod semantics;
mod spelling;
pub mod string;
pub mod token;
pub mod types;

pub use lex::lex;
pub use parse::parse;

/// 一个已完成词法、语法与 cfg 配置的源码模块。
#[derive(Clone, Debug)]
pub struct ParsedModule {
    pub path: String,
    /// 所属 package 的独立名称与 cfg 作用域；内建和独立源码输入不设此字段。
    pub package: Option<std::sync::Arc<modules::PackageScope>>,
    pub file: ast::AstFile,
    pub arena: ast::AstArena,
    pub tokens: token::TokenBuffer,
    pub configured: cfg::ConfiguredAst,
    /// 派生 impl 与原名义声明的模块内 ItemId；随 AST 展开构造，不是跨会话状态。
    pub derived_impls: Vec<(ast::ItemId, ast::ItemId)>,
    /// 该模块来自 compiler 内建的源树登记，而不是用户源码。
    ///
    /// `std.option`、`std.runtime` 等公开标准库模块是 package API。`std.prelude`、`std.runtime.*` 与
    /// `runtime.*` 仍是私有实现：用户源码不能声明 `std` 根，也不能导入这些私有模块。
    pub builtin: bool,
}

impl ParsedModule {
    // 配置表以原语句 ID 为键；反向回查词法绑定时也不能看到已删除的语句。
    pub(crate) fn active_statements(
        &self,
        stmts: ast::AstRange<ast::StmtId>,
    ) -> impl DoubleEndedIterator<Item = ast::StmtId> + '_ {
        stmts
            .as_slice(&self.arena.stmt_ids)
            .iter()
            .copied()
            .filter(|&id| self.configured.stmt_active(id))
    }

    // 切片内的相对下标不是参数在 arena 中的绝对位置。
    pub(crate) fn active_params(
        &self,
        params: ast::AstRange<ast::Param>,
    ) -> impl Iterator<Item = &ast::Param> + Clone {
        params
            .as_slice(&self.arena.params)
            .iter()
            .enumerate()
            .filter_map(move |(i, param)| {
                self.configured
                    .param_active(params.start as usize + i)
                    .then_some(param)
            })
    }

    pub(crate) fn active_match_arms(
        &self,
        arms: ast::AstRange<ast::MatchArm>,
    ) -> impl Iterator<Item = &ast::MatchArm> {
        arms.as_slice(&self.arena.match_arms)
            .iter()
            .enumerate()
            .filter_map(move |(i, arm)| {
                self.configured
                    .match_arm_active(arms.start as usize + i)
                    .then_some(arm)
            })
    }

    // 按原表达式 ID 查配置，过滤后的顺序才对应元素或形参位置。
    pub(crate) fn active_exprs(
        &self,
        exprs: ast::AstRange<ast::ExprId>,
    ) -> impl Iterator<Item = ast::ExprId> + Clone + '_ {
        exprs
            .as_slice(&self.arena.expr_ids)
            .iter()
            .copied()
            .filter(|&id| self.configured.expr_active(id))
    }

    pub(crate) fn active_field_exprs(
        &self,
        fields: ast::AstRange<ast::FieldExpr>,
    ) -> impl Iterator<Item = &ast::FieldExpr> {
        fields
            .as_slice(&self.arena.field_exprs)
            .iter()
            .enumerate()
            .filter_map(move |(i, field)| {
                self.configured
                    .field_expr_active(fields.start as usize + i)
                    .then_some(field)
            })
    }

    pub fn local_path(&self) -> &str {
        self.package.as_ref().map_or(self.path.as_str(), |package| {
            self.path
                .strip_prefix(&package.namespace)
                .unwrap()
                .trim_start_matches('.')
        })
    }
}

/// 探针入口程序所在的内建源前缀。
const ENTRY_ONLY_BUILTIN_SOURCES: &str = "std/runtime/fixtures/";

/// 探针专用内建源：探针库与探针入口程序。
///
/// 它们随 `runtime-gc-probes` 特性进入 artifact 源表，只供 `CompileInput::RuntimeGcProbe`
/// 的编译安装。普通编译一旦安装：探针库会把自身的大拷贝诊断混进用户诊断，探针入口程序会为
/// 本不属于该程序的 `main` 多派生一份世界，且其中 `#[cfg(runtime_gc_case = ...)]` 的选择
/// 函数在探针编译之外全部落空。
pub fn is_probe_builtin_source(logical_path: &str) -> bool {
    logical_path == "std/runtime/gc_probes.gg"
        || logical_path.starts_with(ENTRY_ONLY_BUILTIN_SOURCES)
}

/// 内建块的包身份：artifact 源表在用户 package 之外，必须与任何用户包身份区分。
pub const BUILTIN_PACKAGE_IDENTITY: &str = "builtin";
