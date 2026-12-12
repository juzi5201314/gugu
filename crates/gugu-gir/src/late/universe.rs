//! 闭世界类型元数据：编号只存在于当前 universe，片段继续保存稳定类型键。
use crate::hash::hash_domain;
use crate::mono::keys::StableTypeKey;
use crate::{Diagnostic, DiagnosticCode};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MetadataShape {
    None,
    Direct(StableTypeKey),
    Interior(StableTypeKey),
    String,
    Array {
        element: StableTypeKey,
        count: u64,
    },
    Aggregate {
        tag: Option<(u64, u8)>,
        discriminants: Vec<u64>,
        variants: Vec<Vec<(StableTypeKey, u64)>>,
    },
    /// payload 从字 `first` 起连续 `count` 个 managed 直接指针字。
    /// 擦除函数只有次字是环境指针，dyn 只有首字是数据指针。
    ///
    /// 闭包环境与 spawn 参数包的槽保存的是 cell 地址（或 stable handle），**不是**内联的
    /// 被捕获类型。因此它们不能声明成 `Aggregate`：那会把「指向 cell 的指针字」当成
    /// 「内联的 `T`」，从而递归展开 `T` 的布局——捕获 `[int; 512]` 时展开出 512 个标量、
    /// 一个指针字都不登记，捕获的受管对象会在 nursery 重置后丢失。
    Pointers {
        first: u64,
        count: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    Unit,
    Bool,
    Char,
    Int { signed: bool, bits: u16 },
    Float(u16),
    TypeId,
    Tuple(Vec<StableTypeKey>),
    Array(StableTypeKey, u64),
    Struct(Vec<(String, StableTypeKey)>),
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TypeRecord {
    pub key: StableTypeKey,
    pub canonical: Vec<u8>,
    pub name: String,
    pub layout: Option<(u64, u64)>,
    pub children: Vec<StableTypeKey>,
    pub shape: Shape,
    /// 由具体语义类型推导的 trace/value 结构，不重新猜测机器布局。
    pub metadata: MetadataShape,
    /// PassingClass 位集合：bits=1、identity=2、cow=4、resource=8。
    pub passing: u8,
    /// 仅标准库 ByteBuffer 的本体拥有 seal 动作；不得向外层聚合传播。
    pub byte_buffer: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TypeUniverse {
    pub records: Vec<TypeRecord>,
    pub vtables: Vec<VtableReference>,
    pub fingerprint: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct VtableReference {
    pub interface: [u8; 32],
    pub concrete: u32,
    /// 擦除目标 `dyn Trait` 在冻结类型表中的编号。
    pub object: u32,
    /// 按 trait 声明槽顺序排列的方法实例；vtable shim/数据发射使用同一顺序。
    pub methods: Vec<crate::mono::instantiate::VtableMethodV1>,
}

impl TypeUniverse {
    /// 静态根发布、闭世界槽位计数、内建函数录制共用同一个受管字段判定。
    pub fn has_managed_fields(&self, key: &StableTypeKey) -> bool {
        self.metadata_is_managed(key, 0)
    }

    fn metadata_is_managed(&self, key: &StableTypeKey, depth: usize) -> bool {
        if depth > 16 {
            return true;
        }
        // 无冻结记录的类型不参与扫描。引用和切片视图本身是根，与 pointee 有无字段无关。
        let Ok(record) = self.record(key) else {
            return false;
        };
        match &record.metadata {
            MetadataShape::None => false,
            MetadataShape::String | MetadataShape::Direct(_) | MetadataShape::Interior(_) => true,
            MetadataShape::Pointers { count, .. } => *count > 0,
            MetadataShape::Array { element, .. } => self.metadata_is_managed(element, depth + 1),
            MetadataShape::Aggregate { variants, .. } => variants
                .iter()
                .flatten()
                .any(|(child, _)| self.metadata_is_managed(child, depth + 1)),
        }
    }

    pub fn type_id(&self, key: &StableTypeKey) -> Option<u32> {
        self.records
            .binary_search_by_key(key, |record| record.key)
            .ok()
            .map(|i| i as u32)
    }

    pub fn record(&self, key: &StableTypeKey) -> Result<&TypeRecord, Diagnostic> {
        self.type_id(key)
            .map(|id| &self.records[id as usize])
            .ok_or_else(|| invalid("冻结后不能发现新类型或无 TypeId 的类型"))
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        crate::canonical::hash_domain("gugu-type-universe-v1", &(&self.records, &self.vtables))
            .expect("类型表可序列化")
    }

    /// 只校验类型记录数组本身的有序性、摘要、布局和子类型闭包（无须克隆整表或重算 universe 指纹）。
    pub fn verify_records(records: &[TypeRecord]) -> Result<(), Diagnostic> {
        if records.len() > u32::MAX as usize
            || !records.windows(2).all(|pair| pair[0].key < pair[1].key)
        {
            return Err(invalid("type universe 编号、顺序或指纹不合法"));
        }
        for record in records {
            if record.key != hash_domain("gugu-mono-v1", &record.canonical)
                || record.canonical.len() < 2
                || matches!(
                    u16::from_le_bytes([record.canonical[0], record.canonical[1]]),
                    1 | 24
                )
                || record.name.is_empty()
                || record
                    .layout
                    .is_some_and(|(size, align)| !align.is_power_of_two() || size % align != 0)
                || !record.children.windows(2).all(|pair| pair[0] < pair[1])
                || matches!(
                    &record.metadata,
                    MetadataShape::Pointers { first, count }
                        if first.checked_add(*count).is_none_or(|end| {
                            record.layout.is_none_or(|(bytes, _)| end > bytes / 8)
                        })
                )
                || record.children.iter().any(|key| {
                    records
                        .binary_search_by_key(key, |entry| entry.key)
                        .is_err()
                })
            {
                return Err(invalid(&format!(
                    "类型 descriptor 身份、布局或子类型引用不合法：{} layout={:?} children_complete={}",
                    record.name,
                    record.layout,
                    record
                        .children
                        .iter()
                        .all(|key| records.binary_search_by_key(key, |entry| entry.key).is_ok()),
                )));
            }
        }
        Ok(())
    }

    pub fn verify(&self) -> Result<(), Diagnostic> {
        if self.fingerprint != self.fingerprint()
            || !self.vtables.windows(2).all(|pair| pair[0] < pair[1])
        {
            return Err(invalid("type universe 编号、顺序或指纹不合法"));
        }
        Self::verify_records(&self.records)?;
        if self.vtables.iter().any(|vtable| {
            vtable.concrete as usize >= self.records.len()
                || vtable.object as usize >= self.records.len()
        }) {
            return Err(invalid("vtable 的类型引用或方法表越界"));
        }
        Ok(())
    }
}

pub fn invalid(message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::LateComptime, message, None)
}
