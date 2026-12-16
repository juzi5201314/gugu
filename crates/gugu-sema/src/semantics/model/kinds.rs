use super::{ArrayLength, Representation};
use crate::ast::ItemId;
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub enum Ty {
    Error,
    Var(u32),
    Never,
    Unit,
    Bool,
    Int {
        signed: bool,
        bits: u16,
    },
    Float(u16),
    Char,
    String,
    Ref(Box<Ty>),
    Ptr(Box<Ty>),
    Slice(Box<Ty>),
    Array(Box<Ty>, ArrayLength),
    Const(ArrayLength),
    Tuple(Vec<Ty>),
    Function(Vec<Ty>, Box<Ty>),
    Callable(CallableId, Vec<Ty>, Box<Ty>),
    Named(usize, Vec<Ty>),
    Param(String),
    Projection(Box<Ty>, crate::semantics::traits::TraitRef, String),
    Opaque(u32, Vec<Ty>),
    Dyn(Vec<crate::semantics::traits::TraitRef>),
    TypeId,
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    /// 格式 trait 的写入目标。载荷方法随 `std.fmt` 提供。
    Formatter,
    Range,
    Chan(Box<Ty>),
    Join(Box<Ty>),
    ChanClosed,
    TrySendErr,
    TryRecvErr,
    Panic,
    MaybeUninit(Box<Ty>),
}

/// 函数项和闭包的身份来自模块内稠密 FnDecl 编号，不使用地址。
#[derive(
    Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct CallableId {
    pub module: usize,
    pub function: u32,
}
impl Ty {
    pub fn int() -> Self {
        Self::Int {
            signed: true,
            bits: 64,
        }
    }
    pub fn strip_refs(&self) -> &Self {
        match self {
            Self::Ref(t) => t.strip_refs(),
            _ => self,
        }
    }
    pub fn signature(&self) -> Option<(&[Ty], &Ty)> {
        match self {
            Self::Function(params, ret) => Some((params, ret)),
            Self::Callable(_, _, signature) => signature.signature(),
            _ => None,
        }
    }
    pub(in super::super) fn contains_inference(&self) -> bool {
        self.any_inference(&mut |_| true)
    }

    pub(in super::super) fn any_inference(&self, visit: &mut impl FnMut(u32) -> bool) -> bool {
        self.any_part(&mut |part| match part {
            Self::Var(id) => visit(*id),
            Self::Const(n) | Self::Array(_, n) => n.inference_var().is_some_and(&mut *visit),
            _ => false,
        })
    }

    pub(in super::super) fn contains_projection(&self) -> bool {
        self.any_part(&mut |ty| matches!(ty, Self::Projection(..)))
    }

    // 保留推断收集顺序，尤其是数组先访问元素、再访问长度。
    fn any_part(&self, visit: &mut impl FnMut(&Self) -> bool) -> bool {
        let nested = match self {
            Self::Array(ty, _)
            | Self::Ref(ty)
            | Self::Ptr(ty)
            | Self::Slice(ty)
            | Self::Option(ty)
            | Self::Chan(ty)
            | Self::Join(ty)
            | Self::MaybeUninit(ty) => ty.any_part(visit),
            Self::Tuple(types) | Self::Named(_, types) | Self::Opaque(_, types) => {
                types.iter().any(|ty| ty.any_part(visit))
            }
            Self::Function(params, result) | Self::Callable(_, params, result) => {
                params.iter().any(|ty| ty.any_part(visit)) || result.any_part(visit)
            }
            Self::Result(ok, error) => ok.any_part(visit) || error.any_part(visit),
            Self::Projection(ty, interface, _) => {
                ty.any_part(visit) || interface.arguments.iter().any(|ty| ty.any_part(visit))
            }
            Self::Dyn(interfaces) => interfaces
                .iter()
                .flat_map(|interface| &interface.arguments)
                .any(|ty| ty.any_part(visit)),
            _ => false,
        };
        nested || visit(self)
    }
    pub fn primitive(name: &str) -> Option<Self> {
        Some(match name {
            "bool" => Self::Bool,
            "char" => Self::Char,
            "string" => Self::String,
            "TypeId" => Self::TypeId,
            "int" | "i64" | "isize" => Self::int(),
            "uint" | "u64" | "usize" => Self::Int {
                signed: false,
                bits: 64,
            },
            "byte" | "u8" => Self::Int {
                signed: false,
                bits: 8,
            },
            "float" | "f64" => Self::Float(64),
            "f32" => Self::Float(32),
            "i8" => Self::Int {
                signed: true,
                bits: 8,
            },
            "i16" => Self::Int {
                signed: true,
                bits: 16,
            },
            "i32" => Self::Int {
                signed: true,
                bits: 32,
            },
            "i128" => Self::Int {
                signed: true,
                bits: 128,
            },
            "u16" => Self::Int {
                signed: false,
                bits: 16,
            },
            "u32" => Self::Int {
                signed: false,
                bits: 32,
            },
            "u128" => Self::Int {
                signed: false,
                bits: 128,
            },
            "Formatter" => Self::Formatter,
            "Range" => Self::Range,
            "ChanClosed" => Self::ChanClosed,
            "TrySendErr" => Self::TrySendErr,
            "TryRecvErr" => Self::TryRecvErr,
            "Panic" => Self::Panic,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DefRef {
    pub module: usize,
    pub item: ItemId,
}
#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub name: String,
    pub ty: Ty,
    pub public: bool,
}
#[derive(Clone, Debug)]
pub struct Constructor {
    pub index: usize,
    pub name: String,
    pub fields: Vec<FieldInfo>,
    pub record: bool,
}

/// 只为一处具名构造或模式临时索引较宽且密集的字段表。
/// 仍按源码顺序处理表达式和模式，表中只存声明位置，不遍历散列表。
pub(in crate::semantics) struct FieldLookup<'a> {
    fields: &'a [FieldInfo],
    positions: Option<super::HashMap<&'a str, usize>>,
}

impl Constructor {
    pub(in crate::semantics) fn field_lookup(&self, written: u32) -> FieldLookup<'_> {
        let fields = &self.fields;
        let positions =
            (fields.len() >= 64 && written as usize >= fields.len().div_ceil(2)).then(|| {
                let mut positions = super::HashMap::with_capacity(fields.len());
                for (index, field) in fields.iter().enumerate() {
                    positions.entry(field.name.as_str()).or_insert(index);
                }
                positions
            });
        FieldLookup { fields, positions }
    }
}

impl<'a> FieldLookup<'a> {
    pub(in crate::semantics) fn find(&self, name: &str) -> Option<(usize, &'a FieldInfo)> {
        match &self.positions {
            Some(positions) => positions.get(name).map(|&i| (i, &self.fields[i])),
            None => self.fields.iter().enumerate().find(|(_, f)| f.name == name),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Nominal {
    pub definition: DefRef,
    pub name: String,
    pub params: Vec<String>,
    pub variants: Vec<Constructor>,
    /// 枚举按稠密变体编号索引；规范限定判别值为 int，非枚举为空。
    pub discriminants: Vec<i64>,
    pub is_enum: bool,
    pub repr: Representation,
}
