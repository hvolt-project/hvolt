//! L1 — recovered error regions.
//!
//! A PEG parser has no place to insert an `ERROR` node from the outside: one
//! failed alternative and `RuleGuard::drop` truncates the event buffer back to
//! the entry point, so a failed parse produces **no tree at all** and
//! `finish()` panics on the empty buffer (`TYPED-AST-DESIGN` §2.1). S6 therefore
//! puts recovery *in the grammar*: `error_statement` is the last alternative of
//! the `statement`, `class_body` and `object_type` choices, so it only runs when
//! every real rule has failed, and it eats a run of tokens that the grammar
//! cannot place, stopping at the synchronisation set `;` / `}` / `|}`.
//!
//! Three consequences this module is built on:
//!
//! * **An error region is ordinary syntax.** `ERROR_STATEMENT` is a normal node
//!   kind, in the tree at its source position, holding `_ERROR_TOK` tokens that
//!   carry the original bytes. `root.text()` is still the input, byte for byte —
//!   losslessness does not depend on the parse being correct.
//! * **It never appears where a real rule succeeded.** The recovery branch is
//!   ordered last and PEG backtracks cleanly, so a file that parsed before S6
//!   parses to the same tree and contains zero `ERROR_STATEMENT` nodes (measured
//!   over the 1729 parseable fixtures: identical structure hashes, 0 errors).
//! * **It is not trivia and not meaning.** Navigation must *see* it (so a caller
//!   can skip the damaged statement) but nothing may build an AST node out of it
//!   (`TYPED-AST-DESIGN` §2.4: `ets2aim` skips a statement whose subtree holds
//!   an error).
//!
//! ```text
//! return\nx                 → RETURN_STATEMENT ("return") + EXPRESSION_STATEMENT ("x")
//! let x = ;                 → VARIABLE_DECLARATION + ERROR_STATEMENT ("")   ← `;` is the sync point
//! class A { void }          → CLASS_DECLARATION whose body holds ERROR_STATEMENT ("void")
//! ```

#![allow(dead_code)]

use rowan::TextRange;

use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};

/// One recovered region: the run of source text that no grammar rule accepted.
///
/// Wraps the `ERROR_STATEMENT` node. The node is at its real position in the
/// tree, so [`ErrorNode::range`] is enough for a diagnostic to point at it.
#[derive(Debug, Clone)]
pub struct ErrorNode {
    node: SyntaxNode,
}

impl ErrorNode {
    pub(crate) fn new(node: SyntaxNode) -> ErrorNode {
        debug_assert_eq!(node.kind(), SyntaxKind::ERROR_STATEMENT);
        ErrorNode { node }
    }

    /// The source range that was skipped.
    pub fn range(&self) -> TextRange {
        self.node.text_range()
    }

    /// The skipped source text, verbatim.
    pub fn text(&self) -> String {
        self.node.text().to_string()
    }

    /// How many bytes were skipped — the one number a scorer wants.
    pub fn len(&self) -> usize {
        u32::from(self.range().end()) as usize - u32::from(self.range().start()) as usize
    }

    /// `true` when nothing was skipped (`len() == 0`). Should not happen: the
    /// grammar's `+( … )` guarantees at least one `_ERROR_TOK`.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The `_ERROR_TOK` tokens — one per character the grammar could not place.
    ///
    /// Not quite [`ErrorNode::text`]: whitespace and comments *between* two
    /// skipped characters are trivia (a nested `TRIVIA` node), and the recovery
    /// rule keeps them so that the source stays byte-identical inside the
    /// region too. So the concatenation is the region's text minus that trivia;
    /// ask [`ErrorNode::text`] for the exact bytes.
    pub fn tokens(&self) -> impl Iterator<Item = SyntaxToken> + '_ {
        self.node
            .children_with_tokens()
            .filter_map(|child| child.into_token())
            .filter(|token| token.kind() == SyntaxKind::_ERROR_TOK)
    }

    pub(crate) fn from_node(node: &SyntaxNode) -> ErrorNode {
        ErrorNode::new(node.clone())
    }
}

/// Every recovered region under `root`, in source order (pre-order, which is
/// also document order for non-overlapping nodes).
pub(crate) fn errors_in(root: &SyntaxNode) -> Vec<ErrorNode> {
    root.descendants()
        .filter(|node| node.kind() == SyntaxKind::ERROR_STATEMENT)
        .map(ErrorNode::new)
        .collect()
}

/// Is this the kind of a recovered region?
pub(crate) fn is_error_node(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::ERROR_STATEMENT
}
