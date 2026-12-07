//! 布局只消费语义类型，禁止将未解析路径伪装成零大小值。
use super::{
    ast::ItemKind,
    semantics::{
        CheckedSemantics,
        model::{Model, Ty},
    },
};
use crate::{Diagnostic, DiagnosticCode};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
mod borrow;
mod concrete;
mod foreign;

/// 已通过完整布局/借用/ABI 校验的内建前缀布局快照，供后续同目标会话跳过十万次内建类型重算。
pub(crate) struct PrefixLayoutCache {
    prefix_modules: usize,
    prefix_nominals: usize,
    primitives_seen: u32,
    named_complete: Vec<Option<Layout>>,
    complete: HashMap<Ty, Layout>,
    layouts: Vec<Layout>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Layout {
    pub size: u64,
    pub align: u64,
}

#[derive(Clone, Copy)]
enum AggregateKind {
    Ordered,
    Packed,
    Union,
}

const DEFAULT_TAG: Layout = Layout { size: 1, align: 1 };

/// 非递归、布局恒定的 24 种基础语义类型，用 24-bit 掩码记录出现集合（零哈希、零分配）。
const PRIMITIVE_LAYOUTS: [Layout; 24] = [
    Layout { size: 0, align: 1 },  // 0: Unit
    Layout { size: 0, align: 1 },  // 1: Never
    Layout { size: 1, align: 1 },  // 2: Bool
    Layout { size: 4, align: 4 },  // 3: Char
    Layout { size: 4, align: 4 },  // 4: TypeId
    Layout { size: 8, align: 8 },  // 5: Formatter
    Layout { size: 16, align: 8 }, // 6: String
    Layout { size: 16, align: 8 }, // 7: Range
    Layout { size: 0, align: 1 },  // 8: ChanClosed
    Layout { size: 1, align: 1 },  // 9: TrySendErr
    Layout { size: 1, align: 1 },  // 10: TryRecvErr
    Layout { size: 8, align: 8 },  // 11: Panic
    Layout { size: 1, align: 1 },  // 12: i8
    Layout { size: 2, align: 2 },  // 13: i16
    Layout { size: 4, align: 4 },  // 14: i32
    Layout { size: 8, align: 8 },  // 15: i64
    Layout {
        size: 16,
        align: 16,
    }, // 16: i128
    Layout { size: 1, align: 1 },  // 17: u8
    Layout { size: 2, align: 2 },  // 18: u16
    Layout { size: 4, align: 4 },  // 19: u32
    Layout { size: 8, align: 8 },  // 20: u64
    Layout {
        size: 16,
        align: 16,
    }, // 21: u128
    Layout { size: 4, align: 4 },  // 22: f32
    Layout { size: 8, align: 8 },  // 23: f64
];

#[inline]
fn primitive_slot(ty: &Ty) -> Option<u32> {
    Some(match ty {
        Ty::Unit => 0,
        Ty::Never => 1,
        Ty::Bool => 2,
        Ty::Char => 3,
        Ty::TypeId => 4,
        Ty::Formatter => 5,
        Ty::String => 6,
        Ty::Range => 7,
        Ty::ChanClosed => 8,
        Ty::TrySendErr => 9,
        Ty::TryRecvErr => 10,
        Ty::Panic => 11,
        Ty::Int {
            signed: true,
            bits: 8,
        } => 12,
        Ty::Int {
            signed: true,
            bits: 16,
        } => 13,
        Ty::Int {
            signed: true,
            bits: 32,
        } => 14,
        Ty::Int {
            signed: true,
            bits: 64,
        } => 15,
        Ty::Int {
            signed: true,
            bits: 128,
        } => 16,
        Ty::Int {
            signed: false,
            bits: 8,
        } => 17,
        Ty::Int {
            signed: false,
            bits: 16,
        } => 18,
        Ty::Int {
            signed: false,
            bits: 32,
        } => 19,
        Ty::Int {
            signed: false,
            bits: 64,
        } => 20,
        Ty::Int {
            signed: false,
            bits: 128,
        } => 21,
        Ty::Float(32) => 22,
        Ty::Float(64) => 23,
        _ => return None,
    })
}

pub fn form_and_layout(
    model: &Model<'_>,
    semantics: &CheckedSemantics,
    target: crate::TargetName,
) -> Result<Vec<Layout>, Vec<Diagnostic>> {
    form_and_layout_with_prefix(model, semantics, target, None)
}

pub(crate) fn form_and_layout_with_prefix(
    model: &Model<'_>,
    semantics: &CheckedSemantics,
    target: crate::TargetName,
    prefix: Option<&crate::sema_prefix::SemaPrefix>,
) -> Result<Vec<Layout>, Vec<Diagnostic>> {
    model
        .validate_linkage(&semantics.linkage, target)
        .map_err(|error| vec![error])?;
    if let Some(prefix) = prefix
        && can_use_prefix_layouts(model, semantics, prefix)
    {
        return form_and_layout_prefix_path(model, semantics, target, prefix);
    }
    let mut arena = Layouts::new_collecting(model, semantics, None);
    for body in &semantics.bodies {
        check_body_layouts(&mut arena, model, body, target)?;
    }
    for (index, nominal) in model.nominal.iter().enumerate() {
        check_nominal_layout(&mut arena, index, nominal)?;
    }
    arena.validate_abi(target).map_err(|error| vec![error])?;
    Ok(finalize_layouts(&arena, None))
}

fn can_use_prefix_layouts(
    model: &Model<'_>,
    semantics: &CheckedSemantics,
    prefix: &crate::sema_prefix::SemaPrefix,
) -> bool {
    let prefix_modules = prefix.identities().items.len();
    if model.modules.len() < prefix_modules
        || !semantics
            .bodies
            .shares_prefix_with(&prefix.checked().bodies)
        || !model.modules[..prefix_modules]
            .iter()
            .all(|module| module.builtin && prefix.covers_module(&module.path))
    {
        return false;
    }
    // 确认内建隐藏类型解析未被会话改写。
    let prefix_hidden = &prefix.checked().hidden_types;
    semantics.hidden_types.len() >= prefix_hidden.len()
        && semantics.hidden_types[..prefix_hidden.len()] == prefix_hidden[..]
}

fn form_and_layout_prefix_path(
    model: &Model<'_>,
    semantics: &CheckedSemantics,
    target: crate::TargetName,
    prefix: &crate::sema_prefix::SemaPrefix,
) -> Result<Vec<Layout>, Vec<Diagnostic>> {
    let prefix_modules = prefix.identities().items.len();
    let prefix_nominals = model
        .nominal
        .iter()
        .take_while(|nominal| nominal.definition.module < prefix_modules)
        .count();
    debug_assert!(
        model.nominal[prefix_nominals..]
            .iter()
            .all(|nominal| nominal.definition.module >= prefix_modules)
    );
    if let Some(cached) = prefix.cached_layouts(target)
        && cached.prefix_modules == prefix_modules
        && cached.prefix_nominals == prefix_nominals
    {
        let mut arena = Layouts::new_collecting(model, semantics, Some(&cached));
        for body in semantics.bodies.suffix() {
            check_body_layouts(&mut arena, model, body, target)?;
        }
        for (offset, nominal) in model.nominal[prefix_nominals..].iter().enumerate() {
            check_nominal_layout(&mut arena, prefix_nominals + offset, nominal)?;
        }
        arena
            .validate_abi_range(target, prefix_modules..model.modules.len())
            .map_err(|error| vec![error])?;
        return Ok(finalize_layouts(&arena, Some(&cached)));
    }
    // 首次遇到该目标：先校验内建前缀并冻结快照，再继续校验后缀，保证两次结果完全一致。
    let mut arena = Layouts::new_collecting(model, semantics, None);
    for body in semantics.bodies.prefix() {
        check_body_layouts(&mut arena, model, body, target)?;
    }
    for (index, nominal) in model.nominal[..prefix_nominals].iter().enumerate() {
        check_nominal_layout(&mut arena, index, nominal)?;
    }
    arena
        .validate_abi_range(target, 0..prefix_modules)
        .map_err(|error| vec![error])?;
    let snapshot = Arc::new(PrefixLayoutCache {
        prefix_modules,
        prefix_nominals,
        primitives_seen: arena.primitives_seen,
        named_complete: arena.named_complete[..prefix_nominals].to_vec(),
        complete: arena.complete.clone(),
        layouts: finalize_layouts(&arena, None),
    });
    prefix.store_layouts(target, snapshot);
    for body in semantics.bodies.suffix() {
        check_body_layouts(&mut arena, model, body, target)?;
    }
    for (offset, nominal) in model.nominal[prefix_nominals..].iter().enumerate() {
        check_nominal_layout(&mut arena, prefix_nominals + offset, nominal)?;
    }
    arena
        .validate_abi_range(target, prefix_modules..model.modules.len())
        .map_err(|error| vec![error])?;
    Ok(finalize_layouts(&arena, None))
}

fn check_body_layouts(
    arena: &mut Layouts<'_, '_>,
    model: &Model<'_>,
    body: &super::semantics::CheckedBody,
    target: crate::TargetName,
) -> Result<(), Vec<Diagnostic>> {
    for ty in body
        .slots
        .iter()
        .chain(body.expressions.iter().map(|(_, ty)| ty))
    {
        arena.layout(ty).map_err(|error| vec![error])?;
    }
    for operation in &body.memory_operations {
        arena.check_memory(operation).map_err(|error| vec![error])?;
    }
    for plan in &body.assembly {
        arena.check_assembly(plan).map_err(|error| vec![error])?;
    }
    for check in &body.borrow_checks {
        arena.check_borrow(check).map_err(|error| {
            vec![Diagnostic::error(
                error.code(),
                error.message(),
                Some(
                    model.modules[body.definition.module].arena.exprs[check.expression.0 as usize]
                        .span
                        .clone(),
                ),
            )]
        })?;
    }
    arena
        .check_native_body(body, target)
        .map_err(|error| vec![error])
}

fn check_nominal_layout(
    arena: &mut Layouts<'_, '_>,
    index: usize,
    nominal: &super::semantics::model::Nominal,
) -> Result<(), Vec<Diagnostic>> {
    if !nominal.params.is_empty() {
        return Ok(());
    }
    arena
        .layout(&Ty::Named(index, Vec::new()))
        .map_err(|error| vec![error])?;
    for variant in &nominal.variants {
        for field in &variant.fields {
            arena.layout(&field.ty).map_err(|error| vec![error])?;
        }
    }
    Ok(())
}

fn finalize_layouts(arena: &Layouts<'_, '_>, prefix: Option<&PrefixLayoutCache>) -> Vec<Layout> {
    let mut layouts = match prefix {
        Some(cached) => {
            let new_prims = arena.primitives_seen & !cached.primitives_seen;
            let mut out = Vec::with_capacity(
                cached.layouts.len()
                    + new_prims.count_ones() as usize
                    + arena.named_complete.len()
                    + arena.complete.len(),
            );
            out.extend_from_slice(&cached.layouts);
            let mut bits = new_prims;
            while bits != 0 {
                let slot = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                out.push(PRIMITIVE_LAYOUTS[slot]);
            }
            for (index, &slot) in arena.named_complete.iter().enumerate() {
                if let Some(layout) = slot
                    && cached
                        .named_complete
                        .get(index)
                        .copied()
                        .flatten()
                        .is_none()
                {
                    out.push(layout);
                }
            }
            out.extend(arena.complete.values().copied());
            out
        }
        None => {
            let named_count = arena
                .named_complete
                .iter()
                .filter(|slot| slot.is_some())
                .count();
            let mut out = Vec::with_capacity(
                arena.complete.len() + named_count + arena.primitives_seen.count_ones() as usize,
            );
            let mut bits = arena.primitives_seen;
            while bits != 0 {
                let slot = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                out.push(PRIMITIVE_LAYOUTS[slot]);
            }
            out.extend(arena.named_complete.iter().flatten().copied());
            out.extend(arena.complete.values().copied());
            out
        }
    };
    layouts.sort_unstable_by_key(|layout| (layout.size, layout.align));
    layouts
}

impl<'m, 'a> Layouts<'m, 'a> {
    pub fn new(model: &'m Model<'a>, semantics: &'m CheckedSemantics) -> Self {
        Self {
            model,
            semantics,
            capturing: capturing_functions(model, semantics),
            primitives_seen: 0,
            named_complete: vec![None; model.nominal.len()],
            complete: HashMap::new(),
            prefix_cache: None,
            track_non_recursive: false,
            active: Vec::new(),
        }
    }

    fn new_collecting(
        model: &'m Model<'a>,
        semantics: &'m CheckedSemantics,
        prefix_cache: Option<&'m PrefixLayoutCache>,
    ) -> Self {
        Self {
            model,
            semantics,
            capturing: capturing_functions(model, semantics),
            primitives_seen: 0,
            named_complete: vec![None; model.nominal.len()],
            complete: HashMap::new(),
            prefix_cache,
            track_non_recursive: true,
            active: Vec::new(),
        }
    }
}

fn capturing_functions(model: &Model<'_>, semantics: &CheckedSemantics) -> Vec<Vec<bool>> {
    // 模块和 FnDecl 都是稠密编号；Vec<bool> 为每个现有函数保留一位。
    let mut capturing: Vec<_> = model
        .modules
        .iter()
        .map(|module| vec![false; module.arena.fns.len()])
        .collect();
    for plan in semantics.bodies.iter().flat_map(|body| &body.captures) {
        if let Some(id) = plan.function {
            debug_assert!(
                id.module < capturing.len() && (id.function as usize) < capturing[id.module].len()
            );
            capturing[id.module][id.function as usize] |= !plan.captures.is_empty();
        }
    }
    capturing
}

pub struct Layouts<'m, 'a> {
    model: &'m Model<'a>,
    semantics: &'m CheckedSemantics,
    capturing: Vec<Vec<bool>>,
    // 固定 24 种基础语义类型的出现位掩码，避免 20 万+次基础类型布局查询落入 HashMap。
    primitives_seen: u32,
    // 非泛型名义类型按 nominal 稠密下标直查，省去 Ty::Named(idx, []) 哈希与克隆。
    named_complete: Vec<Option<Layout>>,
    complete: HashMap<Ty, Layout>,
    prefix_cache: Option<&'m PrefixLayoutCache>,
    /// `form_and_layout` 需要按不同 `Ty` 统计唯一布局表；下游点查场景（concrete/universe）跳过非递归类型入表。
    track_non_recursive: bool,
    active: Vec<Ty>,
}
impl Layouts<'_, '_> {
    fn check_memory(
        &mut self,
        operation: &super::semantics::MemoryOperation,
    ) -> Result<(), Diagnostic> {
        use super::semantics::model::MemoryIntrinsic;
        let source = self.layout(&operation.value)?;
        let target = self.layout(&operation.result)?;
        let hidden = &self.semantics.hidden_types;
        match operation.kind {
            MemoryIntrinsic::Transmute => {
                if source
                    .zip(target)
                    .is_some_and(|(source, target)| source.size != target.size)
                {
                    return Err(invalid("transmute 的源类型与目标类型大小必须相同"));
                }
                if self.model.has_managed_value(&operation.value, hidden) == Some(true)
                    || self.model.has_managed_value(&operation.result, hidden) == Some(true)
                {
                    return Err(invalid("transmute 不能绕过 COW 或 resource 管理动作"));
                }
            }
            MemoryIntrinsic::PtrRead
            | MemoryIntrinsic::PtrWrite
            | MemoryIntrinsic::VolatileLoad
            | MemoryIntrinsic::VolatileStore => {
                if self.model.has_managed_value(&operation.value, hidden) == Some(true) {
                    return Err(invalid("按位指针访问不能绕过 COW 或 resource 管理动作"));
                }
            }
            MemoryIntrinsic::ReadUnaligned | MemoryIntrinsic::WriteUnaligned
                if self.model.is_bit_type(&operation.value, hidden) == Some(false) =>
            {
                return Err(invalid("未对齐访问只允许位类型"));
            }
            _ => {}
        }
        Ok(())
    }
    pub fn layout(&mut self, ty: &Ty) -> Result<Option<Layout>, Diagnostic> {
        if let Some(slot) = primitive_slot(ty) {
            debug_assert!((slot as usize) < PRIMITIVE_LAYOUTS.len());
            self.primitives_seen |= 1u32 << slot;
            return Ok(Some(PRIMITIVE_LAYOUTS[slot as usize]));
        }
        match ty {
            Ty::Param(_) | Ty::Projection(..) | Ty::Const(_) | Ty::Slice(_) => return Ok(None),
            Ty::Error | Ty::Var(_) => return Err(invalid("布局类型尚未收敛")),
            _ => {}
        }
        if let Ty::Named(index, args) = ty
            && args.is_empty()
        {
            if let Some(layout) = self.named_complete[*index] {
                return Ok(Some(layout));
            }
            if let Some(cached) = self.prefix_cache
                && let Some(layout) = cached.named_complete.get(*index).copied().flatten()
            {
                self.named_complete[*index] = Some(layout);
                return Ok(Some(layout));
            }
        }
        // 非递归指针/函数/闭包类型不可能形成布局递归，免去 active 栈克隆与压弹；
        // 下游查询模式不统计唯一表，直接零哈希返回。
        let non_recursive = match ty {
            Ty::Ptr(_) | Ty::Chan(_) | Ty::Join(_) => Some(Layout { size: 8, align: 8 }),
            Ty::Ref(inner) => Some(if matches!(**inner, Ty::Slice(_)) {
                Layout { size: 16, align: 8 }
            } else {
                Layout { size: 8, align: 8 }
            }),
            Ty::Function(..) | Ty::Dyn(_) => Some(Layout { size: 16, align: 8 }),
            Ty::Callable(id, _, _) => Some(if !self.capturing[id.module][id.function as usize] {
                Layout { size: 0, align: 1 }
            } else {
                Layout { size: 8, align: 8 }
            }),
            _ => None,
        };
        if let Some(layout) = non_recursive {
            if self.track_non_recursive
                && !self
                    .prefix_cache
                    .is_some_and(|cached| cached.complete.contains_key(ty))
                && !self.complete.contains_key(ty)
            {
                self.complete.insert(ty.clone(), layout);
            }
            return Ok(Some(layout));
        }
        if let Some(&layout) = self.complete.get(ty) {
            return Ok(Some(layout));
        }
        if let Some(cached) = self.prefix_cache
            && let Some(&layout) = cached.complete.get(ty)
        {
            return Ok(Some(layout));
        }
        if self.active.contains(ty) {
            return Err(Diagnostic::error(
                DiagnosticCode::RecursiveType,
                "类型形成无限大小递归",
                None,
            ));
        }
        self.active.push(ty.clone());
        let result = self.compute(ty);
        self.active.pop();
        let result = result?;
        if let Some(layout) = result {
            if let Ty::Named(index, args) = ty
                && args.is_empty()
            {
                self.named_complete[*index] = Some(layout);
            } else {
                self.complete.insert(ty.clone(), layout);
            }
        }
        Ok(result)
    }
    fn compute(&mut self, ty: &Ty) -> Result<Option<Layout>, Diagnostic> {
        let word = Layout { size: 8, align: 8 };
        Ok(Some(match ty {
            Ty::Error | Ty::Var(_) => return Err(invalid("布局类型尚未收敛")),
            Ty::Param(_) | Ty::Projection(..) | Ty::Const(_) => return Ok(None),
            Ty::Opaque(id, _) => {
                if !self.model.opaque_requires_definition(*id) {
                    return Ok(None);
                }
                return self.layout(&self.model.hidden_type(ty, &self.semantics.hidden_types)?);
            }
            Ty::MaybeUninit(inner) => return self.layout(inner),
            Ty::Unit | Ty::Never => Layout { size: 0, align: 1 },
            Ty::Bool => Layout { size: 1, align: 1 },
            Ty::Char | Ty::TypeId => Layout { size: 4, align: 4 },
            Ty::Formatter => word,
            Ty::Int { bits, .. } | Ty::Float(bits) => Layout {
                size: u64::from(*bits) / 8,
                align: u64::from(*bits) / 8,
            },
            Ty::Ptr(_) | Ty::Chan(_) | Ty::Join(_) | Ty::Panic => word,
            Ty::ChanClosed => Layout { size: 0, align: 1 },
            Ty::TrySendErr | Ty::TryRecvErr => Layout { size: 1, align: 1 },
            Ty::Ref(t) => {
                if matches!(**t, Ty::Slice(_)) {
                    Layout { size: 16, align: 8 }
                } else {
                    word
                }
            }
            Ty::Slice(_) => return Ok(None),
            Ty::String | Ty::Function(..) | Ty::Dyn(_) | Ty::Range => Layout { size: 16, align: 8 },
            Ty::Callable(id, _, _) => {
                if !self.capturing[id.module][id.function as usize] {
                    Layout { size: 0, align: 1 }
                } else {
                    Layout { size: 8, align: 8 }
                }
            }
            Ty::Array(elem, n) => {
                let Some(n) = n.known() else {
                    return Ok(None);
                };
                let Some(elem) = self.layout(elem)? else {
                    return Ok(None);
                };
                Layout {
                    size: elem
                        .size
                        .checked_mul(n)
                        .ok_or_else(|| invalid("数组布局溢出"))?,
                    align: elem.align,
                }
            }
            Ty::Tuple(ts) => {
                let Some(layout) = self.aggregate(ts.iter(), AggregateKind::Ordered)? else {
                    return Ok(None);
                };
                layout
            }
            Ty::Option(t) => {
                let Some(payload) = self.layout(t)? else {
                    return Ok(None);
                };
                tagged(payload, DEFAULT_TAG)?
            }
            Ty::Result(t, e) => {
                let (Some(t), Some(e)) = (self.layout(t)?, self.layout(e)?) else {
                    return Ok(None);
                };
                tagged(
                    Layout {
                        size: t.size.max(e.size),
                        align: t.align.max(e.align),
                    },
                    DEFAULT_TAG,
                )?
            }
            Ty::Named(index, _) => return self.nominal_layout(ty, *index),
        }))
    }
    fn nominal_layout(&mut self, ty: &Ty, index: usize) -> Result<Option<Layout>, Diagnostic> {
        let nominal = &self.model.nominal[index];
        let repr = nominal.repr;
        let item = &self.model.modules[nominal.definition.module].arena.items
            [nominal.definition.item.0 as usize];
        let variants = if nominal.params.is_empty() {
            Cow::Borrowed(nominal.variants.as_slice())
        } else {
            Cow::Owned(self.model.variants(ty).expect("名义类型字段"))
        };
        if repr.tag.is_some() && !nominal.is_enum {
            return Err(invalid("整数 repr 只允许用于枚举"));
        }
        if repr.transparent() {
            if !matches!(item.kind, ItemKind::Struct { .. }) {
                return Err(invalid("transparent 只允许结构体或 newtype"));
            }
            let mut nonzero = None;
            for field in &variants[0].fields {
                let Some(layout) = self.layout(&field.ty)? else {
                    return Ok(None);
                };
                if layout.size != 0 && nonzero.replace(layout).is_some() {
                    return Err(invalid("transparent 必须恰好有一个非 ZST 字段"));
                }
            }
            let Some(layout) = nonzero else {
                return Err(invalid("transparent 必须恰好有一个非 ZST 字段"));
            };
            if repr.align > layout.align {
                return Err(invalid("transparent 不能改变唯一非 ZST 字段的对齐"));
            }
            return Ok(Some(layout));
        }
        let kind = match item.kind {
            ItemKind::Union { .. } => AggregateKind::Union,
            ItemKind::Struct { .. } if repr.packed() => AggregateKind::Packed,
            ItemKind::Struct { .. } | ItemKind::Enum { .. } => AggregateKind::Ordered,
            _ => return Err(invalid("布局要求名义类型声明")),
        };
        if nominal.is_enum && repr.packed() {
            return Err(invalid("packed 不能用于枚举"));
        }
        let mut layout = Layout { size: 0, align: 1 };
        for variant in variants.iter() {
            let Some(payload) =
                self.aggregate(variant.fields.iter().map(|field| &field.ty), kind)?
            else {
                return Ok(None);
            };
            layout.size = layout.size.max(payload.size);
            layout.align = layout.align.max(payload.align);
        }
        if nominal.is_enum && !variants.is_empty() {
            let tag = repr.tag.map_or(DEFAULT_TAG, |(_, bits)| Layout {
                size: u64::from(bits) / 8,
                align: u64::from(bits) / 8,
            });
            layout = tagged(layout, tag)?;
        }
        layout.align = layout.align.max(repr.align);
        layout.size = align_up(layout.size, layout.align)?;
        Ok(Some(layout))
    }
    fn aggregate<'t>(
        &mut self,
        fields: impl Iterator<Item = &'t Ty>,
        kind: AggregateKind,
    ) -> Result<Option<Layout>, Diagnostic> {
        let mut total = Layout { size: 0, align: 1 };
        for ty in fields {
            let Some(layout) = self.layout(ty)? else {
                return Ok(None);
            };
            if !matches!(kind, AggregateKind::Ordered)
                && self.model.is_bit_type(ty, &self.semantics.hidden_types) == Some(false)
            {
                return Err(invalid("union 与 packed 字段必须是位类型"));
            }
            aggregate_field(&mut total, layout, kind)?;
        }
        total.size = align_up(total.size, total.align)?;
        Ok(Some(total))
    }
}
fn aggregate_field(
    total: &mut Layout,
    field: Layout,
    kind: AggregateKind,
) -> Result<u64, Diagnostic> {
    let align = if matches!(kind, AggregateKind::Packed) {
        1
    } else {
        field.align
    };
    let offset = if matches!(kind, AggregateKind::Union) {
        0
    } else {
        align_up(total.size, align)?
    };
    total.size = total.size.max(
        offset
            .checked_add(field.size)
            .ok_or_else(|| invalid("聚合布局溢出"))?,
    );
    total.align = total.align.max(align);
    Ok(offset)
}

fn tagged(payload: Layout, tag: Layout) -> Result<Layout, Diagnostic> {
    let align = payload.align.max(tag.align);
    let size = align_up(tag.size, payload.align)?
        .checked_add(payload.size)
        .ok_or_else(|| invalid("枚举布局溢出"))?;
    Ok(Layout {
        size: align_up(size, align)?,
        align,
    })
}
fn align_up(size: u64, align: u64) -> Result<u64, Diagnostic> {
    debug_assert!(align.is_power_of_two());
    size.checked_add(align - 1)
        .map(|s| s & !(align - 1))
        .ok_or_else(|| invalid("布局对齐溢出"))
}
fn invalid(message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::InvalidType, message, None)
}
