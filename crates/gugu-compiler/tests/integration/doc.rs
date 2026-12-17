use gugu_compiler::{
    CompileRequest, Compiler, DiagnosticCode, EMBEDDED_ARTIFACTS, Severity, TargetName,
};

fn compile(compiler: &Compiler, request: CompileRequest) -> gugu_compiler::Compilation {
    compiler.compile_sema_for_test(request)
}

fn single_file(compiler: &Compiler, source: &str) -> gugu_compiler::Compilation {
    compile(
        compiler,
        CompileRequest::single_file("main.gg", source, TargetName::X86_64Linux),
    )
}

#[test]
fn signatures_ignore_comment_delimiters_and_keep_literal_contents() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(
        &compiler,
        include_str!("../fixtures/doc_signature_tokens.gg"),
    );
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    let signatures: Vec<_> = module
        .items
        .iter()
        .flat_map(|item| std::iter::once(item).chain(&item.members))
        .map(|item| item.signature.as_str())
        .collect();
    assert_eq!(
        signatures,
        [
            "pub fn add(a: int, b: int) int",
            "pub fn next(n: int) int",
            "pub struct Point",
            "pub x: int",
            "impl Point { pub fn read(self: &Self) int }",
            "pub type TextKey = (string, u32)",
            "pub const ID: int",
            "pub fn size( items: &[int], extra: int ) int",
            "pub type Generated = ( int, int)",
            "pub fn make(x: int) Point",
            "pub type Buffer = [byte; if \"a  ] /* = b\" == \"a  ] /* = b\" { 3 } else { 2 }]",
            "pub type CharArray = [byte; if ']' == ']' { 2 } else { 1 }]",
        ]
    );
}

#[test]
fn final_resolution_points_to_the_original_fence_or_outermost_macro() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let request = CompileRequest::single_file_test(
        "main.gg",
        include_str!("../fixtures/doc_import_origins.gg"),
        TargetName::X86_64Linux,
    );
    for output in [
        compiler.compile_sema_for_test(request.clone()),
        compiler.compile_frontend_for_test(request),
    ] {
        let items = output.diagnostics().items();
        let errors: Vec<_> = items
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 3, "{items:?}");
        for (name, line) in [
            ("absent_direct", 2),
            ("absent_generated", 7),
            ("absent_nested", 7),
        ] {
            let error = errors
                .iter()
                .find(|d| d.message().contains(name))
                .unwrap_or_else(|| panic!("缺少 {name} 的导入错误：{items:?}"));
            assert_eq!(error.code(), DiagnosticCode::ImportNotFound);
            let span = error.span().expect("错误必须带主位置");
            assert_eq!(span.path(), std::path::Path::new("main.gg"));
            assert_eq!((span.line(), span.column()), (line, 1));
        }
        let notes = |message: &str| {
            items
                .iter()
                .filter(|d| d.severity() == Severity::Note && d.message() == message)
                .count()
        };
        assert_eq!(notes("生成文本位置"), 3);
        assert_eq!(notes("宏调用位置"), 4);
        assert_eq!(notes("宏定义位置"), 4);
    }
}

#[test]
fn public_imports_document_each_active_name_at_its_use_site() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(&compiler, include_str!("../fixtures/doc_reexports.gg"));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    let entries: Vec<_> = module
        .items
        .iter()
        .map(|item| {
            (
                item.kind,
                item.name.as_str(),
                item.signature.as_str(),
                item.docs.as_str(),
                item.line,
            )
        })
        .collect();
    assert_eq!(
        entries,
        [
            (
                "reexport",
                "text_api",
                "pub use std.text as text_api",
                "文本工具。",
                5
            ),
            (
                "reexport",
                "Blob",
                "pub use std.text.{Bytes as Blob}",
                "只读字节。",
                10
            ),
            (
                "reexport",
                "ByteBuffer",
                "pub use std.text.{ByteBuffer}",
                "字节工具。",
                13
            ),
            (
                "reexport",
                "say",
                "pub use std.io.{println as say}",
                "输出一行。",
                20
            ),
            (
                "const",
                "START",
                "pub const START: int",
                "普通声明仍保留自己的位置。",
                23
            ),
        ]
    );
    assert!(module.items.iter().all(|item| item.members.is_empty()));
}

#[test]
fn api_docs_attach_visible_inherent_members_to_the_declared_public_type() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(&compiler, include_str!("../fixtures/doc_inherent.gg"));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    let names: Vec<_> = module.items.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(names, ["Point", "Cell", "Position", "Show"]);
    let members: Vec<_> = module.items.iter().flat_map(|item| &item.members).collect();
    assert_eq!(
        members
            .iter()
            .map(|m| (m.kind, m.name.as_str()))
            .collect::<Vec<_>>(),
        [
            ("field", "x"),
            ("method", "new"),
            ("method", "x"),
            ("method", "get"),
            ("method", "value"),
            ("method", "value"),
            ("const", "ZERO"),
            ("type", "Coordinate"),
            ("method", "show"),
        ]
    );
    assert_eq!(
        members[1].signature,
        "impl Point { pub fn new(x: int) Point }"
    );
    assert_eq!(members[1].line, 5);
    assert_eq!(members[2].line, 18);
    assert_eq!(members[2].docs, "读取横坐标。");
    assert_eq!(
        members[3].signature,
        "impl[T] Cell[T] { pub fn get(self: &Self) T }"
    );
    assert_eq!(
        members[4].signature,
        "impl Cell[int] { pub fn value(self: &Self) int }"
    );
    assert_eq!(
        members[5].signature,
        "impl Cell[string] { pub fn value(self: &Self) string }"
    );
    assert_eq!(
        members[6].signature,
        "impl Position { pub const ZERO: int }"
    );
    assert_eq!(
        members[7].signature,
        "impl Position { pub type Coordinate = int }"
    );
    assert_eq!(members[8].signature, "fn show(self: &Self) int");
}

#[test]
fn generated_doc_links_use_the_host_macro_but_signatures_keep_their_own_source() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(&compiler, include_str!("../fixtures/doc_macro_links.gg"));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    let items: Vec<_> = module
        .items
        .iter()
        .flat_map(|item| std::iter::once(item).chain(&item.members))
        .collect();
    assert_eq!(
        items
            .iter()
            .map(|item| (item.name.as_str(), item.line))
            .collect::<Vec<_>>(),
        [
            ("first", 3),
            ("Code", 5),
            ("Point", 5),
            ("x", 5),
            ("State", 5),
            ("Empty", 5),
            ("Value", 5),
            ("ProbeSource", 5),
            ("Tag", 5),
            ("read", 5),
            ("last", 34),
        ]
    );
    assert!(items.iter().all(|item| item.source_path == "main.gg"));
    assert_eq!(items[1].signature, "pub type Code = u32");
    assert_eq!(items[3].docs, "横坐标。");
    assert_eq!(items[8].signature, "type Tag = u32");
}

#[test]
fn function_signatures_follow_enabled_parameters_without_moving_source_links() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(&compiler, include_str!("../fixtures/doc_cfg_params.gg"));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    for (name, line, signature) in [
        ("join", 5, "pub fn join(left: int, right: int) int"),
        ("unit", 14, "pub fn unit() int"),
        (
            "pair",
            17,
            "pub fn pair(#[cfg(not(test))] (x, y): (int, int)) (int, int)",
        ),
        ("read", 22, "fn read(self: &Self, index: int) int"),
        (
            "add",
            33,
            "impl Counter { pub fn add(self: &Self, delta: int) int }",
        ),
        ("generated", 36, "pub fn generated(current: int) int"),
        ("original", 43, "pub fn original( x: int, ) int"),
    ] {
        let item = module
            .items
            .iter()
            .flat_map(|item| std::iter::once(item).chain(&item.members))
            .find(|item| item.name == name)
            .expect("缺少公共声明");
        assert_eq!(
            (item.line, item.signature.as_str()),
            (line, signature),
            "{name}"
        );
    }
}

#[test]
fn variant_signatures_retain_explicit_discriminants_without_numbering_implicit_tags() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(&compiler, include_str!("../fixtures/doc_variant_tags.gg"));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    let variants: Vec<_> = module
        .items
        .iter()
        .filter(|item| item.kind == "enum")
        .flat_map(|item| &item.members)
        .map(|item| (item.signature.as_str(), item.line))
        .collect();
    assert_eq!(
        variants,
        [
            ("Start = -2", 8),
            ("Following", 10),
            ("Payload(string) = FIRST + 2", 12),
            ("Record = 1 << 5", 16),
            ("Ready = 0x10", 25),
            ("Busy = if true { (1 + 2) * 9 } else { 30 }", 25),
        ]
    );
}

#[test]
fn public_newtype_fields_keep_positional_names_docs_and_type_lines() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(&compiler, include_str!("../fixtures/doc_newtype_fields.gg"));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    let fields: Vec<_> = module
        .items
        .iter()
        .flat_map(|item| {
            item.members.iter().map(move |field| {
                assert_eq!(field.kind, "field");
                (
                    item.name.as_str(),
                    field.name.as_str(),
                    field.signature.as_str(),
                    field.docs.as_str(),
                    field.line,
                )
            })
        })
        .collect();
    assert_eq!(
        fields,
        [
            ("Id", "0", "#[cfg(true)] pub uint", "编码号。", 6),
            ("Wrapped", "0", "pub (T, int)", "包装值。", 16),
            ("Named", "size", "pub size: int", "长度。", 21),
            ("Auto", "0", "pub byte", "生成的字节。", 26),
        ]
    );
}

#[test]
fn variant_signatures_and_public_fields_follow_the_configured_payload() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(
        &compiler,
        include_str!("../fixtures/doc_variant_payloads.gg"),
    );
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    let variants = &module.items[0].members;
    let signatures: Vec<_> = variants
        .iter()
        .map(|item| (item.signature.as_str(), item.line))
        .collect();
    assert_eq!(
        signatures,
        [
            ("Empty", 5),
            ("#[cfg(not(test))] Values(T, [T; 2], (T, byte))", 8),
            ("Record", 15),
            ("Other", 26),
            ("Blank()", 31),
        ]
    );
    let fields: Vec<_> = variants
        .iter()
        .flat_map(|item| {
            item.members.iter().map(move |field| {
                (
                    item.name.as_str(),
                    field.name.as_str(),
                    field.docs.as_str(),
                    field.line,
                )
            })
        })
        .collect();
    assert_eq!(
        fields,
        [
            ("Record", "name", "标题。", 18),
            ("Record", "code", "记录值。", 23),
            ("Other", "code", "状态码。", 28),
        ]
    );
    assert_eq!(variants[2].members[1].signature, "pub code: T");
}

#[test]
fn newtype_field_documentation_uses_its_own_location_and_lint_scope() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let source = include_str!("../fixtures/doc_newtype_lints.gg");
    let check = |src: &str, expected: &[(u32, u32, &str, &str)]| {
        let output = single_file(&compiler, src);
        let diagnostics = output.diagnostics().items();
        assert_eq!(output.is_success(), expected.is_empty(), "{diagnostics:?}");
        assert_eq!(diagnostics.len(), expected.len(), "{diagnostics:?}");
        for (d, &(line, column, code, message)) in diagnostics.iter().zip(expected) {
            let span = d.span().unwrap();
            assert_eq!((span.line(), span.column()), (line, column));
            assert_eq!(d.code().to_string(), code);
            assert_eq!(d.severity(), Severity::Error);
            assert_eq!(d.message(), message);
        }
    };
    let missing = "公共字段 `0` 缺少 `///` 文档";
    check(
        source,
        &[(12, 9, "E0063", missing), (15, 27, "E0063", missing)],
    );
    check(
        &source.replace("deny(missing_docs)", "forbid(missing_docs)"),
        &[(22, 5, "E0040", "`allow` 不能覆盖 `forbid(missing_docs)`")],
    );
    check(
        &source.replace("deny(missing_docs)", "allow(missing_docs)"),
        &[],
    );
    check(
        &source.replace("#[cfg(true)]", "/// 数字。").replace(
            "pub (T, int)",
            "\n    /// 一个值和编号。\n    pub (T, int)\n",
        ),
        &[],
    );
}

#[test]
fn missing_docs_checks_active_public_fields_of_public_record_variants() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let source = include_str!("../fixtures/doc_variant_field_lints.gg");
    let check = |src: &str, expected: &[(u32, u32, &str)]| {
        let output = single_file(&compiler, src);
        assert_eq!(
            output.is_success(),
            expected.is_empty(),
            "{:?}",
            output.diagnostics().items()
        );
        let actual: Vec<_> = output
            .diagnostics()
            .items()
            .iter()
            .map(|diagnostic| {
                assert_eq!(diagnostic.code().to_string(), "E0063");
                assert_eq!(diagnostic.severity(), Severity::Error);
                let span = diagnostic.span().unwrap();
                (span.line(), span.column(), diagnostic.message())
            })
            .collect();
        assert_eq!(actual, expected);
    };
    let code = "公共字段 `code` 缺少 `///` 文档";
    check(source, &[(28, 13, code), (35, 13, code)]);
    check(
        &source.replace("cfg(test)", "cfg(not(test))"),
        &[
            (9, 9, "公共字段 `removed` 缺少 `///` 文档"),
            (18, 13, "公共字段 `inactive` 缺少 `///` 文档"),
            (24, 13, "公共字段 `excluded` 缺少 `///` 文档"),
            (28, 13, code),
            (35, 13, code),
        ],
    );
    check(
        &source.replace("pub code:", "/// 状态。\n        pub code:"),
        &[],
    );
}

#[test]
fn documentation_and_missing_docs_filter_members_using_their_arena_indices() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let source = include_str!("../fixtures/doc_cfg_members.gg");
    let output = single_file(&compiler, source);
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    for (name, expected) in [
        ("Point", ["kept", "another"]),
        ("Shade", ["Bright", "Warm"]),
        ("Word", ["kept_word", "another_word"]),
    ] {
        let item = module.items.iter().find(|item| item.name == name).unwrap();
        let members: Vec<_> = item
            .members
            .iter()
            .map(|field| field.name.as_str())
            .collect();
        assert_eq!(members, expected);
        for declaration in std::iter::once(item).chain(&item.members) {
            let line = source.lines().nth(declaration.line as usize - 1).unwrap();
            assert!(
                line.contains(&declaration.name),
                "{line:?} 缺少 {}",
                declaration.name
            );
        }
    }
    let enabled = single_file(&compiler, &source.replace("cfg(test)", "cfg(not(test))"));
    assert!(!enabled.is_success());
    let errors: Vec<_> = enabled
        .diagnostics()
        .items()
        .iter()
        .filter(|diag| diag.code().to_string() == "E0063")
        .map(|diag| diag.message().to_owned())
        .collect();
    assert_eq!(errors.len(), 2);
    assert!(errors.iter().any(|msg| msg.contains("`removed`")));
    assert!(errors.iter().any(|msg| msg.contains("`removed_word`")));
}

#[test]
fn doc_signatures_keep_alias_targets_but_not_value_initializers() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let output = single_file(&compiler, include_str!("../fixtures/doc_type_aliases.gg"));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("缺少文档");
    let module = world.modules.iter().find(|m| m.path == "main").unwrap();
    let signatures: Vec<_> = module
        .items
        .iter()
        .flat_map(|item| std::iter::once(item).chain(&item.members))
        .map(|item| item.signature.as_str())
        .collect();
    assert_eq!(
        signatures,
        [
            "pub type Count = u32",
            "pub type Pair[T] = (T, T)",
            "pub type Buffer = [u8; 4]",
            "pub const MAX: int",
            "pub type Maybe[T] = Option[T]",
            "pub type Mapper[T] = fn(T) T",
            "pub type RefPair = (&int, &int)",
            "pub type Matrix = [[u8; 3]; 2]",
            "pub fn inc(n: int) int",
            "pub trait Store",
            "type Value",
            "type Tag = u32",
        ]
    );
}

#[test]
fn harness_collection_keeps_documentation_at_source_visibility() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let source = include_str!("../fixtures/doc_harness_visibility.gg");
    let target = TargetName::X86_64Linux;
    for (request, public) in [
        (
            CompileRequest::single_file_test("lib.gg", source, target),
            "public_case",
        ),
        (
            CompileRequest::single_file_bench("lib.gg", source, target),
            "public_bench",
        ),
    ] {
        let output = compile(&compiler, request);
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        let docs = output.docs().expect("缺少文档");
        let library = docs.modules.iter().find(|m| m.path == "lib").unwrap();
        let names: Vec<_> = library
            .items
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(names, ["twice", public]);
    }
}

#[test]
fn doc_world_and_missing_docs_contracts() {
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);

    // 1. 公共 API 收集与成员过滤。
    let output = single_file(
        &compiler,
        "//! 模块文档\n\
         /// 加一。\n\
         /// 细节第二行。\n\
         pub fn add(a: int) int = a + 1\n\
         /// 点。\n\
         pub struct Point {\n    pub x: int,\n    y: int\n}\n\
         fn private_helper() {}\n\
         pub struct Hidden {\n    z: int\n}\n\
         fn main() {}\n",
    );
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let world = output.docs().expect("成功编译必须产出文档世界");
    let module = world
        .modules
        .iter()
        .find(|module| module.path == "main")
        .expect("缺少 main 模块");
    assert!(module.docs.contains("模块文档"), "{}", module.docs);
    let add = module
        .items
        .iter()
        .find(|item| item.name == "add")
        .expect("缺少 add 项");
    assert_eq!(add.kind, "function");
    assert!(add.signature.contains("add"), "{}", add.signature);
    assert!(add.docs.contains("加一。"), "{}", add.docs);
    assert!(add.docs.contains("细节第二行。"), "{}", add.docs);
    assert_eq!(add.line, 4);
    let point = module
        .items
        .iter()
        .find(|item| item.name == "Point")
        .expect("缺少 Point 项");
    assert_eq!(point.kind, "struct");
    assert!(point.members.iter().any(|member| member.name == "x"));
    assert!(!point.members.iter().any(|member| member.name == "y"));
    assert!(
        !module
            .items
            .iter()
            .any(|item| item.name == "private_helper"),
        "私有项不得进入文档"
    );
    assert!(module.items.iter().any(|item| item.name == "Hidden"));
    assert_eq!(module.source_path.as_str(), "main.gg");

    // 2. 默认 missing_docs 警告与位置。
    let warned = single_file(&compiler, "pub fn undocumented() {}\nfn main() {}\n");
    assert!(warned.is_success(), "{:?}", warned.diagnostics().items());
    let warning = warned
        .diagnostics()
        .items()
        .iter()
        .find(|diagnostic| diagnostic.code().to_string() == "E0063")
        .expect("缺少 missing_docs 警告");
    assert_eq!(warning.severity(), Severity::Warning);
    assert!(warning.message().contains("缺少"), "{}", warning.message());
    let span = warning.span().expect("lint 必须带位置");
    assert_eq!(span.line(), 1);

    // 3. allow / deny 级别切换。
    let allowed = single_file(
        &compiler,
        "#![allow(missing_docs)]\npub fn f() {}\nfn main() {}\n",
    );
    assert!(
        !allowed
            .diagnostics()
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code().to_string() == "E0063"),
        "allow(missing_docs) 后不得报告 E0063"
    );
    let denied = single_file(
        &compiler,
        "#![deny(missing_docs)]\npub fn f() {}\nfn main() {}\n",
    );
    assert!(!denied.is_success());
    let error = denied
        .diagnostics()
        .items()
        .iter()
        .find(|diagnostic| diagnostic.code().to_string() == "E0063")
        .expect("deny 后必须报告 E0063");
    assert_eq!(error.severity(), Severity::Error);

    // 4. 公开字段与 trait 方法成员覆盖。
    let members = single_file(
        &compiler,
        "#![deny(missing_docs)]\n\
         /// 有文档。\n\
         pub struct S {\n    pub field: int\n}\n\
         /// 有文档。\n\
         pub trait T {\n    fn method(self: &Self)\n}\n\
         fn main() {}\n",
    );
    assert!(!members.is_success(), "{:?}", members.diagnostics().items());
    let missing: Vec<String> = members
        .diagnostics()
        .items()
        .iter()
        .filter(|diagnostic| diagnostic.code().to_string() == "E0063")
        .map(|diagnostic| diagnostic.message().to_owned())
        .collect();
    assert!(
        missing.iter().any(|message| message.contains("field")),
        "{missing:?}"
    );
    assert!(
        missing.iter().any(|message| message.contains("method")),
        "{missing:?}"
    );

    // 5. doctest 错误回锚定与宏展开链 note。
    let doctest_err = compile(
        &compiler,
        CompileRequest::single_file_test(
            "main.gg",
            "/// 文档。\n/// ```gugu\n/// nope()\n/// ```\npub fn f() {}\nfn main() {}\n",
            TargetName::X86_64Linux,
        ),
    );
    assert!(!doctest_err.is_success());
    let error = doctest_err
        .diagnostics()
        .items()
        .iter()
        .find(|diagnostic| diagnostic.severity() == Severity::Error)
        .expect("doctest 必须产生错误");
    let span = error.span().expect("错误必须带主位置");
    assert_eq!(span.path().to_str().unwrap_or(""), "main.gg", "{span:?}");
    assert_eq!(span.line(), 2, "错误必须锚定到围栏行：{span:?}");
    assert!(
        doctest_err
            .diagnostics()
            .items()
            .iter()
            .any(|diagnostic| diagnostic.severity() == Severity::Note
                && diagnostic.message().contains("宏调用位置")),
        "必须给出宏展开链 note：{:?}",
        doctest_err.diagnostics().items()
    );

    // 6. 生成的 doctest 模块不触发 missing_docs。
    let doctest_ok = compile(
        &compiler,
        CompileRequest::single_file_test(
            "main.gg",
            "//! 主模块文档\n/// 文档。\n/// ```gugu\n/// if 1 != 1 { panic(\"x\") }\n/// ```\npub fn f() {}\nfn main() {}\n",
            TargetName::X86_64Linux,
        ),
    );
    assert!(
        doctest_ok.is_success(),
        "{:?}",
        doctest_ok.diagnostics().items()
    );
    assert!(
        !doctest_ok
            .diagnostics()
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code().to_string() == "E0063"),
        "生成模块不得触发 missing_docs"
    );
}
