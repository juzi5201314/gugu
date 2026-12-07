//! raw slab 的 dense size class 表与 stride 除法常量。
//!
//! `RuntimeSizeClass` 按 dense id 索引，不使用映射容器；每个 class 记录 payload、stride、
//! 对齐、每 span 的 slot 数与 metadata bytes、link 复用能力、clear/poison 策略和所属
//! adapter domain。只有 layout、drop、scan 与 owner 规则完全相同的记录才允许物理复用
//! free list，`verify` 拒绝同 stride 但策略不同的 class。

use serde::{Deserialize, Serialize};

use super::RAW_SLAB_PAGE_BYTES;
use super::slab::{MemoryDomainId, RawInvariant};

/// slot 头部保留字节；link 与状态字占用这段区域，payload 从其后开始。
pub const SLOT_HEADER_BYTES: u32 = 8;

/// ResourceCell header 字节数；`leases` 到 `reserved` 共 64 byte，payload 从其后开始。
pub const RESOURCE_SLOT_HEADER_BYTES: u32 = 64;

/// intrusive link 所需的字节数（编码后的 64-bit link）。
pub const LINK_BYTES: u32 = 8;

/// 复用 slot 前必须清除的字段位。
pub struct ClearField;
impl ClearField {
    /// pointer 或 descriptor 字段。
    pub const POINTER: u32 = 1;
    /// length 或 capacity 字段。
    pub const LENGTH: u32 = 2;
    /// integrity secret 索引或 token 副本。
    pub const SECRET: u32 = 4;
    /// resource 状态或 lease 计数。
    pub const RESOURCE_STATE: u32 = 8;
}

/// 一个 raw size class 的 dense 编号。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct RuntimeSizeClassId(u16);

impl RuntimeSizeClassId {
    /// 返回编号原值。
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// 由编号原值还原。
    pub const fn from_raw(raw: u16) -> Self {
        Self(raw)
    }

    /// 返回作为表下标的编号。
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// class 的 drop/scan 不变量；不同的策略禁止共享 free list。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum DropScanPolicy {
    /// managed plane 的对象；raw slab 不使用。
    Managed,
    /// 不含 managed pointer 的 raw 记录。
    RawNoPointers,
    /// 由 lease 计数与 close 状态线性化的 resource slot。
    ResourceLease,
}

/// 一个 raw slab size class 的完整描述。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RuntimeSizeClass {
    pub id: RuntimeSizeClassId,
    pub payload_bytes: u32,
    pub slot_stride: u32,
    /// slot 前置 header 字节数；raw 记录为 8，ResourceCell 为 64。
    pub header_bytes: u32,
    pub alignment: u32,
    pub slots_per_span: u32,
    pub metadata_bytes: u32,
    /// slot 前置区域能否承载 free-list link。
    pub link_usable: bool,
    pub clear_mask: u32,
    pub poison: bool,
    pub policy: DropScanPolicy,
    pub domain: MemoryDomainId,
}

impl RuntimeSizeClass {
    /// 返回该 class 的 stride 除法常量。
    pub fn division(&self) -> StrideDivision {
        StrideDivision::new(self.slot_stride)
    }

    /// 返回一个 slot 的 payload 起始偏移。
    pub const fn payload_offset(&self) -> u32 {
        self.header_bytes
    }

    /// 返回该 class 是否由 lease 计数与 close 状态线性化。
    pub const fn is_resource(self) -> bool {
        matches!(self.policy, DropScanPolicy::ResourceLease)
    }

    /// 返回给定 slot 编号在 span 内的字节偏移。
    pub fn slot_offset(&self, index: u32) -> u64 {
        u64::from(index) * u64::from(self.slot_stride)
    }

    /// 由 span 内字节偏移精确反推 slot 编号。
    pub fn exact_index(&self, offset: u64) -> u32 {
        u32::try_from(offset / u64::from(self.slot_stride)).expect("slot 编号适配 u32")
    }
}

/// 非二次幂 stride 的 reciprocal 除法常量。
///
/// `reciprocal` 取 `ceil(2^64 / stride)`；对本文档规定的使用域（span 内偏移，最大
/// `RAW_SLAB_PAGE_BYTES`，且 stride ≤ `u32::MAX`），当 `n * (reciprocal * stride - 2^64)
/// < 2^64` 时 `index_of(n)` 与精确除法等价，`verify` 以充要极值点校验确认这一点。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StrideDivision {
    reciprocal: u64,
    shift: u32,
}

impl StrideDivision {
    /// 为给定 stride 生成常量；stride 为 0 时使用 1 以避免除零。
    pub fn new(stride: u32) -> Self {
        let divisor = u128::from(stride.max(1));
        let reciprocal = (1_u128 << 64).div_ceil(divisor);
        Self {
            reciprocal: u64::try_from(reciprocal).unwrap_or(u64::MAX),
            shift: 64,
        }
    }

    /// 返回 reciprocal 常量。
    pub const fn reciprocal(&self) -> u64 {
        self.reciprocal
    }

    /// 返回移位位数。
    pub const fn shift(&self) -> u32 {
        self.shift
    }

    /// 用乘法与移位求 `offset / stride`；调用者必须已用 `verify` 确认使用域。
    pub fn index_of(&self, offset: u64) -> u64 {
        ((u128::from(offset) * u128::from(self.reciprocal)) >> self.shift) as u64
    }

    /// 在使用域 `[0, domain]` 与边界样本上以 O(1) 充要不等式校验常量与精确除余等价。
    ///
    /// 对任意 `offset = q * stride + rem`（`0 <= rem < stride`），要求
    /// `q * 2^shift <= offset * reciprocal < (q + 1) * 2^shift`。
    /// 因 `domain >= stride + 1`，下界在 `offset = stride` 处最紧（充要条件为
    /// `stride * reciprocal >= 2^shift`）；在下界成立时，误差项
    /// `q * (stride * reciprocal - 2^shift) + rem * reciprocal` 随 `q` 与 `rem`
    /// 单调不减，因此在 `[0, domain]` 上的上界必在 `floor(domain / stride) * stride - 1`
    /// 或 `domain` 两点之一取得。同时在 `u128` 域校验结果无高位截断，因而与逐点穷举完全等价。
    pub fn verify(&self, stride: u32) -> Result<(), RawInvariant> {
        let stride = u64::from(stride);
        if stride == 0 {
            return Err(RawInvariant::new("size class stride 不能为 0"));
        }
        if self.shift >= 128 {
            return Err(RawInvariant::new(format!(
                "stride {stride} 的 reciprocal 移位 {} 超出 u128 范围",
                self.shift
            )));
        }
        let check_exact = |offset: u64, label: &str| -> Result<(), RawInvariant> {
            let raw = (u128::from(offset) * u128::from(self.reciprocal)) >> self.shift;
            let expected = offset / stride;
            if raw != u128::from(expected) {
                return Err(RawInvariant::new(format!(
                    "stride {stride} 的 reciprocal 除法在{label} {offset} 偏离精确除法"
                )));
            }
            debug_assert!(self.index_of(offset) == expected);
            debug_assert!(expected * stride <= offset);
            Ok(())
        };
        let domain = RAW_SLAB_PAGE_BYTES.max(stride + 1);
        let max_quotient = domain / stride;
        debug_assert!(max_quotient >= 1);
        // 下界极值点（offset = stride）与上界两个极值点覆盖整个 [0, domain]。
        for offset in [0, stride, max_quotient * stride - 1, domain] {
            check_exact(offset, "偏移")?;
        }
        for sample in [
            0,
            1,
            stride - 1,
            stride,
            stride + 1,
            u64::from(u32::MAX) - 1,
            u64::from(u32::MAX),
        ] {
            check_exact(sample, "边界样本")?;
        }
        Ok(())
    }
}

/// 按 dense id 索引的 raw size class 表。
///
/// 表是编译期阶梯加显式追加的固定序列；下标访问与规范排序都依赖稠密编号，因此不使用
/// 任何映射容器，`verify` 会拒绝非稠密编号。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RuntimeSizeClassTable {
    classes: Vec<RuntimeSizeClass>,
}

impl RuntimeSizeClassTable {
    /// 由规范阶梯构造 raw plane 的 class 表。
    pub fn ladder(domain: MemoryDomainId) -> Result<Self, RawInvariant> {
        Self::build_ladder(domain, SLOT_HEADER_BYTES, DropScanPolicy::RawNoPointers)
    }

    /// 由规范阶梯构造 ResourceCell slab 的 class 表；header 固定 64 byte。
    pub fn resource_ladder() -> Result<Self, RawInvariant> {
        Self::build_ladder(
            MemoryDomainId::RESOURCE,
            RESOURCE_SLOT_HEADER_BYTES,
            DropScanPolicy::ResourceLease,
        )
    }

    /// 按 header 与 drop/scan 策略构造规范阶梯；阶梯本身由策略选择。
    fn build_ladder(
        domain: MemoryDomainId,
        header_bytes: u32,
        policy: DropScanPolicy,
    ) -> Result<Self, RawInvariant> {
        let ladder = match policy {
            DropScanPolicy::ResourceLease => &super::RESOURCE_CLASS_LADDER,
            DropScanPolicy::Managed | DropScanPolicy::RawNoPointers => &super::RAW_CLASS_LADDER,
        };
        let classes = ladder
            .iter()
            .enumerate()
            .map(|(index, stride)| RuntimeSizeClass {
                id: RuntimeSizeClassId(u16::try_from(index).expect("阶梯长度适配 u16")),
                payload_bytes: stride - header_bytes,
                slot_stride: *stride,
                header_bytes,
                alignment: (*stride).min(64),
                slots_per_span: u32::try_from(RAW_SLAB_PAGE_BYTES / u64::from(*stride))
                    .expect("每 span slot 数适配 u32"),
                metadata_bytes: u32::try_from(RAW_SLAB_PAGE_BYTES % u64::from(*stride))
                    .expect("span metadata 适配 u32"),
                link_usable: header_bytes >= LINK_BYTES,
                clear_mask: ClearField::POINTER
                    | ClearField::LENGTH
                    | ClearField::SECRET
                    | ClearField::RESOURCE_STATE,
                poison: true,
                policy,
                domain,
            })
            .collect();
        let table = Self { classes };
        table.verify()?;
        Ok(table)
    }

    /// 用显式 class 序列构造表；编号必须由调用者稠密分配。
    pub fn from_classes(classes: Vec<RuntimeSizeClass>) -> Result<Self, RawInvariant> {
        let table = Self { classes };
        table.verify()?;
        Ok(table)
    }

    /// 返回规范顺序的 class 序列。
    pub fn classes(&self) -> &[RuntimeSizeClass] {
        &self.classes
    }

    /// 按稠密编号取 class。
    pub fn get(&self, id: RuntimeSizeClassId) -> Option<&RuntimeSizeClass> {
        self.classes.get(id.index())
    }

    /// 返回能容纳给定 payload 与对齐要求的最小 class。
    pub fn lookup(&self, payload_bytes: u32, alignment: u32) -> Option<&RuntimeSizeClass> {
        self.classes
            .iter()
            .find(|class| class.payload_bytes >= payload_bytes && class.alignment >= alignment)
    }

    /// 返回 class 表的规范编码，供指纹使用。
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.classes.len() * 32);
        bytes.extend_from_slice(&(self.classes.len() as u32).to_le_bytes());
        for class in &self.classes {
            bytes.extend_from_slice(&class.id.raw().to_le_bytes());
            bytes.extend_from_slice(&class.payload_bytes.to_le_bytes());
            bytes.extend_from_slice(&class.slot_stride.to_le_bytes());
            bytes.extend_from_slice(&class.header_bytes.to_le_bytes());
            bytes.extend_from_slice(&class.alignment.to_le_bytes());
            bytes.extend_from_slice(&class.slots_per_span.to_le_bytes());
            bytes.extend_from_slice(&class.metadata_bytes.to_le_bytes());
            bytes.push(u8::from(class.link_usable));
            bytes.extend_from_slice(&class.clear_mask.to_le_bytes());
            bytes.push(u8::from(class.poison));
            bytes.push(class.policy as u8);
            bytes.push(class.domain.raw());
        }
        bytes
    }

    /// 校验稠密编号、阶梯一致性、link 能力、策略唯一性与 stride 除法常量。
    pub fn verify(&self) -> Result<(), RawInvariant> {
        if self.classes.is_empty() {
            return Err(RawInvariant::new("raw size class 表不能为空"));
        }
        for (index, class) in self.classes.iter().enumerate() {
            if class.id.index() != index {
                return Err(RawInvariant::new(format!(
                    "size class 编号不稠密：下标 {index} 存放 {}",
                    class.id.raw()
                )));
            }
            if class.header_bytes == 0 || class.slot_stride < class.header_bytes {
                return Err(RawInvariant::new("size class 的 header 超出 slot stride"));
            }
            if class.slot_stride <= LINK_BYTES {
                return Err(RawInvariant::new("size class 的 stride 不足 slot 头部"));
            }
            if class.payload_bytes != class.slot_stride - class.header_bytes {
                return Err(RawInvariant::new(
                    "size class 的 payload 与 header/stride 不一致",
                ));
            }
            if !class.alignment.is_power_of_two() || class.slot_stride % class.alignment != 0 {
                return Err(RawInvariant::new("size class 的 alignment 非法"));
            }
            let expected_slots = u32::try_from(RAW_SLAB_PAGE_BYTES / u64::from(class.slot_stride))
                .expect("每 span slot 数适配 u32");
            let expected_metadata =
                u32::try_from(RAW_SLAB_PAGE_BYTES % u64::from(class.slot_stride))
                    .expect("span metadata 适配 u32");
            if class.slots_per_span != expected_slots || class.metadata_bytes != expected_metadata {
                return Err(RawInvariant::new(
                    "size class 的每 span slot 数或 metadata bytes 与页布局不一致",
                ));
            }
            if class.link_usable != (class.header_bytes >= LINK_BYTES) {
                return Err(RawInvariant::new(
                    "size class 的 link 复用能力与 header 不一致",
                ));
            }
            match class.policy {
                DropScanPolicy::Managed => {
                    return Err(RawInvariant::new("raw size class 不能登记 managed 策略"));
                }
                DropScanPolicy::ResourceLease if class.domain != MemoryDomainId::RESOURCE => {
                    return Err(RawInvariant::new(
                        "resource lease class 必须属于 Resource domain",
                    ));
                }
                DropScanPolicy::RawNoPointers if class.domain == MemoryDomainId::RESOURCE => {
                    return Err(RawInvariant::new(
                        "Resource domain 的 class 必须使用 resource lease 策略",
                    ));
                }
                _ => {}
            }
            class.division().verify(class.slot_stride)?;
        }
        for (index, class) in self.classes.iter().enumerate() {
            for other in &self.classes[index + 1..] {
                if class.slot_stride == other.slot_stride
                    && (class.policy != other.policy
                        || class.clear_mask != other.clear_mask
                        || class.poison != other.poison
                        || class.domain != other.domain)
                {
                    return Err(RawInvariant::new(format!(
                        "stride {} 的 size class 之间 drop/scan 或 owner 规则不同",
                        class.slot_stride
                    )));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod division_tests {
    use super::{RAW_SLAB_PAGE_BYTES, StrideDivision};

    fn exhaustive_matches(division: StrideDivision, stride: u32) -> bool {
        if stride == 0 || division.shift >= 128 {
            return false;
        }
        let stride = u64::from(stride);
        let domain = RAW_SLAB_PAGE_BYTES.max(stride + 1);
        for offset in 0..=domain {
            let raw = (u128::from(offset) * u128::from(division.reciprocal)) >> division.shift;
            if raw != u128::from(offset / stride) {
                return false;
            }
        }
        for sample in [
            0,
            1,
            stride - 1,
            stride,
            stride + 1,
            u64::from(u32::MAX) - 1,
            u64::from(u32::MAX),
        ] {
            let raw = (u128::from(sample) * u128::from(division.reciprocal)) >> division.shift;
            if raw != u128::from(sample / stride) {
                return false;
            }
        }
        true
    }

    #[test]
    fn analytic_division_verify_matches_exhaustive_oracle() {
        for stride in [1_u32, 3, 7, 16, 24, 48, 64, 96, 128, 255, 1024, 4096] {
            let valid = StrideDivision::new(stride);
            assert_eq!(
                valid.verify(stride).is_ok(),
                exhaustive_matches(valid, stride),
                "合法 stride={stride}"
            );
            if stride >= 2 {
                assert!(valid.verify(stride).is_ok());
            } else {
                let identity = StrideDivision {
                    reciprocal: 1,
                    shift: 0,
                };
                assert!(identity.verify(1).is_ok());
                assert!(exhaustive_matches(identity, 1));
            }

            for tampered in [
                StrideDivision {
                    reciprocal: valid.reciprocal.wrapping_sub(1),
                    shift: valid.shift,
                },
                StrideDivision {
                    reciprocal: valid.reciprocal.wrapping_add(1),
                    shift: valid.shift,
                },
                StrideDivision {
                    reciprocal: valid.reciprocal,
                    shift: valid.shift - 1,
                },
                StrideDivision {
                    reciprocal: valid.reciprocal,
                    shift: valid.shift + 1,
                },
                StrideDivision {
                    reciprocal: valid.reciprocal,
                    shift: 128,
                },
                StrideDivision {
                    reciprocal: 0,
                    shift: 64,
                },
            ] {
                assert_eq!(
                    tampered.verify(stride).is_ok(),
                    exhaustive_matches(tampered, stride),
                    "篡改 stride={stride} division={tampered:?}"
                );
            }
        }
        assert!(StrideDivision::new(16).verify(0).is_err());
    }
}
