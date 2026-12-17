//! 构造式和同名值调用的区分要从类型检查一直保留到执行。
use super::{CompileRequest, Compiler, TargetName, printing};

fn stdout(source: &str) -> Vec<u8> {
    // 动态接口需要镜像物化后的方法表，只有 LIR 的测试编译不提供它。
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    printing::invoke_compiled(&compiled, "main", &[], 262144)
        .into_iter()
        .flat_map(|(fd, bytes)| {
            assert_eq!(fd, 1);
            bytes
        })
        .collect()
}

fn errors(source: &str) -> Vec<String> {
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    let mut messages: Vec<_> = compiled
        .diagnostics()
        .items()
        .iter()
        .map(|diagnostic| diagnostic.message().to_owned())
        .collect();
    messages.sort_unstable();
    messages
}

#[test]
fn calling_an_indexed_value_supports_fields_parentheses_and_nested_indices() {
    let source = include_str!("fixtures/call_indices.gg");
    assert_eq!(stdout(source), b"84:43:84\n1:84:Some(7)\n84:47\n");
}

#[test]
fn calling_an_indexed_function_keeps_index_and_call_dispatch_separate() {
    let source = include_str!("fixtures/call_index_dispatch.gg");
    assert_eq!(stdout(source), b"84:43:43\n84:84:43\n");
}

#[test]
fn local_callable_and_indexed_value_override_a_same_named_constructor() {
    let source = include_str!("fixtures/local_constructor_call.gg");
    assert_eq!(stdout(source), b"47:84\n42:45:43:42\n");
}

#[test]
fn prelude_constructor_names_do_not_hide_a_local_call_target() {
    let source = include_str!("fixtures/prelude_local_call.gg");
    assert_eq!(
        stdout(source),
        b"Some(42):Some(43):Some(42)\n84:43:47\nOk(42):Err(3)\n"
    );
}

#[test]
fn prelude_constructor_names_do_not_make_non_callables_callable() {
    let source = include_str!("fixtures/prelude_local_errors.gg");
    assert_eq!(
        errors(source),
        [
            "调用目标不是函数：bool",
            "调用目标不是函数：int",
            "调用目标不是函数：string",
        ]
    );
}

#[test]
fn non_callable_local_does_not_fall_back_to_a_constructor() {
    let source = include_str!("fixtures/local_constructor_error.gg");
    assert_eq!(errors(source), ["调用目标不是函数：bool"]);
}

#[test]
fn newtype_arguments_use_the_written_type_or_infer_from_fields_and_context() {
    let source = include_str!("fixtures/newtype_inference.gg");
    assert_eq!(stdout(source), "42:茶:9\n3:0:17\n".as_bytes());
}

#[test]
fn newtype_arguments_are_checked_even_with_a_known_result_type() {
    let source = include_str!("fixtures/newtype_arguments.gg");
    assert_eq!(
        errors(source),
        [
            "泛型实参数量不符",
            "类型不一致：3 与 4",
            "类型不一致：int 与 byte",
            "类型与 comptime 泛型实参种类不符",
        ]
    );
}

#[test]
fn tuple_variants_infer_arguments_from_payload_and_later_use() {
    let source = include_str!("fixtures/tuple_variant_inference.gg");
    assert_eq!(stdout(source), "42:茶:3\n7:3\n".as_bytes());
}

#[test]
fn tuple_variants_keep_unknown_and_conflicting_arguments_distinct() {
    let source = include_str!("fixtures/tuple_variant_errors.gg");
    assert_eq!(
        errors(source),
        ["声明中的类型变量未能唯一收敛", "类型不一致：3 与 2"]
    );
}

#[test]
fn unit_variants_infer_their_type_and_length_from_context() {
    let source = include_str!("fixtures/unit_variant_inference.gg");
    assert_eq!(stdout(source), b"true:true:9\ntrue:true\n");
}

#[test]
fn unit_variants_need_a_constraint_for_unwritten_arguments() {
    let source = include_str!("fixtures/unit_variant_errors.gg");
    assert_eq!(errors(source), ["声明中的类型变量未能唯一收敛"; 2]);
}

#[test]
fn enum_constructors_do_not_ignore_arguments_attached_to_variants() {
    let source = include_str!("fixtures/variant_arguments.gg");
    assert_eq!(errors(source), ["枚举构造器的泛型实参必须写在枚举名上"; 6]);
}

#[test]
fn indexing_a_qualified_variant_uses_index_and_evaluates_its_argument_once() {
    let source = include_str!("fixtures/qualified_index.gg");
    assert_eq!(stdout(source), b"42:1:43\n44:45:46\n");
}

#[test]
fn indices_on_qualified_values_do_not_disappear_from_type_checking() {
    let source = include_str!("fixtures/qualified_index_errors.gg");
    assert_eq!(
        errors(source),
        [
            "没有适用的 Index 实现",
            "类型不一致：bool 与 int",
            "类型不一致：int 与 Lookup[int]",
        ]
    );
}

#[test]
fn self_construction_and_patterns_preserve_impl_arguments_and_variants() {
    let source = include_str!("fixtures/self_constructors.gg");
    assert_eq!(stdout(source), "42:茶\n2:3\n7:11\n".as_bytes());
}

#[test]
fn self_constructors_check_fields_patterns_and_reapplied_arguments() {
    let source = include_str!("fixtures/self_constructor_errors.gg");
    assert_eq!(
        errors(source),
        [
            "构造器模式类型或形状不符",
            "类型不一致：bool 与 int",
            "类型参数不能再接收泛型实参",
        ]
    );
}

#[test]
fn module_types_and_values_are_not_selected_by_declaration_order() {
    let source = include_str!("fixtures/module_namespaces.gg");
    assert_eq!(stdout(source), b"51:51:9:8\n");
}

#[test]
fn using_one_namespace_does_not_mark_the_other_as_referenced() {
    let source = include_str!("fixtures/module_namespace_lints.gg");
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    let mut messages: Vec<_> = compiled
        .diagnostics()
        .items()
        .iter()
        .map(|d| (d.span().unwrap().line(), d.message()))
        .collect();
    messages.sort_unstable();
    assert_eq!(
        messages,
        [
            (4, "dead_code：`A` 私有声明从未被引用"),
            (6, "dead_code：`B` 私有声明从未被引用"),
        ]
    );
}

#[test]
fn qualified_paths_use_types_and_dot_fields_use_module_values() {
    let source = include_str!("fixtures/qualified_module_root.gg");
    assert_eq!(stdout(source), b"21:29:42\n21:30:31:41\n8:9:10\n41:5\n");
}

#[test]
fn missing_associated_members_do_not_read_same_named_static_fields() {
    let source = include_str!("fixtures/qualified_module_errors.gg");
    assert_eq!(
        errors(source),
        ["未解析名称 `Route.CODE`", "未解析名称 `Tag.CODE`"]
    );
}

#[test]
fn type_paths_do_not_project_fields_from_a_same_named_local() {
    let source = include_str!("fixtures/qualified_local_root.gg");
    assert_eq!(stdout(source), b"1234\n42:42:9:42\n5:8:7:7\n");
}

#[test]
fn type_paths_do_not_write_or_borrow_a_same_named_local_field() {
    let source = include_str!("fixtures/qualified_local_errors.gg");
    assert_eq!(
        errors(source),
        [
            "常量、函数与构造器没有可赋值或取引用的槽",
            "常量、函数与构造器没有可赋值或取引用的槽",
            "常量、函数与构造器没有可赋值或取引用的槽",
            "常量、函数与构造器没有可赋值或取引用的槽",
            "未解析名称 `absent`",
            "未解析名称 `item.CODE`",
        ]
    );
}

#[test]
fn unit_variant_receivers_keep_type_and_length_arguments() {
    let source = include_str!("fixtures/unit_variant_receiver.gg");
    assert_eq!(stdout(source), b"42:7:3\n9:12:8\n");
}

#[test]
fn unit_variant_method_calls_validate_arguments_on_the_enum() {
    let source = include_str!("fixtures/unit_variant_receiver_errors.gg");
    assert_eq!(
        errors(source),
        [
            "关联路径的类型实参数量不符",
            "整数字面量超出目标类型范围",
            "类型与 comptime 泛型实参种类不符",
        ]
    );
}

#[test]
fn indexed_unit_variants_call_the_selected_function_not_the_constructor() {
    let source = include_str!("fixtures/variant_index_call.gg");
    assert_eq!(stdout(source), b"42:1:43\n42:2:43\n");
}

#[test]
fn indexed_variant_calls_require_index_and_a_callable_result() {
    let source = include_str!("fixtures/variant_index_call_errors.gg");
    assert_eq!(
        errors(source),
        [
            "没有适用的 Index 实现",
            "类型不一致：bool 与 int",
            "调用目标不是函数：int",
        ]
    );
}

#[test]
fn prelude_constructors_keep_the_written_payload_and_inactive_type() {
    let source = include_str!("fixtures/prelude_variant_types.gg");
    assert_eq!(
        stdout(source),
        b"true:42\nOk(7):Err(9)\nOk(Some(11)):Err(17)\n"
    );
}

#[test]
fn outer_annotations_do_not_override_explicit_prelude_arguments() {
    let source = include_str!("fixtures/prelude_variant_errors.gg");
    assert_eq!(
        errors(source),
        [
            "关联路径的类型实参数量不符",
            "关联路径的类型实参数量不符",
            "整数字面量超出目标类型范围",
            "类型不一致：byte 与 int",
            "类型不一致：byte 与 string",
            "类型与 comptime 泛型实参种类不符",
        ]
    );
}

#[test]
fn constructor_uses_the_payload_type_before_erasure() {
    let source = include_str!("fixtures/newtype_erasure.gg");
    assert_eq!(stdout(source), b"7:11:13:17\n");
}
