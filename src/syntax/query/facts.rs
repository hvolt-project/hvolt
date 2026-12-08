//! S7 — the five structural facts of one parsed file, read off the typed AST.
//!
//! This is the project's half of the S7 oracle: `tests/syntax_oracle.rs` (only
//! under `--features syntax`) parses the same source twice — once with
//! `oxc_parser`, once with `crate::syntax` — and compares five **structural**
//! facts, never text:
//!
//! | # | fact | here |
//! |---|---|---|
//! | 1 | statement count | [`Facts::statements`] |
//! | 2 | declaration kinds and their counts | [`Facts::declarations`] |
//! | 3 | identifier names, in source order | [`Facts::identifiers`] |
//! | 4 | literal values and radices | [`Facts::literals`] |
//! | 5 | binary / unary operator sequences | [`Facts::operators`] |
//!
//! Facts 1 and 2 come from the L1 facade ([`Item`], [`ItemKind`]); 5 comes from
//! [`Expr::tree`], the S4 operator-precedence restoration, so the comparison is
//! against a *nested* tree on both sides rather than against the grammar's flat
//! chain. 3 and 4 walk the lexicon directly (name tokens, literal tokens): they
//! are the one job that is about tokens rather than shape, and they belong here
//! rather than in `ast` for that reason.
//!
//! Every field is plain owned data, so the type is usable from an integration
//! test without exposing an L0 type (the facade rule, `src/syntax/mod.rs`).
//!
//! ## Why the strings are canonicalised
//!
//! * numbers are `num:<radix>:<f64 bits>` (or `big:<radix>:<decimal digits>`),
//!   so `1e3`, `1000` and `1000.0` compare equal as *values* while `0x10` and
//!   `16` stay apart by radix — the fact is value **and** radix;
//! * strings are the cooked value (`str:<debug-escaped>`), not the spelling;
//! * an operator skeleton keeps the nesting (`+($,*)` is `a + b * c`) with every
//!   non-operator operand folded to `$`: the fact is the operator sequence, not
//!   the operands.

use crate::syntax::ast::{
    cook_string_body, Expr, ExprTree, Item, ItemKind, PrefixOp, SuffixOp, SyntaxTree,
};
use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};
use rowan::NodeOrToken;

/// The five structural facts of one file. See the module docs for the encoding.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// Fact 1: number of top-level statements (including recovered `ERROR` ones).
    pub statements: usize,
    /// Fact 2: one label per top-level statement, in source order.
    pub declarations: Vec<String>,
    /// Fact 3: every identifier name, in source order.
    pub identifiers: Vec<String>,
    /// Fact 4: every literal, canonicalised, in source order.
    pub literals: Vec<String>,
    /// Fact 5: `(byte offset, restored operator skeleton)` for every expression
    /// whose operator structure is not already inside another one.
    pub operators: Vec<(usize, String)>,
    /// **Not one of the five facts.** The number of S6 recovery regions
    /// (`ERROR_STATEMENT`) the parse needed. Zero on the oxc side by
    /// construction, so a non-zero value here says "the grammar could not place
    /// this file", which is what makes a difference attributable instead of
    /// mysterious.
    pub errors: usize,
}

impl Facts {
    /// Read the five facts off a parsed tree.
    pub fn of(tree: &SyntaxTree) -> Facts {
        let mut facts = Facts::default();
        for item in tree.items() {
            facts.statements += 1;
            facts.declarations.push(statement_label(&item, 0));
        }
        let mut lexicon = Lexicon::default();
        lexicon.walk_tree(tree.root_node());
        facts.identifiers = lexicon.identifiers;
        facts.literals = lexicon.literals;
        collect_operators(tree.root_node(), false, &mut facts.operators);
        facts.operators.sort_by_key(|(start, _)| *start);
        facts.errors = tree.errors().len();
        facts
    }
}

/// Parse `text` and read the five facts. The error is the parse error's text.
pub fn facts_of(text: &str) -> Result<Facts, String> {
    let tree = SyntaxTree::parse(text).map_err(|error| error.to_string())?;
    Ok(Facts::of(&tree))
}

// --------------------------------------------------------------- fact 2

/// One statement's label, in a taxonomy the oxc side can produce too.
///
/// Declarations keep their own name; an `export` / `declare` wrapper is prefixed
/// onto the declaration it carries (`export.class`), because "being exported" is
/// a fact about the item and the oracle should be able to see both halves.
fn statement_label(item: &Item, depth: usize) -> String {
    match item.kind() {
        ItemKind::Import => "import".to_string(),
        ItemKind::Export => match (depth, item.declaration()) {
            (0, Some(inner)) => format!("export.{}", statement_label(&inner, 1)),
            _ => "export".to_string(),
        },
        ItemKind::AmbientDeclaration => match item.declaration() {
            Some(inner) => statement_label(&inner, depth),
            None => "declare".to_string(),
        },
        ItemKind::Class => "class".to_string(),
        ItemKind::Function => "fn".to_string(),
        ItemKind::Interface => "interface".to_string(),
        ItemKind::Enum => "enum".to_string(),
        ItemKind::Namespace => "namespace".to_string(),
        ItemKind::TypeAlias => "type".to_string(),
        // `let` / `const` / `var` and TS 5.2's `using` share a label: the oracle's fact
        // is "a variable declaration", and `oxc`'s `declaration_label` answers "var" for
        // the one `VariableDeclaration` node it builds for all four keywords.
        ItemKind::LexicalDeclaration
        | ItemKind::VariableDeclaration
        | ItemKind::UsingDeclaration => "var".to_string(),
        ItemKind::Error => "error".to_string(),
        // The three ArkTS declaration kinds used to reach the grammar-kind table
        // below through `ItemKind::Statement`, which is where their labels
        // ("component", "arkts-fn", "other") come from. The labels stay exactly
        // as they were: this table is the S7 oracle, and its `RECORDED` diff
        // counts are pinned in `tests/syntax_oracle.rs`, which is outside this
        // batch's write domain — so teaching the facade the kinds must not move
        // a single oracle number.
        ItemKind::ArktsFunction | ItemKind::Component | ItemKind::Struct => {
            statement_kind_label(item).to_string()
        }
        ItemKind::Statement => statement_kind_label(item).to_string(),
    }
}

/// The label for a non-declaration statement, by grammar kind — one arm per
/// statement rule, so a new rule shows up here rather than as a silent `other`.
///
/// `for (x in y)` and `for (x of y)` share one grammar rule and are told apart
/// by the keyword's *kind*, never by its text.
fn statement_kind_label(item: &Item) -> &'static str {
    use SyntaxKind::*;
    if item.raw_node().kind() == FOR_IN_STATEMENT
        && item
            .raw_node()
            .children_with_tokens()
            .any(|child| matches!(child, NodeOrToken::Token(token) if token.kind() == OF_KW))
    {
        return "for-of";
    }
    match item.raw_node().kind() {
        STATEMENT_BLOCK => "block",
        BREAK_STATEMENT => "break",
        CONTINUE_STATEMENT => "continue",
        DEBUGGER_STATEMENT => "debugger",
        DO_STATEMENT => "do-while",
        EMPTY_STATEMENT => "empty",
        EXPRESSION_STATEMENT => "expr",
        FOR_IN_STATEMENT => "for-in",
        FOR_STATEMENT => "for",
        IF_STATEMENT => "if",
        LABELED_STATEMENT => "labeled",
        RETURN_STATEMENT => "return",
        SWITCH_STATEMENT => "switch",
        THROW_STATEMENT => "throw",
        TRY_STATEMENT => "try",
        WHILE_STATEMENT => "while",
        WITH_STATEMENT => "with",
        COMPONENT_DECLARATION => "component",
        ARKTS_FUNCTION_DECLARATION => "arkts-fn",
        BUILDER_STATEMENT => "builder",
        EXTEND_ATTRIBUTE_STATEMENT => "extend-attribute",
        _ => "other",
    }
}

// ------------------------------------------------------------- facts 3, 4

/// The token-level half: names and literals, in source order.
#[derive(Default)]
struct Lexicon {
    identifiers: Vec<String>,
    literals: Vec<String>,
}

impl Lexicon {
    fn walk_tree(&mut self, root: &SyntaxNode) {
        for event in root.descendants_with_tokens() {
            match event {
                NodeOrToken::Token(token) => self.token(&token),
                NodeOrToken::Node(node) => self.node(&node),
            }
        }
    }

    fn node(&mut self, node: &SyntaxNode) {
        // Three of the four literal families are *nodes*, not tokens: `string`
        // is a quote-delimited sequence of fragments and escapes, a template is
        // quasis plus substitutions, a regex is slash + pattern + flags.
        match node.kind() {
            SyntaxKind::STRING => {
                let text = node.text().to_string();
                self.literals.push(string_fact(&text));
            }
            SyntaxKind::TEMPLATE_STRING => self.literals.push(template_fact(node)),
            SyntaxKind::REGEX => self.literals.push(regex_fact(node)),
            _ => {}
        }
    }

    fn token(&mut self, token: &SyntaxToken) {
        let kind = token.kind();
        let text = token.text();
        match kind {
            SyntaxKind::IDENTIFIER
            | SyntaxKind::TYPE_IDENTIFIER
            | SyntaxKind::JSX_IDENTIFIER
            // `_identifier = undefined / identifier`: `undefined` is its own
            // token rule, and it is a name wherever an identifier is wanted.
            | SyntaxKind::UNDEFINED => self.identifiers.push(text.to_owned()),
            // A private name's spelling includes the `#` here and excludes it on
            // the oxc side (`PrivateIdentifier.name`); the *name* is the text
            // after the marker, so that is what the fact records.
            SyntaxKind::PRIVATE_PROPERTY_IDENTIFIER => {
                self.identifiers
                    .push(text.strip_prefix('#').unwrap_or(text).to_owned());
            }
            SyntaxKind::NUMBER => self.literals.push(number_fact(text)),
            SyntaxKind::STRING => self.literals.push(string_fact(text)),
            // `true` and `false` are literals in a **type** position as well:
            // oxc models `type A = true` as a `TSLiteralType` holding a real
            // `BooleanLiteral`, and its visitor counts it (measured — the probe
            // and the raw lists are in `work/migrate-align/FACTS-TYPE-LITERAL.md`
            // §2). `null` is the exception: oxc parses `x: T | null` as the
            // `TSNullKeyword` keyword, which carries no literal value, so the
            // type position is not a literal there while the value position is.
            SyntaxKind::TRUE => self.literals.push("true".to_owned()),
            SyntaxKind::FALSE => self.literals.push("false".to_owned()),
            SyntaxKind::NULL => {
                if !in_literal_type(token) {
                    self.literals.push("null".to_owned());
                }
            }
            _ => {
                // `shorthand_property_identifier = identifier / _reserved_identifier`:
                // the shorthand `{ type }` names its property with a *keyword*
                // token, and it is a name all the same.
                if in_shorthand_name_slot(token) {
                    self.identifiers.push(text.to_owned());
                }
            }
        }
    }
}

fn in_shorthand_name_slot(token: &SyntaxToken) -> bool {
    let Some(parent) = token.parent() else {
        return false;
    };
    matches!(
        parent.kind(),
        SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER
            | SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER_PATTERN
    )
}

/// Is this token the literal of a `literal_type` — a `true` / `false` / `null`
/// used in **type** position (`type A = null`, `let x: T | null = null`)?
///
/// `literal_type` is the one rule that lets these three spell a type, and it
/// names its literal through a silent rule, so the token's parent *is* the
/// `LITERAL_TYPE` node. That makes the test exact rather than a guess:
/// `typeof f(null)` puts `PRIMARY_EXPRESSION` between the token and the type
/// query, so a value-position literal inside a type stays a literal, which is
/// what oxc counts too.
fn in_literal_type(token: &SyntaxToken) -> bool {
    token
        .parent()
        .is_some_and(|parent| matches!(parent.kind(), SyntaxKind::LITERAL_TYPE))
}

/// Fact 4 for a number: `num:<radix>:<bits>` or `big:<radix>:<base-10 digits>`.
///
/// The radix comes from the spelling's prefix (`0x` / `0b` / `0o`, else 10) and
/// the value from parsing it — an integer literal written `0x10` and one written
/// `16` therefore differ in radix and agree in value, which is exactly the fact.
fn number_fact(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| *c != '_').collect();
    let (digits, big) = match cleaned.strip_suffix('n') {
        Some(digits) => (digits.to_owned(), true),
        None => (cleaned, false),
    };
    let lower = digits.to_ascii_lowercase();
    let (radix, body) = if let Some(body) = lower.strip_prefix("0x") {
        (16u32, body)
    } else if let Some(body) = lower.strip_prefix("0b") {
        (2, body)
    } else if let Some(body) = lower.strip_prefix("0o") {
        (8, body)
    } else {
        (10, lower.as_str())
    };
    if big {
        // Base-10 digits are what the other side hands back. Anything that fits
        // in a `u128` converts exactly; a bigger non-decimal bigint keeps its
        // digits, which the report names as a limitation rather than guessing.
        let decimal = u128::from_str_radix(body, radix)
            .map(|value| value.to_string())
            .unwrap_or_else(|_| format!("{radix}#{body}"));
        return format!("big:{radix}:{decimal}");
    }
    let value: Option<f64> = match radix {
        16 => u128::from_str_radix(body, 16)
            .ok()
            .map(|value| value as f64),
        2 => u128::from_str_radix(body, 2).ok().map(|value| value as f64),
        8 => u128::from_str_radix(body, 8).ok().map(|value| value as f64),
        _ => body.parse::<f64>().ok(),
    };
    match value {
        Some(value) => format!("num:{radix}:{:016x}", value.to_bits()),
        None => format!("num:{radix}:unparsed({body})"),
    }
}

/// Fact 4 for a string: the cooked value, not the spelling.
fn string_fact(raw: &str) -> String {
    let quote = raw.chars().next();
    let body = match quote {
        Some(quote) if raw.len() >= 2 && raw.ends_with(quote) => {
            &raw[quote.len_utf8()..raw.len() - 1]
        }
        _ => raw,
    };
    format!("str:{:?}", cook_string_body(body))
}

/// Fact 4 for a template string: how many quasis and substitutions it has. The
/// *values* of the quasis are not compared — see `SYNTAX-KNOWN-DIFF.md`.
fn template_fact(node: &SyntaxNode) -> String {
    let substitutions = node
        .children()
        .filter(|child| child.kind() == SyntaxKind::TEMPLATE_SUBSTITUTION)
        .count();
    format!("tmpl:{}:{}", substitutions + 1, substitutions)
}

/// Fact 4 for a regex: the pattern and flags as written, reassembled from the
/// node's own tokens so trivia cannot leak in.
fn regex_fact(node: &SyntaxNode) -> String {
    let mut text = String::new();
    for child in node.children_with_tokens() {
        if let NodeOrToken::Token(token) = child {
            text.push_str(token.text());
        }
    }
    format!("re:{text}")
}

// --------------------------------------------------------------- fact 5

/// Walk the tree and record every operator skeleton that is not already inside
/// another one. `inside` is "an enclosing expression had an operator skeleton",
/// which is what keeps `a + b * c` from reporting the inner `*` twice.
fn collect_operators(node: &SyntaxNode, inside: bool, out: &mut Vec<(usize, String)>) {
    for child in node.children() {
        if child.kind() == SyntaxKind::EXPRESSION {
            let skeleton = match Expr::new(&child) {
                Some(expression) => skeleton(&expression.tree()),
                None => None,
            };
            let is_operator = skeleton.is_some();
            if let Some(skeleton) = skeleton {
                if !inside {
                    let start = u32::from(child.text_range().start()) as usize;
                    out.push((start, skeleton));
                }
            }
            collect_operators(&child, inside || is_operator, out);
        } else {
            collect_operators(&child, inside, out);
        }
    }
}

/// The restored operator skeleton of an expression, or `None` when it holds no
/// operator at all (`$` at the top).
///
/// Suffix nodes are **transparent**: `i++.toString()` and `i++` have the same
/// operator skeleton, because a call or a member access is not an operator and
/// the grammar keeps it in the same chain. An atom — including a parenthesised
/// expression — is `$`: the parens are structure, and the other side keeps them
/// as one node too.
fn skeleton(tree: &ExprTree) -> Option<String> {
    match tree {
        ExprTree::Atom(_) => None,
        ExprTree::Suffix(suffix) => match suffix.operator() {
            SuffixOp::Increment => Some(format!("({})++", operand(suffix.base()))),
            SuffixOp::Decrement => Some(format!("({})--", operand(suffix.base()))),
            // Call / member / subscript / `!` / instantiation: not operators.
            _ => skeleton(suffix.base()),
        },
        ExprTree::Prefix(prefix) => Some(format!(
            "{}({})",
            prefix_symbol(prefix.operator()),
            operand(prefix.operand())
        )),
        ExprTree::Binary(binary) => Some(format!(
            "{}({},{})",
            binary.operator().text(),
            operand(binary.left()),
            operand(binary.right())
        )),
        ExprTree::Assign(assign) => Some(format!(
            "{}({},{})",
            assign.operator().text(),
            operand(assign.left()),
            operand(assign.right())
        )),
        ExprTree::Cast(cast) => Some(format!(
            "{}({})",
            cast.operator().text(),
            operand(cast.operand())
        )),
        ExprTree::Ternary(ternary) => Some(format!(
            "?:({},{},{})",
            operand(ternary.condition()),
            operand(ternary.consequence()),
            operand(ternary.alternative())
        )),
    }
}

/// One operand: its own skeleton when it has one, else `$`.
fn operand(tree: &ExprTree) -> String {
    skeleton(tree).unwrap_or_else(|| "$".to_string())
}

/// The prefix operators' source spelling. `PrefixOp::symbol` is private to
/// `ast::expr`; a label map belongs next to the label, so it lives here.
fn prefix_symbol(op: PrefixOp) -> &'static str {
    match op {
        PrefixOp::Not => "!",
        PrefixOp::BitNot => "~",
        PrefixOp::Neg => "-",
        PrefixOp::Pos => "+",
        PrefixOp::TypeOf => "typeof",
        PrefixOp::Void => "void",
        PrefixOp::Delete => "delete",
        PrefixOp::Await => "await",
        PrefixOp::Yield => "yield",
        // `yield*` is reported as `yield` with a `*` marker so the two forms do
        // not collide with a multiplication.
        PrefixOp::YieldStar => "yield*",
        PrefixOp::TypeAssertion => "<type>",
    }
}
