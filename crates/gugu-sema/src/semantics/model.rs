//! 语义类型和声明身份；名义下标只用于当前模块集合的稠密访问。
use super::super::{
    ParsedModule,
    ast::*,
    intern::Symbol,
    names::{NameResolution, ResolvedTarget},
};
use crate::{Diagnostic, DiagnosticCode};
use std::collections::{BTreeMap, HashMap};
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
pub struct Model<'a> {
    pub modules: &'a [ParsedModule],
    /// 由 `RuntimeResources` 以 `Runtime` 角色注入的模块下标；GC 控制原语的授权依据。
    pub runtime_sources: std::collections::BTreeSet<usize>,
    pub nominal: Vec<Nominal>,
    pub traits: super::traits::Traits,
    pub(super) opaques: super::opaque::Opaques,
    pub(super) foreign: super::foreign::Foreign,
    names: &'a NameResolution,
    // comptime 求值资源边界；由 compiler profile 固定，测试可注入更小的边界。
    pub(super) eval_profile: super::comptime::eval::EvalProfile,
    /// `embed_file` 的编译输入根；内存源码等无文件系统边界的输入为 `None`。
    pub embed: Option<super::comptime::embed::EmbedHost>,
    // 模块/FnDecl 编号稠密；匿名闭包没有具名 ItemId，不参与函数地址的初始化依赖。
    function_items: Vec<Vec<Option<ItemId>>>,
    local_items_by_name: Vec<HashMap<&'a str, Vec<ItemId>>>,
    imports_by_alias: Vec<HashMap<&'a str, Vec<usize>>>,
    module_path_index: HashMap<&'a str, usize>,
    builtin_module_path_index: HashMap<&'a str, usize>,
    items_by_span: Vec<
        HashMap<
            (
                crate::SourceFileId,
                crate::source::SourceTableId,
                crate::ExpansionId,
                u32,
                u32,
            ),
            ItemId,
        >,
    >,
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
        self.nominal
            .iter()
            .position(|nominal| {
                nominal.name == "Hasher"
                    && self.modules[nominal.definition.module].builtin
                    && self.modules[nominal.definition.module].path == "std.hash"
            })
            .map_or(Ty::Error, |index| Ty::Named(index, Vec::new()))
    }

    pub(super) fn formatter_type(&self) -> Ty {
        self.nominal
            .iter()
            .position(|nominal| {
                nominal.name == "Formatter"
                    && self.modules[nominal.definition.module].builtin
                    && self.modules[nominal.definition.module].path == "std.fmt"
            })
            .map_or(Ty::Formatter, |index| Ty::Named(index, Vec::new()))
    }

    pub fn name_fingerprint(&self) -> [u8; 32] {
        self.name_fingerprint
    }
    pub fn describe(&self, ty: &Ty) -> String {
        let list = |types: &[Ty]| {
            types
                .iter()
                .map(|ty| self.describe(ty))
                .collect::<Vec<_>>()
                .join(", ")
        };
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
                    .map(|bound| self.traits.interfaces[bound.id].name.as_str())
                    .collect::<Vec<_>>()
                    .join(" + ")
            ),
            Ty::Ref(t) => format!("&{}", self.describe(t)),
            Ty::Ptr(t) => format!("*{}", self.describe(t)),
            Ty::MaybeUninit(t) => format!("MaybeUninit[{}]", self.describe(t)),
            Ty::Slice(t) => format!("[{}]", self.describe(t)),
            Ty::Array(t, n) => format!("[{}; {n}]", self.describe(t)),
            Ty::Const(n) => n.to_string(),
            Ty::Tuple(ts) => format!("({}{})", list(ts), if ts.len() == 1 { "," } else { "" }),
            Ty::Function(ts, ret) => format!("fn({}) {}", list(ts), self.describe(ret)),
            Ty::Callable(id, arguments, signature) => {
                let function = &self.modules[id.module].arena.fns[id.function as usize];
                match function.name {
                    Some(name) => format!(
                        "函数项 {}[{}]: {}",
                        self.name(id.module, name),
                        list(arguments),
                        self.describe(signature)
                    ),
                    None => format!("闭包: {}", self.describe(signature)),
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
            Ty::Projection(ty, interface, name) => format!(
                "<{} as {}>::{name}",
                self.describe(ty),
                self.traits.interfaces[interface.id].name
            ),
            Ty::Formatter => "Formatter".into(),
            Ty::Range => "Range".into(),
            Ty::Option(t) => format!("Option[{}]", self.describe(t)),
            Ty::Result(t, e) => format!("Result[{}, {}]", self.describe(t), self.describe(e)),
            Ty::Chan(t) => format!("chan[{}]", self.describe(t)),
            Ty::Join(t) => format!("Join[{}]", self.describe(t)),
            Ty::ChanClosed => "ChanClosed".into(),
            Ty::TrySendErr => "TrySendErr".into(),
            Ty::TryRecvErr => "TryRecvErr".into(),
            Ty::Panic => "Panic".into(),
        }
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
        let name_fingerprint = semantic_name_fingerprint(names, modules);
        let mut local_items_by_name = Vec::with_capacity(modules.len());
        let mut imports_by_alias = (0..modules.len())
            .map(|_| HashMap::<&str, Vec<usize>>::new())
            .collect::<Vec<_>>();
        let mut module_path_index = HashMap::with_capacity(modules.len());
        let mut builtin_module_path_index = HashMap::new();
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
            let mut local_items = HashMap::<&str, Vec<ItemId>>::new();
            let mut span_items = HashMap::new();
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
            names,
            eval_profile: super::comptime::eval::EvalProfile::default(),
            traits: super::traits::Traits::default(),
            opaques: super::opaque::Opaques::default(),
            foreign: super::foreign::Foreign::default(),
            embed: None,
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
                model.nominal.push(Nominal {
                    definition,
                    repr,
                    name: item
                        .name
                        .map(|s| model.name(module, s).to_owned())
                        .unwrap_or_default(),
                    params,
                    variants: Vec::new(),
                    discriminants: Vec::new(),
                    is_enum: matches!(item.kind, ItemKind::Enum { .. }),
                });
            }
        }
        model.collect_foreign()?;
        model.collect_opaques().map_err(|error| vec![error])?;
        model.collect_traits().map_err(|error| vec![error])?;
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
        let Some(first) = path.first() else {
            return Err(self.error(module, "空名称路径"));
        };
        if path.len() == 1 {
            if let Some(items) = self.local_items_by_name[module].get(first) {
                for item_id in items {
                    let i = item_id.0 as usize;
                    let item = &self.modules[module].arena.items[i];
                    if self.modules[module].configured.item_active(*item_id)
                        && (matches!(item.kind, ItemKind::Trait { .. })
                            || self
                                .traits
                                .owners
                                .get(module)
                                .and_then(|owners| owners.get(i))
                                .copied()
                                .flatten()
                                .is_none())
                        && item.name.is_some_and(|s| self.name(module, s) == *first)
                    {
                        return Ok(DefRef {
                            module,
                            item: *item_id,
                        });
                    }
                }
            }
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
                        if let Some(&item) = self.items_by_span[d.module.index()]
                            .get(&span_key(self.names.definition_span(id.index())))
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
        // parser 先分配内层 FnDecl，逆序遍历使内层同名参数覆盖外层。
        let owners = arena
            .fns
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, function)| function.span.contains(span));
        for (index, owner) in owners {
            for id in self.apits(CallableId {
                module,
                function: index as u32,
            }) {
                let name = Self::apit_name(id);
                params.insert(name.clone(), Ty::Param(name));
            }
            for param in owner.generics.as_slice(&arena.generic_params) {
                let (name, ty) = self.generic_binding(module, &param.kind);
                params.insert(name, ty);
            }
            for (_, name, identity) in self.value_const_parameters(CallableId {
                module,
                function: index as u32,
            }) {
                params.insert(name, Ty::Const(ArrayLength::Param(identity)));
            }
        }
        params
    }

    pub fn callable_context(&self, id: CallableId) -> BTreeMap<String, Ty> {
        let function = &self.modules[id.module].arena.fns[id.function as usize];
        let mut context = self.parameters_at(id.module, &function.span);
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
        self.form_arg(
            module,
            argument,
            &self.parameters_at(module, span),
            &mut Vec::new(),
        )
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
                if let Some(ty) = params.get(&parts.join("::")) {
                    if matches!(ty, Ty::Const(_)) {
                        return Err(self.error_at(span, "comptime 泛型参数不是类型"));
                    }
                    return Ok(ty.clone());
                }
                if let Some(ty) = self.projected_type(module, path, params, stack)? {
                    return Ok(ty);
                }
                if parts.len() == 1 {
                    if let Some(t) = params.get(parts[0]) {
                        return Ok(t.clone());
                    }
                    if let Some(t) = Ty::primitive(parts[0]) {
                        return Ok(if t == Ty::Formatter {
                            self.formatter_type()
                        } else {
                            t
                        });
                    }
                }
                let args: Vec<_> = a.paths[path.0 as usize]
                    .segments
                    .as_slice(&a.segments)
                    .last()
                    .expect("路径至少有一段")
                    .args
                    .as_slice(&a.generic_args)
                    .iter()
                    .map(|arg| self.form_arg(module, *arg, params, stack))
                    .collect::<Result<_, _>>()?;
                match (parts.as_slice(), args.as_slice()) {
                    (["Option"], [t]) => return Ok(Ty::Option(Box::new(t.clone()))),
                    (["Result"], [t, e]) => {
                        return Ok(Ty::Result(Box::new(t.clone()), Box::new(e.clone())));
                    }
                    (["Join"], [t]) => return Ok(Ty::Join(Box::new(t.clone()))),
                    (["ChanClosed"], []) => return Ok(Ty::ChanClosed),
                    (["TrySendErr"], []) => return Ok(Ty::TrySendErr),
                    (["TryRecvErr"], []) => return Ok(Ty::TryRecvErr),
                    (["Panic"], []) => return Ok(Ty::Panic),
                    _ => {}
                }
                if self.external_path(module, &parts).as_deref() == Some("std.mem.MaybeUninit") {
                    let [inner] = args.as_slice() else {
                        return Err(self.error_at(span, "MaybeUninit 需要一个类型实参"));
                    };
                    return Ok(Ty::MaybeUninit(Box::new(inner.clone())));
                }
                let def = self.resolve(module, &parts).map_err(|error| {
                    Diagnostic::error(
                        error.code(),
                        error.message(),
                        Some(a.paths[path.0 as usize].span.clone()),
                    )
                })?;
                self.check_generic_kinds(def, &args, span)?;
                if let Some((i, n)) = self
                    .nominal
                    .iter()
                    .enumerate()
                    .find(|(_, n)| n.definition == def)
                {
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
                        if let GenericParamKind::Type { name, .. } = g.kind {
                            bound.insert(self.name(def.module, name).to_owned(), t);
                        }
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
        match arg {
            GenericArg::Type(t) => self.form_inner(module, t, params, stack).or_else(|error| {
                let TyKind::Path(path) = self.modules[module].arena.tys[t.0 as usize].kind else {
                    return Err(error);
                };
                if let Some(value @ Ty::Const(_)) = params.get(&self.path(module, path).join("::"))
                {
                    return Ok(value.clone());
                }
                let Ok(def) = self.resolve(module, &self.path(module, path)) else {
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
            }),
            GenericArg::Expr(expr) => {
                match self.modules[module].arena.exprs[expr.0 as usize].kind {
                    ExprKind::Path(path) => self
                        .form_kind(
                            module,
                            TyKind::Path(path),
                            &self.modules[module].arena.exprs[expr.0 as usize].span,
                            params,
                            stack,
                        )
                        .or_else(|error| self.const_argument(module, expr, params, error, stack)),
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
                let ps = f
                    .params
                    .as_slice(&m.arena.params)
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| m.configured.param_active(f.params.start as usize + i))
                    .map(|(_, p)| {
                        if let Some(ty) = p.ty {
                            self.form(def.module, ty)
                        } else if self.is_receiver(def.module, p) {
                            self.parameters_at(def.module, &f.span)
                                .get("Self")
                                .cloned()
                                .ok_or_else(|| self.error_at(&p.span, "self 只能用于关联方法"))
                        } else {
                            Err(self.error_at(&p.span, "形参类型尚未推断"))
                        }
                    })
                    .collect::<Result<_, _>>()?;
                let arguments = self
                    .callable_context(CallableId {
                        module: def.module,
                        function: id.0,
                    })
                    .into_values()
                    .collect();
                Ok(Ty::Callable(
                    CallableId {
                        module: def.module,
                        function: id.0,
                    },
                    arguments,
                    Box::new(Ty::Function(
                        ps,
                        Box::new(
                            f.return_ty
                                .map(|ty| self.form(def.module, ty))
                                .transpose()?
                                .unwrap_or(Ty::Unit),
                        ),
                    )),
                ))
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
    pub fn variants(&self, ty: &Ty) -> Option<Vec<Constructor>> {
        let field = |t: Ty| FieldInfo {
            name: "0".into(),
            ty: t,
            public: true,
        };
        match ty.strip_refs() {
            Ty::Named(i, args) => {
                let n = &self.nominal[*i];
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
        let bindings = nominal
            .params
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        Some((index, substitute(&field.ty, &bindings), field.public))
    }
    pub fn def_module(&self, ty: &Ty) -> Option<usize> {
        match ty.strip_refs() {
            Ty::Named(i, _) => Some(self.nominal[*i].definition.module),
            Ty::String => self
                .modules
                .iter()
                .position(|module| module.builtin && module.path == "std.text"),
            Ty::Int { .. } | Ty::Float(_) => self
                .modules
                .iter()
                .position(|module| module.builtin && module.path == "std.math"),
            _ => None,
        }
    }
    pub fn constructor(
        &self,
        module: usize,
        path: &[&str],
        expected: Option<&Ty>,
    ) -> Result<Option<(Ty, Constructor)>, Diagnostic> {
        let Some(name) = path.last() else {
            return Ok(None);
        };
        let qualified = if path.len() > 1 {
            self.resolve(module, &path[..path.len() - 1]).ok()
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
            if visible
                && let Some(variant) = self
                    .variants(ty)
                    .and_then(|vs| vs.into_iter().find(|v| v.name == *name))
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
        for (index, nominal) in self.nominal.iter().enumerate() {
            let visible = if nominal.is_enum {
                qualified == Some(nominal.definition)
                    || path.len() == 1
                        && (nominal.definition.module == module
                            || self.resolve(module, &[nominal.name.as_str()]).ok()
                                == Some(nominal.definition))
            } else {
                whole == Some(nominal.definition)
            };
            if !visible || !nominal.params.is_empty() {
                continue;
            }
            if let Some(variant) = nominal
                .variants
                .iter()
                .find(|v| v.name == *name || !nominal.is_enum)
            {
                candidates.push((Ty::Named(index, Vec::new()), variant.clone()));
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
    let mut hash = blake3::Hasher::new_derive_key("gugu-semantic-names-v1");
    for definition in &names.definitions {
        hash.update(&definition.stable_key);
    }
    for import in &names.imports {
        hash.update(
            &u64::try_from(import.module.index())
                .expect("模块编号")
                .to_le_bytes(),
        );
        hash.update(&(import.alias.len() as u64).to_le_bytes());
        hash.update(import.alias.as_bytes());
        hash.update(
            format!(
                "{:?}:{:?}:{}",
                import.namespace, import.target, import.public
            )
            .as_bytes(),
        );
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

fn span_key(
    span: &crate::Span,
) -> (
    crate::SourceFileId,
    crate::source::SourceTableId,
    crate::ExpansionId,
    u32,
    u32,
) {
    (
        span.file(),
        span.table(),
        span.expansion(),
        span.start(),
        span.end(),
    )
}
