//! 为有显式返回类型的 main 生成无返回载荷的机器入口；用户 main 保留普通调用 ABI。
use crate::{Diagnostic, DiagnosticCode, ParsedModule, ast, cfg, semantics};
use gugu_base::source::{ExpansionId, SourceMap, SourceSnapshot};
use gugu_sema::parse::{FragmentAst, FragmentKind, parse_fragment};

pub(crate) const ADAPTER_NAME: &str = "$entry";

pub(crate) fn install(
    modules: &mut [ParsedModule],
    sources: &mut SourceMap,
    context: &cfg::CfgContext,
    entry: Option<semantics::model::CallableId>,
) -> Result<(), Vec<Diagnostic>> {
    let Some(entry) = entry else { return Ok(()) };
    let module = &mut modules[entry.module];
    if module.arena.fns[entry.function as usize]
        .return_ty
        .is_none()
    {
        return Ok(());
    }
    let source = "fn __gugu_entry() { std.runtime.__complete_main(main()) }";
    let path = format!(
        "{}::entry",
        sources.snapshot(module.file.source).unwrap().logical_path()
    );
    let snapshot = SourceSnapshot::from_str(&path, source).map_err(error)?;
    let file = sources.push_snapshot(snapshot).map_err(error)?;
    let before = module.arena.lens();
    let (fragment, arena, diagnostics) = parse_fragment(
        source,
        sources,
        file,
        ExpansionId::ROOT,
        FragmentKind::Items,
        std::mem::take(&mut module.arena),
        &mut module.tokens,
    );
    module.arena = arena;
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let FragmentAst::Items {
        items,
        inner_attributes,
    } = fragment
    else {
        unreachable!()
    };
    let configured = cfg::configure_fragment(
        sources.snapshot(file).unwrap(),
        sources,
        file,
        &module.arena,
        &module.tokens,
        module
            .package
            .as_ref()
            .map_or(context, |package| &package.cfg),
        ExpansionId::ROOT,
        cfg::CfgRoots::Items {
            inner_attributes,
            items: &items,
        },
    )?;
    module.configured.merge_fragment(&configured, before);
    let ast::ItemKind::Function(function) = module.arena.items[items[0].0 as usize].kind else {
        unreachable!()
    };
    // `$` 不能出现在源码标识符中，合成入口不会与用户声明冲突。
    let name = Some(module.tokens.intern.intern_str(ADAPTER_NAME));
    module.arena.items[items[0].0 as usize].name = name;
    module.arena.fns[function.0 as usize].name = name;
    let mut all = module.file.items.as_slice(&module.arena.item_ids).to_vec();
    all.extend(items);
    module.file.items = ast::AstRange::from_indices(module.arena.item_ids.len(), all.len());
    module.arena.item_ids.extend(all);
    Ok(())
}

fn error(error: impl std::fmt::Display) -> Vec<Diagnostic> {
    vec![Diagnostic::error(
        DiagnosticCode::InvalidSourcePath,
        format!("main 入口适配器生成失败：{error}"),
        None,
    )]
}
