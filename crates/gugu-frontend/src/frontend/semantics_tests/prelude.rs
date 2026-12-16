use super::accepts;

#[test]
fn failed_reexports_are_not_cycles_and_report_a_shared_cause_once() {
    use crate::DiagnosticCode::{ImportNotFound, PrivateImport};

    for (provider, expected) in [
        ("pub fn other() int = 1", ImportNotFound),
        ("fn read() int = 1", PrivateImport),
    ] {
        let found = super::frontend(
            &[
                (
                    "main.gg",
                    "use left.{value as a}\nuse right.{value as b}\nfn main() { _ = a() + b() }",
                ),
                ("left.gg", "pub use bridge.{value}"),
                ("right.gg", "pub use bridge.{value}"),
                ("bridge.gg", "pub use provider.{read as value}"),
                ("provider.gg", provider),
            ],
            &crate::QueryEngine::new(),
        )
        .expect_err("缺失或私有的声明不能被重新导出");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code(), expected);
        let span = found[0].span().expect("定位失败的公开导入");
        assert!(span.path().ends_with("bridge.gg"));
        assert_eq!((span.line(), span.column()), (1, 19));
    }
}

#[test]
fn source_prelude_implicit_and_explicit_use_resolve() {
    assert!(accepts(
        "fn take(v: Vec[int], m: HashMap[int, int], s: HashSet[int], p: Path, d: Duration) int {\n _ = m\n _ = s\n _ = p\n _ = d\n v.len() }\nfn pipe[R: Read, W: Write](r: &R, w: &W) {}\nfn main() {\n let v = Vec[int]::new()\n _ = v\n let w: Vec[string] = Vec::new()\n _ = w }"
    ));
    assert!(accepts(
        "use std.vec.{Vec}\nuse std.collections.{HashMap}\nuse std.io.{Read}\nfn peek(m: HashMap[int, int], key: int) Option[int] = m.get(&key)\nfn pull[R: Read](r: &R) {}\nfn main() {\n let v = Vec[int]::new()\n _ = v }"
    ));
}

#[test]
fn option_and_result_conversions_require_explicit_calls() {
    use crate::DiagnosticCode::{InvalidDeclaration, InvalidExpression};
    for (source, expected) in [
        (
            "impl Option[int] { fn extra(self) int = 0 }",
            InvalidDeclaration,
        ),
        (
            "impl Result[int, string] { fn extra(self) int = 0 }",
            InvalidDeclaration,
        ),
        (
            "fn missing(value: Option[int]) Result[int, string] = Ok(value?)",
            InvalidExpression,
        ),
        (
            "fn wrong(value: Result[int, int]) Result[int, string] = Ok(value?)",
            InvalidExpression,
        ),
        (
            "fn broken(item: Option[int]) int = item.unwrap_or(\"tea\")",
            InvalidExpression,
        ),
        (
            "fn broken(item: Option[int]) int = item.unwrap_or_else(fn(n: int) int = n)",
            InvalidExpression,
        ),
        (
            "fn broken(item: Result[int, string]) int = item.unwrap_or_else(fn(n: int) int = n)",
            InvalidExpression,
        ),
        (
            "fn broken(item: Result[int, string]) int = item.unwrap_or_else(fn(e: string) string = e)",
            InvalidExpression,
        ),
        (
            "fn broken(value: Result[int, int]) Result[int, int] = value.and_then(\
             fn(n: int) Result[int, string] = Ok(n))",
            InvalidExpression,
        ),
        (
            "fn broken(value: Option[int]) Option[int] = value.and_then(fn(n: int) int = n)",
            InvalidExpression,
        ),
        (
            "fn broken(value: Option[int]) Option[int] = value.map(fn(n: int) Option[int] = Some(n))",
            InvalidExpression,
        ),
    ] {
        let compilation =
            crate::Compiler::shared().compile_sema_for_test(crate::CompileRequest::single_file(
                "main.gg",
                format!("{source}\nfn main() {{}}"),
                crate::TargetName::X86_64Linux,
            ));
        assert!(
            compilation
                .diagnostics()
                .items()
                .iter()
                .any(|error| error.code() == expected),
            "{source}: {:?}",
            compilation.diagnostics().items()
        );
    }
}

#[test]
fn qualified_std_paths_resolve_types_functions_and_reexports() {
    assert!(accepts(
        "fn bench(b: &std.test.Bencher) { b.iter(fn() {}) }\n\
         fn main() {\n let m: std.collections.BTreeMap[string, int] = std.collections.BTreeMap::new()\n\
         _ = m.insert(\"a\", 1)\n std.io.println(\"ok\") }"
    ));
}

#[test]
fn qualified_std_time_paths_resolve_without_use() {
    // #154：`std.time` 的类型、关联函数、自由函数与枚举变体都能经完整路径直接访问。
    assert!(accepts(
        "fn main() {\n let start: std.time.Instant = std.time.Instant::now()\n\
         std.time.sleep(std.time.Duration::from_millis(10))\n _ = start.elapsed()\n\
         let wall = std.time.SystemTime::now()\n\
         match wall.duration_since(wall) { Ok(_) => (), Err(std.time.Error::ClockWentBackward) => () } }"
    ));
}

#[test]
fn qualified_std_paths_preserve_privacy_and_diagnostic_spans() {
    for path in [
        "std.test.Missing",
        "std.prelude.Option",
        "std.runtime.platform.RawPtr",
    ] {
        let source = format!("fn check(value: &{path}) {{}}\nfn main() {{}}");
        let compilation =
            crate::Compiler::shared().compile_sema_for_test(crate::CompileRequest::single_file(
                "main.gg",
                source.clone(),
                crate::TargetName::X86_64Linux,
            ));
        assert!(!compilation.is_success(), "{path}");
        assert!(
            compilation.diagnostics().items().iter().any(|error| {
                error.span().is_some_and(|span| {
                    let start = span.start() as usize;
                    let end = span.end() as usize;
                    source[start..end].contains(path)
                })
            }),
            "{:?}",
            compilation.diagnostics().items()
        );
    }
}

#[test]
fn collection_associated_functions_infer_keys_from_later_calls_and_context() {
    assert!(accepts(
        "use std.collections.{BTreeMap, BTreeSet}\nfn main() {\n\
         let map = HashMap::new()\n _ = map.insert(\"a\", 1)\n\
         let set = HashSet::new()\n _ = set.insert(1)\n\
         let tree = BTreeMap::new()\n _ = tree.insert(\"a\", 1)\n\
         let sorted = BTreeSet::new()\n _ = sorted.insert(1)\n\
         let typed: HashMap[string, int] = HashMap::new()\n _ = typed\n\
         let explicit = HashMap[string, int]::new()\n _ = explicit }"
    ));
    assert!(!accepts(
        "fn main() { let map = HashMap::new()\n _ = map.insert(1.5, 1) }"
    ));
}

#[test]
fn inferred_collection_iteration_defers_key_bounds_until_numeric_types_settle() {
    assert!(accepts(
        "fn main() {\n\
         let set = HashSet::new()\n _ = set.insert(1)\n\
         for value in set { let widened: u64 = value\n _ = widened }\n\
         let map = std.collections.BTreeMap::new()\n _ = map.insert(2, 3)\n\
         for (key, value) in map { let widened: u64 = key\n _ = widened\n _ = value }\n\
         let secure = std.collections.SecureHashSet::new()\n _ = secure.insert(4)\n\
         for value in secure { _ = value } }"
    ));
    assert!(!accepts(
        "fn main() { let set = HashSet::new()\n _ = set.insert(1.5)\n\
         for value in set { _ = value } }"
    ));
}
