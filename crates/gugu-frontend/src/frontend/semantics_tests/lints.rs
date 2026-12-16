use crate::{CompileRequest, Compiler, Diagnostic, Severity, TargetName};

fn diagnostics(source: &str) -> Vec<Diagnostic> {
    Compiler::shared()
        .compile_sema_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ))
        .diagnostics()
        .items()
        .to_vec()
}

#[test]
fn deferred_lints_report_each_source_occurrence_once() {
    use crate::DiagnosticCode::{NonSnakeCase, Unused, UnusedMustUse};

    let source = include_str!("../fixtures/deferred_lints.gg");
    let mut sites: Vec<_> = diagnostics(source)
        .iter()
        .map(|diagnostic| {
            assert_eq!(diagnostic.severity(), Severity::Warning);
            let span = diagnostic.span().expect("定位原始绑定或丢弃表达式");
            (span.line(), span.column(), diagnostic.code())
        })
        .collect();
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            (9, 9, UnusedMustUse),
            (10, 9, UnusedMustUse),
            (11, 17, UnusedMustUse),
            (12, 13, Unused),
            (12, 13, NonSnakeCase),
            (18, 9, UnusedMustUse),
            (19, 13, Unused),
            (19, 13, NonSnakeCase),
        ]
    );
}

#[test]
fn must_use_requires_an_actual_value_not_an_abstract_parameter() {
    let declarations = diagnostics(include_str!("../fixtures/abstract_must_use.gg"));
    assert!(declarations.is_empty(), "{declarations:?}");

    let source = include_str!("../fixtures/abstract_must_use_discard.gg");
    let discarded = diagnostics(source);
    let mut sites = discarded
        .iter()
        .map(|diagnostic| {
            assert_eq!(diagnostic.code(), crate::DiagnosticCode::UnusedMustUse);
            assert_eq!(diagnostic.severity(), Severity::Error);
            let span = diagnostic.span().expect("标记真实的丢弃位置");
            &source[span.start() as usize..span.end() as usize]
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    assert_eq!(sites, ["Some(9)", "_: Token", "failed", "ignored"]);
}

#[test]
fn must_use_follows_checked_invocations_not_function_names() {
    let kept = diagnostics(include_str!("../fixtures/must_use_values.gg"));
    assert!(kept.is_empty(), "{kept:?}");

    let source = include_str!("../fixtures/must_use_calls.gg");
    let discarded = diagnostics(source);
    let mut sites = discarded
        .iter()
        .map(|d| {
            assert_eq!(d.code(), crate::DiagnosticCode::UnusedMustUse);
            assert_eq!(d.severity(), Severity::Warning);
            let span = d.span().expect("必须标记调用或绑定");
            &source[span.start() as usize..span.end() as usize]
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    let mut expected = [
        "value.number()",
        "answer::[int](42)",
        "answer(42)",
        "forgotten",
        "late",
        "point.read()",
        "Point::fresh()",
        "point.number()",
        "Measure::number(&point)",
        "maybe()",
    ];
    expected.sort_unstable();
    assert_eq!(sites, expected);
}

#[test]
fn inactive_first_items_do_not_set_module_doc_lint_levels_or_locations() {
    let source = include_str!("../fixtures/module_docs_inactive.gg");
    let found = diagnostics(source);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code(), crate::DiagnosticCode::MissingDocs);
    assert_eq!(found[0].severity(), Severity::Error);
    let span = found[0].span().expect("定位第一项启用的声明");
    assert_eq!(
        &source[span.start() as usize..span.end() as usize],
        "fn main() {}"
    );

    let found = diagnostics(include_str!("../fixtures/module_docs_allowed.gg"));
    assert!(found.is_empty(), "{found:?}");
}

fn missing_member_docs(source: &str) -> Vec<&str> {
    let found = diagnostics(source);
    let mut sites = found
        .iter()
        .map(|d| {
            assert_eq!(d.code(), crate::DiagnosticCode::MissingDocs, "{d:?}");
            assert_eq!(d.severity(), Severity::Error, "{d:?}");
            let span = d.span().expect("定位缺少文档的关联项名称");
            &source[span.start() as usize..span.end() as usize]
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    sites
}

#[test]
fn inherent_docs_follow_public_types_and_member_lint_levels() {
    assert_eq!(
        missing_member_docs(include_str!("../fixtures/inherent_docs.gg")),
        ["Coordinate", "ZERO", "doubled", "origin", "required"]
    );
}

#[test]
fn public_trait_docs_include_associated_types_and_constants_with_or_without_defaults() {
    assert_eq!(
        missing_member_docs(include_str!("../fixtures/trait_docs.gg")),
        ["Item", "Offset", "REQUIRED", "SIZE", "START"]
    );
}

#[test]
fn unused_reports_bindings_parameters_and_individual_imports() {
    let found = diagnostics(
        "use std.io.{print, println}\nfn f(x: int) int = 1\n\
         fn main() { let unused_var = f(0)\n println(\"hi\") }",
    );
    for name in ["print", "x", "unused_var"] {
        assert!(
            found.iter().any(|d| {
                d.message().contains(&format!("unused：`{name}`"))
                    && d.severity() == Severity::Warning
            }),
            "{found:?}"
        );
    }
    assert!(
        !found
            .iter()
            .any(|d| d.message().contains("unused：`println`"))
    );
}

#[test]
fn parameter_attributes_control_only_the_declared_bindings() {
    use crate::DiagnosticCode::{NonSnakeCase, Unused};
    use Severity::{Error, Warning};

    let found = diagnostics(include_str!("../fixtures/parameter_lint_levels.gg"));
    let mut sites = found
        .iter()
        .map(|d| {
            let span = d.span().expect("参数、兄弟绑定或函数体的诊断位置");
            let name = d.message().split('`').nth(1).expect("名称");
            (span.line(), d.code(), d.severity(), name)
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            (4, Unused, Warning, "unhandled"),
            (6, Unused, Warning, "local"),
            (11, Unused, Warning, "normal"),
            (12, NonSnakeCase, Error, "Bad"),
            (16, Unused, Error, "items"),
            (29, Unused, Error, "denied"),
        ]
    );
}

#[test]
fn parameter_forbid_conflicts_follow_cfg_even_if_the_parameter_is_read() {
    for source in [
        "#![forbid(unused)]\nfn f(#[deny(unused, missing_docs)] x: int) int { x }",
        "#[forbid(unused)]\nfn f(#[deny(unused, missing_docs)] x: int) int { x }",
        "fn f(#[deny(unused, missing_docs)] #[forbid(unused)] x: int) int { x }",
    ] {
        let source = format!("{source}\nfn main() {{ _ = f(1) }}");
        let found = diagnostics(&source);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].severity(), Severity::Error);
        assert_eq!(found[0].code(), crate::DiagnosticCode::InvalidDeclaration);
        assert_eq!(found[0].message(), "`deny` 不能覆盖 `forbid(unused)`");
        let span = found[0].span().expect("覆盖属性的范围");
        assert_eq!(
            &source[span.start() as usize..span.end() as usize],
            "#[deny(unused, missing_docs)]"
        );
    }
    let inactive = diagnostics(
        "//! 禁用的形参不参与降级检查。\n#![forbid(unused)]\n#[cfg(false)] fn hidden(#[allow(unused)] value: int) {}\n\
         fn f(#[cfg(false)] #[warn(unused)] x: int, y: int) int { y }\nfn main() { _ = f(1) }",
    );
    assert!(inactive.is_empty(), "{inactive:?}");
}

#[test]
fn unused_distinguishes_shadowing_reads_and_writes() {
    let found = diagnostics(
        "use std.io.{print}\nfn main() { let print = 1\n _ = print\n\
         let write_only = 0\n write_only = 2\n let read = 0\n read += 1\n\
         let _ignored = 3\n let outer = 1\n { let outer = 2\n _ = outer } }",
    );
    for name in ["print", "write_only", "outer"] {
        assert!(
            found
                .iter()
                .any(|d| d.message().contains(&format!("unused：`{name}`"))),
            "{found:?}"
        );
    }
    for name in ["read", "_ignored"] {
        assert!(
            !found
                .iter()
                .any(|d| d.message().contains(&format!("unused：`{name}`"))),
            "{found:?}"
        );
    }
}

#[test]
fn unused_obeys_levels_and_cfg_and_keeps_capture_reads() {
    let source = "#![deny(unused)]\nfn main() {\n\
        #[allow(unused)] let ignored = 1\n #[cfg(false)] let absent = 1\n\
        let captured = 2\n let f = fn() int = captured\n _ = f()\n let denied = 3\n }";
    let found = diagnostics(source);
    let unused = found
        .iter()
        .filter(|d| d.message().contains("unused："))
        .collect::<Vec<_>>();
    assert_eq!(unused.len(), 1, "{found:?}");
    assert!(unused[0].message().contains("denied"));
    assert_eq!(unused[0].severity(), Severity::Error);
}

#[test]
fn naming_and_dead_code_lints_are_emitted() {
    let found =
        diagnostics("fn MyFunction() {}\nstruct my_type {}\nconst lower: int = 1\nfn main() {}");
    for lint in [
        "dead_code",
        "non_snake_case",
        "non_upper_camel_case",
        "non_screaming_case",
    ] {
        assert!(
            found.iter().any(|d| d.message().starts_with(lint)),
            "{found:?}"
        );
    }
}

#[test]
fn dead_code_skips_entry_adapters_for_returning_main_and_harnesses() {
    let target = TargetName::X86_64Linux;
    for request in [
        CompileRequest::single_file(
            "main.gg",
            "//! 程序\n#![deny(dead_code)]\nfn main() Result[(), string] { Ok(()) }",
            target,
        ),
        CompileRequest::single_file_test("test.gg", "//! 测试\n#[test]\nfn smoke() {}", target),
        CompileRequest::single_file_bench(
            "bench.gg",
            "//! 基准\n#[bench]\nfn measure(b: &std.test.Bencher) { b.iter(fn() {}) }",
            target,
        ),
    ] {
        let output = Compiler::shared().compile_sema_for_test(request);
        let found = output.diagnostics().items();
        assert!(output.is_success(), "{found:?}");
        assert!(
            !found
                .iter()
                .any(|d| d.code() == crate::DiagnosticCode::DeadCode),
            "{found:?}"
        );
    }
}

#[test]
fn dead_code_still_checks_user_and_macro_helpers_in_the_entry_module() {
    let found = diagnostics(
        "//! 程序\n#![deny(dead_code)]\nfn __gugu_entry() {}\n\
         comptime source { std.syntax.parse_items(\"fn generated() {}\") }\n\
         fn main() Result[(), string] { Ok(()) }",
    );
    let dead = found
        .iter()
        .filter(|d| d.code() == crate::DiagnosticCode::DeadCode)
        .collect::<Vec<_>>();
    assert_eq!(dead.len(), 2, "{found:?}");
    for name in ["__gugu_entry", "generated"] {
        assert!(
            dead.iter().any(|d| {
                d.severity() == Severity::Error && d.message().contains(&format!("`{name}`"))
            }),
            "{found:?}"
        );
    }
}

#[test]
fn generated_declarations_with_equal_offsets_keep_separate_lints() {
    use crate::DiagnosticCode::{DeadCode, NonSnakeCase};

    let found = diagnostics(include_str!("../fixtures/expanded_item_lints.gg"));
    assert_eq!(found.len(), 3, "{found:?}");
    let site = |code, name: &str| {
        let diagnostic = found
            .iter()
            .find(|d| d.code() == code && d.message().contains(name))
            .expect("生成声明应保留对应的诊断");
        assert_eq!(diagnostic.severity(), Severity::Warning);
        let span = diagnostic.span().expect("诊断定位生成项的标识符");
        assert_eq!((span.start(), span.end()), (3, 9));
        assert_ne!(span.expansion().as_u32(), 0);
        (span.file(), span.expansion())
    };
    let unused = site(DeadCode, "`lost_b`");
    let bad = site(DeadCode, "`BadOne`");
    assert_ne!(unused, bad);
    assert_eq!(bad, site(NonSnakeCase, "`BadOne`"));
}

#[test]
fn source_macro_scripts_keep_references_after_list_splicing() {
    let found = diagnostics(
        r#"//! 只有项和语句位置的脚本调用这些辅助函数和导入。
#![forbid(dead_code)]
#![forbid(unused)]
use std.src.{line as source_line}
struct Pair { x: int }
fn helper() int = 3
fn step() int = 1
comptime source {
    let helper = Pair { x: helper() }
    std.syntax.parse_items(f"const GENERATED: int = {helper.x}")
}
fn main() {
    let step = 7
    _ = step
    comptime source {
        let n = step() + source_line()
        std.syntax.parse_source(f"let generated = {n}")
    }
    _ = generated + GENERATED
}"#,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn script_bindings_only_shadow_names_within_their_own_scope() {
    use crate::DiagnosticCode::{DeadCode, Unused};

    let found = diagnostics(
        r#"//! 脚本内的同名绑定和禁用脚本本身不构成对模块名的引用。
use std.src.{line as source_line}
fn helper() int = 5
fn omitted() int = 2
fn disabled() int = 1
#[cfg(false)] comptime source { _ = omitted()
    std.syntax.parse_items("")
}
comptime source {
    #[cfg(false)] let ignored = disabled()
    let helper = 3
    std.syntax.parse_items(f"const GENERATED: int = {helper}")
}
fn main() {
    let value = comptime source {
        let source_line = 4
        std.syntax.parse_expr(f"{source_line}")
    }
    _ = GENERATED + value
}"#,
    );
    assert_eq!(found.len(), 4, "{found:?}");
    for (code, name) in [
        (Unused, "source_line"),
        (DeadCode, "helper"),
        (DeadCode, "omitted"),
        (DeadCode, "disabled"),
    ] {
        assert!(
            found
                .iter()
                .any(|d| d.code() == code && d.message().contains(&format!("`{name}`"))),
            "{found:?}"
        );
    }
}

#[test]
fn explicit_calls_count_callees_and_type_arguments_but_not_cfg_removed_calls() {
    let active = diagnostics(include_str!(
        "../../filesystem_tests/fixtures/explicit_calls.gg"
    ));
    assert!(active.is_empty(), "{active:?}");
    let inactive = diagnostics(
        "//! 模块文档\nuse std.io.{Error}\nfn hidden[T]() {}\nfn main() { #[cfg(false)] hidden::[Error]() }",
    );
    assert_eq!(inactive.len(), 2, "{inactive:?}");
    for (code, name) in [
        (crate::DiagnosticCode::DeadCode, "hidden"),
        (crate::DiagnosticCode::Unused, "Error"),
    ] {
        assert!(
            inactive
                .iter()
                .any(|d| d.code() == code && d.message().contains(name)),
            "{inactive:?}"
        );
    }
}

#[test]
fn cfg_removed_parameters_and_arm_patterns_do_not_hide_unused_imports_or_dead_types() {
    use crate::DiagnosticCode::{DeadCode, Unused};

    let found = diagnostics(
        r#"//! 禁用的类型与模式路径均不贡献引用。
#![deny(unused)]
#![deny(dead_code)]
use std.io.{Error}
struct OnlyParam {}
enum OnlyMatch { First, Last }
enum OnlySelect { First, Last }
fn read(#[cfg(false)] ignored: (Error, OnlyParam)) int = 3
fn main() {
    let n = match read() { #[cfg(false)] OnlyMatch::First => 9, _ => 3 }
    select {
        #[cfg(false)] let OnlySelect::First = ch.recv() => {}
        _ => { _ = n }
    }
}"#,
    );
    assert_eq!(found.len(), 4, "{found:?}");
    for (code, name) in [
        (Unused, "Error"),
        (DeadCode, "OnlyParam"),
        (DeadCode, "OnlyMatch"),
        (DeadCode, "OnlySelect"),
    ] {
        assert!(
            found.iter().any(|d| d.code() == code
                && d.severity() == Severity::Error
                && d.message().contains(&format!("`{name}`"))),
            "{found:?}"
        );
    }

    let active = diagnostics(
        r#"//! 相邻或交叠的无效范围不能吞掉有效参数。
use std.io.{Error}
struct Marker {}
fn read(#[cfg(false)] ignored: Error, kept: Option[(Marker, Error)]) int {
    _ = kept
    3
}
fn main() { _ = read(None) }"#,
    );
    assert!(active.is_empty(), "{active:?}");
}

#[test]
fn unused_counts_types_and_ignores_inactive_references() {
    let found = diagnostics(
        "use std.io.{Error, print}\nfn consume(_value: Option[Error]) {}\n\
         #[cfg(false)] fn absent() { print(1) }\nfn main() { consume(None) }",
    );
    let unused = found
        .iter()
        .filter(|d| d.code() == crate::DiagnosticCode::Unused)
        .collect::<Vec<_>>();
    assert_eq!(unused.len(), 1, "{found:?}");
    assert!(unused[0].message().contains("`print`"));
}

#[test]
fn denied_unused_prevents_an_image_plan() {
    let result = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        "#![deny(unused)]\nfn main() { let value = 1 }",
        TargetName::X86_64Linux,
    ));
    assert!(!result.is_success());
    assert!(result.image_plan().is_none());
    assert!(
        result
            .diagnostics()
            .items()
            .iter()
            .any(|d| d.code() == crate::DiagnosticCode::Unused && d.severity() == Severity::Error)
    );
}

#[test]
fn unused_does_not_require_reads_in_abstract_signatures() {
    let found = diagnostics(
        "#![deny(unused)]\ntrait Transform { fn transform(self, value: int) int }\nfn main() {}",
    );
    assert!(
        found
            .iter()
            .all(|d| d.code() != crate::DiagnosticCode::Unused),
        "{found:?}"
    );
}

#[test]
fn naming_points_at_the_selected_identifier_even_alongside_dead_code() {
    use crate::DiagnosticCode::{DeadCode, NonScreamingCase, NonSnakeCase, NonUpperCamelCase};

    let source = include_str!("../fixtures/naming_spans.gg");
    let found = diagnostics(source);
    let mut sites = found
        .iter()
        .map(|diagnostic| {
            assert_eq!(diagnostic.severity(), Severity::Warning);
            let span = diagnostic.span().expect("声明诊断精确定位到名称");
            let name = &source[span.start() as usize..span.end() as usize];
            (span.line(), span.column(), diagnostic.code(), name)
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            (3, 8, DeadCode, "bad_record"),
            (3, 8, NonUpperCamelCase, "bad_record"),
            (4, 5, NonSnakeCase, "GoodField"),
            (9, 6, DeadCode, "Mixed"),
            (11, 5, NonUpperCamelCase, "bad_variant"),
            (12, 15, NonSnakeCase, "GoodField"),
            (14, 4, DeadCode, "BadCall"),
            (14, 4, NonSnakeCase, "BadCall"),
            (15, 7, NonScreamingCase, "small_value"),
        ]
    );
}

#[test]
fn variadic_lints_point_to_the_name_without_changing_binding_or_levels() {
    use crate::DiagnosticCode::{NonSnakeCase, Unused};

    let source = include_str!("../fixtures/variadic_lint_names.gg");
    let found = diagnostics(source);
    let mut sites = found
        .iter()
        .map(|d| {
            assert_eq!(d.severity(), Severity::Warning);
            let span = d.span().expect("变参名");
            let name = &source[span.start() as usize..span.end() as usize];
            (span.line(), d.code(), name)
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            (2, Unused, "BadName"),
            (2, NonSnakeCase, "BadName"),
            (3, Unused, "BadPack"),
            (3, NonSnakeCase, "BadPack"),
            (4, NonSnakeCase, "BadRead"),
        ]
    );

    let generated = diagnostics(
        "//! 生成参数。\ncomptime source { std.syntax.parse_items(\"fn f(...BadName: &[int]) {}\") }\n\
         fn main() { f(1, 2) }",
    );
    assert_eq!(generated.len(), 2, "{generated:?}");
    for d in generated {
        assert!(matches!(d.code(), Unused | NonSnakeCase));
        let span = d.span().expect("生成变参名");
        assert_ne!(span.expansion(), crate::ExpansionId::ROOT);
        assert_eq!(
            (span.line(), span.column(), span.end() - span.start()),
            (1, 9, 7)
        );
    }
}

#[test]
fn local_static_lints_point_to_the_name_without_changing_binding_or_levels() {
    use crate::DiagnosticCode::{NonScreamingCase, Unused};

    let source = include_str!("../fixtures/local_static_lints.gg");
    let mut sites = diagnostics(source)
        .iter()
        .map(|diagnostic| {
            assert_eq!(diagnostic.severity(), Severity::Warning);
            let span = diagnostic.span().expect("局部 static 名称");
            let name = if span.expansion() == crate::ExpansionId::ROOT {
                &source[span.start() as usize..span.end() as usize]
            } else {
                assert_eq!((span.start(), span.end()), (24, 28));
                assert!(diagnostic.message().contains("`name`"));
                "name"
            };
            (span.line(), span.column(), diagnostic.code(), name)
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            (1, 25, Unused, "name"),
            (1, 25, NonScreamingCase, "name"),
            (3, 12, Unused, "unused_name"),
            (3, 12, NonScreamingCase, "unused_name"),
            (5, 12, NonScreamingCase, "allowed_read"),
            (7, 12, Unused, "unused_only"),
            (8, 12, NonScreamingCase, "lower"),
            (10, 20, Unused, "shadow"),
            (10, 20, NonScreamingCase, "shadow"),
        ]
    );
}

#[test]
fn forbidden_lint_overrides_name_the_written_level_and_only_conflicting_lints() {
    let found = diagnostics(include_str!("../fixtures/forbidden_lint_levels.gg"));
    let mut sites = found
        .iter()
        .map(|d| {
            assert_eq!(d.severity(), Severity::Error);
            assert_eq!(d.code(), crate::DiagnosticCode::InvalidDeclaration);
            let span = d.span().expect("定位设置更低级别的属性");
            (span.line(), span.column(), d.message())
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            (4, 1, "`allow` 不能覆盖 `forbid(unused)`"),
            (6, 1, "`deny` 不能覆盖 `forbid(dead_code)`"),
            (8, 1, "`warn` 不能覆盖 `forbid(unused, non_snake_case)`"),
        ]
    );

    let same = diagnostics("#[deny(unused)]\n#[forbid(unused)]\nfn main() {}");
    assert_eq!(same.len(), 1, "{same:?}");
    assert_eq!(same[0].message(), "`deny` 不能覆盖 `forbid(unused)`");
}

#[test]
fn naming_levels_apply_to_fields_and_variants() {
    let found = diagnostics(
        "#![deny(non_snake_case, non_upper_camel_case)]\n\
        struct Record { #[allow(non_snake_case)] BadField: int }\n\
        enum Choice { #[allow(non_upper_camel_case)] bad_variant }\nfn main() {}",
    );
    assert!(
        found.iter().all(|d| d.severity() != Severity::Error),
        "{found:?}"
    );
}

#[test]
fn unused_counts_maybe_uninit_receiver_access() {
    let found = diagnostics(
        "#![deny(unused)]\nuse std.mem.{MaybeUninit}\n\
        fn main() { let value: MaybeUninit[int] = MaybeUninit::uninit()\n\
        value.write(4)\n unsafe { let n: int = value.assume_init()\n _ = n } }",
    );
    assert!(
        found.iter().all(|d| d.severity() != Severity::Error),
        "{found:?}"
    );
}

#[test]
fn file_levels_apply_to_locals_and_fragments_without_outer_attributes() {
    let found = diagnostics(include_str!("../fixtures/inner_only_lints.gg"));
    assert_eq!(found.len(), 3, "{found:?}");
    for name in ["arg", "first", "second"] {
        let d = found
            .iter()
            .find(|d| d.message().contains(&format!("`{name}`")))
            .expect("参数与局部绑定都继承文件级 unused");
        assert_eq!(d.code(), crate::DiagnosticCode::Unused);
        assert_eq!(d.severity(), Severity::Error);
        let span = d.span().expect("定位未读名称");
        assert_eq!(
            span.expansion() != crate::ExpansionId::ROOT,
            name == "second"
        );
    }
}

#[test]
fn generated_lints_preserve_source_locations_and_inherit_levels() {
    for (outer, inner, expected) in [
        ("deny", "", Some(Severity::Error)),
        ("deny", "#[allow(unused)] ", None),
        ("forbid", "", Some(Severity::Error)),
        ("forbid", "#[forbid(unused)] ", Some(Severity::Error)),
    ] {
        let source = format!(
            "#![{outer}(unused)]\ncomptime source {{ std.syntax.parse_items(\"{inner}fn generated(value: int) {{}}\") }}\nfn main() {{ generated(1) }}"
        );
        let found = diagnostics(&source);
        let unused = found
            .iter()
            .filter(|d| d.code() == crate::DiagnosticCode::Unused)
            .collect::<Vec<_>>();
        if let Some(severity) = expected {
            assert_eq!(unused.len(), 1, "{found:?}");
            assert_eq!(unused[0].severity(), severity);
            let span = unused[0].span().expect("生成参数诊断保留来源");
            assert!(span.path().to_string_lossy().contains("::macro"));
            assert_ne!(span.expansion().as_u32(), 0);
        } else {
            assert!(unused.is_empty(), "{found:?}");
            assert!(
                found.iter().all(|d| d.severity() != Severity::Error),
                "{found:?}"
            );
        }
    }
}

#[test]
fn generated_forbid_checks_reject_the_override_even_without_a_lint() {
    for (source, line, depth, message) in [
        (
            "#![forbid(unused)]\ncomptime source { std.syntax.parse_items(\"fn generated(#[allow(unused)] value: int) int { value }\") }\nfn main() { _ = generated(1) }",
            2,
            1,
            "`allow` 不能覆盖 `forbid(unused)`",
        ),
        (
            include_str!("../fixtures/generated_forbid_combined.gg"),
            3,
            1,
            "`warn` 不能覆盖 `forbid(unused, dead_code)`",
        ),
        (
            include_str!("../fixtures/generated_forbid_nested.gg"),
            4,
            2,
            "`allow` 不能覆盖 `forbid(unused)`",
        ),
        (
            "#![forbid(unused)]\ncomptime source { std.syntax.parse_items(\"#[allow(unused)] fn generated(value: int) {}\") }\nfn main() { generated(1) }",
            2,
            1,
            "`allow` 不能覆盖 `forbid(unused)`",
        ),
    ] {
        let found = diagnostics(source);
        let errors: Vec<_> = found
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "{found:?}");
        assert_eq!(errors[0].code(), crate::DiagnosticCode::InvalidDeclaration);
        assert_eq!(errors[0].message(), message);
        let call = errors[0].span().expect("定位最外层宏调用");
        assert_eq!(
            (call.line(), call.expansion()),
            (line, crate::ExpansionId::ROOT)
        );
        let generated = found
            .iter()
            .find(|d| d.severity() == Severity::Note && d.message() == "生成文本位置")
            .and_then(Diagnostic::span)
            .expect("保留引发冲突的生成属性");
        assert_eq!(
            generated
                .path()
                .to_string_lossy()
                .matches("::macro")
                .count(),
            depth
        );
    }

    let control = diagnostics(include_str!("../fixtures/generated_forbid_control.gg"));
    assert!(control.is_empty(), "{control:?}");
}

#[test]
fn empty_record_derives_do_not_exempt_handwritten_unused_parameters() {
    let found = diagnostics(
        "#![forbid(unused)]\n#[derive(Eq)] struct Derived {}\nstruct Manual {}\n\
         impl Eq for Manual { fn eq(self: &Self, other: &Self) bool = true }\n\
         fn main() { _ = Derived {} == Derived {}\n _ = Manual {} == Manual {} }",
    );
    let unused = found
        .iter()
        .filter(|d| d.code() == crate::DiagnosticCode::Unused)
        .collect::<Vec<_>>();
    assert_eq!(unused.len(), 2, "{found:?}");
    for diagnostic in unused {
        assert_eq!(diagnostic.severity(), Severity::Error);
        let span = diagnostic.span().expect("手写参数带有源码位置");
        assert_eq!(span.expansion().as_u32(), 0);
    }
}

#[test]
fn derived_local_uses_can_exceed_the_host_source_length() {
    let found = diagnostics(
        "#![deny(unused)]\n#[derive(Eq, Clone, Print)] struct Point { x: int }\n\
         fn main() { let value = Point { x: 1 }\n _ = value.clone()\n _ = value == value }",
    );
    assert!(
        found.iter().all(|d| d.severity() != Severity::Error),
        "{found:?}"
    );
}
