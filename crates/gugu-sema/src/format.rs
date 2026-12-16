use std::path::Path;

use super::ast::{
    AstArena, AstFile, AttrKind, BoundKind, ExprId, ExprKind, FnBody, ItemKind, PatKind, StmtKind,
    StructBody, TyId, TyKind, VariantKind,
};
use super::lex;
use super::parse;
use super::token::{Token, TokenBuffer, TokenKind, Trivia, TriviaKind};
use crate::diagnostics::Diagnostic;
use crate::source::{SourceMap, SourceSnapshot};

/// `format_source` 失败：源码级诊断或快照级错误。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormatError {
    /// 词法或语法诊断；附带源码表，使调用方能按同一渲染器打印片段。
    Diagnostic {
        /// 首个失败诊断。
        diagnostic: Diagnostic,
        /// 本次格式化的源码表。
        sources: Box<SourceMap>,
    },
    /// 快照或源码表构建失败：非法逻辑路径、BOM、非法 UTF-8 或路径重复。
    Source(String),
}

impl FormatError {
    /// 紧凑单行消息；用于 JSON 与 `json-diagnostic-short` 通道。
    pub fn message(&self) -> String {
        match self {
            Self::Diagnostic { diagnostic, .. } => diagnostic.render_text(),
            Self::Source(message) => message.clone(),
        }
    }

    /// 人读文本：诊断渲染为多行片段块，快照错误为单行 `error: ` 消息。
    pub fn render_human(&self, color: bool) -> String {
        match self {
            Self::Diagnostic {
                diagnostic,
                sources,
            } => diagnostic.render_human(sources.as_ref(), color),
            Self::Source(message) => format!("error: {message}"),
        }
    }
}

/// 格式化一个已通过词法和语法检查的 Gugu 源文件。
///
/// 记号和注释正文均从原始源码切片，字符串、字节串与汇编不经过解释。
pub fn format_source(path: impl AsRef<Path>, source: &str) -> Result<String, FormatError> {
    let snapshot = SourceSnapshot::from_str(path, source)
        .map_err(|error| FormatError::Source(error.to_string()))?;
    let map = SourceMap::new(vec![snapshot.clone()])
        .map_err(|error| FormatError::Source(error.to_string()))?;
    let file = map
        .file_id(snapshot.logical_path())
        .expect("源码表已登记文件");
    let lexed = lex(&snapshot, &map, file);
    if let Some(error) = lexed.diagnostics.first() {
        return Err(FormatError::Diagnostic {
            diagnostic: error.clone(),
            sources: Box::new(map),
        });
    }
    let mut buffer = lexed.buffer;
    let parsed = parse(snapshot.content(), &map, file, &mut buffer);
    if let Some(error) = parsed.diagnostics.first() {
        return Err(FormatError::Diagnostic {
            diagnostic: error.clone(),
            sources: Box::new(map),
        });
    }
    let prefixes = prefix_positions(&parsed.arena);
    let spaced = spaced_delimiters(&parsed.arena, &buffer.tokens);
    let braces = brace_layout(&parsed.arena, &buffer.tokens, snapshot.content());
    let attr_lines = attribute_lines(&parsed.file, &parsed.arena, &buffer.tokens);
    Ok(render(
        snapshot.content(),
        &buffer,
        &continued_values(&parsed.arena, &buffer),
        &prefixes,
        &spaced,
        &attr_lines,
        &braces,
    ))
}

// 插值不可嵌套，词法、语法检查成功后，第一个 FStringEnd 就是该字面量的结束。
// 保留首记号的前导 trivia，整段源码只排版一次，内部的空白、注释和格式说明不拆开。
fn layout_tokens(tokens: &[Token]) -> impl Iterator<Item = (Token, &[Token])> {
    let mut tokens = tokens.iter();
    std::iter::from_fn(move || {
        let remaining = tokens.as_slice();
        let mut token = *tokens.next()?;
        if token.kind == TokenKind::FStringStart {
            let end = tokens
                .find(|part| part.kind == TokenKind::FStringEnd)
                .expect("已解析的插值字符串必须闭合");
            token.kind = TokenKind::String;
            token.end = end.end;
        }
        Some((token, remaining))
    })
}

// 同一记号可能是前缀、二元运算符或类型。排版沿用解析结果，不猜测左边的表达式是否结束。
fn prefix_positions(arena: &AstArena) -> Vec<u32> {
    let mut positions = Vec::new();
    for expr in &arena.exprs {
        if matches!(expr.kind, ExprKind::Unary { .. }) {
            positions.push(expr.span.start());
        }
    }
    for ty in &arena.tys {
        if matches!(ty.kind, TyKind::Ref(_) | TyKind::Slice(_) | TyKind::Ptr(_)) {
            positions.push(ty.span.start());
        }
    }
    for pat in &arena.pats {
        if matches!(pat.kind, PatKind::Ref(_) | PatKind::NegativeLiteral(_)) {
            positions.push(pat.span.start());
        }
    }
    positions.sort_unstable();
    positions
}

// 返回类型的 ( 或 [ 以及行内属性后的 (、[ 或 ... 需要与前一个右括号分开，
// 调用和下标仍紧贴接收者。沿用语法树给出的属性边界，不扫描注释文本。
// 单个类型外的括号不产生独立 Ty 节点，因此从类型起点回溯外层连续的左括号。
fn spaced_delimiters(arena: &AstArena, tokens: &[Token]) -> Vec<u32> {
    let mut positions = Vec::new();
    let mut mark = |ret: Option<TyId>| {
        let Some(ty) = ret else { return };
        let start = arena.tys[ty.0 as usize].span.start();
        let mut index = tokens.partition_point(|token| token.start < start);
        while index > 0 && tokens[index - 1].kind == TokenKind::LParen {
            index -= 1;
        }
        if let Some(token) = tokens.get(index)
            && matches!(token.kind, TokenKind::LParen | TokenKind::LBracket)
        {
            positions.push(token.start);
        }
    };
    for function in &arena.fns {
        mark(function.return_ty);
    }
    for ty in &arena.tys {
        if let TyKind::Fn { ret, .. } = ty.kind {
            mark(ret);
        }
    }
    for bound in &arena.bounds {
        if let BoundKind::Fn { ret, .. } = bound.kind {
            mark(ret);
        }
    }
    for attr in &arena.attrs {
        if let AttrKind::Outer { token_close, .. } = attr.kind
            && let Some(next) = tokens.get(token_close as usize + 1)
            && matches!(
                next.kind,
                TokenKind::LParen | TokenKind::LBracket | TokenKind::DotDotDot
            )
        {
            positions.push(next.start);
        }
    }
    positions.sort_unstable();
    positions
}

struct BraceLayout {
    bodies: Vec<u32>,
    receivers: Vec<u32>,
}

// 声明头的属性、泛型约束和接收者类型里也可能有块表达式。
// 只收集已解析声明中不在参数列表里的第一个左花括号。
fn declaration_bodies(arena: &AstArena, tokens: &[Token]) -> Vec<u32> {
    let mut bodies = Vec::new();
    let mut mark = |start, end| {
        let first = tokens.partition_point(|token| token.start < start);
        let mut depth = 0;
        for (token, _) in layout_tokens(&tokens[first..]).take_while(|(t, _)| t.start < end) {
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RParen | TokenKind::RBracket => depth -= 1,
                TokenKind::LBrace if depth == 0 => {
                    bodies.push(token.start);
                    break;
                }
                _ => {}
            }
        }
    };
    for item in &arena.items {
        if matches!(
            item.kind,
            ItemKind::Struct {
                body: StructBody::Record(_),
                ..
            } | ItemKind::Enum { .. }
                | ItemKind::Union { .. }
                | ItemKind::Trait { .. }
                | ItemKind::Impl { .. }
                | ItemKind::ExternBlock { .. }
                | ItemKind::SourceMacro { .. }
        ) {
            mark(item.span.start(), item.span.end());
        }
    }
    for variant in &arena.variants {
        if matches!(variant.kind, VariantKind::Struct(_)) {
            mark(variant.name_span.end(), variant.span.end());
        }
    }
    bodies
}

// 只连接语法树标明的块头与块体、接收者与后缀，不能合并相邻的独立语句。
fn brace_layout(arena: &AstArena, tokens: &[Token], source: &str) -> BraceLayout {
    let start = |id: ExprId| arena.exprs[id.0 as usize].span.start();
    let mut bodies = declaration_bodies(arena, tokens);
    let mut receivers = Vec::new();
    let is_block = |id: ExprId| matches!(arena.exprs[id.0 as usize].kind, ExprKind::Block { .. });
    // defer ret 和 comptime source 的尾词也是普通标识符，不能按词面合并独立块。
    for stmt in &arena.stmts {
        if let StmtKind::Defer { body, .. } | StmtKind::SourceMacro { body } = stmt.kind
            && is_block(body)
        {
            bodies.push(start(body));
        }
    }
    for function in &arena.fns {
        if let FnBody::Block(body) = function.body {
            bodies.push(start(body));
        }
    }
    for expr in &arena.exprs {
        match expr.kind {
            ExprKind::If { then_block, .. } => bodies.push(start(then_block)),
            ExprKind::While { body, .. }
            | ExprKind::For { body, .. }
            | ExprKind::Loop(body)
            | ExprKind::Try(body)
            | ExprKind::Unsafe(body)
            | ExprKind::SourceMacro { body } => bodies.push(start(body)),
            ExprKind::Async(body) | ExprKind::Comptime(body) if is_block(body) => {
                bodies.push(start(body));
            }
            ExprKind::Match { scrutinee, .. } => {
                // match 的分支列表不是块表达式，匹配对象外围还可能有冗余圆括号。
                let end = arena.exprs[scrutinee.0 as usize].span.end();
                let index = tokens.partition_point(|token| token.start < end);
                if let Some(open) = tokens[index..]
                    .iter()
                    .take_while(|token| token.start < expr.span.end())
                    .find(|token| token.kind == TokenKind::LBrace)
                {
                    bodies.push(open.start);
                }
            }
            ExprKind::Call { callee: base, .. } | ExprKind::Index { base, .. } => {
                let end = arena.exprs[base.0 as usize].span.end();
                if source[..end as usize].ends_with('}') {
                    receivers.push(end);
                }
            }
            _ => {}
        }
    }
    bodies.sort_unstable();
    receivers.sort_unstable();
    BraceLayout { bodies, receivers }
}

fn joins_body(previous: Option<TokenKind>, token: &Token, starts: &[u32]) -> bool {
    match (previous, token.kind) {
        (Some(TokenKind::RBrace), TokenKind::KwElse)
        | (Some(TokenKind::KwElse), TokenKind::KwIf | TokenKind::LBrace)
        | (Some(TokenKind::KwSelect), TokenKind::LBrace) => true,
        (_, TokenKind::LBrace) => starts.binary_search(&token.start).is_ok(),
        _ => false,
    }
}

// 只切分模块、声明和语句的属性。参数、表达式和导入列表内的属性不提升到外层。
fn attribute_lines(file: &AstFile, arena: &AstArena, tokens: &[Token]) -> Vec<u32> {
    let mut starts = Vec::new();
    if arena.attrs.is_empty() {
        return starts;
    }
    let ranges = std::iter::once(file.inner_attributes)
        .chain(arena.items.iter().map(|item| item.attributes))
        .chain(arena.stmts.iter().map(|stmt| stmt.attributes))
        .chain(
            arena
                .fields
                .iter()
                .filter(|field| field.name.is_some())
                .map(|field| field.attributes),
        )
        .chain(arena.variants.iter().map(|variant| variant.attributes));
    for attr in ranges.flat_map(|range| range.as_slice(&arena.attrs)) {
        let (AttrKind::Outer { token_close, .. } | AttrKind::Inner { token_close, .. }) = attr.kind
        else {
            continue;
        };
        starts.push(attr.span.start());
        if let Some(next) = tokens.get(token_close as usize + 1) {
            starts.push(next.start);
        }
    }
    starts.sort_unstable();
    starts.dedup();
    starts
}

fn is_prefix(token: &Token, positions: &[u32]) -> bool {
    matches!(
        token.kind,
        TokenKind::Minus | TokenKind::Not | TokenKind::Tilde | TokenKind::And | TokenKind::Star
    ) && positions.binary_search(&token.start).is_ok()
}

fn leading_trivia<'a>(token: &Token, trivia: &'a [Trivia]) -> &'a [Trivia] {
    let start = usize::try_from(token.trivia_start).expect("trivia 下标可表示");
    let end = start + usize::try_from(token.trivia_len).expect("trivia 长度可表示");
    &trivia[start..end]
}

// 十进制数与 .数字 贴合会被重新读作浮点数，或触发第二个小数点错误。
// 元组索引、本身带基数前缀或指数的字面量不会再读入小数部分。
fn separates_decimal_field(
    source: &str,
    previous: Option<TokenKind>,
    remaining: &[Token],
    trivia: &[Trivia],
) -> bool {
    let [number, dot, field, ..] = remaining else {
        return false;
    };
    matches!(number.kind, TokenKind::Int | TokenKind::Float)
        && previous != Some(TokenKind::Dot)
        && dot.kind == TokenKind::Dot
        && field.kind == TokenKind::Int
        && !number
            .text(source)
            .bytes()
            .any(|byte| byte.is_ascii_alphabetic())
        && leading_trivia(dot, trivia)
            .iter()
            .chain(leading_trivia(field, trivia))
            .all(|item| item.kind == TriviaKind::Whitespace)
}

// 只有分组导入使用 .{...}。按实际排版后的前缀和间隔计宽，换行、注释、属性留给块布局。
fn inline_import(output: &str, tokens: &[Token], trivia: &[Trivia]) -> bool {
    let mut width = output
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count();
    let mut previous = Some(TokenKind::Dot);
    for (index, token) in tokens.iter().enumerate() {
        let leading = leading_trivia(token, trivia);
        if leading
            .iter()
            .any(|item| item.kind != TriviaKind::Whitespace)
        {
            return false;
        }
        let kind = match token.kind {
            TokenKind::LBrace if index == 0 => TokenKind::LBracket,
            TokenKind::Ident | TokenKind::KwAs | TokenKind::Comma => token.kind,
            TokenKind::RBrace => {
                let semi = tokens
                    .get(index + 1)
                    .is_some_and(|next| next.kind == TokenKind::Semi);
                return width + 1 + usize::from(semi) <= 100;
            }
            _ => return false,
        };
        // 此处只有 ASCII 标识符、关键字和标点，字节数即列数。
        width += (token.end - token.start) as usize
            + usize::from(needs_space(previous, kind, false, leading));
        if width >= 100 {
            return false;
        }
        previous = Some(kind);
    }
    false
}

// 续行从第一个换行后的记号起，到同一条链的最后一个后缀为止。
// 解析器先保存接收者，再由 wrap 添加后缀。反向传递终点只沿接收者走，
// 不经过调用实参或下标里的独立表达式，也不把 use 或类型路径当成值。
fn extend_chains(arena: &AstArena, tokens: &[Token], starts: &mut [(u32, u32)]) {
    let mut mark = |start, end| {
        if let Ok(i) = starts.binary_search_by_key(&start, |&(pos, _)| pos) {
            starts[i].1 = starts[i].1.max(end);
        }
    };
    let mut ends = vec![0; arena.exprs.len()];
    for (i, expr) in arena.exprs.iter().enumerate().rev() {
        let end = ends[i].max(expr.span.end());
        let base = match expr.kind {
            ExprKind::Path(path) | ExprKind::Struct { path, .. } => {
                // 首次调用前的点号链可能整体解析成路径。
                let path = &arena.paths[path.0 as usize];
                for segment in path.segments.as_slice(&arena.segments).iter().skip(1) {
                    mark(segment.span.start(), end);
                }
                continue;
            }
            ExprKind::Call { callee: base, .. }
            | ExprKind::TypeApp { base, .. }
            | ExprKind::Field { base, .. }
            | ExprKind::TupleField { base, .. }
            | ExprKind::Index { base, .. }
            | ExprKind::TryOp(base) => base,
            ExprKind::Match { scrutinee, .. }
                if arena.exprs[scrutinee.0 as usize].span.start() == expr.span.start() =>
            {
                scrutinee
            }
            _ => continue,
        };
        ends[base.0 as usize] = end;
        let offset = arena.exprs[base.0 as usize].span.end();
        let index = tokens.partition_point(|token| token.start < offset);
        if let Some(first) = tokens.get(index) {
            // read()? 后可以在点号前换行，read(). 后则在名称前换行。
            mark(first.start, end);
            if matches!(first.kind, TokenKind::Dot | TokenKind::PathSep)
                && let Some(next) = tokens.get(index + 1)
            {
                mark(next.start, end);
            }
        }
    }
}

// 同一起点的表达式取最远终点。路径后缀不是独立表达式，单独寻找其边界。
fn continued_values(arena: &AstArena, buffer: &TokenBuffer) -> Vec<(u32, u32)> {
    let mut values = Vec::new();
    let mut chains = Vec::new();
    for pair in buffer.tokens.windows(2) {
        let previous = pair[0].kind;
        if !previous.continues_line()
            || !leading_trivia(&pair[1], &buffer.trivia)
                .iter()
                .any(|item| item.kind == TriviaKind::Newline)
        {
            continue;
        }
        let start = (pair[1].start, 0);
        match previous {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace | TokenKind::Comma => {}
            TokenKind::Question
                if !matches!(
                    pair[1].kind,
                    TokenKind::Dot
                        | TokenKind::PathSep
                        | TokenKind::LParen
                        | TokenKind::LBracket
                        | TokenKind::Question
                ) => {}
            TokenKind::Dot | TokenKind::PathSep | TokenKind::Question => chains.push(start),
            _ => values.push(start),
        }
    }
    if !values.is_empty() {
        for expr in &arena.exprs {
            if let Ok(i) = values.binary_search_by_key(&expr.span.start(), |&(start, _)| start) {
                values[i].1 = values[i].1.max(expr.span.end());
            }
        }
    }
    if !chains.is_empty() {
        extend_chains(arena, &buffer.tokens, &mut chains);
        values.extend(chains);
        values.sort_unstable();
    }
    values.retain(|&(start, end)| start < end);
    values
}

struct LayoutGroup {
    open: TokenKind,
    outer_indent: usize,
}

fn render(
    source: &str,
    buffer: &TokenBuffer,
    values: &[(u32, u32)],
    prefixes: &[u32],
    spaced: &[u32],
    attr_lines: &[u32],
    braces: &BraceLayout,
) -> String {
    let trivia = &buffer.trivia;
    let mut continuations = Vec::new();
    let mut output = String::with_capacity(source.len() + 16);
    let mut indent = 0usize;
    let mut groups: Vec<LayoutGroup> = Vec::new();
    let mut previous = None;
    let mut previous_end = 0;
    let mut after_prefix = false;
    let mut separate_dot = false;
    for (mut token, remaining) in layout_tokens(&buffer.tokens) {
        let parent = groups.last().map(|group| group.open);
        // 单行导入沿用方括号列表的间隔和分组规则，输出仍取源文件中的花括号。
        if token.kind == TokenKind::LBrace
            && previous == Some(TokenKind::Dot)
            && inline_import(&output, remaining, trivia)
        {
            token.kind = TokenKind::LBracket;
        } else if token.kind == TokenKind::RBrace && parent == Some(TokenKind::LBracket) {
            token.kind = TokenKind::RBracket;
        }
        let leading = leading_trivia(&token, trivia);
        // 先合并纯空白，再计算外层括号的续行缩进。注释所在的间隔保留原换行。
        let leading = if joins_body(previous, &token, &braces.bodies)
            && leading
                .iter()
                .all(|item| matches!(item.kind, TriviaKind::Whitespace | TriviaKind::Newline))
        {
            &[]
        } else {
            leading
        };
        let continued = values
            .binary_search_by_key(&token.start, |&(start, _)| start)
            .ok();
        let chain = continued.is_some()
            && matches!(
                previous,
                Some(TokenKind::Question | TokenKind::Dot | TokenKind::PathSep)
            );
        // 直接在成员间换行时由链本身缩进，不算外层实参列表换行。
        if !chain
            && let Some(group) = groups.last()
            && indent == group.outer_indent
            && leading.iter().any(|item| item.kind == TriviaKind::Newline)
        {
            indent += 1;
        }
        while continuations
            .last()
            .is_some_and(|&(end, _)| token.start >= end)
        {
            continuations.pop();
        }
        // 列表本身已经增加缩进；同一块内连续的运算符和链式调用也不逐行加深。
        if (chain || matches!(parent, None | Some(TokenKind::LBrace)))
            && continuations
                .last()
                .is_none_or(|&(_, depth)| depth < groups.len())
            && let Some(i) = continued
        {
            continuations.push((values[i].1, groups.len()));
        }
        let extra = continuations.len();
        let mut line_start = write_leading(
            &mut output,
            source,
            leading,
            indent + extra,
            previous,
            token.kind,
        );
        if token.kind == TokenKind::Eof {
            break;
        }
        // 右括号前的注释属于组内，右括号本身对齐外层。
        if matches!(
            token.kind,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
        ) && let Some(group) = groups.pop()
        {
            indent = group.outer_indent;
        }
        // 方括号里的分号分隔数组长度，但数组元素的块内仍可包含语句。
        let after_statement =
            previous == Some(TokenKind::Semi) && parent != Some(TokenKind::LBracket);
        if !line_start && (after_statement || attr_lines.binary_search(&token.start).is_ok()) {
            output.push('\n');
            line_start = true;
        }
        let separate = matches!(previous, Some(TokenKind::RParen | TokenKind::RBracket))
            && matches!(
                token.kind,
                TokenKind::LParen | TokenKind::LBracket | TokenKind::DotDotDot
            )
            && spaced.binary_search(&token.start).is_ok();
        let after_receiver = previous == Some(TokenKind::RBrace)
            && matches!(token.kind, TokenKind::LParen | TokenKind::LBracket)
            && braces.receivers.binary_search(&previous_end).is_ok()
            && leading
                .iter()
                .all(|item| item.kind == TriviaKind::Whitespace);
        if !line_start
            && !after_receiver
            && (separate_dot
                || separate
                || needs_space(previous, token.kind, after_prefix, leading))
        {
            output.push(' ');
        }
        write_indent(&mut output, indent + extra, line_start);
        output.push_str(token.text(source));
        if matches!(
            token.kind,
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace
        ) {
            groups.push(LayoutGroup {
                open: token.kind,
                outer_indent: indent,
            });
            if token.kind == TokenKind::LBrace {
                indent += 1;
            }
        }
        separate_dot = separates_decimal_field(source, previous, remaining, trivia);
        previous = Some(token.kind);
        previous_end = token.end;
        after_prefix = is_prefix(&token, prefixes);
    }
    if !output.ends_with('\n') {
        output.push('\n');
    }
    output
}

fn write_leading(
    output: &mut String,
    source: &str,
    leading: &[Trivia],
    indent: usize,
    previous: Option<TokenKind>,
    current: TokenKind,
) -> bool {
    // 看见下一个记号再决定是否换行，不能把仅含注释的块当成空块。
    let after_open = previous == Some(TokenKind::LBrace);
    if after_open
        && current == TokenKind::RBrace
        && leading
            .iter()
            .all(|item| matches!(item.kind, TriviaKind::Whitespace | TriviaKind::Newline))
    {
        return false;
    }
    if after_open {
        output.push('\n');
    }
    let line_start = write_trivia(output, source, leading, indent, previous, current);
    if current == TokenKind::RBrace && !line_start {
        output.push('\n');
        true
    } else {
        line_start
    }
}

fn write_trivia(
    output: &mut String,
    source: &str,
    leading: &[Trivia],
    indent: usize,
    previous: Option<TokenKind>,
    current: TokenKind,
) -> bool {
    let mut line_start = previous.is_none() || previous == Some(TokenKind::LBrace);
    let mut can_separate =
        !line_start && !matches!(previous, Some(TokenKind::LParen | TokenKind::LBracket));
    let mut newlines = 0usize;
    for item in leading {
        match item.kind {
            TriviaKind::Whitespace => continue,
            TriviaKind::Newline => {
                newlines += 1;
                if !line_start {
                    output.push('\n');
                    line_start = true;
                }
                continue;
            }
            TriviaKind::LineComment
            | TriviaKind::DocComment
            | TriviaKind::InnerDocComment
            | TriviaKind::BlockComment => {}
        }
        // 等到下一个注释或记号再保留间隔，文件尾和括号边界不补空行。
        if can_separate && newlines >= 2 {
            output.push('\n');
        }
        can_separate = true;
        newlines = 0;
        line_start = write_comment(output, source, item, indent, line_start);
    }
    if can_separate
        && newlines >= 2
        && !matches!(
            current,
            TokenKind::Eof | TokenKind::RBrace | TokenKind::RBracket | TokenKind::RParen
        )
    {
        output.push('\n');
    }
    line_start
}

fn write_comment(
    output: &mut String,
    source: &str,
    item: &Trivia,
    indent: usize,
    line_start: bool,
) -> bool {
    if !line_start {
        output.push(' ');
    }
    write_indent(output, indent, line_start);
    let text = &source[usize::try_from(item.start).expect("偏移可表示")
        ..usize::try_from(item.end).expect("偏移可表示")];
    let marker_len = match item.kind {
        TriviaKind::LineComment => 2,
        TriviaKind::DocComment | TriviaKind::InnerDocComment => 3,
        _ => 0,
    };
    let (marker, body) = text.split_at(marker_len);
    output.push_str(marker);
    // doc_line 只去掉标记后的一个空格。不能吞掉 Markdown 缩进、制表符或行尾空格。
    if !marker.is_empty() && !body.is_empty() && !body.starts_with(' ') {
        output.push(' ');
    }
    output.push_str(body);
    let ends_line = !marker.is_empty();
    if ends_line {
        output.push('\n');
    }
    ends_line
}

fn write_indent(output: &mut String, indent: usize, line_start: bool) {
    if line_start {
        output.push_str(&"    ".repeat(indent));
    }
}

fn needs_space(
    previous: Option<TokenKind>,
    current: TokenKind,
    after_prefix: bool,
    leading: &[Trivia],
) -> bool {
    if after_prefix {
        // 两个独立的 `&` 不能合并为逻辑与 `&&`，块注释之后也保留分隔。
        return (previous == Some(TokenKind::And) && current == TokenKind::And)
            || leading
                .iter()
                .any(|item| item.kind == TriviaKind::BlockComment);
    }
    match (previous, current) {
        (Some(TokenKind::Hash), TokenKind::Not) | (Some(TokenKind::Not), TokenKind::LBracket) => {
            false
        }
        // 类型包的后缀贴紧约束；变参的前缀紧贴名字，但仍与逗号或行内属性分隔。
        (Some(TokenKind::Comma), TokenKind::DotDotDot) => true,
        (_, TokenKind::DotDotDot)
        | (Some(TokenKind::DotDotDot), TokenKind::Ident)
        | (Some(TokenKind::KwFn), TokenKind::LParen) => leading
            .iter()
            .any(|item| item.kind == TriviaKind::BlockComment),
        // 剩余模式中的 `..` 是独立项，保留逗号和 `@` 后的空格。
        (left, TokenKind::DotDot) => matches!(left, Some(TokenKind::Comma | TokenKind::At)),
        (
            Some(
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::Dot
                | TokenKind::DotDot
                | TokenKind::PathSep,
            ),
            _,
        ) => false,
        (
            _,
            TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::RBrace
            | TokenKind::Comma
            | TokenKind::Colon
            | TokenKind::Question
            | TokenKind::Dot
            | TokenKind::PathSep
            | TokenKind::Semi,
        ) => false,
        (_, TokenKind::LParen | TokenKind::LBracket) => {
            !previous.is_some_and(permits_adjacent_delimiter)
        }
        _ => true,
    }
}

fn permits_adjacent_delimiter(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident
            | TokenKind::Int
            | TokenKind::Float
            | TokenKind::Char
            | TokenKind::ByteChar
            | TokenKind::String
            | TokenKind::ByteString
            | TokenKind::CString
            | TokenKind::RawString
            | TokenKind::Hash
            | TokenKind::KwAsm
            | TokenKind::KwGlobalAsm
            | TokenKind::KwChan
            | TokenKind::KwTypeId
            | TokenKind::KwTypeIdCount
            | TokenKind::KwSizeOf
            | TokenKind::KwAlignOf
            | TokenKind::KwOffsetOf
            | TokenKind::Question
            | TokenKind::RParen
            | TokenKind::RBracket
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lexemes(source: &str) -> Vec<(TokenKind, &str)> {
        let snapshot = SourceSnapshot::from_str("main.gg", source).unwrap();
        let map = SourceMap::new(vec![snapshot.clone()]).unwrap();
        let file = map.file_id(snapshot.logical_path()).unwrap();
        let lexed = lex(&snapshot, &map, file);
        assert!(lexed.diagnostics.is_empty(), "{source:?}");
        lexed
            .buffer
            .tokens
            .iter()
            .map(|token| (token.kind, token.text(source)))
            .collect()
    }

    fn assert_formats(cases: &[(&str, &str)]) {
        for &(source, expected) in cases {
            let formatted = format_source("main.gg", source).expect("格式化成功");
            assert_eq!(formatted, expected, "{source:?}");
            assert_eq!(lexemes(source), lexemes(&formatted), "{source:?}");
            assert_eq!(
                format_source("main.gg", &formatted).unwrap(),
                formatted,
                "{source:?}"
            );
        }
    }

    #[test]
    fn tuple_fields_do_not_turn_decimal_literals_into_different_tokens() {
        assert_formats(&[
            (
                "fn f(){_ = (1 . 2, 1. 2, -1_000 .0 .1, 1.2 . 3)}",
                "fn f() {\n    _ = (1 .2, 1 .2, -1_000 .0.1, 1.2 .3)\n}\n",
            ),
            (
                "#[cfg(false)]\r\nfn hidden(){_ = 1.2 . 3}\r\nfn main(){}",
                "#[cfg(false)]\nfn hidden() {\n    _ = 1.2 .3\n}\nfn main() {}\n",
            ),
            (
                "fn f(){_=(1e2 .0,1.2e-3 .0,0xF .0,0b10 .1,0o7 .2,1 . abs(),x .0 .1,(1) .2,1.2)}",
                "fn f() {\n    _ = (1e2.0, 1.2e-3.0, 0xF.0, 0b10.1, 0o7.2, 1.abs(), x.0.1, (1).2, 1.2)\n}\n",
            ),
            (
                "fn f(){_=(1/*x*/ .2,1 . /*x*/2,1 .\n2)}",
                "fn f() {\n    _ = (1 /*x*/.2, 1. /*x*/2, 1.\n        2)\n}\n",
            ),
        ]);
    }

    #[test]
    fn postfix_chains_keep_one_indent_until_the_receivers_last_suffix() {
        assert_formats(&[
            (
                "fn main(){let x=foo.\nbar().\nbaz(1).\nqux()\nlet y=1}",
                "fn main() {\n    let x = foo.\n        bar().\n        baz(1).\n        qux()\n    let y = 1\n}\n",
            ),
            (
                "fn f(){let n =\nitems.\nfirst().\nnext()\n_=n}",
                "fn f() {\n    let n =\n        items.\n        first().\n        next()\n    _ = n\n}\n",
            ),
            (
                "fn f(){let n=fetch()?.\nlen()\nlet result=read()?\n.map(x).\nlast()\n_=result}",
                "fn f() {\n    let n = fetch()?.\n        len()\n    let result = read()?\n        .map(x).\n        last()\n    _ = result\n}\n",
            ),
            (
                "fn f(){let x=p.\n0.\n1\nlet z = T::\nmake().\nvalue\n_=z}",
                "fn f() {\n    let x = p.\n        0.\n        1\n    let z = T::\n        make().\n        value\n    _ = z\n}\n",
            ),
            (
                "fn f(){let n=thing.\nmatch{1=>2,_=>3}\n_=n}",
                "fn f() {\n    let n = thing.\n        match {\n            1 => 2, _ => 3\n        }\n    _ = n\n}\n",
            ),
            (
                "fn main(){let n=get()?\n[0].\nsize()\n_=n}",
                "fn main() {\n    let n = get()?\n        [0].\n        size()\n    _ = n\n}\n",
            ),
            (
                "fn f(){let n=convert::\n[int](3).\nget()\n_=n}",
                "fn f() {\n    let n = convert::\n        [int](3).\n        get()\n    _ = n\n}\n",
            ),
            (
                "fn f(a:Option[int])Option[int]{let n=a?\nlog(n)\nSome(n)}",
                "fn f(a: Option[int]) Option[int] {\n    let n = a?\n    log(n)\n    Some(n)\n}\n",
            ),
            (
                "fn f(){let x=read().\nunwrap()? // comment\n// unrelated\nuse_it(x)}",
                "fn f() {\n    let x = read().\n        unwrap()? // comment\n    // unrelated\n    use_it(x)\n}\n",
            ),
        ]);
    }

    #[test]
    fn continued_members_indent_comments_and_nested_arguments_without_drifting() {
        assert_formats(&[
            (
                "fn f(){let n=values. // keep\n// a\nmap(fn(x:int) int {x + 1}).\n// b\ncount()\n_=n}",
                "fn f() {\n    let n = values. // keep\n        // a\n        map(fn(x: int) int {\n            x + 1\n        }).\n        // b\n        count()\n    _ = n\n}\n",
            ),
            (
                "fn main(){let n = wrap(\nxs.\nstep().\ncount(),\nys.\nlen(),\n)\n_=n}",
                "fn main() {\n    let n = wrap(\n        xs.\n            step().\n            count(),\n        ys.\n            len(),\n    )\n    _ = n\n}\n",
            ),
            (
                "fn main(){let n = wrap(xs.\nstep().\ncount(),\n ys)\n_=n}",
                "fn main() {\n    let n = wrap(xs.\n        step().\n        count(),\n        ys)\n    _ = n\n}\n",
            ),
            (
                "fn f(){let n=foo().\ncall(\n x.\ny(),\n z,\n).\nbar()\n_=n}",
                "fn f() {\n    let n = foo().\n        call(\n            x.\n                y(),\n            z,\n        ).\n        bar()\n    _ = n\n}\n",
            ),
            (
                "fn f(){let x = source.\nmap(fn(v:int) int{let n=other.\nget()\n n+v}).\nlen()\n_=x}",
                "fn f() {\n    let x = source.\n        map(fn(v: int) int {\n            let n = other.\n                get()\n            n + v\n        }).\n        len()\n    _ = x\n}\n",
            ),
            (
                "fn f(){let n=foo(x.\ny()).\nz()\n_=n}",
                "fn f() {\n    let n = foo(x.\n        y()).\n        z()\n    _ = n\n}\n",
            ),
            (
                "fn f(x:std.\nthing.Value)int=x.\nfoo()",
                "fn f(x: std.\n    thing.Value) int = x.\n    foo()\n",
            ),
            (
                "fn f(){let x=read()? // comment\n// next\n.name\n_=x}",
                "fn f() {\n    let x = read()? // comment\n        // next\n        .name\n    _ = x\n}\n",
            ),
        ]);
    }

    #[test]
    fn continued_values_indent_only_their_own_expression() {
        assert_formats(&[
            (
                "fn main(){let n =\n40 +\n2\n_=n}",
                "fn main() {\n    let n =\n        40 +\n        2\n    _ = n\n}\n",
            ),
            (
                "fn sum(n:int)int=\n n +\n 1",
                "fn sum(n: int) int =\n    n +\n    1\n",
            ),
            (
                "fn f(n:int)int{let x = // hi\n// note\n n +\n 2\n x}",
                "fn f(n: int) int {\n    let x = // hi\n        // note\n        n +\n        2\n    x\n}\n",
            ),
            (
                "fn f(n:int)int{if n > 0 &&\n n < 10 {value()}else{0}}",
                "fn f(n: int) int {\n    if n > 0 &&\n        n < 10 {\n        value()\n    } else {\n        0\n    }\n}\n",
            ),
            (
                "fn f(n:int)int{match n{1=>\n 2,\n _=>\n 3}}",
                "fn f(n: int) int {\n    match n {\n        1 =>\n            2,\n        _ =>\n            3\n    }\n}\n",
            ),
            (
                "fn main(){let x =\nfirst(\n1 +\n3,\n2,\n)\n_=x}",
                "fn main() {\n    let x =\n        first(\n            1 +\n            3,\n            2,\n        )\n    _ = x\n}\n",
            ),
            (
                "fn f(n:int)int{let x=\n{ n +\n2 }\n x}",
                "fn f(n: int) int {\n    let x =\n        {\n            n +\n                2\n        }\n    x\n}\n",
            ),
            (
                "fn f(s:string)string = s[1..\n]",
                "fn f(s: string) string = s[1..\n]\n",
            ),
        ]);
    }

    #[test]
    fn module_and_item_attributes_keep_their_markers_and_own_lines() {
        assert_formats(&[
            (
                "//! Demo\n# ! [ allow(unused) ]#[cfg(true)]pub fn demo(){}",
                "//! Demo\n#![allow(unused)]\n#[cfg(true)]\npub fn demo() {}\n",
            ),
            (
                "/// Demo\n#[test]#[ignore]fn test_me(){}",
                "/// Demo\n#[test]\n#[ignore]\nfn test_me() {}\n",
            ),
            (
                "fn first(){}#[test] // note\nfn second(){}",
                "fn first() {}\n#[test] // note\nfn second() {}\n",
            ),
            (
                "struct S {}\nimpl S {#[cfg(true)] fn value()int=1}",
                "struct S {}\nimpl S {\n    #[cfg(true)]\n    fn value() int = 1\n}\n",
            ),
        ]);
    }

    #[test]
    fn attribute_breaks_follow_declarations_not_any_closing_bracket() {
        assert_formats(&[
            (
                "struct S {#[cfg(true)] x:int,#[cfg(false)] y:int}",
                "struct S {\n    #[cfg(true)]\n    x: int,\n    #[cfg(false)]\n    y: int\n}\n",
            ),
            (
                "enum C {Red,#[cfg(true)] Blue}",
                "enum C {\n    Red,\n    #[cfg(true)]\n    Blue\n}\n",
            ),
            (
                "fn main(){#[cfg(true)] let xs=[1;2];let y=xs[0]+1}",
                "fn main() {\n    #[cfg(true)]\n    let xs = [1; 2];\n    let y = xs[0] + 1\n}\n",
            ),
            (
                "fn f(#[cfg(true)] x:int)int=#[cfg(true)] x",
                "fn f(#[cfg(true)] x: int) int = #[cfg(true)] x\n",
            ),
        ]);
    }

    #[test]
    fn grouped_imports_keep_short_lists_inline_and_preserve_block_layout() {
        assert_formats(&[
            (
                "use std.io.{print,println} // I/O\n\nfn main(){println(1)}",
                "use std.io.{print, println} // I/O\n\nfn main() {\n    println(1)\n}\n",
            ),
            (
                "pub use green . { bar,baz as other };use std.io.{println};",
                "pub use green.{bar, baz as other};\nuse std.io.{println};\n",
            ),
            (
                "use std.io.{\nprint,\nprintln,\n}",
                "use std.io.{\n    print,\n    println,\n}\n",
            ),
            (
                "use std.io.{print, // keep\nprintln}",
                "use std.io.{\n    print, // keep\n    println\n}\n",
            ),
            (
                "use std.io.{/* keep */print,println}",
                "use std.io.{\n    /* keep */ print, println\n}\n",
            ),
            (
                "use std.io.{#[cfg(true)] print,println}",
                "use std.io.{\n    #[cfg(true)] print, println\n}\n",
            ),
        ]);
    }

    #[test]
    fn grouped_import_width_counts_normalized_spaces_and_semicolon() {
        let name = "x".repeat(87);
        assert_formats(&[
            (
                &format!("use a.{{  ab ,  {name} }};"),
                &format!("use a.{{ab, {name}}};\n"),
            ),
            (
                &format!("use a.{{ab,{name}x}};"),
                &format!("use a.{{\n    ab, {name}x\n}};\n"),
            ),
        ]);
    }

    #[test]
    fn inline_attribute_delimiters_are_separate_from_their_values() {
        assert_formats(&[
            (
                "enum Event{Code(#[cfg(true)][int;2]),Tuple(#[cfg(true)](int,byte))}",
                "enum Event {\n    Code(#[cfg(true)] [int; 2]), Tuple(#[cfg(true)] (int, byte))\n}\n",
            ),
            (
                "fn eval()[int;2]=#[cfg(true)][3,4]",
                "fn eval() [int; 2] = #[cfg(true)] [3, 4]\n",
            ),
            (
                "fn f(x:int)int=x\nfn main(){_ = f(#[cfg(true)](2+3))}",
                "fn f(x: int) int = x\nfn main() {\n    _ = f(#[cfg(true)] (2 + 3))\n}\n",
            ),
            (
                "enum A{Data(#[cfg(true)] /* keep */ [int;2],#[cfg(true)]/* tuple */ (int,byte))}",
                "enum A {\n    Data(#[cfg(true)] /* keep */ [int; 2], #[cfg(true)] /* tuple */ (int, byte))\n}\n",
            ),
            (
                "fn f()int=#[cfg(true)]#[allow(unused)](2+1)",
                "fn f() int = #[cfg(true)] #[allow(unused)] (2 + 1)\n",
            ),
            (
                "fn main(){let a=[[2,3],[4,5]];_ = a [0] [1]}",
                "fn main() {\n    let a = [[2, 3], [4, 5]];\n    _ = a[0][1]\n}\n",
            ),
            (
                "fn main(){let a=[fn(x:int) int=x];_ = a [0] (2)}",
                "fn main() {\n    let a = [fn(x: int) int = x];\n    _ = a[0](2)\n}\n",
            ),
        ]);
    }

    #[test]
    fn return_types_are_separate_but_calls_and_indices_stay_adjacent() {
        assert_formats(&[
            (
                "fn values(x:int)[int;2]=[x,x+1]\nfn first()int=values(7)[0]\n",
                "fn values(x: int) [int; 2] = [x, x + 1]\nfn first() int = values(7)[0]\n",
            ),
            (
                "fn pair()(int,bool)=(3,true)\nfn zero()()=()\n",
                "fn pair() (int, bool) = (3, true)\nfn zero() () = ()\n",
            ),
            (
                "fn n()(int)=3\nfn wrap()((int,int))=(1,2)\n",
                "fn n() (int) = 3\nfn wrap() ((int, int)) = (1, 2)\n",
            ),
            (
                "type Make=fn(int)[byte;2]\ntype Pair=fn()(int,int)\ntype Nested=fn(fn()(int,int))fn()[int;2]\n",
                "type Make = fn(int) [byte; 2]\ntype Pair = fn() (int, int)\ntype Nested = fn(fn() (int, int)) fn() [int; 2]\n",
            ),
            (
                "fn convert[F:Fn(int)(int,int)](f:F)(int,int)=f(3)\n",
                "fn convert[F: Fn(int) (int, int)](f: F) (int, int) = f(3)\n",
            ),
            (
                "fn build[F:Fn()[byte;2]](f:F)[byte;2]=f()\n",
                "fn build[F: Fn() [byte; 2]](f: F) [byte; 2] = f()\n",
            ),
            (
                "fn main(){let f=fn(n:int)[int;2]=[n,n];_=f(2)[1]}\n",
                "fn main() {\n    let f = fn(n: int) [int; 2] = [n, n];\n    _ = f(2)[1]\n}\n",
            ),
            (
                "fn apply()fn(int)int=fn(n:int)int=n+1\nfn main(){_=apply()(3)}\n",
                "fn apply() fn(int) int = fn(n: int) int = n + 1\nfn main() {\n    _ = apply()(3)\n}\n",
            ),
            (
                "fn pair()/*shape*/(int,int)=(1,2)\nfn main(){_=pair().0}\n",
                "fn pair() /*shape*/ (int, int) = (1, 2)\nfn main() {\n    _ = pair().0\n}\n",
            ),
            (
                "fn main(){let a=items()[0][1];let b=make()(1)[2];_=go()?()[0]}\n",
                "fn main() {\n    let a = items()[0][1];\n    let b = make()(1)[2];\n    _ = go()?()[0]\n}\n",
            ),
            (
                "fn main(){let f=fn/*keep*/(x:int)(int,int)=(x,x);_=f(2)}\n",
                "fn main() {\n    let f = fn /*keep*/ (x: int) (int, int) = (x, x);\n    _ = f(2)\n}\n",
            ),
            (
                "fn main(){_=create()[0](3);_=choose()(fn(y:int)(int,int)=(y,y))[0]}\n",
                "fn main() {\n    _ = create()[0](3);\n    _ = choose()(fn(y: int) (int, int) = (y, y))[0]\n}\n",
            ),
        ]);
    }

    #[test]
    fn variadic_names_and_type_packs_keep_their_own_ellipsis() {
        assert_formats(&[
            ("fn sum(...xs:&[int]){}", "fn sum(...xs: &[int]) {}\n"),
            (
                "fn show[Ts:Print...](...args:Ts){}",
                "fn show[Ts: Print...](...args: Ts) {}\n",
            ),
            (
                "fn tuple[Ts...](items:Ts){}",
                "fn tuple[Ts...](items: Ts) {}\n",
            ),
            (
                "fn show[Ts:Trait[int]...](a:int,...args:Ts){}",
                "fn show[Ts: Trait[int]...](a: int, ...args: Ts) {}\n",
            ),
            (
                "fn show[Ts:Fn(int)(int,int)...](...args:Ts){}",
                "fn show[Ts: Fn(int) (int, int)...](...args: Ts) {}\n",
            ),
            (
                "fn total(#[cfg(true)] ...xs: &[int]){}",
                "fn total(#[cfg(true)] ...xs: &[int]) {}\n",
            ),
            (
                "fn joined[Ts/*note*/...](.../*go*/xs:Ts){}",
                "fn joined[Ts /*note*/ ...](... /*go*/ xs: Ts) {}\n",
            ),
            (
                "fn main(){let f=fn(...xs:&[int]){};f(1,2)}",
                "fn main() {\n    let f = fn(...xs: &[int]) {};\n    f(1, 2)\n}\n",
            ),
            (
                "fn x(n:int,\n...xs:&[int],\n){}",
                "fn x(n: int,\n    ...xs: &[int],\n) {}\n",
            ),
            (
                "fn x(/*before*/...xs:&[int]){}",
                "fn x( /*before*/ ...xs: &[int]) {}\n",
            ),
            (
                "fn main(){_=xs[1..2];_=f\"{1 + 2}... rest\"}",
                "fn main() {\n    _ = xs[1..2];\n    _ = f\"{1 + 2}... rest\"\n}\n",
            ),
        ]);
    }

    #[test]
    fn array_semicolons_do_not_end_statements() {
        assert_formats(&[
            (
                "fn main(){let values : [int;3]=[1;3];_=values}",
                "fn main() {\n    let values: [int; 3] = [1; 3];\n    _ = values\n}\n",
            ),
            (
                "fn main(){let a:[[int;3];2]=[[7;3];2];_=a}",
                "fn main() {\n    let a: [[int; 3]; 2] = [[7; 3]; 2];\n    _ = a\n}\n",
            ),
            (
                "fn main(){let xs=[{let a=[3;2];a[1]};4];_=xs}",
                "fn main() {\n    let xs = [{\n        let a = [3; 2];\n        a[1]\n    }; 4];\n    _ = xs\n}\n",
            ),
            (
                "fn main(){let xs=[0;(1+2)];let ys=[xs;2];_=ys}",
                "fn main() {\n    let xs = [0; (1 + 2)];\n    let ys = [xs; 2];\n    _ = ys\n}\n",
            ),
            (
                "fn main(){let xs=[1;/* size */4];_=xs}",
                "fn main() {\n    let xs = [1; /* size */ 4];\n    _ = xs\n}\n",
            ),
            (
                "fn main(){let xs=[1; // count\n4];_=xs}",
                "fn main() {\n    let xs = [1; // count\n        4];\n    _ = xs\n}\n",
            ),
            (
                "fn main(){let a=[f\"{1};\";2];_=a}",
                "fn main() {\n    let a = [f\"{1};\"; 2];\n    _ = a\n}\n",
            ),
        ]);
    }

    #[test]
    fn punctuation_distinguishes_ranges_from_rest_patterns() {
        assert_formats(&[
            (
                "fn next(n :int) int{let x :int=n+1\nx}",
                "fn next(n: int) int {\n    let x: int = n + 1\n    x\n}\n",
            ),
            (
                "fn main(){let p=Point{x :1,y:2};_=p}",
                "fn main() {\n    let p = Point {\n        x: 1, y: 2\n    };\n    _ = p\n}\n",
            ),
            (
                "fn read() Result[int,int]{let n=parse() ?;Ok(n)}",
                "fn read() Result[int, int] {\n    let n = parse()?;\n    Ok(n)\n}\n",
            ),
            (
                "fn read() Result[int,int]{Ok(get() ? [0])}",
                "fn read() Result[int, int] {\n    Ok(get()?[0])\n}\n",
            ),
            (
                "fn main(){for n in 1 .. 4 {show(n)}}",
                "fn main() {\n    for n in 1..4 {\n        show(n)\n    }\n}\n",
            ),
            (
                "fn main(){let xs=[1,2,3];show(xs[ .. 2],xs[1 .. ],xs[ .. ],xs[1 .. 3])}",
                "fn main() {\n    let xs = [1, 2, 3];\n    show(xs[..2], xs[1..], xs[..], xs[1..3])\n}\n",
            ),
            (
                "fn pick(n :int) int=match n{0 .. 2=>1,_=>0}",
                "fn pick(n: int) int = match n {\n    0..2 => 1, _ => 0\n}\n",
            ),
            (
                "fn main(){let [a,rest @ ..,b]=[1,2,3];_=rest}",
                "fn main() {\n    let [a, rest @ .., b] = [1, 2, 3];\n    _ = rest\n}\n",
            ),
            (
                "fn main(){let [a,..,b]=[1,2,3];_=b}",
                "fn main() {\n    let [a, .., b] = [1, 2, 3];\n    _ = b\n}\n",
            ),
            (
                "fn main(){let Point{x,..}=p;_=x}",
                "fn main() {\n    let Point {\n        x, ..\n    } = p;\n    _ = x\n}\n",
            ),
        ]);
    }

    #[test]
    fn multiline_delimiters_indent_only_their_own_continuations() {
        assert_formats(&[
            (
                "fn main(){\nlet pair =(1,\n2,\n)\nlet array = [1,\n2, 3]\n_ = pair\n_ = array\n}\n",
                "fn main() {\n    let pair = (1,\n        2,\n    )\n    let array = [1,\n        2, 3]\n    _ = pair\n    _ = array\n}\n",
            ),
            (
                "fn main(){\nlet a = [\n// one\n1,\n\n/* two */ 2,\n// end\n]\n_ = a\n}\n",
                "fn main() {\n    let a = [\n        // one\n        1,\n\n        /* two */ 2,\n        // end\n    ]\n    _ = a\n}\n",
            ),
            (
                "fn main(){let grid: [\n[int; 2];\n2\n]=[\n[\n1,\n2,\n],\n[3,4],\n]\n_ = grid}\n",
                "fn main() {\n    let grid: [\n        [int; 2];\n        2\n    ] = [\n        [\n            1,\n            2,\n        ],\n        [3, 4],\n    ]\n    _ = grid\n}\n",
            ),
            (
                "fn main() {\nlet f = apply(fn(x:int) int {\nx+1\n})\nlet g = apply(\nfn(x:int) int {\nx+2\n},\n)\n_ = f\n_ = g\n}\n",
                "fn main() {\n    let f = apply(fn(x: int) int {\n        x + 1\n    })\n    let g = apply(\n        fn(x: int) int {\n            x + 2\n        },\n    )\n    _ = f\n    _ = g\n}\n",
            ),
            (
                "#[allow(\nlarge_copy,\n)]\nfn take(\nvalue:(\nint,\nint,\n),\n) (\nint,\nint,\n)=value\n",
                "#[allow(\n    large_copy,\n)]\nfn take(\n    value: (\n        int,\n        int,\n    ),\n) (\n    int,\n    int,\n) = value\n",
            ),
            (
                "fn f(\r\n\tfoo:int, // notes\r\n\tbar:int,\r\n) int = foo + bar\r\n",
                "fn f(\n    foo: int, // notes\n    bar: int,\n) int = foo + bar\n",
            ),
            (
                "fn f(\n// no parameters\n) {}\nfn main(){ f(\n) }\n",
                "fn f(\n    // no parameters\n) {}\nfn main() {\n    f(\n    )\n}\n",
            ),
        ]);
    }

    #[test]
    fn interior_blank_lines_preserve_groups_and_not_padding() {
        assert_formats(&[
            (
                "use std.io\n\nfn main() {}\n",
                "use std.io\n\nfn main() {}\n",
            ),
            (
                "\n\nfn first(){}\n \t\n\n\nfn second(){}\n\n\n",
                "fn first() {}\n\nfn second() {}\n",
            ),
            (
                "//! 模块说明\r\n\r\nuse std.io\r\n\r\nfn main(){}\r\n",
                "//! 模块说明\n\nuse std.io\n\nfn main() {}\n",
            ),
            (
                "fn main(){\n\nlet n=1\n\n_=n\n\n}",
                "fn main() {\n    let n = 1\n\n    _ = n\n}\n",
            ),
            (
                "fn main(){let x=1; // one\n\n// two\n_=x}",
                "fn main() {\n    let x = 1; // one\n\n    // two\n    _ = x\n}\n",
            ),
            ("// first\n\n\n// last\n\n", "// first\n\n// last\n"),
            (
                "fn main(){}\n\n/* tail */\n\n",
                "fn main() {}\n\n/* tail */\n",
            ),
            (
                "/* a\n\n\nb */\n\nfn main(){}",
                "/* a\n\n\nb */\n\nfn main() {}\n",
            ),
            (
                "fn main(){\n\n// only\n\n}",
                "fn main() {\n    // only\n}\n",
            ),
            (
                "use std.io\n\nuse app.lib\n\nfn main(){}",
                "use std.io\n\nuse app.lib\n\nfn main() {}\n",
            ),
            ("fn x(){}\nfn y(){}", "fn x() {}\nfn y() {}\n"),
        ]);
    }

    #[test]
    fn body_headers_and_else_chains_join_only_across_plain_whitespace() {
        assert_formats(&[
            (
                "fn f(x:int)int\n{if x<0\n{1}\nelse\nif x==0\n{2}\n\nelse\n{3}}",
                "fn f(x: int) int {\n    if x < 0 {\n        1\n    } else if x == 0 {\n        2\n    } else {\n        3\n    }\n}\n",
            ),
            (
                "fn main(){for x in xs\n{}\nwhile ready\n{}\nloop\n{break}\nmatch ((x))\n{}\n{work()}}",
                "fn main() {\n    for x in xs {}\n    while ready {}\n    loop {\n        break\n    }\n    match ((x)) {}\n    {\n        work()\n    }\n}\n",
            ),
            (
                "fn main(){if cond // note\n{}\n// keep\nelse\n{}\nif other\n/* why */\n{}}",
                "fn main() {\n    if cond // note\n    {}\n    // keep\n    else {}\n    if other\n    /* why */\n    {}\n}\n",
            ),
            (
                "fn main(){run(if ok\n{1}\nelse\n{2})}",
                "fn main() {\n    run(if ok {\n        1\n    } else {\n        2\n    })\n}\n",
            ),
        ]);
    }

    #[test]
    fn declaration_braces_follow_the_header_not_nested_expressions_or_comments() {
        assert_formats(&[
            (
                "pub struct Point\n{x:int,y:int}",
                "pub struct Point {\n    x: int, y: int\n}\n",
            ),
            (
                "union Word\n{small:u8,large:u64}",
                "union Word {\n    small: u8, large: u64\n}\n",
            ),
            ("trait Tag\n{}", "trait Tag {}\n"),
            (
                "impl[T] Foo[T]\n{fn id(self: &Self) &Self {self}}",
                "impl [T] Foo[T] {\n    fn id(self: &Self) &Self {\n        self\n    }\n}\n",
            ),
            (
                "extern \"C\"\n{fn foo(n:int)int}",
                "extern \"C\" {\n    fn foo(n: int) int\n}\n",
            ),
            (
                "#[cfg(true)]impl Head for [int;\n{ 1+2 }]\n{}",
                "#[cfg(true)]\nimpl Head for [int;\n    {\n        1 + 2\n    }] {}\n",
            ),
            (
                "struct P // header\n{value: int}",
                "struct P // header\n{\n    value: int\n}\n",
            ),
            (
                "fn main(){let x=1\n{ let n=2;_=n }\n_=x}",
                "fn main() {\n    let x = 1\n    {\n        let n = 2;\n        _ = n\n    }\n    _ = x\n}\n",
            ),
            (
                "enum Message\n{\n    Request\n    { payload: int },\n    Quit,\n}",
                "enum Message {\n    Request {\n        payload: int\n    },\n    Quit,\n}\n",
            ),
            ("comptime source\n{}", "comptime source {}\n"),
            ("struct P\n/* hi */\n{}", "struct P\n/* hi */\n{}\n"),
            (
                "struct Boxed[F: Fn([int;\n{ 1+1 }]) int]\n{}",
                "struct Boxed[F: Fn([int;\n    {\n        1 + 1\n    }]) int] {}\n",
            ),
            (
                "enum E{A // marker\n { n: int }, B\n(int), C}",
                "enum E {\n    A // marker\n    {\n        n: int\n    }, B\n    (int), C\n}\n",
            ),
            (
                "enum E{A\n{a:int}=4,B=8}",
                "enum E {\n    A {\n        a: int\n    } = 4, B = 8\n}\n",
            ),
        ]);
    }

    #[test]
    fn keyword_blocks_join_only_their_own_header_across_plain_whitespace() {
        assert_formats(&[
            (
                "fn f(){defer\n{save()}}",
                "fn f() {\n    defer {\n        save()\n    }\n}\n",
            ),
            (
                "fn f(){defer ret\n{save()}}",
                "fn f() {\n    defer ret {\n        save()\n    }\n}\n",
            ),
            (
                "fn f(){let v=comptime source\n{std.syntax.parse_expr(\"3\")}}",
                "fn f() {\n    let v = comptime source {\n        std.syntax.parse_expr(\"3\")\n    }\n}\n",
            ),
            (
                "fn f(){comptime source\n{generate()}}",
                "fn f() {\n    comptime source {\n        generate()\n    }\n}\n",
            ),
            (
                "fn f(){let task=async\n{work()}}",
                "fn f() {\n    let task = async {\n        work()\n    }\n}\n",
            ),
            ("fn f(){unsafe\n{}}", "fn f() {\n    unsafe {}\n}\n"),
            (
                "fn f(){use_it(comptime\n{ 1 + 2 })}",
                "fn f() {\n    use_it(comptime {\n        1 + 2\n    })\n}\n",
            ),
            (
                "fn f(){defer ret\n/* why */\n{save()}}",
                "fn f() {\n    defer ret\n    /* why */\n    {\n        save()\n    }\n}\n",
            ),
            (
                "fn f(){defer // 保留\n{save()}}",
                "fn f() {\n    defer // 保留\n    {\n        save()\n    }\n}\n",
            ),
            (
                "fn f(){let x=source\n{ consume(x) }}",
                "fn f() {\n    let x = source\n    {\n        consume(x)\n    }\n}\n",
            ),
            (
                "fn f(){defer ret save()\n{ later() }}",
                "fn f() {\n    defer ret save()\n    {\n        later()\n    }\n}\n",
            ),
            (
                "fn f(){let x=comptime (\n{ 1+2 }\n)}",
                "fn f() {\n    let x = comptime (\n        {\n            1 + 2\n        }\n    )\n}\n",
            ),
        ]);
    }

    #[test]
    fn empty_braces_collapse_but_comments_keep_their_block() {
        assert_formats(&[
            ("fn main(){}", "fn main() {}\n"),
            ("fn main(){\n\t\n} // 完成", "fn main() {} // 完成\n"),
            (
                "fn main(){if true {} else { }}",
                "fn main() {\n    if true {} else {}\n}\n",
            ),
            (
                "fn main(){if true { /* 说明 */ } else {}}",
                "fn main() {\n    if true {\n        /* 说明 */\n    } else {}\n}\n",
            ),
            (
                "fn main(){// 暂不执行\n}",
                "fn main() {\n    // 暂不执行\n}\n",
            ),
            (
                "fn main(){/* a /* b */ c */}",
                "fn main() {\n    /* a /* b */ c */\n}\n",
            ),
            (
                "fn main(){let a=[{};2];_=a}",
                "fn main() {\n    let a = [{}; 2];\n    _ = a\n}\n",
            ),
            (
                "struct Empty {}\nfn main(){let e=Empty{};_=e}",
                "struct Empty {}\nfn main() {\n    let e = Empty {};\n    _ = e\n}\n",
            ),
            (
                "fn first() {\r\n}\r\nfn second() { }",
                "fn first() {}\nfn second() {}\n",
            ),
        ]);
    }

    #[test]
    fn line_comment_markers_add_only_a_missing_separator() {
        for marker in ["//", "///", "//!"] {
            for (body, formatted) in [
                ("", ""),
                ("已读", " 已读"),
                ("space", " space"),
                ("  Markdown  ", "  Markdown  "),
                ("\tcode", " \tcode"),
                (
                    "https://example.invalid/a///b",
                    " https://example.invalid/a///b",
                ),
                ("```gugu", " ```gugu"),
            ] {
                let before = format!("{marker}{body}");
                let after = format!("{marker}{formatted}");
                assert_formats(&[(
                    &format!("{before}\r\nfn main() {{}}\r\n"),
                    &format!("{after}\nfn main() {{}}\n"),
                )]);
                if marker != "//" {
                    assert_eq!(
                        crate::docs::doc_line(&before),
                        crate::docs::doc_line(&after)
                    );
                }
            }
        }
        assert_formats(&[
            ("////path\nfn main() {}", "/// /path\nfn main() {}\n"),
            ("fn main(){}//end", "fn main() {} // end\n"),
            ("//last  ", "// last  \n"),
            ("/*//not a line*/", "/*//not a line*/\n"),
        ]);
    }

    #[test]
    fn end_of_file_keeps_trailing_and_comment_only_source() {
        assert_formats(&[
            ("// only", "// only\n"),
            (
                "fn main(){let n=1; // count\n_=n}",
                "fn main() {\n    let n = 1; // count\n    _ = n\n}\n",
            ),
            (
                "fn answer() int = 1; // final",
                "fn answer() int = 1; // final\n",
            ),
            (
                "//! 模块说明\r\n// 保留  \r\n\r\n",
                "//! 模块说明\n// 保留  \n",
            ),
            (
                "fn main(){} // done\n// end",
                "fn main() {} // done\n// end\n",
            ),
            (
                "fn main(){}\n/* a /* b */ c */",
                "fn main() {}\n/* a /* b */ c */\n",
            ),
            ("fn main(){}    \n\n", "fn main() {}\n"),
            (" \t\n", "\n"),
        ]);
    }

    #[test]
    fn fstrings_preserve_literal_bytes_and_interpolation_trivia() {
        for literal in [
            r#"f"""#,
            r#"f"  中文 {{raw}} \n \"quoted\"  ""#,
            r#"f"left={a}{b:08x} {{ok}}""#,
            r#"f"{echo("}")} {if ready { 1 } else { 2 }}""#,
            r#"f"{n /* note */ +  1:04}""#,
            "f\"{n + // keep\n    1}\"",
        ] {
            let source = format!("fn main(){{let s={literal};show(s)}}");
            let expected = format!("fn main() {{\n    let s = {literal};\n    show(s)\n}}\n");
            let formatted = format_source("main.gg", &source).expect("插值字符串可格式化");
            assert_eq!(formatted, expected, "{literal}");
            assert_eq!(format_source("main.gg", &formatted).unwrap(), formatted);
        }
    }

    #[test]
    fn fstrings_do_not_absorb_adjacent_tokens_or_other_literals() {
        let source = r#"fn main(){show(f"{x}",f"y={y}".len(),f"!"+"?")}"#;
        let expected = "fn main() {\n    show(f\"{x}\", f\"y={y}\".len(), f\"!\" + \"?\")\n}\n";
        assert_eq!(format_source("main.gg", source).unwrap(), expected);
        assert_eq!(format_source("main.gg", expected).unwrap(), expected);
    }

    #[test]
    fn postfix_after_braces_only_joins_real_calls_indices_and_slices() {
        assert_formats(&[
            (
                "fn main(){let a={xs} [1];let b={get} (1);let c={value} [..2]}",
                "fn main() {\n    let a = {\n        xs\n    }[1];\n    let b = {\n        get\n    }(1);\n    let c = {\n        value\n    }[..2]\n}\n",
            ),
            (
                "fn main(){if ready{} [1,2]}",
                "fn main() {\n    if ready {} [1, 2]\n}\n",
            ),
            (
                "fn main(){if ready{}(1,2)}",
                "fn main() {\n    if ready {} (1, 2)\n}\n",
            ),
            (
                "fn main(){let a={xs} /* c */ [0]}",
                "fn main() {\n    let a = {\n        xs\n    } /* c */ [0]\n}\n",
            ),
            (
                "fn main(){let a={xs}\n[0]}",
                "fn main() {\n    let a = {\n        xs\n    }\n    [0]\n}\n",
            ),
            (
                "fn main(){let a=x.match{1=>[2],_=>[3]}[0]}",
                "fn main() {\n    let a = x.match {\n        1 => [2], _ => [3]\n    }[0]\n}\n",
            ),
            (
                "fn main(){let a=fn(x:int) int {x} (2)}",
                "fn main() {\n    let a = fn(x: int) int {\n        x\n    } (2)\n}\n",
            ),
            (
                "fn main(){let a={xs} [0] (2) [3]; let b=({xs}) [2]}",
                "fn main() {\n    let a = {\n        xs\n    }[0](2)[3];\n    let b = ({\n        xs\n    })[2]\n}\n",
            ),
            (
                "fn main(){let a={xs} // stop\n[0]}",
                "fn main() {\n    let a = {\n        xs\n    } // stop\n    [0]\n}\n",
            ),
        ]);
    }

    #[test]
    fn comma_and_assignment_spacing_follow_style_contract() {
        let source = "fn main() {\n    let arr=[1,2,3]\n    match arr[0]{1=>println(\"one\"),_=>println(\"other\")}\n}\n";
        assert_eq!(
            format_source("main.gg", source).expect("格式化成功"),
            "fn main() {\n    let arr = [1, 2, 3]\n    match arr[0] {\n        1 => println(\"one\"), _ => println(\"other\")\n    }\n}\n"
        );
    }

    #[test]
    fn prefix_operators_stay_tight_without_changing_binary_operators() {
        assert_formats(&[
            (
                "fn main(){let a=1;let b=- a*2;let c=a- - b;_=c}",
                "fn main() {\n    let a = 1;\n    let b = -a * 2;\n    let c = a - -b;\n    _ = c\n}\n",
            ),
            (
                "fn main(){let x=! false&&true;_=x}",
                "fn main() {\n    let x = !false && true;\n    _ = x\n}\n",
            ),
            (
                "fn mask(n:int) int=~ n & 7",
                "fn mask(n: int) int = ~n & 7\n",
            ),
            (
                "fn main(){for n in - 3 .. - 1 {show(n)}}",
                "fn main() {\n    for n in -3..-1 {\n        show(n)\n    }\n}\n",
            ),
            (
                "fn choose(n:int) int=match n{- 3..0=>1,- 1=>2,_=>0}",
                "fn choose(n: int) int = match n {\n    -3..0 => 1, -1 => 2, _ => 0\n}\n",
            ),
            (
                "fn stop() ! = panic(\"stop\")",
                "fn stop() ! = panic(\"stop\")\n",
            ),
            (
                "fn main(){let left=3;let right=1;_=left & right}",
                "fn main() {\n    let left = 3;\n    let right = 1;\n    _ = left & right\n}\n",
            ),
        ]);
    }

    #[test]
    fn prefix_spacing_preserves_comments_and_distinct_tokens() {
        assert_formats(&[
            (
                "fn identity(x : & int) & int=x",
                "fn identity(x: &int) &int = x\n",
            ),
            (
                "fn main(){let n=5;let r=& & n;_=r}",
                "fn main() {\n    let n = 5;\n    let r = & &n;\n    _ = r\n}\n",
            ),
            (
                "fn main(){let n=1;let other=- /* 说明 */ n;_=other}",
                "fn main() {\n    let n = 1;\n    let other = - /* 说明 */ n;\n    _ = other\n}\n",
            ),
            (
                "fn keep(x: & & int) & & int=x",
                "fn keep(x: & &int) & &int = x\n",
            ),
            (
                "fn main(){let n=3;let s=f\"{ - n }\";_=s}",
                "fn main() {\n    let n = 3;\n    let s = f\"{ - n }\";\n    _ = s\n}\n",
            ),
            (
                "fn first(items: & [int]) int=items[0]",
                "fn first(items: &[int]) int = items[0]\n",
            ),
        ]);
    }

    #[test]
    fn unary_and_binary_operator_delimiters_follow_expression_context() {
        let source = "fn main() {\n    let a=!(1==2)\n    let b=-(1+2)\n    let c=1-(2+3)\n    let d=2*(3+4)\n    _=a\n    _=b\n    _=c\n    _=d\n}\n";
        assert_eq!(
            format_source("main.gg", source).expect("格式化成功"),
            "fn main() {\n    let a = !(1 == 2)\n    let b = -(1 + 2)\n    let c = 1 - (2 + 3)\n    let d = 2 * (3 + 4)\n    _ = a\n    _ = b\n    _ = c\n    _ = d\n}\n"
        );
    }

    #[test]
    fn call_like_constructions_keep_adjacent_delimiters() {
        let source = "#[allow(large_copy)]\nfn main() {\n    let c=chan[int](0)\n    _=size_of[int]()\n    unsafe { asm(\"nop\") }\n}\n";
        assert_eq!(
            format_source("main.gg", source).expect("格式化成功"),
            "#[allow(large_copy)]\nfn main() {\n    let c = chan[int](0)\n    _ = size_of[int]()\n    unsafe {\n        asm(\"nop\")\n    }\n}\n"
        );
    }
}
