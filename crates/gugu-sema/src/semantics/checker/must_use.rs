//! `unused_must_use`：丢掉 `Option`、`Result`、`#[must_use]` 类型或函数的值。
use super::super::output::{CheckedSemantics, MustUseSite};
use super::*;
use crate::ParsedModule;
use crate::attr::{self, LintLevel};
use crate::diagnostics::{Diagnostic, Severity};
use crate::source::SourceMap;

impl Checker<'_, '_> {
    pub(super) fn finish_must_use(&mut self) {
        for index in 0..self.slots.len() {
            let initialized = self.state.initialized.get(index) == Some(&true);
            if initialized && !self.slot_reads[index] && self.slot_must_use(index) {
                let slot = &self.slots[index];
                self.must_use_sites.push(slot.location);
            }
        }
    }

    // 只记本次调用选中的函数或方法；函数值本身不是它的返回值。
    pub(super) fn record_must_use_call(&mut self, definition: DefRef) {
        if let Some(call) = self.call_site
            && self.item_must_use(definition)
        {
            self.must_use_calls.insert(call.0);
        }
    }

    pub(super) fn note_discarded_must_use(&mut self, id: ExprId, ty: &Ty) {
        if self.type_must_use(ty) || self.call_must_use(id) {
            let site = MustUseSite::from_span(&self.arena().exprs[id.0 as usize].span);
            self.must_use_sites.push(site);
        }
    }

    pub(super) fn note_unbound_must_use(&mut self, before: usize, ty: &Ty, span: &Span) {
        if self.slots.len() == before && self.type_must_use(ty) {
            self.must_use_sites.push(MustUseSite::from_span(span));
        }
    }

    pub(super) fn bind_must_use(&mut self, first: usize, pat: PatId, id: ExprId, ty: &Ty) {
        if self.slots.len() == first {
            self.note_discarded_must_use(id, ty);
        } else if matches!(self.arena().pats[pat.0 as usize].kind, PatKind::Ident(_)) {
            self.assign_must_use(first, id);
        }
    }

    pub(super) fn assign_must_use(&mut self, slot: usize, id: ExprId) {
        if self.call_must_use(id) {
            self.slots[slot].must_use_result = true;
        }
    }

    fn slot_must_use(&self, index: usize) -> bool {
        let slot = &self.slots[index];
        slot.must_use_result || self.type_must_use(&slot.ty)
    }

    fn type_must_use(&self, ty: &Ty) -> bool {
        match self.resolve(ty) {
            Ty::Option(_) | Ty::Result(_, _) => true,
            Ty::Named(index, _) => self.item_must_use(self.model.nominal[index].definition),
            _ => false,
        }
    }

    fn item_must_use(&self, definition: DefRef) -> bool {
        let item = &self.model.modules[definition.module].arena.items[definition.item.0 as usize];
        self.model
            .has_attribute(definition.module, item.attributes, "must_use")
    }

    fn call_must_use(&self, mut id: ExprId) -> bool {
        while let ExprKind::Paren(inner) = self.arena().exprs[id.0 as usize].kind {
            id = inner;
        }
        self.must_use_calls.contains(&id.0)
    }
}

pub fn lints(
    modules: &[ParsedModule],
    semantics: &CheckedSemantics,
    sources: &SourceMap,
) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    for body in &semantics.bodies {
        let Some(module) = modules.get(body.definition.module) else {
            continue;
        };
        let mut seen = BTreeSet::new();
        for site in &body.must_use {
            // 同一丢弃位置不因清理块的退出路径数量而重复报告。
            if !body.cleanup.is_empty() && !seen.insert(*site) {
                continue;
            }
            if let Some(diagnostic) = lint_site(module, sources, site) {
                diagnostics.push(diagnostic);
            }
        }
    }
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity() == Severity::Error)
    {
        Err(diagnostics)
    } else {
        Ok(diagnostics)
    }
}

fn lint_site(module: &ParsedModule, sources: &SourceMap, site: &MustUseSite) -> Option<Diagnostic> {
    let span = site.span(sources);
    let level = attr::lint_level(module, sources, &span, attr::UNUSED_MUST_USE);
    if matches!(level, LintLevel::Allow) {
        return None;
    }
    Some(Diagnostic::new(
        match level {
            LintLevel::Warn => Severity::Warning,
            LintLevel::Deny | LintLevel::Forbid => Severity::Error,
            LintLevel::Allow => return None,
        },
        DiagnosticCode::UnusedMustUse,
        "丢掉了必须使用的值；用 `_ =` 显式丢弃，或读取该绑定",
        Some(span),
        u32::MAX,
    ))
}
