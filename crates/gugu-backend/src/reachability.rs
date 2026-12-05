//! 优化后 LIR 与登记机器片段共同形成的执行闭包。
use std::collections::{BTreeMap, BTreeSet};

use crate::lir::body::{Body, Call, CallTarget, Op, Symbol, Terminator};
use crate::x64::{glue::RuntimeGlueBindings, mangle};
use crate::{Diagnostic, hir, lir, runtime::RuntimeResources, target::TargetName};
use gugu_gir::mono::{MonoWorldV1, roots::RootCategoryV1};

type Graph = BTreeMap<String, Vec<String>>;

/// 根只描述执行语义，早期候选 glue 不再永久保活整个依赖子图。
pub fn retain(
    resources: &RuntimeResources<'_>,
    hir: &hir::Validated,
    mono: &MonoWorldV1,
    mut lir: lir::Validated,
    target: TargetName,
) -> Result<lir::Validated, Diagnostic> {
    let glues = RuntimeGlueBindings::resolve(resources, hir, &lir)?;
    let mut protected: BTreeSet<_> = mono.roots.iter().copied().collect();
    protected.extend(lir.exports().iter().map(|export| export.adapter));
    protected.extend(
        lir.bodies()
            .iter()
            .filter(|body| glues.glue_of_instance(&body.instance).is_some())
            .map(|body| body.instance),
    );
    for vtable in &mono.universe.vtables {
        let concrete = mono.universe.records[vtable.concrete as usize].key;
        protected.extend(
            vtable.methods.iter().map(|method| {
                lir::vtable_shim::key(&vtable.interface, &concrete, &method.instance)
            }),
        );
    }
    lir.share_identical_functions(&protected);
    let mut graph = machine_graph(target);
    for body in lir.bodies() {
        let symbol = mangle::mangle_instance(&body.instance);
        graph.insert(symbol.clone(), body_edges(body));
        if let Some(glue) = glues.glue_of_instance(&body.instance) {
            graph.insert(mangle::mangle_runtime(glue), vec![symbol]);
        }
    }
    vtable_edges(&mut graph, mono);
    let roots = mono
        .roots
        .iter()
        .zip(&mono.root_categories)
        .filter(|(_, category)| **category != RootCategoryV1::RuntimeCandidate)
        .map(|(key, _)| mangle::mangle_instance(key))
        .chain(
            lir.exports()
                .iter()
                .map(|export| mangle::mangle_instance(&export.adapter)),
        );
    let mut pending: Vec<_> = roots.collect();
    if hir.module().entry.is_some() {
        // 启动片段把用户入口与返回哨兵写进新栈；这些边没有源级 Call。
        pending.extend(["rt0_start", "main_return", "coroutine_enter"].map(mangle::mangle_runtime));
    }
    let live = closure(&graph, pending);
    lir.retain_instances(mono, |key| live.contains(&mangle::mangle_instance(key)))
}

fn closure(graph: &Graph, mut pending: Vec<String>) -> BTreeSet<String> {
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

fn body_edges(body: &Body) -> Vec<String> {
    let mut edges = Vec::new();
    for instruction in &body.instructions {
        if let Some(glue) = crate::x64::glue::implied_glue(&instruction.op) {
            edges.push(mangle::mangle_runtime(glue));
        }
        match &instruction.op {
            Op::SymbolAddr(symbol) => edges.push(mangle::mangle_symbol(symbol)),
            Op::Call(call) | Op::ForeignCall(call) => call_edges(call, &mut edges),
            Op::StackCheck => edges.push(mangle::mangle_runtime("morestack_or_poll")),
            Op::SafepointPoll { .. } => edges.push(mangle::mangle_runtime("safepoint_slow")),
            Op::PlatformCall(op) => {
                edges.push(mangle::mangle_runtime(&format!("platform_{}", op.name())))
            }
            _ => {}
        }
    }
    for block in &body.blocks {
        match &block.terminator {
            Terminator::Invoke { call, .. } | Terminator::TailCall { call, .. } => {
                call_edges(call, &mut edges)
            }
            Terminator::ResumePanic { .. } => edges.push(mangle::mangle_runtime("panic_resume")),
            _ => {}
        }
    }
    edges.sort_unstable();
    edges.dedup();
    edges
}

fn call_edges(call: &Call, edges: &mut Vec<String>) {
    if let Some(dispatcher) = crate::x64::lower::foreign::dispatcher(call.kind) {
        edges.push(mangle::mangle_runtime(dispatcher));
    }
    match &call.target {
        CallTarget::Instance(key) => edges.push(mangle::mangle_instance(key)),
        CallTarget::Runtime(call) => {
            edges.push(mangle::mangle_runtime(mangle::runtime_call_name(*call)))
        }
        CallTarget::External { name, .. } => edges.push(name.clone()),
        // 间接调用的目标由可达的函数取址、closure/FFI adapter 和 vtable 建立边。
        CallTarget::Indirect | CallTarget::Vtable { .. } => {}
    }
}

fn vtable_edges(graph: &mut Graph, mono: &MonoWorldV1) {
    for vtable in &mono.universe.vtables {
        let concrete = mono.universe.records[vtable.concrete as usize].key;
        graph.insert(
            mangle::mangle_symbol(&Symbol::Vtable {
                interface: vtable.interface,
                concrete,
            }),
            vtable
                .methods
                .iter()
                .map(|method| {
                    mangle::mangle_instance(&lir::vtable_shim::key(
                        &vtable.interface,
                        &concrete,
                        &method.instance,
                    ))
                })
                .collect(),
        );
    }
}

/// 从 writer 实际放置的机器片段重定位取边，避免维护第二份手写依赖表。
fn machine_graph(target: TargetName) -> Graph {
    use crate::target::Architecture;
    match target.descriptor().arch {
        Architecture::X86_64 => {
            let mut graph = Graph::new();
            for fragment in crate::x64::fragments::registered_fragments(target) {
                let edges: Vec<_> = fragment
                    .relocations
                    .iter()
                    .filter_map(|rel| match &rel.target {
                        crate::x64::inst::RelocTarget::Lir(symbol) => {
                            Some(mangle::mangle_symbol(symbol))
                        }
                        _ => None,
                    })
                    .collect();
                for entry in fragment.entries {
                    graph.insert(fragment.domain.mangle(entry.glue), edges.clone());
                }
            }
            graph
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
            definitions::runtime_definitions(platform, features)
                .into_iter()
                .map(|definition| {
                    let edges = definition
                        .relocations
                        .into_iter()
                        .map(|rel| rel.relocation.target)
                        .chain(
                            definition
                                .pointers
                                .into_iter()
                                .map(|pointer| pointer.target),
                        )
                        .collect();
                    (definition.symbol, edges)
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closure_keeps_recursive_and_address_edges_without_dead_candidates() {
        let graph = Graph::from([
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
