use super::*;
use crate::{
    gir::body::{CallKind, ScopeId, SourceInfo},
    lir::{
        body::{
            Block, BlockId, Call, CallTarget, Data, Definition, InstId, Instruction, Memory,
            Origin, Parameter, PollInterface, PollSummary, Provenance, REVISION, Safepoint,
            SafepointId, SafepointKind, Signature, Terminator, Type, Value, ValueId, ValueType,
        },
        foreign::{Kind as ForeignKind, Signature as ForeignSignature, Type as ForeignType},
    },
};

fn source() -> SourceInfo {
    SourceInfo {
        location: crate::hir::Location {
            source: 0,
            start: 0,
            end: 0,
            expansion: u32::MAX,
        },
        scope: ScopeId(0),
    }
}

fn body(target: &str) -> Body {
    Body {
        revision: REVISION,
        instance: [9; 32],
        owner: [0; 32],
        name: "a64_installed_fixture".into(),
        target: target.into(),
        signature: Signature {
            parameters: vec![],
            results: vec![],
            sret: None,
            by_value: vec![],
        },
        values: vec![Value {
            kind: ValueType::scalar(Type::Mem),
            definition: Definition::Parameter {
                block: BlockId(0),
                index: 0,
            },
            origin: Origin::None,
            uses: 0..0,
        }],
        blocks: vec![Block {
            parameters: 0..1,
            instructions: 0..0,
            predecessors: 0..0,
            terminator: Terminator::Return {
                values: 0..0,
                memory: ValueId(0),
            },
            source: source(),
            cleanup: false,
        }],
        instructions: vec![],
        operands: vec![],
        parameters: vec![Parameter {
            value: ValueId(0),
            source: None,
        }],
        edges: vec![],
        predecessors: vec![],
        switch_cases: vec![],
        stack_slots: vec![],
        lifetimes: vec![],
        root_inits: vec![],
        safepoints: vec![],
        barrier_permits: vec![],
        no_safepoint_regions: vec![],
        source_scopes: vec![],
        uses: vec![],
        data: vec![Data {
            bytes: b"shared constant".to_vec(),
            align: 1,
        }],
        assembly: vec![],
        environments: vec![],
        entry: BlockId(0),
        poll_summary: PollSummary {
            entry_stack_check: true,
            ..Default::default()
        },
        poll_interface: PollInterface::default(),
    }
}

fn operation(body: &mut Body, op: Op, safepoint: Option<SafepointKind>) {
    let instruction = InstId(body.instructions.len() as u32);
    let start = body.values.len() as u32;
    let result = matches!(op, Op::SymbolAddr(_));
    if result {
        body.values.push(Value {
            kind: ValueType::pointer(Provenance::Raw),
            definition: Definition::Instruction {
                instruction,
                result: 0,
            },
            origin: Origin::Symbol,
            uses: 0..0,
        });
    }
    let memory = if op.has_memory() {
        let Terminator::Return { memory, .. } = &mut body.blocks[0].terminator else {
            unreachable!()
        };
        let next = ValueId(body.values.len() as u32);
        body.values.push(Value {
            kind: ValueType::scalar(Type::Mem),
            definition: Definition::Instruction {
                instruction,
                result: u32::from(result),
            },
            origin: Origin::None,
            uses: 0..0,
        });
        Some(Memory {
            input: std::mem::replace(memory, next),
            output: next,
        })
    } else {
        None
    };
    let safepoint = safepoint.map(|kind| {
        let id = SafepointId(body.safepoints.len() as u32);
        body.safepoints.push(Safepoint {
            kind,
            block: BlockId(0),
            instruction: Some(instruction),
        });
        id
    });
    body.instructions.push(Instruction {
        op,
        arguments: 0..0,
        results: start..start + u32::from(result),
        memory,
        safepoint,
        source: source(),
    });
    body.blocks[0].instructions.end = instruction.0 + 1;
}

fn foreign_call(kind: CallKind) -> Op {
    Op::ForeignCall(Call {
        target: CallTarget::External {
            key: [7; 32],
            name: "native".into(),
        },
        kind,
        parameters: vec![],
        results: vec![],
        may_unwind: false,
        may_suspend: false,
        may_allocate: false,
        captures_arguments: false,
        scoped_arguments: vec![],
        by_value: vec![],
        foreign_arguments: vec![],
        foreign_signature: Some(ForeignSignature {
            arguments: vec![],
            result: ForeignType {
                bytes: 0,
                align: 1,
                kind: ForeignKind::Unit,
            },
            variadic: None,
        }),
        sret: None,
        poll_free_leaf: false,
    })
}

fn fixture(target: &str) -> Body {
    let mut body = body(target);
    operation(&mut body, Op::StackCheck, None);
    operation(
        &mut body,
        Op::SafepointPoll {
            interval: std::num::NonZeroU32::new(1).unwrap(),
        },
        Some(SafepointKind::Poll),
    );
    operation(
        &mut body,
        foreign_call(CallKind::ForeignBridge),
        Some(SafepointKind::ForeignBridge),
    );
    operation(
        &mut body,
        foreign_call(CallKind::ForeignBridgeDirtyCpu),
        Some(SafepointKind::DirtyCpuBridge),
    );
    operation(&mut body, Op::SymbolAddr(Symbol::Data(0)), None);
    let result = ValueId(body.instructions.last().unwrap().results.start);
    body.signature
        .results
        .push(body.values[result.index()].kind);
    body.operands.push(result);
    let Terminator::Return { values, .. } = &mut body.blocks[0].terminator else {
        unreachable!()
    };
    *values = 0..1;
    body
}

fn bindings() -> RuntimeBindings {
    RuntimeBindings {
        morestack_or_poll: "world_morestack".into(),
        safepoint_slow: "world_safepoint".into(),
        foreign: Some(ForeignBindings {
            ordinary_dispatch: "world_foreign".into(),
            dirty_dispatch: "world_dirty".into(),
        }),
    }
}

#[test]
fn installed_fragment_rebinds_constants_and_runtime_entries_like_fresh_codegen() {
    for target in ["aarch64-linux", "aarch64-macos"] {
        let body = fixture(target);
        let catalog = Catalog::model(&[], &[]);
        let universe = TypeUniverse::default();
        let bytes = record(&body, &catalog, &universe).unwrap();
        let bindings = bindings();
        // 用户 world 的常量排序已变化，body 局部 Data(0) 必须采用新的全局名字。
        let symbols = [(Symbol::Data(0), "__gugu_const_37".into())];
        let installed = decode_recorded(&bytes, &body, &bindings, &symbols).unwrap();
        installed.verify(&body).unwrap();
        let fresh = ImageFragment::from_leaf(
            codegen::compile_image(&body, &bindings, &symbols, Some(&catalog), Some(&universe))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(installed, fresh, "{target}");
        for target in [
            "__gugu_const_37",
            "world_morestack",
            "world_safepoint",
            "world_foreign",
            "world_dirty",
        ] {
            assert!(
                installed
                    .relocations
                    .iter()
                    .any(|site| site.relocation.target == target),
                "缺少重绑目标 {target}",
            );
        }
    }
}

#[test]
fn installed_fragment_rejects_wrong_target_and_missing_world_bindings() {
    let mut body = fixture("aarch64-linux");
    let bytes = record(&body, &Catalog::model(&[], &[]), &TypeUniverse::default()).unwrap();
    let symbols = [(Symbol::Data(0), "__gugu_const_37".into())];
    assert!(decode_recorded(&bytes, &body, &bindings(), &[]).is_err());
    let mut missing_foreign = bindings();
    missing_foreign.foreign = None;
    assert!(decode_recorded(&bytes, &body, &missing_foreign, &symbols).is_err());
    assert!(decode_recorded(b"broken", &body, &bindings(), &symbols).is_err());
    body.target = "aarch64-macos".into();
    assert!(decode_recorded(&bytes, &body, &bindings(), &symbols).is_err());
}

#[test]
fn installed_fragment_verifier_rejects_corrupted_identity_code_and_metadata() {
    let body = fixture("aarch64-linux");
    let bytes = record(&body, &Catalog::model(&[], &[]), &TypeUniverse::default()).unwrap();
    let symbols = [(Symbol::Data(0), "__gugu_const_37".into())];
    let fragment = decode_recorded(&bytes, &body, &bindings(), &symbols).unwrap();
    fragment.verify(&body).unwrap();
    for corrupt in [
        (|fragment: &mut ImageFragment| fragment.symbol.push_str("_wrong"))
            as fn(&mut ImageFragment),
        |fragment| fragment.bytes.push(0),
        |fragment| fragment.bytes.extend_from_slice(&[0; 4]),
        |fragment| fragment.metadata.stackmaps.clear(),
        |fragment| fragment.metadata.unwind.clear(),
        |fragment| fragment.relocations[0].offset = 1,
        |fragment| fragment.relocations[0].offset = fragment.bytes.len() as u64,
    ] {
        let mut corrupted = fragment.clone();
        corrupt(&mut corrupted);
        assert!(corrupted.verify(&body).is_err());
    }
}
