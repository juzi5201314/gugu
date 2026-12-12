//! 内建实例的物化函数表：可安装集的判定、表项内容校验与构建期录制。
//!
//! 函数表在构建期由 canonical 程序的编译录制，每项按实例 MonoKey digest 存该实例各层的冻结
//! 结果：分析分片（函数摘要与本 owner 的证明）与下层（LIR、x64 片段）字节。
//!
//! 用户编译在单态化闭合之后求可安装集：实例 digest 在表内、它的 owner 在本 world 只有这一个
//! 实例，并且全部可执行 callee 同样可安装（按 callee 闭合取最大不动点）。在这个集合上安装的
//! 结果与现算一致：MonoKey 决定调用目标，集合内的 body 只调用集合内的 body；单实例 owner 的
//! 证明不与其它实例合并；内建 owner 与表达式编号处于编号前缀，证明键在两个 world 里同义；
//! 录制排除了读取类型宇宙稠密编号的实例，用户类型改变编号也不影响已安装的字节。不在集合内
//! 的实例照常现算，这是安装边界本身而不是回退；表项内容校验失败才是 compiler invariant。

use crate::analysis::{self, AnalysisWorldV1};
use crate::gir::body::{ConstValue, IntrinsicOp, Rvalue, StatementKind};
use crate::gir::{GirWorldV1, concrete::ConcreteBody};
use crate::hir::Module;
use crate::mono::{MonoWorldV1, digest_hex, digest_of};
use crate::runtime::RuntimeFunctionArtifactV1;
use crate::{Diagnostic, DiagnosticCode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// 本层在 `function_revisions` 里的层名前缀。
const LAYER: &str = "analysis.";

/// 最多保留 8 份不可变函数表分区的已校验位图；按 Bytes 指针身份复用，篡改任意缓冲必然未命中。
const VERIFIED_CACHE_CAPACITY: usize = 8;

struct VerifiedPartition {
    /// 持有全部 `Bytes` 所有权，确保缓存期间底层内存不会被回收复用。
    entries: Vec<RuntimeFunctionArtifactV1>,
    verified: Arc<[AtomicBool]>,
}

fn verified_cache() -> &'static Mutex<Vec<VerifiedPartition>> {
    static CACHE: OnceLock<Mutex<Vec<VerifiedPartition>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn same_function_partition(
    left: &[RuntimeFunctionArtifactV1],
    right: &[RuntimeFunctionArtifactV1],
) -> bool {
    let same_bytes =
        |a: &bytes::Bytes, b: &bytes::Bytes| a.len() == b.len() && a.as_ptr() == b.as_ptr();
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| {
            a.optimization_goal == b.optimization_goal
                && a.fingerprint == b.fingerprint
                && a.stable_mono_key == b.stable_mono_key
                && same_bytes(&a.analysis, &b.analysis)
                && same_bytes(&a.lir, &b.lir)
                && same_bytes(&a.x64, &b.x64)
                && same_bytes(&a.a64, &b.a64)
        })
}

fn verified_flags_for(entries: &[RuntimeFunctionArtifactV1]) -> Arc<[AtomicBool]> {
    let mut cache = verified_cache().lock().expect("函数表校验缓存锁中毒");
    if let Some(entry) = cache
        .iter()
        .find(|entry| same_function_partition(&entry.entries, entries))
    {
        return Arc::clone(&entry.verified);
    }
    let verified: Arc<[AtomicBool]> = (0..entries.len())
        .map(|_| AtomicBool::new(false))
        .collect::<Vec<_>>()
        .into();
    if cache.len() == VERIFIED_CACHE_CAPACITY {
        cache.remove(0);
    }
    cache.push(VerifiedPartition {
        entries: entries.to_vec(),
        verified: Arc::clone(&verified),
    });
    verified
}

/// 栈上编码 64 字节小写十六进制摘要，避免二分查找时逐次堆分配 `String`。
fn digest_hex_stack(digest: &[u8; 32]) -> [u8; 64] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 64];
    for (index, &byte) in digest.iter().enumerate() {
        out[index * 2] = HEX[(byte >> 4) as usize];
        out[index * 2 + 1] = HEX[(byte & 0x0f) as usize];
    }
    out
}

/// 本 world 的可安装集：`(实例 digest, 表项下标)`，按 digest 严格升序。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InstalledFunctions {
    members: Vec<([u8; 32], u32)>,
}

impl InstalledFunctions {
    /// 闭合实例图上的可安装集，并核对每个入选表项的内容摘要。
    pub fn resolve(
        module: &Module,
        mono: &MonoWorldV1,
        entries: &[RuntimeFunctionArtifactV1],
    ) -> Result<Self, Diagnostic> {
        if entries.is_empty() {
            return Ok(Self::default());
        }
        let selected = select(module, mono, |_, digest| {
            let key_bytes = digest_hex_stack(digest);
            let key = std::str::from_utf8(&key_bytes).expect("ASCII hex");
            entries
                .binary_search_by(|candidate| candidate.stable_mono_key.as_str().cmp(key))
                .ok()
                .map(|position| u32::try_from(position).expect("函数表下标适配 u32"))
        })?;
        let verified = verified_flags_for(entries);
        let mut members = Vec::with_capacity(selected.len());
        for (_, digest, position) in selected {
            let slot = position as usize;
            if !verified[slot].load(Ordering::Acquire) {
                let artifact = &entries[slot];
                if artifact.content_fingerprint() != artifact.fingerprint {
                    return Err(invariant(format!(
                        "内建函数表项 `{}` 的内容摘要不符",
                        artifact.stable_mono_key
                    )));
                }
                verified[slot].store(true, Ordering::Release);
            }
            members.push((digest, position));
        }
        Ok(Self { members })
    }

    /// 该实例摘要是否入选本 world 的可安装集。
    pub fn contains(&self, digest: &[u8; 32]) -> bool {
        self.members
            .binary_search_by(|(member, _)| member.cmp(digest))
            .is_ok()
    }

    /// 入选实例在函数表中的下标；不在可安装集内返回 `None`。
    pub fn entry_index(&self, digest: &[u8; 32]) -> Option<usize> {
        self.members
            .binary_search_by(|(member, _)| member.cmp(digest))
            .ok()
            .map(|index| self.members[index].1 as usize)
    }

    /// 入选实例的表项；不在可安装集内返回 `None`。
    pub fn entry<'a>(
        &self,
        entries: &'a [RuntimeFunctionArtifactV1],
        digest: &[u8; 32],
    ) -> Option<&'a RuntimeFunctionArtifactV1> {
        self.members
            .binary_search_by(|(member, _)| member.cmp(digest))
            .ok()
            .map(|index| &entries[self.members[index].1 as usize])
    }

    /// 入选实例数。
    pub fn len(&self) -> usize {
        self.members.len()
    }

    /// 可安装集是否为空。
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }
}

/// 构建期录制：从 canonical 程序的已完成 world 取内建实例的各层结果，按 key 升序。
///
/// `builtin` 是内建编号前缀的定义数；`lower` 按实例 digest 给出下层的录制字节 `(LIR, x64, A64)`。入选
/// 条件与安装端相同（单实例 owner、callee 闭合），另排除观察到预算耗尽的 owner（安装端组装的
/// SCC 预算位恒为假）、没有具体 body 的实例，以及读取类型宇宙稠密编号的实例
/// （[`reads_type_numbering`]）。
pub fn record(
    module: &Module,
    mono: &MonoWorldV1,
    gir: &GirWorldV1,
    world: &AnalysisWorldV1,
    builtin: usize,
    lower: impl Fn(&[u8; 32]) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), Diagnostic>,
) -> Result<Vec<RuntimeFunctionArtifactV1>, Diagnostic> {
    let mut concrete: Vec<([u8; 32], &ConcreteBody)> = gir
        .concrete
        .iter()
        .map(|body| (body.instance, body))
        .collect();
    concrete.sort_unstable_by_key(|(instance, _)| *instance);
    let mut late: Vec<[u8; 32]> = mono
        .late
        .results
        .iter()
        .map(|result| result.key.instance)
        .collect();
    late.sort_unstable();
    let selected = select(module, mono, |owner, digest| {
        let index = u32::try_from(owner).expect("owner 下标适配 u32");
        let body = concrete
            .binary_search_by_key(digest, |(instance, _)| *instance)
            .ok()
            .map(|position| concrete[position].1)?;
        (module.owners[owner].definition.index() < builtin
            && !world.owner_exhausted(index)
            // 受管静态初始化器发布时，LIR 还会隐式写入当前世界的 TypeId 和静态槽总数。
            // 不能把录制程序的稠密编号或配额带进用户程序。
            && !(body.body.kind == crate::gir::body::BodyKind::StaticInit
                && mono.universe.has_managed_fields(
                    &body.types[body.body.signature.result.0 as usize].key,
                ))
            && !reads_type_numbering(body, &late))
        .then_some(index)
    })?;
    selected
        .into_iter()
        .map(|(index, digest, owner)| {
            let mono_key = &mono.instances[index].mono_key;
            let analysis = analysis::encode_shard(world, owner, mono_key)
                .ok_or_else(|| invariant("录制的内建实例不在分析 world 中".to_owned()))?;
            let (lir, x64, a64) = lower(&digest)?;
            let mut artifact = RuntimeFunctionArtifactV1 {
                optimization_goal: gir.optimization_goal,
                stable_mono_key: digest_hex(&digest),
                fingerprint: [0; 32],
                analysis: analysis.into(),
                lir: lir.into(),
                x64: x64.into(),
                a64: a64.into(),
            };
            artifact.fingerprint = artifact.content_fingerprint();
            Ok(artifact)
        })
        .collect()
}

/// 具体 body 是否读取类型宇宙的稠密编号：类型常量与带类型实参的 `TypeId` 降为编号整数，
/// late 值（如 `TypeIdCount`）可以是编号的函数。编号随用户类型变化，这类 body 不能冻结。
///
/// `late` 是有 late 结果的实例 digest，升序。
pub(crate) fn reads_type_numbering(body: &ConcreteBody, late: &[[u8; 32]]) -> bool {
    fn mentions_type(value: &ConstValue) -> bool {
        match value {
            ConstValue::Type(_) => true,
            ConstValue::Aggregate(values) => values.iter().any(mentions_type),
            _ => false,
        }
    }
    late.binary_search(&body.instance).is_ok()
        || body
            .body
            .constants
            .iter()
            .any(|constant| mentions_type(&constant.value))
        || body.body.statements.iter().any(|statement| {
            matches!(
                &statement.kind,
                StatementKind::Assign(_, Rvalue::Intrinsic { op: IntrinsicOp::TypeId, types, .. })
                    if !types.is_empty()
            )
        })
}

/// 本层的 revision，按层名排序；安装端要求与物化表里 `analysis.` 前缀的条目完全一致。
pub fn revisions() -> Vec<(String, u32)> {
    vec![
        (
            "analysis.semantics".to_owned(),
            analysis::ANALYSIS_SEMANTICS_REVISION,
        ),
        ("analysis.shard".to_owned(), analysis::SHARD_REVISION),
        ("analysis.world".to_owned(), analysis::WORLD_SCHEMA_VERSION),
    ]
}

/// 物化表里属于本层的 revision 条目。
pub fn declared_revisions(declared: &[(String, u32)]) -> Vec<(String, u32)> {
    declared
        .iter()
        .filter(|(layer, _)| layer.starts_with(LAYER))
        .cloned()
        .collect()
}

/// 入选实例 `(实例下标, accept 的取值)`，按实例下标（即 digest）升序。
///
/// 无 HIR owner 的实例（常量）没有可执行 body，不入选，调用它们也不影响 caller；多实例
/// owner 的证明随其它实例变化，不入选；`accept` 按 `(owner 下标, digest)` 给出其余条件，
/// 最后按 callee 闭合。
fn select<T: Copy>(
    module: &Module,
    mono: &MonoWorldV1,
    accept: impl Fn(usize, &[u8; 32]) -> Option<T>,
) -> Result<Vec<(usize, [u8; 32], T)>, Diagnostic> {
    let digests: Vec<[u8; 32]> = mono
        .instances
        .iter()
        .map(|instance| digest_of(&instance.mono_key))
        .collect();
    debug_assert!(digests.windows(2).all(|pair| pair[0] < pair[1]));
    // DefId 稠密：先按 `instance.definition` O(1) 直查并校验稳定键，避免每轮排序 3,500+ owner 键。
    let mut owner_by_def = vec![None; module.definitions.len()];
    for (index, owner) in module.owners.iter().enumerate() {
        owner_by_def[owner.definition.index()] = Some(index);
    }
    let owners = mono
        .instances
        .iter()
        .map(|instance| {
            let key: [u8; 32] = instance
                .mono_key
                .get(..32)
                .and_then(|key| key.try_into().ok())
                .ok_or_else(|| invariant("实例键缺少定义身份".to_owned()))?;
            let def_hint = instance.definition as usize;
            if module
                .definitions
                .get(def_hint)
                .is_some_and(|definition| definition.key == key)
            {
                return Ok(owner_by_def[def_hint]);
            }
            Ok(module
                .owners
                .iter()
                .position(|owner| module.definitions[owner.definition.index()].key == key))
        })
        .collect::<Result<Vec<Option<usize>>, Diagnostic>>()?;
    let shared = shared_owners(&owners, module.owners.len());
    let mut entry: Vec<Option<T>> = owners
        .iter()
        .zip(&digests)
        .map(|(owner, digest)| match *owner {
            Some(owner) if !shared[owner] => accept(owner, digest),
            _ => None,
        })
        .collect();
    let bodyless: Vec<bool> = owners.iter().map(Option::is_none).collect();
    let callees: Vec<&[[u8; 32]]> = mono
        .instances
        .iter()
        .map(|instance| instance.callees.as_slice())
        .collect();
    close_over_callees(&digests, &bodyless, &callees, &mut entry);
    Ok(entry
        .into_iter()
        .enumerate()
        .filter_map(|(index, slot)| slot.map(|value| (index, digests[index], value)))
        .collect())
}

/// 在本 world 拥有多个实例的 owner：按 owner 下标的稠密位表。
fn shared_owners(owners: &[Option<usize>], count: usize) -> Vec<bool> {
    let mut seen = vec![false; count];
    let mut shared = vec![false; count];
    for &owner in owners.iter().flatten() {
        shared[owner] |= seen[owner];
        seen[owner] = true;
    }
    shared
}

/// 按 callee 闭合求最大不动点：不可安装的可执行 callee 逐层撤销其 caller。
///
/// `digests` 严格升序；`bodyless` 标记没有可执行 body 的实例，调用它们不影响安装。闭合实例图
/// 之外的 callee 无从核对，caller 直接撤销。
fn close_over_callees<T>(
    digests: &[[u8; 32]],
    bodyless: &[bool],
    callees: &[&[[u8; 32]]],
    entry: &mut [Option<T>],
) {
    let mut callers = vec![Vec::new(); digests.len()];
    for (index, edges) in callees.iter().enumerate() {
        for callee in *edges {
            match digests.binary_search(callee) {
                Ok(target) if bodyless[target] => {}
                Ok(target) => callers[target].push(index),
                Err(_) => entry[index] = None,
            }
        }
    }
    let mut work: Vec<usize> = (0..digests.len())
        .filter(|&index| entry[index].is_none() && !bodyless[index])
        .collect();
    while let Some(removed) = work.pop() {
        for &caller in &callers[removed] {
            if entry[caller].take().is_some() {
                work.push(caller);
            }
        }
    }
}

fn invariant(message: String) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::BackendInvariant, message, None)
}

#[cfg(test)]
mod tests;
