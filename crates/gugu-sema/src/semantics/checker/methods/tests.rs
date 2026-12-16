use crate::semantics::Model;
use crate::{Diagnostic, DiagnosticCode};

fn check(source: &str) -> Vec<Diagnostic> {
    let sources = crate::SourceMap::new(vec![
        crate::source::SourceSnapshot::from_str("main.gg", source).unwrap(),
    ])
    .unwrap();
    let cfg = crate::cfg::CfgContext::target_only(crate::TargetName::X86_64Linux);
    let modules = crate::modules::parse_modules(&sources, "", &cfg, &Default::default()).unwrap();
    let names = crate::names::analyze_with_prefix(
        "tests/constructor-generic-kinds@1",
        &Default::default(),
        &modules,
        None,
    )
    .unwrap();
    let paths = Default::default();
    let mut model = Model::new(&modules, &names, &paths).unwrap();
    super::super::check(&mut model, &sources, None, cfg.target())
        .err()
        .unwrap_or_default()
}

#[test]
fn associated_type_heads_validate_bounds_and_arguments_once() {
    for (source, message) in [
        (
            "trait Build { fn build() Self }\nfn build[T](_sample: T) T = T::build()",
            "T 没有适用的方法 `build`",
        ),
        (
            "fn invalid[comptime N: int]() int = N::default()",
            "comptime 泛型参数不是类型",
        ),
        (
            "fn invalid[T: Default](_sample: T) T = T[int]::default()",
            "类型参数不能再接收泛型实参",
        ),
        (
            "fn invalid() int = int[bool]::default()",
            "基础类型不能接收泛型实参",
        ),
        (
            "fn invalid() int = Option[2]::default()",
            "类型与 comptime 泛型实参种类不符",
        ),
        (
            "type Row[comptime N: int] = [int; N]\nfn invalid() int = Row[bool]::default()",
            "类型与 comptime 泛型实参种类不符",
        ),
    ] {
        let errors = check(&format!("{source}\nfn main() {{}}"));
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code(), DiagnosticCode::InvalidType, "{source}");
        assert_eq!(errors[0].message(), message, "{source}");
    }
}

#[test]
fn explicit_constructor_rejects_values_for_type_parameters_in_every_variant_shape() {
    for variant in ["Unit", "Tuple(1)", "Rec { value: 1 }"] {
        let errors = check(&format!(
            "enum E[T] {{ Unit, Tuple(int), Rec {{ value: int }} }}\nfn main() {{ _ = E[3]::{variant} }}"
        ));
        assert!(
            errors
                .iter()
                .any(|error| error.code() == DiagnosticCode::InvalidType
                    && error.message() == "类型与 comptime 泛型实参种类不符"),
            "{variant}: {errors:?}"
        );
    }
}

#[test]
fn explicit_constructor_rejects_types_for_comptime_parameters_in_every_variant_shape() {
    for variant in ["Unit", "Tuple(1)", "Rec { value: 1 }"] {
        let errors = check(&format!(
            "enum E[comptime N: int] {{ Unit, Tuple(int), Rec {{ value: int }} }}\nfn main() {{ _ = E[string]::{variant} }}"
        ));
        assert!(
            errors
                .iter()
                .any(|error| error.code() == DiagnosticCode::InvalidType
                    && error.message() == "类型与 comptime 泛型实参种类不符"),
            "{variant}: {errors:?}"
        );
    }
}

#[test]
fn explicit_constructor_preserves_type_and_comptime_arguments_and_context_inference() {
    let errors = check(
        "enum E[T, comptime N: int] { Unit, Tuple([T; N]), Rec { value: T } }\n\
         fn make[T, comptime N: int](value: [T; N]) E[T, N] = E[T, N]::Tuple(value)\n\
         fn main() { _ = E[int, 2]::Unit\n _ = make::[int, 2]([1, 2])\n\
         _ = E[int, 2]::Rec { value: 3 }\n\
         let inferred: E[int, 2] = E::Tuple([1, 2])\n _ = inferred }",
    );
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn explicit_constructor_rejects_missing_or_extra_generic_arguments() {
    for arguments in ["int", "int, 2, 3"] {
        let errors = check(&format!(
            "enum E[T, comptime N: int] {{ Unit }}\nfn main() {{ _ = E[{arguments}]::Unit }}"
        ));
        assert!(
            errors
                .iter()
                .any(|error| error.code() == DiagnosticCode::InvalidType
                    && error.message().contains("类型实参数量不符")),
            "{arguments}: {errors:?}"
        );
    }
}

#[test]
fn qualified_result_variant_names_keep_their_enum_identity() {
    let errors = check(
        "enum Res { Ok(int), Err(string) }\n\
         fn main() { let r = Res::Ok(1)\n let e = Res::Err(\"bad\")\n\
         let result: Result[int, string] = Result::Ok(2)\n\
         match r { Res::Ok(value) => { let n: int = value }, Res::Err(error) => {} }\n\
         _ = e\n _ = result }",
    );
    assert!(errors.is_empty(), "{errors:?}");
    let source = "enum Res { Ok(int), Err(string) }\nfn main() { _ = Res::Ok(\"bad\") }";
    let errors = check(source);
    let error = errors
        .iter()
        .find(|error| error.code() == DiagnosticCode::InvalidExpression)
        .unwrap_or_else(|| panic!("{errors:?}"));
    assert_eq!(error.message(), "类型不一致：string 与 int");
    let span = error.span().expect("错误构造参数必须有源码范围");
    let argument = "\"bad\"";
    let start = source.find(argument).unwrap();
    assert_eq!(span.start() as usize, start);
    assert_eq!(span.end() as usize, start + argument.len());
}

#[test]
fn reference_impl_receivers_borrow_the_reference_slot() {
    let errors = check(
        "trait ReadValue { fn read(self: &Self) int }\n\
         impl ReadValue for int { fn read(self: &Self) int = *self }\n\
         impl[T: ReadValue] ReadValue for &T { fn read(self: &Self) int = (**self).read() }\n\
         impl[T: ReadValue] ReadValue for Option[T] { fn read(self: &Self) int = 1 }\n\
         impl[T: ReadValue, E: ReadValue] ReadValue for Result[T, E] { fn read(self: &Self) int = 2 }\n\
         fn read_option[T: ReadValue](value: &Option[T]) int = value.read()\n\
         fn read_result[T: ReadValue, E: ReadValue](value: &Result[T, E]) int = value.read()\n\
         fn main() { let value: int = 5\n let reference = &value\n\
         _ = reference.read()\n _ = (&reference).read()\n\
         let option: Option[int] = Some(value)\n _ = read_option(&option)\n\
         let result: Result[int, int] = Ok(value)\n _ = read_result(&result) }",
    );
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn unrelated_inherent_bounds_leave_selected_methods_and_trait_fallback_unchanged() {
    let declarations = r"trait Eligible {}
impl Eligible for int {}
struct Wrap[T] { value: T }
impl[T: Eligible] Eligible for Wrap[T] {}
struct Record[T] { value: T }
trait Mode {
    fn kind(self: &Self) bool
}
impl[T] Mode for Record[T] {
    fn kind(self: &Self) bool { _ = self; true }
}
impl[T] Record[T] {
    fn read(self: &Self) T = self.value
}
impl[T: Eligible] Record[T] {
    fn enabled(self: &Self) int { _ = self; 4 }
}
impl[T: Eligible] Record[T] {
    fn kind(self: &Self) int { _ = self; 7 }
}";
    let valid = "
        let a = Record { value: Wrap { value: 2 } }
        let b = Record { value: false }
        let n: int = a.read().value
        let f: bool = b.read()
        let chosen: int = (&a).kind()
        _ = a.enabled()
        let fallback: bool = b.kind()
        _ = chosen
        _ = fallback
        _ = n
        _ = f
    ";
    let errors = check(&format!("{declarations}\nfn main() {{ {valid} }}"));
    assert!(errors.is_empty(), "{errors:?}");

    let invalid = "let value = Record { value: false }\n_ = value.enabled()";
    let errors = check(&format!("{declarations}\nfn main() {{ {invalid} }}"));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), DiagnosticCode::InvalidType);
    assert!(errors[0].message().contains("`enabled`"));
}

#[test]
fn projected_items_still_distinguish_unrelated_callers() {
    let source = r"trait Source {
        type Item
        fn read(self: &Self) Self::Item
    }
    struct Wrap[A] { value: A }
    impl[A: Source] Source for Wrap[A] {
        type Item = A::Item
        fn read(self: &Self) A::Item = self.value.read()
    }
    fn read[S: Source](source: S) S::Item = source.read()
    fn wrong[T: Source, U: Source](x: T, _other: U) U::Item = read(Wrap { value: x })
    fn main() {}";
    let errors = check(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), DiagnosticCode::InvalidExpression);
    assert!(errors[0].message().contains("<T as Source>::Item"));
    assert!(errors[0].message().contains("<U as Source>::Item"));
}

#[test]
fn inferred_inherent_impl_bounds_are_checked_after_receiver_inference() {
    let declaration = "trait Key {}\nimpl Key for int {}\n\
        struct Map[K, V] {}\nimpl[K: Key, V] Map[K, V] {\n\
        fn new() Self = Map[K, V] {}\nfn insert(self: &Self, key: K, value: V) {}\n}";
    for body in [
        "let m = Map::new()\n m.insert(1, true)",
        "let m: Map[int, bool] = Map::new()\n _ = m",
    ] {
        let errors = check(&format!("{declaration}\nfn main() {{ {body} }}"));
        assert!(errors.is_empty(), "{errors:?}");
    }
    let errors = check(&format!(
        "{declaration}\nfn main() {{ let m = Map::new()\n m.insert(true, 1) }}"
    ));
    assert!(!errors.is_empty());
}

#[test]
fn inferred_operator_impl_bounds_are_verified_after_numeric_inference() {
    let declaration = "struct Cell[T] {}\n\
        impl[T] Cell[T] { fn new() Self = Cell[T] {}\n\
        fn set(self: &Self, value: T) {} }\n\
        impl[T: Ord] Add[Cell[T]] for Cell[T] {\n\
        type Output = Cell[T]\n fn add(self: Self, rhs: Self) Self = self\n}";
    let errors = check(&format!(
        "{declaration}\nfn main() {{ let value = Cell::new()\n\
         _ = value + value\n let typed: Cell[u64] = value\n _ = typed }}"
    ));
    assert!(errors.is_empty(), "{errors:?}");
    let errors = check(&format!(
        "{declaration}\nfn main() {{ let value = Cell::new()\n\
         _ = value + value\n value.set(1.5) }}"
    ));
    assert!(
        errors
            .iter()
            .any(|error| error.message().contains("不满足 trait Ord")),
        "{errors:?}"
    );
}

#[test]
fn erroneous_receivers_do_not_report_cascading_missing_methods() {
    let errors = check("fn main() { let m = missing()\n m.insert(1, 2) }");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].message().contains("missing"));
}
