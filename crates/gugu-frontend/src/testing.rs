//! 前端测试的 artifact 与 session helper；artifact 装载复用 `gugu_gir::testing`。

pub(crate) use gugu_gir::testing::{provider, resources};

use crate::Compilation;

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
