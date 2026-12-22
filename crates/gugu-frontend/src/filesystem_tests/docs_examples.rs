//! `docs/src/` 的全部 ````gugu` / ````gugu-test` 围栏示例必须可编译、可运行。
//!
//! 文档围栏是唯一真实的示例集合：本测试逐块提取并在进程内编译，失败的块带
//! 文件名、序号与行号报错。约定（标注写在围栏前一行，mdBook 不渲染）：
//!
//! - 无标注：编译至已验证 LIR。无 `fn main` 的声明片段补空入口。`gugu-test` 在普通域
//!   编译同一源码（`#[test]` 项在 bin 域是普通函数），域语义由 spec/testing.md 负责。
//! - `<!-- docs-example: bench -->`：在 bench 域编译单文件示例，要求收集至少一个
//!   基准，不补 `main`，也不运行测量或对照计时输出。
//! - `<!-- docs-example: parse -->`：只要求语法合法，用于语言/标准库自身声明的
//!   展示（预导入 trait、lang item）与刻意省略上下文的骨架。
//! - `<!-- docs-example: gap 诊断片段 -->`：已知实现缺口，必须仍以该诊断失败；
//!   实现补齐后本测试失败，提醒删除标注。
//! - 围栏前一行 `` `name.gg`： `` 把连续的块组成一个多文件包，在 `main.gg` 处整体编译。
//! - 紧随程序之后、标注 `<!-- docs-example: output -->` 的 ````text` 围栏是该程序的
//!   标准输出：程序在 LIR 解释器中执行，捕获的 stdout 必须逐字节一致。
//!
//! 每个用例只取少量块以落入默认套件的 3 秒上限；`registry_covers_every_block`
//! 保证新增围栏必须登记。
mod extract;

use std::{collections::BTreeSet, fs, ops::RangeInclusive, path::PathBuf};

use self::extract::{Block, Mode, blocks};
use super::{harness::Harness, printing::capture};
use crate::{
    Compilation, CompileRequest, Compiler, DependencyDomain, DependencyInput, PackageFiles,
    Project, ResolveOptions, TargetKind, TargetName, format_source,
};

// 这个示例需要清单中的 feature 声明，使用项目请求而非单文件请求。
const DEFAULT_FEATURE_GUIDE: (&str, usize, usize) = ("guide/package-build.md", 3, 3);
const SAME_PACKAGE_LIBRARY_GUIDE: (&str, usize, usize) = ("guide/package-build.md", 4, 5);
const PUBLIC_API_DOCS_LINT_GUIDE: (&str, usize, usize) = ("guide/package-build.md", 6, 6);
// 这个示例跨两个 path package，不能用同包多模块请求。
const LIBRARY_REEXPORT_GUIDE: (&str, usize, usize) = ("guide/package-build.md", 7, 9);
const MULTIPLE_BIN_GUIDE: (&str, usize, usize) = ("guide/package-build.md", 10, 11);
// 这个示例需要清单中的自定义测试入口和测试域。
const CUSTOM_HARNESS_GUIDE: (&str, usize, usize) = ("guide/testing.md", 4, 4);
const TEST_ONLY_HELPER_GUIDE: (&str, usize, usize) = ("guide/testing.md", 5, 5);

fn docs_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/gugu-frontend 必须位于仓库根下")
        .join("docs/src")
}

#[test]
fn cache_table_tracks_query_names_numbers_and_frontend_gir_schemas() {
    use gugu_base::query::QueryKind;
    use gugu_gir::{
        gir::BUILD_SCHEMA, mono::instantiate::INSTANCE_SCHEMA, mono::roots::ROOTS_SCHEMA,
    };
    use gugu_sema::semantics::{
        CHECKED_SCHEMA_VERSION, LOWER_SCHEMA, comptime::EARLY_SCHEMA_VERSION,
    };

    let page = fs::read_to_string(docs_root().join("internals/monomorphization-cache.md"))
        .expect("读取编译缓存章节");
    let section = page
        .split_once("{#query-registry}")
        .expect("缺少 query 注册表")
        .1
        .split("\n## ")
        .next()
        .unwrap();
    let rows: Vec<_> = section
        .lines()
        .filter_map(|line| {
            let mut cells = line.trim().strip_prefix('|')?.split('|').map(str::trim);
            let id = cells.next()?.parse::<u16>().ok()?;
            Some((
                id,
                cells.next().expect("query 名称"),
                cells.next().expect("query key"),
            ))
        })
        .collect();
    let kinds = QueryKind::all();
    assert_eq!(rows.len(), kinds.len(), "query 注册表行数");
    for (kind, (id, name, key)) in kinds.into_iter().zip(rows) {
        assert_eq!(id, kind as u16, "编号：{}", kind.name());
        assert_eq!(name, format!("`{}`", kind.name()), "query {id}");
        let schema = match kind {
            QueryKind::LowerHir => LOWER_SCHEMA,
            QueryKind::TypeCheck => CHECKED_SCHEMA_VERSION,
            QueryKind::EvaluateEarlyComptime => EARLY_SCHEMA_VERSION,
            QueryKind::BuildGenericGir => BUILD_SCHEMA,
            QueryKind::CollectMonoRoots => ROOTS_SCHEMA,
            QueryKind::InstantiateGir => INSTANCE_SCHEMA,
            _ => continue,
        };
        let actual = key.split_once("schema ").and_then(|(_, tail)| {
            tail.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u32>()
                .ok()
        });
        assert_eq!(actual, Some(schema), "{name} 的 key：{key}");
    }
}

fn read(relative: &str) -> Vec<Block> {
    let text = fs::read_to_string(docs_root().join(relative))
        .unwrap_or_else(|error| panic!("{relative} 必须可读: {error}"));
    blocks(&text)
}

fn check(relative: &str, range: RangeInclusive<usize>) {
    let all = read(relative);
    for block in all.iter().filter(|block| range.contains(&block.ordinal)) {
        let at = format!(
            "{relative} 第 {} 个围栏（第 {} 行）",
            block.ordinal, block.line
        );
        match &block.mode {
            Mode::Bench => check_bench(&at, block),
            Mode::Parse => {
                if let Err(error) = format_source("docs_example.gg", &block.code) {
                    panic!("{at} 语法错误: {error:?}");
                }
            }
            Mode::Gap(message) => {
                let output = compile_single(block);
                assert!(
                    !output.is_success(),
                    "{at} 已能编译：删除 gap 标注并把它当作普通示例检查"
                );
                assert!(
                    output
                        .diagnostics()
                        .items()
                        .iter()
                        .any(|item| item.message().contains(message.as_str())),
                    "{at} 的失败原因已变化（期望含 `{message}`）: {:?}",
                    output.diagnostics().items()
                );
            }
            Mode::Compile => match block.file.as_deref() {
                Some("main.gg") => run(
                    &at,
                    block,
                    &compile_package(&all, block, Compiler::compile_to_lir),
                ),
                Some(_) => {}
                None => run(&at, block, &compile_single(block)),
            },
        }
    }
}

fn check_bench(at: &str, block: &Block) {
    assert!(
        block.file.is_none() && block.output.is_none(),
        "{at} 的 bench 标注只用于无预期输出的单文件示例"
    );
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file_bench(
        "bench.gg",
        &block.code,
        TargetName::X86_64Linux,
    ));
    run(at, block, &output);
    let harness = Harness::new(&output);
    assert!(
        harness.names.values().any(|&(path, name)| {
            path == "__gugu_harness.gg" && name.starts_with("__gugu_bwrap_")
        }),
        "{at} 没有收集到 #[bench]"
    );
}

fn compile_single(block: &Block) -> Compilation {
    let mut source = block.code.clone();
    if !source.contains("fn main") {
        source.push_str("\nfn main() {}\n");
    }
    Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ))
}

pub(super) fn compile_overview_image() -> Compilation {
    let all = read("spec/overview.md");
    let main = all
        .iter()
        .find(|block| block.file.as_deref() == Some("main.gg"))
        .expect("概述示例必须包含 main.gg");
    compile_package(&all, main, Compiler::compile_full_for_test)
}

/// 与 `main.gg` 相邻的带标签块组成一个包，在临时目录中按项目 bin target 编译。
fn compile_package(
    all: &[Block],
    main: &Block,
    compile: fn(&Compiler, CompileRequest) -> Compilation,
) -> Compilation {
    let index = main.ordinal - 1;
    let start = (0..index)
        .rev()
        .take_while(|&at| all[at].file.is_some())
        .last()
        .unwrap_or(index);
    let end = (index..all.len())
        .take_while(|&at| all[at].file.is_some())
        .last()
        .unwrap_or(index);
    let root = tempfile::tempdir().expect("tempdir");
    let src = root.path().join("src");
    fs::create_dir(&src).expect("create src");
    fs::write(
        root.path().join("gugu.toml"),
        "[package]\nname = \"docs\"\nversion = \"0.0.0\"\n",
    )
    .expect("write manifest");
    for block in &all[start..=end] {
        let file = block.file.as_deref().expect("包内块都有文件标签");
        fs::write(src.join(file), &block.code).expect("write module");
    }
    let project = Project::discover(root.path()).expect("discover project");
    let package = project.current_package().expect("current package");
    let target = package
        .targets()
        .iter()
        .find(|target| target.kind() == TargetKind::Bin)
        .expect("bin target");
    compile(
        &Compiler::shared(),
        CompileRequest::project_target(
            package,
            target,
            "docs@0.0.0 (path+.)",
            TargetName::X86_64Linux,
            vec!["default".to_owned()],
            BTreeSet::new(),
        ),
    )
}

fn run(at: &str, block: &Block, output: &Compilation) {
    run_entry(at, "main.gg", block, output);
}

fn run_entry(at: &str, entry_suffix: &str, block: &Block, output: &Compilation) {
    assert!(
        output.is_success(),
        "{at} 编译失败: {:?}",
        output.diagnostics().items()
    );
    let Some(expected) = &block.output else {
        return;
    };
    let mut harness = Harness::new(output);
    harness.machine_hook = Some(capture);
    let entry = harness
        .names
        .values()
        .find(|(path, name)| {
            *name == "main" && path.ends_with(entry_suffix) && !path.starts_with("std/")
        })
        .map(|(path, _)| (*path).to_owned())
        .unwrap_or_else(|| panic!("{at} 缺少入口 {entry_suffix}::main"));
    harness.invoke(&entry, "main", &[], &mut vec![0; 262144]);
    let stdout: Vec<u8> = harness
        .calls
        .iter()
        .filter(|(fd, _)| *fd == 1)
        .flat_map(|(_, bytes)| bytes.iter().map(|byte| *byte as u8))
        .collect();
    assert_eq!(
        std::str::from_utf8(&stdout).unwrap_or_else(|error| panic!("{at} 输出无效: {error}")),
        expected.as_str(),
        "{at} 的输出与文档不符"
    );
}

fn compile_feature_guide(project: &Project, options: ResolveOptions) -> Compilation {
    let package = project.current_package().expect("feature 示例 package");
    let target = package
        .targets()
        .iter()
        .find(|target| target.kind() == TargetKind::Bin)
        .expect("feature 示例 bin");
    let graph = project
        .resolve_dependencies(options)
        .expect("解析示例 feature");
    let [root] = graph.packages.as_slice() else {
        panic!("feature 示例不含依赖");
    };
    let enabled = root
        .features
        .get(&DependencyDomain::Normal)
        .cloned()
        .unwrap_or_default();
    Compiler::shared().compile_to_lir(CompileRequest::project_target(
        package,
        target,
        root.id.to_string(),
        TargetName::X86_64Linux,
        enabled,
        BTreeSet::new(),
    ))
}

#[test]
fn guide_default_source_feature() {
    let page = fs::read_to_string(docs_root().join(DEFAULT_FEATURE_GUIDE.0)).unwrap();
    let section = page.split_once("{#default-source-feature}").unwrap().1;
    let section = section.split("\n## ").next().unwrap();
    let fenced = |open: &str| {
        section
            .rsplit_once(open)
            .and_then(|(_, rest)| rest.split_once("```"))
            .map(|(body, _)| body)
            .expect("feature 指南缺少围栏")
    };
    let manifest = fenced("```toml\n");
    let detailed = fenced("```text\n");
    let programs = blocks(section);
    let [example] = programs.as_slice() else {
        panic!("必须有一个 feature 示例");
    };
    let plain = example.output.as_deref().unwrap();
    assert_ne!(plain, detailed);

    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("src")).unwrap();
    fs::write(root.path().join("src/main.gg"), &example.code).unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        format!("[package]\nname = \"feature-report\"\n{manifest}"),
    )
    .unwrap();
    let project = Project::discover(root.path()).unwrap();
    let no_defaults = ResolveOptions {
        root_default_features: [("feature-report".to_owned(), false)].into(),
        ..ResolveOptions::default()
    };
    let explicit = ResolveOptions {
        root_features: [("feature-report".to_owned(), vec!["details".to_owned()])].into(),
        ..no_defaults.clone()
    };
    for (label, options, stdout) in [
        ("默认 feature", ResolveOptions::default(), detailed),
        ("关闭默认 feature", no_defaults, plain),
        ("显式启用 details", explicit, detailed),
    ] {
        let example = Block {
            output: Some(stdout.to_owned()),
            ..example.clone()
        };
        run(label, &example, &compile_feature_guide(&project, options));
    }
}

#[test]
fn guide_custom_test_harness() {
    let page = fs::read_to_string(docs_root().join(CUSTOM_HARNESS_GUIDE.0)).unwrap();
    let section = page.split_once("{#custom-test-harness}").unwrap().1;
    let section = section.split("\n## ").next().unwrap();
    let manifest = section
        .split_once("```toml\n")
        .and_then(|(_, rest)| rest.split_once("```"))
        .map(|(body, _)| body)
        .expect("自定义测试指南缺少清单围栏");
    let programs = blocks(section);
    let [example] = programs.as_slice() else {
        panic!("必须有一个自定义测试入口示例");
    };
    assert!(example.output.is_some(), "示例需校验输出");

    let root = tempfile::tempdir().unwrap();
    let check_dir = root.path().join("checks");
    fs::create_dir(&check_dir).unwrap();
    fs::write(check_dir.join("main.gg"), &example.code).unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        format!("[package]\nname = \"smoke-demo\"\n{manifest}"),
    )
    .unwrap();
    let project = Project::discover(root.path()).unwrap();
    let package = project.current_package().unwrap();
    let [target] = package.targets() else {
        panic!("必须只有文档指定的测试目标");
    };
    assert_eq!(target.kind(), TargetKind::Test);
    assert_eq!(target.name(), "smoke");
    assert!(!target.harness());
    let request = CompileRequest::project_target(
        package,
        target,
        "smoke-demo",
        TargetName::X86_64Linux,
        vec![],
        BTreeSet::new(),
    )
    .with_test_domain();
    run(
        "自定义测试入口",
        example,
        &Compiler::shared().compile_to_lir(request),
    );
}

#[test]
fn guide_test_only_helper() {
    let (file, start, end) = TEST_ONLY_HELPER_GUIDE;
    let programs = read(file);
    let [example] = &programs[start - 1..end] else {
        panic!("测试辅助函数指南必须有一个源码块");
    };
    run("普通构建", example, &compile_single(example));

    let compiler = Compiler::shared();
    let target = TargetName::X86_64Linux;
    let tested = compiler.compile_to_lir(CompileRequest::single_file_test(
        "lib.gg",
        &example.code,
        target,
    ));
    run("测试构建", example, &tested);
    let mut harness = Harness::new(&tested);
    assert!(
        harness
            .invoke("lib.gg", "counts_remaining_stock", &[], &mut vec![0; 65536])
            .is_empty()
    );

    let ordinary_call = compiler.compile_to_lir(CompileRequest::single_file(
        "lib.gg",
        format!("{}\nfn main() {{ _ = sample_counts() }}\n", example.code),
        target,
    ));
    assert!(!ordinary_call.is_success());
    assert!(
        ordinary_call
            .diagnostics()
            .items()
            .iter()
            .any(|item| item.message().contains("sample_counts")),
        "{:?}",
        ordinary_call.diagnostics().items()
    );
}

#[test]
fn guide_same_package_library() {
    let (file, start, end) = SAME_PACKAGE_LIBRARY_GUIDE;
    check(file, start..=end);
}

#[test]
fn guide_public_api_docs_lint() {
    let (file, start, end) = PUBLIC_API_DOCS_LINT_GUIDE;
    check(file, start..=end);
}

#[test]
fn guide_library_reexport() {
    let (file, start, end) = LIBRARY_REEXPORT_GUIDE;
    let programs = read(file);
    let [rates, lib, main] = &programs[start - 1..end] else {
        panic!("库入口指南必须有三个源码块");
    };
    assert_eq!(rates.file.as_deref(), Some("rates.gg"));
    assert_eq!(lib.file.as_deref(), Some("lib.gg"));
    assert_eq!(main.file.as_deref(), Some("main.gg"));
    assert!(main.output.is_some(), "示例需校验输出");

    let root = tempfile::tempdir().unwrap();
    let parcels = root.path().join("parcels");
    let counter = root.path().join("counter");
    fs::create_dir_all(parcels.join("src")).unwrap();
    fs::create_dir_all(counter.join("src")).unwrap();
    fs::write(parcels.join("src/rates.gg"), &rates.code).unwrap();
    fs::write(parcels.join("src/lib.gg"), &lib.code).unwrap();
    fs::write(counter.join("src/main.gg"), &main.code).unwrap();
    fs::write(
        parcels.join("gugu.toml"),
        "[package]\nname = \"parcels\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    fs::write(
        counter.join("gugu.toml"),
        "[package]\nname = \"counter\"\nversion = \"0.0.0\"\n[dependencies]\nparcels = { path = \"../parcels\" }\n",
    )
    .unwrap();

    let project = Project::discover(&counter).unwrap();
    let package = project.current_package().unwrap();
    let [target] = package.targets() else {
        panic!("调用方必须只有一个可执行目标");
    };
    assert_eq!(target.kind(), TargetKind::Bin);
    let lock = project
        .resolve_dependencies(ResolveOptions::default())
        .unwrap();
    let app = lock
        .packages
        .iter()
        .find(|item| item.id.name() == "counter")
        .unwrap();
    let [dependency] = app.dependencies.as_slice() else {
        panic!("调用方必须只有一个本地依赖");
    };
    assert_eq!(dependency.alias, "parcels");
    let input = DependencyInput::new(
        dependency.package.clone(),
        PackageFiles::from_directory(&parcels).unwrap(),
    );
    let request = CompileRequest::project_target(
        package,
        target,
        app.id.to_string(),
        TargetName::X86_64Linux,
        Vec::new(),
        BTreeSet::from([dependency.alias.clone()]),
    )
    .with_dependencies(&lock, &[input]);
    run(
        "库入口再导出",
        main,
        &Compiler::shared().compile_to_lir(request),
    );
}

#[test]
fn guide_default_run_distinguishes_the_two_discovered_bins() {
    let (file, start, end) = MULTIPLE_BIN_GUIDE;
    let page = fs::read_to_string(docs_root().join(file)).unwrap();
    let (_, section) = page.split_once("{#multiple-bin-default}").unwrap();
    let section = section.split("\n## ").next().unwrap();
    let (_, config) = section.split_once("```toml\n").unwrap();
    let (config, _) = config.split_once("```").unwrap();
    let programs = blocks(&page);
    let [daily, archive] = &programs[start - 1..end] else {
        panic!("默认入口指南必须有两个源码块");
    };
    let inputs = [
        ("daily", "src/bin/daily.gg", daily),
        ("archive", "src/bin/archive/main.gg", archive),
    ];

    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("src/bin/archive")).unwrap();
    fs::write(
        root.path().join("gugu.toml"),
        format!("[package]\nname = \"dispatch-desk\"\n{config}"),
    )
    .unwrap();
    for (_, path, example) in &inputs {
        fs::write(root.path().join(path), &example.code).unwrap();
    }
    let project = Project::discover(root.path()).unwrap();
    let package = project.current_package().unwrap();
    assert_eq!(package.default_run(), Some("daily"));
    let lock = project
        .resolve_dependencies(ResolveOptions::default())
        .unwrap();
    let [entry] = lock.packages.as_slice() else {
        panic!("默认入口指南不含依赖");
    };
    assert_eq!(package.targets().len(), 2);
    for (name, path, example) in inputs {
        assert!(example.output.is_some(), "两个入口都必须核验输出");
        let target = package
            .targets()
            .iter()
            .find(|target| target.name() == name && target.kind() == TargetKind::Bin)
            .expect("自动发现命名 bin");
        assert_eq!(target.entry(), root.path().join(path));
        let request = CompileRequest::project_target(
            package,
            target,
            entry.id.to_string(),
            TargetName::X86_64Linux,
            Vec::new(),
            BTreeSet::new(),
        );
        run_entry(
            name,
            path,
            example,
            &Compiler::shared().compile_to_lir(request),
        );
    }
}

macro_rules! doc_example_groups {
    ($(
        $group:ident {
            $($file:literal: $start:literal ..= $end:literal;)*
        }
    )*) => {
        const REGISTERED: &[(&str, usize, usize)] = &[
            $($(($file, $start, $end),)*)*
            DEFAULT_FEATURE_GUIDE,
            SAME_PACKAGE_LIBRARY_GUIDE,
            PUBLIC_API_DOCS_LINT_GUIDE,
            LIBRARY_REEXPORT_GUIDE,
            MULTIPLE_BIN_GUIDE,
            CUSTOM_HARNESS_GUIDE,
            TEST_ONLY_HELPER_GUIDE,
        ];
        $(
            #[test]
            fn $group() {
                $(check($file, $start..=$end);)*
            }
        )*
    };
}

// 按组在单进程内复用 `Compiler::shared()` 与已解码内建前缀，避免每 1–2 个文档块起一个独立进程；
// 同时保持每组编译量在 2–4 个块以内，使每组稳定落在默认 3 秒单测上限内。
doc_example_groups! {
    guide_comptime_macros {
        "guide/comptime-macros.md": 1..=3;
    }
    guide_concurrency_1 {
        "guide/concurrency.md": 1..=2;
    }
    guide_concurrency_2 {
        "guide/concurrency.md": 3..=4;
    }
    guide_ffi_and_testing {
        "guide/ffi-unsafe.md": 1..=2;
        "guide/testing.md": 1..=1;
    }
    guide_doctest {
        "guide/testing.md": 2..=2;
    }
    guide_benchmarks {
        "guide/testing.md": 3..=3;
    }
    guide_getting_started {
        "guide/getting-started.md": 1..=3;
    }
    guide_program_arguments {
        "guide/getting-started.md": 4..=4;
    }
    guide_read_small_text_file {
        "guide/getting-started.md": 5..=5;
    }
    guide_option_match {
        "guide/getting-started.md": 6..=6;
    }
    guide_local_try_result {
        "guide/getting-started.md": 7..=7;
    }
    guide_app_environment_setting {
        "guide/getting-started.md": 8..=8;
    }
    guide_must_use_returns {
        "guide/getting-started.md": 9..=9;
    }
    guide_format_report_columns {
        "guide/getting-started.md": 10..=10;
    }
    guide_grapheme_preview {
        "guide/getting-started.md": 11..=11;
    }
    guide_adapt_result_errors {
        "guide/getting-started.md": 12..=12;
    }
    guide_prioritize_match_arms {
        "guide/getting-started.md": 13..=13;
    }
    guide_defer_cleanup_boundaries {
        "guide/getting-started.md": 14..=14;
    }
    guide_open_native_path_argument {
        "guide/getting-started.md": 15..=15;
    }
    guide_display_and_debug {
        "guide/getting-started.md": 16..=16;
    }
    guide_nfc_label_lookup {
        "guide/getting-started.md": 17..=17;
    }
    guide_optional_preset_transpose {
        "guide/getting-started.md": 18..=18;
    }
    guide_separate_data_and_notices {
        "guide/getting-started.md": 19..=19;
    }
    guide_invoice_callback {
        "guide/getting-started.md": 20..=20;
    }
    guide_bounded_batch_count {
        "guide/getting-started.md": 21..=21;
    }
    guide_split_setting_once {
        "guide/getting-started.md": 22..=22;
    }
    guide_observe_result_error {
        "guide/getting-started.md": 23..=23;
    }
    guide_count_sample_changes {
        "guide/getting-started.md": 24..=24;
    }
    guide_separate_ticket_counters {
        "guide/getting-started.md": 25..=25;
    }
    guide_summarize_lap_slices {
        "guide/getting-started.md": 26..=26;
    }
    guide_fixed_width_byte_bit_order {
        "guide/getting-started.md": 27..=27;
    }
    guide_choose_case_comparison {
        "guide/getting-started.md": 28..=28;
    }
    guide_fma_calibration {
        "guide/getting-started.md": 29..=29;
    }
    guide_raw_display_templates {
        "guide/getting-started.md": 30..=30;
    }
    guide_tile_negative_coordinates {
        "guide/getting-started.md": 31..=31;
    }
    guide_dispatch_or_pattern {
        "guide/getting-started.md": 32..=32;
    }
    guide_sum_variable_room_seats {
        "guide/getting-started.md": 33..=33;
    }
    guide_normalize_device_numbers {
        "guide/getting-started.md": 34..=34;
    }
    guide_classify_pickup_hours {
        "guide/getting-started.md": 35..=35;
    }
    guide_target_api_docs {
        "guide/deployment.md": 1..=1;
    }
    guide_optimization_modes {
        "guide/deployment.md": 2..=2;
    }
    guide_package_example_target {
        "guide/package-build.md": 1..=1;
    }
    guide_feature_gated_bin {
        "guide/package-build.md": 2..=2;
    }
    guide_values_handles {
        "guide/values-handles.md": 1..=4;
    }
    guide_bounded_heap {
        "guide/values-handles.md": 5..=5;
    }
    guide_ordered_chapter_neighbors {
        "guide/values-handles.md": 6..=6;
    }
    guide_snapshot_referent_values {
        "guide/values-handles.md": 7..=7;
    }
    guide_tuple_inventory_summary {
        "guide/values-handles.md": 8..=8;
    }
    guide_method_receiver_copy {
        "guide/values-handles.md": 9..=9;
    }
    guide_count_arrivals_by_window {
        "guide/values-handles.md": 10..=10;
    }
    guide_separate_route_and_stop_ids {
        "guide/values-handles.md": 11..=11;
    }
    guide_stock_field_evaluation_order {
        "guide/values-handles.md": 12..=12;
    }
    guide_compare_check_in_sets {
        "guide/values-handles.md": 13..=13;
    }
    reference_cheatsheet {
        "reference/syntax-cheatsheet.md": 1..=3;
    }
    reference_standard_library {
        "reference/stdlib-api.md": 1..=3;
    }
    reference_types_and_traits {
        "reference/types-traits.md": 1..=3;
    }
    spec_comptime_1 {
        "spec/comptime.md": 1..=3;
    }
    spec_comptime_2_and_concurrency {
        "spec/comptime.md": 4..=5;
        "spec/concurrency.md": 1..=1;
    }
    spec_declarations_and_expressions_1 {
        "spec/declarations.md": 1..=4;
        "spec/expressions.md": 1..=4;
    }
    spec_expressions_2 {
        "spec/expressions.md": 5..=8;
    }
    spec_functions {
        "spec/functions.md": 1..=3;
    }
    spec_lexical {
        "spec/lexical.md": 1..=3;
    }
    spec_overview {
        "spec/overview.md": 1..=2;
    }
    spec_passing_1 {
        "spec/passing.md": 1..=3;
    }
    spec_passing_2_and_patterns {
        "spec/passing.md": 4..=5;
        "spec/patterns.md": 1..=3;
    }
    spec_platform_and_program_model {
        "spec/platform-abi.md": 1..=1;
        "spec/program-model.md": 1..=2;
    }
    spec_stdlib_testing_and_unsafe {
        "spec/standard-library.md": 1..=1;
        "spec/testing.md": 1..=1;
        "spec/unsafe.md": 1..=1;
    }
    spec_traits_1 {
        "spec/traits.md": 1..=4;
    }
    spec_traits_2 {
        "spec/traits.md": 5..=8;
    }
    spec_types {
        "spec/types.md": 1..=5;
    }
    parse_only_pages {
        "internals/comptime-analysis.md": 1..=1;
        "spec/memory.md": 1..=1;
    }
}

fn markdown_files(directory: &std::path::Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("docs 目录可读") {
        let path = entry.expect("目录项").path();
        if path.is_dir() {
            markdown_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "md") {
            files.push(path);
        }
    }
}

#[test]
fn registry_covers_every_block() {
    let root = docs_root();
    let mut files = Vec::new();
    markdown_files(&root, &mut files);
    let mut missing = Vec::new();
    for path in files {
        let relative = path
            .strip_prefix(&root)
            .expect("docs 内路径")
            .to_string_lossy()
            .replace('\\', "/");
        let count = read(&relative).len();
        let mut next = 1;
        for &(_, start, end) in REGISTERED.iter().filter(|(file, ..)| *file == relative) {
            assert_eq!(start, next, "{relative} 的登记区间必须从 {next} 连续开始");
            next = end + 1;
        }
        if next != count + 1 {
            missing.push(format!(
                "{relative}: 已登记 {} / 共 {count} 个围栏",
                next - 1
            ));
        }
    }
    assert!(missing.is_empty(), "docs 围栏未完整登记: {missing:#?}");
}
