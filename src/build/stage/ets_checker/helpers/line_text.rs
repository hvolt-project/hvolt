//! Line and text scanning: byte-offset bookkeeping, brace and paren matching, literal
//! masking, top-level splitting.
//!
//! These read `source: &str` and offsets only — no AST. What they hand back is *where* in
//! the text something is; whether it is wrong is the caller's question.

use super::super::*;
use crate::build::lex::{Kind, Token};

/// The source as a TypeScript parser reads it, at the source's own offsets.
///
/// Two rewrites, both same-length so an offset means the same thing on both sides:
/// `process_ui_syntax::mask` turns the loader's decorator shorthand into ordinary syntax, and
/// `struct` becomes `class` — the keyword the loader spells differently from TypeScript. A UI
/// body (`Column() { … }`) is already ordinary TypeScript to a parser: a call followed by a
/// block, so it needs no rewrite.
pub(in crate::build::stage::ets_checker) fn parser_view(source: &str) -> String {
    let mut bytes = rewritten(source);
    blank_build_bodies(source, &mut bytes);
    String::from_utf8(bytes).unwrap_or_default()
}

/// [`parser_view`], with every function and method body blanked as well.
pub(in crate::build::stage::ets_checker) fn parser_view_without_bodies(source: &str) -> String {
    let mut bytes = rewritten(source);
    blank_all_bodies(source, &mut bytes);
    String::from_utf8(bytes).unwrap_or_default()
}

/// The two rewrites every view shares: the loader's decorator shorthand, and `struct`.
fn rewritten(source: &str) -> Vec<u8> {
    let masked = crate::build::stage::process_ui_syntax::mask_builder_decorators(source).source;
    let mut bytes = masked.into_bytes();
    for token in crate::build::lex::tokenize(source) {
        if token.kind != crate::build::lex::Kind::Ident {
            continue;
        }
        if source.get(token.start..token.end) != Some("struct") {
            continue;
        }
        // Six bytes for six bytes: `class` plus the space `struct` was followed by.
        bytes[token.start..token.start + 6].copy_from_slice(b"class ");
    }
    bytes
}

/// [`UiView`]，解析不了时 `None`（调用方就不产那些依赖视图的规则诊断 —— 文本兜底已拆除，
/// 2026-11-30）。
///
/// 名字表与 lowering 用的是同一组（`lower/ets_component.rs`）：一个名字跟着子块，当它是内建
/// 组件、`@Builder`、本文件或导入的 struct、或者当前 struct 的方法。少一个名字，它的子块就
/// 留在原地，整份文件解析不了。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn ui_view(source: &str) -> Option<UiView> {
    let masked = crate::build::stage::process_ui_syntax::mask_builder_decorators(source);
    let mut builders = masked.builders;
    let mut locals = masked.locals;
    // `struct` → `class`：六个字节换六个（[`rewritten`] 的同一条规则），偏移仍然有意义。
    let mut bytes = masked.source.into_bytes();
    for token in crate::build::lex::tokenize(source) {
        if token.kind != crate::build::lex::Kind::Ident
            || source.get(token.start..token.end) != Some("struct")
        {
            continue;
        }
        bytes[token.start..token.start + 6].copy_from_slice(b"class ");
    }
    let base = String::from_utf8(bytes).ok()?;
    // 挂在链尾的子块（`Column().width(1) { … }`）会被**搬动**到链前面，而搬动不是平移：
    // 搬过之后里面每个 offset 都不再对应源文本。这种文件退回文本扫描。
    if crate::build::ets::arkui::rewrite_chain_blocks(&base) != base {
        ui_trace("fallback: chain block moved");
        return None;
    }
    for name in crate::build::ets::children::imported_names(&base) {
        if !builders.contains(&name) {
            builders.push(name);
        }
    }
    // `base` has already replaced every `struct` with `class `, so asking it for struct names
    // returns nothing — and a name missing from this list leaves its child block in place,
    // which makes the whole file unparseable. Read the original source instead.
    for name in crate::build::ets::children::declared_struct_names(source) {
        if !builders.contains(&name) {
            builders.push(name);
        }
    }
    for name in crate::build::ets_compile::builtin_component_names() {
        if !builders.contains(name) {
            builders.push(name.clone());
        }
    }
    for name in crate::build::stage::utils::struct_method_names(source) {
        if !locals.contains(&name) {
            locals.push(name);
        }
    }
    let (text, shifts) =
        crate::build::ets::children::rewrite_builders_with_shifts(&base, &builders, &locals);
    Some(UiView { text, shifts })
}

/// [`UiView::text`] 交给 oxc；有解析错误就是 `None`。
///
/// `allocator` 必须比返回的树活得久，所以由调用方持有 —— 这里只借用。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn parse_ui<'a>(
    text: &'a str,
    allocator: &'a Allocator,
) -> Option<Program<'a>> {
    let parsed = Parser::new(allocator, text, SourceType::default().with_typescript(true)).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        ui_trace(&format!("fallback: ui parse {:?}", parsed.errors.first()));
        return None;
    }
    ui_trace("ast: ui view parsed");
    Some(parsed.program)
}

/// The code token at or after `index`, skipping comments.
fn code_token_at(tokens: &[Token<'_>], mut index: usize) -> usize {
    while index < tokens.len() && tokens[index].kind == Kind::Comment {
        index += 1;
    }
    index
}

/// The code token before `index`, skipping comments.
fn code_token_before(tokens: &[Token<'_>], index: usize) -> Option<usize> {
    let mut index = index;
    while index > 0 {
        index -= 1;
        if tokens[index].kind != Kind::Comment {
            return Some(index);
        }
    }
    None
}

/// The index just past a `(…)`, `[…]` or `{…}` group whose opener is at `open`.
fn after_group(tokens: &[Token<'_>], source: &str, open: usize) -> Option<usize> {
    let close = crate::build::lex::matching_delimiter(source, tokens[open].start)?;
    Some(tokens.partition_point(|token| token.start <= close))
}

/// The index just past a `…>` group whose `<` is at `open`.
///
/// `<` opens type arguments in a type (`Array<number>`). The `>` of a `=>` is not a closing
/// angle bracket: a function type (`(): () => void`) carries one, and counting it would end the
/// walk inside the type.
fn after_angle(tokens: &[Token<'_>], source: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = open;
    while let Some(token) = tokens.get(index) {
        if token.kind == Kind::Comment {
            index += 1;
            continue;
        }
        if token.kind == Kind::Punct {
            match token.text {
                "<" => depth += 1,
                ">" => {
                    let arrow = code_token_before(tokens, index)
                        .is_some_and(|previous| tokens[previous].is_punct('='));
                    if !arrow {
                        depth = depth.checked_sub(1)?;
                        if depth == 0 {
                            return Some(index + 1);
                        }
                    }
                }
                "(" | "[" | "{" => {
                    index = after_group(tokens, source, index)?;
                    continue;
                }
                _ => {}
            }
        }
        index += 1;
    }
    None
}

/// The `{` that opens the body after a parameter list, skipping a return type on the way.
///
/// `blank_all_bodies` and `blank_build_bodies` both ask "what block follows this `)`", and the
/// two spellings differ only by the annotation: `build() { … }` and `build(): T { … }`. Before
/// this, both answers were "the token after `)` must be `{`" — the first spelling only. A typed
/// method (`build(): number`) kept its body, its `Column() { … }` reached the TypeScript parser,
/// and the whole file came back unparseable (`fixtures/ui-build-with-return`, measured 6:13,
/// byte 77, `Expected a semicolon…`).
///
/// The type is walked, not guessed at: a `{` where a type may start is an object type literal
/// (`(): { a: number } { … }`) and is skipped as a group, so the next `{` is the body. `T |
/// undefined` and `Array<T>` need no special case — `|` and `<` are tokens of the type, not of a
/// block.
///
/// `None` — nothing is blanked, so the text keeps the parse it had — for a token that is not part
/// of a type (`;` in `build(): void;` from a `.d.ets`, `=`, `,`, a stray `)`), and for an
/// unbalanced source.
fn body_brace(tokens: &[Token<'_>], source: &str, params_close: usize) -> Option<usize> {
    let mut index = code_token_at(tokens, params_close + 1);
    let token = tokens.get(index)?;
    if token.is_punct('{') {
        return Some(index);
    }
    if !token.is_punct(':') {
        return None;
    }
    index = code_token_at(tokens, index + 1);
    // `true` exactly where a type may start: a `{` there opens an object type literal, not the
    // body. The corpus's shapes are `void`, `number`, `object`, `number[]`, `int`, `Promise<void>`,
    // `ArkBody | null` and `Intl.DisplayNamesOptions` (fixtures + the ArkTS projects under
    // `~/work`), plus the object type literal no fixture carries yet.
    let mut expects_type = true;
    let mut steps = 0usize;
    while let Some(token) = tokens.get(index) {
        steps += 1;
        if steps > 4096 {
            return None;
        }
        if token.kind == Kind::Comment {
            index += 1;
            continue;
        }
        if token.kind != Kind::Punct {
            // A name, a literal: part of the type, so the next `{` is the body.
            expects_type = false;
            index += 1;
            continue;
        }
        match token.text {
            "{" if expects_type => {
                index = after_group(tokens, source, index)?;
                expects_type = false;
            }
            "{" => return Some(index),
            "(" | "[" => {
                index = after_group(tokens, source, index)?;
                expects_type = false;
            }
            "<" => {
                index = after_angle(tokens, source, index)?;
                expects_type = false;
            }
            "|" | "&" => {
                expects_type = true;
                index += 1;
            }
            "." => {
                expects_type = false;
                index += 1;
            }
            "=" => {
                // `=>`: a function type, and the type goes on after it.
                let arrow = code_token_at(tokens, index + 1);
                if !tokens.get(arrow).is_some_and(|next| next.is_punct('>')) {
                    return None;
                }
                expects_type = true;
                index = arrow + 1;
            }
            _ => return None,
        }
    }
    None
}

/// Whether the `build` at `index` belongs to a free `function build(…)` rather than to a
/// component.
///
/// A UI body is a method of the `struct`; a free function that happens to be called `build` is
/// ordinary TypeScript, and blanking its body would drop the diagnostics written inside it —
/// `fixtures/ts-array-element` reports 3:30 from inside one (`function build(): number[]`).
fn free_function_named_build(tokens: &[Token<'_>], index: usize) -> bool {
    let Some(previous) = code_token_before(tokens, index) else {
        return false;
    };
    if tokens[previous].kind == Kind::Ident && tokens[previous].text == "function" {
        return true;
    }
    // `function* build()`
    tokens[previous].is_punct('*')
        && code_token_before(tokens, previous)
            .is_some_and(|before| tokens[before].text == "function")
}

/// Blanks the inside of every block that follows a parameter list — a function, a method, a
/// constructor, and the `if`/`for` bodies inside them — leaving a return type alone.
fn blank_all_bodies(source: &str, bytes: &mut [u8]) {
    use crate::build::lex::{matching_delimiter, tokenize};
    let tokens = tokenize(source);
    for (index, token) in tokens.iter().enumerate() {
        if !token.is_punct(')') {
            continue;
        }
        let Some(brace) = body_brace(&tokens, source, index) else {
            continue;
        };
        let Some(close) = matching_delimiter(source, tokens[brace].start) else {
            continue;
        };
        for byte in bytes.iter_mut().take(close).skip(tokens[brace].start + 1) {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
}

/// Blanks the inside of every `build() { … }` body, keeping the braces and the line breaks.
///
/// A UI body is the loader's own syntax: a component call followed by a block, an attribute chain
/// as a statement. Blanking it leaves `build() { }` — ordinary TypeScript — while every offset
/// outside the body keeps its meaning, so a diagnostic elsewhere in the file still lands on the
/// line the reader sees. Type annotations written *inside* a UI body are therefore not judged
/// yet; that is a false negative, and it is the price of parsing `.ets` with a TypeScript parser.
///
/// The body may be spelled `build(): T { … }` (the return type is skipped by [`body_brace`]), and
/// a free `function build(): T { … }` keeps its body ([`free_function_named_build`]).
fn blank_build_bodies(source: &str, bytes: &mut [u8]) {
    use crate::build::lex::{matching_delimiter, tokenize};
    let tokens = tokenize(source);
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Ident || source.get(token.start..token.end) != Some("build") {
            continue;
        }
        if free_function_named_build(&tokens, index) {
            continue;
        }
        let paren = code_token_at(&tokens, index + 1);
        let Some(paren) = tokens.get(paren) else {
            continue;
        };
        if !paren.is_punct('(') {
            continue;
        }
        let Some(after_params) = matching_delimiter(source, paren.start) else {
            continue;
        };
        // The `)` may be followed by a return type before the body's `{`, so the brace is found
        // by walking the type rather than by adjacency.
        let close_paren = tokens.partition_point(|candidate| candidate.start < after_params);
        let Some(brace) = body_brace(&tokens, source, close_paren) else {
            continue;
        };
        let Some(close) = matching_delimiter(source, tokens[brace].start) else {
            continue;
        };
        for byte in bytes.iter_mut().take(close).skip(tokens[brace].start + 1) {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
}

pub(in crate::build::stage::ets_checker) fn line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (index, byte) in source.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    starts
}

/// `arkts-no-aliases-by-index` (10605028): an indexed access type, at the type it indexes
/// (measured 11:16 of `fixtures/arkts-indexed-and-apply`).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn indexed_access_violation(
    it: &oxc_ast::ast::TSIndexedAccessType<'_>,
) -> usize {
    it.object_type.span().start as usize
}

/// Offset of a destructured parameter's pattern (`arkts-no-destruct-params`, 10605091).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn destructuring_parameter(
    it: &FormalParameter<'_>,
) -> Option<usize> {
    matches!(
        it.pattern.kind,
        oxc_ast::ast::BindingPatternKind::ObjectPattern(_)
            | oxc_ast::ast::BindingPatternKind::ArrayPattern(_)
    )
    .then(|| it.pattern.span().start as usize)
}

/// Reads one `build()` body from the source text.
///
/// The body is the loader's own spelling — `Column() { … }` is not something a TypeScript parser
/// accepts — so it is walked as text: the statement boundaries are the `;` at nesting depth zero
/// and a closing brace at depth zero that is followed by more code (`Column() { … } Text(…)` is
/// two statements without a semicolon between them). Measured anchors: a declaration at 5:5 of
/// `fixtures/ui-build-statements`, the `{` at 12:12 of `fixtures/ui-build-roots`.
pub(in crate::build::stage::ets_checker) fn build_body(
    source: &str,
    brace: usize,
) -> Option<BuildBody> {
    let bytes = source.as_bytes();
    if bytes.get(brace) != Some(&b'{') {
        return None;
    }
    let body_start = brace + 1;
    let mut depth = 1usize;
    let mut position = body_start;
    while position < bytes.len() && depth > 0 {
        match bytes[position] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        position += 1;
    }
    let body_end = position.saturating_sub(1);
    let mut declarations = Vec::new();
    let mut statements = Vec::new();
    let mut nodes = 0usize;
    let mut statement_start: Option<usize> = None;
    let mut depth = 0usize;
    let mut index = body_start;
    let close_statement = |start: usize,
                           end: usize,
                           declarations: &mut Vec<usize>,
                           statements: &mut Vec<(usize, usize)>,
                           nodes: &mut usize| {
        let text = &source[start..end];
        let trimmed = text.trim_start();
        let lead = text.len() - trimmed.len();
        let trimmed = trimmed.trim_end();
        if trimmed.is_empty() {
            return;
        }
        for keyword in ["const ", "let ", "var "] {
            if trimmed.starts_with(keyword) {
                declarations.push(start + lead);
                return;
            }
        }
        *nodes += 1;
        statements.push((start + lead, end));
    };
    while index < body_end {
        let byte = bytes[index];
        match byte {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 && byte == b'}' {
                    // A node that closes its block starts a new statement only if more code
                    // follows before the next `;`.
                    let rest = &source[index + 1..body_end];
                    let next = rest.trim_start();
                    // `.attr(…)` after the block continues the same chain, not a new statement.
                    // 紧随其后的 `}` 是外层块的结束，不是新语句的开头：`build()` 把整个体
                    // 包在 `if (…) { … }` 里时，内层组件闭合后下一个字节就是 if 的 `}`，把它
                    // 当新语句会让一个根节点被数成 3 个
                    // （`fixtures/proxy-node-item`：nodes=3，statement 边界 3118/3117）。
                    if !next.is_empty()
                        && !next.starts_with(';')
                        && !next.starts_with('.')
                        && !next.starts_with('}')
                    {
                        if let Some(start) = statement_start.take() {
                            close_statement(
                                start,
                                index + 1,
                                &mut declarations,
                                &mut statements,
                                &mut nodes,
                            );
                            // 闭合括号本身不是下一条语句的起点，跳过它再继续：否则 `}` 会被
                            // 当成 start，把两个根节点并成一条（`fixtures/ui-build-roots` 的 8:5）。
                            index += 1;
                            continue;
                        }
                    }
                }
            }
            b';' if depth == 0 => {
                if let Some(start) = statement_start.take() {
                    close_statement(start, index, &mut declarations, &mut statements, &mut nodes);
                }
            }
            _ => {}
        }
        if statement_start.is_none()
            && !matches!(
                byte,
                b' ' | b'\t' | b'\n' | b'\r' | b'}' | b')' | b']' | b';'
            )
        {
            statement_start = Some(index);
        }
        index += 1;
    }
    if let Some(start) = statement_start {
        close_statement(
            start,
            body_end,
            &mut declarations,
            &mut statements,
            &mut nodes,
        );
    }
    Some(BuildBody {
        brace,
        span_len: body_end.saturating_sub(body_start),
        statements,
        declarations,
        nodes,
    })
}

/// The offset of the `}` that closes the `{` at `open`.
pub(in crate::build::stage::ets_checker) fn matching_brace(
    source: &str,
    open: usize,
) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, byte) in source[open..].bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// Start offsets of each argument of a call, given the text between its parentheses. Commas
/// inside nested brackets, strings and template literals do not separate arguments.
pub(in crate::build::stage::ets_checker) fn argument_offsets(inside: &str) -> Vec<usize> {
    let bytes = inside.as_bytes();
    let mut starts = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut current: Option<usize> = None;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(open) = quote {
            if byte == b'\\' {
                index += 2;
                continue;
            }
            if byte == open {
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' | b'\'' | b'`' => {
                quote = Some(byte);
                current.get_or_insert(index);
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                current.get_or_insert(index);
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                starts.push(current.unwrap_or(index));
                current = None;
            }
            b if b.is_ascii_whitespace() => {}
            _ => {
                current.get_or_insert(index);
            }
        }
        index += 1;
    }
    if let Some(start) = current {
        starts.push(start);
    }
    starts
}

/// Offsets of numeric literal arguments passed to `Text(...)`, which takes `string | Resource`.
/// Only a bare literal is judged: `Text(this.count)` and a template keep their own typing, and the
/// reference reports neither (`fixtures/ui-text-argument`).
pub(in crate::build::stage::ets_checker) fn text_number_arguments(source: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("Text(") {
        let start = from + at;
        // The call has to be the component itself, not the tail of a longer identifier.
        let boundary = start == 0
            || !source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
        let argument_at = start + "Text(".len();
        let rest = &source[argument_at..];
        let literal_len = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .count();
        if boundary && literal_len > 0 && rest[literal_len..].trim_start().starts_with(')') {
            found.push(argument_at);
        }
        from = argument_at;
    }
    found
}

/// `struct` 前面那串装饰器（跳过空行）：`(装饰器的 @ 偏移, 名字)`，按源码顺序。
pub(in crate::build::stage::ets_checker) fn decorators_before(
    source: &str,
    at: usize,
) -> Option<Vec<(usize, String)>> {
    let head = &source[..at];
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut offset = 0usize;
    for line in head.split_inclusive('\n') {
        lines.push((offset, line));
        offset += line.len();
    }
    let mut out = Vec::new();
    for (start, line) in lines.iter().rev() {
        let text = line.trim_end();
        let trimmed = text.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix('@') else {
            break;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            return None;
        }
        // 一行里除了装饰器名（和它的参数表）还有别的东西，就不是一列干净的装饰器：
        // `@Entry @@@ struct {` 这种跳过的源不判（单测
        // `an_unparseable_source_is_skipped_rather_than_judged`）。
        let rest_after = rest[name.len()..].trim_start();
        if !(rest_after.is_empty() || rest_after.starts_with('(')) {
            return None;
        }
        let indent = text.len() - trimmed.len();
        out.push((start + indent, name));
    }
    out.reverse();
    Some(out)
}

/// 父组件给子组件的 `@Consume` 这类属性传了值（10905317）。
///
/// 实测 `fixtures/child-consume-passed` 19:28：`ConsumeChildPassed({ consumed: 1 })`
/// 里 `consumed` 是子组件的 `@Consume`，锚在构造调用里那个属性名上。
/// 从 struct 体里的一行往上找到它所属 `struct` 行的字节偏移。
pub(in crate::build::stage::ets_checker) fn struct_offset_of(
    lines: &[&str],
    index: usize,
) -> usize {
    let mut fallback = 0usize;
    for line in lines.iter().take(index + 1) {
        fallback += line.len() + 1;
    }
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        if lines[cursor].trim_start().starts_with("struct ") {
            let mut head = 0usize;
            for line in lines.iter().take(cursor) {
                head += line.len() + 1;
            }
            return head;
        }
    }
    fallback
}

/// 标识符字节。
pub(in crate::build::stage::ets_checker) fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// 标识符字符。
pub(in crate::build::stage::ets_checker) fn is_ident_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == '$'
}

/// `Child({…})` 后面的属性链：`(属性名, 是否至少一个实参)`。
pub(in crate::build::stage::ets_checker) fn attribute_chain(
    masked: &str,
    from: usize,
) -> Vec<(String, bool)> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut cursor = from;
    loop {
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'.') {
            break;
        }
        let mut name_at = cursor + 1;
        while name_at < bytes.len() && bytes[name_at].is_ascii_whitespace() {
            name_at += 1;
        }
        let name_start = name_at;
        while name_at < bytes.len() && is_ident_byte(bytes[name_at]) {
            name_at += 1;
        }
        if name_at == name_start {
            break;
        }
        let name = masked[name_start..name_at].to_string();
        let mut paren = name_at;
        while paren < bytes.len() && bytes[paren].is_ascii_whitespace() {
            paren += 1;
        }
        if bytes.get(paren) != Some(&b'(') {
            out.push((name, false));
            break;
        }
        let Some(close) = matching_paren(masked, paren) else {
            break;
        };
        out.push((name, !masked[paren + 1..close].trim().is_empty()));
        cursor = close + 1;
    }
    out
}

/// `^\$[a-zA-Z_][a-zA-Z0-9_]*$`（`checkDollarPropertyAssignment`，
/// process_custom_component.js@47373）。
pub(in crate::build::stage::ets_checker) fn is_dollar_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('$') else {
        return false;
    };
    match rest.chars().next() {
        Some(character) if character.is_ascii_alphabetic() || character == '_' => {}
        _ => return false,
    }
    rest.chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// `struct` / `class` 关键字的起点和它本来写的那个词。
///
/// `struct` 在视图里被改写成 `class`（六个字节换六个），所以两个词落在同一个位置；这里读的是
/// **源文本**，因此能说出这个名字本来的写法 —— 10905228 / 10905229 只判 `struct`，10905226
/// 只判 `class`。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn declaration_keyword(
    source: &str,
    at: usize,
) -> Option<(usize, &'static str)> {
    let head = source.get(..at)?.trim_end();
    for keyword in ["struct", "class"] {
        let Some(start) = head.len().checked_sub(keyword.len()) else {
            continue;
        };
        if !head.ends_with(keyword) {
            continue;
        }
        // `myclass` 的尾巴也长成 `class`，但不是一个关键字。
        if head[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
        {
            continue;
        }
        return Some((start, keyword));
    }
    None
}

/// Offsets of the name in every `this.<member>` the text contains.
pub(in crate::build::stage::ets_checker) fn this_member_offsets(
    source: &str,
    member: &str,
) -> Vec<usize> {
    let needle = format!("this.{member}");
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find(&needle) {
        let start = from + at;
        // Not `this.<member>` when the member name continues (a longer identifier).
        let after = start + needle.len();
        let continues = source[after..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
        if !continues {
            found.push(start + "this.".len());
        }
        from = after;
    }
    found
}

/// 把注释与字符串字面量的内容替换成空格，长度与位置不变。
///
/// 文本级检查（成员访问、索引访问、build 体语句）只看代码：注释里的 `this.componentName`
/// 与模板文本里的 `[配置页 …]` 都不是代码，却会被当成成员读取与索引访问
/// （`fixtures/configuration-page` 的 864:42、1093:58）。
pub(in crate::build::stage::ets_checker) fn mask_literals(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = vec![b' '; bytes.len()];
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'/' if index + 1 < bytes.len() && bytes[index + 1] == b'/' => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if index + 1 < bytes.len() && bytes[index + 1] == b'*' => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            // 模板字符串不遮蔽：`` `${this.notAField}` `` 参考侧照样报成员不存在
            // （`fixtures/type-struct-member` 的 12:35），只有注释与普通字符串字面量不是代码。
            quote @ (b'\'' | b'"') => {
                out[index] = quote;
                index += 1;
                while index < bytes.len() && bytes[index] != quote {
                    if bytes[index] == b'\\' && index + 1 < bytes.len() {
                        index += 2;
                        continue;
                    }
                    index += 1;
                }
                if index < bytes.len() {
                    out[index] = quote;
                    index += 1;
                }
            }
            byte => {
                out[index] = byte;
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The name of the nearest `class`/`struct` declared before `offset`.
pub(in crate::build::stage::ets_checker) fn enclosing_declaration(
    source: &str,
    offset: usize,
) -> Option<String> {
    let before = &source[..offset];
    let mut best: Option<(usize, String)> = None;
    for keyword in ["class", "struct"] {
        let mut from = 0usize;
        while let Some(at) = before[from..].find(keyword) {
            let start = from + at;
            let after = start + keyword.len();
            let boundary = after < before.len() && before[after..].starts_with(char::is_whitespace);
            if boundary {
                let name: String = before[after..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if !name.is_empty() && best.as_ref().is_none_or(|(seen, _)| *seen < start) {
                    best = Some((start, name));
                }
            }
            from = after;
        }
    }
    best.map(|(_, name)| name)
}

/// The offset of the `)` matching the `(` at `open`.
pub(in crate::build::stage::ets_checker) fn matching_paren(
    source: &str,
    open: usize,
) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, byte) in source[open..].bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits an object literal's body at its own commas.
pub(in crate::build::stage::ets_checker) fn split_top_level(body: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for byte in body.chars() {
        match byte {
            '(' | '[' | '{' => {
                depth += 1;
                current.push(byte);
            }
            ')' | ']' | '}' => {
                depth -= 1;
                current.push(byte);
            }
            ',' if depth == 0 => {
                items.push(current.trim().to_string());
                current = String::new();
            }
            _ => current.push(byte),
        }
    }
    if !current.trim().is_empty() {
        items.push(current.trim().to_string());
    }
    items
}

/// The primitive a literal spells, or `""` when the value is not a literal at all.
pub(in crate::build::stage::ets_checker) fn literal_spelling(value: &str) -> String {
    if value.starts_with('"') || value.starts_with('\'') {
        return "string".to_string();
    }
    let number: String = value
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    if !number.is_empty() && number != "-" {
        return "number".to_string();
    }
    if value == "true" || value == "false" {
        return "boolean".to_string();
    }
    String::new()
}

/// The offset of the `function` keyword of a declaration, which is where the reference anchors
/// `10605092`: `getLocalFunctionHighlightRange` (`typescript.js:160148`) is
/// `getKeywordHighlightRange(node, "function")`, so a decorated or exported declaration still
/// points at the keyword rather than at the declaration's first byte.
pub(in crate::build::stage::ets_checker) fn function_keyword_offset(
    source: &str,
    start: usize,
    end: usize,
) -> usize {
    source
        .get(start..end)
        .and_then(|text| text.find("function").map(|at| start + at))
        .unwrap_or(start)
}

/// 该字节位置是否落在某个 `@Sendable` 类的类体内：这类字段的定值断言由
/// `arkts-sendable-definite-assignment` 报，不再额外报 `arkts-no-definite-assignment`
/// （`fixtures/arkts-sendable-definite`）。
pub(in crate::build::stage::ets_checker) fn in_sendable_class_range(
    source: &str,
    at: usize,
) -> bool {
    let mut offset = 0usize;
    let mut pending = false;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for line in source.lines() {
        let this_line = offset;
        offset += line.len() + 1;
        let trimmed = line.trim_start();
        if trimmed == "@Sendable" {
            pending = true;
            continue;
        }
        if pending {
            if trimmed.starts_with("class ") || trimmed.starts_with("export class ") {
                let start = this_line;
                let mut depth = 0i32;
                let mut cursor = this_line;
                let mut end = None;
                for body_line in source[this_line..].lines() {
                    depth += body_line.matches('{').count() as i32;
                    depth -= body_line.matches('}').count() as i32;
                    if depth <= 0 && body_line.contains('}') {
                        end = Some(cursor + body_line.len());
                        break;
                    }
                    cursor += body_line.len() + 1;
                }
                if let Some(end) = end {
                    ranges.push((start, end));
                }
            }
            pending = false;
        }
    }
    ranges.iter().any(|(start, end)| at >= *start && at <= *end)
}

/// 字节偏移到 (行, 列)，都从 1 起。
///
/// **列按字节数，不是字符数。** `Checker::position` 数的是字符（编辑器里看到的列），这里逐字节
/// `column += 1`，所以同一个锚点在含非 ASCII 的源码上会给出两个不同的列号——实测
/// `fixtures/configuration-page` 第 469 行同一处，这里报 17 列、`Checker::position` 报 13 列；
/// `fixtures/proxy-group-item` 第 209 行则是 35 对 31。下面这些调用点都在「解析失败早退」的分支
/// 上，拿不到 `Checker`，行列换算没有跟着收敛到 `LineIndex`。
///
/// 这是**已知的口径不一致**：统一它会把 golden 里的列号改掉，已决定单独立项处理。不要在这里
/// 顺手改成按字符——那会让走这条路的一批 fixture 的 golden 跟着变。
pub(in crate::build::stage::ets_checker) fn position_of(
    source: &str,
    offset: usize,
) -> (usize, usize) {
    let mut line = 1usize;
    let mut column = 1usize;
    for (index, byte) in source.bytes().enumerate() {
        if index >= offset {
            break;
        }
        if byte == b'\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

/// `build()` 方法体在源码里的区间：`{` 之后到与之匹配的 `}` 之前。
pub(in crate::build::stage::ets_checker) fn build_body_range(
    source: &str,
) -> Option<(usize, usize)> {
    let at = source.find("build()")?;
    let open = at + source[at..].find('{')?;
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((open + 1, index));
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// 一个模板字符串里每段 `${ … }` 的源码区间。
pub(in crate::build::stage::ets_checker) fn template_expressions(
    token: &crate::build::lex::Token<'_>,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = token.text.as_bytes();
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        let Some(found) = token.text[i..].find("${") else {
            break;
        };
        let open = i + found + 2;
        let mut depth = 1usize;
        let mut j = open;
        while j < bytes.len() {
            match bytes[j] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        if depth == 0 {
            out.push((token.start + open, token.start + j));
        }
        i = j + 1;
    }
    out
}

/// Whether `class` declares `member` as an instance property as well, which makes the access valid.
pub(in crate::build::stage::ets_checker) fn class_has_instance_member(
    source: &str,
    class: &str,
    member: &str,
) -> bool {
    let mut inside = false;
    let mut depth = 0i32;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if !inside {
            if let Some(rest) = trimmed.strip_prefix("class ") {
                let declared: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if declared == class {
                    inside = true;
                    depth = 0;
                }
            }
            continue;
        }
        depth += line.matches('{').count() as i32;
        depth -= line.matches('}').count() as i32;
        if trimmed.starts_with("static ") {
            continue;
        }
        let head: String = trimmed
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if head == member && trimmed[head.len()..].trim_start().starts_with(':') {
            return true;
        }
        if depth <= 0 {
            inside = false;
        }
    }
    false
}

/// 去掉声明前的修饰符（`export` / `default` / `declare` / `abstract` / `async` /
/// `const` / `let` / `var`），返回真正的声明关键字所在的后缀。
///
/// 参考侧判的是节点 kind，修饰符与装饰符都不改变 kind：`@Sendable abstract class` 挂的仍是
/// ClassDeclaration（`probes/probe-sendable-trigger-abstract` 的金标里没有 10605180）。
pub(in crate::build::stage::ets_checker) fn strip_declaration_modifiers(line: &str) -> &str {
    let mut rest = line.trim_start();
    loop {
        let mut stripped = false;
        for modifier in [
            "export", "default", "declare", "abstract", "async", "const", "let", "var",
        ] {
            if let Some(tail) = rest.strip_prefix(modifier) {
                if tail.starts_with(|c: char| c.is_whitespace()) {
                    rest = tail.trim_start();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            return rest;
        }
    }
}

/// 右值本身是不是一个函数类型节点：`(参数…) => 类型`。
///
/// 括号包起来的函数类型（`((n: number) => string)`）不是：参考侧的比较对象是节点 kind，
/// 外层括号让它成了 ParenthesizedTypeNode。
pub(in crate::build::stage::ets_checker) fn is_function_type_node(text: &str) -> bool {
    if !text.starts_with('(') {
        return false;
    }
    let mut depth = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return text[index + 1..].trim_start().starts_with("=>");
                }
            }
            _ => {}
        }
    }
    false
}
