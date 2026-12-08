//! L0 helper: which `SyntaxKind`s are tokens and which are nodes.
//!
//! `SyntaxKind` has 418 variants and they are two different things: 181 are
//! **token kinds** (`SyntaxToken`s, no generated struct) and 237 are **node
//! kinds** (one generated `decl_ast_node!` struct each). Everything above this
//! layer needs that split — wrapper skipping, `support::child`, the facade's
//! unwrapping, `AST` printing — and it needs it decided by enum variant, not by
//! discriminant.
//!
//! There is a *second* question this module answers, [`SyntaxKind::is_trivia`]:
//! which nodes carry nothing but whitespace and comments. S6 made that a set of
//! two (`TRIVIA` and `_SP`), not one, and navigation must filter both.
//!
//! ## Why this is a table and not a numeric range
//!
//! `rowan-peg` numbers kinds in `.abnf` writing order. The `_` rule — renamed
//! `TRIVIA` by the grammar's `exports [ trivia = _ ]` — sits at
//! `typescript.abnf:299`, between two batches of token rules, so token and node
//! discriminants interleave. Measured on `generated/grammar.rs` after S6:
//!
//! ```text
//! TRIVIA   discriminant 145   node
//! _WS_NL   discriminant 146   token
//! _WS_SP   discriminant 147   token
//! _SP      discriminant 148   node
//! _EMPTY   discriminant 149   token
//! PROGRAM  discriminant 153   node
//! ```
//!
//! The smallest node discriminant is 145 and 36 token kinds have a larger one,
//! so **every** single cutpoint misclassifies at least 32 of the 418 kinds
//! (S5's reading on 415 kinds was 30; S6 added two nodes below the best
//! cutpoint at 153 — `_SP` and `ERROR_STATEMENT` — and one token above it, so
//! the count moves 30 → 31 → 32. Before S5's `_ws` split the same measurement
//! on 405 kinds was 34 at the best cutpoint; S0-S1 §2.5 recorded 35 under the
//! convention that puts the cutpoint on the token side). A range test is not a
//! cheaper spelling of the real rule, it is a different and wrong rule; `tests`
//! pins both facts.
//!
//! ## Where the table comes from
//!
//! The real rule is `rowan-peg`'s own `decl_is_token`
//! (`rowan-peg/src/lib.rs:398-402`): a rule is a token iff its body has exactly
//! one alternative, that alternative exactly one pattern, and that pattern is a
//! `$…` slice. The generator materialises that answer in its output — it emits
//! `decl_ast_node!` for every node rule and emits nothing for token rules — so
//! this table is `enum variants − decl_ast_node! kinds`, lifted mechanically
//! from `generated/grammar.rs`. No variant was chosen by hand; the test
//! `node_set_is_exactly_the_generated_decl_ast_node_set` re-derives the answer
//! from the generated file on every run.
//!
//! ## What this module deliberately does not offer
//!
//! No `From<&str>`, no `PartialEq<&str>`, no name round trip. Deciding syntax
//! shape from token text is what TYPED-AST-DESIGN §1.5 forbids; the enum exists
//! so that decision is a `match` the compiler checks for exhaustiveness. This
//! module answers only two questions — "token or node", and "is this node pure
//! trivia" — both of which are properties of the variant.

// S3's facade is the first consumer. Until it lands, the only callers are the
// tests, so a non-test build would report every item here as dead code.
#![allow(dead_code)]

use super::generated::SyntaxKind;

/// Number of variants in the generated `SyntaxKind` (`generated/grammar.rs`).
pub const SYNTAX_KIND_COUNT: usize = 421;

/// Token kinds — leaf `SyntaxToken`s, no generated struct (`decl_is_token`).
pub const TOKEN_KIND_COUNT: usize = 181;

/// Node kinds — one generated `decl_ast_node!` struct each.
pub const NODE_KIND_COUNT: usize = 240;

// The partition has to be total: there is no third class of kind.
const _: () = assert!(TOKEN_KIND_COUNT + NODE_KIND_COUNT == SYNTAX_KIND_COUNT);

impl SyntaxKind {
    /// Is this variant a token kind (a leaf) rather than a node kind?
    ///
    /// The 181 arms are the mechanically derived token set; the discriminant is
    /// never consulted, and neither is any text.
    pub const fn is_token(self) -> bool {
        matches!(
            self,
            SyntaxKind::DOLLAR_DOLLAR
                | SyntaxKind::STRUCT_KW
                | SyntaxKind::EXPORT_KW
                | SyntaxKind::STAR
                | SyntaxKind::DEFAULT_KW
                | SyntaxKind::TYPE_KW
                | SyntaxKind::EQ
                | SyntaxKind::AS_KW
                | SyntaxKind::NAMESPACE_KW
                | SyntaxKind::L_CURLY
                | SyntaxKind::COMMA
                | SyntaxKind::R_CURLY
                | SyntaxKind::TYPEOF_KW
                | SyntaxKind::IMPORT_KW
                | SyntaxKind::FROM_KW
                | SyntaxKind::WITH_KW
                | SyntaxKind::ASSERT_KW
                | SyntaxKind::VAR_KW
                | SyntaxKind::LET_KW
                | SyntaxKind::CONST_KW
                | SyntaxKind::BANG
                | SyntaxKind::ELSE_KW
                | SyntaxKind::IF_KW
                | SyntaxKind::SWITCH_KW
                | SyntaxKind::FOR_KW
                | SyntaxKind::L_PAREN
                | SyntaxKind::SEMICOLON
                | SyntaxKind::R_PAREN
                | SyntaxKind::AWAIT_KW
                | SyntaxKind::IN_KW
                | SyntaxKind::OF_KW
                | SyntaxKind::WHILE_KW
                | SyntaxKind::DO_KW
                | SyntaxKind::TRY_KW
                | SyntaxKind::BREAK_KW
                | SyntaxKind::CONTINUE_KW
                | SyntaxKind::DEBUGGER_KW
                | SyntaxKind::RETURN_KW
                | SyntaxKind::THROW_KW
                | SyntaxKind::COLON
                | SyntaxKind::CASE_KW
                | SyntaxKind::CATCH_KW
                | SyntaxKind::FINALLY_KW
                | SyntaxKind::YIELD_KW
                | SyntaxKind::L_BRACK
                | SyntaxKind::R_BRACK
                | SyntaxKind::R_ANGLE
                | SyntaxKind::DOT
                | SyntaxKind::L_ANGLE_SLASH
                | SyntaxKind::SLASH_R_ANGLE
                | SyntaxKind::DOUBLE_QUOTE
                | SyntaxKind::SINGLE_QUOTE
                | SyntaxKind::CLASS_KW
                | SyntaxKind::ASYNC_KW
                | SyntaxKind::FUNCTION_KW
                | SyntaxKind::FAT_ARROW
                | SyntaxKind::QUESTION_DOT
                | SyntaxKind::NEW_KW
                | SyntaxKind::USING_KW
                | SyntaxKind::PLUSEQ
                | SyntaxKind::MINUSEQ
                | SyntaxKind::STAREQ
                | SyntaxKind::SLASHEQ
                | SyntaxKind::PERCENTEQ
                | SyntaxKind::CARETEQ
                | SyntaxKind::AMPEQ
                | SyntaxKind::PIPEEQ
                | SyntaxKind::SHREQ
                | SyntaxKind::USHREQ
                | SyntaxKind::SHLEQ
                | SyntaxKind::STAR2EQ
                | SyntaxKind::AMP2EQ
                | SyntaxKind::PIPE2EQ
                | SyntaxKind::QUESTION2EQ
                | SyntaxKind::DOT3
                | SyntaxKind::QUESTION
                | SyntaxKind::AMP2
                | SyntaxKind::PIPE2
                | SyntaxKind::SHR
                | SyntaxKind::USHR
                | SyntaxKind::SHL
                | SyntaxKind::AMP
                | SyntaxKind::CARET
                | SyntaxKind::PIPE
                | SyntaxKind::PLUS
                | SyntaxKind::MINUS
                | SyntaxKind::SLASH
                | SyntaxKind::PERCENT
                | SyntaxKind::STAR2
                | SyntaxKind::L_ANGLE
                | SyntaxKind::LTEQ
                | SyntaxKind::EQ2
                | SyntaxKind::EQ3
                | SyntaxKind::NEQ
                | SyntaxKind::NEQ2
                | SyntaxKind::GTEQ
                | SyntaxKind::QUESTION2
                | SyntaxKind::INSTANCEOF_KW
                | SyntaxKind::TILDE
                | SyntaxKind::VOID_KW
                | SyntaxKind::DELETE_KW
                | SyntaxKind::PLUS_PLUS
                | SyntaxKind::MINUS_MINUS
                | SyntaxKind::BACK_QUOTE
                | SyntaxKind::DOLLAR_L_CURLY
                | SyntaxKind::TARGET_KW
                | SyntaxKind::META_KW
                | SyntaxKind::AT
                | SyntaxKind::STATIC_KW
                | SyntaxKind::READONLY_KW
                | SyntaxKind::GET_KW
                | SyntaxKind::SET_KW
                | SyntaxKind::DECLARE_KW
                | SyntaxKind::PUBLIC_KW
                | SyntaxKind::PRIVATE_KW
                | SyntaxKind::PROTECTED_KW
                | SyntaxKind::OVERRIDE_KW
                | SyntaxKind::MODULE_KW
                | SyntaxKind::ANY_KW
                | SyntaxKind::NUMBER_KW
                | SyntaxKind::BOOLEAN_KW
                | SyntaxKind::STRING_KW
                | SyntaxKind::SYMBOL_KW
                | SyntaxKind::OBJECT_KW
                | SyntaxKind::ABSTRACT_KW
                | SyntaxKind::ACCESSOR_KW
                | SyntaxKind::SATISFIES_KW
                | SyntaxKind::REQUIRE_KW
                | SyntaxKind::EXTENDS_KW
                | SyntaxKind::IMPLEMENTS_KW
                | SyntaxKind::GLOBAL_KW
                | SyntaxKind::INTERFACE_KW
                | SyntaxKind::ENUM_KW
                | SyntaxKind::MINUS_QUESTION_COLON
                | SyntaxKind::PLUS_QUESTION_COLON
                | SyntaxKind::QUESTION_COLON
                | SyntaxKind::ASSERTS_KW
                | SyntaxKind::INFER_KW
                | SyntaxKind::IS_KW
                | SyntaxKind::KEYOF_KW
                | SyntaxKind::UNIQUE_KW
                | SyntaxKind::UNKNOWN_KW
                | SyntaxKind::NEVER_KW
                | SyntaxKind::L_CURLY_PIPE
                | SyntaxKind::PIPE_R_CURLY
                | SyntaxKind::_WS_NL
                | SyntaxKind::_WS_SP
                | SyntaxKind::_EMPTY
                | SyntaxKind::_TEMPLATE_CHARS
                | SyntaxKind::HTML_COMMENT
                | SyntaxKind::JSX_TEXT
                | SyntaxKind::HASH_BANG_LINE
                | SyntaxKind::IMPORT
                | SyntaxKind::EMPTY_STATEMENT
                | SyntaxKind::HTML_CHARACTER_REFERENCE
                | SyntaxKind::JSX_IDENTIFIER
                | SyntaxKind::UNESCAPED_DOUBLE_JSX_STRING_FRAGMENT
                | SyntaxKind::UNESCAPED_SINGLE_JSX_STRING_FRAGMENT
                | SyntaxKind::OPTIONAL_CHAIN
                | SyntaxKind::UNESCAPED_DOUBLE_STRING_FRAGMENT
                | SyntaxKind::UNESCAPED_SINGLE_STRING_FRAGMENT
                | SyntaxKind::ESCAPE_SEQUENCE
                | SyntaxKind::COMMENT
                | SyntaxKind::REGEX_PATTERN
                | SyntaxKind::REGEX_FLAGS
                | SyntaxKind::NUMBER
                | SyntaxKind::IDENTIFIER
                | SyntaxKind::PRIVATE_PROPERTY_IDENTIFIER
                | SyntaxKind::THIS
                | SyntaxKind::SUPER
                | SyntaxKind::TRUE
                | SyntaxKind::FALSE
                | SyntaxKind::NULL
                | SyntaxKind::UNDEFINED
                | SyntaxKind::OVERRIDE_MODIFIER
                | SyntaxKind::EXISTENTIAL_TYPE
                | SyntaxKind::TYPE_IDENTIFIER
                | SyntaxKind::TOK_00
                | SyntaxKind::_IDC
                | SyntaxKind::_TEMPLATE_CHARS1
                | SyntaxKind::_ERROR_TOK
        )
    }

    /// Is this variant a node kind? The complement of [`Self::is_token`].
    pub const fn is_node(self) -> bool {
        !self.is_token()
    }

    /// Is this node one of the two **trivia** kinds — a node whose whole content
    /// is whitespace and comments, and which therefore never takes part in the
    /// shape of a construct?
    ///
    /// There are two, and the reason is ASI: `_` (`TRIVIA`) matches whitespace
    /// *including* line terminators, while `_sp` matches whitespace and comments
    /// *excluding* them (S6). ECMAScript's `[no LineTerminator here]` positions
    /// need the second, so a tree can hold either — and navigation that filters
    /// one but not the other drops a `return` statement's expression or sees a
    /// phantom operand in an expression chain.
    ///
    /// `_EMPTY` is *not* trivia: it is a token rule (a zero-width `$` slice), not
    /// a node, and it is grammar plumbing rather than source text.
    pub const fn is_trivia(self) -> bool {
        matches!(self, SyntaxKind::TRIVIA | SyntaxKind::_SP)
    }
}

/// Query form of [`SyntaxKind::is_token`], for call sites that prefer a function.
pub const fn is_token(kind: SyntaxKind) -> bool {
    kind.is_token()
}

/// Query form of [`SyntaxKind::is_node`], for call sites that prefer a function.
pub const fn is_node(kind: SyntaxKind) -> bool {
    kind.is_node()
}

/// Query form of [`SyntaxKind::is_trivia`], for call sites that prefer a function.
pub const fn is_trivia(kind: SyntaxKind) -> bool {
    kind.is_trivia()
}
