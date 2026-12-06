//! Turning a component's child block into the callback the runtime expects.
//!
//! ArkTS writes a component with its children in a block:
//!
//! ```text
//! Column() {
//!   Text('hi')
//! }
//! ```
//!
//! The compiled form passes the children as a trailing arrow function:
//!
//! ```text
//! Column(() => {
//!   Text('hi')
//! })
//! ```
//!
//! This rewrite produces the second shape so the source parses as TypeScript, where the first
//! is a syntax error. A name takes a child block when it is a built-in component, a `@Builder`
//! declared anywhere in the project, or a method of the struct being read.

use std::collections::HashSet;

use crate::build::lex::{matching_delimiter, tokenize, Kind};

/// Names this file binds by `import`.
///
/// A `@Builder` declared in another file is called with a child block exactly like a built-in
/// component, and `mask_builder_decorators` only sees declarations in this file — so
/// `toggleRowList({ …props }) { … }` keeps its child block, and the parser then rejects the file
/// with `Expected a semicolon` (`entry/components/Settings/Backgrounder.ets` imports it from
/// `../Common/Common`).
///
/// Every imported name is offered as a candidate, without resolving the import graph: the rewrite
/// only fires on a call **followed by a child block**, and `f() { … }` is not a legal TypeScript
/// expression, so a name that turns out not to be a builder cannot be rewritten by accident.
///
/// The local binding of `A as B` is both names' worth of coverage: whatever a call site writes
/// (`A(...)` or `B(...)`) is a name this returns.
pub(crate) fn imported_names(source: &str) -> Vec<String> {
    let tokens: Vec<_> = tokenize(source)
        .into_iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect();
    let mut names: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        if tokens[index].kind != Kind::Ident || tokens[index].text != "import" {
            index += 1;
            continue;
        }
        index += 1;
        // `import type { … }` — the keyword is not a binding.
        if index < tokens.len() && tokens[index].kind == Kind::Ident && tokens[index].text == "type"
        {
            index += 1;
        }
        if index >= tokens.len() {
            break;
        }
        if tokens[index].kind == Kind::Ident {
            // `import X from '…'`
            names.push(tokens[index].text.to_string());
            index += 1;
        } else if tokens[index].is_punct('*') {
            // `import * as X from '…'`
            if index + 2 < tokens.len()
                && tokens[index + 1].kind == Kind::Ident
                && tokens[index + 1].text == "as"
            {
                names.push(tokens[index + 2].text.to_string());
            }
            index += 3;
        } else if tokens[index].is_punct('{') {
            index += 1;
            while index < tokens.len() && !tokens[index].is_punct('}') {
                if tokens[index].kind == Kind::Ident && tokens[index].text != "as" {
                    let name = tokens[index].text;
                    if !names.iter().any(|seen| seen == name) {
                        names.push(name.to_string());
                    }
                }
                index += 1;
            }
            index += 1;
        }
    }
    names
}

/// Names of the `struct` declarations this file writes.
///
/// A component declared in the same file can be called without `this.` — `Notice.ets` declares
/// `struct noticeInputRow` at its own top level and calls it bare, `noticeInputRow() { … }` — and
/// the mask only records `@Builder function` names, so without these the call keeps its child
/// block and the parser rejects the file.
pub(crate) fn declared_struct_names(source: &str) -> Vec<String> {
    let tokens: Vec<_> = tokenize(source)
        .into_iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect();
    let mut names: Vec<String> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Ident || token.text != "struct" {
            continue;
        }
        if let Some(next) = tokens.get(index + 1) {
            if next.kind == Kind::Ident && !names.iter().any(|seen| seen == next.text) {
                names.push(next.text.to_string());
            }
        }
    }
    names
}

/// As [`rewrite_builders`], with the struct's own method names known.
///
/// A struct-level `@Builder` method is called like a component — `this.badge('x')` followed by
/// a child block is legal ArkTS — and its name is only in scope inside the struct, so the caller
/// passes it in separately from the file-level builder table.
pub(crate) fn rewrite_builders_with_locals(
    source: &str,
    builder_names: &[String],
    locals: &[String],
) -> String {
    let source = &super::arkui::rewrite_chain_blocks(source);
    rewrite_builders_with_shifts(source, builder_names, locals).0
}

/// As [`rewrite_builders_with_locals`], reporting where the rewrite pushed the text right.
///
/// Each entry is `(offset in the rewritten text, bytes added)`. The rewrite inserts the callback
/// the parser needs (`Foo() { … }` becomes `Foo(() => { … })`), and a position measured on its
/// output is that much too far right wherever the insertion precedes it on the same line — the
/// source's own column is what a `{ page, line, col }` object carries.
pub(crate) fn rewrite_builders_with_shifts(
    source: &str,
    builder_names: &[String],
    locals: &[String],
) -> (String, Vec<(usize, usize)>) {
    // Property chains whose trailing block the parser rejects; see `ets::arkui`.
    let source = &super::arkui::rewrite_chain_blocks(source);
    let mut takes_children: HashSet<&str> = HashSet::new();
    for name in crate::build::ets_compile::builtin_component_names() {
        takes_children.insert(name.as_str());
    }
    for name in builder_names.iter().chain(locals.iter()) {
        takes_children.insert(name.as_str());
    }
    // A keyword followed by `(…) { … }` is a statement, never a component construction.
    for keyword in [
        "if", "for", "while", "switch", "catch", "with", "function", "return", "else",
    ] {
        takes_children.remove(keyword);
    }

    let tokens = tokenize(source);
    // A candidate name written at class-body level is a method *declaration*
    // (`build() { … }`), not a construction; the same shape inside a body is a call.
    let class_bodies = class_body_ranges(source, &tokens);
    let depth_at = brace_depths(&tokens);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Ident || !takes_children.contains(token.text) {
            continue;
        }
        // A member call (`obj.Text(…)`) is not a component construction.
        if index > 0 && tokens[index - 1].is_punct('.') {
            continue;
        }
        // A declaration names a function or a class, not a construction: `function badge(…) {`
        // and `class Badge {` have the same shape as a call with a child block.
        if index > 0
            && tokens[index - 1].kind == Kind::Ident
            && matches!(tokens[index - 1].text, "function" | "class")
        {
            continue;
        }
        let inside_declaration = class_bodies.iter().any(|(start, end, depth)| {
            token.start > *start && token.start < *end && depth_at[index] == *depth + 1
        });
        if inside_declaration {
            continue;
        }
        // The argument list follows the name. A comment between the two does not break the
        // call, so it is stepped over rather than read as the argument list.
        let Some(open) = next_code_token(&tokens, index + 1) else {
            continue;
        };
        if !tokens[open].is_punct('(') {
            continue;
        }
        let Some(close_at) = matching_delimiter(source, tokens[open].start) else {
            continue;
        };
        // The delimiter search reports a byte offset; the `)` token starts exactly there.
        let Some(close) = tokens[open..]
            .iter()
            .position(|t| t.start == close_at)
            .map(|offset| open + offset)
        else {
            continue;
        };
        // The child block follows the argument list. Comments may sit in between — ArkTS
        // routinely puts one there (`}) // 子组件多行布局`, the block on the next line) — so
        // the same rule applies: skip comments, then demand the `{`. Reading the literal next
        // token instead made the comment look like the block, and the component was silently
        // left in its illegal ArkTS shape.
        let Some(block) = next_code_token(&tokens, close + 1) else {
            continue;
        };
        // Anything but a comment in between means the call is over and the block belongs to
        // something else: `Foo(a) bar {` is not a component construction.
        if !tokens[block].is_punct('{') {
            continue;
        }
        let Some(block_end) = matching_delimiter(source, tokens[block].start) else {
            continue;
        };
        // `Foo()` loses its empty argument list and gains the callback; `Foo(a, b)` keeps its
        // arguments and gains one more.
        let open_start = tokens[open].start;
        let close_start = tokens[close].start;
        if close == open + 1 {
            edits.push((open_start + 1, close_start + 1, "() =>".to_string()));
        } else {
            edits.push((close_start, close_start + 1, ", () =>".to_string()));
        }
        edits.push((block_end + 1, block_end + 1, ")".to_string()));
    }
    crate::build::ets_assemble::apply_replacements_tracked(source, &edits)
}

/// The index of the first token at or after `from` that is not a comment.
///
/// The child-block rewrite has to look past comments, never treat one as syntax: a comment is
/// not a `{`, so a positional lookup that stops on it concludes the call has no child block
/// and leaves the source unparseable.
fn next_code_token(tokens: &[crate::build::lex::Token<'_>], from: usize) -> Option<usize> {
    (from..tokens.len()).find(|&index| tokens[index].kind != Kind::Comment)
}

/// The byte ranges of every `class { … }` body, with the depth its members sit at.
fn class_body_ranges(
    source: &str,
    tokens: &[crate::build::lex::Token<'_>],
) -> Vec<(usize, usize, i32)> {
    let depths = brace_depths(tokens);
    let mut ranges = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Ident || token.text != "class" {
            continue;
        }
        let Some(open) = tokens
            .iter()
            .enumerate()
            .skip(index + 1)
            .find(|(_, t)| t.is_punct('{'))
        else {
            continue;
        };
        let Some(end) = crate::build::lex::matching_delimiter(source, open.1.start) else {
            continue;
        };
        ranges.push((open.1.start, end, depths[open.0]));
    }
    ranges
}

/// The brace depth each token sits at, before the token itself is counted.
fn brace_depths(tokens: &[crate::build::lex::Token<'_>]) -> Vec<i32> {
    let mut depths = Vec::with_capacity(tokens.len());
    let mut depth = 0i32;
    for token in tokens {
        if token.is_punct('}') {
            depth -= 1;
        }
        depths.push(depth);
        if token.is_punct('{') {
            depth += 1;
        }
    }
    depths
}
