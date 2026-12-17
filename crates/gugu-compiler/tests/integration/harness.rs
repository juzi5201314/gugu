use gugu_compiler::{
    ActionKind, ActionStatus, CompileRequest, Compiler, EMBEDDED_ARTIFACTS, TargetName,
};

fn compile_to_lir(request: CompileRequest) -> gugu_compiler::Compilation {
    Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_to_lir(request)
}

fn generated(output: &gugu_compiler::Compilation, marker: &str) -> String {
    output
        .source_map()
        .snapshots()
        .iter()
        .find(|snapshot| snapshot.logical_path().contains(marker))
        .map(|snapshot| snapshot.content().to_owned())
        .unwrap_or_else(|| panic!("缺少生成模块 `{marker}`"))
}

fn names_table(manifest: &str) -> Vec<String> {
    manifest
        .split("pub fn __gugu_test_name")
        .nth(1)
        .expect("缺少 __gugu_test_name 表")
        .split("pub fn __gugu_test_flags")
        .next()
        .expect("缺少 __gugu_test_flags 表")
        .lines()
        .filter(|line| line.contains("=>") && line.contains('"'))
        .filter(|line| !line.trim_start().starts_with('_'))
        .map(|line| {
            line.split('"')
                .nth(1)
                .expect("name 表项缺少字符串")
                .to_owned()
        })
        .collect()
}

#[test]
fn test_domain_collects_sorts_and_wires_runner() {
    let output = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_full_for_test(
        CompileRequest::single_file_test(
            "main.gg",
            include_str!("../fixtures/harness_tests.gg"),
            TargetName::X86_64Linux,
        ),
    );
    assert!(output.is_success(), "{:?}", output.diagnostics().items());

    let manifest = generated(&output, "__gugu_harness");
    // 按身份排序的收集表：非 doctest 用例在 doctest 前缀项之前按字典序稳定。
    let names = names_table(&manifest);
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted, "测试表必须按身份排序");
    assert!(names.iter().any(|n| n == "main.aardvark_panics_eq"));
    assert!(names.iter().any(|n| n == "main.cfg_test_only"));
    assert!(names.iter().any(|n| n == "main.mid_panics"));
    assert!(names.iter().any(|n| n == "main.result_ok"));
    assert!(names.iter().any(|n| n == "main.zulu"));
    assert!(names.iter().any(|n| n == "main.alpha_ignored"));
    assert!(names.iter().any(|n| n.starts_with("doctest:")));
    // flags 位：ignore=1、should_panic=2、expect=4、anchor=8。
    assert!(manifest.contains("__gugu_test_flags"));
    assert!(manifest.contains("__gugu_test_expect"));
    assert!(manifest.contains("Join[Option[&string]]"));
    assert!(manifest.contains("Some(&detail)"));
    assert!(!manifest.contains("__report_test_err"));
    assert!(manifest.contains("__run_tests"));
    assert!(!manifest.contains("+ __run_bench("));

    // doctest 模块生成：gugu 围栏包装为测试，独立程序直接使用自身的 main。
    let doctest = generated(&output, "__gugu_doctest_");
    assert!(doctest.contains("fn __gugu_dt_case"), "{doctest}");

    // LIR 真实编译：生成的用例表、spawn 调度与 panic 边界进入最终世界。
    let lir = output.dump_lir().expect("成功编译必须有 LIR");
    for marker in [
        "__gugu_test_spawn",
        "__gugu_test_name",
        "__gugu_test_flags",
        "__gugu_test_expect",
        "__gugu_test_origin",
        "join_panic",
        "__gugu_dt_case",
    ] {
        assert!(lir.contains(marker), "LIR 缺少 `{marker}`");
    }
    assert!(output.image_plan().is_some());
}

#[test]
fn doctests_collect_module_and_item_fences_without_compiling_illustrations() {
    let request = CompileRequest::single_file_test(
        "main.gg",
        include_str!("../fixtures/harness_doc_fences.gg"),
        TargetName::X86_64Linux,
    );
    let output = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_sema_for_test(request);
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let manifest = generated(&output, "__gugu_harness");
    let origin = manifest
        .split("pub fn __gugu_test_origin")
        .nth(1)
        .unwrap()
        .split("pub fn __gugu_test_expect")
        .next()
        .unwrap();
    for (index, line) in [27, 2, 30, 9].into_iter().enumerate() {
        assert!(
            origin.contains(&format!(r#"{index} => "main.gg:{line}:1","#)),
            "{origin}"
        );
    }
    assert_eq!(
        names_table(&manifest),
        [
            "doctest:main:27:2",
            "doctest:main:2:0",
            "doctest:main:30:3",
            "doctest:main:9:1",
        ]
    );
}

#[test]
fn doctest_programs_use_their_real_main_and_the_test_result_adapter() {
    let request = CompileRequest::single_file_test(
        "main.gg",
        include_str!("../fixtures/harness_doc_main.gg"),
        TargetName::X86_64Linux,
    );
    let output = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_sema_for_test(request);
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(
        !output
            .diagnostics()
            .items()
            .iter()
            .any(|diag| diag.code().to_string() == "E0064")
    );
    let manifest = generated(&output, "__gugu_harness");
    assert_eq!(
        names_table(&manifest),
        ["doctest:main:10:1", "doctest:main:15:2", "doctest:main:4:0"]
    );
    let snippet = generated(&output, "__gugu_doctest_0");
    assert!(snippet.contains("fn __gugu_dt_case()"));
    assert!(snippet.contains(r#"let text = "fn main()""#));
    assert!(manifest.contains("use __gugu_doctest_1.{main as __gugu_t_0}"));
    assert!(manifest.contains("match __gugu_t_0()"));
    assert!(manifest.contains("use __gugu_doctest_2.{main as __gugu_t_1}"));
    assert!(generated(&output, "__gugu_doctest_2").contains("fn call_main() = main()"));
}

#[test]
fn module_cfg_gates_both_documentation_and_inner_doctests() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let source = include_str!("../fixtures/harness_doc_cfg_module.gg");
    for (target, item_count) in [
        (TargetName::X86_64Linux, Some(1)),
        (TargetName::X86_64Windows, None),
        (TargetName::Aarch64Linux, Some(0)),
    ] {
        let request = CompileRequest::single_file_test("lib.gg", source, target);
        let output = compiler.compile_sema_for_test(request);
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        let modules = &output.docs().expect("缺少文档").modules;
        let names = names_table(&generated(&output, "__gugu_harness"));
        if let Some(count) = item_count {
            assert_eq!(modules.len(), 1);
            assert_eq!(modules[0].path, "lib");
            assert_eq!(modules[0].items.len(), count);
            assert_eq!(names, ["doctest:lib:2:0"]);
        } else {
            assert!(modules.is_empty(), "{modules:?}");
            assert!(names.is_empty(), "{names:?}");
        }
    }
}

#[test]
fn doctests_import_active_reexports_without_shadowing_program_bindings() {
    let request = CompileRequest::single_file_test(
        "main.gg",
        include_str!("../fixtures/harness_doc_reexports.gg"),
        TargetName::X86_64Linux,
    );
    let output = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_sema_for_test(request);
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert_eq!(names_table(&generated(&output, "__gugu_harness")).len(), 3);
    for index in 0..3 {
        let source = generated(&output, &format!("__gugu_doctest_{index}"));
        let imports = source
            .lines()
            .find_map(|line| line.strip_prefix("use main.{")?.strip_suffix('}'))
            .unwrap();
        let expected = if index == 2 {
            "checks, test"
        } else {
            "verify, same, checks, test"
        };
        assert_eq!(imports, expected, "{source}");
    }
}

#[test]
fn doctests_collect_enabled_use_members_once_in_source_order() {
    let request = CompileRequest::single_file_test(
        "main.gg",
        include_str!("../fixtures/harness_doc_use_members.gg"),
        TargetName::X86_64Linux,
    );
    let output = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_sema_for_test(request);
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert_eq!(
        names_table(&generated(&output, "__gugu_harness")),
        [
            "doctest:main:11:1",
            "doctest:main:15:2",
            "doctest:main:24:3",
            "doctest:main:4:0",
        ]
    );
}

#[test]
fn doctest_member_collection_preserves_source_order_and_skips_disabled_members() {
    let request = CompileRequest::single_file_test(
        "main.gg",
        include_str!("../fixtures/harness_doc_members.gg"),
        TargetName::X86_64Linux,
    );
    let output = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_sema_for_test(request);
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert_eq!(
        names_table(&generated(&output, "__gugu_harness")),
        [
            "doctest:main:18:1",
            "doctest:main:31:2",
            "doctest:main:39:3",
            "doctest:main:46:4",
            "doctest:main:57:5",
            "doctest:main:5:0",
        ]
    );
}

#[test]
fn generated_cases_use_their_own_attributes_signature_and_docs() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let tests = compiler.compile_sema_for_test(CompileRequest::single_file_test(
        "main.gg",
        include_str!("../fixtures/harness_generated.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(tests.is_success(), "{:?}", tests.diagnostics().items());
    let manifest = generated(&tests, "__gugu_harness");
    assert_eq!(
        names_table(&manifest),
        [
            "doctest:main:2:0",
            "main.generated",
            "main.matched",
            "main.ordinary",
            "main.skipped",
        ]
    );
    assert!(manifest.contains("match __gugu_t_1()"));
    assert!(manifest.contains(r#"2 => "茶\n水","#));
    assert!(manifest.contains("4 => uint(9),"));
    assert!(manifest.contains(r#"4 => "main.gg:2:1","#));
    assert!(generated(&tests, "__gugu_doctest_0").contains("twice(2)"));
    let sources = tests.source_map();
    let doctest = sources.file_id("__gugu_doctest_0").unwrap();
    let expansion = sources
        .expansions()
        .iter()
        .find(|record| record.generated_source() == doctest)
        .unwrap();
    assert_eq!(expansion.parent(), expansion.macro_call().expansion());
    assert_eq!(expansion.macro_call().line(), 2);
    let bench = compiler.compile_sema_for_test(CompileRequest::single_file_bench(
        "main.gg",
        include_str!("../fixtures/harness_generated_bench.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(bench.is_success(), "{:?}", bench.diagnostics().items());
    assert!(generated(&bench, "__gugu_harness").contains(r#"0 => "main.generated","#));
}

#[test]
fn bench_domain_collects_benches() {
    let output = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS).compile_full_for_test(
        CompileRequest::single_file_bench(
            "bench.gg",
            include_str!("../fixtures/harness_bench.gg"),
            TargetName::X86_64Linux,
        ),
    );
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let manifest = generated(&output, "__gugu_harness");
    assert!(manifest.contains("__gugu_bwrap_0"));
    assert!(manifest.contains("__gugu_bwrap_1"));
    assert!(manifest.contains("__bench_run"));
    assert!(manifest.contains("__gugu_bench_spawn"));
    assert!(manifest.contains("let failed = __run_bench("));
    assert!(!manifest.contains("let failed = __run_tests("));
    // bench 域不生成 doctest 模块：fixture 带 gugu 围栏时 `#[test]` 项会被裁除，
    // manifest 继续引用它们就会构建失败（回归）。
    assert!(
        !output
            .source_map()
            .snapshots()
            .iter()
            .any(|snapshot| snapshot.logical_path().contains("__gugu_doctest")),
        "bench 域不得生成 __gugu_doctest_ 模块"
    );
    assert!(output.dump_lir().is_some());
    assert!(output.image_plan().is_some());
}

#[test]
fn project_targets_use_the_requested_harness_domain() {
    use gugu_compiler::{Package, Target, TargetKind};

    let directory =
        std::env::temp_dir().join(format!("gugu-harness-domains-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let root = directory.as_path();
    let entry = root.join("lib.gg");
    std::fs::write(&entry, include_str!("../fixtures/harness_library.gg")).unwrap();
    let package = Package::new(
        root.to_path_buf(),
        root.join("gugu.toml"),
        None,
        "library".to_owned(),
        "0.1.0".to_owned(),
        vec![],
        vec![],
    );
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    for (kind, test) in [
        (TargetKind::Lib, true),
        (TargetKind::Lib, false),
        (TargetKind::Test, false),
        (TargetKind::Bench, false),
    ] {
        let target = Target::new(
            kind,
            "library".to_owned(),
            entry.clone(),
            root.to_path_buf(),
            vec![],
            true,
        );
        let request = CompileRequest::project_target(
            &package,
            &target,
            "library",
            TargetName::X86_64Linux,
            vec![],
            Default::default(),
        );
        let request = if test {
            request.with_test_domain()
        } else {
            request.with_bench_domain()
        };
        let output = compiler.compile_sema_for_test(request);
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        let manifest = generated(&output, "__gugu_harness");
        assert_eq!(manifest.contains("library_test as"), test);
        assert_eq!(manifest.contains("library_bench as"), !test);
        assert_eq!(manifest.contains("let failed = __run_tests("), test);
        assert_eq!(manifest.contains("let failed = __run_bench("), !test);
    }
    std::fs::remove_dir_all(directory).unwrap();
}

fn write_custom_bench_package(root: &std::path::Path) {
    use std::fs;
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("driver")).unwrap();
    fs::write(
        root.join("gugu.toml"),
        concat!(
            "[package]\nname = \"suite\"\n[features]\nlocal = []\nnested = []\n",
            "[[bench]]\nname = \"custom\"\npath = \"driver.gg\"\nharness = false\n"
        ),
    )
    .unwrap();
    fs::write(
        root.join("src/lib.gg"),
        include_str!("../fixtures/harness_library.gg"),
    )
    .unwrap();
    fs::write(
        root.join("driver.gg"),
        include_str!("../fixtures/harness_custom_bench.gg"),
    )
    .unwrap();
    fs::write(
        root.join("driver/helper.gg"),
        include_str!("../fixtures/harness_custom_helper.gg"),
    )
    .unwrap();
}

#[test]
fn custom_bench_rejects_only_active_cases_owned_by_the_selected_target() {
    use gugu_compiler::{DiagnosticCode, Project, TargetKind};
    use std::path::Path;
    let temp = tempfile::tempdir().unwrap();
    write_custom_bench_package(temp.path());
    let project = Project::discover(temp.path()).unwrap();
    let package = project.current_package().unwrap();
    let target = package
        .targets()
        .iter()
        .find(|target| target.kind() == TargetKind::Bench)
        .unwrap();
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let compile = |features| {
        compiler.compile_sema_for_test(CompileRequest::project_target(
            package,
            target,
            "suite",
            TargetName::X86_64Linux,
            features,
            Default::default(),
        ))
    };
    let output = compile(vec![]);
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(output.source_map().file_id("src/lib.gg").is_some());
    assert!(output.source_map().file_id("__gugu_harness.gg").is_none());
    for (feature, file) in [("local", "driver.gg"), ("nested", "driver/helper.gg")] {
        let output = compile(vec![feature.to_owned()]);
        let errors = output
            .diagnostics()
            .items()
            .iter()
            .filter(|d| d.code() == DiagnosticCode::LexInvalidAttributeArg)
            .map(|d| d.span().expect("bench 标记应有来源").path())
            .collect::<Vec<_>>();
        assert_eq!(
            errors,
            [Path::new(file)],
            "{:?}",
            output.diagnostics().items()
        );
    }
}

#[test]
fn test_targets_collect_only_their_own_cases() {
    use gugu_compiler::{Project, TargetKind};
    let directory =
        std::env::temp_dir().join(format!("gugu-isolated-harness-{}", std::process::id()));
    let root = directory.as_path();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(
        root.join("gugu.toml"),
        "[package]\nname = \"suite\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    for (name, source) in [
        ("basic", include_str!("../fixtures/harness_basic.gg")),
        ("failing", include_str!("../fixtures/harness_failing.gg")),
    ] {
        std::fs::write(root.join(format!("tests/{name}.gg")), source).unwrap();
    }
    std::fs::create_dir_all(root.join("tests/nested")).unwrap();
    for name in ["main", "helper"] {
        std::fs::write(
            root.join(format!("tests/nested/{name}.gg")),
            include_str!("../fixtures/harness_failing.gg"),
        )
        .unwrap();
    }
    let project = Project::discover(root).unwrap();
    let package = project.current_package().unwrap();
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    for target in package
        .targets()
        .iter()
        .filter(|target| target.kind() == TargetKind::Test)
    {
        let output = compiler.compile_sema_for_test(CompileRequest::project_target(
            package,
            target,
            "suite",
            TargetName::X86_64Windows,
            vec![],
            Default::default(),
        ));
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        let names = names_table(&generated(&output, "__gugu_harness"));
        let expected = match target.name() {
            "basic" => vec!["basic.adds", "basic.panics", "basic.skipped"],
            "failing" => vec!["failing.fails"],
            "nested" => vec!["nested.helper.fails", "nested.main.fails"],
            name => panic!("意外 target：{name}"),
        };
        assert_eq!(names, expected, "{}", target.name());
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn non_test_domain_drops_marked_items() {
    // 非测试构建中 #[test]/#[bench] 项按 cfg 规则裁除：不收集、不生成 manifest。
    let output = compile_to_lir(CompileRequest::single_file(
        "main.gg",
        "fn main() {}\n#[test]\nfn skipped() { panic(\"x\") }\n#[bench]\nfn b() {}\n",
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(
        !output
            .source_map()
            .snapshots()
            .iter()
            .any(|snapshot| snapshot.logical_path().contains("__gugu_")),
        "非 harness 域不得生成 __gugu_ 模块"
    );
    let stages = output.action_graph().nodes();
    let build_ir = stages
        .iter()
        .position(|stage| stage.kind() == ActionKind::BuildIr)
        .expect("action graph 必须登记 BuildIr");
    assert_eq!(stages[build_ir].status(), ActionStatus::Complete);
    assert!(
        stages[build_ir + 1..]
            .iter()
            .all(|stage| stage.status() == ActionStatus::Skipped)
    );
    assert!(output.image_plan().is_none());
    assert!(output.action_key().is_none());
}

#[test]
fn harness_invalid_markers_and_signatures_fail_compile() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);

    let bad_test = compiler.compile_sema_for_test(CompileRequest::single_file_test(
        "main.gg",
        "#[test]\nfn bad(arg: int) {}\n",
        TargetName::X86_64Linux,
    ));
    assert!(!bad_test.is_success());
    let text = format!("{:?}", bad_test.diagnostics().items());
    assert!(text.contains("无参数"), "{text}");

    let dup = compiler.compile_sema_for_test(CompileRequest::single_file_test(
        "main.gg",
        "#[test]\nfn dup() {}\n#[test]\nfn dup() {}\n",
        TargetName::X86_64Linux,
    ));
    assert!(!dup.is_success());
    let text = format!("{:?}", dup.diagnostics().items());
    assert!(text.contains("重复的测试/benchmark 身份"), "{text}");

    let non_fn = compiler.compile_sema_for_test(CompileRequest::single_file_test(
        "main.gg",
        "#[test]\nstruct Marker { x: int }\n",
        TargetName::X86_64Linux,
    ));
    assert!(!non_fn.is_success());

    let bad_bench = compiler.compile_sema_for_test(CompileRequest::single_file_bench(
        "bench.gg",
        "#[bench]\nfn bad() {}\n",
        TargetName::X86_64Linux,
    ));
    assert!(!bad_bench.is_success());
    let text = format!("{:?}", bad_bench.diagnostics().items());
    assert!(text.contains("#[bench] 签名"), "{text}");
}
