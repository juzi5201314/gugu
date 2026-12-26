use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing::capture};

fn check_text_value_trait(ty: &str, interface: &str) {
    let source = format!(
        "use std.text.{{{ty}}}\nfn require[T: {interface}](value: &T) {{}}\n\
         fn main() {{ let value = {ty}::new(); require(&value) }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{ty}: {interface}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn text_value_traits_bytes_default() {
    check_text_value_trait("Bytes", "Default");
}

#[test]
fn text_value_traits_bytes_clone() {
    check_text_value_trait("Bytes", "Clone");
}

#[test]
fn text_value_traits_byte_buffer_default() {
    check_text_value_trait("ByteBuffer", "Default");
}

#[test]
fn text_value_traits_byte_buffer_clone() {
    check_text_value_trait("ByteBuffer", "Clone");
}

fn check_text_value_traits(target: TargetName) {
    let compiled =
        Compiler::shared()
            .for_interpreter(&[])
            .compile_to_lir(CompileRequest::single_file(
                "main.gg",
                include_str!("../../../../ci/e2e/fixtures/text_value_traits.gg"),
                target,
            ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| { diagnostic.severity() != crate::Severity::Warning }),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    // COW 克隆需要执行实际的 value program，而不是仅复制描述符的替身。
    harness.metadata = Some(compiled.interpreter_metadata.clone().expect("COW metadata"));
    let mut memory = vec![0; 262144];
    for entry in [
        "default_values",
        "immutable_clone",
        "cow_clone",
        "aggregate_clone",
    ] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
}

#[test]
fn text_value_traits_x64() {
    check_text_value_traits(TargetName::X86_64Linux);
}

#[test]
fn text_value_traits_a64() {
    check_text_value_traits(TargetName::Aarch64Linux);
}

fn run_case(compiled: &super::Compilation, entry: &str) -> String {
    let mut harness = Harness::new(compiled);
    harness.machine_hook = Some(capture);
    harness.invoke("main.gg", entry, &[], &mut vec![0; 262144]);
    let bytes: Vec<u8> = harness
        .calls
        .into_iter()
        .filter(|(fd, _)| *fd == 1)
        .flat_map(|(_, bytes)| bytes.into_iter().map(|byte| byte as u8))
        .collect();
    String::from_utf8(bytes).expect("UTF-8 输出")
}

#[test]
fn byte_buffer_operations_preserve_snapshots_and_bounds_on_x64() {
    check_byte_buffer_operations_preserve_snapshots_and_bounds(TargetName::X86_64Linux);
}

#[test]
fn byte_buffer_operations_preserve_snapshots_and_bounds_on_a64() {
    check_byte_buffer_operations_preserve_snapshots_and_bounds(TargetName::Aarch64Macos);
}

fn check_byte_buffer_operations_preserve_snapshots_and_bounds(target: TargetName) {
    use crate::frontend::{self, PrefixMode, SourceInput, cfg::CfgContext};

    let queries = crate::QueryEngine::new();
    let mut sources = crate::SourceMap::new(vec![
        crate::SourceSnapshot::from_str("main.gg", include_str!("fixtures/byte_buffer.gg"))
            .unwrap(),
    ])
    .unwrap();
    let resources = crate::runtime::RuntimeResources::new(
        crate::testing::provider()
            .artifact(target)
            .expect("目标 runtime artifact"),
    );
    let frontend = frontend::bootstrap_with(
        SourceInput::Sources {
            packages: &[],
            source_map: &mut sources,
            entry: "main.gg",
            source_root: "",
            package_identity: "single-file",
            require_main: true,
            cfg: &CfgContext::target_only(target),
            external_packages: &Default::default(),
            embed: None,
        },
        &queries,
        resources,
        PrefixMode::Install,
    )
    .unwrap_or_else(|diagnostics| panic!("{target}: {diagnostics:?}"));
    let lir = crate::lir::build(
        &frontend.hir,
        &frontend.gir,
        &frontend.mono,
        target,
        crate::CompressionPolicyV1::disabled(),
        crate::target_oracle(target).as_ref(),
        &queries,
        &sources,
        (&frontend.installed, resources.prebuilt()),
    )
    .unwrap_or_else(|diagnostics| panic!("{target}: {diagnostics:?}"));
    let metadata = crate::frontend::gc::derive(
        &frontend.mono.universe,
        &frontend.gir,
        frontend.hir.module(),
    )
    .expect("ByteBuffer GC metadata");
    let mut harness = Harness::from_bodies(frontend.hir.module(), lir.bodies());
    harness.set_sizes(&frontend.gir);
    harness.metadata = Some(metadata);
    let mut memory = vec![0; 262144];
    harness.reset_for_next_call(&mut memory);
    assert_eq!(
        harness.invoke("main.gg", "operations", &[], &mut memory),
        [1],
        "{target}"
    );
    for (entry, expected) in [
        ("negative_capacity", "negative byte buffer capacity"),
        ("negative_reserve", "negative byte buffer reserve"),
        ("negative_length", "negative byte buffer length"),
        ("negative_index", "negative byte buffer index"),
        ("set_out_of_range", "byte buffer index out of range"),
        ("split_out_of_range", "byte buffer split out of range"),
    ] {
        harness.reset_for_next_call(&mut memory);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            harness.invoke("main.gg", entry, &[], &mut memory);
        }))
        .expect_err("ByteBuffer 非法输入必须 panic");
        let message = error.downcast_ref::<String>().expect("运行时 panic 消息");
        assert!(
            message.contains("Runtime(Panic)"),
            "{target} {entry}: {message}"
        );
        assert!(message.contains(expected), "{target} {entry}: {message}");
    }
}

fn check_bytes_slices_and_iterators(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/bytes_slice_iter.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "ll\nhello\n0\n108\n108\ntrue\ntrue\ntrue\n169\n169\n255\n0\n42\ntrue\n"
    );
    for entry in ["negative_start", "reversed_range", "past_end"] {
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_case(&compiled, entry);
        }))
        .expect_err("非法 Bytes 区间必须 panic");
        let message = error.downcast_ref::<String>().expect("运行时 panic 诊断");
        assert!(message.contains("Runtime(Panic)"), "{target:?}: {message}");
    }
}

#[test]
fn bytes_slices_and_iterators_preserve_snapshot_and_bounds_on_x64() {
    check_bytes_slices_and_iterators(TargetName::X86_64Linux);
}

#[test]
fn bytes_slices_and_iterators_preserve_snapshot_and_bounds_on_a64() {
    check_bytes_slices_and_iterators(TargetName::Aarch64Macos);
}

#[test]
fn bytes_compare_raw_snapshots_and_work_as_map_keys() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/bytes_keys.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "true:true:true\n",
            "true:true:true:0\n",
            "true:true:true\n",
            "true\n",
            "Some(10)Some(4)NoneNone\n",
            "Some(10):1:Some(11)\n",
            "1234\n",
        )
    );
}

#[test]
fn byte_string_literals_form_byte_arrays() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/byte_string_literals.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "5\n98\n5\n0\n173\n255\n0\n5\n66\n98\n"
    );
}

#[test]
fn ascii_case_equality_preserves_punctuation_non_ascii_and_raw_bytes() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/eq_ignore_ascii_case.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "true:true\ntrue:false\nfalse:false\ntrue:false\ntrue:true:false\n"
    );
}

#[test]
fn is_ascii_uses_only_the_current_string_or_byte_view() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/is_ascii.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "true:true:true\nfalse:false:false\nfalse:true:true\ntrue:true\n",
    );
}

#[test]
fn text_and_raw_byte_cursors_consume_a_single_range_from_both_ends() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/text_reverse_iter.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "65\n127818\n101\n182\n240\n159\n"
    );
}

#[test]
fn string_pop_removes_only_the_final_scalar_in_the_receiving_view() {
    let actual = super::printing::output(include_str!("fixtures/string_pop.gg"), &[]);
    assert_eq!(actual, [(1, b"14:3:16\n".to_vec())]);
}

#[test]
fn checked_slices_use_view_relative_offsets_and_only_text_checks_utf8() {
    let actual = super::printing::output(include_str!("fixtures/checked_slice.gg"), &[]);
    assert_eq!(actual, [(1, b"true:true\n".to_vec())]);
}

#[test]
fn char_indices_and_boundary_queries_use_the_current_utf8_snapshot() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/char_indices.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "0:65\n1:33590\n4:127861\n8:101\n9:769\n0:\n3:茶\n7:茶🍵\nNone:true:false\n",
    );
}

fn check_text_and_byte_counts(source: &str, output: &str, reason: &str) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(run_case(&compiled, "main"), output);
    for entry in ["negative_text_limit", "negative_byte_limit"] {
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_case(&compiled, entry);
        }))
        .expect_err("即使输入为空，负数上限也必须立即 panic");
        let message = error.downcast_ref::<String>().expect("运行时 panic 消息");
        assert!(message.contains("Runtime(Panic)"), "{entry}: {message}");
        assert!(message.contains(reason), "{entry}: {message}");
    }
}

#[test]
fn right_to_left_fields_use_the_last_match_and_keep_the_unsplit_prefix() {
    check_text_and_byte_counts(
        include_str!("fixtures/rsplit_fields.gg"),
        concat!(
            ":[key=a=b]:[b][key=a]\n",
            "[c][][a::b]:[][ab]\n",
            "[][]:[][\u{301}][茶🍊e]\n",
            "[][茶][🍵][]:true:true\n",
        ),
        "negative split count",
    );
}

#[test]
fn splitn_keeps_the_unsplit_remainder_in_the_last_item() {
    check_text_and_byte_counts(
        include_str!("fixtures/split_limit.gg"),
        concat!(
            "0:\n",
            "1:[key=a=b]\n",
            "2:[key][a=b]\n",
            "3:[a][b][::c]\n",
            "2:[][ba]\n",
            "1:[]\n",
            "2:[][]\n",
            "3:[][茶][🍊e\u{301}]\n",
            "3:[][][]\n",
            "true:true:true\n",
            "true:true:true\n",
            "3:true:true:true\n",
            "true:0\n",
        ),
        "negative split count",
    );
}

#[test]
fn split_keeps_empty_fields_snapshots_and_scalar_boundaries() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/split_fields.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "[][]\n[]\n[a][b][][]\n[][ba]\n[][茶][]\n",
            "[][A][e][\u{301}][茶][🍵][]\n[é]\n",
            "true:true\n3:true\ntrue:true\n5\n",
        )
    );
}

#[test]
fn split_once_keeps_snapshots_and_omits_only_the_first_separator() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/split_once.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "[茶][茶🍵]\n[key][value=more]\n[][ba]\n",
            "[][]\n[][茶]\n[][]\nNone\nNone\n[tail][]\n",
            "true:true\ntrue:true\nNone\n",
        )
    );
}

#[test]
fn rightmost_search_keeps_overlaps_and_splits_original_views() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/rightmost_search.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "Some(7):Some(10):Some(14)\n",
            "[茶🍵][🍵]\n",
            "Some(2):Some(2):Some(5)\n",
            "Some(2):true\n",
            "true:Some(0):None\n",
            "true:true\n",
            "None:true\n",
            "Some(3):Some(6):None\n",
            "true\n",
            "true\n",
            "Some(0):Some(2):true\n",
            "Some(0):None\n",
            "Some(0):Some(2)\n",
            "true\n",
        )
    );
}

#[test]
fn byte_stripping_removes_one_exact_edge_without_utf8_alignment() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/bytes_strip.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "true:true\n",
            "true:true\n",
            "true:true\n",
            "true:true\n",
            "true:true\n",
            "true:true\n",
        )
    );
}

#[test]
fn replacen_leaves_subsequent_and_inserted_matches_alone() {
    check_text_and_byte_counts(
        include_str!("fixtures/replacement_limit.gg"),
        concat!(
            "a:a:a:\n",
            "a::a::a:\n",
            "aaa\n",
            "Xba\n",
            "|茶|🍊e\u{301}\n",
            "*:é\n",
            "|🍵|🍵|茶|\n",
            "true:true\n",
            "true:true\n",
        ),
        "negative replacement count",
    );
}

#[test]
fn repeat_keeps_exact_view_contents_and_rejects_negative_counts() {
    check_text_and_byte_counts(
        include_str!("fixtures/text_repeat.gg"),
        concat!(
            "茶🍵茶🍵:14\n",
            "true:true:6\n",
            "true:true\n",
            "true:true:true\n",
        ),
        "negative repeat count",
    );
}

#[test]
fn join_uses_current_views_and_preserves_empty_fields() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/text_join.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "[]:[原文]\n",
            "/a//b/:ab\n",
            "[茶茶]:[]\n",
            "茶·🍊:9:改?🍊\n",
            "true:7:true\n",
        )
    );
}

#[test]
fn replace_matches_split_rules_without_reprocessing_insertions() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/replace_all.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "Xba\n",
            "a\n",
            "茶!🍊茶!\n",
            "|e|́|🍵|\n",
            "|:é\n",
            "a:a:a\n",
            "a::a::a:\n",
            "true\n",
            "true\n",
            "true:true\n",
        )
    );
}

#[test]
fn substring_search_returns_the_first_byte_offset_in_the_current_view() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/substring_search.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "Some(4):Some(1):true\n",
            "None:false:false\n",
            "Some(0):true:None\n",
            "Some(4):Some(1)\n",
            "Some(2):None\n",
            "Some(1):None:None\n",
            "Some(1):true:Some(0)\n",
            "None:Some(0)\n",
        )
    );
}

#[test]
fn whitespace_fields_skip_empty_runs_and_share_front_and_back_progress() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/split_whitespace.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "true:true\n",
            "true:true\n",
            "true:true\n",
            "[🍵]\n",
            "[é]\n",
            "2:true\n",
            "true:true:0\n",
            "true\n",
            "甲\n",
            "乙\n",
        )
    );
}

#[test]
fn ascii_trimming_keeps_non_ascii_edges_and_raw_subviews() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/trim_ascii.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "true:true\ntrue:true\ntrue:true\ntrue:true:true\ntrue:true\ntrue:7:true\n"
    );
}

#[test]
fn trim_returns_snapshots_of_unicode_whitespace_boundaries() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/trim_edges.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "25\ntrue:true\ntrue:true\ntrue:true\nstrict\n42\n"
    );
}

#[test]
fn string_affixes_check_bytes_before_slicing_and_keep_snapshots() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/string_affixes.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        concat!(
            "true:true\n",
            "Some(\"🍵茶\"):Some(\"茶🍵\")\n",
            "Some(\"茶🍵茶\"):Some(\"\")\n",
            "Some(\"\"):Some(\"\")\n",
            "None:None\n",
            "Some(\"哈哈\"):Some(\"aa\")\n",
            "None:None\n",
            "false:false\n",
            "Some(\"abcdefghijklmnop后缀\"):Some(\"前缀abcdefghijklmnop\")\n",
        )
    );
}

#[test]
fn string_index_methods_lower_with_scalar_byte_and_panic_semantics() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/string_index_methods.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "main"),
        "97\n169\n😀\nnone\nnone\nnone\nnone\nnone\nnone\n😀\n240\n"
    );
    for (entry, expected) in [
        ("negative_byte", "string byte offset must not be negative"),
        (
            "negative_scalar",
            "string scalar index must not be negative",
        ),
    ] {
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_case(&compiled, entry);
        }))
        .expect_err("负索引必须 panic，空字符串也不例外");
        let message = error.downcast_ref::<String>().expect("运行时 panic 诊断");
        assert!(message.contains("Runtime(Panic)"), "{message}");
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn string_methods_and_copy_isolation_contracts() {
    let source = r#"
use std.io.{println}

fn growth() {
    let s = string::with_capacity(8)
    println(s.is_empty(), " ", s.len())
    s.push('a')
    s.push('é')
    s.push('中')
    s.push('😀')
    s.push_string("xyz")
    s.reserve(4)
    s.shrink_to_fit()
    println(s, " ", s.len(), " ", s.cap() >= s.len(), " ", s.is_empty())
    s.clear()
    println(s.len(), " [", s, "]")
}

fn editing() {
    let s = "héllo"
    s.insert(1, '中')
    println(s)
    println(s.remove(1), " ", s)
    s.replace_range(1..3, "e")
    println(s)
    s.truncate(3)
    println(s)
}

fn reading() {
    let s = "aé中"
    match s.byte_at(1) { Some(b) => println(b), None => println("none") }
    match s.byte_at(6) { Some(b) => println(b), None => println("none") }
    match s.char_at(2) { Some(c) => println(c), None => println("none") }
    match s.char_at(3) { Some(c) => println(c), None => println("none") }
    for c in s.chars() { println(c) }
    println(s.bytes_view().len())
}

fn copy_isolation() {
    let original = "gu"
    let copy = original
    copy.push_string("gu")
    let chars = copy.chars()
    copy.clear()
    let rest = 0
    while let Some(_) = chars.next() { rest = rest + 1 }
    println(original, " ", copy.len(), " ", rest)
}

fn edits_at_end() {
    let s = "aé"
    s.insert(s.len(), '!')
    println(s, " [", s[s.len()..], "]")
    println(s.remove(s.len() - 1), " ", s)
    s.replace_range(1..s.len(), "bc")
    s.truncate(s.len())
    println(s)
}

fn main() {
    growth()
    editing()
    reading()
    copy_isolation()
    edits_at_end()
}
"#;
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    assert_eq!(
        run_case(&compiled, "growth"),
        "true 0\naé中😀xyz 13 true false\n0 []\n"
    );
    assert_eq!(
        run_case(&compiled, "editing"),
        "h中éllo\n中 héllo\nhello\nhel\n"
    );
    assert_eq!(
        run_case(&compiled, "reading"),
        "195\nnone\n中\nnone\na\né\n中\n6\n"
    );
    assert_eq!(run_case(&compiled, "copy_isolation"), "gu 0 4\n");
    assert_eq!(run_case(&compiled, "edits_at_end"), "aé! []\n! aé\nabc\n");
}

fn check_bytes_iter_query(method: &str, ty: &str) {
    let source = format!(
        "use std.text.{{Bytes, BytesIter}}\nfn main() {{ let cursor: BytesIter = Bytes::new().iter(); let result: {ty} = cursor.{method}; _ = result }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{method}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn bytes_iter_len_is_public() {
    check_bytes_iter_query("len()", "int");
}

#[test]
fn bytes_iter_is_empty_is_public() {
    check_bytes_iter_query("is_empty()", "bool");
}

#[test]
fn bytes_iter_get_is_public() {
    check_bytes_iter_query("get(0)", "Option[byte]");
}

fn check_bytes_iter_queries(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("../../../../ci/e2e/fixtures/bytes_iter_queries.gg"),
        target,
    ));
    assert!(
        compiled.is_success()
            && compiled
                .diagnostics()
                .items()
                .iter()
                .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for entry in ["remaining_range", "empty_and_single"] {
        harness.reset_for_next_call(&mut memory);
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
    }
    harness.reset_for_next_call(&mut memory);
    let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "negative_raw_get", &[], &mut memory);
    }))
    .expect_err("Bytes 本身的负下标仍须 panic");
    let message = error.downcast_ref::<String>().expect("运行时 panic 诊断");
    assert!(
        message.contains("Runtime(Panic): negative byte index"),
        "{target}: {message}"
    );
}

#[test]
fn bytes_iter_queries_x64() {
    check_bytes_iter_queries(TargetName::X86_64Linux);
}

#[test]
fn bytes_iter_queries_a64() {
    check_bytes_iter_queries(TargetName::Aarch64Linux);
}
