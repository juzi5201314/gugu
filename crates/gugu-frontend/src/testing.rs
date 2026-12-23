//! 前端测试的 artifact 与 session helper；artifact 装载复用 `gugu_gir::testing`。

pub(crate) use gugu_gir::testing::{provider, resources};

use crate::Compilation;
use crate::lir::body::{self, Body, Op, Terminator, range};

/// GIR dump 的 owner 是短名；同名时不应依赖内建库与用户函数的排列顺序。
pub(crate) fn gir_body_named<'a>(dump: &'a str, owner: &str) -> &'a str {
    let mut bodies = dump
        .split("\nbody owner=")
        .skip(1)
        .filter(|body| body.split_once(' ').is_some_and(|(name, _)| name == owner));
    let body = bodies
        .next()
        .unwrap_or_else(|| panic!("缺少 GIR body：{owner}"));
    assert!(bodies.next().is_none(), "GIR body 名称不唯一：{owner}");
    body.split_once("\nplacement schema ")
        .map_or(body, |(body, _)| body)
}

#[test]
fn gir_body_lookup_uses_whole_owner_and_stops_at_the_next_section() {
    let dump = "gir-revision 1\nbody owner=main_error kind=Function\n  log\nbody owner=main kind=Function\n  copy\nbody owner=main_tail kind=Function\n  end\nplacement schema 2";
    assert_eq!(gir_body_named(dump, "main"), "main kind=Function\n  copy");
    assert_eq!(
        gir_body_named(dump, "main_tail"),
        "main_tail kind=Function\n  end"
    );
}

#[test]
#[should_panic(expected = "GIR body 名称不唯一：peek")]
fn gir_body_lookup_rejects_ambiguous_short_names() {
    gir_body_named(
        "gir-revision 1\nbody owner=peek kind=Method\nbody owner=peek kind=Function",
        "peek",
    );
}

/// 断言会话源码表恰由给定用户源码、内建库源及其展开组成。
///
/// 探针源只在入口本身是探针程序时安装，因此期望集合按安装规则从 artifact 源表派生，
/// 内建生成源码按宏调用的来源登记，用户宏生成的额外源码仍会使断言失败。
pub(crate) fn assert_session_sources(compilation: &Compilation, user: &[&str], entry: &str) {
    let mut installed: Vec<&str> = compilation
        .source_map()
        .snapshots()
        .iter()
        .map(|snapshot| snapshot.logical_path())
        .collect();
    installed.sort_unstable();
    let builtin = resources();
    let mut expected: Vec<&str> = builtin
        .sources()
        .iter()
        .map(|source| source.logical_path.as_str())
        .filter(|path| crate::frontend::installs_builtin_source(path, entry))
        .collect();
    let generated = expansions_from(compilation, &expected);
    expected.extend(generated.iter().map(|expansion| {
        compilation
            .source_map()
            .snapshot(expansion.generated_source())
            .expect("展开生成的源码必须已登记")
            .logical_path()
    }));
    expected.extend_from_slice(user);
    expected.sort_unstable();
    assert_eq!(
        installed, expected,
        "会话源码表必须恰为内建库源及其展开与用户源码"
    );
}

/// 按原始调用来源收集展开；嵌套展开继承最外层调用的来源。
pub(crate) fn expansions_from<'a>(
    compilation: &'a Compilation,
    paths: &[&str],
) -> Vec<&'a crate::source::ExpansionRecord> {
    let sources = compilation.source_map();
    // SourceFileId 是快照表的稠密下标；每个生成文件都在其展开记录之前登记。
    let mut selected = vec![false; sources.snapshots().len()];
    for path in paths {
        let file = sources.file_id(path).expect("预期原始源码必须已登记");
        selected[file.index()] = true;
    }
    sources
        .expansions()
        .iter()
        .filter(|expansion| {
            let call = expansion.macro_call().file().index();
            let generated = expansion.generated_source().index();
            debug_assert!(call < selected.len() && generated < selected.len());
            selected[generated] = selected[call];
            selected[generated]
        })
        .collect()
}

/// 仅解释 fixture 中的整数 SSA 子集，检验循环回边与合流的可观察结果。
pub(crate) fn interpret(body: &Body, arguments: &[u64]) -> Vec<u64> {
    let mut values = vec![0u64; body.values.len()];
    let mut block = body.entry;
    for (parameter, value) in body.params(block).iter().skip(1).zip(arguments) {
        values[parameter.value.index()] = *value;
    }
    for _ in 0..256 {
        for instruction in &body.instructions[range(&body.blocks[block.index()].instructions)] {
            let args: Vec<_> = body
                .args(&instruction.arguments)
                .iter()
                .map(|value| values[value.index()])
                .collect();
            let value = match instruction.op {
                Op::StackCheck
                | Op::SafepointPoll { .. }
                | Op::NoSafepointBegin(_)
                | Op::NoSafepointEnd(_) => continue,
                Op::IConst(value) => value,
                Op::Integer(body::IntOp::Add) => args[0].wrapping_add(args[1]),
                Op::Integer(body::IntOp::Sub) => args[0].wrapping_sub(args[1]),
                Op::Integer(body::IntOp::Shl) => {
                    // 语言语义：移位量按操作数位宽取模（64 位操作数 → mod 64）。
                    args[0].wrapping_shl(u32::try_from(args[1] % 64).expect("取模结果小于 64"))
                }
                Op::Compare { condition, signed } => {
                    let ordering = if signed {
                        i64::from_le_bytes(args[0].to_le_bytes())
                            .cmp(&i64::from_le_bytes(args[1].to_le_bytes()))
                    } else {
                        args[0].cmp(&args[1])
                    };
                    u64::from(match condition {
                        body::Condition::Eq => ordering.is_eq(),
                        body::Condition::Ne => !ordering.is_eq(),
                        body::Condition::Lt => ordering.is_lt(),
                        body::Condition::Le => !ordering.is_gt(),
                        body::Condition::Gt => ordering.is_gt(),
                        body::Condition::Ge => !ordering.is_lt(),
                    })
                }
                ref op => panic!("fixture 解释器遇到未登记操作：{op:?}"),
            };
            values[usize::try_from(instruction.results.start).unwrap()] = value;
        }
        let edge = match &body.blocks[block.index()].terminator {
            Terminator::Jump(edge) => *edge,
            Terminator::Branch { condition, yes, no } => {
                if values[condition.index()] != 0 {
                    *yes
                } else {
                    *no
                }
            }
            Terminator::Switch {
                value,
                cases,
                otherwise,
            } => body.switch_cases[range(cases)]
                .iter()
                .find(|(case, _)| *case == values[value.index()])
                .map_or(*otherwise, |(_, edge)| *edge),
            Terminator::Return { values: output, .. } => {
                return body
                    .args(output)
                    .iter()
                    .map(|value| values[value.index()])
                    .collect();
            }
            terminator => panic!("fixture 解释器遇到未登记终结符：{terminator:?}"),
        };
        let edge = &body.edges[edge.index()];
        let incoming: Vec<_> = body
            .args(&edge.arguments)
            .iter()
            .map(|value| values[value.index()])
            .collect();
        for (parameter, value) in body.params(edge.to).iter().zip(incoming) {
            values[parameter.value.index()] = value;
        }
        block = edge.to;
    }
    panic!("固定有界 fixture 的 LIR 没有终止")
}
