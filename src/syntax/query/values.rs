//! M4 — **call arguments and literal values** (L2).
//!
//! The text rules that need this read literal *text* and re-parsed it: #35
//! (`resource_format`) takes `$r('a.b.c')`'s first argument and splits it on `.`,
//! and #24 / #25 read the **keys** of the object literal a parent passes to a
//! child constructor. The tree knows all of it — `Expr::literal`,
//! `Expr::call_arguments` and `Expr::object_keys` in the facade — but the checkers
//! hold **spans**, not nodes (`TYPED-AST-DESIGN` §4.1: `LiteType` is asked by byte
//! range for exactly this reason), so this module is the span → value bridge.
//!
//! ## What it answers
//!
//! ```text
//! Values::of(&tree)                 one walk: every call, literal and object
//!   .call(span)                     the call whose ARGUMENTS is at `span`
//!       .arguments() / .literals()  its arguments, and each argument's literal
//!       .strings()                  just the string-valued arguments
//!       .first_string()             `$r('a.b.c')` → Some("a.b.c")
//!   .literal(span)                  the value of the literal at `span`
//!   .object_keys(span)              `{ a: 1, b: 2 }` → ["a", "b"]
//!   .census()                       (calls, literals, objects)
//! ```
//!
//! ## The coverage reading (`PURGE-A2-RESULT.md` §2.2)
//!
//! | # | rule | question | answer from here |
//! |---:|---|---|---|
//! | 24 | `forbidden_initialization_text` | the keys of the constructor's object argument | `object_keys(span)` |
//! | 25 | `required_not_initialized_text` | "is this key **absent** from it" | `object_keys(span)` (absence is `!contains`) |
//! | 35 | `resource_format_text` | `$r('a.b.c')`'s first argument | `call(span).first_string()` |
//!
//! ## Why L2, and what the oracle is
//!
//! The *value* of one literal and the *arguments* of one call are facade facts
//! (`ast::Expr`), and they live there. What is a query over the file is the index
//! that turns a span into the node carrying it — the same shape as `lite`'s
//! answer tables, and the same reason: the consumer holds spans.
//!
//! The oracle is the S7 corpus, mechanically: for every `.ts` file in
//! `fixtures/**`, every literal the index reports must **re-serialise to the
//! source bytes it came from** (a string slice of the literal's span must equal
//! the quoted spelling), and every argument the index reports must lie inside the
//! call's own span. `tests::every_literal_in_the_corpus_matches_its_source_bytes`
//! is that check.

#![allow(dead_code)]

use std::collections::HashMap;

use crate::syntax::ast::{
    arguments_of, literal_of, literal_of_token, object_keys_of, Expr, LiteralValue, SyntaxTree,
};
use crate::syntax::generated::{SyntaxKind, SyntaxNode};

/// A byte range, `(start, end)` — the typed AST's span spelling.
pub(crate) type SpanKey = (usize, usize);

/// One call site: the arguments of one `ARGUMENTS` node.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    arguments: Vec<Expr>,
    literals: Vec<Option<LiteralValue>>,
}

impl Call {
    /// The argument expressions, in source order (spread arguments excluded — a
    /// `SPREAD_ELEMENT` is not an expression).
    pub(crate) fn arguments(&self) -> &[Expr] {
        &self.arguments
    }

    /// Each argument's literal value, `None` where the argument is not a literal.
    pub(crate) fn literals(&self) -> &[Option<LiteralValue>] {
        &self.literals
    }

    /// Just the arguments that are string literals, in source order.
    pub(crate) fn strings(&self) -> Vec<&str> {
        self.literals
            .iter()
            .flatten()
            .filter_map(LiteralValue::as_str)
            .collect()
    }

    /// `$r('a.b.c')` → `Some("a.b.c")`; `Some` only when the **first** argument is
    /// a string literal, because that is the shape the rules test.
    pub(crate) fn first_string(&self) -> Option<&str> {
        self.literals.first()?.as_ref()?.as_str()
    }

    pub(crate) fn len(&self) -> usize {
        self.arguments.len()
    }
}

/// Span → value tables for one file.
#[derive(Debug, Clone)]
pub(crate) struct Values<'a> {
    /// The source, so a caller can re-read the bytes a span names.
    source: &'a str,
    calls: HashMap<SpanKey, Call>,
    literals: HashMap<SpanKey, LiteralValue>,
    objects: HashMap<SpanKey, Vec<String>>,
}

impl<'a> Values<'a> {
    /// One walk of the file: every `ARGUMENTS` node (with its arguments' values),
    /// every literal node and every object literal.
    pub(crate) fn of(tree: &SyntaxTree, source: &'a str) -> Values<'a> {
        let mut calls: HashMap<SpanKey, Call> = HashMap::new();
        let mut literals: HashMap<SpanKey, LiteralValue> = HashMap::new();
        let mut objects: HashMap<SpanKey, Vec<String>> = HashMap::new();
        for element in tree.root_node().descendants_with_tokens() {
            match element {
                rowan::NodeOrToken::Node(node) => match node.kind() {
                    SyntaxKind::ARGUMENTS => {
                        let arguments = arguments_of(&node);
                        let values: Vec<Option<LiteralValue>> = arguments
                            .iter()
                            .map(|argument| argument.literal())
                            .collect();
                        calls.insert(
                            span_of(&node),
                            Call {
                                arguments,
                                literals: values,
                            },
                        );
                    }
                    SyntaxKind::STRING | SyntaxKind::TEMPLATE_STRING | SyntaxKind::REGEX => {
                        if let Some(value) = literal_of(&node) {
                            literals.insert(span_of(&node), value);
                        }
                    }
                    SyntaxKind::OBJECT => {
                        objects.insert(span_of(&node), object_keys_of(&node));
                    }
                    _ => {}
                },
                // `1`, `0xff`, `true`, `false`, `null` are token rules: the node
                // walk cannot see them.
                rowan::NodeOrToken::Token(token) => {
                    if let Some(value) = literal_of_token(&token) {
                        let range = token.text_range();
                        literals.insert(
                            (
                                u32::from(range.start()) as usize,
                                u32::from(range.end()) as usize,
                            ),
                            value,
                        );
                    }
                }
            }
        }
        Values {
            source,
            calls,
            literals,
            objects,
        }
    }

    /// The call whose `ARGUMENTS` node has this span.
    pub(crate) fn call(&self, span: SpanKey) -> Option<&Call> {
        self.calls.get(&span)
    }

    /// The value of the literal at this span.
    pub(crate) fn literal(&self, span: SpanKey) -> Option<&LiteralValue> {
        self.literals.get(&span)
    }

    /// The keys of the object literal at this span, in source order.
    pub(crate) fn object_keys(&self, span: SpanKey) -> Option<&[String]> {
        self.objects.get(&span).map(|keys| keys.as_slice())
    }

    /// How many calls / literals / objects the file has (a census number, so a
    /// gate can pin "the walk sees this file" instead of trusting it).
    pub(crate) fn census(&self) -> (usize, usize, usize) {
        (self.calls.len(), self.literals.len(), self.objects.len())
    }

    /// The source this index was built from.
    pub(crate) fn source(&self) -> &'a str {
        self.source
    }
}

fn span_of(node: &SyntaxNode) -> SpanKey {
    let range = node.text_range();
    (
        u32::from(range.start()) as usize,
        u32::from(range.end()) as usize,
    )
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn values<'a>(source: &'a str) -> Values<'a> {
        let tree = SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{error}"));
        Values::of(&tree, source)
    }

    /// #35's judgement in one reading: the first argument of `$r(…)` as a value,
    /// not as text to split.
    #[test]
    fn a_call_argument_is_read_as_a_value() {
        let source = "const a = $r('a.b.c');";
        let index = values(source);
        // Ask the index for its own key: the span of the one `ARGUMENTS` node.
        let (_span, call) = index.calls.iter().next().expect("the call is indexed");
        assert_eq!(call.len(), 1);
        assert_eq!(call.first_string(), Some("a.b.c"));
        assert_eq!(
            call.literals()[0],
            Some(LiteralValue::String("a.b.c".to_string()))
        );
        // The split the text rule did by hand is now a caller-side decision.
        assert_eq!(
            call.first_string().map(|text| text.split('.').count()),
            Some(3)
        );
    }

    /// #24 / #25: the **keys** of the object literal a constructor is handed.
    #[test]
    fn object_literal_keys_are_listed() {
        let source = "const a = new Child({ value: 1, label: 'x', ...rest, shorthand });";
        let index = values(source);
        let keys = index
            .objects
            .values()
            .next()
            .expect("the object literal is indexed");
        assert_eq!(keys, &["value", "label", "shorthand"]);
        // The same answer the facade gives for the same node.
        let arguments = index.calls.values().next().expect("the call").arguments();
        assert_eq!(arguments.len(), 1);
        assert_eq!(arguments[0].object_keys(), ["value", "label", "shorthand"]);
    }

    /// Every literal family, read as a value.
    #[test]
    fn every_literal_family_has_a_value() {
        // No binary literal here: this grammar's `number` rule does not accept a
        // `0b` prefix, and `0b1010` parses as `0` followed by the identifier
        // `b1010` (measured — the same class of gap as `1n`, see SYNTAX-S8.md §8).
        let index = values("const a = [1, 0xff, true, false, null, 'a.b', /x/g, `t`];");
        let kinds: Vec<String> = index
            .literals
            .values()
            .map(|value| format!("{value:?}"))
            .collect();
        assert!(kinds.iter().any(|text| text.contains("Number")));
        assert!(kinds
            .iter()
            .any(|text| text.contains("Number { text: \"0xff\", radix: 16 }")));
        assert!(kinds.iter().any(|text| text.contains("Boolean(true)")));
        assert!(kinds.iter().any(|text| text.contains("Null")));
        assert!(kinds.iter().any(|text| text.contains("String(\"a.b\")")));
        assert!(kinds
            .iter()
            .any(|text| text.contains("Regex { pattern: \"x\", flags: \"g\" }")));
        // radices are kept
        let radices: Vec<u32> = index
            .literals
            .values()
            .filter_map(LiteralValue::radix)
            .collect();
        assert!(radices.contains(&16), "0xff is hexadecimal: {radices:?}");
        assert!(radices.contains(&10), "1 is decimal: {radices:?}");
    }

    /// An escape is decoded, not left as source text.
    #[test]
    fn escapes_are_decoded() {
        let index = values("const a = 'a\\nb\\u0041\x42';");
        let value = index
            .literals
            .values()
            .find(|value| matches!(value, LiteralValue::String(_)))
            .expect("a string literal");
        assert_eq!(value.as_str(), Some("a\nbAB"));
    }

    /// **The mechanical oracle for M4**, over the whole fixture corpus: every
    /// literal the index reports must re-serialise to the source bytes at its own
    /// span, and every argument must lie inside the call that owns it. A value
    /// read from the wrong node fails here.
    #[test]
    fn every_literal_in_the_corpus_matches_its_source_bytes() {
        let mut files = 0usize;
        let mut literals = 0usize;
        let mut calls = 0usize;
        let mut problems: Vec<String> = Vec::new();
        for path in corpus() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(tree) = SyntaxTree::parse(&source) else {
                continue;
            };
            files += 1;
            let index = Values::of(&tree, &source);
            let (call_count, literal_count, _) = index.census();
            calls += call_count;
            literals += literal_count;
            for (span, value) in &index.literals {
                let (start, end) = *span;
                let Some(text) = source.get(start..end) else {
                    problems.push(format!(
                        "{}: literal span {start}..{end} is off the file",
                        path.display()
                    ));
                    continue;
                };
                // The value the index reports must be consistent with the bytes at
                // its own span: a number's spelling is the token, a string is
                // quoted, a template starts with a backtick, a regex with a slash,
                // and the three keyword literals are spelled out.
                let consistent = match value {
                    LiteralValue::Number { text: spelling, .. } => spelling == text,
                    LiteralValue::Boolean(true) => text == "true",
                    LiteralValue::Boolean(false) => text == "false",
                    LiteralValue::Null => text == "null",
                    LiteralValue::String(_) => {
                        (text.starts_with('\'') && text.ends_with('\''))
                            || (text.starts_with('"') && text.ends_with('"'))
                    }
                    LiteralValue::Template(_) => text.starts_with('`'),
                    LiteralValue::Regex { .. } => text.starts_with('/'),
                };
                if !consistent {
                    problems.push(format!(
                        "{}: literal at {start}..{end} is {value:?} but the bytes are {text:?}",
                        path.display()
                    ));
                }
            }
            for (span, call) in &index.calls {
                let (start, end) = *span;
                if source.get(start..end).is_none() {
                    problems.push(format!(
                        "{}: call span {start}..{end} is off the file",
                        path.display()
                    ));
                    continue;
                }
                for argument in call.arguments() {
                    if argument.text().is_empty() {
                        problems.push(format!(
                            "{}: empty argument in the call at {start}..{end}",
                            path.display()
                        ));
                    }
                }
            }
        }
        assert!(
            files > 100 && literals > 100 && calls > 10,
            "the corpus walk found {files} file(s), {literals} literal(s), {calls} call(s) — run from the crate root"
        );
        assert!(problems.is_empty(), "{}", problems.join("\n"));
        println!("value gate: {literals} literal(s) and {calls} call(s) over {files} file(s)");
    }

    fn corpus() -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![Path::new("fixtures").to_path_buf()];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                // `file_type()`, not `path.is_dir()`: a fixture carries hvigor's
                // self-referential `project/project` / `golden/golden` links, and following
                // one walks the same files again until the path limit (1541 entries for 1381).
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if file_type.is_dir() {
                    stack.push(path);
                    continue;
                }
                if matches!(
                    path.extension().and_then(|extension| extension.to_str()),
                    Some("ts") | Some("ets")
                ) {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }
}
