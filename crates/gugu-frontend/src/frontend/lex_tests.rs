use crate::{
    diagnostics::{Diagnostic, DiagnosticCode},
    source::{SourceMap, SourceSnapshot},
};

use super::lex::lex;
use gugu_sema::token::{TokenKind, TriviaKind};

fn lex_source(source: &str) -> (Vec<TokenKind>, Vec<DiagnosticCode>) {
    let snapshot = SourceSnapshot::from_str("lex.gg", source).expect("utf-8 fixture");
    let map = SourceMap::new(vec![snapshot.clone()]).expect("unique path");
    let file = map.file_id("lex.gg").expect("registered");
    let lexed = lex(&snapshot, &map, file);
    let kinds = lexed.buffer.tokens.iter().map(|token| token.kind).collect();
    let codes = lexed
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code())
        .collect();
    (kinds, codes)
}

fn kinds_without_eof(source: &str) -> Vec<TokenKind> {
    let (mut kinds, diagnostics) = lex_source(source);
    assert!(
        diagnostics.is_empty(),
        "unexpected diagnostics for `{source}`: {diagnostics:?}"
    );
    assert_eq!(kinds.pop(), Some(TokenKind::Eof));
    kinds
}

#[test]
fn longest_match_punctuation() {
    assert_eq!(
        kinds_without_eof("&& || .. :: != += <<= >>= => ..."),
        [
            TokenKind::AndAnd,
            TokenKind::OrOr,
            TokenKind::DotDot,
            TokenKind::PathSep,
            TokenKind::Ne,
            TokenKind::PlusEq,
            TokenKind::ShlEq,
            TokenKind::ShrEq,
            TokenKind::FatArrow,
            TokenKind::DotDotDot,
        ]
    );
}

#[test]
fn whitespace_splits_operators() {
    assert_eq!(
        kinds_without_eof("& & | |"),
        [TokenKind::And, TokenKind::And, TokenKind::Or, TokenKind::Or,]
    );
    assert_eq!(
        kinds_without_eof("&&x"),
        [TokenKind::AndAnd, TokenKind::Ident]
    );
}

#[test]
fn keywords_and_contextual_idents() {
    assert_eq!(kinds_without_eof("fn"), [TokenKind::KwFn]);
    assert_eq!(kinds_without_eof("source"), [TokenKind::Ident]);
    assert_eq!(
        kinds_without_eof("self Self"),
        [TokenKind::Ident, TokenKind::Ident]
    );
}

#[test]
fn integers_and_floats() {
    assert_eq!(
        kinds_without_eof("42 0xFF 0b1010 0o755 1_000"),
        [
            TokenKind::Int,
            TokenKind::Int,
            TokenKind::Int,
            TokenKind::Int,
            TokenKind::Int,
        ]
    );
    assert_eq!(
        kinds_without_eof("0.0 3.14 1e-9 5.0"),
        [
            TokenKind::Float,
            TokenKind::Float,
            TokenKind::Float,
            TokenKind::Float,
        ]
    );
    assert_eq!(kinds_without_eof(".5"), [TokenKind::Dot, TokenKind::Int]);
    assert_eq!(kinds_without_eof("5."), [TokenKind::Int, TokenKind::Dot]);
}

#[test]
fn invalid_numbers() {
    let (_, codes) = lex_source("08");
    assert_eq!(codes, [DiagnosticCode::LexInvalidNumeric]);
    let (_, codes) = lex_source("1foo");
    assert_eq!(codes, [DiagnosticCode::LexInvalidNumeric]);
    let (_, codes) = lex_source("0x_1");
    assert_eq!(codes, [DiagnosticCode::LexInvalidNumeric]);
}

#[test]
fn strings_chars_and_raw() {
    assert_eq!(
        kinds_without_eof(r#""hi" 'A' b"xy" b'x' c"ok" raw"a" raw"""a"b""""#),
        [
            TokenKind::String,
            TokenKind::Char,
            TokenKind::ByteString,
            TokenKind::ByteChar,
            TokenKind::CString,
            TokenKind::RawString,
            TokenKind::RawString,
        ]
    );
}

#[test]
fn literal_prefixes_require_the_whole_adjacent_identifier() {
    use TokenKind::{ByteChar, ByteString, CString, Char, FStringEnd, FStringStart, FStringText};
    use TokenKind::{Ident, KwFn, KwIf, RawString, String};

    for (source, expected) in [
        (r#"f b c raw"#, &[Ident, Ident, Ident, Ident][..]),
        (
            r#"f"x" b"x" c"x" raw"x" b'x'"#,
            &[
                FStringStart,
                FStringText,
                FStringEnd,
                ByteString,
                CString,
                RawString,
                ByteChar,
            ],
        ),
        (
            r#"f "x" b 'x' c "x" raw "x""#,
            &[Ident, String, Ident, Char, Ident, String, Ident, String],
        ),
        (
            r#"ff"x" bb"x" cc"x" raw_suffix"x" _raw"x""#,
            &[
                Ident, String, Ident, String, Ident, String, Ident, String, Ident, String,
            ],
        ),
        (
            r#"f'x' c'x' raw'x'"#,
            &[Ident, Char, Ident, Char, Ident, Char],
        ),
        (r#"fn"x" if'x'"#, &[KwFn, String, KwIf, Char]),
        (r#"raw"""x""""#, &[RawString]),
    ] {
        assert_eq!(kinds_without_eof(source), expected, "{source}");
    }
}

#[test]
fn nested_block_comment_is_trivia() {
    let snapshot =
        SourceSnapshot::from_str("lex.gg", "a /* outer /* inner */ still */ b").expect("utf-8");
    let map = SourceMap::new(vec![snapshot.clone()]).expect("unique");
    let file = map.file_id("lex.gg").expect("file");
    let lexed = lex(&snapshot, &map, file);
    assert!(lexed.diagnostics.is_empty());
    let ident_b = &lexed.buffer.tokens[1];
    assert_eq!(ident_b.kind, TokenKind::Ident);
    assert!(
        lexed
            .buffer
            .leading_trivia(ident_b)
            .iter()
            .any(|trivia| trivia.kind == TriviaKind::BlockComment)
    );
}

#[test]
fn line_continue_trivia_keeps_newline() {
    let snapshot = SourceSnapshot::from_str("lex.gg", "let y =\n    xs").expect("utf-8");
    let map = SourceMap::new(vec![snapshot.clone()]).expect("unique");
    let file = map.file_id("lex.gg").expect("file");
    let lexed = lex(&snapshot, &map, file);
    let eq = lexed
        .buffer
        .tokens
        .iter()
        .find(|token| token.kind == TokenKind::Eq)
        .unwrap();
    assert!(eq.kind.continues_line());
    let xs = lexed
        .buffer
        .tokens
        .iter()
        .find(|token| token.kind == TokenKind::Ident && token.text(snapshot.content()) == "xs")
        .unwrap();
    assert!(
        lexed
            .buffer
            .leading_trivia(xs)
            .iter()
            .any(|trivia| trivia.kind == TriviaKind::Newline)
    );
}

#[test]
fn fstring_interpolation_tokens() {
    assert_eq!(
        kinds_without_eof(r#"f"hello {name}!""#),
        [
            TokenKind::FStringStart,
            TokenKind::FStringText,
            TokenKind::FStringInterpOpen,
            TokenKind::Ident,
            TokenKind::FStringInterpClose,
            TokenKind::FStringText,
            TokenKind::FStringEnd,
        ]
    );
    assert_eq!(
        kinds_without_eof(r#"f"{id:08x}""#),
        [
            TokenKind::FStringStart,
            TokenKind::FStringInterpOpen,
            TokenKind::Ident,
            TokenKind::FormatSpec,
            TokenKind::FStringInterpClose,
            TokenKind::FStringEnd,
        ]
    );
}

#[test]
fn nested_fstring_is_lex_error() {
    let (_, codes) = lex_source(r#"f"{f"x"}""#);
    assert!(codes.contains(&DiagnosticCode::LexInvalidToken));
}

#[test]
fn unknown_attribute_and_cfg_tokens() {
    let (_, codes) = lex_source("#[unknown] fn f() {}");
    assert_eq!(codes, [DiagnosticCode::LexUnknownAttribute]);
    assert_eq!(
        kinds_without_eof(r#"#[cfg(os = "linux")]"#),
        [
            TokenKind::Hash,
            TokenKind::LBracket,
            TokenKind::Ident,
            TokenKind::LParen,
            TokenKind::Ident,
            TokenKind::Eq,
            TokenKind::String,
            TokenKind::RParen,
            TokenKind::RBracket,
        ]
    );
    let (_, codes) = lex_source("#[repr(foo)]");
    assert_eq!(codes, [DiagnosticCode::LexInvalidAttributeArg]);
    let (_, codes) = lex_source("#[derive(Debug)]");
    assert_eq!(codes, [DiagnosticCode::LexInvalidAttributeArg]);
    let (_, codes) = lex_source("#[cfg(1)]");
    assert_eq!(codes, [DiagnosticCode::LexInvalidAttributeArg]);
}

#[test]
fn empty_cfg_predicates_mark_their_own_opening_parentheses() {
    let source = concat!(
        "struct First {}\r\n",
        "#[cfg()] struct A {}\r\n",
        "#[cfg(any())] struct B {}\r\n",
        "#[cfg(all(true, not()))] struct C {}\r\n",
        "/* 茶 */ #[cfg(any(false, all()))] struct D {}\r\n",
        "#[cfg(not(/* 空 */))] struct E {}\r\n",
        "#[cfg(all(true, any(false, true)))] struct Last {}\r\n",
    );
    let snapshot = SourceSnapshot::from_str("cfg.gg", source).unwrap();
    let map = SourceMap::new(vec![snapshot.clone()]).unwrap();
    let lexed = lex(&snapshot, &map, map.file_id("cfg.gg").unwrap());
    assert_eq!(lexed.diagnostics.len(), 5);
    let mut expected = Vec::new();
    for (index, diagnostic) in lexed.diagnostics.iter().enumerate() {
        let line = source.lines().nth(index + 1).unwrap();
        let before = line.rsplit_once('(').unwrap().0;
        let start = source.find(line).unwrap() + before.len();
        expected.push(start);
        let span = diagnostic.span().unwrap();
        assert_eq!(diagnostic.code(), DiagnosticCode::LexInvalidAttributeArg);
        assert_eq!(diagnostic.message(), "cfg 谓词不能为空");
        assert_eq!(
            (span.start() as usize, span.end() as usize),
            (start, start + 1)
        );
        assert_eq!(span.line() as usize, index + 2);
        assert_eq!(span.column() as usize, before.chars().count() + 1);
    }
    let marked = lexed
        .buffer
        .tokens
        .iter()
        .filter(|token| token.kind == TokenKind::Error)
        .map(|token| token.start as usize)
        .collect::<Vec<_>>();
    assert_eq!(marked, expected);
}

fn attribute_error(source: &str, code: DiagnosticCode) -> Diagnostic {
    let snapshot = SourceSnapshot::from_str("lex.gg", source).unwrap();
    let map = SourceMap::new(vec![snapshot.clone()]).unwrap();
    let file = map.file_id("lex.gg").unwrap();
    let mut lexed = lex(&snapshot, &map, file);
    assert_eq!(lexed.diagnostics.len(), 1, "{source}");
    let diagnostic = lexed.diagnostics.pop().unwrap();
    assert_eq!(diagnostic.code(), code);
    diagnostic
}

#[test]
fn unknown_cfg_groups_mark_the_name_and_suggest_only_unique_operators() {
    for (written, hint) in [
        ("ont", Some("not")),
        ("ale", Some("all")),
        ("ayn", Some("any")),
        ("nott", Some("not")),
        ("aly", None),
        ("ny", None),
        ("custom", None),
        ("test", None),
    ] {
        let source = format!("/* 茶 */ #[cfg(all(true, {written}(false)))]");
        let diagnostic = attribute_error(&source, DiagnosticCode::LexInvalidAttributeArg);
        let span = diagnostic.span().unwrap();
        assert_eq!(&source[span.start() as usize..span.end() as usize], written);
        assert_eq!(
            span.column() as usize,
            "/* 茶 */ #[cfg(all(true, ".chars().count() + 1
        );
        let mut expected = format!("未知 cfg 组合谓词 `{written}`");
        if let Some(name) = hint {
            expected.push_str(&format!("；是否想写 `{name}`？"));
        }
        assert_eq!(diagnostic.message(), expected);
    }
    for source in [
        r#"#[cfg(ayn)]"#,
        r#"#[cfg(ont = "yes")]"#,
        "#[cfg(any(test, bench))]",
    ] {
        assert!(lex_source(source).1.is_empty(), "{source}");
    }
}

#[test]
fn unknown_attributes_suggest_only_one_registered_attribute_name() {
    let error = |source: &str| attribute_error(source, DiagnosticCode::LexUnknownAttribute);
    for (source, written, hint) in [
        ("#[inlien]", "inlien", "inline"),
        ("#![deni(unused)]", "deni", "deny"),
        ("#[dervie(Clone)]", "dervie", "derive"),
        ("#[cgf(true)]", "cgf", "cfg"),
        ("#[shoud_panic]", "shoud_panic", "should_panic"),
        (r#"#[exprot_name = "f"]"#, "exprot_name", "export_name"),
    ] {
        let diagnostic = error(source);
        let span = diagnostic.span().unwrap();
        assert_eq!(&source[span.start() as usize..span.end() as usize], written);
        assert_eq!(
            diagnostic.message(),
            format!("未知属性 `{written}`；是否想写 `{hint}`？")
        );
    }
    // cfi 到 cfg 和 ffi 各差一次替换；不能按登记顺序猜测。参数名不在候选表里。
    for name in ["cfi", "cf", "unknown", "StableHsh", "unuesd"] {
        let source = format!("#[{name}]");
        assert_eq!(error(&source).message(), format!("未知属性 `{name}`"));
    }
    assert_eq!(error("#[123]").message(), "属性名必须是标识符");
    assert_eq!(error("#[]").message(), "属性不能为空");
}

#[test]
fn attribute_name_lists_suggest_a_unique_unwritten_name_without_accepting_it() {
    let error = |source: &str| attribute_error(source, DiagnosticCode::LexInvalidAttributeArg);
    for (source, written, hint) in [
        ("#[allow(unuesd)]", "unuesd", "unused"),
        ("#[warn(non_snake_cas)]", "non_snake_cas", "non_snake_case"),
        ("#[deny(missing_dods)]", "missing_dods", "missing_docs"),
        ("#![forbid(un_used)]", "un_used", "unused"),
        ("#[derive(Eq, Clnoe)]", "Clnoe", "Clone"),
        ("#[derive(StableHsh,)]", "StableHsh", "StableHash"),
    ] {
        let diagnostic = error(source);
        let span = diagnostic.span().expect("保留原始拼写范围");
        assert_eq!(&source[span.start() as usize..span.end() as usize], written);
        assert!(
            diagnostic
                .message()
                .ends_with(&format!("；是否想写 `{hint}`？"))
        );
    }
    for (source, message) in [
        ("#[derive(Eqq)]", "derive 不允许 `Eqq`"),
        ("#[allow(unusd, unused)]", "未知 lint `unusd`"),
        ("#[derive(Hash, Hahs)]", "derive 不允许 `Hahs`"),
        ("#[warn(Clnoe)]", "未知 lint `Clnoe`"),
        ("#[derive(unuesd)]", "derive 不允许 `unuesd`"),
        ("#[allow(123)]", "未知 lint `123`"),
        ("#[allow(unused use_order)]", "lint 名必须用逗号分隔"),
        ("#[derive()]", "derive 缺少参数"),
    ] {
        assert_eq!(error(source).message(), message);
    }
    kinds_without_eof("#[derive(Clone, Eq, Ord, Hash, StableHash, StableOrd, Print,)]");
    kinds_without_eof("#[allow(unused, dead_code,)]");
}

#[test]
fn invalid_escapes_keep_scalar_spans_and_resume_after_the_matching_quote() {
    for (literal, marked) in [
        (r#"b"\x茶""#, r"\x茶"),
        (r#"c"\xA🍊""#, r"\xA🍊"),
        (r#"b'\x茶'"#, r"\x茶"),
        (r#""\u茶""#, r"\u茶"),
        (r#"b"\x""#, r"\x"),
        (r#"b'\xA'"#, r"\xA"),
        (r#""\u""#, r"\u"),
        (r#""\q'no""#, r"\q"),
        (r#""\q\"no""#, r"\q"),
        (r#"f"\q\"no""#, r"\q"),
        (r#"'\q"no'"#, r"\q"),
    ] {
        let source = format!("/* 橘🍊 */ {literal} + 42\r\n1foo");
        let snapshot = SourceSnapshot::from_str("lex.gg", &source).unwrap();
        let map = SourceMap::new(vec![snapshot.clone()]).unwrap();
        let lexed = lex(&snapshot, &map, map.file_id("lex.gg").unwrap());
        assert_eq!(lexed.diagnostics.len(), 2, "{literal}");
        let first = &lexed.diagnostics[0];
        assert_eq!(first.code(), DiagnosticCode::LexInvalidEscape);
        let span = first.span().unwrap();
        assert_eq!(&source[span.start() as usize..span.end() as usize], marked);
        assert_eq!(
            span.column() as usize,
            source[..source.find('\\').unwrap()].chars().count() + 1
        );
        let second = &lexed.diagnostics[1];
        assert_eq!(second.code(), DiagnosticCode::LexInvalidNumeric);
        assert_eq!(second.span().unwrap().line(), 2);
        let tokens = &lexed.buffer.tokens;
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Plus));
        assert!(
            tokens
                .iter()
                .any(|t| t.kind == TokenKind::Int && t.text(&source) == "42")
        );
    }
}

#[test]
fn invalid_escapes_and_c_string_nul() {
    let (_, codes) = lex_source(r#""\q""#);
    assert_eq!(codes, [DiagnosticCode::LexInvalidEscape]);
    let (_, codes) = lex_source(r#"'\u{D800}'"#);
    assert_eq!(codes, [DiagnosticCode::LexInvalidUnicodeScalar]);
    let (_, codes) = lex_source("c\"a\\0b\"");
    assert_eq!(codes, [DiagnosticCode::LexCStringNul]);
    let (_, codes) = lex_source("b'\\u{1F600}'");
    assert_eq!(codes, [DiagnosticCode::LexInvalidByteChar]);
}

#[test]
fn fixture_literals_and_attributes() {
    let source = include_str!("fixtures/literals.gg");
    let (kinds, codes) = lex_source(source);
    assert!(codes.is_empty(), "{codes:?}");
    assert!(kinds.contains(&TokenKind::Float));
    assert!(kinds.contains(&TokenKind::RawString));
    let source = include_str!("fixtures/attributes.gg");
    let (_, codes) = lex_source(source);
    assert!(codes.is_empty(), "{codes:?}");
}

#[test]
fn fixture_comments_trivia_kinds() {
    let source = include_str!("fixtures/comments.gg");
    let snapshot = SourceSnapshot::from_str("comments.gg", source).expect("utf-8");
    let map = SourceMap::new(vec![snapshot.clone()]).expect("unique");
    let file = map.file_id("comments.gg").expect("registered");
    let lexed = lex(&snapshot, &map, file);
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    let fn_tokens: Vec<_> = lexed
        .buffer
        .tokens
        .iter()
        .filter(|token| token.kind == TokenKind::KwFn)
        .collect();
    assert_eq!(fn_tokens.len(), 2);
    // `//!` 是文件级文档，`///` 附着在其后的声明上。
    let leading = lexed.buffer.leading_trivia(fn_tokens[0]);
    assert!(
        leading
            .iter()
            .any(|t| t.kind == TriviaKind::InnerDocComment)
    );
    assert!(leading.iter().any(|t| t.kind == TriviaKind::DocComment));
    let zero_leading = lexed.buffer.leading_trivia(fn_tokens[1]);
    assert!(
        zero_leading
            .iter()
            .any(|t| t.kind == TriviaKind::LineComment)
    );
    assert!(
        zero_leading
            .iter()
            .any(|t| t.kind == TriviaKind::BlockComment)
    );
}

#[test]
fn unicode_ident_is_invalid_token() {
    let (_, codes) = lex_source("let α = 1");
    assert_eq!(codes, [DiagnosticCode::LexInvalidToken]);
}

#[test]
fn raw_single_rejects_unescaped_newline() {
    let (_, codes) = lex_source("raw\"a\nb");
    assert_eq!(codes, [DiagnosticCode::LexUnterminated]);
}

#[test]
fn underscore_confines_to_digit_boundaries() {
    let (_, codes) = lex_source("1_000_");
    assert_eq!(codes, [DiagnosticCode::LexInvalidNumeric]);
    let (_, codes) = lex_source("0o_7");
    assert_eq!(codes, [DiagnosticCode::LexInvalidNumeric]);
    let (_, codes) = lex_source("0b_1");
    assert_eq!(codes, [DiagnosticCode::LexInvalidNumeric]);
}

#[test]
fn numeric_separators_require_digits_in_the_same_run() {
    for literal in [
        "1e_2",
        "1E+_2",
        "1.2e-_3",
        "1e__2",
        "1e2_",
        "1e2__3",
        "1_0.2_5e-_3",
        "1_",
        "1__2",
        "0.2_",
        "0x_FF",
        "0xF__A",
        "0o7_8",
        "0b1_2",
    ] {
        let (tokens, diagnostics) = lex_source(&format!("{literal}+4"));
        assert_eq!(
            diagnostics,
            [DiagnosticCode::LexInvalidNumeric],
            "{literal}"
        );
        assert_eq!(
            tokens,
            [
                TokenKind::Error,
                TokenKind::Plus,
                TokenKind::Int,
                TokenKind::Eof
            ],
            "{literal}"
        );
    }
    assert_eq!(
        kinds_without_eof("1e2_3 1_0.2_5E-0_3 1.0e+0_1 0xF_F 0b1_0 0o7_5"),
        [
            TokenKind::Float,
            TokenKind::Float,
            TokenKind::Float,
            TokenKind::Int,
            TokenKind::Int,
            TokenKind::Int,
        ]
    );
    let (_, diagnostics) = lex_source(r#"f"比值 {1e_2}""#);
    assert_eq!(diagnostics, [DiagnosticCode::LexInvalidNumeric]);
}

fn assert_invalid_leading_zero(source: &str, literal: &str, expected: &[TokenKind]) {
    assert_invalid_numeric(source, literal, "禁止前导 0 表示八进制", expected);
}

fn assert_invalid_numeric(source: &str, literal: &str, message: &str, expected: &[TokenKind]) {
    let snapshot = SourceSnapshot::from_str("lex.gg", source).unwrap();
    let map = SourceMap::new(vec![snapshot.clone()]).unwrap();
    let lexed = lex(&snapshot, &map, map.file_id("lex.gg").unwrap());
    let tokens = &lexed.buffer.tokens;
    let kinds: Vec<_> = tokens.iter().map(|token| token.kind).collect();
    assert_eq!(kinds, expected, "{source}");
    assert_eq!(lexed.diagnostics.len(), 1, "{source}");
    let diagnostic = &lexed.diagnostics[0];
    assert_eq!(
        diagnostic.code(),
        DiagnosticCode::LexInvalidNumeric,
        "{source}"
    );
    assert_eq!(diagnostic.message(), message, "{source}");
    let span = diagnostic.span().unwrap();
    let start = source.find(literal).unwrap();
    assert_eq!(
        (span.start() as usize, span.end() as usize),
        (start, start + literal.len()),
        "{source}"
    );
    let error = tokens
        .iter()
        .find(|token| token.kind == TokenKind::Error)
        .unwrap();
    assert_eq!(error.text(source), literal, "{source}");
    assert_eq!(
        (error.start, error.end),
        (span.start(), span.end()),
        "{source}"
    );
}

#[test]
fn decimal_leading_zero_cannot_be_hidden_by_separators() {
    use TokenKind::{DotDot, Eof, Error, Int, Plus};
    for literal in ["0_8", "0_01", "0_1.25", "0_1e2", "0_1foo"] {
        assert_invalid_leading_zero(&format!("{literal}+4"), literal, &[Error, Plus, Int, Eof]);
    }
    assert_invalid_leading_zero("0_1..2", "0_1", &[Error, DotDot, Int, Eof]);
}

#[test]
fn decimal_leading_zero_consumes_entire_malformed_number() {
    use TokenKind::{Eof, Error, Int, Plus};
    for literal in ["08", "0123", "012.3e4"] {
        assert_invalid_leading_zero(&format!("{literal}+4"), literal, &[Error, Plus, Int, Eof]);
    }
}

#[test]
fn decimal_leading_zero_is_rejected_inside_fstring_expression() {
    use TokenKind::{
        Eof, Error, FStringEnd, FStringInterpClose, FStringInterpOpen, FStringStart, FStringText,
        Int, Plus,
    };
    assert_invalid_leading_zero(
        r#"f"比值 {0_1+4}""#,
        "0_1",
        &[
            FStringStart,
            FStringText,
            FStringInterpOpen,
            Error,
            Plus,
            Int,
            FStringInterpClose,
            FStringEnd,
            Eof,
        ],
    );
}

#[test]
fn decimal_leading_zero_rule_does_not_change_other_digit_runs_or_dots() {
    use TokenKind::{Dot, DotDot, Float, Ident, Int, LParen, RParen};
    assert_eq!(
        kinds_without_eof("0 0.0 0e0 0.0e-0_3 1_000 0x0_F 0b0_1 0o0_7 1_0.2_5e-0_3"),
        [Int, Float, Float, Float, Int, Int, Int, Int, Float]
    );
    assert_eq!(kinds_without_eof("t.0.1"), [Ident, Dot, Int, Dot, Int]);
    assert_eq!(kinds_without_eof("0..1"), [Int, DotDot, Int]);
    assert_eq!(
        kinds_without_eof("1.2.floor()"),
        [Float, Dot, Ident, LParen, RParen]
    );
}

#[test]
fn decimal_leading_zero_with_separator_never_reaches_lir() {
    use crate::{CompileRequest, Compiler, TargetName};
    let source = "fn main() { let value = 0_8; _ = value }";
    let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "broken.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        !compilation.is_success(),
        "{:?}",
        compilation.diagnostics().items()
    );
    assert!(compilation.image_plan().is_none());
    let diagnostics = compilation.diagnostics().items();
    let invalid = diagnostics
        .iter()
        .find(|d| d.code() == DiagnosticCode::LexInvalidNumeric)
        .unwrap();
    let span = invalid.span().unwrap();
    assert_eq!(&source[span.start() as usize..span.end() as usize], "0_8");
}

#[test]
fn missing_numeric_first_digit_consumes_invalid_radix_suffix() {
    use TokenKind::{Eof, Error, Int, Plus};
    for (literal, message) in [
        ("0b2", "二进制数字缺失"),
        ("0o8", "八进制数字缺失"),
        ("0xG", "十六进制数字缺失"),
        ("0b2tail", "二进制数字缺失"),
    ] {
        assert_invalid_numeric(
            &format!("{literal}+4"),
            literal,
            message,
            &[Error, Plus, Int, Eof],
        );
    }
}

#[test]
fn missing_numeric_first_digit_consumes_invalid_exponent_suffix() {
    use TokenKind::{DotDot, Eof, Error, Int, Plus};
    for literal in ["1efoo", "1e+foo", "1.2e-bad"] {
        assert_invalid_numeric(
            &format!("{literal}+4"),
            literal,
            "指数缺少数字",
            &[Error, Plus, Int, Eof],
        );
    }
    assert_invalid_numeric(
        "1e-word..2",
        "1e-word",
        "指数缺少数字",
        &[Error, DotDot, Int, Eof],
    );
}

#[test]
fn missing_numeric_first_digit_recovers_fstring_expression() {
    use TokenKind::{
        Eof, Error, FStringEnd, FStringInterpClose, FStringInterpOpen, FStringStart, FStringText,
        Int, Plus,
    };
    assert_invalid_numeric(
        r#"f"比值 {1e+foo+4}!""#,
        "1e+foo",
        "指数缺少数字",
        &[
            FStringStart,
            FStringText,
            FStringInterpOpen,
            Error,
            Plus,
            Int,
            FStringInterpClose,
            FStringText,
            FStringEnd,
            Eof,
        ],
    );
}

#[test]
fn missing_numeric_first_digit_keeps_punctuation_and_valid_numbers() {
    use TokenKind::{Eof, Error, Float, Int, Plus};
    for (literal, message) in [
        ("0b", "二进制数字缺失"),
        ("0x", "十六进制数字缺失"),
        ("0o", "八进制数字缺失"),
        ("1e+", "指数缺少数字"),
    ] {
        assert_invalid_numeric(
            &format!("{literal}+4"),
            literal,
            message,
            &[Error, Plus, Int, Eof],
        );
    }
    assert_invalid_numeric("1e+", "1e+", "指数缺少数字", &[Error, Eof]);
    assert_invalid_numeric("0b 2", "0b", "二进制数字缺失", &[Error, Int, Eof]);
    assert_eq!(
        kinds_without_eof("0b10 0o7 0xF 1e2 1.2e-3"),
        [Int, Int, Int, Float, Float]
    );
}

#[test]
fn missing_numeric_first_digit_compile_diagnostic_covers_suffix() {
    use crate::{CompileRequest, Compiler, TargetName};
    let source = "fn main() { let value = 0b2; _ = value }";
    let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "broken.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compilation.is_success());
    assert!(compilation.image_plan().is_none());
    let diagnostics = compilation.diagnostics().items();
    let invalid = diagnostics
        .iter()
        .find(|d| d.code() == DiagnosticCode::LexInvalidNumeric)
        .unwrap();
    let span = invalid.span().unwrap();
    assert_eq!(invalid.message(), "二进制数字缺失");
    assert_eq!(&source[span.start() as usize..span.end() as usize], "0b2");
}

#[test]
fn second_decimal_point_is_invalid_number() {
    let (_, codes) = lex_source("1.2.3");
    assert_eq!(codes, [DiagnosticCode::LexInvalidNumeric]);
    let (_, codes) = lex_source("1e5e5");
    assert_eq!(codes, [DiagnosticCode::LexInvalidNumeric]);
    // 范围运算与点号访问仍按原规则分词
    assert_eq!(
        kinds_without_eof("0.0..1.0"),
        [TokenKind::Float, TokenKind::DotDot, TokenKind::Float]
    );
    assert_eq!(
        kinds_without_eof("1.2.floor()"),
        [
            TokenKind::Float,
            TokenKind::Dot,
            TokenKind::Ident,
            TokenKind::LParen,
            TokenKind::RParen
        ]
    );
}

#[test]
fn second_decimal_point_recovers_complete_malformed_suffix() {
    use TokenKind::{Eof, Error, Int, Plus};
    for literal in ["1.2.3", "1.2.3.4", "1.2.3foo", "1.2.3_4"] {
        assert_invalid_numeric(
            &format!("{literal}+4"),
            literal,
            "数字记号中不能出现两个小数点",
            &[Error, Plus, Int, Eof],
        );
    }
}

#[test]
fn second_decimal_point_stops_at_punctuation_and_whitespace() {
    use TokenKind::{Dot, DotDot, Eof, Error, Ident, Int, Minus};
    for (source, literal, tail) in [
        ("1.2.3.4..5", "1.2.3.4", &[Error, DotDot, Int, Eof][..]),
        ("1.2.3.member", "1.2.3", &[Error, Dot, Ident, Eof]),
        ("1.2.3 4", "1.2.3", &[Error, Int, Eof]),
        ("1.2.3e-4", "1.2.3e", &[Error, Minus, Int, Eof]),
    ] {
        assert_invalid_numeric(source, literal, "数字记号中不能出现两个小数点", tail);
    }
}

#[test]
fn second_decimal_point_recovers_fstring_expression() {
    use TokenKind::{
        Eof, Error, FStringEnd, FStringInterpClose, FStringInterpOpen, FStringStart, FStringText,
        Int, Plus,
    };
    assert_invalid_numeric(
        r#"f"比值 {1.2.3+5}!""#,
        "1.2.3",
        "数字记号中不能出现两个小数点",
        &[
            FStringStart,
            FStringText,
            FStringInterpOpen,
            Error,
            Plus,
            Int,
            FStringInterpClose,
            FStringText,
            FStringEnd,
            Eof,
        ],
    );
}

#[test]
fn second_decimal_point_preserves_legal_dot_boundaries() {
    use TokenKind::{Dot, DotDot, Float, Ident, Int, LParen, RParen};
    for literal in ["1.2e3.4", "1.2e-3.4", "1.2E+3.4", "1_0.2_5e-0_3.4", "1e2.3"] {
        assert_eq!(kinds_without_eof(literal), [Float, Dot, Int]);
    }
    assert_eq!(
        kinds_without_eof("1.2e3.floor()"),
        [Float, Dot, Ident, LParen, RParen]
    );
    assert_eq!(kinds_without_eof("1.2e3..4.0"), [Float, DotDot, Float]);
    assert_eq!(kinds_without_eof("t.0.1"), [Ident, Dot, Int, Dot, Int]);
    assert_eq!(kinds_without_eof("0.0..1.0"), [Float, DotDot, Float]);
}

#[test]
fn second_decimal_point_compile_diagnostic_covers_suffix() {
    use crate::{CompileRequest, Compiler, TargetName};
    let source = "fn main() { let value = 1.2.3; _ = value }";
    let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "broken.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compilation.is_success());
    assert!(compilation.image_plan().is_none());
    let invalid = compilation
        .diagnostics()
        .items()
        .iter()
        .find(|d| d.code() == DiagnosticCode::LexInvalidNumeric)
        .unwrap();
    let span = invalid.span().unwrap();
    assert_eq!(invalid.message(), "数字记号中不能出现两个小数点");
    assert_eq!(&source[span.start() as usize..span.end() as usize], "1.2.3");
}

#[test]
fn lex_errors_never_reach_image_plan() {
    use crate::{CompileRequest, Compiler, TargetName};
    let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "broken.gg",
        r#""unterminated"#,
        TargetName::X86_64Linux,
    ));
    assert!(!compilation.is_success());
    assert!(compilation.image_plan().is_none());
    assert_eq!(
        compilation.diagnostics().items()[0].code(),
        DiagnosticCode::LexUnterminated
    );
}
