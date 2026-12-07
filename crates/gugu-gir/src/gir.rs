//! generic GIR：从冻结 HIR owner 构造显式 CFG，经 query 缓存后进入下游。
pub mod body;
mod build;
pub mod concrete;
mod dump;
mod liveness;
pub mod pass;
pub mod passing;
pub mod placement;
mod query;
#[cfg(all(test, feature = "slow-tests"))]
pub mod tests;
mod verify;

pub use body::{BodyKind, GirBody};
pub use dump::dump_world;
pub use passing::large_copy_lints;
pub use placement::run as place_world;
pub(crate) use placement::run_with_prefix as place_world_with_prefix;
pub use query::{BUILD_SCHEMA, attach_fragments, build_world};
pub use verify::verify;
pub(crate) use verify::verify_for_owner;

use crate::hir::{self, TypeId};
use crate::mono::MonoWorldV1;
use crate::{Diagnostic, DiagnosticCode};
use gugu_base::SharedTable;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const WORLD_SCHEMA: u32 = 5;

/// 缓存每个 `GirBody` 的规范指纹，避免在 `world_fingerprint` 与 `fragments_of` 中反复重编码内建前缀。
#[derive(Clone, Debug, Default)]
pub(crate) struct CachedBodyFingerprints {
    prefix: Arc<[[u8; 32]]>,
    suffix: Vec<[u8; 32]>,
}

impl PartialEq for CachedBodyFingerprints {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for CachedBodyFingerprints {}

impl CachedBodyFingerprints {
    pub(crate) fn from_parts(prefix: Arc<[[u8; 32]]>, suffix: Vec<[u8; 32]>) -> Self {
        Self { prefix, suffix }
    }

    pub(crate) fn get(&self, index: usize) -> Option<[u8; 32]> {
        if index < self.prefix.len() {
            Some(self.prefix[index])
        } else {
            self.suffix.get(index - self.prefix.len()).copied()
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GirFragment {
    pub digest: [u8; 32],
    pub body: u32,
    pub body_fingerprint: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GirWorldV1 {
    pub schema: u32,
    pub optimization_goal: gugu_base::OptimizationGoal,
    pub hir_fingerprint: [u8; 32],
    pub bodies: SharedTable<GirBody>,
    pub fragments: Vec<GirFragment>,
    pub placement: placement::PlacementWorldV1,
    pub concrete: Vec<concrete::ConcreteBody>,
    pub fingerprint: [u8; 32],
    #[serde(skip)]
    pub(crate) body_fingerprints: CachedBodyFingerprints,
}

impl GirWorldV1 {
    /// 与最终执行集合对齐，再生成函数专属 GC/source 元数据。
    pub fn retain_instances(&mut self, mut keep: impl FnMut(&[u8; 32]) -> bool) {
        self.concrete.retain(|body| keep(&body.instance));
        self.fingerprint = world_fingerprint_cached(
            &self.bodies,
            &self.body_fingerprints,
            &self.fragments,
            self.hir_fingerprint,
            &self.placement,
            &self.concrete,
            self.optimization_goal,
        );
    }
    /// 返回资源 lease 动作数量：acquire、release、transfer、finalize。
    pub fn resource_action_counts(&self) -> (u32, u32, u32, u32) {
        let mut counts = (0_u32, 0_u32, 0_u32, 0_u32);
        for body in &self.bodies {
            for statement in &body.statements {
                if let body::StatementKind::ResourceAction { action, .. } = &statement.kind {
                    match action {
                        body::ResourceActionKind::AcquireLease => counts.0 += 1,
                        body::ResourceActionKind::ReleaseLease => counts.1 += 1,
                        body::ResourceActionKind::Transfer => counts.2 += 1,
                        body::ResourceActionKind::Finalize => counts.3 += 1,
                    }
                }
            }
        }
        counts
    }
}

pub fn empty_world() -> GirWorldV1 {
    let placement = placement::PlacementWorldV1::empty();
    GirWorldV1 {
        schema: WORLD_SCHEMA,
        optimization_goal: gugu_base::OptimizationGoal::default(),
        hir_fingerprint: [0; 32],
        bodies: SharedTable::default(),
        fragments: Vec::new(),
        fingerprint: world_fingerprint(
            &SharedTable::default(),
            &[],
            [0; 32],
            &placement,
            &[],
            gugu_base::OptimizationGoal::default(),
        ),
        placement,
        concrete: Vec::new(),
        body_fingerprints: CachedBodyFingerprints::default(),
    }
}

pub fn world_fingerprint(
    bodies: &SharedTable<GirBody>,
    fragments: &[GirFragment],
    hir_fingerprint: [u8; 32],
    placement: &placement::PlacementWorldV1,
    concrete: &[concrete::ConcreteBody],
    goal: gugu_base::OptimizationGoal,
) -> [u8; 32] {
    world_fingerprint_cached(
        bodies,
        &CachedBodyFingerprints::default(),
        fragments,
        hir_fingerprint,
        placement,
        concrete,
        goal,
    )
}

pub(crate) fn world_fingerprint_cached(
    bodies: &SharedTable<GirBody>,
    cached: &CachedBodyFingerprints,
    fragments: &[GirFragment],
    hir_fingerprint: [u8; 32],
    placement: &placement::PlacementWorldV1,
    concrete: &[concrete::ConcreteBody],
    goal: gugu_base::OptimizationGoal,
) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_derive_key("gugu-gir-world-v3");
    hash.update(goal.name().as_bytes());
    hash.update(&hir_fingerprint);
    hash.update(&(bodies.len() as u64).to_le_bytes());
    for (index, body) in bodies.iter().enumerate() {
        let fp = cached.get(index).unwrap_or_else(|| body.fingerprint());
        hash.update(&fp);
    }
    let fragment_bytes = crate::canonical::to_vec(fragments).expect("GIR fragment 编码");
    hash.update(&fragment_bytes);
    hash.update(&placement.fingerprint);
    for body in concrete {
        hash.update(&body.fingerprint);
    }
    *hash.finalize().as_bytes()
}

pub fn gir_error(message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::GirInvariant, message, None)
}

pub fn primitive_types(module: &hir::Module) -> Result<Primitives, Diagnostic> {
    let unit = find_type(module, &hir::Type::Unit, "Unit")?;
    let never = find_type(module, &hir::Type::Never, "Never")?;
    let bool_ty = find_type(module, &hir::Type::Bool, "Bool")?;
    let string = find_type(module, &hir::Type::String, "String")?;
    let ptr_unit = find_type(module, &hir::Type::Ptr(unit), "Ptr(Unit)")?;
    Ok(Primitives {
        unit,
        never,
        bool_ty,
        string,
        ptr_unit,
    })
}

fn find_type(module: &hir::Module, expected: &hir::Type, name: &str) -> Result<TypeId, Diagnostic> {
    module
        .types
        .iter()
        .position(|ty| ty == expected)
        .map(|index| TypeId(index as u32))
        .ok_or_else(|| gir_error(&format!("HIR 类型表缺少 {name}")))
}

#[derive(Clone, Copy)]
pub struct Primitives {
    pub unit: TypeId,
    pub never: TypeId,
    pub bool_ty: TypeId,
    pub string: TypeId,
    pub ptr_unit: TypeId,
}

pub fn body_kind(kind: hir::DefinitionKind) -> BodyKind {
    match kind {
        hir::DefinitionKind::Closure => BodyKind::Closure,
        hir::DefinitionKind::Async => BodyKind::Async,
        hir::DefinitionKind::Constant
        | hir::DefinitionKind::Static
        | hir::DefinitionKind::LocalStatic => BodyKind::StaticInit,
        hir::DefinitionKind::GlobalAsm => BodyKind::GlobalAsm,
        _ => BodyKind::Function,
    }
}

pub fn fragments_of(mono: &MonoWorldV1, bodies: &SharedTable<GirBody>) -> Vec<GirFragment> {
    fragments_of_cached(mono, bodies, &CachedBodyFingerprints::default())
}

pub(crate) fn fragments_of_cached(
    mono: &MonoWorldV1,
    bodies: &SharedTable<GirBody>,
    cached: &CachedBodyFingerprints,
) -> Vec<GirFragment> {
    // DefId 是 HIR 稠密 arena 下标；这里只索引具有 body 的前缀范围。
    let extent = bodies
        .iter()
        .map(|body| body.owner.index() + 1)
        .max()
        .unwrap_or(0);
    let mut owners = vec![None; extent];
    let mut fingerprints = vec![None; bodies.len()];
    for (index, body) in bodies.iter().enumerate() {
        debug_assert!(body.owner.index() < owners.len());
        owners[body.owner.index()].get_or_insert(index);
    }
    let mut fragments = Vec::with_capacity(mono.instances.len());
    for instance in &mono.instances {
        let definition = hir::DefId(instance.definition);
        let Some(&Some(index)) = owners.get(definition.index()) else {
            continue;
        };
        fragments.push(GirFragment {
            digest: crate::mono::digest_of(&instance.mono_key),
            body: u32::try_from(index).expect("body arena 使用 u32 编号"),
            body_fingerprint: *fingerprints[index].get_or_insert_with(|| {
                cached
                    .get(index)
                    .unwrap_or_else(|| bodies[index].fingerprint())
            }),
        });
    }
    fragments
}
