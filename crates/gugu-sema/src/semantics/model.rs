//! 语义类型和声明身份；名义下标只用于当前模块集合的稠密访问。
use super::super::{
    ParsedModule,
    ast::*,
    intern::Symbol,
    names::{NameResolution, Namespace, ResolvedTarget},
};
use crate::{Diagnostic, DiagnosticCode};
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
mod attributes;
mod const_generics;
mod derive;
mod discriminants;
pub use crate::array_length::ArrayLength;
pub use attributes::Representation;
mod lang;
pub(super) use super::comptime::eval::ConstantValue;
pub use lang::MemoryIntrinsic;
pub use lang::PlatformIntrinsic;
pub use lang::RuntimeIntrinsic;
pub use lang::RuntimeMachineIntrinsic;
pub(crate) use lang::compiler_owned_item;
mod kinds;
pub use kinds::{CallableId, Constructor, DefRef, FieldInfo, Nominal, Ty};
mod substitution;
pub use substitution::substitute;
mod paths;
#[cfg(test)]
mod tests;
/// 携带泛型、APIT 或 comptime 参数的函数跨度，按模块内 FnId 逆序紧致存储。
#[derive(Clone, Copy)]
pub(super) struct ParamFnSpan {
    pub(super) file: crate::SourceFileId,
    pub(super) expansion: crate::ExpansionId,
    pub(super) start: u32,
    pub(super) end: u32,
    pub(super) function: u32,
}

type SpanKey = (
    crate::SourceFileId,
    crate::source::SourceTableId,
    crate::ExpansionId,
    u32,
    u32,
);

pub struct Model<'a> {
    pub modules: &'a [ParsedModule],
    /// 由 `RuntimeResources` 以 `Runtime` 角色注入的模块下标；GC 控制原语的授权依据。
    pub runtime_sources: std::collections::BTreeSet<usize>,
    pub nominal: Vec<Nominal>,
    nominal_by_def: HashMap<DefRef, usize>,
    /// 非泛型枚举的变体名 → `(nominal 下标, variant 下标)`，加速 `constructor` 无限定查找。
    non_generic_enum_variants: HashMap<String, Vec<(usize, usize)>>,
    hasher_nominal: Option<usize>,
    formatter_nominal: Option<usize>,
    std_text_module: Option<usize>,
    std_math_module: Option<usize>,
    pub traits: super::traits::Traits,
    pub(super) opaques: super::opaque::Opaques,
    pub(super) foreign: super::foreign::Foreign,
    names: &'a NameResolution,
    // comptime 求值资源边界；由 compiler profile 固定，测试可注入更小的边界。
    pub(super) eval_profile: super::comptime::eval::EvalProfile,
    pub(super) constant_types: super::checker::constant_types::ConstantTypes,
    /// `embed_file` 的编译输入根；内存源码等无文件系统边界的输入为 `None`。
    pub embed: Option<super::comptime::embed::EmbedHost>,
    // 模块/FnDecl 编号稠密；匿名闭包没有具名 ItemId，不参与函数地址的初始化依赖。
    function_items: Vec<Vec<Option<ItemId>>>,
    /// 每个模块内实际可能向 `parameters_at` 贡献绑定的函数列表（按 `FnId` 逆序）。
    param_fns: Vec<Vec<ParamFnSpan>>,
    /// 每个模块中所有 comptime 泛型参数与 comptime 值形参的名字集合。
    comptime_param_names: Vec<HashSet<&'a str>>,
    /// 仅在模块实际查询 comptime 参数依赖时，登记单段路径的源码位置索引。
    const_path_occurrences: Vec<OnceCell<const_generics::SinglePathOccurrences>>,
    local_items_by_name: Vec<HashMap<&'a str, Vec<ItemId>>>,
    imports_by_alias: Vec<HashMap<&'a str, Vec<usize>>>,
    module_path_index: HashMap<&'a str, usize>,
    builtin_module_path_index: HashMap<&'a str, usize>,
    items_by_span: Vec<HashMap<SpanKey, ItemId>>,
    name_fingerprint: [u8; 32],
}
impl<'a> Model<'a> {
    pub fn atomic_value<'t>(&self, ty: &'t Ty) -> Option<&'t Ty> {
        let Ty::Named(id, arguments) = ty.strip_refs() else {
            return None;
        };
        let nominal = &self.nominal[*id];
        let module = &self.modules[nominal.definition.module];
        (nominal.name == "Atomic" && module.builtin && module.path == "std.sync")
            .then(|| arguments.first())
            .flatten()
    }

    pub(super) fn vec_module(&self, ty: &Ty) -> Option<usize> {
        let Ty::Named(id, _) = ty.strip_refs() else {
            return None;
        };
        let nominal = &self.nominal[*id];
        let module = &self.modules[nominal.definition.module];
        (nominal.name == "Vec" && module.builtin && module.path == "std.vec")
            .then_some(nominal.definition.module)
    }

    pub(super) fn hasher_type(&self) -> Ty {
        self.hasher_nominal
            .map_or(Ty::Error, |index| Ty::Named(index, Vec::new()))
    }

    pub(super) fn formatter_type(&self) -> Ty {
        self.formatter_nominal
            .map_or(Ty::Formatter, |index| Ty::Named(index, Vec::new()))
    }

    pub(super) fn location_ty(&self) -> Option<Ty> {
        let module = *self.builtin_module_path_index.get("std.src")?;
        let definition = self.resolve(module, &["Location"]).ok()?;
        Some(Ty::Named(self.nominal_index(definition)?, Vec::new()))
    }

    #[inline]
    pub(super) fn nominal_index(&self, def: DefRef) -> Option<usize> {
        self.nominal_by_def.get(&def).copied()
    }

    #[inline]
    pub(super) fn param_fns(&self, module: usize) -> &[ParamFnSpan] {
        &self.param_fns[module]
    }

    pub fn name_fingerprint(&self) -> [u8; 32] {
        self.name_fingerprint
    }
    // 反射和常量求值继续使用已发布的类型名；仅诊断展开约束中的 trait 实参。
    pub fn describe(&self, ty: &Ty) -> String {
        self.render_type(ty, |bound| self.traits.interfaces[bound.id].name.clone())
    }

    pub(super) fn diagnostic_type(&self, ty: &Ty) -> String {
        self.render_type(ty, |bound| self.describe_bound(bound))
    }

    fn render_type(
        &self,
        ty: &Ty,
        trait_name: impl Fn(&super::traits::TraitRef) -> String + Copy,
    ) -> String {
        let describe = |ty: &Ty| self.render_type(ty, trait_name);
        let length = |n: &ArrayLength| {
            if n.inference_var().is_some() {
                "_".to_owned()
            } else {
                n.to_string()
            }
        };
        let list = |types: &[Ty]| types.iter().map(describe).collect::<Vec<_>>().join(", ");
        match ty {
            Ty::Error => "<错误类型>".into(),
            Ty::Var(_) => "_".into(),
            Ty::Never => "!".into(),
            Ty::Unit => "()".into(),
            Ty::Bool => "bool".into(),
            Ty::Int {
                signed: true,
                bits: 64,
            } => "int".into(),
            Ty::Int {
                signed: false,
                bits: 64,
            } => "uint".into(),
            Ty::Int {
                signed: false,
                bits: 8,
            } => "byte".into(),
            Ty::Int { signed, bits } => format!("{}{bits}", if *signed { 'i' } else { 'u' }),
            Ty::Float(64) => "float".into(),
            Ty::Float(bits) => format!("f{bits}"),
            Ty::Char => "char".into(),
            Ty::String => "string".into(),
            Ty::TypeId => "TypeId".into(),
            Ty::Opaque(_, _) => "impl Trait".into(),
            Ty::Dyn(bounds) => format!(
                "dyn {}",
                bounds
                    .iter()
                    .map(trait_name)
                    .collect::<Vec<_>>()
                    .join(" + ")
            ),
            Ty::Ref(t) => format!("&{}", describe(t)),
            Ty::Ptr(t) => format!("*{}", describe(t)),
            Ty::MaybeUninit(t) => format!("MaybeUninit[{}]", describe(t)),
            Ty::Slice(t) => format!("[{}]", describe(t)),
            Ty::Array(t, n) => format!("[{}; {}]", describe(t), length(n)),
            Ty::Const(n) => length(n),
            Ty::Tuple(ts) => format!("({}{})", list(ts), if ts.len() == 1 { "," } else { "" }),
            Ty::Function(ts, ret) => format!("fn({}) {}", list(ts), describe(ret)),
            Ty::Callable(id, arguments, signature) => {
                let function = &self.modules[id.module].arena.fns[id.function as usize];
                match function.name {
                    Some(name) => format!(
                        "函数项 {}[{}]: {}",
                        self.name(id.module, name),
                        list(arguments),
                        describe(signature)
                    ),
                    None => format!("闭包: {}", describe(signature)),
                }
            }
            Ty::Named(def, ts) => {
                let name = &self.nominal[*def].name;
                if ts.is_empty() {
                    name.clone()
                } else {
                    format!("{name}[{}]", list(ts))
                }
            }
            Ty::Param(name) => name.clone(),
            Ty::Projection(ty, interface, name) => {
                format!("<{} as {}>::{name}", describe(ty), trait_name(interface))
            }
            Ty::Formatter => "Formatter".into(),
            Ty::Range => "Range".into(),
            Ty::Option(t) => format!("Option[{}]", describe(t)),
            Ty::Result(t, e) => format!("Result[{}, {}]", describe(t), describe(e)),
            Ty::Chan(t) => format!("chan[{}]", describe(t)),
            Ty::Join(t) => format!("Join[{}]", describe(t)),
            Ty::ChanClosed => "ChanClosed".into(),
            Ty::TrySendErr => "TrySendErr".into(),
            Ty::TryRecvErr => "TryRecvErr".into(),
            Ty::Panic => "Panic".into(),
        }
    }
    /// 按完整来源查找首个同范围的声明，与 arena 顺序一致。
    pub(super) fn item_at_span(&self, module: usize, span: &crate::Span) -> Option<ItemId> {
        self.items_by_span[module].get(&span_key(span)).copied()
    }

    pub fn function_definition(&self, id: CallableId) -> Option<DefRef> {
        self.function_items[id.module][id.function as usize].map(|item| DefRef {
            module: id.module,
            item,
        })
    }
    /// 该模块是否来自 runtime 注入源；GC 控制原语的授权依据，不从模块名推断。
    pub fn is_runtime_source(&self, module: usize) -> bool {
        self.runtime_sources.contains(&module)
    }

    pub fn new(
        modules: &'a [ParsedModule],
        names: &'a NameResolution,
        runtime_paths: &std::collections::BTreeSet<String>,
    ) -> Result<Self, Vec<Diagnostic>> {
        Self::with_target(modules, names, runtime_paths, None)
    }

    pub(super) fn with_target(
        modules: &'a [ParsedModule],
        names: &'a NameResolution,
        runtime_paths: &std::collections::BTreeSet<String>,
        target: Option<crate::TargetName>,
    ) -> Result<Self, Vec<Diagnostic>> {
        let name_fingerprint = semantic_name_fingerprint(names, modules);
        let mut local_items_by_name = Vec::with_capacity(modules.len());
        let mut imports_by_alias = (0..modules.len())
            .map(|_| HashMap::<&str, Vec<usize>>::new())
            .collect::<Vec<_>>();
        let mut module_path_index = HashMap::with_capacity(modules.len());
        let mut builtin_module_path_index = HashMap::with_capacity(modules.len());
        let mut items_by_span = Vec::with_capacity(modules.len());
        for (module_index, module) in modules.iter().enumerate() {
            module_path_index
                .entry(module.path.as_str())
                .or_insert(module_index);
            if module.builtin {
                builtin_module_path_index
                    .entry(module.path.as_str())
                    .or_insert(module_index);
            }
            let item_len = module.arena.items.len();
            let mut local_items = HashMap::<&str, Vec<ItemId>>::with_capacity(item_len);
            let mut span_items = HashMap::with_capacity(item_len);
            for (item_index, item) in module.arena.items.iter().enumerate() {
                if let Some(name) = item.name {
                    local_items
                        .entry(module.tokens.intern.get_str(name))
                        .or_default()
                        .push(ItemId(item_index as u32));
                }
                span_items
                    .entry(span_key(&item.span))
                    .or_insert(ItemId(item_index as u32));
            }
            local_items_by_name.push(local_items);
            items_by_span.push(span_items);
        }
        for (import_index, import) in names.imports.iter().enumerate() {
            imports_by_alias[import.module.index()]
                .entry(import.alias.as_str())
                .or_default()
                .push(import_index);
        }
        let key = |path: &str| path.strip_suffix(".gg").unwrap_or(path).replace('/', ".");
        let runtime_modules: std::collections::BTreeSet<_> =
            runtime_paths.iter().map(|path| key(path)).collect();
        let runtime_sources: std::collections::BTreeSet<usize> = modules
            .iter()
            .enumerate()
            .filter(|(_, module)| runtime_modules.contains(&key(&module.path)))
            .map(|(index, _)| index)
            .collect();
        let mut model = Self {
            modules,
            runtime_sources,
            nominal: Vec::new(),
            nominal_by_def: HashMap::new(),
            non_generic_enum_variants: HashMap::new(),
            hasher_nominal: None,
            formatter_nominal: None,
            std_text_module: builtin_module_path_index.get("std.text").copied(),
            std_math_module: builtin_module_path_index.get("std.math").copied(),
            names,
            eval_profile: super::comptime::eval::EvalProfile::default(),
            constant_types: Default::default(),
            traits: super::traits::Traits::default(),
            opaques: super::opaque::Opaques::default(),
            foreign: super::foreign::Foreign::default(),
            embed: None,
            param_fns: vec![Vec::new(); modules.len()],
            comptime_param_names: modules
                .iter()
                .map(|module| {
                    let mut names = HashSet::new();
                    for parameter in &module.arena.generic_params {
                        if let GenericParamKind::Comptime { name, .. } = parameter.kind {
                            names.insert(module.tokens.intern.get_str(name));
                        }
                    }
                    for parameter in &module.arena.params {
                        if parameter.comptime
                            && let Some(pat) = parameter.pat
                            && let PatKind::Ident(symbol) = module.arena.pats[pat.0 as usize].kind
                        {
                            names.insert(module.tokens.intern.get_str(symbol));
                        }
                    }
                    names
                })
                .collect(),
            const_path_occurrences: modules.iter().map(|_| OnceCell::new()).collect(),
            local_items_by_name,
            imports_by_alias,
            module_path_index,
            builtin_module_path_index,
            items_by_span,
            name_fingerprint,
            function_items: modules
                .iter()
                .map(|module| {
                    let mut functions = vec![None; module.arena.fns.len()];
                    for (index, item) in module.arena.items.iter().enumerate() {
                        if let ItemKind::Function(function) = item.kind {
                            debug_assert!((function.0 as usize) < functions.len());
                            functions[function.0 as usize] = Some(ItemId(index as u32));
                        }
                    }
                    functions
                })
                .collect(),
        };
        for (module, m) in modules.iter().enumerate() {
            for (index, item) in m.arena.items.iter().enumerate() {
                if !m.configured.item_active(ItemId(index as u32)) {
                    continue;
                }
                let generics = match item.kind {
                    ItemKind::Struct { generics, .. }
                    | ItemKind::Enum { generics, .. }
                    | ItemKind::Union { generics, .. } => generics,
                    _ => continue,
                };
                let params = generics
                    .as_slice(&m.arena.generic_params)
                    .iter()
                    .map(|g| match g.kind {
                        GenericParamKind::Type { name, .. }
                        | GenericParamKind::Comptime { name, .. } => {
                            model.name(module, name).to_owned()
                        }
                    })
                    .collect();
                let definition = DefRef {
                    module,
                    item: ItemId(index as u32),
                };
                let repr = model
                    .representation(definition)
                    .map_err(|error| vec![error])?;
                let nominal_name = item
                    .name
                    .map(|s| model.name(module, s).to_owned())
                    .unwrap_or_default();
                let nominal_id = model.nominal.len();
                if m.builtin {
                    if nominal_name == "Hasher"
                        && m.path == "std.hash"
                        && model.hasher_nominal.is_none()
                    {
                        model.hasher_nominal = Some(nominal_id);
                    } else if nominal_name == "Formatter"
                        && m.path == "std.fmt"
                        && model.formatter_nominal.is_none()
                    {
                        model.formatter_nominal = Some(nominal_id);
                    }
                }
                model.nominal_by_def.insert(definition, nominal_id);
                model.nominal.push(Nominal {
                    definition,
                    repr,
                    name: nominal_name,
                    params,
                    variants: Vec::new(),
                    discriminants: Vec::new(),
                    is_enum: matches!(item.kind, ItemKind::Enum { .. }),
                });
            }
        }
        model.collect_foreign()?;
        model.collect_opaques().map_err(|error| vec![error])?;
        for (module, parsed) in modules.iter().enumerate() {
            let arena = &parsed.arena;
            let list = &mut model.param_fns[module];
            for (index, function) in arena.fns.iter().enumerate().rev() {
                let has_params = function.generics.len != 0
                    || model.opaques.apits_by_owner.contains_key(&CallableId {
                        module,
                        function: index as u32,
                    })
                    || function
                        .params
                        .as_slice(&arena.params)
                        .iter()
                        .any(|parameter| parameter.comptime);
                if has_params {
                    list.push(ParamFnSpan {
                        file: function.span.file(),
                        expansion: function.span.expansion(),
                        start: function.span.start(),
                        end: function.span.end(),
                        function: index as u32,
                    });
                }
            }
        }
        model.collect_traits().map_err(|error| vec![error])?;
        // 名义类型的字段也能请求数组长度，早于普通函数体的检查。
        if let Some(target) = target {
            model.constant_types.begin(target, modules);
        }
        model
            .validate_opaque_bounds()
            .map_err(|error| vec![error])?;
        for index in 0..model.nominal.len() {
            let def = model.nominal[index].definition;
            let m = &modules[def.module];
            let item = &m.arena.items[def.item.0 as usize];
            let params = model.nominal[index].definition;
            let generics = match item.kind {
                ItemKind::Struct { generics, .. }
                | ItemKind::Enum { generics, .. }
                | ItemKind::Union { generics, .. } => generics,
                _ => unreachable!(),
            };
            let params = generics
                .as_slice(&m.arena.generic_params)
                .iter()
                .map(|g| model.generic_binding(params.module, &g.kind))
                .collect();
            let field = |f: &Field, pos: usize| -> Result<FieldInfo, Diagnostic> {
                Ok(FieldInfo {
                    name: f
                        .name
                        .map(|s| model.name(def.module, s).to_owned())
                        .unwrap_or_else(|| pos.to_string()),
                    ty: model.form_inner(def.module, f.ty, &params, &mut Vec::new())?,
                    public: f.visibility == Visibility::Pub,
                })
            };
            let fields = |range: AstRange<Field>| -> Result<Vec<FieldInfo>, Diagnostic> {
                range
                    .as_slice(&m.arena.fields)
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| m.configured.field_active(range.start as usize + i))
                    .map(|(i, f)| field(f, i))
                    .collect()
            };
            let variants: Result<Vec<Constructor>, Diagnostic> = match &item.kind {
                ItemKind::Struct {
                    body: StructBody::Record(range),
                    ..
                }
                | ItemKind::Union { fields: range, .. } => fields(*range).map(|fields| {
                    vec![Constructor {
                        index: 0,
                        name: model.nominal[index].name.clone(),
                        fields,
                        record: true,
                    }]
                }),
                ItemKind::Struct {
                    body: StructBody::Newtype(f),
                    ..
                } => field(f, 0).map(|f| {
                    vec![Constructor {
                        index: 0,
                        name: model.nominal[index].name.clone(),
                        fields: vec![f],
                        record: false,
                    }]
                }),
                ItemKind::Enum { variants, .. } => variants
                    .as_slice(&m.arena.variants)
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| m.configured.variant_active(variants.start as usize + i))
                    .enumerate()
                    .map(|(index, (_, v))| {
                        Ok(Constructor {
                            index,
                            name: model.name(def.module, v.name).to_owned(),
                            fields: match v.kind {
                                VariantKind::Unit => Vec::new(),
                                VariantKind::Tuple(r) => fields(r)?
                                    .into_iter()
                                    .map(|mut field| {
                                        field.public = true;
                                        field
                                    })
                                    .collect(),
                                VariantKind::Struct(r) => fields(r)?,
                            },
                            record: matches!(v.kind, VariantKind::Struct(_)),
                        })
                    })
                    .collect(),
                _ => unreachable!(),
            };
            model.nominal[index].variants = variants.map_err(|e| vec![e])?;
            if model.nominal[index].is_enum && model.nominal[index].params.is_empty() {
                for (variant_index, variant) in model.nominal[index].variants.iter().enumerate() {
                    model
                        .non_generic_enum_variants
                        .entry(variant.name.clone())
                        .or_default()
                        .push((index, variant_index));
                }
            }
        }
        model.collect_discriminants().map_err(|error| vec![error])?;
        for (module, parsed) in modules.iter().enumerate() {
            for (index, item) in parsed.arena.items.iter().enumerate() {
                if !parsed.configured.item_active(ItemId(index as u32)) {
                    continue;
                }
                if let ItemKind::TypeAlias {
                    generics,
                    ty: Some(ty),
                } = item.kind
                {
                    let mut params = model.parameters_at(module, &item.span);
                    params.extend(model.generic_parameters(module, generics));
                    model
                        .form_inner(
                            module,
                            ty,
                            &params,
                            &mut vec![DefRef {
                                module,
                                item: ItemId(index as u32),
                            }],
                        )
                        .map_err(|error| vec![error])?;
                }
            }
        }
        model
            .collect_derive_obligations()
            .map_err(|error| vec![error])?;
        model.validate_derives().map_err(|error| vec![error])?;
        model.validate_traits().map_err(|error| vec![error])?;
        model
            .validate_const_generics()
            .map_err(|error| vec![error])?;
        Ok(model)
    }
    pub fn name(&self, module: usize, symbol: Symbol) -> &str {
        self.modules[module].tokens.intern.get_str(symbol)
    }
    pub fn path(&self, module: usize, path: PathId) -> Vec<&str> {
        let a = &self.modules[module].arena;
        a.paths[path.0 as usize]
            .segments
            .as_slice(&a.segments)
            .iter()
            .map(|s| self.name(module, s.name))
            .collect()
    }
    pub(super) fn error(&self, module: usize, message: impl Into<String>) -> Diagnostic {
        Diagnostic::error(
            DiagnosticCode::InvalidType,
            message,
            Some(self.modules[module].file.eof_span.clone()),
        )
    }
    pub(super) fn error_at(&self, span: &crate::Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic::error(DiagnosticCode::InvalidType, message, Some(span.clone()))
    }
    pub fn resolve(&self, module: usize, path: &[&str]) -> Result<DefRef, Diagnostic> {
        self.resolve_in(module, path, None)
    }

    pub(super) fn resolve_type(&self, module: usize, path: &[&str]) -> Result<DefRef, Diagnostic> {
        self.resolve_in(module, path, Some(Namespace::Type))
    }

    pub(super) fn resolve_in(
        &self,
        module: usize,
        path: &[&str],
        preferred: Option<Namespace>,
    ) -> Result<DefRef, Diagnostic> {
        let Some(first) = path.first() else {
            return Err(self.error(module, "空名称路径"));
        };
        if path.len() == 1
            && let Some(definition) = self.local_definition(module, first, preferred)
        {
            return Ok(definition);
        }
        if let Some(imports) = self.imports_by_alias[module].get(first) {
            for &import_index in imports {
                let import = &self.names.imports[import_index];
                match import.target {
                    ResolvedTarget::Module(target) if path.len() > 1 => {
                        let def = self.resolve(target.index(), &path[1..])?;
                        if self.modules[def.module].arena.items[def.item.0 as usize].visibility
                            != Visibility::Pub
                        {
                            return Err(self.error(module, "不能访问私有声明"));
                        }
                        return Ok(def);
                    }
                    ResolvedTarget::Def(id) if path.len() == 1 => {
                        let d = &self.names.definitions[id.index()];
                        if let Some(item) = self
                            .item_at_span(d.module.index(), self.names.definition_span(id.index()))
                        {
                            return Ok(DefRef {
                                module: d.module.index(),
                                item,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        if *first == "std" && path.len() > 2 {
            return self.resolve_std_path(module, path);
        }
        if path.len() > 1
            && let Some(definition) = self.resolve_package_path(module, path)?
        {
            return Ok(definition);
        }
        Err(self.error(module, format!("未解析名称 `{}`", path.join("."))))
    }
    pub fn form(&self, module: usize, id: TyId) -> Result<Ty, Diagnostic> {
        self.form_with_context(module, id, &mut Vec::new())
    }

    pub(super) fn form_with_context(
        &self,
        module: usize,
        id: TyId,
        stack: &mut Vec<DefRef>,
    ) -> Result<Ty, Diagnostic> {
        let arena = &self.modules[module].arena;
        let span = &arena.tys[usize::try_from(id.0).expect("类型下标")].span;
        let params = self.parameters_at(module, span);
        self.form_inner(module, id, &params, stack)
    }

    pub(super) fn parameters_at(&self, module: usize, span: &crate::Span) -> BTreeMap<String, Ty> {
        let arena = &self.modules[module].arena;
        let mut params = self.associated_scope(module, span);
        let file = span.file();
        let expansion = span.expansion();
        let start = span.start();
        let end = span.end();
        // `param_fns` 已按 FnId 逆序排列，使内层同名参数覆盖外层。
        for entry in &self.param_fns[module] {
            if entry.file != file
                || entry.expansion != expansion
                || entry.start > start
                || entry.end < end
            {
                continue;
            }
            let index = entry.function as usize;
            let owner = &arena.fns[index];
            for id in self.apits(CallableId {
                module,
                function: entry.function,
            }) {
                let name = Self::apit_name(id);
                params.insert(name.clone(), Ty::Param(name));
            }
            for param in owner.generics.as_slice(&arena.generic_params) {
                let (name, ty) = self.generic_binding(module, &param.kind);
                params.insert(name, ty);
            }
            if !self.comptime_param_names[module].is_empty() {
                for (_, name, identity) in self.value_const_parameters(CallableId {
                    module,
                    function: entry.function,
                }) {
                    params.insert(name, Ty::Const(ArrayLength::Param(identity)));
                }
            }
        }
        params
    }

    pub fn callable_context(&self, id: CallableId) -> BTreeMap<String, Ty> {
        let function = &self.modules[id.module].arena.fns[id.function as usize];
        Self::callable_context_from(self.parameters_at(id.module, &function.span))
    }

    fn callable_context_from(mut context: BTreeMap<String, Ty>) -> BTreeMap<String, Ty> {
        // 关联类型路径是由 Self 推导的查找缓存，不构成独立实例参数。
        context.retain(|name, _| !name.starts_with("Self::"));
        context
            .into_iter()
            .map(|(name, ty)| {
                let name = match &ty {
                    Ty::Const(ArrayLength::Param(identity))
                        if identity.starts_with("$value-const:") =>
                    {
                        identity.clone()
                    }
                    _ => name,
                };
                (name, ty)
            })
            .collect()
    }

    pub(super) fn callable_generic_scopes(&self, id: CallableId) -> Vec<AstRange<GenericParam>> {
        let arena = &self.modules[id.module].arena;
        let span = &arena.fns[id.function as usize].span;
        let mut scopes = Vec::new();
        for item in &arena.items {
            if item.span.contains(span)
                && let ItemKind::Impl { generics, .. } | ItemKind::Trait { generics, .. } =
                    item.kind
            {
                scopes.push(generics);
            }
        }
        // 与 parameters_at 一致，先登记外围作用域，再让内层同名参数遮蔽。
        for function in arena.fns.iter().rev() {
            if function.span.contains(span) {
                scopes.push(function.generics);
            }
        }
        scopes
    }

    pub(super) fn form_argument(
        &self,
        module: usize,
        argument: GenericArg,
    ) -> Result<Ty, Diagnostic> {
        let span = match argument {
            GenericArg::Type(ty) => &self.modules[module].arena.tys[ty.0 as usize].span,
            GenericArg::Expr(expr) => &self.modules[module].arena.exprs[expr.0 as usize].span,
        };
        let params = self.parameters_at(module, span);
        self.form_scoped_argument(module, argument, &params, None)
    }

    pub(super) fn form_scoped_argument(
        &self,
        module: usize,
        argument: GenericArg,
        params: &BTreeMap<String, Ty>,
        preferred: Option<Namespace>,
    ) -> Result<Ty, Diagnostic> {
        if let GenericArg::Expr(expression) = argument
            && self.has_const_parameter(module, expression, params)
        {
            return self
                .const_arithmetic(module, expression, params)
                .map(Ty::Const);
        }
        self.form_arg_in(module, argument, params, &mut Vec::new(), preferred)
    }
    pub(super) fn form_inner(
        &self,
        module: usize,
        id: TyId,
        params: &BTreeMap<String, Ty>,
        stack: &mut Vec<DefRef>,
    ) -> Result<Ty, Diagnostic> {
        if matches!(
            self.modules[module].arena.tys[id.0 as usize].kind,
            TyKind::Impl(_)
        ) {
            return self.form_opaque(module, id, params);
        }
        self.form_kind(
            module,
            self.modules[module].arena.tys[id.0 as usize].kind,
            &self.modules[module].arena.tys[id.0 as usize].span,
            params,
            stack,
        )
    }

    pub(super) fn form_kind(
        &self,
        module: usize,
        kind: TyKind,
        span: &crate::Span,
        params: &BTreeMap<String, Ty>,
        stack: &mut Vec<DefRef>,
    ) -> Result<Ty, Diagnostic> {
        self.form_kind_in(module, kind, span, params, stack, Some(Namespace::Type))
    }

    fn form_kind_in(
        &self,
        module: usize,
        kind: TyKind,
        span: &crate::Span,
        params: &BTreeMap<String, Ty>,
        stack: &mut Vec<DefRef>,
        preferred: Option<Namespace>,
    ) -> Result<Ty, Diagnostic> {
        let a = &self.modules[module].arena;
        Ok(match kind {
            TyKind::Never => Ty::Never,
            TyKind::Infer | TyKind::Error => return Err(self.error_at(span, "类型尚未唯一收敛")),
            TyKind::Ref(t) => Ty::Ref(Box::new(self.form_inner(module, t, params, stack)?)),
            TyKind::Ptr(t) => Ty::Ptr(Box::new(self.form_inner(module, t, params, stack)?)),
            TyKind::Slice(t) => Ty::Ref(Box::new(Ty::Slice(Box::new(
                self.form_inner(module, t, params, stack)?,
            )))),
            TyKind::Array { elem, len } => Ty::Array(
                Box::new(self.form_inner(module, elem, params, stack)?),
                self.array_length_with_context(module, len, params, stack)?,
            ),
            TyKind::Tuple(ts) => {
                let ts: Vec<_> = ts
                    .as_slice(&a.ty_ids)
                    .iter()
                    .map(|&t| self.form_inner(module, t, params, stack))
                    .collect::<Result<_, _>>()?;
                if ts.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(ts)
                }
            }
            TyKind::Fn { params: ps, ret } => Ty::Function(
                ps.as_slice(&a.ty_ids)
                    .iter()
                    .map(|&t| self.form_inner(module, t, params, stack))
                    .collect::<Result<_, _>>()?,
                Box::new(
                    ret.map(|t| self.form_inner(module, t, params, stack))
                        .transpose()?
                        .unwrap_or(Ty::Unit),
                ),
            ),
            TyKind::Path(path) => {
                let parts = self.path(module, path);
                if !params.is_empty() {
                    let matched = if parts.len() == 1 {
                        params.get(parts[0])
                    } else {
                        params.get(&parts.join("::"))
                    };
                    if let Some(ty) = matched {
                        if matches!(ty, Ty::Const(_)) {
                            return Err(self.error_at(span, "comptime 泛型参数不是类型"));
                        }
                        return Ok(ty.clone());
                    }
                }
                if let Some(ty) = self.projected_type(module, path, params, stack)? {
                    return Ok(ty);
                }
                if parts.len() == 1
                    && let Some(t) = Ty::primitive(parts[0])
                {
                    return Ok(if t == Ty::Formatter {
                        self.formatter_type()
                    } else {
                        t
                    });
                }
                let args: Vec<_> = a.paths[path.0 as usize]
                    .segments
                    .as_slice(&a.segments)
                    .last()
                    .expect("路径至少有一段")
                    .args
                    .as_slice(&a.generic_args)
                    .iter()
                    .enumerate()
                    .map(|(position, &arg)| {
                        let slot = self.type_argument_namespace(module, &parts, position, arg);
                        self.form_arg_in(module, arg, params, stack, slot.map(|(_, ns)| ns))
                    })
                    .collect::<Result<_, _>>()?;
                if let Some(ty) = self.prelude_type(&parts, &args, span)? {
                    return Ok(ty);
                }
                if self.external_path(module, &parts).as_deref() == Some("std.mem.MaybeUninit") {
                    let [inner] = args.as_slice() else {
                        return Err(self.error_at(span, "MaybeUninit 需要一个类型实参"));
                    };
                    return Ok(Ty::MaybeUninit(Box::new(inner.clone())));
                }
                let def = self
                    .resolve_in(module, &parts, preferred)
                    .map_err(|error| {
                        Diagnostic::error(
                            error.code(),
                            error.message(),
                            Some(a.paths[path.0 as usize].span.clone()),
                        )
                    })?;
                self.check_generic_kinds(def, &args, span)?;
                if let Some(&i) = self.nominal_by_def.get(&def) {
                    let n = &self.nominal[i];
                    if args.len() != n.params.len() {
                        return Err(self.error_at(span, "泛型实参数量不符"));
                    }
                    Ty::Named(i, args)
                } else {
                    if stack.contains(&def) {
                        return Err(self.error_at(span, "透明别名形成循环"));
                    }
                    let ItemKind::TypeAlias {
                        ty: Some(ty),
                        generics,
                    } = self.modules[def.module].arena.items[def.item.0 as usize].kind
                    else {
                        return Err(self.error_at(span, "该声明不是类型"));
                    };
                    let mut bound = BTreeMap::new();
                    let gs = generics.as_slice(&self.modules[def.module].arena.generic_params);
                    if gs.len() != args.len() {
                        return Err(self.error_at(span, "别名实参数量不符"));
                    }
                    for (g, t) in gs.iter().zip(args) {
                        bound.insert(self.generic_binding(def.module, &g.kind).0, t);
                    }
                    stack.push(def);
                    let ty = self.form_inner(def.module, ty, &bound, stack);
                    stack.pop();
                    ty?
                }
            }
            TyKind::Chan(args) => {
                let [arg] = args.as_slice(&a.generic_args) else {
                    return Err(self.error_at(span, "chan 需要一个元素类型"));
                };
                Ty::Chan(Box::new(self.form_arg(module, *arg, params, stack)?))
            }
            TyKind::Dyn(paths) => self.form_dyn(module, paths, params)?,
            _ => return Err(self.error_at(span, "该类型需要对应语义阶段形成")),
        })
    }

    pub(super) fn form_arg(
        &self,
        module: usize,
        arg: GenericArg,
        params: &BTreeMap<String, Ty>,
        stack: &mut Vec<DefRef>,
    ) -> Result<Ty, Diagnostic> {
        self.form_arg_in(module, arg, params, stack, None)
    }

    fn form_arg_in(
        &self,
        module: usize,
        arg: GenericArg,
        params: &BTreeMap<String, Ty>,
        stack: &mut Vec<DefRef>,
        preferred: Option<Namespace>,
    ) -> Result<Ty, Diagnostic> {
        match arg {
            GenericArg::Type(t) => {
                let node = &self.modules[module].arena.tys[t.0 as usize];
                let TyKind::Path(path) = node.kind else {
                    return self.form_inner(module, t, params, stack);
                };
                // 未定种类的单个名字也可能是 comptime 实参，不能强制当成类型标注。
                let error = match self
                    .form_kind_in(module, node.kind, &node.span, params, stack, preferred)
                {
                    Ok(ty) => return Ok(ty),
                    Err(error) => error,
                };
                if let Some(value @ Ty::Const(_)) = params.get(&self.path(module, path).join("::"))
                {
                    return Ok(value.clone());
                }
                let Ok(def) = self.resolve_in(module, &self.path(module, path), preferred) else {
                    return Err(error);
                };
                let ItemKind::Const {
                    value: Some(value), ..
                } = self.modules[def.module].arena.items[def.item.0 as usize].kind
                else {
                    return Err(error);
                };
                self.array_length_with_context(def.module, value, &BTreeMap::new(), stack)
                    .map(Ty::Const)
            }
            GenericArg::Expr(expr) => {
                match self.modules[module].arena.exprs[expr.0 as usize].kind {
                    ExprKind::Path(path) => self
                        .form_kind_in(
                            module,
                            TyKind::Path(path),
                            &self.modules[module].arena.exprs[expr.0 as usize].span,
                            params,
                            stack,
                            preferred,
                        )
                        .or_else(|error| {
                            self.const_argument(module, expr, params, error, stack, preferred)
                        }),
                    _ => self
                        .array_length_with_context(module, expr, params, stack)
                        .map(Ty::Const),
                }
            }
        }
    }
    pub fn value_type(&self, def: DefRef) -> Result<Ty, Diagnostic> {
        self.value_type_at(
            def,
            &self.modules[def.module].arena.items[def.item.0 as usize].span,
        )
    }

    pub(super) fn value_type_at(&self, def: DefRef, span: &crate::Span) -> Result<Ty, Diagnostic> {
        let m = &self.modules[def.module];
        match m.arena.items[def.item.0 as usize].kind {
            ItemKind::Function(id) => {
                let f = &m.arena.fns[id.0 as usize];
                let fn_params = self.parameters_at(def.module, &f.span);
                self.function_value_type(def.module, id, &fn_params)
            }
            ItemKind::Static { ty, .. } | ItemKind::Const { ty: Some(ty), .. } => {
                self.form(def.module, ty)
            }
            ItemKind::Const {
                value: Some(expr), ..
            } => self.constant_type(def.module, expr),
            _ => Err(self.error_at(span, "声明不是值")),
        }
    }

    /// 复用已计算的函数作用域参数表形成函数值类型，避免对每个形参和返回类型重复扫描外围作用域。
    pub(super) fn function_value_type(
        &self,
        module: usize,
        id: FnId,
        fn_params: &BTreeMap<String, Ty>,
    ) -> Result<Ty, Diagnostic> {
        let m = &self.modules[module];
        let f = &m.arena.fns[id.0 as usize];
        let form_ty = |ty: TyId| {
            if f.span.contains(&m.arena.tys[ty.0 as usize].span) {
                self.form_inner(module, ty, fn_params, &mut Vec::new())
            } else {
                self.form(module, ty)
            }
        };
        let ps = f
            .params
            .as_slice(&m.arena.params)
            .iter()
            .enumerate()
            .filter(|(i, _)| m.configured.param_active(f.params.start as usize + i))
            .map(|(_, p)| {
                if let Some(ty) = p.ty {
                    form_ty(ty)
                } else if self.is_receiver(module, p) {
                    fn_params
                        .get("Self")
                        .cloned()
                        .ok_or_else(|| self.error_at(&p.span, "self 只能用于关联方法"))
                } else {
                    Err(self.error_at(&p.span, "形参类型尚未推断"))
                }
            })
            .collect::<Result<_, _>>()?;
        let arguments = Self::callable_context_from(fn_params.clone())
            .into_values()
            .collect();
        Ok(Ty::Callable(
            CallableId {
                module,
                function: id.0,
            },
            arguments,
            Box::new(Ty::Function(
                ps,
                Box::new(f.return_ty.map(form_ty).transpose()?.unwrap_or(Ty::Unit)),
            )),
        ))
    }
    pub fn variants(&self, ty: &Ty) -> Option<Vec<Constructor>> {
        let field = |t: Ty| FieldInfo {
            name: "0".into(),
            ty: t,
            public: true,
        };
        match ty.strip_refs() {
            Ty::Named(i, args) => {
                let n = &self.nominal[*i];
                if n.params.is_empty() {
                    return Some(n.variants.clone());
                }
                let bindings = n.params.iter().cloned().zip(args.iter().cloned()).collect();
                Some(
                    n.variants
                        .iter()
                        .map(|v| Constructor {
                            index: v.index,
                            name: v.name.clone(),
                            record: v.record,
                            fields: v
                                .fields
                                .iter()
                                .map(|f| FieldInfo {
                                    name: f.name.clone(),
                                    ty: substitute(&f.ty, &bindings),
                                    public: f.public,
                                })
                                .collect(),
                        })
                        .collect(),
                )
            }
            Ty::Option(t) => Some(vec![
                Constructor {
                    index: 0,
                    name: "Some".into(),
                    fields: vec![field((**t).clone())],
                    record: false,
                },
                Constructor {
                    index: 1,
                    name: "None".into(),
                    fields: vec![],
                    record: false,
                },
            ]),
            Ty::Result(t, e) => Some(vec![
                Constructor {
                    index: 0,
                    name: "Ok".into(),
                    fields: vec![field((**t).clone())],
                    record: false,
                },
                Constructor {
                    index: 1,
                    name: "Err".into(),
                    fields: vec![field((**e).clone())],
                    record: false,
                },
            ]),
            Ty::ChanClosed => Some(vec![Constructor {
                index: 0,
                name: "ChanClosed".into(),
                fields: vec![],
                record: true,
            }]),
            Ty::TrySendErr => Some(vec![
                Constructor {
                    index: 0,
                    name: "Full".into(),
                    fields: vec![],
                    record: false,
                },
                Constructor {
                    index: 1,
                    name: "Closed".into(),
                    fields: vec![],
                    record: false,
                },
            ]),
            Ty::TryRecvErr => Some(vec![
                Constructor {
                    index: 0,
                    name: "Empty".into(),
                    fields: vec![],
                    record: false,
                },
                Constructor {
                    index: 1,
                    name: "Closed".into(),
                    fields: vec![],
                    record: false,
                },
            ]),
            _ => None,
        }
    }
    pub fn find_field(&self, ty: &Ty, name: &str) -> Option<(usize, Ty, bool)> {
        if matches!(ty.strip_refs(), Ty::Panic) {
            return match name {
                "message" => Some((0, Ty::String, true)),
                "location" => Some((1, self.location_ty()?, true)),
                _ => None,
            };
        }
        let Ty::Named(index, arguments) = ty.strip_refs() else {
            let Ty::Range = ty.strip_refs() else {
                return None;
            };
            let index = ["start", "end"].iter().position(|field| *field == name)?;
            return Some((index, Ty::int(), true));
        };
        let nominal = &self.nominal[*index];
        if nominal.is_enum {
            return None;
        }
        let (index, field) = nominal.variants[0]
            .fields
            .iter()
            .enumerate()
            .find(|(_, field)| field.name == name)?;
        let ty = if nominal.params.is_empty() {
            field.ty.clone()
        } else {
            let bindings = nominal
                .params
                .iter()
                .cloned()
                .zip(arguments.iter().cloned())
                .collect();
            substitute(&field.ty, &bindings)
        };
        Some((index, ty, field.public))
    }
    pub fn def_module(&self, ty: &Ty) -> Option<usize> {
        match ty.strip_refs() {
            Ty::Named(i, _) => Some(self.nominal[*i].definition.module),
            Ty::String => self.std_text_module,
            Ty::Int { .. } | Ty::Float(_) => self.std_math_module,
            Ty::Option(_) => self.builtin_module_path_index.get("std.option").copied(),
            Ty::Result(..) => self.builtin_module_path_index.get("std.result").copied(),
            _ => None,
        }
    }
    // 只有限定到实际泛型枚举、且枚举头没有类型实参的路径需要这个候选。
    // 同名关联成员的选择规则不变，尤其不能把某个具体实例的方法改成构造器。
    pub(super) fn implicit_variant_owner(
        &self,
        module: usize,
        path: PathId,
    ) -> Option<(usize, &Constructor)> {
        let arena = &self.modules[module].arena;
        let node = &arena.paths[path.0 as usize];
        let (last, prefix) = node.segments.as_slice(&arena.segments).split_last()?;
        if !last.colon || last.args.len != 0 || prefix.last()?.args.len != 0 {
            return None;
        }
        let parts = self.path(module, path);
        let (&name, names) = parts.split_last()?;
        let index = self.nominal_index(self.resolve_type(module, names).ok()?)?;
        let owner = &self.nominal[index];
        if !owner.is_enum
            || owner.params.is_empty()
            || matches!(names, [head] if self.parameters_at(module, &node.span).contains_key(*head))
        {
            return None;
        }
        let variant = owner
            .variants
            .iter()
            .find(|v| v.name == name && !v.record)?;
        (!self.has_associated_name(index, name)).then_some((index, variant))
    }

    pub(super) fn has_associated_name(&self, index: usize, name: &str) -> bool {
        self.traits.implementations.iter().any(|implementation| {
            (matches!(&implementation.self_ty, Ty::Named(id, _) if *id == index)
                || matches!(&implementation.self_ty, Ty::Param(_)))
                && (implementation.members.contains_key(name)
                    || implementation.interface.as_ref().is_some_and(|interface| {
                        self.traits.interfaces[interface.id]
                            .members
                            .contains_key(name)
                    }))
        })
    }

    pub(super) fn implicit_unit_owner(&self, module: usize, path: PathId) -> Option<usize> {
        self.implicit_variant_owner(module, path)
            .filter(|(_, variant)| variant.fields.is_empty())
            .map(|(index, _)| index)
    }

    // Self 绑定的是 impl 头上的完整类型。按声明身份取变体，不能把类型名
    // 拼回路径再做一次名称解析。方法接收者传入的 parts 只含接收者前缀。
    pub(super) fn constructor_at(
        &self,
        module: usize,
        path: PathId,
        parts: &[&str],
        expected: Option<&Ty>,
    ) -> Result<Option<(Ty, Constructor)>, Diagnostic> {
        let arena = &self.modules[module].arena;
        let node = &arena.paths[path.0 as usize];
        let segments = node.segments.as_slice(&arena.segments);
        // Route::Front.read 的接收者只有前两段，取 Front 的分隔符而非 read 的。
        let ordinary = || {
            let prefix = if segments[..parts.len()]
                .last()
                .is_some_and(|last| last.colon)
            {
                Namespace::Type
            } else {
                Namespace::Value
            };
            self.constructor_in(module, parts, expected, Some(prefix))
        };
        if !matches!(parts, ["Self"] | ["Self", _]) {
            return ordinary();
        }
        let Some(ty) = self.parameters_at(module, &node.span).remove("Self") else {
            // 在 impl 之外，Self 仍可能是普通声明的名字。
            return ordinary();
        };
        let Ty::Named(index, _) = &ty else {
            return Ok(None);
        };
        if segments[0].args.len != 0 {
            return Err(self.error_at(&node.span, "类型参数不能再接收泛型实参"));
        }
        let owner = &self.nominal[*index];
        let position = match parts {
            ["Self"] if !owner.is_enum => 0,
            ["Self", name] if owner.is_enum && segments[1].colon => {
                let Some(position) = owner.variants.iter().position(|v| v.name == *name) else {
                    return Ok(None);
                };
                let variant = &owner.variants[position];
                // 记录构造只接受类型头实参；下标后接调用时由调用检查区分变体形状。
                if (segments[1].args.len != 0 && variant.record)
                    || self.has_associated_name(*index, name)
                {
                    return Ok(None);
                }
                position
            }
            _ => return Ok(None),
        };
        let constructor = self
            .variants(&ty)
            .and_then(|variants| variants.into_iter().nth(position));
        Ok(constructor.map(|ctor| (ty, ctor)))
    }

    // 无载荷变体作为方法接收者时，最后一段是方法，不属于枚举类型头。
    // 显式实参的种类和数量在这里检查；没有显式实参时保留原值路径的候选。
    pub(super) fn unit_receiver(
        &self,
        module: usize,
        path: PathId,
        parts: &[&str],
    ) -> Result<Option<(Ty, Constructor)>, Diagnostic> {
        let arena = &self.modules[module].arena;
        let node = &arena.paths[path.0 as usize];
        let constructor = if let [.., owner, variant, _] = node.segments.as_slice(&arena.segments)
            && variant.colon
            && owner.args.len != 0
            && variant.args.len == 0
        {
            let scope = self.parameters_at(module, &node.span);
            let Some(ty) = self.type_prefix(module, path, parts, &scope, None)? else {
                return Ok(None);
            };
            if let Ty::Named(index, _) = &ty
                && self.has_associated_name(*index, self.name(module, variant.name))
            {
                return Ok(None);
            }
            self.constructor_at(module, path, parts, Some(&ty))?
        } else {
            // 普通路径还可能是同名的模块常量或静态值，由调用者继续查找。
            self.constructor_at(module, path, parts, None)
                .ok()
                .flatten()
        };
        Ok(constructor.filter(|(_, variant)| variant.fields.is_empty()))
    }

    pub fn constructor(
        &self,
        module: usize,
        path: &[&str],
        expected: Option<&Ty>,
    ) -> Result<Option<(Ty, Constructor)>, Diagnostic> {
        self.constructor_in(module, path, expected, None)
    }

    fn constructor_in(
        &self,
        module: usize,
        path: &[&str],
        expected: Option<&Ty>,
        prefix: Option<Namespace>,
    ) -> Result<Option<(Ty, Constructor)>, Diagnostic> {
        let Some(name) = path.last() else {
            return Ok(None);
        };
        let qualified = if path.len() > 1 {
            self.resolve_in(module, &path[..path.len() - 1], prefix)
                .ok()
        } else {
            None
        };
        let whole = self.resolve(module, path).ok();
        let mut candidates = Vec::new();
        if let Some(ty) = expected {
            let visible = match ty.strip_refs() {
                Ty::Named(index, _) => {
                    let nominal = &self.nominal[*index];
                    if nominal.is_enum {
                        path.len() == 1
                            && (nominal.definition.module == module
                                || self.resolve(module, &[nominal.name.as_str()]).ok()
                                    == Some(nominal.definition))
                            || qualified == Some(nominal.definition)
                    } else {
                        whole == Some(nominal.definition)
                    }
                }
                Ty::Option(_) => path.len() == 1 || path == ["Option", *name],
                Ty::Result(_, _) => path.len() == 1 || path == ["Result", *name],
                Ty::ChanClosed => path == ["ChanClosed"],
                Ty::TrySendErr => path.len() == 1 || path == ["TrySendErr", *name],
                Ty::TryRecvErr => path.len() == 1 || path == ["TryRecvErr", *name],
                _ => false,
            };
            // 非枚举的完整路径已经按声明身份匹配。导入可以改名，唯一的
            // 构造器却仍保存声明名；只有选择枚举变体时必须再匹配末段名字。
            let product =
                matches!(ty.strip_refs(), Ty::Named(index, _) if !self.nominal[*index].is_enum);
            if visible
                && let Some(variant) = self
                    .variants(ty)
                    .and_then(|vs| vs.into_iter().find(|v| product || v.name == *name))
            {
                return Ok(Some((ty.strip_refs().clone(), variant)));
            }
        }
        if expected.is_none() {
            let lang = match path {
                ["ChanClosed"] => Some(Ty::ChanClosed),
                ["TrySendErr", "Full" | "Closed"] => Some(Ty::TrySendErr),
                ["TryRecvErr", "Empty" | "Closed"] => Some(Ty::TryRecvErr),
                _ => None,
            };
            if let Some(ty) = lang
                && let Some(variant) = self
                    .variants(&ty)
                    .and_then(|variants| variants.into_iter().find(|variant| variant.name == *name))
            {
                return Ok(Some((ty, variant)));
            }
        }
        if let Some(def) = whole
            && let Some(&index) = self.nominal_by_def.get(&def)
        {
            let nominal = &self.nominal[index];
            if !nominal.is_enum
                && nominal.params.is_empty()
                && let Some(variant) = nominal.variants.first()
            {
                candidates.push((Ty::Named(index, Vec::new()), variant.clone()));
            }
        }
        if let Some(def) = qualified
            && let Some(&index) = self.nominal_by_def.get(&def)
        {
            let nominal = &self.nominal[index];
            if nominal.is_enum
                && nominal.params.is_empty()
                && let Some(variant) = nominal.variants.iter().find(|v| v.name == *name)
            {
                candidates.push((Ty::Named(index, Vec::new()), variant.clone()));
            }
        } else if path.len() == 1
            && let Some(entries) = self.non_generic_enum_variants.get(*name)
        {
            for &(index, variant_index) in entries {
                let nominal = &self.nominal[index];
                if nominal.definition.module == module
                    || self.resolve(module, &[nominal.name.as_str()]).ok()
                        == Some(nominal.definition)
                {
                    candidates.push((
                        Ty::Named(index, Vec::new()),
                        nominal.variants[variant_index].clone(),
                    ));
                }
            }
        }
        match candidates.len() {
            0 => Ok(None),
            1 => Ok(candidates.pop()),
            _ => Err(self.error(module, "构造器名称不唯一，必须使用类型限定")),
        }
    }
}

fn semantic_name_fingerprint(names: &NameResolution, modules: &[ParsedModule]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_derive_key("gugu-semantic-names-v4");
    for definition in &names.definitions {
        hash.update(&definition.stable_key);
    }
    let mut scratch = String::with_capacity(64);
    for import in &names.imports {
        hash.update(
            &u64::try_from(import.module.index())
                .expect("模块编号")
                .to_le_bytes(),
        );
        hash.update(&(import.alias.len() as u64).to_le_bytes());
        hash.update(import.alias.as_bytes());
        scratch.clear();
        let _ = write!(
            &mut scratch,
            "{:?}:{:?}:{}",
            import.namespace, import.target, import.public
        );
        hash.update(scratch.as_bytes());
    }
    for module in modules {
        hash.update(&(module.path.len() as u64).to_le_bytes());
        hash.update(module.path.as_bytes());
        hash.update(&(module.derived_impls.len() as u64).to_le_bytes());
        for (implementation, declaration) in &module.derived_impls {
            hash.update(&implementation.0.to_le_bytes());
            hash.update(&declaration.0.to_le_bytes());
        }
    }
    *hash.finalize().as_bytes()
}

fn span_key(span: &crate::Span) -> SpanKey {
    (
        span.file(),
        span.table(),
        span.expansion(),
        span.start(),
        span.end(),
    )
}
