//! 面向已均匀摘要键（`[u8; 32]` BLAKE3）与内部长符号串的轻量零依赖哈希器。
//!
//! - [`IdentityHash32`] 直接抽取 32 字节 BLAKE3 摘要的前 8 字节作为桶索引，省去重复多轮混淆，
//!   同时哈希表仍执行完整 32 字节精确相等校验。
//! - [`FastSymHasher`] 仅采样字符串长度、首尾 8 字节并做一次乘法混淆，针对 79 字节的
//!   `__gugu_runtime_<64 hex>` 与常见内部符号在 ~6 条指令内完成哈希，等价性仍由完整字节比对保证。

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// 针对已由 BLAKE3 均匀分布的 `[u8; 32]` 键的恒等哈希器。
#[derive(Default)]
pub(crate) struct IdentityHash32(u64);

impl Hasher for IdentityHash32 {
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline(always)]
    fn write(&mut self, bytes: &[u8]) {
        if let Ok(chunk) = bytes.get(..8).unwrap_or(&[]).try_into() {
            let word = u64::from_ne_bytes(chunk);
            self.0 = self.0.rotate_left(13) ^ word;
        } else {
            let mut word = bytes.len() as u64;
            for &byte in bytes {
                word = (word << 8) | u64::from(byte);
            }
            self.0 = self.0.rotate_left(13) ^ word;
        }
    }
}

pub(crate) type HashMap32<V> = HashMap<[u8; 32], V, BuildHasherDefault<IdentityHash32>>;
pub(crate) type HashSet32 = HashSet<[u8; 32], BuildHasherDefault<IdentityHash32>>;

/// 针对受信任内部符号名（尤其是末尾含 BLAKE3 十六进制熵的长符号）的快速字符串哈希器。
#[derive(Default)]
pub(crate) struct FastSymHasher(u64);

impl Hasher for FastSymHasher {
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline(always)]
    fn write(&mut self, bytes: &[u8]) {
        let len = bytes.len();
        let word = if len >= 8 {
            let head = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            let tail = u64::from_ne_bytes(bytes[len - 8..].try_into().unwrap());
            tail ^ head.rotate_left(7) ^ (len as u64)
        } else {
            let mut acc = len as u64;
            for &byte in bytes {
                acc = (acc << 8) | u64::from(byte);
            }
            acc
        };
        let mixed = word.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = self.0.rotate_left(17) ^ mixed ^ (mixed >> 32);
    }

    #[inline(always)]
    fn write_u8(&mut self, _i: u8) {}
}

pub(crate) type FastSymMap<K, V> = HashMap<K, V, BuildHasherDefault<FastSymHasher>>;
pub(crate) type FastSymSet<K> = HashSet<K, BuildHasherDefault<FastSymHasher>>;

/// 对 `lir` 全部函数体指纹做 128 位有序快速折合，用于防御测试辅助 `lir.with_bodies`
/// 替换函数体但沿用旧世界指纹的场景。
pub(crate) fn fold_body_fingerprints(lir: &crate::lir::Validated) -> (u64, u64) {
    let mut lo = lir.body_count() as u64;
    let mut hi = 0x517c_c1b7_2722_0a95_u64;
    for index in 0..lir.body_count() {
        let fp = lir.body_fingerprint(index);
        let w0 = u64::from_le_bytes(fp[0..8].try_into().unwrap());
        let w1 = u64::from_le_bytes(fp[8..16].try_into().unwrap());
        let w2 = u64::from_le_bytes(fp[16..24].try_into().unwrap());
        let w3 = u64::from_le_bytes(fp[24..32].try_into().unwrap());
        lo = lo.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ w0 ^ w2.rotate_left(19);
        hi = hi.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ w1 ^ w3.rotate_left(29);
    }
    (lo, hi)
}

/// 32 字节摘要的快速字典序比较：优先大端比较前 8 字节，几乎每次单条寄存器指令即可决出胜负，
/// 消除排序期上万次 libc `memcmp` 调用，与 `[u8; 32]::cmp` 严格等价。
#[inline(always)]
pub(crate) fn cmp_bytes32(a: &[u8; 32], b: &[u8; 32]) -> std::cmp::Ordering {
    let a0 = u64::from_be_bytes([a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]]);
    let b0 = u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    if a0 != b0 {
        return a0.cmp(&b0);
    }
    a[8..].cmp(&b[8..])
}
