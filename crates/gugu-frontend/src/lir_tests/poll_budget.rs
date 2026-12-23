//! 预算插点回归：小型真实源码、独立指令成本重放与根事件。
use crate::lir::body::{self, Body, Op, Terminator};
use crate::lir::pass::{policy::POLL_BUDGET, poll, rewrite::Editor};
use crate::lir::verify;
use crate::{Compilation, CompileRequest, Compiler, TargetName};
use std::num::NonZeroU32;

const ORACLE: crate::backend::x64::oracle::X64Oracle =
    crate::backend::x64::oracle::X64Oracle::new(crate::target::CpuBaseline::X86_64V1);

fn compile(source: &str) -> Compilation {
    let result = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(result.is_success(), "{:?}", result.diagnostics().items());
    result
}

fn named<'a>(compilation: &'a Compilation, name: &str) -> &'a Body {
    let module = compilation.hir.as_ref().unwrap().module();
    let bodies = compilation.lir.as_ref().unwrap().bodies();
    module
        .definitions
        .iter()
        .filter(|definition| definition.name == name)
        .find_map(|definition| bodies.iter().find(|body| body.owner == definition.key))
        .unwrap_or_else(|| panic!("缺少可执行函数 {name}"))
}

#[test]
fn invokes_of_check_free_leaves_do_not_hide_unbounded_work() {
    let compilation = compile(
        "#[used] fn bounce(x: uint) uint { x ^ uint(1) }\n#[used] fn spin(x: uint) { let value=x; loop { value = bounce(value) ^ x } }\nfn main() {}",
    );
    let leaf = named(&compilation, "bounce");
    assert!(leaf.poll_interface.leaf);
    assert!(!leaf.poll_summary.entry_stack_check);
    let caller = named(&compilation, "spin");
    assert!(caller.blocks.iter().any(|block| matches!(
        &block.terminator,
        Terminator::Invoke { call, .. }
            if call.target == body::CallTarget::Instance(leaf.instance)
    )));
    assert!(
        caller
            .instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. })),
        "调用没有入口检查的叶函数不能冒充循环切断点"
    );
}

fn interpret_straight_line(body: &Body, arguments: &[u64]) -> u64 {
    let mut values = vec![0_u64; body.values.len()];
    for (parameter, value) in body.params(body.entry).iter().skip(1).zip(arguments) {
        values[parameter.value.index()] = *value;
    }
    for inst in &body.instructions {
        let args = body.args(&inst.arguments);
        let value = match inst.op {
            Op::StackCheck | Op::SafepointPoll { .. } => continue,
            Op::IConst(value) => value,
            Op::Integer(body::IntOp::Shl) => {
                values[args[0].index()].wrapping_shl((values[args[1].index()] % 64) as u32)
            }
            Op::Integer(body::IntOp::Add) => {
                values[args[0].index()].wrapping_add(values[args[1].index()])
            }
            ref op => panic!("直线夹具出现未知操作: {op:?}"),
        };
        values[inst.results.start as usize] = value;
    }
    let Terminator::Return { values: output, .. } = &body.blocks[body.entry.index()].terminator
    else {
        panic!("直线夹具必须返回")
    };
    values[body.args(output)[0].index()]
}

#[test]
fn long_straight_line_gets_poll_at_budget_crossing() {
    use crate::lir::target::TargetOracle;
    let cost = ORACLE.poll_cost(&Op::Integer(body::IntOp::Shl))
        + ORACLE.poll_cost(&Op::Integer(body::IntOp::Add));
    let repetitions = POLL_BUDGET / cost + 8;
    let mut source =
        String::from("#[used] fn filler(x: uint, shift: uint) uint {\n let result = x\n");
    for _ in 0..repetitions {
        source.push_str(" result = (result << shift) + x\n");
    }
    source.push_str(" result\n}\n#[used] fn small() int { let i=0; let total=0; while i<3 { total=total+i; i=i+1 }; total }\n#[used] fn chunked() int { let i=0; let total=0; while i<1000000 { total=total+i; i=i+1 }; total }\n#[used] fn spin() { loop {} }\nfn main() {}");
    let compilation = compile(&source);
    let body = named(&compilation, "filler");
    assert_eq!(body.blocks.len(), 1, "直线夹具不得依赖循环或分支");
    let entry = body
        .instructions
        .iter()
        .position(|inst| matches!(inst.op, Op::StackCheck))
        .unwrap();
    let first = body
        .instructions
        .iter()
        .position(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
        .expect("长直线执行必须实际切断");
    assert!(
        entry < first && first + 1 < body.instructions.len(),
        "poll 应实际切分运算而不是紧贴入口或末尾"
    );
    // 独立重放每条指令的成本，不复用待测的 block transfer。
    let mut segment = 0_u32;
    let mut total = 0_u32;
    for inst in &body.instructions {
        if matches!(inst.op, Op::StackCheck | Op::SafepointPoll { .. }) {
            segment = 0;
        } else {
            let cost = inst.op.poll_cost_with(&body.assembly, &ORACLE);
            segment += cost;
            total += cost;
            assert!(segment <= POLL_BUDGET);
        }
    }
    assert!(total > POLL_BUDGET);
    let expected = (0..repetitions).fold(7_u64, |result, _| result.wrapping_shl(3).wrapping_add(7));
    assert_eq!(interpret_straight_line(body, &[7, 3]), expected);
    assert_eq!(
        poll::body_flow(body, &ORACLE),
        poll::generic_body_flow(body, &ORACLE)
    );
    assert!(poll::body_poll_free_cost(body, &ORACLE) <= POLL_BUDGET);
    let world = crate::lir::stackmap::derive(
        compilation.lir.as_ref().unwrap().bodies(),
        compilation.hir.as_ref().unwrap().module(),
    )
    .expect("直线预算 poll 必须生成栈图");
    let function = world
        .functions
        .iter()
        .find(|f| f.instance == body.instance)
        .unwrap();
    let start = function.safepoint_start as usize;
    let end = start + function.safepoint_count as usize;
    assert!(
        world.safepoints[start..end]
            .iter()
            .any(|point| point.kind == crate::lir::stackmap::KIND_POLL_RESUME)
    );
    assert!(
        !named(&compilation, "small")
            .instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
    );
    let chunked = named(&compilation, "chunked");
    let polls: Vec<_> = chunked
        .instructions
        .iter()
        .filter(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
        .collect();
    assert_eq!(polls.len(), 1, "计数循环保留 poll-free 内层");
    assert_eq!(
        polls[0].op,
        Op::SafepointPoll {
            interval: NonZeroU32::MIN
        }
    );
    assert!(poll::body_clean_cycle(chunked, &ORACLE).is_none());
    assert!(
        named(&compilation, "spin")
            .instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
    );
}

#[test]
fn inserted_poll_preserves_live_initialized_root_at_boundary() {
    let compilation = compile(
        "struct Pair { a: &int, b: &int }\nfn main() {\n let x = 1\n let y = 2\n let first = Pair { a: &x, b: &y }\n let second = first\n let view = &second\n _ = view\n}",
    );
    let module = compilation.hir.as_ref().unwrap().module();
    let body = named(&compilation, "main");
    let tracked = body
        .stack_slots
        .iter()
        .enumerate()
        .find(|(idx, slot)| {
            slot.roots.len() == 2
                && body
                    .root_inits
                    .iter()
                    .any(|event| event.slot.index() == *idx && event.initialized)
        })
        .map(|(idx, _)| idx)
        .expect("双根槽");
    // 在写完根字的实际边界插入 poll，原本锚在下一条指令的事件必须先于 poll。
    let at = body
        .root_inits
        .iter()
        .find(|event| event.slot.index() == tracked && event.initialized)
        .expect("双根槽写入");
    let mut editor = Editor::new(body.clone());
    editor.insert_budget_poll((at.block, at.position as usize), NonZeroU32::MIN);
    let rewritten = editor.finish().expect("任意合法边界的 Mem 链");
    verify::verify(&rewritten, module, &ORACLE).expect("插点必须维持所有结构不变量");
    let graph = crate::lir::pass::graph::Graph::new(&rewritten).unwrap();
    let init = crate::lir::root_init::InitSlots::new(&rewritten, &graph);
    let alive = crate::lir::liveness::LiveSlots::new(&rewritten, &graph);
    assert!(matches!(
        rewritten.instructions
            [(rewritten.blocks[at.block.index()].instructions.start + at.position) as usize]
            .op,
        Op::SafepointPoll { .. }
    ));
    assert!(init.is_initialized(at.block, at.position, tracked, at.bit as usize));
    assert!(alive.at(at.block, at.position).is_live(tracked));
    let world = crate::lir::stackmap::derive(std::slice::from_ref(&rewritten), module)
        .expect("新 poll 处必须生成实际栈图");
    let instruction = rewritten.blocks[at.block.index()].instructions.start + at.position;
    let point = world
        .safepoints
        .iter()
        .find(|point| {
            point.kind == crate::lir::stackmap::KIND_POLL_RESUME && point.instruction == instruction
        })
        .expect("根写入边界的 PollResume");
    let root = crate::lir::stackmap::LogicalRoot::Slot {
        slot: tracked as u32,
        offset: rewritten.stack_slots[tracked].roots[at.bit as usize].0,
    };
    assert!(
        [
            &point.roots.direct,
            &point.roots.interior,
            &point.roots.handle,
            &point.roots.compressed,
            &point.roots.stack
        ]
        .into_iter()
        .any(|roots| roots.contains(&root))
    );
}

#[test]
fn signed_counted_loop_crossing_zero_has_a_poll() {
    let compilation = compile(
        "#[used] fn cross() int { let i = -1000000; let total = 0; while i < 1000000 { total = total + i; i = i + 1 }; total }\n#[used] fn small_cross() int { let i = -3; let total = 0; while i < 3 { total = total + i; i = i + 1 }; total }\nfn main() {}",
    );
    assert!(
        named(&compilation, "cross")
            .instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. })),
        "有符号跨零大循环不能被当成零次迭代"
    );
    let small = named(&compilation, "small_cross");
    assert!(
        !small
            .instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. })),
        "有限且短小的跨零循环不需要 poll"
    );
    assert_eq!(
        crate::filesystem_tests::interpret_scalar_fixture(small, &[]),
        vec![(-3_i64) as u64]
    );
}

#[test]
fn wrapping_counted_loops_are_not_exempt_from_poll() {
    // 这些循环在原位宽内环绕后永不退出；只编译并检查 LIR，不执行它们。
    let compilation = compile(
        "#[used] fn signed_wrap() { let i = i8(126); while i <= i8(127) { i = i + i8(1) } }\n#[used] fn unsigned_wrap() { let i = byte(254); while i <= byte(255) { i = i + byte(1) } }\n#[used] fn overshoot() { let i = i8(126); while i < i8(127) { i = i + i8(2) } }\n#[used] fn negative_step() { let i = i8(0); while i <= i8(127) { i = i + i8(-1) } }\nfn main() {}",
    );
    for name in ["signed_wrap", "unsigned_wrap", "overshoot", "negative_step"] {
        assert!(
            named(&compilation, name)
                .instructions
                .iter()
                .any(|inst| matches!(inst.op, Op::SafepointPoll { .. })),
            "{name}: 环绕循环没有合法有限上界"
        );
    }
}

#[test]
fn counted_loop_transforms_preserve_condition_effects() {
    let compilation = compile(
        "#[used] fn long_store(slot: &int) int { let i = -1000000; while { *slot = i; i < 1000000 } { i = i + 1 }; *slot }\n#[used] fn short_store() int { let last = 0; let slot = &last; let i = -3; while { *slot = i; i < 3 } { i = i + 1 }; *slot }\nfn main() {}",
    );
    let long = named(&compilation, "long_store");
    assert!(
        long.instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
    );
    assert!(
        long.instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::Store(_)))
    );
    let short = named(&compilation, "short_store");
    // 最终为 false 的条件仍须执行一次写入；解释器限制 block 数，不执行长循环。
    assert_eq!(
        crate::filesystem_tests::interpret_scalar_fixture(short, &[]),
        vec![3]
    );
}

#[test]
fn bounded_loop_cost_carries_into_straight_line_suffix() {
    use crate::lir::target::TargetOracle;
    let add = ORACLE.poll_cost(&Op::Integer(body::IntOp::Add));
    let step = ORACLE.poll_cost(&Op::Integer(body::IntOp::Shl)) + add;
    let guard = ORACLE.poll_cost(&Op::Compare {
        condition: body::Condition::Lt,
        signed: false,
    });
    let trips = (POLL_BUDGET * 3 / 4) / (step + add + guard);
    let suffix = (POLL_BUDGET / 2) / step;
    let mut source = String::new();
    for (name, prefix, repetitions) in [
        ("combined", 0, suffix),
        ("short_suffix", 0, 1),
        ("prefix_combined", suffix, 0),
    ] {
        source.push_str(&format!(
            "#[used] fn {name}(x: uint, shift: uint) uint {{\n let i=uint(0); let result=x\n"
        ));
        for _ in 0..prefix {
            source.push_str(" result=(result<<shift)+x\n");
        }
        source.push_str(&format!(
            " while i<uint({trips}) {{ result=(result<<shift)+x; i=i+uint(1) }}\n"
        ));
        for _ in 0..repetitions {
            source.push_str(" result=(result<<shift)+x\n");
        }
        source.push_str(" result\n}\n");
    }
    source.push_str("fn main() {}\n");
    let compilation = compile(&source);
    let has_poll = |name| {
        named(&compilation, name)
            .instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
    };
    assert!(
        !has_poll("short_suffix"),
        "循环及短尾部合计仍在预算内，不应增加 poll"
    );
    assert!(has_poll("combined"), "有界循环不能在退出后丢失已累计的成本");
    assert_eq!(
        named(&compilation, "prefix_combined")
            .instructions
            .iter()
            .filter(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
            .count(),
        1,
        "直线前缀与有界循环的组合超限应切断一次真实入口成本"
    );
}

#[test]
fn nested_counted_loops_charge_complete_inner_iterations() {
    use crate::lir::target::TargetOracle;
    let add = ORACLE.poll_cost(&Op::Integer(body::IntOp::Add));
    let step = ORACLE.poll_cost(&Op::Integer(body::IntOp::Shl)) + add;
    let guard = ORACLE.poll_cost(&Op::Compare {
        condition: body::Condition::Lt,
        signed: false,
    });
    let inner_trips = (POLL_BUDGET * 3 / 4) / (8 * (step + add + guard));
    let suffix = (POLL_BUDGET / 2) / step;
    let mut source = String::new();
    for (name, repetitions) in [("nested_combined", suffix), ("nested_short", 1)] {
        source.push_str(&format!(
            "#[used] fn {name}(x:uint, shift:uint) uint {{\n let i=uint(0); let result=x; while i<uint(8) {{ let j=uint(0); while j<uint({inner_trips}) {{ result=(result<<shift)+x; j=j+uint(1) }}; i=i+uint(1) }}\n"
        ));
        for _ in 0..repetitions {
            source.push_str(" result=(result<<shift)+x\n");
        }
        source.push_str(" result\n}\n");
    }
    let naive_trips = (POLL_BUDGET * 3 / 4) / (step + add + guard);
    source.push_str(&format!(
        "#[used] fn lagged(x:uint, shift:uint) uint {{ let i=uint(0); let previous=uint(0); let result=x; while i<uint({naive_trips}) {{ result=(result<<shift)+x; let next=previous+uint(1); previous=i; i=next }}; result }}\n"
    ));
    source.push_str("fn main() {}\n");
    let compilation = compile(&source);
    let has_poll = |name| {
        named(&compilation, name)
            .instructions
            .iter()
            .any(|inst| matches!(inst.op, Op::SafepointPoll { .. }))
    };
    assert!(!has_poll("nested_short"), "短小嵌套循环仍可证明有界");
    assert!(
        has_poll("nested_combined"),
        "外层每次必须累计完整内层工作量"
    );
    assert!(
        has_poll("lagged"),
        "上一次迭代的 phi 不能证明本次 induction 更新"
    );
}
