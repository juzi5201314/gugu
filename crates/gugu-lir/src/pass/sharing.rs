//! size 档的无身份合并：共享纯计算返回块与未取址的纯叶函数。
use super::rewrite::{Editor, Term};
use crate::{
    Diagnostic,
    body::{BlockId, Body, Call, CallTarget, Op, Symbol, Terminator, ValueId},
};
use std::collections::{BTreeMap, BTreeSet};

fn pure(op: &Op) -> bool {
    matches!(
        op,
        Op::IConst(_)
            | Op::FConst(_)
            | Op::Integer(_)
            | Op::Float(_)
            | Op::Compare { .. }
            | Op::Convert(_)
            | Op::Vector(_)
            | Op::Select
    )
}

pub fn tails(editor: &mut Editor) -> Result<bool, Diagnostic> {
    let mut groups = BTreeMap::<Vec<u8>, BlockId>::new();
    let mut changed = false;
    for id in editor.live_blocks() {
        if id == editor.entry()
            || editor.lifetimes.iter().any(|event| event.block == id)
            || editor.root_inits.iter().any(|event| event.block == id)
        {
            continue;
        }
        let block = editor.block(id).expect("活跃块");
        let Term::Return { values, memory } = &block.term else {
            continue;
        };
        if block.cleanup
            || block
                .insts
                .iter()
                .any(|inst| !inst.removed && (!pure(&inst.op) || inst.safepoint.is_some()))
        {
            continue;
        }
        // ValueId 稠密；局部定义重编号，外部值保留原 ID，避免合并不同支配输入。
        let mut local = vec![None; editor.values.len()];
        let definitions: Vec<_> = block
            .params
            .iter()
            .map(|param| param.value)
            .chain(
                block
                    .insts
                    .iter()
                    .filter(|inst| !inst.removed)
                    .flat_map(|inst| inst.results.iter().copied()),
            )
            .collect();
        for (index, value) in definitions.iter().enumerate() {
            local[value.index()] = Some(index as u64);
        }
        let normalize =
            |value: ValueId| local[value.index()].unwrap_or((1_u64 << 32) | u64::from(value.0));
        let instructions: Vec<_> = block
            .insts
            .iter()
            .filter(|inst| !inst.removed)
            .map(|inst| {
                (
                    &inst.op,
                    inst.arguments
                        .iter()
                        .copied()
                        .map(normalize)
                        .collect::<Vec<_>>(),
                    inst.results
                        .iter()
                        .map(|value| editor.kind(*value))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let key = serde_json::to_vec(&(
            block
                .params
                .iter()
                .map(|param| editor.kind(param.value))
                .collect::<Vec<_>>(),
            instructions,
            values.iter().copied().map(normalize).collect::<Vec<_>>(),
            normalize(*memory),
        ))
        .expect("纯返回块可编码");
        if let Some(&canonical) = groups.get(&key) {
            let incoming: Vec<_> = editor
                .edges()
                .filter(|(_, edge)| edge.to == id)
                .map(|(edge, data)| (edge, data.arguments.clone()))
                .collect();
            for (edge, arguments) in incoming {
                editor.redirect_edge(edge, canonical, arguments);
            }
            editor.remove_block(id)?;
            changed = true;
        } else {
            groups.insert(key, id);
        }
    }
    Ok(changed)
}

/// 保护 roots、runtime glue、export、vtable 与所有函数取址，保留可观察的函数身份。
pub fn functions(bodies: &mut [Body], protected: &BTreeSet<[u8; 32]>) -> Vec<bool> {
    let mut protected = protected.clone();
    for body in bodies.iter() {
        for instruction in &body.instructions {
            if let Op::SymbolAddr(
                Symbol::Instance(key) | Symbol::FunctionAdapter { target: key, .. },
            ) = &instruction.op
            {
                protected.insert(*key);
            }
        }
    }
    let mut groups = BTreeMap::<Vec<u8>, [u8; 32]>::new();
    let mut replacements = BTreeMap::new();
    for body in bodies.iter() {
        if protected.contains(&body.instance)
            || !body.safepoints.is_empty()
            || !body.stack_slots.is_empty()
            || !body.instructions.iter().all(|inst| pure(&inst.op))
            || !body.blocks.iter().all(|block| {
                matches!(
                    block.terminator,
                    Terminator::Jump(_)
                        | Terminator::Branch { .. }
                        | Terminator::Switch { .. }
                        | Terminator::Return { .. }
                )
            })
        {
            continue;
        }
        let key = serde_json::to_vec(&(
            &body.signature,
            body.entry,
            body.values
                .iter()
                .map(|value| (value.kind, value.definition))
                .collect::<Vec<_>>(),
            body.blocks
                .iter()
                .map(|block| (&block.parameters, &block.instructions, &block.terminator))
                .collect::<Vec<_>>(),
            body.instructions
                .iter()
                .map(|inst| (&inst.op, &inst.arguments, &inst.results))
                .collect::<Vec<_>>(),
            &body.operands,
            body.parameters
                .iter()
                .map(|parameter| parameter.value)
                .collect::<Vec<_>>(),
            &body.edges,
            &body.switch_cases,
            body.poll_interface,
        ))
        .expect("纯叶函数可编码");
        if let Some(canonical) = groups.get(&key) {
            replacements.insert(body.instance, *canonical);
        } else {
            groups.insert(key, body.instance);
        }
    }
    bodies
        .iter_mut()
        .map(|body| {
            let mut changed = false;
            let mut replace = |call: &mut Call| {
                if let CallTarget::Instance(key) = &mut call.target
                    && let Some(canonical) = replacements.get(key)
                {
                    *key = *canonical;
                    changed = true;
                }
            };
            for instruction in &mut body.instructions {
                if let Op::Call(call) | Op::ForeignCall(call) = &mut instruction.op {
                    replace(call);
                }
            }
            for block in &mut body.blocks {
                if let Terminator::Invoke { call, .. } | Terminator::TailCall { call, .. } =
                    &mut block.terminator
                {
                    replace(call);
                }
            }
            changed
        })
        .collect()
}
