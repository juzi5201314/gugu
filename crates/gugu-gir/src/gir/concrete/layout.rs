use super::{
    Diagnostic, Field, Layout, MonoContext, PassingClass, TypeKind, TypeLayout, hir, id, invalid,
};
use crate::semantics::Ty;
use crate::types::Layouts;
use std::collections::{BTreeMap, HashMap};

/// 跨具体 body 复用的布局与映射缓冲：整个 `concrete::build` 只构造一次 `Layouts` 并用代数戳清零 `bindings`。
pub(super) struct LayoutArena<'a, 'm> {
    layouts: Layouts<'a, 'm>,
    /// `(generation, bound_id)`；按 `hir::TypeId` 稠密索引，切换 body 仅自增 `generation`。
    bindings: Vec<(u32, u32)>,
    generation: u32,
    indices: HashMap<Ty, u32>,
}

impl<'a, 'm> LayoutArena<'a, 'm> {
    pub(super) fn new(context: &'a MonoContext<'m>) -> Self {
        Self {
            layouts: Layouts::new(context.model, context.checked),
            bindings: vec![(0, 0); context.module.types.len()],
            generation: 0,
            indices: HashMap::new(),
        }
    }

    pub(super) fn builder<'s>(
        &'s mut self,
        context: &'a MonoContext<'m>,
        substitutions: &'s BTreeMap<String, Ty>,
    ) -> Builder<'s, 'a, 'm> {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.bindings.fill((0, 0));
            self.generation = 1;
        }
        self.indices.clear();
        Builder {
            context,
            substitutions,
            arena: self,
            types: Vec::new(),
            deferred: Vec::new(),
        }
    }
}

pub(super) struct Builder<'s, 'a, 'm> {
    pub(super) context: &'a MonoContext<'m>,
    substitutions: &'s BTreeMap<String, Ty>,
    arena: &'s mut LayoutArena<'a, 'm>,
    types: Vec<Option<TypeLayout>>,
    /// 引用目标先分配稠密编号，在外层值布局闭合后再展开。
    deferred: Vec<(u32, Ty)>,
}

impl<'s, 'a, 'm> Builder<'s, 'a, 'm> {
    pub(super) fn source(&mut self, source: hir::TypeId) -> Result<hir::TypeId, Diagnostic> {
        let index = source.index();
        let (generation, bound) = self.arena.bindings[index];
        if generation == self.arena.generation {
            return Ok(hir::TypeId(bound));
        }
        let ty = self.context.type_at(source, self.substitutions)?;
        let bound = self.intern(&ty)?;
        self.arena.bindings[index] = (self.arena.generation, bound);
        Ok(hir::TypeId(bound))
    }

    pub(super) fn address_type(&mut self, source: hir::TypeId) -> Result<hir::TypeId, Diagnostic> {
        let value = self.context.type_at(source, self.substitutions)?;
        self.intern(&Ty::Ref(Box::new(value))).map(hir::TypeId)
    }

    pub(super) fn finish(mut self) -> Result<Vec<TypeLayout>, Diagnostic> {
        while let Some((index, ty)) = self.deferred.pop() {
            self.fill(index, &ty)?;
        }
        self.types
            .into_iter()
            .map(|ty| ty.ok_or_else(|| invalid("具体类型递归未闭合")))
            .collect()
    }

    pub(super) fn intern(&mut self, ty: &Ty) -> Result<u32, Diagnostic> {
        let ty = crate::mono::universe::concrete(self.context, ty)?.into_owned();
        if let Some(&index) = self.arena.indices.get(&ty) {
            if let Some(position) = self
                .deferred
                .iter()
                .position(|(pending, _)| *pending == index)
            {
                let (_, pending) = self.deferred.swap_remove(position);
                self.fill(index, &pending)?;
            }
            return Ok(index);
        }
        let index = id(self.types.len());
        self.arena.indices.insert(ty.clone(), index);
        self.types.push(None);
        self.fill(index, &ty)?;
        Ok(index)
    }

    fn referent(&mut self, ty: &Ty) -> Result<u32, Diagnostic> {
        let ty = crate::mono::universe::concrete(self.context, ty)?.into_owned();
        if let Some(&index) = self.arena.indices.get(&ty) {
            return Ok(index);
        }
        let index = id(self.types.len());
        self.arena.indices.insert(ty.clone(), index);
        self.types.push(None);
        self.deferred.push((index, ty));
        Ok(index)
    }

    fn fill(&mut self, index: u32, ty: &Ty) -> Result<(), Diagnostic> {
        if self.types[super::index(index)].is_some() {
            return Ok(());
        }
        let layout = self.arena.layouts.layout(ty)?;
        let key = self.context.type_key(ty)?;
        let (kind, passing) = self.kind(ty, layout)?;
        self.types[super::index(index)] = Some(TypeLayout {
            key,
            layout,
            kind,
            passing,
            transparent: matches!(ty, Ty::Named(index, _) if self.context.model.nominal[*index].repr.transparent()),
            packed: matches!(ty, Ty::Named(index, _) if self.context.model.nominal[*index].repr.packed()),
            c_repr: match ty {
                Ty::Named(index, _) if self.context.model.nominal[*index].is_enum => {
                    self.context.model.nominal[*index]
                        .repr
                        .tag
                        .map(|(signed, bits)| super::CRepresentation::Integer { signed, bits })
                }
                _ if self.context.model.is_union(ty) => Some(super::CRepresentation::Union),
                _ => None,
            },
        });
        Ok(())
    }

    fn kind(
        &mut self,
        ty: &Ty,
        layout: Option<Layout>,
    ) -> Result<(TypeKind, PassingClass), Diagnostic> {
        let bits = PassingClass::BITS;
        let identity = PassingClass::IDENTITY;
        Ok(match ty {
            Ty::Const(_) => return Err(invalid("comptime 实参不是运行期类型")),
            Ty::Never => (TypeKind::Never, bits),
            Ty::Unit => (TypeKind::Unit, bits),
            Ty::Bool => (TypeKind::Bool, bits),
            Ty::Char => (TypeKind::Char, bits),
            Ty::Int {
                signed,
                bits: width,
            } => (
                TypeKind::Int {
                    signed: *signed,
                    bits: *width,
                },
                bits,
            ),
            Ty::Float(width) => (TypeKind::Float(*width), bits),
            Ty::TypeId => (TypeKind::TypeId, bits),
            Ty::Formatter => (TypeKind::Formatter, bits),
            Ty::String => (TypeKind::String, PassingClass::COW),
            Ty::Ref(inner) => (TypeKind::Reference(self.referent(inner)?), identity),
            Ty::Ptr(inner) => (TypeKind::Pointer(self.referent(inner)?), bits),
            Ty::Slice(inner) => (TypeKind::Slice(self.referent(inner)?), identity),
            Ty::Chan(inner) => (TypeKind::Channel(self.referent(inner)?), identity),
            Ty::Join(inner) => (TypeKind::Join(self.referent(inner)?), identity),
            Ty::Panic => (TypeKind::Panic, identity),
            Ty::MaybeUninit(inner) => {
                let inner = self.intern(inner)?;
                (TypeKind::MaybeUninit(inner), self.passing(inner)?)
            }
            Ty::Array(element, count) => {
                let element = self.intern(element)?;
                let count = count.known().ok_or_else(|| invalid("数组长度尚未实例化"))?;
                let passing = if count == 0 {
                    bits
                } else {
                    self.passing(element)?
                };
                (TypeKind::Array { element, count }, passing)
            }
            Ty::Tuple(_)
            | Ty::Named(..)
            | Ty::Option(_)
            | Ty::Result(..)
            | Ty::Range
            | Ty::ChanClosed
            | Ty::TrySendErr
            | Ty::TryRecvErr => self.aggregate(ty)?,
            Ty::Callable(callable, arguments, _) => {
                let arguments = arguments
                    .iter()
                    .filter(|ty| crate::mono::universe::is_concrete(ty))
                    .map(|ty| self.context.type_key(ty))
                    .collect::<Result<_, _>>()?;
                (
                    TypeKind::FunctionItem {
                        definition: self.context.identities.function(*callable).0,
                        capturing: layout.is_some_and(|layout| layout.size != 0),
                        arguments,
                    },
                    identity,
                )
            }
            Ty::Function(parameters, result) => {
                let parameters = parameters
                    .iter()
                    .map(|ty| self.intern(ty))
                    .collect::<Result<_, _>>()?;
                (
                    TypeKind::Function {
                        parameters,
                        result: self.intern(result)?,
                    },
                    identity,
                )
            }
            Ty::Dyn(_) => (TypeKind::Dynamic, identity),
            Ty::Error | Ty::Var(_) | Ty::Param(_) | Ty::Projection(..) | Ty::Opaque(..) => {
                return Err(invalid("具体 GIR 中仍有未替换类型"));
            }
        })
    }

    fn passing(&self, index: u32) -> Result<PassingClass, Diagnostic> {
        self.types[super::index(index)]
            .as_ref()
            .map(|ty| ty.passing)
            .ok_or_else(|| invalid("值布局形成递归；引用应当先终止类别递归"))
    }

    fn aggregate(&mut self, ty: &Ty) -> Result<(TypeKind, PassingClass), Diagnostic> {
        let layout = self.arena.layouts.aggregate_layout(ty)?;
        let mut passing = PassingClass::BITS;
        let mut variants = Vec::with_capacity(layout.variants.len());
        for variant in layout.variants {
            let mut fields = Vec::with_capacity(variant.len());
            for (ty, offset) in variant {
                let ty = self.intern(&ty)?;
                passing = passing.union(self.passing(ty)?);
                fields.push(Field { ty, offset });
            }
            variants.push(fields);
        }
        if let Ty::Named(nominal, _) = ty {
            let definition = self
                .context
                .identities
                .item(self.context.model.nominal[*nominal].definition);
            if let Some(class) = super::super::passing::lang_item(self.context.module, definition) {
                passing = class;
            }
        }
        Ok((
            TypeKind::Aggregate {
                tag_bytes: layout
                    .tag
                    .map_or(0, |tag| u8::try_from(tag.size).expect("tag 不超过 16 字节")),
                discriminants: layout.discriminants,
                variants,
            },
            passing,
        ))
    }
}
