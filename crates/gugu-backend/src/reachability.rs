//! 优化后 LIR 与登记机器片段共同形成的执行闭包。
use std::collections::BTreeSet;
use std::sync::OnceLock;

use foldhash::HashMap;

use crate::lir::body::{Body, Call, CallTarget, Op, Symbol, Terminator};
use crate::runtime::PlatformOp;
use crate::x64::fast_key::HashMap32;
use crate::x64::{glue::RuntimeGlueBindings, mangle};
use crate::{Diagnostic, hir, lir, runtime::RuntimeResources, target::TargetName};
use gugu_gir::mono::{MonoWorldV1, roots::RootCategoryV1};

enum MachineEdge {
    Symbol(String),
    Instance([u8; 32]),
    Vtable([u8; 32], [u8; 32]),
}

struct CachedMachineGraph {
    /// 每个机器片段入口的出边集合。
    edges: Vec<Vec<MachineEdge>>,
    /// mangled 符号名 → `edges` 下标。
    by_symbol: HashMap<String, usize>,
    /// runtime 域的裸 glue 名 → `edges` 下标（避免遍历中按名重复 mangling）。
    by_runtime_name: HashMap<&'static str, usize>,
    /// 是否存在未收入 `by_runtime_name` 的 runtime 符号（x86_64 恒为 false，AArch64 为 true）。
    has_unindexed_runtime: bool,
}

/// 根只描述执行语义，早期候选 glue 不再永久保活整个依赖子图。
pub fn retain(
    resources: &RuntimeResources<'_>,
    hir: &hir::Validated,
    mono: &MonoWorldV1,
    mut lir: lir::Validated,
    target: TargetName,
) -> Result<lir::Validated, Diagnostic> {
    let glues = RuntimeGlueBindings::resolve_for_reachability(resources, hir, &lir)?;
    let mut protected: BTreeSet<_> = mono.roots.iter().copied().collect();
    protected.extend(lir.exports().iter().map(|export| export.adapter));
    protected.extend(glues.bound_instances().map(|(instance, _)| instance));
    for vtable in &mono.universe.vtables {
        let concrete = mono.universe.records[vtable.concrete as usize].key;
        protected.extend(
            vtable.methods.iter().map(|method| {
                lir::vtable_shim::key(&vtable.interface, &concrete, &method.instance)
            }),
        );
    }
    lir.share_identical_functions(&protected);

    let bodies = lir.bodies();
    let mut body_index: HashMap32<usize> =
        HashMap32::with_capacity_and_hasher(bodies.len(), Default::default());
    for (idx, body) in bodies.iter().enumerate() {
        body_index.insert(body.instance, idx);
    }

    let mut glue_to_body: HashMap<&'static str, usize> = HashMap::default();
    let mut mangled_glue_to_body: HashMap<&'static str, usize> = HashMap::default();
    for (instance, glue) in glues.bound_instances() {
        if let Some(&idx) = body_index.get(&instance) {
            glue_to_body.insert(glue, idx);
            mangled_glue_to_body.insert(mangle::runtime_cached(glue), idx);
        }
    }

    let mut vtable_index: HashMap<([u8; 32], [u8; 32]), usize> =
        HashMap::with_capacity_and_hasher(mono.universe.vtables.len(), Default::default());
    for (idx, vtable) in mono.universe.vtables.iter().enumerate() {
        let concrete = mono.universe.records[vtable.concrete as usize].key;
        vtable_index.insert((vtable.interface, concrete), idx);
    }

    let machine = machine_graph(target);
    let mut state = Traversal {
        body_index: &body_index,
        glue_to_body: &glue_to_body,
        mangled_glue_to_body: &mangled_glue_to_body,
        vtable_index: &vtable_index,
        machine,
        visited_body: vec![false; bodies.len()],
        visited_vtable: vec![false; mono.universe.vtables.len()],
        visited_machine: vec![false; machine.edges.len()],
        seen_runtime: [(0, 0); 128],
        pending: Vec::with_capacity(mono.roots.len() + lir.exports().len() + 8),
    };

    for (key, category) in mono.roots.iter().zip(&mono.root_categories) {
        if *category != RootCategoryV1::RuntimeCandidate {
            state.push_instance(key);
        }
    }
    for export in lir.exports() {
        state.push_instance(&export.adapter);
    }
    if hir.module().entry.is_some() {
        // 启动片段把用户入口与返回哨兵写进新栈；这些边没有源级 Call。
        for glue in ["rt0_start", "main_return", "coroutine_enter"] {
            state.push_runtime(glue);
        }
    }

    while let Some(item) = state.pending.pop() {
        match item {
            Work::Body(idx) => {
                visit_body_edges(&bodies[idx], &mut state);
            }
            Work::Vtable(idx) => {
                let vtable = &mono.universe.vtables[idx];
                let concrete = mono.universe.records[vtable.concrete as usize].key;
                for method in &vtable.methods {
                    let shim =
                        lir::vtable_shim::key(&vtable.interface, &concrete, &method.instance);
                    state.push_instance(&shim);
                }
            }
            Work::Machine(idx) => {
                for edge in &machine.edges[idx] {
                    match edge {
                        MachineEdge::Symbol(sym) => state.push_symbol_name(sym.as_str()),
                        MachineEdge::Instance(key) => state.push_instance(key),
                        MachineEdge::Vtable(interface, concrete) => {
                            state.push_vtable((*interface, *concrete))
                        }
                    }
                }
            }
        }
    }

    let visited_body = state.visited_body;
    lir.retain_instances(mono, |key| {
        body_index.get(key).is_some_and(|&idx| visited_body[idx])
    })
}

enum Work {
    Body(usize),
    Vtable(usize),
    Machine(usize),
}

struct Traversal<'a> {
    body_index: &'a HashMap32<usize>,
    glue_to_body: &'a HashMap<&'static str, usize>,
    mangled_glue_to_body: &'a HashMap<&'static str, usize>,
    vtable_index: &'a HashMap<([u8; 32], [u8; 32]), usize>,
    machine: &'static CachedMachineGraph,
    visited_body: Vec<bool>,
    visited_vtable: Vec<bool>,
    visited_machine: Vec<bool>,
    /// 栈上直映缓存：`(ptr, len)` 精确标识已处理过的 `&'static str` glue 名，跳过 98% 重复哈希查询。
    seen_runtime: [(usize, usize); 128],
    pending: Vec<Work>,
}

impl Traversal<'_> {
    #[inline]
    fn push_instance(&mut self, key: &[u8; 32]) {
        if let Some(&idx) = self.body_index.get(key)
            && !self.visited_body[idx]
        {
            self.visited_body[idx] = true;
            self.pending.push(Work::Body(idx));
        }
    }

    #[inline]
    fn push_vtable(&mut self, key: ([u8; 32], [u8; 32])) {
        if let Some(&idx) = self.vtable_index.get(&key)
            && !self.visited_vtable[idx]
        {
            self.visited_vtable[idx] = true;
            self.pending.push(Work::Vtable(idx));
        }
    }

    #[inline]
    fn push_runtime(&mut self, glue: &'static str) {
        let key = (glue.as_ptr() as usize, glue.len());
        let slot = ((key.0 >> 3) ^ key.1) & 127;
        if self.seen_runtime[slot] == key {
            return;
        }
        self.seen_runtime[slot] = key;
        if let Some(&idx) = self.glue_to_body.get(glue) {
            if !self.visited_body[idx] {
                self.visited_body[idx] = true;
                self.pending.push(Work::Body(idx));
            }
            return;
        }
        if let Some(&idx) = self.machine.by_runtime_name.get(glue) {
            if !self.visited_machine[idx] {
                self.visited_machine[idx] = true;
                self.pending.push(Work::Machine(idx));
            }
            return;
        }
        if self.machine.has_unindexed_runtime {
            let mangled = mangle::runtime_cached(glue);
            if let Some(&idx) = self.machine.by_symbol.get(mangled)
                && !self.visited_machine[idx]
            {
                self.visited_machine[idx] = true;
                self.pending.push(Work::Machine(idx));
            }
        }
    }

    #[inline]
    fn push_symbol_name(&mut self, sym: &str) {
        if let Some(&idx) = self.mangled_glue_to_body.get(sym) {
            if !self.visited_body[idx] {
                self.visited_body[idx] = true;
                self.pending.push(Work::Body(idx));
            }
            return;
        }
        if let Some(&idx) = self.machine.by_symbol.get(sym)
            && !self.visited_machine[idx]
        {
            self.visited_machine[idx] = true;
            self.pending.push(Work::Machine(idx));
        }
    }
}

fn visit_body_edges(body: &Body, state: &mut Traversal<'_>) {
    for instruction in &body.instructions {
        if let Some(glue) = crate::x64::glue::implied_glue(&instruction.op) {
            state.push_runtime(glue);
        }
        match &instruction.op {
            Op::SymbolAddr(symbol) => match symbol {
                Symbol::Instance(key) => state.push_instance(key),
                Symbol::FunctionAdapter {
                    target,
                    has_environment,
                } => {
                    let key = crate::lir::function_adapter::key(target, *has_environment);
                    state.push_instance(&key);
                }
                Symbol::Vtable {
                    interface,
                    concrete,
                } => state.push_vtable((*interface, *concrete)),
                Symbol::External { name, .. } => state.push_symbol_name(name.as_str()),
                Symbol::Global { .. }
                | Symbol::TypeDescriptor(_)
                | Symbol::TypeRecords
                | Symbol::TypeNames
                | Symbol::Data(_) => {}
            },
            Op::Call(call) | Op::ForeignCall(call) => visit_call_edges(call, state),
            Op::StackCheck => state.push_runtime("morestack_or_poll"),
            Op::SafepointPoll { .. } => state.push_runtime("safepoint_slow"),
            Op::PlatformCall(op) => state.push_runtime(platform_glue_name(*op)),
            _ => {}
        }
    }
    for block in &body.blocks {
        match &block.terminator {
            Terminator::Invoke { call, .. } | Terminator::TailCall { call, .. } => {
                visit_call_edges(call, state);
            }
            Terminator::ResumePanic { .. } => state.push_runtime("panic_resume"),
            _ => {}
        }
    }
}

fn visit_call_edges(call: &Call, state: &mut Traversal<'_>) {
    if let Some(dispatcher) = crate::x64::lower::foreign::dispatcher(call.kind) {
        state.push_runtime(dispatcher);
    }
    match &call.target {
        CallTarget::Instance(key) => state.push_instance(key),
        CallTarget::Runtime(call) => state.push_runtime(mangle::runtime_call_name(*call)),
        CallTarget::External { name, .. } => state.push_symbol_name(name.as_str()),
        // 间接调用的目标由可达的函数取址、closure/FFI adapter 和 vtable 建立边。
        CallTarget::Indirect | CallTarget::Vtable { .. } => {}
    }
}

const fn platform_glue_name(op: PlatformOp) -> &'static str {
    match op {
        PlatformOp::ReserveAligned => "platform_reserve_aligned",
        PlatformOp::Commit => "platform_commit",
        PlatformOp::Decommit => "platform_decommit",
        PlatformOp::Release => "platform_release",
        PlatformOp::ProtectGuard => "platform_protect_guard",
        PlatformOp::Unprotect => "platform_unprotect",
        PlatformOp::Wait => "platform_wait",
        PlatformOp::Wake => "platform_wake",
        PlatformOp::Entropy => "platform_entropy",
        PlatformOp::Zero => "platform_zero",
        PlatformOp::SetDumpPolicy => "platform_set_dump_policy",
        PlatformOp::LowMemoryHint => "platform_low_memory_hint",
        PlatformOp::HugePageHint => "platform_huge_page_hint",
    }
}

/// 从 writer 实际放置的机器片段重定位取边并按目标进程级缓存，避免每次编译重装与建图。
fn machine_graph(target: TargetName) -> &'static CachedMachineGraph {
    static X86_LINUX: OnceLock<CachedMachineGraph> = OnceLock::new();
    static X86_WINDOWS: OnceLock<CachedMachineGraph> = OnceLock::new();
    static X86_MACOS: OnceLock<CachedMachineGraph> = OnceLock::new();
    static A64_LINUX: OnceLock<CachedMachineGraph> = OnceLock::new();
    static A64_MACOS: OnceLock<CachedMachineGraph> = OnceLock::new();
    let cell = match target {
        TargetName::X86_64Linux => &X86_LINUX,
        TargetName::X86_64Windows => &X86_WINDOWS,
        TargetName::X86_64Macos => &X86_MACOS,
        TargetName::Aarch64Linux => &A64_LINUX,
        TargetName::Aarch64Macos => &A64_MACOS,
    };
    cell.get_or_init(|| build_machine_graph(target))
}

fn build_machine_graph(target: TargetName) -> CachedMachineGraph {
    use crate::target::Architecture;
    let mut edges: Vec<Vec<MachineEdge>> = Vec::new();
    let mut by_symbol: HashMap<String, usize> = HashMap::default();
    let mut by_runtime_name: HashMap<&'static str, usize> = HashMap::default();
    match target.descriptor().arch {
        Architecture::X86_64 => {
            for fragment in crate::x64::fragments::registered_fragments_ref(target) {
                let fragment_edges: Vec<MachineEdge> = fragment
                    .relocations
                    .iter()
                    .filter_map(|rel| match &rel.target {
                        crate::x64::inst::RelocTarget::Lir(symbol) => match symbol {
                            Symbol::Instance(key) => Some(MachineEdge::Instance(*key)),
                            Symbol::FunctionAdapter {
                                target,
                                has_environment,
                            } => Some(MachineEdge::Instance(crate::lir::function_adapter::key(
                                target,
                                *has_environment,
                            ))),
                            Symbol::Vtable {
                                interface,
                                concrete,
                            } => Some(MachineEdge::Vtable(*interface, *concrete)),
                            Symbol::External { name, .. } => {
                                Some(MachineEdge::Symbol(name.clone()))
                            }
                            _ => Some(MachineEdge::Symbol(mangle::mangle_symbol(symbol))),
                        },
                        _ => None,
                    })
                    .collect();
                let idx = edges.len();
                edges.push(fragment_edges);
                for entry in &fragment.entries {
                    let mangled = fragment.domain.mangle(entry.glue);
                    by_symbol.insert(mangled, idx);
                    if fragment.domain == crate::x64::fragments::FragmentDomain::Runtime {
                        by_runtime_name.insert(entry.glue, idx);
                    }
                }
            }
        }
        Architecture::Aarch64 => {
            use crate::a64::{definitions, foreign::Platform};
            let platform = if target == TargetName::Aarch64Linux {
                Platform::Linux
            } else {
                Platform::Darwin
            };
            let features = definitions::LinuxFeatures {
                foreign: true,
                resolver: true,
                environment: true,
            };
            for definition in definitions::runtime_definitions(platform, features) {
                let def_edges: Vec<MachineEdge> = definition
                    .relocations
                    .into_iter()
                    .map(|rel| parse_a64_edge(rel.relocation.target))
                    .chain(
                        definition
                            .pointers
                            .into_iter()
                            .map(|pointer| parse_a64_edge(pointer.target)),
                    )
                    .collect();
                let idx = edges.len();
                edges.push(def_edges);
                by_symbol.insert(definition.symbol, idx);
            }
        }
    }
    let has_unindexed_runtime = matches!(target.descriptor().arch, Architecture::Aarch64);
    CachedMachineGraph {
        edges,
        by_symbol,
        by_runtime_name,
        has_unindexed_runtime,
    }
}

fn parse_a64_edge(target: String) -> MachineEdge {
    if let Some(hex) = target.strip_prefix("__gugu_fn_")
        && hex.len() == 64
        && let Some(key) = decode_hex_32(hex.as_bytes())
    {
        return MachineEdge::Instance(key);
    }
    MachineEdge::Symbol(target)
}

fn decode_hex_32(bytes: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0_u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    fn closure(
        graph: &BTreeMap<String, Vec<String>>,
        mut pending: Vec<String>,
    ) -> BTreeSet<String> {
        let mut live = BTreeSet::new();
        while let Some(symbol) = pending.pop() {
            if live.insert(symbol.clone())
                && let Some(edges) = graph.get(&symbol)
            {
                pending.extend(edges.iter().cloned());
            }
        }
        live
    }

    #[test]
    fn closure_keeps_recursive_and_address_edges_without_dead_candidates() {
        let graph = BTreeMap::from([
            ("entry".into(), vec!["adapter".into(), "table".into()]),
            ("adapter".into(), vec!["callback".into()]),
            ("callback".into(), vec!["adapter".into()]),
            ("table".into(), vec!["method".into()]),
            ("dead".into(), vec!["unused-runtime".into()]),
        ]);
        assert_eq!(
            closure(&graph, vec!["entry".into()]),
            ["entry", "adapter", "callback", "table", "method"]
                .map(str::to_owned)
                .into()
        );
    }
}
