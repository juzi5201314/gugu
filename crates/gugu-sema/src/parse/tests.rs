use super::{FragmentAst, FragmentKind, ParseOutput, parse, parse_fragment};
use crate::ast::{
    AssignOp, AstArena, AstRange, ExprId, ExprKind, FnBody, ItemKind, StmtId, StmtKind, StructBody,
};
use crate::diagnostics::DiagnosticCode;
use crate::source::{ExpansionId, SourceMap, SourceSnapshot};
use crate::token::TokenBuffer;

const SEMICOLONS: &str = include_str!("fixtures/semicolons.gg");

fn parse_with_diagnostics(source: &str) -> (ParseOutput, TokenBuffer) {
    let snapshot = SourceSnapshot::from_str("semicolons.gg", source).expect("合法源码快照");
    let sources = SourceMap::new(vec![snapshot.clone()]).expect("唯一源码路径");
    let file = sources.file_id("semicolons.gg").expect("已登记源码");
    let lexed = crate::lex(&snapshot, &sources, file);
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    let mut buffer = lexed.buffer;
    let parsed = parse(source, &sources, file, &mut buffer);
    (parsed, buffer)
}

fn parse_source(source: &str) -> (ParseOutput, TokenBuffer) {
    let (parsed, buffer) = parse_with_diagnostics(source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    (parsed, buffer)
}

fn function_block(
    parsed: &ParseOutput,
    buffer: &TokenBuffer,
    name: &str,
) -> (AstRange<StmtId>, Option<ExprId>) {
    let function = parsed
        .arena
        .fns
        .iter()
        .find(|function| {
            function
                .name
                .is_some_and(|symbol| buffer.intern.get_str(symbol) == name)
        })
        .expect("fixture 中存在指定函数");
    let FnBody::Block(body) = function.body else {
        panic!("fixture 函数必须使用块体");
    };
    let ExprKind::Block { stmts, tail } = parsed.arena.exprs[body.0 as usize].kind else {
        panic!("函数体必须是块表达式");
    };
    (stmts, tail)
}

#[test]
fn explicit_calls_leave_type_app_only_for_standalone_values() {
    let source = "fn main() { let f = id::[int]\n id::[int](1)\n async job::[int](2) }";
    let (parsed, _) = parse_source(source);
    let mut applications = Vec::new();
    let mut calls = Vec::new();
    for expression in &parsed.arena.exprs {
        let span = &expression.span;
        let text = &source[span.start() as usize..span.end() as usize];
        match expression.kind {
            ExprKind::TypeApp { .. } => applications.push(text),
            ExprKind::Call { type_args, .. } if type_args.len == 1 => calls.push(text),
            _ => {}
        }
    }
    assert_eq!(applications, ["id::[int]"]);
    assert_eq!(calls, ["id::[int](1)", "job::[int](2)"]);
}

#[test]
fn qualified_values_can_have_an_index_after_the_generic_owner() {
    let source = include_str!("fixtures/qualified_index.gg");
    let (parsed, _) = parse_source(source);
    let arena = &parsed.arena;
    let mut bases = Vec::new();
    for expr in &arena.exprs {
        let ExprKind::Index { base, .. } = expr.kind else {
            continue;
        };
        let ExprKind::Path(path) = arena.exprs[base.0 as usize].kind else {
            panic!("下标左侧应保留原路径");
        };
        let node = &arena.paths[path.0 as usize];
        let segments = node.segments.as_slice(&arena.segments);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].args.len, 1);
        assert_eq!(segments[1].args.len, 0);
        bases.push(&source[node.span.start() as usize..node.span.end() as usize]);
    }
    assert_eq!(bases, ["Lookup[int]::Front", "Text[string]::LABEL"]);
}

#[test]
fn callable_index_paths_keep_an_expression_for_each_selector() {
    let (parsed, _) = parse_source(include_str!("fixtures/call_indices.gg"));
    let args = &parsed.arena.generic_args;
    assert_eq!(args.len(), 4);
    for arg in args {
        let crate::ast::GenericArg::Expr(id) = arg else {
            panic!("调用下标路径应保留 ExprId");
        };
        assert!(matches!(
            parsed.arena.exprs[id.0 as usize].kind,
            ExprKind::Path(_)
        ));
    }
}

#[test]
fn semicolons_terminate_let_and_calls_on_separate_or_shared_lines() {
    let (parsed, buffer) = parse_source(SEMICOLONS);
    for name in ["main", "same_line"] {
        let (stmts, tail) = function_block(&parsed, &buffer, name);
        let ids = stmts.as_slice(&parsed.arena.stmt_ids);
        assert_eq!(ids.len(), 2, "{name} 应包含声明与调用");
        assert!(matches!(
            parsed.arena.stmts[ids[0].0 as usize].kind,
            StmtKind::Let { .. }
        ));
        assert!(matches!(
            parsed.arena.stmts[ids[1].0 as usize].kind,
            StmtKind::Expr {
                discarded: true,
                ..
            }
        ));
        assert!(tail.is_none(), "带分号的调用不得成为块值");
    }
}

#[test]
fn semicolons_terminate_special_statements_and_every_assignment_operator() {
    let (parsed, buffer) = parse_source(SEMICOLONS);
    let (stmts, tail) = function_block(&parsed, &buffer, "statements");
    let kinds: Vec<_> = stmts
        .as_slice(&parsed.arena.stmt_ids)
        .iter()
        .map(|id| &parsed.arena.stmts[id.0 as usize].kind)
        .collect();
    assert!(matches!(
        kinds[..7],
        [
            StmtKind::Let { init: None, .. },
            StmtKind::Let {
                else_block: Some(_),
                ..
            },
            StmtKind::Static { .. },
            StmtKind::Defer { ret: false, .. },
            StmtKind::Defer { ret: true, .. },
            StmtKind::Yield,
            StmtKind::SourceMacro { .. },
        ]
    ));
    let operators: Vec<_> = kinds[7..]
        .iter()
        .map(|kind| {
            let StmtKind::Assign { op, .. } = kind else {
                panic!("此段必须全是赋值语句")
            };
            *op
        })
        .collect();
    assert_eq!(
        operators,
        [
            AssignOp::Assign,
            AssignOp::Add,
            AssignOp::Sub,
            AssignOp::Mul,
            AssignOp::Div,
            AssignOp::Rem,
            AssignOp::BitAnd,
            AssignOp::BitOr,
            AssignOp::BitXor,
            AssignOp::Shl,
            AssignOp::Shr
        ]
    );
    assert!(tail.is_some(), "赋值后的裸表达式必须成为块值");
}

#[test]
fn semicolons_terminate_declarations_including_newtypes() {
    let source = include_str!("fixtures/semicolon_declarations.gg").trim_end();
    let (parsed, _) = parse_source(source);
    let newtypes = parsed
        .arena
        .items
        .iter()
        .filter(|item| {
            matches!(
                item.kind,
                ItemKind::Struct {
                    body: StructBody::Newtype(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(newtypes, 2, "同一行后接声明及文件末尾的 newtype 均应保留");
}

#[test]
fn semicolons_discard_expression_values_without_discarding_bare_tails() {
    let (parsed, buffer) = parse_source(SEMICOLONS);
    let (stmts, tail) = function_block(&parsed, &buffer, "value");
    assert_eq!(stmts.len, 2);
    assert!(matches!(
        parsed.arena.exprs[tail.expect("保留块值").0 as usize].kind,
        ExprKind::Binary { .. }
    ));
    let (stmts, tail) = function_block(&parsed, &buffer, "discarded");
    assert!(tail.is_none(), "分号必须丢弃末尾表达式的值");
    let ids = stmts.as_slice(&parsed.arena.stmt_ids);
    assert_eq!(ids.len(), 1);
    assert!(matches!(
        parsed.arena.stmts[ids[0].0 as usize].kind,
        StmtKind::Expr {
            discarded: true,
            ..
        }
    ));
}

#[test]
fn attribute_delimiters_keep_absolute_indices_in_appended_fragments() {
    use crate::ast::AttrKind;
    use crate::token::{TokenKind, checked_u32};

    let source = include_str!("fixtures/attr_delimiters.gg");
    let snapshot = SourceSnapshot::from_str("attributes.gg", source).expect("合法源码快照");
    let sources = SourceMap::new(vec![snapshot.clone()]).expect("唯一源码路径");
    let file = sources.file_id("attributes.gg").expect("已登记源码");
    let lexed = crate::lex(&snapshot, &sources, file);
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    let mut buffer = lexed.buffer;
    let parsed = parse(source, &sources, file, &mut buffer);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let mut arena = parsed.arena;

    // 宿主与两个片段的字节区间完全重合，但各自的属性必须引用自己的记号。
    for _ in 0..2 {
        let (_, next, diagnostics) = parse_fragment(
            source,
            &sources,
            file,
            ExpansionId::ROOT,
            FragmentKind::Items,
            arena,
            &mut buffer,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        arena = next;
    }
    // 此 fixture 只有属性使用方括号，注释里的右括号不算。
    let brackets: Vec<_> = buffer
        .tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| matches!(token.kind, TokenKind::LBracket | TokenKind::RBracket))
        .map(|(index, _)| checked_u32(index))
        .collect();
    assert_eq!(brackets.len(), 18);
    assert_eq!(arena.attrs.len(), 9);
    for (i, attr) in arena.attrs.iter().enumerate() {
        let token_open = brackets[2 * i];
        let token_close = brackets[2 * i + 1];
        let expected = if i % 3 == 0 {
            AttrKind::Inner {
                token_open,
                token_close,
            }
        } else {
            AttrKind::Outer {
                token_open,
                token_close,
            }
        };
        assert_eq!(attr.kind, expected);
    }
}

#[test]
fn semicolons_preserve_statement_fragment_eof_and_tail_semantics() {
    let source = include_str!("fixtures/semicolon_fragment.gg").trim_end();
    for (source, discarded) in [(source.to_owned(), false), (format!("{source};"), true)] {
        let snapshot = SourceSnapshot::from_str("fragment.gg", &source).expect("合法源码快照");
        let sources = SourceMap::new(vec![snapshot]).expect("唯一源码路径");
        let file = sources.file_id("fragment.gg").expect("已登记源码");
        let (fragment, arena, diagnostics) = parse_fragment(
            &source,
            &sources,
            file,
            ExpansionId::ROOT,
            FragmentKind::Statements,
            AstArena::default(),
            &mut TokenBuffer::default(),
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let FragmentAst::Statements(stmts, tail) = fragment else {
            panic!("必须得到语句片段");
        };
        assert_eq!(stmts.len(), if discarded { 3 } else { 2 });
        assert_eq!(tail.is_none(), discarded);
        assert!(matches!(
            arena.stmts[stmts[1].0 as usize].kind,
            StmtKind::Assign {
                op: AssignOp::Add,
                ..
            }
        ));
        if discarded {
            assert!(matches!(
                arena.stmts[stmts[2].0 as usize].kind,
                StmtKind::Expr {
                    discarded: true,
                    ..
                }
            ));
        }
    }
}

#[test]
fn semicolon_formatting_preserves_ast_and_is_idempotent() {
    let (before, before_tokens) = parse_source(SEMICOLONS);
    let formatted = crate::format::format_source("semicolons.gg", SEMICOLONS).expect("格式化成功");
    let (after, after_tokens) = parse_source(&formatted);
    assert_eq!(
        super::dump_ast(&before.file, &before.arena, &before_tokens.intern),
        super::dump_ast(&after.file, &after.arena, &after_tokens.intern),
        "格式化必须保留语句与块值结构",
    );
    assert_eq!(
        crate::format::format_source("semicolons.gg", &formatted).expect("再次格式化成功"),
        formatted
    );
}

#[test]
fn missing_struct_bodies_preserve_following_declarations() {
    for (source, missing) in [
        (include_str!("fixtures/missing_struct_body.gg"), 1),
        (include_str!("fixtures/missing_struct_bodies.gg"), 2),
    ] {
        let snapshot = SourceSnapshot::from_str("missing_struct.gg", source).expect("合法源码快照");
        let sources = SourceMap::new(vec![snapshot.clone()]).expect("唯一源码路径");
        let file = sources.file_id("missing_struct.gg").expect("已登记源码");
        let mut lexed = crate::lex(&snapshot, &sources, file);
        assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
        let parsed = parse(source, &sources, file, &mut lexed.buffer);
        assert_eq!(parsed.diagnostics.len(), missing);
        for (index, diagnostic) in parsed.diagnostics.iter().enumerate() {
            assert_eq!(diagnostic.code(), DiagnosticCode::ParseExpected);
            assert_eq!(diagnostic.message(), "结构体需要 `{`");
            assert_eq!(
                diagnostic.span().expect("诊断必须定位缺失体").line(),
                index as u32 + 2
            );
        }
        assert_eq!(parsed.file.items.len as usize, missing + 1);
        let (stmts, tail) = function_block(&parsed, &lexed.buffer, "main");
        assert_eq!(stmts.len, 0);
        assert!(tail.is_none());
    }
}

#[test]
fn malformed_struct_fields_stop_at_unconsumed_tokens() {
    let source = include_str!("fixtures/malformed_struct_fields.gg");
    let snapshot = SourceSnapshot::from_str("malformed_struct.gg", source).expect("合法源码快照");
    let sources = SourceMap::new(vec![snapshot.clone()]).expect("唯一源码路径");
    let file = sources.file_id("malformed_struct.gg").expect("已登记源码");
    let mut lexed = crate::lex(&snapshot, &sources, file);
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    let parsed = parse(source, &sources, file, &mut lexed.buffer);
    assert!(!parsed.diagnostics.is_empty());
    assert_eq!(parsed.arena.fields.len(), 2, "错误字段只能登记一次");
    let (stmts, tail) = function_block(&parsed, &lexed.buffer, "main");
    assert_eq!(stmts.len, 0);
    assert!(tail.is_none());
}

#[test]
fn string_patterns_report_once_per_literal_and_preserve_following_arms() {
    let source = include_str!("fixtures/string_patterns.gg");
    let (parsed, buffer) = parse_with_diagnostics(source);
    let expected = [
        (r#""茶""#, "字符串"),
        (r#"raw"橘子""#, "字符串"),
        (r#"b"hi""#, "字节串"),
        (r#"c"ok""#, "C 字符串"),
        (r#"f"茶{7:04}""#, "字符串"),
        (r#"f"{1}{2}""#, "字符串"),
    ];
    assert_eq!(
        parsed.diagnostics.len(),
        expected.len(),
        "{:?}",
        parsed.diagnostics
    );
    for (diagnostic, (literal, kind)) in parsed.diagnostics.iter().zip(expected) {
        assert_eq!(diagnostic.code(), DiagnosticCode::ParseUnexpected);
        assert!(diagnostic.message().contains(kind), "{diagnostic:?}");
        let span = diagnostic.span().expect("应定位到完整字面量");
        assert_eq!(&source[span.start() as usize..span.end() as usize], literal);
    }
    assert_eq!(parsed.arena.match_arms.len(), expected.len() + 1);
    assert!(function_block(&parsed, &buffer, "after").1.is_some());
}

#[test]
fn mixed_let_chains_point_at_the_conflicting_disjunction_once() {
    let source = include_str!("fixtures/mixed_let_chains.gg");
    let (parsed, _) = parse_with_diagnostics(source);
    assert_eq!(parsed.diagnostics.len(), 4, "{:?}", parsed.diagnostics);
    for (diagnostic, line) in parsed.diagnostics.iter().zip(3..=6) {
        assert_eq!(diagnostic.code(), DiagnosticCode::ParseUnexpected);
        assert_eq!(diagnostic.message(), "let 链只能使用 &&，不能与 || 混合");
        let span = diagnostic.span().expect("应定位到不合法的逻辑或");
        assert_eq!(span.line(), line);
        assert_eq!(&source[span.start() as usize..span.end() as usize], "||");
    }
}

#[test]
fn control_operands_report_one_error_each_and_preserve_outer_delimiters() {
    let source = include_str!("fixtures/ungrouped_operands.gg");
    let (parsed, buffer) = parse_with_diagnostics(source);
    let keywords = ["if", "match", "loop", "try", "select", "if", "match"];
    assert_eq!(
        parsed.diagnostics.len(),
        keywords.len(),
        "{:?}",
        parsed.diagnostics
    );
    for (diagnostic, keyword) in parsed.diagnostics.iter().zip(keywords) {
        assert_eq!(diagnostic.code(), DiagnosticCode::ParseUnexpected);
        assert_eq!(
            diagnostic.message(),
            format!("此处需要用圆括号包住整个 `{keyword}` 表达式")
        );
        let span = diagnostic.span().expect("应定位控制流关键字");
        assert_eq!(&source[span.start() as usize..span.end() as usize], keyword);
    }
    let (stmts, tail) = function_block(&parsed, &buffer, "main");
    assert_eq!(stmts.len as usize, keywords.len());
    assert!(tail.is_some());
    assert!(function_block(&parsed, &buffer, "after").1.is_some());
}

#[test]
fn malformed_select_arms_stop_at_enclosing_delimiters() {
    for source in [
        include_str!("fixtures/malformed_select_call.gg"),
        include_str!("fixtures/malformed_select_index.gg"),
    ] {
        let snapshot = SourceSnapshot::from_str("select.gg", source).expect("合法源码快照");
        let sources = SourceMap::new(vec![snapshot.clone()]).expect("唯一源码路径");
        let file = sources.file_id("select.gg").expect("已登记源码");
        let mut lexed = crate::lex(&snapshot, &sources, file);
        let parsed = parse(source, &sources, file, &mut lexed.buffer);
        assert!(!parsed.diagnostics.is_empty());
        assert_eq!(
            parsed.arena.select_arms.len(),
            1,
            "错误闭合符不得产生重复分支"
        );
        let (stmts, tail) = function_block(&parsed, &lexed.buffer, "main");
        assert_eq!(stmts.len, 0);
        assert!(tail.is_none());
    }
}
