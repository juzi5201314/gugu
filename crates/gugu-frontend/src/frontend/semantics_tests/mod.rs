use crate::{CompileRequest, Compiler, TargetName};

#[cfg(feature = "slow-tests")]
mod arena;
mod array_init;
#[cfg(feature = "slow-tests")]
mod callable;
#[cfg(feature = "slow-tests")]
mod comptime;
#[cfg(feature = "slow-tests")]
mod discarded_if;
mod expand;
mod hir;
mod inference;
mod lints;
#[cfg(feature = "slow-tests")]
mod opaque;
mod packs;
mod prelude;
#[cfg(feature = "slow-tests")]
mod runtime;
#[cfg(feature = "slow-tests")]
mod signal;
#[cfg(feature = "slow-tests")]
mod src;
mod std_privacy;
#[cfg(feature = "slow-tests")]
mod text;
#[cfg(feature = "slow-tests")]
mod time;
#[cfg(feature = "slow-tests")]
mod traits;
mod type_aliases;
#[cfg(feature = "slow-tests")]
mod unsafety;

pub(super) fn accepts(source: &str) -> bool {
    let c = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    if !c.is_success() {
        eprintln!("{:?}", c.diagnostics().items());
    }
    c.is_success()
}

#[test]
fn if_without_else_statement_and_value_position_contracts() {
    assert!(accepts(
        "fn stmt_block(a: int) { { if a > 3 { panic(\"a\") } }\n _ = a }\n\
         fn nested_if(a: int) { if a > 0 { if a > 1 { panic(\"b\") } }\n _ = a }\n\
         fn arm(a: Option[int]) { match a {\n Some(n) => { if n > 1 { panic(\"c\") } }\n None => {}\n }\n _ = a }\n\
         fn tail(a: int) { if a > 0 { if a > 1 { panic(\"d\") } } }\n\
         fn bodies(a: int) { for j in 0..3 { if j == a { panic(\"e\") } }\n\
         while a > 3 { if a == 9 { panic(\"f\") } }\n\
         loop { if a > 0 { break } } }\n\
         fn main() {}"
    ));
    assert!(!accepts(
        "fn f(b: bool) int { let x = { if b { 1 } }\n x }\nfn main() {}"
    ));
}

#[test]
fn pattern_coverage_preserves_impossible_payloads_behind_ignored_fields() {
    assert!(accepts(include_str!("fixtures/uninhabited_patterns.gg")));
}

fn assert_pattern_errors(source: &str, expected: &[(u32, u32, &str)]) {
    let compilation = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    let mut errors: Vec<_> = compilation
        .diagnostics()
        .items()
        .iter()
        .map(|error| {
            let span = error.span().expect("模式错误须有位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    errors.sort_unstable();
    assert_eq!(errors, expected);
}

#[test]
fn pattern_coverage_still_requires_inhabited_alternatives_and_empty_sequences() {
    assert_pattern_errors(
        include_str!("fixtures/inhabited_patterns.gg"),
        &[
            (4, 47, "match 未穷尽：构造器 `Some` 仍有未覆盖的值"),
            (5, 51, "match 未穷尽：构造器 `Some` 仍有未覆盖的值"),
            (6, 56, "match 未穷尽：构造器 `Some` 仍有未覆盖的值"),
            (7, 46, "match 未穷尽：仍需覆盖 `None`"),
            (
                8,
                46,
                "match 未穷尽：仍需覆盖 `None`（带守卫的臂不计入覆盖）",
            ),
            (9, 34, "match 未穷尽：长度为 0 的切片仍有未覆盖的值"),
            (10, 45, "match 未穷尽：长度为 1 的切片仍有未覆盖的值"),
            (11, 31, "此处必须使用不可驳模式"),
        ],
    );
}

#[test]
fn non_exhaustive_matches_point_to_the_first_uncovered_scalar_constructor_or_length() {
    assert_pattern_errors(
        include_str!("fixtures/uncovered_patterns.gg"),
        &[
            (4, 30, "match 未穷尽：仍需覆盖 `false`"),
            (
                5,
                32,
                "match 未穷尽：仍需覆盖 `true`（带守卫的臂不计入覆盖）",
            ),
            (6, 28, "match 未穷尽：仍需覆盖 `-127`"),
            (
                7,
                30,
                "match 未穷尽：仍需覆盖 `-170141183460469231731687303715884105728`",
            ),
            (8, 34, "match 未穷尽：仍需覆盖 `2`"),
            (9, 32, "match 未穷尽：仍需覆盖 `'A'`"),
            (10, 32, "match 未穷尽：仍需覆盖 `'\\u{e000}'`"),
            (11, 30, "match 未穷尽：仍需覆盖 `Tone::Other`"),
            (12, 32, "match 未穷尽：构造器 `Tone::Cold` 仍有未覆盖的值"),
            (13, 34, "match 未穷尽：长度为 0 的切片仍有未覆盖的值"),
            (14, 35, "match 未穷尽：长度为 1 的切片仍有未覆盖的值"),
            (15, 43, "match 未穷尽：构造器 `Err` 仍有未覆盖的值"),
        ],
    );
}

#[test]
fn failed_pattern_inputs_leave_local_bindings_and_independent_errors_visible() {
    let compilation = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/failed_pattern_inputs.gg"),
        TargetName::X86_64Linux,
    ));
    let mut details: Vec<_> = compilation
        .diagnostics()
        .items()
        .iter()
        .map(|error| {
            let span = error.span().expect("模式输入错误须有位置");
            (span.line(), span.column(), error.message())
        })
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        [
            (5, 24, "未解析名称 `absent`"),
            (7, 38, "未解析名称 `unknown`"),
            (11, 20, "未解析名称 `item`"),
            (12, 11, "未解析名称 `data`"),
            (14, 23, "未解析名称 `other`"),
            (16, 26, "未解析名称 `missing`"),
            (18, 19, "未解析名称 `entries`"),
            (19, 11, "未解析名称 `input`"),
            (20, 13, "模式重复绑定同一个名字"),
            (20, 18, "未解析名称 `pair`"),
            (21, 11, "match 未穷尽：仍需覆盖 `false`"),
            (22, 37, "未解析名称 `broken`"),
            (23, 16, "类型不一致：bool 与 int"),
        ]
    );
}

#[test]
fn float_literal_patterns_explain_why_in_range_values_are_rejected() {
    let source = "fn main() { _ = match 0.5 { -0.25 => 1, 0.75 => 2, _ => 0 } }";
    let compilation = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    let diagnostics = compilation.diagnostics().items();
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    for (error, literal) in diagnostics.iter().zip(["-0.25", "0.75"]) {
        assert_eq!(error.code(), crate::DiagnosticCode::InvalidPattern);
        assert!(error.message().contains("浮点字面量"));
        assert!(error.message().contains("守卫"));
        let span = error.span().expect("应定位到完整浮点字面量");
        assert_eq!(&source[span.start() as usize..span.end() as usize], literal);
    }
}

#[test]
fn float_remainder_is_rejected_before_backend_lowering() {
    let compilation = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        "fn main() { _ = 7.5 % 2.0 }",
        TargetName::X86_64Linux,
    ));
    assert!(!compilation.is_success());
    assert!(
        compilation
            .diagnostics()
            .items()
            .iter()
            .any(|error| error.code() == crate::DiagnosticCode::InvalidExpression),
        "{:?}",
        compilation.diagnostics().items()
    );
}

#[test]
fn float_remainder_impl_cannot_bypass_the_operator_contract() {
    reject_float_remainder_impl(
        "impl Rem[float] for float { type Output = float\n fn rem(self, rhs: float) float = self }\nfn main() {}",
    );
}

#[test]
fn f32_remainder_impl_cannot_bypass_the_operator_contract() {
    reject_float_remainder_impl(
        "impl Rem[f32] for f32 { type Output = f32\n fn rem(self, rhs: f32) f32 = self }\nfn main() {}",
    );
}

#[test]
fn float_remainder_assignment_impl_cannot_bypass_the_operator_contract() {
    reject_float_remainder_impl(
        "impl RemAssign[float] for float { fn rem_assign(self: &Self, rhs: float) {} }\nfn main() {}",
    );
}

#[test]
fn f32_remainder_assignment_impl_cannot_bypass_the_operator_contract() {
    reject_float_remainder_impl(
        "impl RemAssign[f32] for f32 { fn rem_assign(self: &Self, rhs: f32) {} }\nfn main() {}",
    );
}

fn reject_float_remainder_impl(source: &str) {
    let compilation = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compilation.is_success());
    assert!(
        compilation.diagnostics().items().iter().any(|error| {
            error.code() == crate::DiagnosticCode::InvalidDeclaration
                && error.message().contains("浮点不能实现")
        }),
        "{:?}",
        compilation.diagnostics().items()
    );
}

#[test]
fn blanket_remainder_impl_does_not_enable_float_bounds() {
    let compilation = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        "impl[T] Rem[T] for T { type Output = T\n fn rem(self, rhs: T) T = self }\nfn require_rem[T: Rem[T]](value: T) {}\nfn main() { require_rem(7.5) }",
        TargetName::X86_64Linux,
    ));
    assert!(!compilation.is_success());
    assert!(
        compilation
            .diagnostics()
            .items()
            .iter()
            .any(|error| error.message().contains("浮点不能实现")),
        "{:?}",
        compilation.diagnostics().items()
    );
}

/// 逐条断言的语义用例：一条断言一次整体编译（约 1 秒），聚合会让单个测试超过 3 秒上限，
/// 因此一行一个测试。`true` 表示该源码必须被接受，`false` 表示必须被拒绝。
#[cfg(feature = "slow-tests")]
macro_rules! accept_cases {
    ($($name:ident: $accept:literal, $source:literal;)*) => {
        $(
            #[test]
            fn $name() {
                assert_eq!(accepts($source), $accept);
            }
        )*
    };
}

#[cfg(feature = "slow-tests")]
pub(super) use accept_cases;
#[cfg(feature = "slow-tests")]
accept_cases! {
    initialization_merges_only_reachable_predecessors_00: true,
        "fn choose(b: bool) int { let x: int\n if b { x = 1 } else { return 2 }\n x }\nfn main() {}";
    initialization_merges_only_reachable_predecessors_01: false,
        "fn choose(b: bool) int { let x: int\n if b { x = 1 }\n x }\nfn main() {}";
    initialization_merges_only_reachable_predecessors_02: true,
        "fn main() { let x = 1\n let x = x + 1\n _ = x }";
    initialization_merges_only_reachable_predecessors_03: false, "fn main() { let x: int\n _ = x }";
}
#[cfg(feature = "slow-tests")]
accept_cases! {
    panic_requires_a_string_argument_00: true, "fn main() { panic(\"bug\") }";
    panic_requires_a_string_argument_01: false, "fn main() { panic(42) }";
    panic_requires_a_string_argument_02: false, "fn main() { panic() }";
}

#[cfg(feature = "slow-tests")]
#[test]
fn boolean_product_coverage_is_structural() {
    assert!(accepts(
        "fn f(t: (bool, bool)) int { match t { (true, _) => 1\n (false, true) => 2\n (false, false) => 3 } }\nfn main() {}"
    ));
    assert!(!accepts(
        "fn f(t: (bool, bool)) int { match t { (true, _) => 1\n (false, true) => 2 } }\nfn main() {}"
    ));
    assert!(!accepts(
        "fn f(b: bool) int { match b { true => 1, false if b => 2 } }\nfn main() {}"
    ));
}
#[cfg(feature = "slow-tests")]
#[test]
fn operators_and_loop_exit_types_are_checked() {
    assert!(!accepts("fn main() { let x = true + false }"));
    assert!(!accepts(
        "fn main() { let x = if true { 1 } else { false } }"
    ));
    assert!(accepts("fn f() int { loop { break 3 } }\nfn main() {}"));
    assert!(!accepts("fn main() { while true { break 3 } }"));
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    initializers_reject_cycles_and_separate_lazy_domains_00: true,
        "static A: int = B + 1\nstatic B: int = 2\nfn main() {}";
    initializers_reject_cycles_and_separate_lazy_domains_01: false,
        "static A: int = B\nstatic B: int = A\nfn main() {}";
    initializers_reject_cycles_and_separate_lazy_domains_02: false,
        "static A: int = f()\nfn f() int = A\nfn main() {}";
    initializers_reject_cycles_and_separate_lazy_domains_03: true,
        "#[coroutine_local] static A: int = A\n#[os_thread_local] static B: int = B\nfn main() {}";
    initializers_reject_cycles_and_separate_lazy_domains_04: false,
        "#[coroutine_local] static A: int = 1\nstatic B: int = A\nfn main() {}";
    initializers_reject_cycles_and_separate_lazy_domains_05: false, "fn main(_: int) {}";
}

#[cfg(feature = "slow-tests")]
#[test]
fn local_static_does_not_capture_automatic_slots() {
    assert!(accepts(
        "fn f() int { static count: int = 0\n count += 1\n count }\nfn main() {}"
    ));
    assert!(!accepts(
        "fn f(arg: int) int { static count: int = arg\n count }\nfn main() {}"
    ));
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    literal_bounds_and_signed_patterns_00: true,
        "fn f(v: i8) int { match v { -128 => 0, _ => 1 } }\nfn main() { let n: i8 = -128\n _ = n }";
    literal_bounds_and_signed_patterns_01: false, "fn main() { let n: i8 = 128 }";
    literal_bounds_and_signed_patterns_02: false, "fn main() { let n: i8 = -129 }";
    literal_bounds_and_signed_patterns_03: true,
        "fn main() { let n: u128 = 340282366920938463463374607431768211455\n _ = n }";
    literal_bounds_and_signed_patterns_04: false,
        "fn main() { let n: u128 = 340282366920938463463374607431768211456 }";
    literal_bounds_and_signed_patterns_05: true,
        "fn main() { let n = -9223372036854775808\n _ = n }";
    literal_bounds_and_signed_patterns_06: false,
        "fn main() { let n = 0 - 9223372036854775808\n _ = n }";
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    qualified_user_variants_do_not_use_prelude_constructors_00: true,
        "enum Mine { Ok(int), Err(string) }\nenum Other { Some(int), None }\nfn main() { let x = Mine::Ok(42)\n let y = Other::Some(1)\n let z = Other::None\n match x { Mine::Ok(v) => { _ = v }, Mine::Err(e) => { _ = e } }\n _ = y\n _ = z\n let r: Result[int, string] = Result::Ok(1)\n let o: Option[int] = Option::Some(1)\n _ = r\n _ = o }";
    qualified_user_variants_do_not_use_prelude_constructors_01: false,
        "enum Mine { Ok(int), Err(string) }\nfn main() { _ = Mine::Ok(\"wrong\") }";
    explicit_generic_variant_constructors_use_type_arguments_00: true,
        "enum Either[L, R] { Left(L), Right(R) }\nenum E[T] { Unit, Tuple(T), Rec { x: T } }\nfn main() { let e = Either[int, string]::Left(42)\n match e { Either::Left(v) => { _ = v }, Either::Right(s) => { _ = s } }\n let a = E[int]::Unit\n let b = E[int]::Tuple(1)\n let c = E[int]::Rec { x: 2 }\n _ = a\n _ = b\n _ = c }";
    explicit_generic_variant_constructors_use_type_arguments_01: false,
        "enum Either[L, R] { Left(L), Right(R) }\nfn main() { _ = Either[int, string]::Left(\"wrong\") }";
    explicit_generic_variant_constructors_use_type_arguments_02: false,
        "enum Either[L, R] { Left(L), Right(R) }\nfn main() { _ = Either[int]::Left(42) }";
    /* 显式构造器的普通类型参数拒绝 comptime 值实参：unit/tuple/struct 变体同样检查。*/
    explicit_generic_variant_constructors_reject_comptime_for_type_03: false,
        "enum E[T] { Unit }\nfn main() { _ = E[3]::Unit }";
    explicit_generic_variant_constructors_reject_comptime_for_type_04: false,
        "enum E[T] { Tuple(T) }\nfn main() { _ = E[3]::Tuple(1) }";
    explicit_generic_variant_constructors_reject_comptime_for_type_05: false,
        "enum E[T] { Rec { x: T } }\nfn main() { _ = E[3]::Rec { x: 1 } }";
    /* comptime 参数拒绝类型实参；合法类型与 comptime 实参仍可按种类实例化。*/
    explicit_generic_variant_constructors_check_argument_kinds_06: false,
        "enum E[comptime N: int] { Unit }\nfn main() { _ = E[int]::Unit }";
    explicit_generic_variant_constructors_check_argument_kinds_07: true,
        "enum E[T, comptime N: int] { Unit, Tuple(T) }\nfn main() { let a = E[int, 3]::Unit\n let b = E[int, 3]::Tuple(1)\n _ = a\n _ = b }";
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    try_failures_join_initialization_before_the_expression_00: true,
        "fn f(o: Option[int]) Option[int] { let x = o?\n Some(x) }\nfn main() {}";
    try_failures_join_initialization_before_the_expression_01: false,
        "fn f(o: Option[int]) int { let x: int\n let result: Option[int] = try { let y = o?\n x = y\n y }\n x }\nfn main() {}";
    try_failures_join_initialization_before_the_expression_02: true,
        "fn f(o: Option[int]) Option[int] { let result = try { o? + 1 }\n result }\nfn main() {}";
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    deferred_blocks_read_at_exit_and_calls_capture_at_registration_00: true,
        "fn sink(v: int) {}\nfn main() { let x: int\n defer { sink(x) }\n x = 7 }";
    deferred_blocks_read_at_exit_and_calls_capture_at_registration_01: false,
        "fn sink(v: int) {}\nfn main() { let x: int\n defer sink(x)\n x = 7 }";
    deferred_blocks_read_at_exit_and_calls_capture_at_registration_02: false,
        "fn main() { defer { return } }";
    deferred_blocks_read_at_exit_and_calls_capture_at_registration_03: true,
        "fn main() { defer panic(\"延迟\")\n let value = 3\n _ = value }";
    deferred_blocks_read_at_exit_and_calls_capture_at_registration_04: false,
        "fn sink(v: int) {}\nfn f(b: bool) { let x: int\n defer { sink(x) }\n if b { return }\n x = 7 }\nfn main() {}";
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    places_preserve_references_and_reject_constants_00: true,
        "fn f(p: &int) int { *p = 2\n *p }\nfn main() { let x = 0\n _ = f(&x) }";
    places_preserve_references_and_reject_constants_01: false, "const N = 1\nfn main() { N = 2 }";
    places_preserve_references_and_reject_constants_02: false, "fn main() { let p = &1 }";
    places_preserve_references_and_reject_constants_03: true, "fn main() { let a = [1, 2]\n a[0] = 3 }";
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    numeric_inference_has_no_implicit_scalar_conversion_00: true,
        "fn f(x: i8) bool { 1 == x }\nfn main() { let n = 1\n let x: i8 = n + 1\n _ = x }";
    numeric_inference_has_no_implicit_scalar_conversion_01: false,
        "fn f(x: i8, y: int) int { x + y }\nfn main() {}";
    numeric_inference_has_no_implicit_scalar_conversion_02: true,
        "fn main() { let x = int(1.5)\n let y = byte(x)\n _ = y }";
    numeric_inference_has_no_implicit_scalar_conversion_03: false, "fn main() { let x = bool(1) }";
    numeric_inference_has_no_implicit_scalar_conversion_04: false,
        "struct S {}\nfn main() { _ = (S {},) == (S {},) }";
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    patterns_cover_references_slices_ranges_and_alternatives_00: true,
        "fn f(xs: &[bool]) int { match xs { [] => 0, [true, ..] => 1, [false, ..] => 2 } }\nfn main() {}";
    patterns_cover_references_slices_ranges_and_alternatives_01: true,
        "fn f(c: char) int { match c { '\\0'..'\\u{10ffff}' => 0, '\\u{10ffff}' => 1 } }\nfn main() {}";
    patterns_cover_references_slices_ranges_and_alternatives_02: false,
        "fn f(v: int) int { match v { 2..2 => 0, _ => 1 } }\nfn main() {}";
    patterns_cover_references_slices_ranges_and_alternatives_03: false,
        "fn f(t: (int, int)) { let (x, x) = t }\nfn main() {}";
    patterns_cover_references_slices_ranges_and_alternatives_04: false,
        "fn f(o: Option[int]) int { match o { Some(x) | None => 0 } }\nfn main() {}";
    patterns_cover_references_slices_ranges_and_alternatives_05: true,
        "fn f(v: int) int { match v { x @ 0..10 | x @ 10..20 => x, _ => 0 } }\nfn main() {}";
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    rest_patterns_and_product_coverage_preserve_types_00: false,
        "fn f(xs: &[bool]) &[bool] { let rest @ .. = xs\n rest }\nfn main() {}";
    rest_patterns_and_product_coverage_preserve_types_01: true,
        "fn f(xs: &[bool]) &[bool] { let [rest @ ..] = xs\n rest }\nfn main() {}";
    rest_patterns_and_product_coverage_preserve_types_02: true,
        "fn f(xs: [bool; 4]) [bool; 2] { let [_, rest @ .., _] = xs\n rest }\nfn main() {}";
    rest_patterns_and_product_coverage_preserve_types_03: true,
        "fn f(x: &bool) &bool { match x { same @ true | same @ false => same } }\nfn main() {}";
    rest_patterns_and_product_coverage_preserve_types_04: false,
        "fn f(pair: (bool, bool)) int { match pair { (true, true) => 1, (false, false) => 0 } }\nfn main() {}";
    rest_patterns_and_product_coverage_preserve_types_05: true,
        "fn main() { let n = match 1 { 1 => 2, _ => 3 }\n _ = n }";
    rest_patterns_and_product_coverage_preserve_types_06: true,
        "fn main() { if let Some(1) = Some(2) {} }";
    rest_patterns_and_product_coverage_preserve_types_07: true,
        "fn f(b: bool) { let n: int\n match b { _ if { n = 1\n false } => (), _ => { _ = n } } }\nfn main() {}";
}

#[cfg(feature = "slow-tests")]
#[test]
fn pattern_matrix_fixture_compiles() {
    assert!(accepts(include_str!("../fixtures/patterns.gg")));
}

#[cfg(feature = "slow-tests")]
#[test]
fn let_else_and_refutability_follow_spec() {
    // let-else 接受可驳模式，失败分支发散
    assert!(accepts(
        "fn f(r: Result[int, string]) int { let Ok(v) = r else { return 0 }\n v }\nfn main() {}"
    ));
    // let-else 失败分支必须发散
    let queries = crate::QueryEngine::new();
    let errors = frontend(
        &[(
            "main.gg",
            "fn f(r: Result[int, string]) int { let Ok(v) = r else { 0 }\n v }\nfn main() {}",
        )],
        &queries,
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.code() == crate::DiagnosticCode::InvalidLetElse)
    );
    // 不可驳模式不能用于 let-else
    let errors = frontend(
        &[(
            "main.gg",
            "fn f(p: (int, int)) int { let (a, b) = p else { return 0 }\n a }\nfn main() {}",
        )],
        &queries,
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.code() == crate::DiagnosticCode::InvalidPattern)
    );
    // 普通 let 拒绝可驳模式
    let errors = frontend(
        &[(
            "main.gg",
            "fn f(o: Option[int]) int { let Some(x) = o\n x }\nfn main() {}",
        )],
        &queries,
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.code() == crate::DiagnosticCode::InvalidPattern)
    );
    // let-else 不是 let 链
    assert!(!accepts(
        "fn f(a: Result[int, string], b: Result[int, string]) int { let Ok(x) = a && let Ok(y) = b else { return 0 }\n x }\nfn main() {}"
    ));
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    struct_patterns_follow_record_shape_rules_00: true,
        "struct Point { x: int, y: int }\nfn f(p: Point) int { let Point { x, y } = p\n x + y }\nfn main() {}";
    struct_patterns_follow_record_shape_rules_01: true,
        "struct Point { x: int, y: int }\nfn f(p: Point) int { let Point { x: a, y } = p\n a + y }\nfn main() {}";
    struct_patterns_follow_record_shape_rules_02: true,
        "struct Point { x: int, y: int }\nfn f(p: Point) int { let Point { x, .. } = p\n x }\nfn main() {}";
    // 省略字段必须写 ..
    struct_patterns_follow_record_shape_rules_03: false,
        "struct Point { x: int, y: int }\nfn f(p: Point) int { let Point { x } = p\n x }\nfn main() {}";
    // 字段必须存在
    struct_patterns_follow_record_shape_rules_04: false,
        "struct Point { x: int, y: int }\nfn f(p: Point) int { let Point { z, .. } = p\n z }\nfn main() {}";
    // 同一字段不能出现两次
    struct_patterns_follow_record_shape_rules_05: false,
        "struct Point { x: int, y: int }\nfn f(p: Point) int { let Point { x, x } = p\n x }\nfn main() {}";
}

#[cfg(feature = "slow-tests")]
#[test]
fn struct_patterns_respect_private_fields() {
    let queries = crate::QueryEngine::new();
    let lib =
        "pub struct Counter { value: int }\npub fn make(v: int) Counter = Counter { value: v }";
    // 模块外不能点名私有字段
    let errors = frontend(
        &[
            (
                "main.gg",
                "use lib.{Counter, make}\nfn peek(c: Counter) int { let Counter { value } = c\n value }\nfn main() { _ = peek(make(1)) }",
            ),
            ("lib.gg", lib),
        ],
        &queries,
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.code() == crate::DiagnosticCode::InvalidPattern)
    );
    // 但可以由 .. 整体忽略
    assert!(frontend(
        &[
            (
                "main.gg",
                "use lib.{Counter, make}\nfn peek(c: Counter) int { let Counter { .. } = c\n 0 }\nfn main() { _ = peek(make(1)) }",
            ),
            ("lib.gg", lib),
        ],
        &queries,
    )
    .is_ok());
}

#[cfg(feature = "slow-tests")]
#[test]
fn array_or_and_range_patterns_validate_shapes() {
    // 固定数组精确模式长度必须一致，rest 可以吃掉剩余
    assert!(!accepts(
        "fn f(xs: [int; 4]) int { let [a, b] = xs\n a }\nfn main() {}"
    ));
    assert!(accepts(
        "fn f(xs: [int; 4]) int { let [a, b, ..] = xs\n a }\nfn main() {}"
    ));
    // or 两侧必须绑定同一组名字
    assert!(!accepts(
        "fn f(o: Option[int]) int { match o { Some(x) | Some(y) => 0, None => 1 } }\nfn main() {}"
    ));
    // string 字面量不进模式
    assert!(!accepts(
        "fn f(s: string) int { match s { \"hi\" => 0, _ => 1 } }\nfn main() {}"
    ));
    // 范围端点类型必须与被匹配类型相同
    assert!(!accepts(
        "fn f(c: char) int { match c { 0..'a' => 0, _ => 1 } }\nfn main() {}"
    ));
    // 下界必须小于上界
    assert!(!accepts(
        "fn f(v: int) int { match v { 3..2 => 0, _ => 1 } }\nfn main() {}"
    ));
    // 范围模式没有 ..=
    assert!(!accepts(
        "fn f(v: int) int { match v { 0..=10 => 0, _ => 1 } }\nfn main() {}"
    ));
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    condition_bindings_and_loop_initialization_follow_execution_00: true,
        "fn f(o: Option[int]) int { if let Some(x) = o && x > 0 { x } else { 0 } }\nfn main() {}";
    condition_bindings_and_loop_initialization_follow_execution_01: false,
        "fn main() { if let x = 1 {} }";
    condition_bindings_and_loop_initialization_follow_execution_02: false,
        "fn f(o: Option[int]) { if let Some(x) = o {} else { _ = x } }\nfn main() {}";
    condition_bindings_and_loop_initialization_follow_execution_03: true,
        "fn main() { let x: int\n while { x = 1\n false } {}\n _ = x }";
    condition_bindings_and_loop_initialization_follow_execution_04: false,
        "fn main() { let x: int\n while false { x = 1 }\n _ = x }";
    condition_bindings_and_loop_initialization_follow_execution_05: true,
        "fn main() { let v: Result[int, string] = Err(\"e\")\n if let Ok(x) = v { _ = x } else if let Err(e) = v { _ = e } }";
    condition_bindings_and_loop_initialization_follow_execution_06: false,
        "fn main() { let v: Result[int, string] = Err(\"e\")\n let n = if let Ok(x) = v { x } else if let Err(_) = v { 0 }\n _ = n }";
    /* 语句位置丢弃整条 if-let 链时，分支尾值不统一类型。*/
    condition_bindings_and_loop_initialization_follow_execution_07: true,
        "fn main() { let v: Result[int, string] = Err(\"e\")\n if let Ok(x) = v { x } else if let Err(_) = v { 0 } }";
    condition_bindings_and_loop_initialization_follow_execution_08: true,
        "fn main() { let v: Result[int, string] = Err(\"e\")\n if let Ok(x) = v { x } else if let Err(e) = v { e } else { 1.0 }\n _ = 0 }";
    condition_bindings_and_loop_initialization_follow_execution_09: true,
        "fn main() { let v: Result[int, string] = Err(\"e\")\n let n = if let Ok(x) = v { x } else if let Err(_) = v { 0 } else { 0 }\n _ = n }";
    condition_bindings_and_loop_initialization_follow_execution_10: false,
        "fn main() { let v: Result[int, string] = Err(\"e\")\n let n = if let Ok(x) = v { x } else if let Err(e) = v { e } else { 1.0 }\n _ = n }";
    condition_bindings_and_loop_initialization_follow_execution_11: true,
        "fn main() { let v: Result[int, string] = Err(\"e\")\n if let Ok(x) = v { x } else { panic(\"e\") }\n _ = 0 }";
}

#[cfg(feature = "slow-tests")]
accept_cases! {
    function_defer_outlives_nested_blocks_00: true,
        "fn sink(x: int) {}\nfn main() { let x: int\n { defer ret { sink(x) } }\n x = 1 }";
    function_defer_outlives_nested_blocks_01: false,
        "fn sink(x: int) {}\nfn main() { let x: int\n { defer ret { sink(x) } } }";
    function_defer_outlives_nested_blocks_02: false,
        "fn main() { defer { let x: bool = 1 }\n loop {} }";
    function_defer_outlives_nested_blocks_03: true,
        "fn sink(x: int) {}\nfn f(flag: bool) { let x: int\n if flag { defer ret { sink(x) }\n x = 1 } }\nfn main() {}";
    function_defer_outlives_nested_blocks_04: true,
        "fn sink(x: int) {}\nfn f(flag: bool) { if flag { let x = 1\n defer ret { sink(x) } } }\nfn main() {}";
}

pub(super) fn frontend(
    sources: &[(&str, &str)],
    queries: &crate::QueryEngine,
) -> Result<super::FrontendOutput, Vec<crate::Diagnostic>> {
    frontend_with_sources(sources, queries).map(|(output, _)| output)
}

pub(super) fn frontend_with_sources(
    sources: &[(&str, &str)],
    queries: &crate::QueryEngine,
) -> Result<(super::FrontendOutput, crate::SourceMap), Vec<crate::Diagnostic>> {
    let mut sources = crate::SourceMap::new(
        sources
            .iter()
            .map(|(path, source)| crate::SourceSnapshot::from_str(path, source).unwrap())
            .collect(),
    )
    .unwrap();
    let cfg = super::cfg::CfgContext::new(
        TargetName::X86_64Linux,
        [],
        [],
        false,
        false,
        Default::default(),
    );
    let output = super::bootstrap(
        super::SourceInput::Sources {
            packages: &[],
            source_map: &mut sources,
            entry: "main.gg",
            source_root: "",
            package_identity: "tests/semantics@1.0.0",
            require_main: true,
            cfg: &cfg,
            external_packages: &Default::default(),
            embed: None,
        },
        queries,
        crate::testing::resources(),
    )?;
    Ok((output, sources))
}

/// 用与测试前端相同的 runtime 来源重建模型。先证明原始表能通过，
/// 再让反例只改变目标字段，避免把无关的模型差异误当成验证器生效。
#[cfg(feature = "slow-tests")]
fn verified_model<'a>(
    output: &'a super::FrontendOutput,
    sources: &crate::SourceMap,
) -> super::semantics::model::Model<'a> {
    let paths = crate::testing::resources()
        .runtime_paths()
        .map(str::to_owned)
        .collect();
    let model =
        super::semantics::model::Model::new(&output.modules, &output.names, &paths).unwrap();
    output
        .semantics
        .verify(&model, sources)
        .expect("未修改的热缓存语义表必须先通过验证");
    model
}

/// 输出里指定模块路径对应的下标。
///
/// 内建模块占据模块表前缀，用户模块因此不再固定落在下标 0；测试要定位自己的模块必须按路径查。
#[cfg(feature = "slow-tests")]
pub(super) fn module_index(output: &super::FrontendOutput, path: &str) -> usize {
    output
        .modules
        .iter()
        .position(|module| module.path == path)
        .unwrap_or_else(|| panic!("输出里没有模块 `{path}`"))
}

#[cfg(feature = "slow-tests")]
#[test]
fn declarations_enforce_visibility_and_initialization_domains() {
    let queries = crate::QueryEngine::new();
    let error = frontend(
        &[
            (
                "main.gg",
                "use model.{Secret}\nfn main() { _ = Secret { value: 1 } }",
            ),
            ("model.gg", "pub struct Secret { value: int }"),
        ],
        &queries,
    )
    .unwrap_err();
    assert!(
        error
            .iter()
            .any(|error| error.code() == crate::DiagnosticCode::InvalidExpression)
    );
    let checked = frontend(&[("main.gg", "static A: int = B\nstatic B: int = 1\n#[coroutine_local] static C: int = C\n#[os_thread_local] static D: int = D\nfn main() {}")], &queries).unwrap();
    // 标准库也有单字符常量；用模块身份而不是名称长度选择夹具。
    let main = module_index(&checked, "main");
    let names: Vec<_> = checked
        .semantics
        .initialization
        .iter()
        .filter(|init| init.definition.module == main)
        .map(|init| {
            let module = &checked.modules[init.definition.module];
            (
                module.tokens.intern.get_str(
                    module.arena.items[init.definition.item.0 as usize]
                        .name
                        .unwrap(),
                ),
                init.kind,
            )
        })
        .collect();
    use crate::frontend::semantics::initialization::InitKind;
    assert_eq!(
        names,
        [
            ("B", InitKind::Process),
            ("A", InitKind::Process),
            ("C", InitKind::Coroutine),
            ("D", InitKind::OsThread)
        ]
    );
    assert!(!accepts("type Broken = Missing\nfn main() {}"));
    assert!(!accepts("let forbidden = 1\nfn main() {}"));
}

#[cfg(feature = "slow-tests")]
#[test]
fn cached_constraint_failures_preserve_notes_and_current_source_table() {
    let source = "trait Marker {}\nstruct Box[T] { value: T }\nimpl[T] Marker for Box[T] {}\nimpl !Marker for Box[bool] {}\nfn use_marker[T: Marker](value: T) {}\nfn main() { let value: Box[bool] = Box { value: true }\n use_marker(value) }";
    let queries = crate::QueryEngine::new();
    let cold = frontend(&[("main.gg", source)], &queries).unwrap_err();
    let warm = frontend(&[("main.gg", source)], &queries).unwrap_err();
    assert!(
        cold.iter()
            .any(|diagnostic| diagnostic.severity() == crate::Severity::Note)
    );
    assert_eq!(
        cold.iter()
            .map(crate::Diagnostic::render_text)
            .collect::<Vec<_>>(),
        warm.iter()
            .map(crate::Diagnostic::render_text)
            .collect::<Vec<_>>()
    );
    // 缓存诊断必须绑定当前源码表：源码表身份按内容派生，同一份源码在本次编译新建的源码表
    // 与冷/热两条路径必须给出同一个身份；沿用旧会话编号会让这里对不上。
    let current = crate::SourceMap::new(vec![
        crate::SourceSnapshot::from_str("main.gg", source).expect("快照"),
    ])
    .expect("源码表")
    .table();
    assert_eq!(cold[0].span().unwrap().table(), current);
    assert_eq!(warm[0].span().unwrap().table(), current);
}

#[cfg(feature = "slow-tests")]
#[test]
fn runtime_checks_survive_queries_and_reach_the_backend_plan() {
    use crate::frontend::semantics::{model::Ty, output::CheckKind};
    let queries = crate::QueryEngine::new();
    let source = "fn f(x: int, n: u8, a: &[int], s: string, d: float) { _ = x / 0\n _ = x << n\n _ = a[x]\n _ = s[x..]\n _ = int(d)\n _ = char(x)\n unsafe { _ = a[x] } }\nfn main() { let data = [1, 2]\n f(1, 2, &data, \"s\", 1.0) }";
    let cold = frontend(&[("main.gg", source)], &queries).unwrap();
    let warm = frontend(&[("main.gg", source)], &queries).unwrap();
    assert_eq!(cold.semantics, warm.semantics);
    // 证明链冷热一致；无符号移位量的类型边界可证明非负，未知切片边界仍需检查。
    assert_eq!(cold.analysis, warm.analysis);
    assert_eq!(cold.hir.module().owners, warm.hir.module().owners);
    let user_module = warm
        .modules
        .iter()
        .position(|module| {
            warm.hir.module().sources
                [usize::try_from(module.file.source.as_u32()).expect("source下标")]
            .path
                == "main.gg"
        })
        .expect("被测输入模块");
    let checks: Vec<_> = warm
        .semantics
        .bodies
        .iter()
        .filter(|body| body.definition.module == user_module)
        .flat_map(|body| body.runtime_checks.iter().map(|check| &check.kind))
        .collect();
    let mut proofs = Vec::new();
    for (owner_index, owner) in warm.hir.module().owners.iter().enumerate() {
        for check in &owner.checks {
            let location = &owner.expressions[check.expression.index()].location;
            if warm.hir.module().sources[usize::try_from(location.source).expect("source下标")].path
                != "main.gg"
            {
                continue;
            }
            let key = crate::frontend::analysis::RuntimeCheckKey {
                owner_index: owner_index as u32,
                expression: check.expression,
                kind: check.kind.clone(),
            };
            proofs.push(warm.analysis.proof_status(&key));
        }
    }
    assert_eq!(proofs.len(), checks.len());
    assert_eq!(proofs[1], crate::frontend::analysis::ProofStatus::Proved);
    assert!(
        proofs[2..]
            .iter()
            .all(|proof| *proof == crate::frontend::analysis::ProofStatus::Unknown)
    );
    assert_eq!(proofs[0], crate::frontend::analysis::ProofStatus::Disproved);
    let [
        CheckKind::IntegerDivision {
            ty: division_ty,
            divisor,
        },
        CheckKind::Shift {
            ty: shift_ty,
            amount,
        },
        CheckKind::Bounds { slice: false },
        CheckKind::Bounds { slice: true },
        CheckKind::Utf8Boundary,
        CheckKind::FloatToInt {
            signed: true,
            bits: 64,
            value: float,
        },
        CheckKind::UnicodeScalar { value: scalar },
    ] = checks.as_slice()
    else {
        panic!("所有有风险操作都必须保留对应检查，unsafe 下标不生成边界检查");
    };
    assert_eq!(division_ty, &Ty::int());
    assert_eq!(
        shift_ty,
        &Ty::Int {
            signed: false,
            bits: 8
        },
        "移位检查携带移位量类型，用于判定有符号性"
    );
    let model = crate::frontend::semantics::model::Model::new(
        &warm.modules,
        &warm.names,
        &std::collections::BTreeSet::new(),
    )
    .unwrap();
    assert_eq!(model.constant_int(user_module, *divisor).unwrap(), 0);
    let operand_type = |expression| {
        &warm
            .semantics
            .bodies
            .iter()
            .filter(|body| body.definition.module == user_module)
            .flat_map(|body| &body.expressions)
            .find(|(id, _)| *id == expression)
            .unwrap()
            .1
    };
    assert_eq!(
        operand_type(*amount),
        &Ty::Int {
            signed: false,
            bits: 8
        }
    );
    assert_eq!(operand_type(*float), &Ty::Float(64));
    assert_eq!(operand_type(*scalar), &Ty::int());
    let compiler = Compiler::shared();
    let first = compiler.compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        "fn main() { let x = 1 }",
        TargetName::X86_64Linux,
    ));
    let second = compiler.compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        "fn main() { let x = 2 }",
        TargetName::X86_64Linux,
    ));
    assert_ne!(
        first.image_plan().unwrap().semantic_fingerprint(),
        second.image_plan().unwrap().semantic_fingerprint()
    );
}

#[cfg(feature = "slow-tests")]
#[test]
fn failed_cached_queries_rebind_source_locations_and_stop_lowering() {
    let compiler = Compiler::new();
    let source = "fn main() { let x: int\n _ = x }";
    for _ in 0..2 {
        let failed = compiler.compile_full_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(failed.image_plan().is_none());
        let diagnostic = &failed.diagnostics().items()[0];
        assert_eq!(diagnostic.code(), crate::DiagnosticCode::InvalidDeclaration);
        let span = diagnostic.span().unwrap();
        let sources = failed.source_map();
        let offset = source.rfind('x').unwrap();
        assert_eq!(
            span,
            &sources
                .span(
                    sources.file_id("main.gg").unwrap(),
                    offset,
                    offset + 1,
                    crate::ExpansionId::ROOT
                )
                .unwrap()
        );
    }
}
