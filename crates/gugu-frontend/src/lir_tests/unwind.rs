use crate::lir::body::{Body, Provenance, Terminator, Type};
use crate::lir::pass::{
    rewrite::{Editor, Term},
    unwind,
};
use crate::lir::stackmap::{self, LogicalRoot};
use crate::lir::verify;
use crate::{Compilation, CompileRequest, Compiler, TargetName};
use std::collections::BTreeSet;

const SOURCE: &str = include_str!("../../../../ci/e2e/fixtures/unwind_values.gg");

fn named<'a>(compilation: &'a Compilation, name: &str) -> &'a Body {
    let module = compilation.hir.as_ref().unwrap().module();
    let bodies = compilation.lir.as_ref().unwrap().bodies();
    module
        .definitions
        .iter()
        .filter(|definition| definition.name == name)
        .find_map(|definition| bodies.iter().find(|body| body.owner == definition.key))
        .expect("夹具的函数必须保留在执行闭包中")
}

fn check(target: TargetName) {
    let compilation =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", SOURCE, target));
    assert!(
        compilation.is_success(),
        "{:?}",
        compilation.diagnostics().items()
    );
    assert!(compilation.diagnostics().items().is_empty());
    let body = named(&compilation, "unwind_value");
    let anchors = stackmap::anchors(body).expect("调用返回栈图");
    let mut bridges = BTreeSet::new();
    let mut destinations = BTreeSet::new();
    let mut source_values = BTreeSet::new();
    let mut unwinds = 0;
    for edge in body.edges.iter().filter(|edge| edge.unwind) {
        unwinds += 1;
        assert_eq!(body.args(&edge.arguments).len(), 1, "unwind 只传递 Mem");
        assert!(bridges.insert(edge.to), "每个调用的落地点必须独立");
        let block = &body.blocks[edge.to.index()];
        assert!(block.cleanup);
        assert!(block.instructions.is_empty());
        assert_eq!(block.predecessors.len(), 1);
        let Terminator::Jump(next) = block.terminator else {
            panic!("落地点必须通过普通边传递调用前的值")
        };
        let next = &body.edges[next.index()];
        assert!(!next.unwind);
        destinations.insert(next.to);
        assert!(body.blocks[next.to.index()].cleanup);
        let args = body.args(&next.arguments);
        assert_eq!(args.len(), 3, "共享 defer 接收 Mem、引用和标量");
        assert_eq!(args[0], body.params(edge.to)[0].value);
        let params = body.params(edge.from);
        assert_eq!(args[1], params[1].value);
        assert_eq!(args[2], params[2].value);
        assert!(source_values.insert(args[1]));
        assert!(source_values.insert(args[2]));
        assert_eq!(
            body.values[args[1].index()].kind.provenance,
            Some(Provenance::GcInterior)
        );
        assert_eq!(body.values[args[2].index()].kind.ty, Type::I64);
        let point = anchors
            .iter()
            .find(|point| point.block == edge.from.0 && point.kind == stackmap::KIND_CALL_RETURN)
            .expect("真实调用返回栈图");
        assert!(
            point.roots.interior.contains(&LogicalRoot::Value {
                instance: body.instance,
                value: args[1].0,
            }),
            "仅在异常路径使用的引用必须跨调用登记为根"
        );
    }
    assert_eq!(unwinds, 2, "夹具覆盖两个真实 panic 站点");
    assert_eq!(destinations.len(), 1, "两个独立落地点保留同一个共享 defer");
    // 无活跃非 Mem 值的普通 panic 保持直接 ResumePanic 落点。
    let plain = named(&compilation, "no_capture");
    let edges: Vec<_> = plain.edges.iter().filter(|edge| edge.unwind).collect();
    assert_eq!(edges.len(), 1);
    assert_eq!(plain.args(&edges[0].arguments).len(), 1);
    let landing = &plain.blocks[edges[0].to.index()];
    assert!(landing.instructions.is_empty());
    assert!(matches!(landing.terminator, Terminator::ResumePanic { .. }));
    let mut editor = Editor::new(body.clone());
    assert!(
        !unwind::run(&mut editor),
        "已经规范化的异常边再次运行必须是 no-op"
    );
    assert_eq!(editor.unchanged(), *body);
    if target == TargetName::X86_64Linux {
        reject_unsplit(&compilation, body);
    }
}

fn reject_unsplit(compilation: &Compilation, body: &Body) {
    let mut editor = Editor::new(body.clone());
    let unwinds: Vec<_> = editor
        .edges()
        .filter(|(_, edge)| edge.unwind)
        .map(|(edge, _)| edge)
        .collect();
    for id in unwinds {
        let edge = editor.edge(id).unwrap().clone();
        let Term::Jump(next) = *editor.terminator(edge.to) else {
            panic!("夹具的独立落地块")
        };
        let next_edge = editor.edge(next).unwrap().clone();
        let mut args = next_edge.arguments;
        args[0] = edge.arguments[0];
        editor.redirect_edge(id, next_edge.to, args);
        editor.remove_edge(next);
        editor.remove_block(edge.to).unwrap();
    }
    let raw = editor.finish().expect("还原合法的 pre-pass SSA");
    let module = compilation.hir.as_ref().unwrap().module();
    verify::verify_structure(&raw, module).expect("pre-pass 结构验证仍接受含普通值的异常边");
    let oracle = crate::backend::x64::oracle::X64Oracle::new(crate::target::CpuBaseline::X86_64V1);
    let error =
        verify::verify(&raw, module, &oracle).expect_err("最终 verifier 必须拒绝未拆分的异常边");
    assert_eq!(error.message(), "最终 LIR unwind 边必须仅传递 Mem");
    let mut editor = Editor::new(raw);
    assert!(unwind::run(&mut editor));
    let repaired = editor.finish().expect("重新规范化");
    verify::verify(&repaired, module, &oracle).expect("重新规范化后最终 verifier 通过");
}

#[test]
fn x64_unwind_transfers_pre_call_values() {
    check(TargetName::X86_64Linux);
}

#[test]
fn a64_unwind_transfers_pre_call_values() {
    check(TargetName::Aarch64Linux);
}
