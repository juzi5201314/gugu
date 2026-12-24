//! 循环复制必须维护跨块 SSA 与指针来源；从真实编译的函数构造精确 CFG。
use crate::lir::body::{
    Access, AliasClass, BlockId, Body, Condition, Conversion, IntOp, Lifetime, Op, Origin,
    Provenance, RootInit, SlotId, StackSlot, Type, ValueId, ValueType,
};
use crate::lir::pass::{
    loops,
    policy::POLL_BUDGET,
    poll,
    rewrite::{Editor, Term},
    versioning,
};
use crate::lir::verify;
use crate::testing::interpret;
use crate::{Compilation, CompileRequest, Compiler, TargetName};
use std::collections::BTreeMap;

fn seed() -> Compilation {
    let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        "#[used] fn identity(n: int) int { n }\nfn main() {}",
        TargetName::X86_64Linux,
    ));
    assert!(
        compilation.is_success(),
        "{:?}",
        compilation.diagnostics().items()
    );
    compilation
}

fn identity(compilation: &Compilation) -> &Body {
    let module = compilation.hir.as_ref().unwrap().module();
    let bodies = compilation.lir.as_ref().unwrap().bodies();
    module
        .definitions
        .iter()
        .filter(|definition| definition.name == "identity")
        .find_map(|definition| bodies.iter().find(|body| body.owner == definition.key))
        .expect("真实编译的 identity 必须保留")
}

fn params(editor: &Editor, block: BlockId) -> Vec<ValueId> {
    editor
        .block(block)
        .unwrap()
        .params
        .iter()
        .map(|param| param.value)
        .collect()
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Closed,
    DirectEscape,
    ConditionalEntry,
    LifetimeEvent,
}

/// 两条迭代路径都直接使用外层 header 的 SSA 值，而不是经各块参数转发。
fn versioned_fixture(body: &Body, shape: Shape) -> Body {
    let mut editor = Editor::new(body.clone());
    let entry = editor.entry();
    let input = params(&editor, entry);
    let source = editor.block(entry).unwrap().source.clone();
    let mem = (ValueType::scalar(Type::Mem), None);
    let int = ValueType::scalar(Type::I64);
    let local = (int, Some((1, 0)));
    let result = (int, Origin::None);
    let header = editor.add_block(vec![mem, local, (int, Some((2, 0)))], source.clone(), false);
    let split = editor.add_block(vec![mem], source.clone(), false);
    let plus = editor.add_block(vec![mem], source.clone(), false);
    let minus = editor.add_block(vec![mem], source.clone(), false);
    let latch = editor.add_block(vec![mem, local], source.clone(), false);
    let exit = editor.add_block(vec![mem, local], source, false);
    let hp = params(&editor, header);
    let sp = params(&editor, split);
    let pp = params(&editor, plus);
    let mp = params(&editor, minus);
    let lp = params(&editor, latch);
    let ep = params(&editor, exit);
    let zero = editor.constant(0, Type::I64);
    let one = editor.constant(1, Type::I64);
    let four = editor.constant(4, Type::I64);
    let bool_result = [(ValueType::scalar(Type::I8), Origin::None)];
    let invariant = editor.emit(
        entry,
        Op::Compare {
            condition: Condition::Eq,
            signed: true,
        },
        &[input[1], zero],
        &bool_result,
    )[0];
    let enter = editor.add_edge(entry, header, vec![input[0], zero, input[1]]);
    if matches!(shape, Shape::ConditionalEntry) {
        let skip = editor.add_edge(entry, exit, vec![input[0], input[1]]);
        editor.set_terminator(
            entry,
            Term::Branch {
                condition: invariant,
                yes: enter,
                no: skip,
            },
        );
    } else {
        editor.set_terminator(entry, Term::Jump(enter));
    }
    let guard = editor.emit(
        header,
        Op::Compare {
            condition: Condition::Lt,
            signed: true,
        },
        &[hp[1], four],
        &bool_result,
    )[0];
    let run = editor.add_edge(header, split, vec![hp[0]]);
    let done = editor.add_edge(header, exit, vec![hp[0], hp[2]]);
    editor.set_terminator(
        header,
        Term::Branch {
            condition: guard,
            yes: run,
            no: done,
        },
    );
    let yes = editor.add_edge(split, plus, vec![sp[0]]);
    let no = editor.add_edge(split, minus, vec![sp[0]]);
    editor.set_terminator(
        split,
        Term::Branch {
            condition: invariant,
            yes,
            no,
        },
    );
    for (block, memory, operation) in [(plus, pp[0], IntOp::Add), (minus, mp[0], IntOp::Sub)] {
        let value = editor.emit(
            block,
            Op::Integer(operation),
            &[hp[2], hp[1]],
            std::slice::from_ref(&result),
        )[0];
        let edge = editor.add_edge(block, latch, vec![memory, value]);
        editor.set_terminator(block, Term::Jump(edge));
    }
    let next = editor.emit(latch, Op::Integer(IntOp::Add), &[hp[1], one], &[result])[0];
    let again = editor.add_edge(latch, header, vec![lp[0], next, lp[1]]);
    editor.set_terminator(latch, Term::Jump(again));
    editor.set_terminator(
        exit,
        Term::Return {
            values: vec![if matches!(shape, Shape::DirectEscape) {
                hp[2]
            } else {
                ep[1]
            }],
            memory: ep[0],
        },
    );
    let mut body = editor.finish().unwrap();
    if matches!(shape, Shape::LifetimeEvent) {
        let slot = crate::lir::body::SlotId(crate::lir::body::id(body.stack_slots.len()));
        body.stack_slots.push(crate::lir::body::StackSlot {
            local: 1,
            bytes: 8,
            align: 8,
            descriptor: [0; 32],
            roots: Vec::new(),
        });
        // 正常的临时槽在 plus 分支内每次建立并销毁，复制时不能丢掉生命周期事件。
        let block = &body.blocks[plus.index()];
        body.lifetimes.extend([
            crate::lir::body::Lifetime {
                slot,
                block: plus,
                position: 0,
                live: true,
            },
            crate::lir::body::Lifetime {
                slot,
                block: plus,
                position: block.instructions.end - block.instructions.start,
                live: false,
            },
        ]);
    }
    body
}

#[test]
fn versioning_remaps_cross_block_ssa() {
    let compilation = seed();
    let module = compilation.hir.as_ref().unwrap().module();
    let baseline = versioned_fixture(identity(&compilation), Shape::Closed);
    verify::verify_structure(&baseline, module).expect("合法的原始循环 CFG");
    assert_eq!(interpret(&baseline, &[0]), vec![6]);
    assert_eq!(interpret(&baseline, &[10]), vec![4]);
    let mut editor = Editor::new(baseline);
    assert!(
        versioning::run(&mut editor).unwrap(),
        "夹具必须实际触发循环去开关"
    );
    let cloned = editor.finish().unwrap();
    verify::verify_structure(&cloned, module).expect("循环副本的跨块引用必须来自对应副本");
    assert_eq!(interpret(&cloned, &[0]), vec![6]);
    assert_eq!(interpret(&cloned, &[10]), vec![4]);
}

#[test]
fn versioning_declines_unsupported_control_flow_and_events() {
    let compilation = seed();
    let module = compilation.hir.as_ref().unwrap().module();
    for shape in [
        Shape::DirectEscape,
        Shape::ConditionalEntry,
        Shape::LifetimeEvent,
    ] {
        let baseline = versioned_fixture(identity(&compilation), shape);
        verify::verify_structure(&baseline, module)
            .unwrap_or_else(|error| panic!("{shape:?} 原始 CFG 不合法: {error:?}"));
        let mut editor = Editor::new(baseline.clone());
        assert!(
            !versioning::run(&mut editor).unwrap(),
            "{shape:?} 不满足安全版本化前提"
        );
        assert_eq!(
            editor.finish().unwrap(),
            baseline,
            "拒绝版本化不得修改 {shape:?} 的 CFG"
        );
    }
}

#[test]
fn editor_dominators_distinguish_deleted_and_unreachable_blocks() {
    let compilation = seed();
    let mut editor = Editor::new(identity(&compilation).clone());
    let entry = editor.entry();
    let source = editor.block(entry).unwrap().source.clone();
    let mem = (ValueType::scalar(Type::Mem), None);
    let dead = editor.add_block(vec![mem], source.clone(), false);
    assert!(editor.dominators().is_none(), "活跃的不可达块必须拒绝");
    editor.remove_block(dead).unwrap();
    assert!(
        editor.dominators().is_some(),
        "已删除的 arena 空位不是不可达块"
    );
    let tail = editor.add_block(vec![mem], source.clone(), false);
    let input = params(&editor, entry);
    let enter = editor.add_edge(entry, tail, vec![input[0]]);
    editor.set_terminator(entry, Term::Jump(enter));
    editor.set_terminator(
        tail,
        Term::Return {
            values: vec![input[1]],
            memory: params(&editor, tail)[0],
        },
    );
    let dominators = editor
        .dominators()
        .expect("空位之后的活跃块也应参与支配分析");
    assert_eq!(dominators[tail.index()], entry);
    assert!(crate::lir::pass::graph::dominates(&dominators, entry, tail));
    assert!(!crate::lir::pass::graph::dominates(&dominators, dead, tail));
    let _unreachable = editor.add_block(vec![mem], source, false);
    assert!(
        editor.dominators().is_none(),
        "空位不能掩盖新的活跃不可达块"
    );
}

/// 在 preheader 后追加一个执行 4 次、按外部不变量选择加减的闭合循环。
fn append_diamond(
    editor: &mut Editor,
    preheader: BlockId,
    input: ValueId,
    invariant: ValueId,
) -> BlockId {
    let source = editor.block(preheader).unwrap().source.clone();
    let mem = (ValueType::scalar(Type::Mem), None);
    let int = ValueType::scalar(Type::I64);
    let local = (int, Some((1, 0)));
    let carried = (int, Some((2, 0)));
    let header = editor.add_block(vec![mem, local, carried], source.clone(), false);
    let split = editor.add_block(vec![mem], source.clone(), false);
    let plus = editor.add_block(vec![mem], source.clone(), false);
    let minus = editor.add_block(vec![mem], source.clone(), false);
    let latch = editor.add_block(vec![mem, carried], source.clone(), false);
    let exit = editor.add_block(vec![mem, carried], source, false);
    let hp = params(editor, header);
    let lp = params(editor, latch);
    let zero = editor.constant(0, Type::I64);
    let one = editor.constant(1, Type::I64);
    let four = editor.constant(4, Type::I64);
    let enter = editor.add_edge(
        preheader,
        header,
        vec![params(editor, preheader)[0], zero, input],
    );
    editor.set_terminator(preheader, Term::Jump(enter));
    let guard = editor.emit(
        header,
        Op::Compare {
            condition: Condition::Lt,
            signed: true,
        },
        &[hp[1], four],
        &[(ValueType::scalar(Type::I8), Origin::None)],
    )[0];
    let run = editor.add_edge(header, split, vec![hp[0]]);
    let done = editor.add_edge(header, exit, vec![hp[0], hp[2]]);
    editor.set_terminator(
        header,
        Term::Branch {
            condition: guard,
            yes: run,
            no: done,
        },
    );
    let split_mem = params(editor, split)[0];
    let yes = editor.add_edge(split, plus, vec![split_mem]);
    let no = editor.add_edge(split, minus, vec![split_mem]);
    editor.set_terminator(
        split,
        Term::Branch {
            condition: invariant,
            yes,
            no,
        },
    );
    for (block, op) in [(plus, IntOp::Add), (minus, IntOp::Sub)] {
        let value = editor.emit(
            block,
            Op::Integer(op),
            &[hp[2], hp[1]],
            &[(int, Origin::None)],
        )[0];
        let edge = editor.add_edge(block, latch, vec![params(editor, block)[0], value]);
        editor.set_terminator(block, Term::Jump(edge));
    }
    let next = editor.emit(
        latch,
        Op::Integer(IntOp::Add),
        &[hp[1], one],
        &[(int, Origin::None)],
    )[0];
    let again = editor.add_edge(latch, header, vec![lp[0], next, lp[1]]);
    editor.set_terminator(latch, Term::Jump(again));
    exit
}

fn multi_loop_fixture(body: &Body, nested: bool) -> Body {
    let mut editor = Editor::new(body.clone());
    let entry = editor.entry();
    let input = params(&editor, entry);
    let zero = editor.constant(0, Type::I64);
    let invariant = editor.emit(
        entry,
        Op::Compare {
            condition: Condition::Eq,
            signed: true,
        },
        &[input[1], zero],
        &[(ValueType::scalar(Type::I8), Origin::None)],
    )[0];
    let exit = if nested {
        let source = editor.block(entry).unwrap().source.clone();
        let mem = (ValueType::scalar(Type::Mem), None);
        let int = ValueType::scalar(Type::I64);
        let local = (int, Some((3, 0)));
        let carried = (int, Some((4, 0)));
        let header = editor.add_block(vec![mem, local, carried], source.clone(), false);
        let preheader = editor.add_block(vec![mem], source.clone(), false);
        let exit = editor.add_block(vec![mem, carried], source, false);
        let hp = params(&editor, header);
        let two = editor.constant(2, Type::I64);
        let one = editor.constant(1, Type::I64);
        let enter = editor.add_edge(entry, header, vec![input[0], zero, input[1]]);
        editor.set_terminator(entry, Term::Jump(enter));
        let guard = editor.emit(
            header,
            Op::Compare {
                condition: Condition::Lt,
                signed: true,
            },
            &[hp[1], two],
            &[(ValueType::scalar(Type::I8), Origin::None)],
        )[0];
        let run = editor.add_edge(header, preheader, vec![hp[0]]);
        let done = editor.add_edge(header, exit, vec![hp[0], hp[2]]);
        editor.set_terminator(
            header,
            Term::Branch {
                condition: guard,
                yes: run,
                no: done,
            },
        );
        let latch = append_diamond(&mut editor, preheader, hp[2], invariant);
        let lp = params(&editor, latch);
        let next = editor.emit(
            latch,
            Op::Integer(IntOp::Add),
            &[hp[1], one],
            &[(int, Origin::None)],
        )[0];
        let again = editor.add_edge(latch, header, vec![lp[0], next, lp[1]]);
        editor.set_terminator(latch, Term::Jump(again));
        exit
    } else {
        let middle = append_diamond(&mut editor, entry, input[1], invariant);
        let subtotal = params(&editor, middle)[1];
        append_diamond(&mut editor, middle, subtotal, invariant)
    };
    let ep = params(&editor, exit);
    editor.set_terminator(
        exit,
        Term::Return {
            values: vec![ep[1]],
            memory: ep[0],
        },
    );
    editor.finish().unwrap()
}

fn check_multiple_loops(nested: bool) {
    let compilation = seed();
    let module = compilation.hir.as_ref().unwrap().module();
    let baseline = multi_loop_fixture(identity(&compilation), nested);
    verify::verify_structure(&baseline, module).expect("合法的双循环 CFG");
    assert_eq!(interpret(&baseline, &[0]), vec![12]);
    assert_eq!(interpret(&baseline, &[20]), vec![8]);
    let mut editor = Editor::new(baseline);
    assert_eq!(loops::analyze(&editor).len(), 2);
    assert!(versioning::run(&mut editor).unwrap());
    let optimized = editor.finish().unwrap();
    verify::verify_structure(&optimized, module).expect("剪枝后的循环分析必须有效");
    assert_eq!(interpret(&optimized, &[0]), vec![12]);
    assert_eq!(interpret(&optimized, &[20]), vec![8]);
    assert_eq!(
        loops::analyze(&Editor::new(optimized)).len(),
        4,
        "两独立循环各版本化一次，或外层循环及其嵌套循环一起复制"
    );
}

#[test]
fn versioning_continues_after_pruning_an_independent_loop() {
    check_multiple_loops(false);
}

#[test]
fn versioning_refreshes_nested_loops_after_outer_pruning() {
    check_multiple_loops(true);
}

#[test]
fn block_clone_remaps_derived_pointer_origin() {
    let compilation = seed();
    let module = compilation.hir.as_ref().unwrap().module();
    let mut editor = Editor::new(identity(&compilation).clone());
    let entry = editor.entry();
    let input = params(&editor, entry);
    let source = editor.block(entry).unwrap().source.clone();
    let mem = (ValueType::scalar(Type::Mem), None);
    let block = editor.add_block(vec![mem], source.clone(), false);
    let memory = params(&editor, block)[0];
    let raw = ValueType::pointer(Provenance::Raw);
    let int = ValueType::scalar(Type::I64);
    let one = editor.constant(1, Type::I64);
    let base = editor.emit(
        block,
        Op::Convert(Conversion::IntToPointer),
        &[input[1]],
        &[(raw, Origin::None)],
    )[0];
    let pointer = editor.emit(
        block,
        Op::PtrOffset,
        &[base, one],
        &[(raw, Origin::Derived(base))],
    )[0];
    let value = editor.emit(
        block,
        Op::Convert(Conversion::PointerToInt),
        &[pointer],
        &[(int, Origin::None)],
    )[0];
    let enter = editor.add_edge(entry, block, vec![input[0]]);
    editor.set_terminator(entry, Term::Jump(enter));
    editor.set_terminator(
        block,
        Term::Return {
            values: vec![value],
            memory,
        },
    );
    let baseline = editor.finish().unwrap();
    verify::verify_structure(&baseline, module).expect("原指针来源合法");

    let mut editor = Editor::new(baseline);
    let entry = editor.entry();
    let input = params(&editor, entry);
    let Term::Jump(enter) = *editor.terminator(entry) else {
        panic!("夹具必须跳转")
    };
    let block = editor.edge(enter).unwrap().to;
    let one = editor.constant(1, Type::I64);
    let copy = editor.add_block(vec![mem], source, false);
    loops::clone_block_into(&mut editor, block, copy, &BTreeMap::new(), &BTreeMap::new());
    let predicate = editor.emit(
        entry,
        Op::Compare {
            condition: Condition::Eq,
            signed: true,
        },
        &[input[1], one],
        &[(ValueType::scalar(Type::I8), Origin::None)],
    )[0];
    let yes = editor.add_edge(entry, block, vec![input[0]]);
    let no = editor.add_edge(entry, copy, vec![input[0]]);
    editor.remove_edge(enter);
    editor.set_terminator(
        entry,
        Term::Branch {
            condition: predicate,
            yes,
            no,
        },
    );
    let cloned = editor.finish().unwrap();
    verify::verify_structure(&cloned, module).expect("复制的 Derived 来源必须指向新基址");
}

/// 条件入边需要专用 preheader，且循环携带同一栈槽地址。
fn stack_phi_loop(body: &Body) -> Body {
    let mut editor = Editor::new(body.clone());
    let entry = editor.entry();
    let input = params(&editor, entry);
    let source = editor.block(entry).unwrap().source.clone();
    let mem = (ValueType::scalar(Type::Mem), None);
    let int = ValueType::scalar(Type::I64);
    let ptr = ValueType::pointer(Provenance::Stack);
    let local = (int, Some((1, 0)));
    let header = editor.add_block(vec![mem, local, (ptr, Some((2, 0)))], source.clone(), false);
    let latch = editor.add_block(vec![mem], source.clone(), false);
    let exit = editor.add_block(vec![mem, local], source, false);
    let hp = params(&editor, header);
    let lp = params(&editor, latch);
    let ep = params(&editor, exit);
    // 模拟 SSA 构造器已正确赋予原始 block 参数的来源。
    editor.values[hp[2].index()].origin = Origin::Merge;
    let slot = SlotId(crate::lir::body::id(editor.stack_slots.len()));
    editor.stack_slots.push(StackSlot {
        local: 2,
        bytes: 8,
        align: 8,
        descriptor: [0; 32],
        roots: Vec::new(),
    });
    let address = editor.emit(
        entry,
        Op::StackAddr(slot),
        &[],
        &[(ptr, Origin::Stack(slot))],
    )[0];
    let zero = editor.constant(0, Type::I64);
    let four = editor.constant(4, Type::I64);
    let access = Access {
        alias: AliasClass::Stack(slot),
        align: 8,
        volatile: false,
    };
    let position = editor.block(entry).unwrap().insts.len();
    let (_, memory) = editor.insert_memory(
        (entry, position),
        Op::Store(access.clone()),
        &[address, four],
        &[],
        input[0],
    );
    let boolean = [(ValueType::scalar(Type::I8), Origin::None)];
    let predicate = editor.emit(
        entry,
        Op::Compare {
            condition: Condition::Ne,
            signed: true,
        },
        &[input[1], zero],
        &boolean,
    )[0];
    let enter = editor.add_edge(entry, header, vec![memory, zero, address]);
    let skip = editor.add_edge(entry, exit, vec![memory, input[1]]);
    editor.set_terminator(
        entry,
        Term::Branch {
            condition: predicate,
            yes: enter,
            no: skip,
        },
    );
    let guard = editor.emit(
        header,
        Op::Compare {
            condition: Condition::Lt,
            signed: true,
        },
        &[hp[1], four],
        &boolean,
    )[0];
    let run = editor.add_edge(header, latch, vec![hp[0]]);
    let done = editor.add_edge(header, exit, vec![hp[0], hp[1]]);
    editor.set_terminator(
        header,
        Term::Branch {
            condition: guard,
            yes: run,
            no: done,
        },
    );
    let (loaded, memory) = editor.insert_memory(
        (latch, 0),
        Op::Load(access),
        &[hp[2]],
        &[(int, Origin::None)],
        lp[0],
    );
    let again = editor.add_edge(latch, header, vec![memory, loaded[0], hp[2]]);
    editor.set_terminator(latch, Term::Jump(again));
    editor.set_terminator(
        exit,
        Term::Return {
            values: vec![ep[1]],
            memory: ep[0],
        },
    );
    let mut body = editor.finish().unwrap();
    body.lifetimes.push(Lifetime {
        slot,
        block: entry,
        position: 0,
        live: true,
    });
    body
}

#[test]
fn loop_preheader_keeps_stack_phi_provenance() {
    let compilation = seed();
    let module = compilation.hir.as_ref().unwrap().module();
    let baseline = stack_phi_loop(identity(&compilation));
    verify::verify_structure(&baseline, module).expect("原循环的栈别名与寿命合法");
    let mut editor = Editor::new(baseline);
    let natural = loops::analyze(&editor);
    assert_eq!(natural.len(), 1);
    let header = natural[0].header;
    let before = editor.live_blocks();
    assert!(loops::canonicalize(&mut editor).unwrap());
    let added: Vec<_> = editor
        .live_blocks()
        .into_iter()
        .filter(|block| !before.contains(block))
        .collect();
    assert_eq!(added.len(), 1, "规范化必须新建唯一 preheader");
    let preheader = added[0];
    assert!(editor.successors(preheader).eq([header]));
    let incoming = editor.predecessors(preheader);
    assert_eq!(incoming.len(), 1);
    assert_eq!(editor.edge(incoming[0]).unwrap().from, editor.entry());
    let forwarded = params(&editor, preheader);
    let origins: Vec<_> = forwarded
        .iter()
        .map(|value| editor.origin(*value).clone())
        .collect();
    let canonical = editor.finish().unwrap();
    verify::verify_structure(&canonical, module).expect("转发 block 参数必须保留栈槽来源");
    assert_eq!(origins, [Origin::None, Origin::Merge, Origin::Merge]);
}

const POLL_ORACLE: crate::backend::x64::oracle::X64Oracle =
    crate::backend::x64::oracle::X64Oracle::new(crate::target::CpuBaseline::X86_64V1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StripShape {
    Closed,
    DirectEscape,
    HeaderLifetime,
    HeaderRootInit,
}

/// 32 次小循环，单次真实机器成本足以让总量越过预算但仍可执行多个完整 chunk。
fn strip_fixture(body: &Body, shape: StripShape) -> (Body, u64) {
    use crate::lir::target::TargetOracle;
    let mut editor = Editor::new(body.clone());
    let entry = editor.entry();
    let input = params(&editor, entry);
    let source = editor.block(entry).unwrap().source.clone();
    let mem = (ValueType::scalar(Type::Mem), None);
    let int = ValueType::scalar(Type::I64);
    let local = (int, Some((1, 0)));
    let header = editor.add_block(vec![mem, local, (int, Some((2, 0)))], source.clone(), false);
    let latch = editor.add_block(vec![mem], source.clone(), false);
    let exit = editor.add_block(vec![mem, local], source, false);
    let hp = params(&editor, header);
    let lp = params(&editor, latch);
    let ep = params(&editor, exit);
    let zero = editor.constant(0, Type::I64);
    let one = editor.constant(1, Type::I64);
    let bound = editor.constant(32, Type::I64);
    let enter = editor.add_edge(entry, header, vec![input[0], zero, input[1]]);
    editor.set_terminator(entry, Term::Jump(enter));
    let guard = editor.emit(
        header,
        Op::Compare {
            condition: Condition::Lt,
            signed: true,
        },
        &[hp[1], bound],
        &[(ValueType::scalar(Type::I8), Origin::None)],
    )[0];
    let run = editor.add_edge(header, latch, vec![hp[0]]);
    let done = editor.add_edge(header, exit, vec![hp[0], hp[2]]);
    editor.set_terminator(
        header,
        Term::Branch {
            condition: guard,
            yes: run,
            no: done,
        },
    );
    let repetitions = POLL_BUDGET / 16 / POLL_ORACLE.poll_cost(&Op::Integer(IntOp::Add)) + 1;
    let mut total = hp[2];
    for _ in 0..repetitions {
        total = editor.emit(
            latch,
            Op::Integer(IntOp::Add),
            &[total, one],
            &[(int, Origin::None)],
        )[0];
    }
    let next = editor.emit(
        latch,
        Op::Integer(IntOp::Add),
        &[hp[1], one],
        &[(int, Origin::None)],
    )[0];
    let again = editor.add_edge(latch, header, vec![lp[0], next, total]);
    editor.set_terminator(latch, Term::Jump(again));
    editor.set_terminator(
        exit,
        Term::Return {
            values: vec![if shape == StripShape::DirectEscape {
                hp[2]
            } else {
                ep[1]
            }],
            memory: ep[0],
        },
    );
    let mut body = editor.finish().unwrap();
    if matches!(
        shape,
        StripShape::HeaderLifetime | StripShape::HeaderRootInit
    ) {
        let slot = SlotId(crate::lir::body::id(body.stack_slots.len()));
        let root = shape == StripShape::HeaderRootInit;
        body.stack_slots.push(StackSlot {
            local: 3,
            bytes: 8,
            align: 8,
            descriptor: [0; 32],
            roots: if root {
                vec![(0, Provenance::GcHeap)]
            } else {
                Vec::new()
            },
        });
        if root {
            // 该槽保持活跃且根位未初始化；header 有独立的逐根复位事件。
            body.lifetimes.push(Lifetime {
                slot,
                block: entry,
                position: 0,
                live: true,
            });
            body.root_inits.push(RootInit {
                slot,
                block: header,
                position: 0,
                bit: 0,
                initialized: false,
            });
        } else {
            let block = &body.blocks[header.index()];
            body.lifetimes.extend([
                Lifetime {
                    slot,
                    block: header,
                    position: 0,
                    live: true,
                },
                Lifetime {
                    slot,
                    block: header,
                    position: block.instructions.end - block.instructions.start,
                    live: false,
                },
            ]);
        }
    }
    (body, 32 * u64::from(repetitions))
}

fn check_strip_shape(shape: StripShape) {
    let compilation = seed();
    let module = compilation.hir.as_ref().unwrap().module();
    let (baseline, delta) = strip_fixture(identity(&compilation), shape);
    verify::verify_structure(&baseline, module).expect("合法原循环");
    assert_eq!(interpret(&baseline, &[7]), vec![7 + delta]);
    let mut bodies = vec![baseline];
    poll::run_world(&mut bodies, &[false], module, &POLL_ORACLE)
        .unwrap_or_else(|error| panic!("{shape:?} 的预算插点不得破坏结构: {error:?}"));
    let optimized = &bodies[0];
    verify::verify(optimized, module, &POLL_ORACLE).expect("预算和结构必须同时成立");
    assert_eq!(interpret(optimized, &[7]), vec![7 + delta]);
    let natural = loops::analyze(&Editor::new(optimized.clone()));
    assert_eq!(
        natural.len(),
        if shape == StripShape::Closed { 2 } else { 1 },
        "{shape:?}: 仅无逃逸/无 header 事件的循环允许分块"
    );
    assert!(
        optimized
            .instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
    );
    if shape == StripShape::HeaderLifetime {
        assert_eq!(optimized.lifetimes.len(), 2);
    } else if shape == StripShape::HeaderRootInit {
        assert_eq!(optimized.root_inits.len(), 1);
    }
}

#[test]
fn strip_mining_preserves_directly_used_exit_values() {
    check_strip_shape(StripShape::DirectEscape);
}

#[test]
fn strip_mining_preserves_header_lifetime_events() {
    check_strip_shape(StripShape::HeaderLifetime);
}

#[test]
fn strip_mining_preserves_header_root_events() {
    check_strip_shape(StripShape::HeaderRootInit);
}

#[test]
fn strip_mining_still_chunks_closed_pure_header() {
    check_strip_shape(StripShape::Closed);
}
