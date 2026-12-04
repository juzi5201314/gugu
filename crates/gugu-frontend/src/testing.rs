//! 前端测试的 artifact 与 session helper；artifact 装载复用 `gugu_gir::testing`。

pub(crate) use gugu_gir::testing::{provider, resources};

use crate::Compilation;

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
