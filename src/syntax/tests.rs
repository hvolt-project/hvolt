//! S2 gates: the token / node split, and "no string-shaped kind checks".
//!
//! These run only with `--features syntax`, because `src/syntax` is not compiled
//! otherwise. They are the executable form of the S2 criteria in
//! `TYPED-AST-DESIGN.md` §4.2: 181 / 240 / 421, `TRIVIA` a node, a table that
//! matches the generator's own answer, and zero kind-versus-string comparisons.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::ast::{
    atom_of_node, AtomKind, Expr, ExprTailKind, ItemKind, StatementShape, SyntaxTree,
};
use super::generated::SyntaxKind;
use super::kind::{
    is_node, is_token, is_trivia, NODE_KIND_COUNT, SYNTAX_KIND_COUNT, TOKEN_KIND_COUNT,
};

/// Every variant in discriminant order — literally the `(0..421)` of the S2
/// criterion, rebuilt through the generated `From<rowan::SyntaxKind>`, whose
/// `assert!` also rejects a discriminant past the last variant.
fn all_kinds() -> impl Iterator<Item = SyntaxKind> {
    (0..SYNTAX_KIND_COUNT as u16).map(|n| SyntaxKind::from(::rowan::SyntaxKind(n)))
}

#[test]
fn token_and_node_counts_are_181_and_240_of_421() {
    let kinds: Vec<SyntaxKind> = all_kinds().collect();

    assert_eq!(kinds.len(), SYNTAX_KIND_COUNT);
    assert_eq!(SYNTAX_KIND_COUNT, 421);
    assert_eq!(TOKEN_KIND_COUNT, 181);
    assert_eq!(NODE_KIND_COUNT, 240);

    // The discriminants are 0..420 with no hole, so `(0..421)` really does
    // cover the enum. This is also what makes `mem::transmute` in the generated
    // `From<rowan::SyntaxKind>` sound.
    for (discriminant, kind) in kinds.iter().enumerate() {
        assert_eq!(*kind as u16 as usize, discriminant);
    }
    assert_eq!(
        SyntaxKind::MAPPED_TYPE as usize + 1,
        SYNTAX_KIND_COUNT,
        "last variant pins the variant count"
    );

    let tokens = kinds.iter().filter(|kind| is_token(**kind)).count();
    let nodes = kinds.iter().filter(|kind| is_node(**kind)).count();
    assert_eq!(tokens, TOKEN_KIND_COUNT);
    assert_eq!(nodes, NODE_KIND_COUNT);
    assert_eq!(
        tokens + nodes,
        kinds.len(),
        "token/node must partition the enum"
    );

    // Exactly one of the two answers for every variant.
    for kind in &kinds {
        assert_ne!(is_token(*kind), is_node(*kind), "{kind:?}");
    }
}

#[test]
fn trivia_is_a_node_although_its_discriminant_lies_inside_the_token_range() {
    assert!(SyntaxKind::TRIVIA.is_node());
    assert!(!SyntaxKind::TRIVIA.is_token());

    // The boundary case that rules out a range test: `TRIVIA` is a node whose
    // discriminant is *smaller* than the largest token discriminant, so no
    // cutpoint can sort both classes.
    let largest_token_discriminant = all_kinds()
        .filter(|kind| kind.is_token())
        .map(|kind| kind as u16)
        .max()
        .expect("the enum has token kinds");
    assert!((SyntaxKind::TRIVIA as u16) < largest_token_discriminant);

    // The mirror case: `_`-prefixed like the `_` rule behind `TRIVIA`, but these
    // are tokens. A name-prefix rule would be wrong too.
    // `_ws` retired in S5: the whitespace pair carries the same `_`-prefix.
    assert!(SyntaxKind::_WS_NL.is_token());
    assert!(SyntaxKind::_WS_SP.is_token());
    assert!(SyntaxKind::_EMPTY.is_token());
    // S6's recovery token: `_`-prefixed *and* a token.
    assert!(SyntaxKind::_ERROR_TOK.is_token());
    // ... while its node neighbour is a node that is nonetheless **not** trivia:
    // an error region is real syntax (the source text that did not fit the
    // grammar), so it must survive navigation rather than be filtered away.
    assert!(SyntaxKind::ERROR_STATEMENT.is_node());
    assert!(!SyntaxKind::ERROR_STATEMENT.is_trivia());
}

/// S6's `_SP` is `_`-prefixed like `_WS_NL` / `_WS_SP` / `_EMPTY`, but it is a
/// **node** — the no-line-terminator trivia. So the name prefix fails in the
/// other direction as well, and `is_trivia` has to name both kinds explicitly.
#[test]
fn the_second_trivia_kind_is_a_node_and_is_trivia_with_the_first() {
    assert!(SyntaxKind::_SP.is_node());
    assert!(!SyntaxKind::_SP.is_token());
    assert!((SyntaxKind::_SP as u16) < SYNTAX_KIND_COUNT as u16);

    assert!(SyntaxKind::TRIVIA.is_trivia());
    assert!(SyntaxKind::_SP.is_trivia());
    assert!(is_trivia(SyntaxKind::_SP));

    // Neither of the two lookalikes is trivia: `_EMPTY` is a token rule
    // (grammar plumbing), `_SEMICOLON` is a node that carries a `;`.
    assert!(!is_trivia(SyntaxKind::_EMPTY));
    assert!(!is_trivia(SyntaxKind::_SEMICOLON));
    assert!(!is_trivia(SyntaxKind::EXPRESSION));
    // Every trivia kind is a node, so no token kind is trivia.
    for kind in all_kinds() {
        if kind.is_trivia() {
            assert!(kind.is_node(), "{kind:?}");
        }
    }
}

#[test]
fn no_single_discriminant_cutpoint_separates_tokens_from_nodes() {
    let kinds: Vec<SyntaxKind> = all_kinds().collect();
    let mut fewest_wrong = usize::MAX;
    for cut in 0..=SYNTAX_KIND_COUNT as u16 {
        // The strongest possible range rule: "token iff discriminant < cut".
        let wrong = kinds
            .iter()
            .filter(|kind| ((**kind as u16) < cut) != kind.is_token())
            .count();
        fewest_wrong = fewest_wrong.min(wrong);
    }
    // Measured after S6: the best cutpoint still misclassifies 32 kinds. The print
    // keeps the reading on record for later batches that add kinds.
    println!("fewest_wrong = {fewest_wrong} of {SYNTAX_KIND_COUNT}");
    assert!(
        fewest_wrong > 0,
        "a pure range rule would have worked, so kind.rs should not need a table"
    );
}

#[test]
fn node_set_is_exactly_the_generated_decl_ast_node_set() {
    // `rowan-peg` emits `decl_ast_node!(<Struct>, <KIND>, …)` for every rule its
    // own `decl_is_token` says is *not* a token. That set is the ground truth
    // this table has to reproduce; reading it out of the generated file means
    // the table cannot silently drift from the grammar.
    const GRAMMAR: &str = include_str!("generated/grammar.rs");

    let mut declared: BTreeSet<&str> = BTreeSet::new();
    for line in GRAMMAR.lines() {
        let Some(rest) = line.strip_prefix("decl_ast_node!(") else {
            continue;
        };
        let mut fields = rest.split(',');
        let _struct_name = fields.next();
        let Some(kind) = fields.next() else {
            continue;
        };
        declared.insert(kind.trim());
    }
    assert_eq!(
        declared.len(),
        NODE_KIND_COUNT,
        "one decl_ast_node! per node kind"
    );

    let from_table: BTreeSet<String> = all_kinds()
        .filter(|kind| kind.is_node())
        .map(|kind| format!("{kind:?}"))
        .collect();
    assert_eq!(from_table.len(), declared.len());
    let declared: BTreeSet<String> = declared.into_iter().map(str::to_owned).collect();
    assert_eq!(
        from_table, declared,
        "kind.rs drifted from generated/grammar.rs"
    );
}

#[test]
fn no_syntax_code_compares_a_kind_against_a_string_literal() {
    // S2's CI gate, as a test. The needle is assembled at run time so that this
    // file does not match itself; whitespace is squashed, so a spaced-out
    // spelling is caught as well as the tight one.
    let needle = ["kind", "()", "==", "\""].concat();
    let root: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("syntax");
    let mut files = Vec::new();
    rust_sources(&root, &mut files);
    assert!(
        files.len() > 3,
        "expected to walk src/syntax, saw {files:?}"
    );

    let mut hits = Vec::new();
    for file in &files {
        let text = fs::read_to_string(file).expect("read a Rust source file");
        for (index, line) in text.lines().enumerate() {
            let squashed: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            if squashed.contains(&needle) {
                hits.push(format!("{}:{}: {}", file.display(), index + 1, line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "kinds must be compared as enum variants, not as text:\n{}",
        hits.join("\n")
    );
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src/syntax") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

// ------------------------------------------------------------------ G24 gates
//
// `new_expression` took its callee as `primary_expression` alone, so a member
// chain -- `new worker.Worker('...')`, the census's `R:expr_new_suffix` bucket
// (`ETS2AIM-SKIP-CENSUS2.md` §11) -- came out as `(new worker).Worker('...')`:
// the `NEW_EXPRESSION` node held the head identifier and every `.name` / `(...)`
// after it landed on the outer `expression` suffix chain. The rule now runs the
// same suffix loop `expression` uses (`grammar/typescript.abnf`'s
// `new_expression`, TS `MemberExpression : ... | new MemberExpression
// Arguments`), with the argument list still `new`'s own. These three gates pin
// the three shapes: plain, member chain, and a call written *after* the
// argument list.

/// The single expression of a single expression statement, with its suffix chain.
fn g24_expression(source: &str) -> Expr {
    let tree = SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}"));
    assert!(
        tree.errors().is_empty(),
        "{source:?}: recovery regions {:?}",
        tree.errors()
    );
    let items: Vec<_> = tree.items().collect();
    assert_eq!(items.len(), 1, "{source:?} is not one item");
    match items[0]
        .statement_shape()
        .unwrap_or_else(|| panic!("{source:?} is not a statement"))
    {
        StatementShape::Expression(statement) => statement
            .expression()
            .unwrap_or_else(|| panic!("{source:?} is not one expression")),
        other => panic!("{source:?}: expected an expression statement, got {other:?}"),
    }
}

/// The `new` leaf at the head of `expression`, classified the way any other
/// operand is ([`atom_of_node`] is the door the corpus gates use).
fn g24_new_atom(expression: &Expr, source: &str) -> super::ast::Atom {
    let head = expression
        .head()
        .unwrap_or_else(|| panic!("{source:?}: no head"));
    let atom = atom_of_node(head.raw()).unwrap_or_else(|| panic!("{source:?}: head is not a leaf"));
    assert_eq!(atom.kind(), Some(AtomKind::New), "{source:?}");
    atom
}

#[test]
fn g24_a_new_expression_reads_a_member_chain_callee() {
    // Before the fix every case here asked `new` for `a` and left `.b` / `.C` /
    // `(...)` as three outer tails, so `tails().is_empty()` failed.
    for (source, construction, arguments) in [
        ("new a.b.C();", "new a.b.C()", 0usize),
        (
            "new worker.Worker('entry/src/main/ets/workers/task.js');",
            "new worker.Worker('entry/src/main/ets/workers/task.js')",
            1,
        ),
        ("new a.b.C(1, 2);", "new a.b.C(1, 2)", 2),
        ("new ns.Klass<string>();", "new ns.Klass<string>()", 0),
    ] {
        let expression = g24_expression(source);
        let tails: Vec<ExprTailKind> = expression.tails().iter().map(|tail| tail.kind()).collect();
        assert!(
            tails.is_empty(),
            "{source:?}: the member chain must be the callee, {tails:?} left on the suffix chain"
        );
        let atom = g24_new_atom(&expression, source);
        let parts = atom.new_parts().expect("a new answers its payload");
        assert_eq!(
            parts.text(),
            construction,
            "{source:?}: `new` must cover its whole callee"
        );
        assert_eq!(
            parts.arguments().len(),
            arguments,
            "{source:?}: the argument list stays `new`'s own"
        );
        assert!(parts.has_arguments(), "{source:?}");
    }
}

#[test]
fn g24_a_plain_new_is_one_leaf_and_keeps_its_arguments() {
    // The control: `new Foo()` parsed correctly before the fix and must not
    // move. `new Foo` (no list at all) is the `has_arguments` bit.
    for (source, callee, arguments, has_arguments) in [
        ("new Foo();", "Foo", 0usize, true),
        ("new Foo(1, 2);", "Foo", 2, true),
        ("new Foo;", "Foo", 0, false),
        ("new Map<string, string>([]);", "Map", 1, true),
    ] {
        let expression = g24_expression(source);
        assert!(
            expression.tails().is_empty(),
            "{source:?}: a plain `new` is one leaf"
        );
        let atom = g24_new_atom(&expression, source);
        let parts = atom.new_parts().expect("a new answers its payload");
        assert_eq!(
            parts.callee().expect("a callee").text(),
            callee,
            "{source:?}"
        );
        assert_eq!(parts.arguments().len(), arguments, "{source:?}");
        assert_eq!(parts.has_arguments(), has_arguments, "{source:?}");
        assert_eq!(
            parts.text(),
            source.trim_end_matches(';'),
            "{source:?}: the leaf's text is the whole construction"
        );
    }
}

#[test]
fn g24_a_call_after_the_argument_list_is_a_suffix_not_a_callee() {
    // The reverse direction of the same rule: `new Foo().bar()` writes its
    // argument list *before* `.bar()`, so `new` must stop at `)` and `.bar()` /
    // `.d(1)` stay on the outer suffix chain. A greedy callee loop that ate
    // `.bar` would turn `()` into `bar`'s argument list and lose this.
    for (source, construction, tails) in [
        (
            "new Foo().bar();",
            "new Foo()",
            &[ExprTailKind::Member, ExprTailKind::Call][..],
        ),
        (
            "new a.b.C().d(1);",
            "new a.b.C()",
            &[ExprTailKind::Member, ExprTailKind::Call][..],
        ),
        (
            "new a.b.C(1).d;",
            "new a.b.C(1)",
            &[ExprTailKind::Member][..],
        ),
    ] {
        let expression = g24_expression(source);
        let atom = g24_new_atom(&expression, source);
        let parts = atom.new_parts().expect("a new answers its payload");
        assert_eq!(
            parts.text(),
            construction,
            "{source:?}: `new` stops at its own argument list"
        );
        assert!(parts.has_arguments(), "{source:?}");
        let kinds: Vec<ExprTailKind> = expression.tails().iter().map(|tail| tail.kind()).collect();
        assert_eq!(kinds, tails, "{source:?}");
    }
}

// --------------------------------------------------------- using declaration

/// The items of `source`, parsed without recovery regions.
fn using_items(source: &str) -> Vec<super::ast::Item> {
    let tree = SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}"));
    assert!(
        tree.errors().is_empty(),
        "{source:?}: recovery regions {:?}",
        tree.errors()
    );
    let items: Vec<_> = tree.items().collect();
    assert!(!items.is_empty(), "{source:?} has no items");
    items
}

/// TS 5.2 explicit resource management: `using x = y();` is **one**
/// declaration, not `using;` + `x = y();`.
///
/// Before `using_declaration` existed, `using_kw` was a token no production
/// named and `using` matched `identifier` like any word, so the source came out
/// as two statements and the declaration was gone. Cases: one declarator, a
/// comma list, a typed declarator, and the same declaration inside a block
/// (`statement_block` reaches it through the same `statement` production).
#[test]
fn using_a_using_declaration_is_one_declaration_statement() {
    for (source, names) in [
        ("using x = y();", &["x"][..]),
        ("using a = open(), b = open();", &["a", "b"][..]),
        ("using r: Disposable = open();", &["r"][..]),
    ] {
        let items = using_items(source);
        assert_eq!(items.len(), 1, "{source:?} is not one declaration");
        assert_eq!(items[0].debug_name(), "USING_DECLARATION", "{source:?}");
        assert_eq!(
            items[0].text(),
            source,
            "{source:?}: the declaration's bytes"
        );
        // The binding list is read off the declarators themselves: `Item::name`
        // answers `declared_name` for a node kind it does not classify, and a
        // `using` declaration's names live inside `VARIABLE_DECLARATOR` children.
        let declared: Vec<String> = items[0]
            .declarators()
            .filter_map(|declarator| declarator.name())
            .collect();
        assert_eq!(
            declared,
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>(),
            "{source:?}: the binding list"
        );
    }

    // Inside a block: `SyntaxTree::items` is the top-level list, so the walk is
    // `statement_items` (function declaration + the using declaration).
    let source = "function f() {\n\tusing x = y();\n}\n";
    let tree = SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}"));
    assert!(tree.errors().is_empty(), "{:?}", tree.errors());
    let statements = tree.statement_items();
    let using: Vec<_> = statements
        .iter()
        .filter(|item| item.debug_name() == "USING_DECLARATION")
        .collect();
    assert_eq!(using.len(), 1, "{source:?}: {:?}", statements.len());
    assert_eq!(using[0].text(), "using x = y();", "{source:?}");
}

/// The ambiguity half of the same rule: `using` is **not** a reserved word and
/// the rule must fail back to an expression wherever the token after `using`
/// cannot start a binding, or where a line terminator separates them
/// (TypeScript's `[no LineTerminator here]`, written `_sp`).
///
/// This is the control gate: every case here parsed the same way before the
/// rule existed, and the point is that adding the rule did not move them.
#[test]
fn using_an_identifier_named_using_is_not_a_declaration() {
    for source in [
        "using = 1;",
        "using(x);",
        "using.member;",
        "using;",
        "using++;",
    ] {
        let items = using_items(source);
        assert_eq!(items.len(), 1, "{source:?}");
        assert!(
            matches!(
                items[0].statement_shape(),
                Some(StatementShape::Expression(_))
            ),
            "{source:?}: {:?}",
            items[0].statement_shape()
        );
        assert_eq!(items[0].text(), source, "{source:?}");
        assert_ne!(items[0].debug_name(), "USING_DECLARATION", "{source:?}");
    }

    // `[no LineTerminator here]`: a line break after `using` keeps the two
    // statements it always was (`using` expression statement + assignment).
    let items = using_items("using\nx = y();");
    assert_eq!(items.len(), 2, "a line break must not join a binding");
    assert_eq!(items[0].text(), "using");
    assert_eq!(items[1].text(), "x = y();");
    assert!(items
        .iter()
        .all(|item| item.debug_name() != "USING_DECLARATION"));

    // A binding may still be named `using`; the token is contextual.
    let items = using_items("let using = 1;");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind(), ItemKind::LexicalDeclaration);
    assert_eq!(items[0].name().as_deref(), Some("using"));
}
