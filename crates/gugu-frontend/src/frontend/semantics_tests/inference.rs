use super::{accepts, frontend};
use crate::QueryEngine;
use gugu_sema::semantics::comptime::eval::ConstantValue;

#[test]
fn failed_operands_keep_only_independent_operator_and_inference_errors() {
    let source = include_str!("fixtures/failed_operands.gg");
    let errors = frontend(&[("main.gg", source)], &QueryEngine::new()).unwrap_err();
    let mut details: Vec<_> = errors
        .iter()
        .map(|error| {
            let span = error.span().expect("操作数错误须有位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (3, 10, "未解析名称 `absent`"),
            (4, 10, "未解析名称 `other`"),
            (5, 9, "未解析名称 `bad`"),
            (6, 14, "未解析名称 `count`"),
            (7, 9, "未解析名称 `result`"),
            (8, 20, "未解析名称 `expected`"),
            (9, 25, "未解析名称 `input`"),
            (13, 1, "声明中的类型变量未能唯一收敛"),
            (15, 9, "未解析名称 `missing`"),
            (16, 9, "移位要求两个整数操作数"),
            (16, 17, "未解析名称 `amount`"),
            (17, 9, "负号要求有符号整数或浮点数"),
        ]
    );
}

#[test]
fn failed_callback_signatures_do_not_mask_independent_inference_and_trait_errors() {
    let source = include_str!("fixtures/failed_callbacks.gg");
    let errors = frontend(&[("main.gg", source)], &QueryEngine::new()).unwrap_err();
    let mut details: Vec<_> = errors
        .iter()
        .map(|error| {
            let span = error.span().expect("回调错误须有位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (8, 9, "类型不一致：bool 与 Option[_]"),
            (9, 9, "类型不一致：fn() Option[int] 与 fn(int) Option[_]"),
            (10, 9, "泛型实参不满足 Fn 可调用签名"),
            (11, 17, "未解析名称 `missing`"),
            (12, 9, "类型不一致：char 与 Option[_]"),
            (13, 21, "未解析名称 `absent`"),
            (14, 9, "Mark 不满足 trait Print"),
            (14, 9, "泛型实参不满足 Fn 可调用签名"),
            (18, 1, "声明中的类型变量未能唯一收敛"),
            (19, 17, "未解析名称 `bad`"),
        ]
    );
}

#[test]
fn calls_report_only_argument_counts_visible_in_source() {
    assert_semantic_errors(
        include_str!("fixtures/visible_call_arity.gg"),
        &[
            (21, 9, "调用实参数量不符：需要 2 个，实际提供 1 个"),
            (22, 9, "调用实参数量不符：需要 0 个，实际提供 2 个"),
            (23, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (24, 9, "调用实参数量不符：需要 1 个，实际提供 0 个"),
            (25, 9, "调用实参数量不符：需要 1 个，实际提供 0 个"),
            (26, 9, "调用实参数量不符：需要 2 个，实际提供 1 个"),
            (27, 9, "调用实参数量不符：需要 1 个，实际提供 0 个"),
            (28, 9, "调用实参数量不符：需要 2 个，实际提供 1 个"),
            (29, 9, "调用实参数量不符：至少需要 1 个，实际提供 0 个"),
            (30, 9, "调用实参数量不符：至少需要 1 个，实际提供 0 个"),
            (31, 9, "调用实参数量不符：至少需要 1 个，实际提供 0 个"),
            (32, 9, "调用实参数量不符：需要 3 个，实际提供 2 个"),
            (33, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (34, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (34, 19, "未解析名称 `missing`"),
            (35, 9, "调用实参数量不符：需要 2 个，实际提供 1 个"),
            (36, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (37, 9, "调用实参数量不符：需要 1 个，实际提供 0 个"),
            (38, 9, "调用实参数量不符：需要 2 个，实际提供 1 个"),
        ],
    );
}

#[test]
fn explicit_pack_arity_keeps_independent_errors_without_a_tuple_mismatch() {
    assert_semantic_errors(
        include_str!("fixtures/explicit_pack_arity.gg"),
        &[
            (6, 25, "数值字面量不能隐式转换到目标类型"),
            (7, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (7, 25, "数值字面量不能隐式转换到目标类型"),
            (8, 9, "调用实参数量不符：需要 3 个，实际提供 2 个"),
            (8, 30, "数值字面量不能隐式转换到目标类型"),
            (9, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (9, 31, "未解析名称 `unknown`"),
            (10, 25, "未解析名称 `nope`"),
            (11, 9, "调用实参数量不符：需要 2 个，实际提供 0 个"),
            (12, 25, "类型不一致：Quiet 与 bool"),
            (13, 9, "Quiet 不满足 trait Print"),
            (13, 9, "调用实参数量不符：需要 2 个，实际提供 1 个"),
            (14, 9, "Quiet 不满足 trait Print"),
            (14, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (15, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (16, 9, "Quiet 不满足 trait Print"),
        ],
    );
}

#[test]
fn unmatched_arguments_leave_outer_and_inner_inference_errors_visible() {
    assert_semantic_errors(
        include_str!("fixtures/unmatched_call_values.gg"),
        &[
            (5, 9, "调用实参数量不符：需要 1 个，实际提供 2 个"),
            (8, 9, "调用实参数量不符：需要 2 个，实际提供 3 个"),
            (10, 1, "声明中的类型变量未能唯一收敛"),
            (11, 9, "调用实参数量不符：需要 1 个，实际提供 2 个"),
            (13, 1, "声明中的类型变量未能唯一收敛"),
            (15, 9, "调用实参数量不符：需要 1 个，实际提供 2 个"),
            (18, 9, "调用实参数量不符：需要 1 个，实际提供 2 个"),
            (18, 18, "未解析名称 `no_such_argument`"),
        ],
    );
}

#[test]
fn positional_constructors_report_shape_or_count_and_check_all_arguments() {
    assert_semantic_errors(
        include_str!("fixtures/positional_constructor_arity.gg"),
        &[
            (7, 9, "构造器实参数量不符：需要 1 个，实际提供 0 个"),
            (8, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (9, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (9, 18, "未解析名称 `missing`"),
            (
                10,
                9,
                "记录构造器不能按位置传参；请用 `{ 字段名: 值 }` 初始化",
            ),
            (
                11,
                9,
                "记录构造器不能按位置传参；请用 `{ 字段名: 值 }` 初始化",
            ),
            (11, 22, "未解析名称 `unknown`"),
            (12, 9, "构造器实参数量不符：需要 2 个，实际提供 1 个"),
            (13, 9, "构造器实参数量不符：需要 2 个，实际提供 3 个"),
            (13, 29, "未解析名称 `y`"),
            (
                14,
                9,
                "记录构造器不能按位置传参；请用 `{ 字段名: 值 }` 初始化",
            ),
            (
                15,
                9,
                "记录构造器不能按位置传参；请用 `{ 字段名: 值 }` 初始化",
            ),
            (15, 21, "未解析名称 `bad`"),
            (16, 9, "构造器实参数量不符：需要 0 个，实际提供 1 个"),
            (16, 20, "未解析名称 `unseen`"),
            (17, 9, "构造器实参数量不符：需要 1 个，实际提供 0 个"),
            (18, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (18, 14, "未解析名称 `m`"),
            (18, 17, "未解析名称 `n`"),
            (19, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (19, 27, "未解析名称 `p`"),
            (19, 30, "未解析名称 `q`"),
            (20, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (20, 12, "未解析名称 `a`"),
            (20, 15, "未解析名称 `b`"),
            (21, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (21, 13, "未解析名称 `z`"),
            (21, 16, "未解析名称 `w`"),
            (22, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (22, 31, "类型不一致：bool 与 int"),
            (22, 38, "未解析名称 `extra`"),
            (25, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (26, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (27, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (
                28,
                9,
                "记录构造器不能按位置传参；请用 `{ 字段名: 值 }` 初始化",
            ),
            (29, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (30, 26, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (30, 31, "类型不一致：bool 与 int"),
            (33, 1, "声明中的类型变量未能唯一收敛"),
            (34, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
            (36, 1, "声明中的类型变量未能唯一收敛"),
            (38, 9, "构造器实参数量不符：需要 1 个，实际提供 2 个"),
        ],
    );
}

#[test]
fn missing_or_malformed_arguments_explain_only_their_own_generic_variables() {
    let source = include_str!("fixtures/failed_argument_shapes.gg");
    let errors = frontend(&[("main.gg", source)], &QueryEngine::new()).unwrap_err();
    let mut details: Vec<_> = errors
        .iter()
        .map(|error| {
            let span = error.span().expect("泛型实参错误须有位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (11, 14, "类型不一致：bool 与 Option[_]"),
            (12, 14, "未解析名称 `missing`"),
            (13, 14, "数值字面量不能隐式转换到目标类型"),
            (14, 9, "调用实参数量不符：需要 1 个，实际提供 0 个"),
            (15, 16, "类型不一致：bool 与 (_, bool)"),
            (16, 20, "类型不一致：bool 与 Option[_]"),
            (17, 14, "未解析名称 `unknown`"),
            (18, 9, "Mark 不满足 trait Print"),
            (18, 15, "类型不一致：bool 与 Option[_]"),
            (22, 1, "声明中的类型变量未能唯一收敛"),
            (23, 15, "类型不一致：bool 与 Option[_]"),
        ]
    );
}

#[track_caller]
fn assert_semantic_errors(source: &str, expected: &[(u32, u32, &str)]) {
    use crate::{CompileRequest, Compiler, TargetName};
    let output = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!output.is_success());
    let mut details: Vec<_> = output
        .diagnostics()
        .items()
        .iter()
        .map(|error| {
            let span = error.span().expect("诊断必须保留源码位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(details, expected);
}

#[test]
fn failed_calls_check_unmatched_arguments_once_without_masking_nested_errors() {
    assert_semantic_errors(
        include_str!("fixtures/failed_call_values.gg"),
        &[
            (13, 9, "未解析名称 `absent`"),
            (13, 16, "未解析名称 `missing`"),
            (14, 9, "Record 没有适用的方法 `value`"),
            (14, 17, "未解析名称 `missing`"),
            (15, 9, "调用目标不是函数：bool"),
            (15, 22, "未解析名称 `missing`"),
            (18, 9, "Record 没有适用的方法 `absent`"),
            (18, 18, "未解析名称 `missing`"),
            (19, 9, "Record 没有适用的方法 `absent`"),
            (19, 24, "未解析名称 `missing`"),
            (20, 9, "无 self 的关联函数只能通过类型或 trait 的 :: 调用"),
            (20, 15, "未解析名称 `missing`"),
            (21, 11, "类型没有字段 `ghost`"),
            (21, 24, "未解析名称 `missing`"),
            (24, 21, "未解析名称 `unbound`"),
            (24, 30, "未解析名称 `missing`"),
            (25, 9, "int 没有适用的方法 `read`"),
            (25, 24, "未解析名称 `missing`"),
            (26, 9, "Record 没有适用的方法 `wrong`"),
            (26, 25, "未解析名称 `missing`"),
            (28, 1, "声明中的类型变量未能唯一收敛"),
            (29, 9, "Record 没有适用的方法 `absent`"),
            (31, 1, "声明中的类型变量未能唯一收敛"),
            (33, 9, "Record 没有适用的方法 `absent`"),
            (39, 9, "UFCS trait 实参数量不符"),
            (39, 26, "未解析名称 `unbound`"),
            (39, 35, "未解析名称 `missing`"),
            (40, 15, "未解析名称 `MissingType`"),
            (40, 34, "未解析名称 `unbound`"),
            (40, 43, "未解析名称 `missing`"),
            (41, 9, "trait 关联调用缺少可唯一推断的 Self"),
            (41, 25, "未解析名称 `missing`"),
            (42, 9, "Record 没有适用的方法 `absent`"),
            (42, 55, "未解析名称 `missing`"),
            (43, 9, "Record 没有适用的方法 `absent`"),
            (43, 58, "未解析名称 `unknown`"),
            (45, 1, "声明中的类型变量未能唯一收敛"),
            (46, 9, "Option[_] 没有适用的方法 `read`"),
            (46, 27, "未解析名称 `missing`"),
        ],
    );
}

#[test]
fn missing_associated_functions_do_not_leave_unbound_prefix_parameters() {
    assert_semantic_errors(
        include_str!("fixtures/failed_qualified_calls.gg"),
        &[
            (10, 9, "Vec[_] 没有适用的方法 `absent`"),
            (11, 9, "Token[_] 没有适用的方法 `absent`"),
            (12, 9, "HashMap[_, _] 没有适用的方法 `absent`"),
            (15, 1, "声明中的类型变量未能唯一收敛"),
            (16, 9, "Token[_] 没有适用的方法 `absent`"),
            (20, 1, "声明中的类型变量未能唯一收敛"),
            (21, 9, "Token[byte] 没有适用的方法 `absent`"),
        ],
    );
}

#[test]
fn unresolved_trait_leaves_do_not_hide_siblings_or_enable_negative_impls() {
    assert_semantic_errors(
        include_str!("fixtures/unknown_trait_leaves.gg"),
        &[
            (8, 1, "声明中的类型变量未能唯一收敛"),
            (12, 1, "声明中的类型变量未能唯一收敛"),
            (13, 5, "Key 不满足 trait Debug"),
            (14, 5, "Key 不满足 trait Debug"),
            (17, 1, "声明中的类型变量未能唯一收敛"),
            (18, 9, "未解析名称 `missing`"),
            (20, 5, "Key 不满足 trait Print"),
            (24, 5, "Key 不满足 trait Debug"),
            (26, 5, "Key 不满足 trait Debug"),
            (35, 1, "声明中的类型变量未能唯一收敛"),
            (37, 33, "未解析名称 `unknown`"),
        ],
    );
}

#[test]
fn diagnostics_show_trait_arguments_in_erased_and_projected_types() {
    assert_semantic_errors(
        include_str!("fixtures/diagnostic_trait_types.gg"),
        &[
            (9, 51, "类型不一致：dyn Choice[int] 与 dyn Choice[bool]"),
            (
                10,
                67,
                "类型不一致：Option[<T as Select[Result[byte, int]]>::Item] 与 int",
            ),
            (
                11,
                64,
                "类型不一致：<T as Select[int]>::Item 与 <U as Select[bool]>::Item",
            ),
            (12, 39, "dyn Choice[int] 没有适用的方法 `missing`"),
            (13, 38, "类型不一致：<T as Add[T]>::Output 与 bool"),
            (15, 13, "Token 不满足 trait Need[&dyn Choice[bool]]"),
        ],
    );
}

#[test]
fn method_bounds_repeat_only_at_distinct_sites_or_with_distinct_arguments() {
    assert_semantic_errors(
        include_str!("fixtures/method_bound_diagnostics.gg"),
        &[
            (10, 13, "Key 不满足 trait Ord"),
            (10, 13, "Key 不满足 trait StableOrd"),
            (11, 9, "Key 不满足 trait Ord"),
            (11, 9, "Key 不满足 trait StableOrd"),
            (12, 9, "BTreeMap[Key, _] 没有适用的方法 `insert`"),
            (13, 5, "Key 不满足 trait Accept[bool]"),
            (13, 5, "Key 不满足 trait Accept[int]"),
        ],
    );
}

#[test]
fn unmatched_pattern_positions_keep_nested_bindings_and_independent_errors() {
    assert_semantic_errors(
        include_str!("fixtures/unmatched_pattern_slots.gg"),
        &[
            (4, 9, "元组模式长度不符"),
            (6, 12, "构造器模式字段数不符"),
            (7, 9, "引用模式要求引用类型"),
            (9, 12, "未知模式构造器"),
            (10, 9, "未知结构体模式"),
            (12, 23, "模式字段 `unknown` 不存在"),
            (14, 23, "模式字段 `how` 不存在"),
            (16, 17, "模式字段 `z` 不存在"),
            (16, 27, "模式重复绑定同一个名字"),
            (18, 17, "模式字段 `u` 不存在"),
            (18, 25, "or 模式必须绑定相同名字及类型"),
            (20, 9, "数组模式要求数组或切片"),
            (23, 9, "元组模式要求元组类型"),
            (25, 17, "模式字段 `z` 不存在"),
            (25, 30, "模式字面量与目标类型不兼容或超出范围"),
            (27, 9, "未解析名称 `unrelated`"),
        ],
    );
}

#[test]
fn invalid_record_field_names_do_not_leak_or_fall_back_to_outer_bindings() {
    assert_semantic_errors(
        include_str!("fixtures/unmatched_pattern_scopes.gg"),
        &[
            (6, 9, "元组模式长度不符"),
            (8, 9, "省略字段必须使用 .."),
            (8, 23, "模式字段 `third` 不存在"),
            (10, 9, "未解析名称 `third`"),
            (11, 12, "构造器模式字段数不符"),
            (12, 9, "未解析名称 `trailing`"),
            (13, 12, "未知模式构造器"),
            (13, 22, "or 模式必须绑定相同名字及类型"),
            (14, 31, "模式字段 `bad` 不存在"),
            (14, 36, "未知模式构造器"),
            (16, 9, "未解析名称 `outside`"),
            (19, 9, "符号长度数组模式只支持无前后缀的 rest"),
            (22, 9, "符号长度数组模式只支持无前后缀的 rest"),
            (22, 10, "模式字面量与目标类型不兼容或超出范围"),
        ],
    );
}

#[test]
fn record_initializers_report_missing_and_unknown_fields_instead_of_union_counts() {
    assert_semantic_errors(
        include_str!("fixtures/record_initializer_fields.gg"),
        &[
            (5, 9, "缺少字段 `age`"),
            (6, 9, "缺少字段 `name`"),
            (7, 9, "缺少字段 `name`、`age`"),
            (8, 29, "构造器没有字段 `aeg`；缺少字段 `age`"),
            (9, 37, "构造器没有字段 `extra`"),
            (10, 29, "重复初始化字段 `name`；首次初始化在 10:18"),
            (11, 9, "缺少字段 `weight`"),
            (12, 36, "构造器没有字段 `id`；缺少字段 `user`"),
            (13, 37, "构造器没有字段 `extra`"),
            (13, 44, "未解析名称 `missing`"),
            (14, 29, "构造器没有字段 `bad`；缺少字段 `age`"),
            (15, 37, "构造器没有字段 `spare`"),
            (15, 50, "重复初始化字段 `spare`；首次初始化在 15:37"),
            (15, 57, "未解析名称 `absent`"),
            (17, 1, "声明中的类型变量未能唯一收敛"),
            (18, 37, "构造器没有字段 `extra`"),
            (20, 1, "声明中的类型变量未能唯一收敛"),
            (22, 37, "构造器没有字段 `extra`"),
        ],
    );
}

#[test]
fn duplicate_record_initializers_point_to_the_first_enabled_field() {
    assert_semantic_errors(
        include_str!("fixtures/duplicate_record_initializers.gg"),
        &[
            (10, 9, "重复初始化字段 `value`；首次初始化在 9:21"),
            (11, 9, "重复初始化字段 `value`；首次初始化在 9:21"),
            (13, 48, "重复初始化字段 `value`；首次初始化在 13:38"),
        ],
    );
}

#[test]
fn missing_initializer_fields_only_name_visible_declarations() {
    let errors = frontend(
        &[
            ("main.gg", include_str!("fixtures/record_external_main.gg")),
            (
                "shapes.gg",
                include_str!("fixtures/record_external_shapes.gg"),
            ),
        ],
        &QueryEngine::new(),
    )
    .unwrap_err();
    let mut details: Vec<_> = errors
        .iter()
        .map(|error| {
            let span = error.span().expect("缺少字段时保留构造位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (4, 9, "当前模块不能直接构造含私有字段的值"),
            (5, 9, "缺少字段 `id`；当前模块不能直接构造含私有字段的值"),
            (
                6,
                32,
                "构造器没有字段 `title`；当前模块不能直接构造含私有字段的值"
            ),
        ]
    );
}

#[test]
fn deferred_closures_still_require_initialization_on_each_path() {
    let source = include_str!("fixtures/deferred_local_captures.gg");
    let partial = source.replace("value = 42", "_ = 42");
    assert_semantic_errors(&partial, &[(20, 16, "调用闭包时捕获槽尚未初始化")]);
}

#[test]
fn deferred_blocks_report_each_error_once_across_exits() {
    assert_semantic_errors(
        include_str!("fixtures/deferred_diagnostics.gg"),
        &[
            (5, 13, "未解析名称 `absent`"),
            (6, 13, "读取未初始化的局部槽"),
            (7, 13, "未解析名称 `absent`"),
            (8, 26, "类型不一致：bool 与 int"),
            (24, 17, "未解析名称 `unresolved`"),
            (25, 17, "读取未初始化的局部槽"),
            (38, 13, "未解析名称 `absent`"),
            (41, 13, "未解析名称 `absent`"),
        ],
    );
}

#[test]
fn local_suggestions_respect_scope_shadowing_and_initialization() {
    assert_semantic_errors(
        include_str!("fixtures/local_near_spelling.gg"),
        &[
            (4, 9, "未解析名称 `totla`；此处有相近的局部名 `total`"),
            (5, 5, "未解析名称 `toatl`；此处有相近的局部名 `total`"),
            (6, 9, "未解析名称 `lenght`；此处有相近的局部名 `length`"),
            (7, 9, "未解析名称 `lengt`；此处有相近的局部名 `length`"),
            (8, 27, "未解析名称 `totl`；此处有相近的局部名 `total`"),
            (12, 13, "未解析名称 `totel`；此处有相近的局部名 `total`"),
            (14, 13, "未解析名称 `totel`"),
            (17, 9, "未解析名称 `totel`；此处有相近的局部名 `total`"),
            (18, 9, "未解析名称 `totem`"),
            (19, 9, "未解析名称 `foward`"),
            (23, 9, "未解析名称 `its`"),
            (26, 9, "未解析名称 `num`"),
            (29, 9, "未解析名称 `engien.power`"),
            (33, 9, "未解析名称 `sapre`"),
            (34, 5, "未解析名称 `sapre`；此处有相近的局部名 `spare`"),
            (35, 9, "读取未初始化的局部槽"),
            (42, 9, "未解析名称 `totla`"),
        ],
    );
}

#[test]
fn method_typo_hints_follow_call_form_arity_and_independent_errors() {
    assert_semantic_errors(
        include_str!("fixtures/method_near_spelling.gg"),
        &[
            (21, 9, "Counter 没有适用的方法 `totla`；是否想写 `total`？"),
            (22, 9, "Counter 没有适用的方法 `totl`；是否想写 `total`？"),
            (23, 9, "Counter 没有适用的方法 `tottal`；是否想写 `total`？"),
            (24, 9, "Counter 没有适用的方法 `totil`；是否想写 `total`？"),
            (25, 9, "Counter 没有适用的方法 `reax`"),
            (26, 9, "Counter 没有适用的方法 `apend`"),
            (27, 9, "Counter 没有适用的方法 `apend`；是否想写 `append`？"),
            (28, 9, "Counter 没有适用的方法 `cretae`"),
            (29, 9, "Counter 没有适用的方法 `noitce`"),
            (30, 9, "Counter 没有适用的方法 `to`"),
            (32, 9, "Counter 没有适用的方法 `totla`；是否想写 `total`？"),
            (33, 9, "Counter 没有适用的方法 `totla`"),
            (34, 9, "Counter 没有适用的方法 `apend`；是否想写 `append`？"),
            (34, 17, "未解析名称 `missing`"),
        ],
    );
}

#[test]
fn external_method_typo_hints_exclude_hidden_and_disabled_candidates() {
    let errors = frontend(
        &[
            ("main.gg", include_str!("fixtures/method_near_external.gg")),
            ("shapes.gg", include_str!("fixtures/method_near_shapes.gg")),
        ],
        &QueryEngine::new(),
    )
    .unwrap_err();
    let mut details: Vec<_> = errors
        .iter()
        .map(|error| {
            let span = error.span().expect("方法调用须有源码位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (
                6,
                9,
                "Counter 没有适用的方法 `display_same`；是否想写 `display_name`？"
            ),
            (7, 9, "Counter 没有适用的方法 `inner_coun`"),
            (8, 9, "Counter 没有适用的方法 `display_gam`"),
            (9, 9, "不能访问私有固有方法"),
        ]
    );
}

#[test]
fn pattern_field_hints_follow_the_selected_record_and_exclude_written_names() {
    assert_semantic_errors(
        include_str!("fixtures/pattern_near_spelling.gg"),
        &[
            (16, 16, "模式字段 `tilte` 不存在；是否想写 `title`？"),
            (18, 16, "模式字段 `titel` 不存在；是否想写 `title`？"),
            (20, 16, "模式字段 `tite` 不存在；是否想写 `title`？"),
            (21, 26, "模式字段 `titel` 不存在"),
            (22, 16, "模式字段 `titel` 不存在"),
            (23, 16, "模式字段 `sount` 不存在"),
            (24, 16, "模式字段 `ix` 不存在"),
            (25, 16, "模式字段 `unknown` 不存在"),
            (26, 26, "模式字段 `tilte` 不存在；是否想写 `title`？"),
            (27, 26, "模式字段 `title` 不存在"),
            (28, 26, "模式字段 `tilte` 不存在；是否想写 `tilde`？"),
            (29, 9, "省略字段必须使用 .."),
            (29, 16, "模式字段 `titel` 不存在；是否想写 `title`？"),
            (30, 9, "未解析名称 `unrelated`"),
        ],
    );
}

#[test]
fn field_suggestions_require_one_edit_and_one_visible_candidate() {
    assert_semantic_errors(
        include_str!("fixtures/field_near_spelling.gg"),
        &[
            (12, 14, "类型没有字段 `tilte`；是否想写 `title`？"),
            (13, 14, "类型没有字段 `titl`；是否想写 `title`？"),
            (14, 14, "类型没有字段 `tittle`；是否想写 `title`？"),
            (15, 14, "类型没有字段 `titla`；是否想写 `title`？"),
            (16, 14, "类型没有字段 `xtitle`；是否想写 `title`？"),
            (17, 14, "类型没有字段 `itle`；是否想写 `title`？"),
            (18, 9, "类型没有字段 `tite`；是否想写 `title`？"),
            (19, 10, "类型没有字段 `titel`；是否想写 `title`？"),
            (20, 14, "类型没有字段 `sount`"),
            (21, 14, "类型没有字段 `unrelated`"),
            (22, 14, "类型没有字段 `ix`"),
            (23, 16, "类型没有字段 `titel`"),
            (24, 14, "类型没有字段 `titel`；是否想写 `title`？"),
        ],
    );
}

#[test]
fn external_field_suggestions_ignore_private_and_disabled_candidates() {
    let errors = frontend(
        &[
            ("main.gg", include_str!("fixtures/field_near_external.gg")),
            ("shapes.gg", include_str!("fixtures/field_near_shapes.gg")),
        ],
        &QueryEngine::new(),
    )
    .unwrap_err();
    let mut details: Vec<_> = errors
        .iter()
        .map(|error| {
            let span = error.span().expect("字段访问须有源码位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (
                6,
                15,
                "类型没有字段 `display_same`；是否想写 `display_name`？"
            ),
            (7, 15, "类型没有字段 `inner_coun`"),
            (8, 15, "类型没有字段 `display_gam`"),
            (9, 15, "不能访问私有字段"),
            (
                11,
                16,
                "模式字段 `display_same` 不存在；是否想写 `display_name`？"
            ),
            (13, 16, "模式字段 `inner_coun` 不存在"),
            (15, 16, "模式字段 `display_gam` 不存在"),
            (17, 16, "模式不能点名私有字段"),
            (19, 16, "模式字段 `display_same` 不存在"),
        ]
    );
}

#[test]
fn invalid_patterns_reserve_only_their_recognized_bindings() {
    assert_semantic_errors(
        include_str!("fixtures/invalid_pattern_names.gg"),
        &[
            (9, 13, "构造器模式类型或形状不符"),
            (15, 13, "模式重复绑定同一个名字"),
            (17, 9, "数组模式长度不符"),
            (19, 9, "省略字段必须使用 .."),
            (22, 9, "数组模式长度不符"),
            (24, 9, "未解析名称 `absent`"),
            (28, 19, "or 模式必须绑定相同名字及类型"),
            (31, 9, "未解析名称 `outside`"),
        ],
    );
}

#[test]
fn failed_arguments_leave_other_bounds_and_inference_failures_visible() {
    use crate::{CompileRequest, Compiler, TargetName};
    let source = include_str!("fixtures/failed_inference.gg");
    let output = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    let mut errors: Vec<_> = output
        .diagnostics()
        .items()
        .iter()
        .map(|error| (error.span().expect("错误须有位置").line(), error.message()))
        .collect();
    errors.sort_unstable();
    assert_eq!(
        errors,
        [
            (19, "未解析名称 `absent`"),
            (20, "Mark 不满足 trait Print"),
            (20, "未解析名称 `bad`"),
            (21, "Mark 不满足 trait Debug"),
            (21, "未解析名称 `nope`"),
            (22, "未解析名称 `missing`"),
            (23, "未解析名称 `unknown`"),
            (24, "未解析名称 `unbound`"),
        ]
    );

    let unrelated = "fn id[T](x: T) T = x\nfn unset[T]() Option[T] = None\n\
                      fn main() { _ = id(missing); _ = unset() }";
    let failure = frontend(&[("main.gg", unrelated)], &QueryEngine::new()).unwrap_err();
    assert!(
        failure
            .iter()
            .any(|error| error.message() == "声明中的类型变量未能唯一收敛"),
        "{failure:?}"
    );
}

#[test]
fn inferred_constants_accept_comptime_blocks_and_lexical_bindings() {
    let source = include_str!("fixtures/const_comptime_blocks.gg");
    let output = frontend(&[("main.gg", source)], &QueryEngine::new())
        .expect("const 块的类型与编译期局部绑定一致");
    let values: Vec<_> = output
        .semantics
        .early_constants
        .constants
        .iter()
        .filter(|entry| entry.key.expr == u32::MAX)
        .map(|entry| entry.value.clone())
        .collect();
    for expected in [
        ConstantValue::Int(3),
        ConstantValue::Int(9),
        ConstantValue::Int(7),
        ConstantValue::Int(120),
        ConstantValue::Bool(true),
        ConstantValue::String("gugu".to_owned()),
        ConstantValue::Tuple(vec![ConstantValue::Int(2), ConstantValue::Bool(true)]),
        ConstantValue::Unit,
    ] {
        assert!(values.contains(&expected), "缺少 {expected:?}：{values:?}");
    }
}

#[test]
fn failed_receivers_still_check_indices_endpoints_and_known_types() {
    let source = include_str!("fixtures/failed_receiver.gg");
    let errors = frontend(&[("main.gg", source)], &QueryEngine::new()).unwrap_err();
    let mut details: Vec<_> = errors
        .iter()
        .map(|error| {
            let span = error.span().expect("访问错误须有位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (6, 9, "未解析名称 `missing`"),
            (6, 26, "类型不一致：bool 与 int"),
            (6, 33, "类型不一致：bool 与 int"),
            (7, 10, "未解析名称 `other`"),
            (7, 19, "未解析名称 `unknown`"),
            (8, 7, "类型没有字段 `absent`"),
            (8, 14, "类型不一致：bool 与 int"),
            (9, 11, "类型没有字段 `nope`"),
            (10, 9, "类型没有字段 `nope`"),
            (11, 9, "没有适用的 Index 实现"),
            (12, 9, "此类型不支持切片"),
        ]
    );
}

#[test]
fn local_field_access_does_not_inherit_a_shadowed_global_late_dependency() {
    let source = include_str!("fixtures/constant_field_shadow.gg");
    assert!(accepts(source));
    assert!(accepts(&source.replace("_0.n", "(_0).n")));
    assert!(!accepts(
        "struct Stats { n: int }\nconst DATA: Stats = Stats { n: type_id_count() }\n\
         const SIZE: int = DATA.n\nfn main() { let a: [byte; SIZE] = [0; SIZE]\n _ = a }"
    ));
}

#[test]
fn constant_local_paths_reject_unknown_fields_and_invalid_length_queries() {
    for expression in [
        "record.missing",
        "record.x.other",
        "record.x.len()",
        "record.name.len(1)",
    ] {
        let source = format!(
            "struct Record {{ x: int, name: string }}\n\
             const VALUE = comptime {{ let record = Record {{ x: 1, name: \"a\" }}\n {expression} }}\n\
             fn main() {{ _ = VALUE }}"
        );
        assert!(!accepts(&source), "不应接受：{expression}");
    }
}

#[test]
fn type_id_numbers_in_unselected_branches_are_not_early_lengths() {
    for call in [
        "ID.as_int()",
        "(ID).as_int()",
        "number(ID)",
        "{ let id = ID; if id < type_id[bool]() { 1 } else { 2 } }",
    ] {
        let source = format!(
            "fn number(id: TypeId) int = id.as_int()\n\
             const ID = type_id[int]()\n\
             const N = if true {{ 3 }} else {{ {call} }}\n\
             fn main() {{ let data: [byte; N] = [0; 3]; _ = data }}"
        );
        let errors = frontend(&[("main.gg", &source)], &QueryEngine::new()).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.code() == crate::DiagnosticCode::LateComptime),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn same_name_record_method_does_not_require_a_frozen_type_number() {
    for target in ["value", "(value)"] {
        let source = format!(
            "struct Tag {{ x: int }}\n\
             impl Tag {{ fn as_int(self: Self) int = self.x }}\n\
             fn bound(value: Tag) int = if true {{ 3 }} else {{ {target}.as_int() }}\n\
             fn main() {{ let a: [byte; bound(Tag {{ x: 1 }})] = [0; 3]; _ = a }}"
        );
        assert!(accepts(&source), "{source}");
    }
}

#[test]
fn unsupported_record_methods_are_not_reported_as_type_id_operations() {
    let source = "struct Tag { value: int }\n\
                  impl Tag { fn len(self: Self, n: int) int = self.value + n }\n\
                  const N = (Tag { value: 3 }).len(4)\nfn main() { _ = N }";
    let errors = frontend(&[("main.gg", source)], &QueryEngine::new()).unwrap_err();
    assert!(
        errors.iter().any(|error| {
            error.code() == crate::DiagnosticCode::InvalidExpression
                && error.message().contains("无法在编译期调用方法 `len`")
        }),
        "{errors:?}"
    );
}

#[test]
fn inferred_constant_calls_distinguish_forward_references_and_shape_conflicts() {
    fn check(source: &str, expected: Option<crate::DiagnosticCode>) {
        let errors = frontend(&[("main.gg", source)], &QueryEngine::new())
            .err()
            .unwrap_or_default();
        assert_eq!(
            errors.iter().map(|error| error.code()).collect::<Vec<_>>(),
            expected.as_slice(),
            "{source}: {errors:?}"
        );
    }

    for (argument, valid) in [("3", true), ("X", false)] {
        let source = format!(
            "fn id[T](x: T) T = x\n\
             const X = comptime {{ id(Y) }}\nconst Y = comptime {{ id({argument}) }}\n\
             fn main() {{ _ = X }}"
        );
        check(
            &source,
            (!valid).then_some(crate::DiagnosticCode::InvalidDeclaration),
        );
    }
    for (length, valid) in [(2, true), (3, false)] {
        let source = format!(
            "fn make[comptime n: int]() [int; n] = [7; n]\n\
             const X = comptime {{ if true {{ make::[2]() }} else {{ make::[{length}]() }} }}\n\
             fn main() {{ _ = X }}"
        );
        check(
            &source,
            (!valid).then_some(crate::DiagnosticCode::InvalidExpression),
        );
    }
}

#[test]
fn inferred_comptime_blocks_reject_cycles_and_inconsistent_branches() {
    for source in [
        "const X = comptime { X }\nfn main() {}",
        "const X = comptime { Y }\nconst Y = comptime { X }\nfn main() {}",
        "const X = comptime { if true { 1 } else { false } }\nfn main() {}",
    ] {
        assert!(!accepts(source), "非法常量不应通过：{source}");
    }
}

#[test]
fn impl_callable_bounds_and_dependent_projections_share_the_generic_scope() {
    assert!(accepts(include_str!("fixtures/impl_callable_bounds.gg")));
    assert!(!accepts(
        "struct Callback[F] { f: F }\nimpl[F: Fn(int) int] Callback[F] { fn run(self, n: int) int = (self.f)(n) }\nfn main() { let callback = Callback { f: 1 }\n _ = callback.run(2) }"
    ));
    assert!(!accepts(
        "struct Callback[F] { f: F }\nimpl[F: Fn(int) int + Fn(int) bool] Callback[F] { fn run(self) {} }\nfn main() {}"
    ));
}

#[test]
fn call_result_projections_report_concrete_mismatches_and_sibling_errors() {
    assert_semantic_errors(
        include_str!("fixtures/deferred_return_invalid.gg"),
        &[
            (9, 29, "类型不一致：int 与 bool"),
            (10, 54, "整数字面量超出目标类型范围"),
        ],
    );
}

#[test]
fn call_result_mismatches_point_to_each_complete_call_once() {
    let source = include_str!("fixtures/result_mismatch.gg");
    let errors = frontend(&[("main.gg", source)], &QueryEngine::new()).unwrap_err();
    let mut details: Vec<_> = errors
        .iter()
        .map(|error| {
            assert_eq!(error.code(), crate::DiagnosticCode::InvalidExpression);
            let span = error.span().expect("类型不匹配须指出表达式");
            (
                span.line(),
                &source[span.start() as usize..span.end() as usize],
                error.message(),
            )
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (10, "read()", "类型不一致：int 与 string"),
            (11, "read()", "类型不一致：int 与 string"),
            (12, "pair()", "类型不一致：bool 与 string"),
            (12, "pair()", "类型不一致：int 与 string"),
            (13, "false", "类型不一致：bool 与 int"),
            (13, "unary(false)", "类型不一致：int 与 string"),
            (14, "read()", "类型不一致：int 与 bool"),
        ]
    );
}

#[test]
fn comparison_inference_respects_numeric_ranges_and_explicit_types() {
    for expression in [
        "value == Some(256)",
        "Some(-1) < value",
        "value != Some(int(7))",
        "Some(u16(7)) >= value",
    ] {
        let source =
            format!("fn main() {{ let value: Option[byte] = Some(7)\n _ = {expression} }}");
        let errors = frontend(&[("main.gg", &source)], &QueryEngine::new()).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.code() == crate::DiagnosticCode::InvalidExpression),
            "不能隐式转换已定型数值或越界字面量：{expression}，{errors:?}"
        );
    }
}

#[test]
fn compatible_and_blanket_bounds_still_require_method_disambiguation() {
    let source = include_str!("fixtures/deferred_method_ambiguity.gg");
    let blanket = source.replace("impl Marker for Parcel[int]", "impl[T] Marker for T");
    for input in [source, &blanket] {
        let errors = frontend(&[("main.gg", input)], &QueryEngine::new()).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.message().contains("trait 方法候选不唯一")),
            "不能用推断变量排除仍可匹配的实现：{errors:?}"
        );
    }
}

#[test]
fn caller_parameters_cannot_prove_fixed_trait_arguments_or_lengths() {
    assert_semantic_errors(
        include_str!("fixtures/trait_argument_scope_invalid.gg"),
        &[
            (11, 5, "Box[X] 不满足 trait Single[int]"),
            (12, 5, "Box[X] 不满足 trait Repeated[(int, bool, int)]"),
            (13, 5, "Box[X] 不满足 trait Repeated[(int, X, bool)]"),
            (21, 5, "Slots[L] 不满足 trait Shape[([int; 3], [int; 2])]"),
        ],
    );
}

#[test]
fn rejected_projection_candidate_does_not_hide_a_valid_concrete_impl() {
    frontend(
        &[(
            "main.gg",
            include_str!("fixtures/trait_projection_candidate.gg"),
        )],
        &QueryEngine::new(),
    )
    .expect("否定 bound 应排除 blanket 候选，但不阻止独立的具体 impl");
}

#[test]
fn trait_projection_cycles_reject_recursive_impl_proofs() {
    let errors = frontend(
        &[(
            "main.gg",
            include_str!("fixtures/trait_projection_cycle.gg"),
        )],
        &QueryEngine::new(),
    )
    .unwrap_err();
    assert!(
        errors.iter().any(|error| {
            error.code() == crate::DiagnosticCode::InvalidType && error.message().contains("trait")
        }),
        "循环约束必须在类型证明阶段被拒绝：{errors:?}"
    );
}
