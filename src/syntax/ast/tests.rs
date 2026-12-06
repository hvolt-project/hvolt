//! S3 gates: the facade's unwrapping and its navigation, measured.
//!
//! These mirror the S3 criteria in `TYPED-AST-DESIGN.md` §4.2:
//!
//! 1. `let x = 1;` reaches its `VariableDeclarator` in **two** accessor calls
//!    (`items()`, then `declarators()`); the L0 path is four;
//! 2. the identifier `x` is one call from the declarator;
//! 3. all ten `TYPE-FAMILY-REPORT.md` A.1–A.10 inputs walk the facade without
//!    a panic, each with its accessor chain and node types printed;
//! 4. `tree.text()` equals the input byte for byte (lossless);
//! 5. the transparency rule stops exactly where punctuation or a second child
//!    starts — the wrapper set is derived from the tree, not asserted by hand;
//! 6. five real `.ets` files walk their top level to concrete node kinds.
//!
//! Run with `cargo test --features syntax --lib -- --nocapture` to see the
//! printed chains; the assertions are the gate, the prints are the evidence.

use std::path::{Path, PathBuf};

use super::ty::{TyForm, TyTailKind};
use super::*;

const LET_X: &str = "let x = 1;";

fn parse(text: &str) -> SyntaxTree {
    SyntaxTree::parse(text).unwrap_or_else(|error| panic!("{text:?}: {error}"))
}

// ------------------------------------------------------------------ criterion 1

#[test]
fn declarator_is_two_calls_from_the_tree_and_was_four_in_l0() {
    let tree = parse(LET_X);

    // L0 spelling, for the record: this is what the generated accessors force.
    //   program.statements()            -> Statement        (1)
    //   .declaration()                  -> Declaration      (2)
    //   .lexical_declaration()          -> LexicalDeclaration (3)
    //   .variable_declarators()         -> VariableDeclarator (4)
    // Hop count in the facade:
    let item = tree.items().next().expect("one item"); // hop 1
    let declarator = item.declarators().next().expect("one declarator"); // hop 2

    assert_eq!(item.debug_name(), "LEXICAL_DECLARATION");
    assert_eq!(declarator.debug_name(), "VARIABLE_DECLARATOR");
    assert_eq!(declarator.name().as_deref(), Some("x"));

    // The one-hop shortcut, for callers that only want declarations.
    let direct = tree.declarators().next().expect("one declarator");
    assert_eq!(direct.name().as_deref(), Some("x"));
}

#[test]
fn the_declared_identifier_is_one_call() {
    let tree = parse(LET_X);
    let declarator = tree.declarators().next().expect("one declarator");
    // One call, whatever the grammar's `IDENTIFIER` token sits under.
    assert_eq!(declarator.name().as_deref(), Some("x"));
}

#[test]
fn a_multi_declarator_let_yields_all_of_them_in_order() {
    let tree = parse("let a = 1, b = 2, c;");
    let names: Vec<String> = tree
        .declarators()
        .map(|declarator| declarator.name().unwrap_or_default())
        .collect();
    assert_eq!(names, ["a", "b", "c"]);
}

// ------------------------------------------------------------------ criterion 3/4

/// The ten inputs of `TYPE-FAMILY-REPORT.md` appendix A, verbatim.
const APPENDIX_A: [&str; 10] = [
    "let a: string | number;",
    "type X = A extends B ? C : D;",
    "let b: string[];",
    "type T = keyof K;",
    "let c: typeof obj;",
    "let d: Map<string, number>;",
    "let g: Map<string, Array<number>>;",
    "type Y = K[\"a\"];",
    "let e: Array<Array<string>>;",
    "let f: (a: string) => number;",
];

fn ty_of(input: &str) -> Ty {
    let tree = parse(input);
    let item = tree.items().next().expect("one item");
    if let Some(ty) = item.type_alias_type() {
        return ty;
    }
    item.declarator()
        .and_then(|declarator| declarator.type_annotation())
        .unwrap_or_else(|| panic!("{input:?} has no type annotation"))
}

/// The printed form of one `Ty`: head form, name, arguments, tails.
fn describe(ty: &Ty) -> String {
    let form = format!("{:?}", ty.form());
    let name = ty.name().unwrap_or_else(|| "-".to_owned());
    let arguments: Vec<String> = ty
        .type_arguments()
        .iter()
        .map(|argument| {
            format!(
                "{:?} {}",
                argument.form(),
                argument.name().unwrap_or_default()
            )
        })
        .collect();
    let tails: Vec<String> = ty
        .tails()
        .iter()
        .map(|tail| format!("{:?}", tail.kind()))
        .collect();
    format!(
        "TYPE({form} name={name} args=[{}] tails=[{}])",
        arguments.join(", "),
        tails.join(", ")
    )
}

#[test]
fn appendix_a_ten_inputs_walk_the_facade() {
    for input in APPENDIX_A {
        let tree = parse(input);
        let item = tree.items().next().expect("one item");
        let ty = ty_of(input);
        println!(
            "{input}\n    items()[0] = {} name={:?}\n    -> {}",
            item.debug_name(),
            item.name(),
            describe(&ty)
        );
        // Criterion 4: lossless, on the same walk.
        assert_eq!(tree.text(), input, "lossless round trip");
        // Criterion 3: every one of the ten reaches a real Ty node.
        assert_eq!(ty.debug_name(), "TYPE");
    }
}

#[test]
fn appendix_a_type_facts_are_what_the_report_recorded() {
    // A.1 / A.3 — predefined heads and chain tails.
    let a1 = ty_of(APPENDIX_A[0]);
    assert_eq!(a1.form(), TyForm::Predefined);
    assert_eq!(a1.name().as_deref(), Some("string"));
    assert_eq!(a1.tails().len(), 1);
    assert_eq!(a1.tails()[0].kind(), TyTailKind::Union);
    let members: Vec<String> = a1
        .members()
        .iter()
        .map(|member| member.name().unwrap_or_default())
        .collect();
    assert_eq!(members, ["string", "number"]);

    let a2 = ty_of(APPENDIX_A[1]);
    assert_eq!(a2.form(), TyForm::Identifier);
    assert_eq!(a2.name().as_deref(), Some("A"));
    assert_eq!(a2.tails()[0].kind(), TyTailKind::Conditional);

    let a3 = ty_of(APPENDIX_A[2]);
    assert_eq!(a3.name().as_deref(), Some("string"));
    assert_eq!(a3.tails()[0].kind(), TyTailKind::Array);

    // A.4 / A.5 — `keyof` and `typeof` carry a name through one wrapper.
    let a4 = ty_of(APPENDIX_A[3]);
    assert_eq!(a4.form(), TyForm::Keyof);
    assert_eq!(a4.name().as_deref(), Some("K"));
    let a5 = ty_of(APPENDIX_A[4]);
    assert_eq!(a5.form(), TyForm::TypeQuery);
    assert_eq!(a5.name().as_deref(), Some("obj"));

    // A.6 / A.7 / A.9 — the four-hop `Map<string, number>` case, one call each.
    let a6 = ty_of(APPENDIX_A[5]);
    assert_eq!(a6.form(), TyForm::Generic);
    assert_eq!(a6.name().as_deref(), Some("Map"));
    let arguments: Vec<String> = a6
        .type_arguments()
        .iter()
        .map(|argument| argument.name().unwrap_or_default())
        .collect();
    assert_eq!(arguments, ["string", "number"]);

    let a7 = ty_of(APPENDIX_A[6]);
    assert_eq!(a7.name().as_deref(), Some("Map"));
    let nested = a7.type_arguments();
    assert_eq!(nested.len(), 2);
    assert_eq!(nested[1].name().as_deref(), Some("Array"));
    assert_eq!(
        nested[1]
            .type_arguments()
            .first()
            .and_then(|argument| argument.name()),
        Some("number".to_owned())
    );

    // A.8 — a lookup tail.
    let a8 = ty_of(APPENDIX_A[7]);
    assert_eq!(a8.name().as_deref(), Some("K"));
    assert_eq!(a8.tails()[0].kind(), TyTailKind::Lookup);

    // A.9 — `Array<Array<string>>`.
    let a9 = ty_of(APPENDIX_A[8]);
    assert_eq!(a9.name().as_deref(), Some("Array"));
    assert_eq!(
        a9.type_arguments()
            .first()
            .and_then(|argument| argument.name()),
        Some("Array".to_owned())
    );

    // A.10 — a function type has no name but two contained types.
    let a10 = ty_of(APPENDIX_A[9]);
    assert_eq!(a10.form(), TyForm::Function);
    assert_eq!(a10.name(), None);
    let contained: Vec<String> = a10
        .contained()
        .iter()
        .map(|ty| ty.name().unwrap_or_default())
        .collect();
    assert_eq!(contained, ["string", "number"]);
}

// ------------------------------------------------------------------ criterion 3 (panics)

#[test]
fn navigation_never_panics_on_any_appendix_a_walk() {
    // Every accessor a consumer would call, called on every node of every tree.
    for input in APPENDIX_A {
        let tree = parse(input);
        for item in tree.items() {
            let _ = item.kind();
            let _ = item.name();
            let _ = item.type_alias_type();
            let _ = item.declaration();
            let _ = item.block_items();
            for declarator in item.declarators() {
                let _ = declarator.name();
                let _ = declarator.type_annotation();
                if let Some(initializer) = declarator.initializer() {
                    let _ = initializer.identifier();
                    let _ = initializer.atom_text();
                    let _ = initializer.tails();
                }
            }
            for member in item.members() {
                let _ = member.name();
                let _ = member.type_annotation();
            }
        }
    }
}

#[test]
fn the_l0_layers_navigation_removes_are_still_in_the_tree() {
    // The unwrapping claim is about the *facade*, not about the tree: the four
    // layers are still there, and this test prints the before picture the
    // report's hop table refers to.
    let tree = parse(LET_X);
    let dump = tree.dump();
    for layer in [
        "PROGRAM",
        "STATEMENT",
        "DECLARATION",
        "LEXICAL_DECLARATION",
        "VARIABLE_DECLARATOR",
    ] {
        assert!(dump.contains(layer), "tree lost {layer}");
    }
    println!("{dump}");
}

// ------------------------------------------------------------------ wrapper rule

#[test]
fn wrappers_do_not_survive_navigation() {
    let tree =
        parse("export class A {}\nclass B {}\nconst c = 1;\nif (c) { let d = 2; }\n{ e(); }");

    let items: Vec<Item> = tree.items().collect();
    assert_eq!(items.len(), 5);
    for item in &items {
        let name = item.debug_name();
        assert_ne!(name, "STATEMENT", "a STATEMENT survived navigation");
        assert_ne!(name, "DECLARATION", "a DECLARATION survived navigation");
        assert_ne!(name, "TRIVIA", "trivia survived navigation");
    }
    assert_eq!(items[0].kind(), ItemKind::Export);
    // `export` is kept as a fact, then unwrapped in one call.
    assert_eq!(
        items[0]
            .declaration()
            .expect("export statement carries a declaration")
            .debug_name(),
        "CLASS_DECLARATION"
    );
    assert_eq!(items[1].kind(), ItemKind::Class);
    assert_eq!(items[1].name().as_deref(), Some("B"));
    assert_eq!(items[2].kind(), ItemKind::LexicalDeclaration);
    assert_eq!(items[2].name().as_deref(), Some("c"));
    assert_eq!(items[3].kind(), ItemKind::Statement);
    assert_eq!(items[4].kind(), ItemKind::Statement);

    // A block's contents are items too, and they are unwrapped the same way.
    let inner: Vec<String> = items[3]
        .block_items()
        .map(|item| item.debug_name())
        .collect();
    assert_eq!(inner, ["LEXICAL_DECLARATION"]);
}

#[test]
fn transparency_rule_is_derived_from_the_tree_not_from_a_kind_list() {
    // The rule is: exactly one structural child, zero structural tokens.
    // Assert it *stops* where meaning starts, on a tree that contains one of
    // each trap.
    let tree = parse("let x: Map<string, number | void> = (1 + 2) * 3;");

    fn stop_node(tree: &SyntaxTree, kind: &str) -> bool {
        tree.root
            .descendants()
            .filter(|node| super::kind_name(node.kind()) == kind)
            .all(|node| super::transparent_child(&node).is_none())
    }

    // Punctuation or a keyword: the wrapper carries meaning, so it is kept.
    for kind in [
        "TYPE_ANNOTATION",
        "_INITIALIZER",
        "_SEMICOLON",
        "LEXICAL_DECLARATION",
        "PARENTHESIZED_EXPRESSION",
    ] {
        assert!(stop_node(&tree, kind), "{kind} must not be transparent");
    }
    // Two node children: `Name<Args>` is two facts, not one.
    assert!(
        stop_node(&tree, "GENERIC_TYPE"),
        "GENERIC_TYPE is two children"
    );
    // An expression with tails is the chain itself.
    assert!(
        stop_node(&tree, "EXPRESSION"),
        "EXPRESSION with tails must stay whole"
    );

    // And it *does* look through the pure shape wrappers.
    fn looks_through(tree: &SyntaxTree, kind: &str) -> bool {
        let mut found = false;
        for node in tree.root.descendants() {
            if super::kind_name(node.kind()) == kind {
                found = true;
                if super::transparent_child(&node).is_none() {
                    return false;
                }
            }
        }
        found
    }
    assert!(looks_through(&tree, "_TYPE_HEAD"));
    assert!(looks_through(&tree, "_EXPR_HEAD"));
    assert!(looks_through(&tree, "_TYPE_TAIL"));
}

#[test]
fn alias_wrappers_are_split() {
    // `_number` sits inside `UNARY_EXPRESSION_ALIAS` for a signed literal; the
    // head must be the concrete atom, never the alias.
    let tree = parse("let n = -1;");
    let expression = tree
        .declarators()
        .next()
        .and_then(|declarator| declarator.initializer())
        .expect("initializer");
    let head = expression.head().expect("head");
    println!("-1 head = {} text={:?}", head.debug_name(), head.text());
    assert_ne!(head.debug_name(), "UNARY_EXPRESSION_ALIAS");
}

#[test]
fn expression_chain_is_head_plus_split_tails() {
    let tree = parse("let v = a.b(c)[0];");
    let expression = tree
        .declarators()
        .next()
        .and_then(|declarator| declarator.initializer())
        .expect("initializer");
    assert_eq!(expression.identifier().as_deref(), Some("a"));
    let tails = expression.tails();
    let kinds: Vec<String> = tails
        .iter()
        .map(|tail| format!("{:?}", tail.kind()))
        .collect();
    println!("a.b(c)[0] tails = {kinds:?}");
    // Every tail is a concrete node, never `_EXPR_TAIL`.
    for tail in &tails {
        assert_ne!(tail.node().debug_name(), "_EXPR_TAIL");
    }
    assert!(!tails.is_empty());
}

// ------------------------------------------------------------------ real .ets

/// Five real `.ets` files from the repository's fixtures, as they are on disk.
const REAL_ETS: [&str; 5] = [
    "fixtures/create-new-config/project/src/common/entity/Constants.ets",
    "fixtures/declare-interface-merge/project/src/lib/shape.ets",
    "fixtures/arkts-ns-statements/project/src/lib/helper.ets",
    "fixtures/import-circular/project/src/lib/helper.ets",
    "fixtures/import-default-as/project/src/lib/helper.ets",
];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn five_real_ets_files_walk_to_concrete_top_level_nodes() {
    for relative in REAL_ETS {
        let path = manifest_dir().join(relative);
        assert!(
            Path::new(&path).is_file(),
            "missing fixture {}",
            path.display()
        );
        let text = std::fs::read_to_string(&path).expect("read fixture");
        let tree =
            SyntaxTree::parse(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()));

        // Lossless on a real file, not just on the ten snippets.
        assert_eq!(tree.text(), text, "{} is not lossless", path.display());
        assert_eq!(tree.root_kind(), "PROGRAM");

        let items: Vec<Item> = tree.items().collect();
        assert!(!items.is_empty(), "{} has no items", path.display());

        println!("{}", relative);
        for item in &items {
            let inner = match item.declaration() {
                Some(declaration) => format!(" -> {}", declaration.debug_name()),
                None => String::new(),
            };
            println!(
                "    {:?} {}{} name={:?}",
                item.kind(),
                item.debug_name(),
                inner,
                item.name()
            );
            assert_ne!(item.debug_name(), "STATEMENT");
            assert_ne!(item.debug_name(), "DECLARATION");
            // A concrete node, not the root wrapped once.
            assert_ne!(item.debug_name(), "PROGRAM");
        }
    }
}

#[test]
fn interface_members_are_reachable_without_the_body_wrappers() {
    let tree = parse("interface Shape { width: number; readonly id?: string; }");
    let item = tree.items().next().expect("one item");
    assert_eq!(item.kind(), ItemKind::Interface);
    assert_eq!(item.name().as_deref(), Some("Shape"));

    let members: Vec<(String, Option<String>)> = item
        .members()
        .map(|member| {
            (
                member.name().unwrap_or_default(),
                member.type_annotation().and_then(|ty| ty.name()),
            )
        })
        .collect();
    println!("interface members = {members:?}");
    assert_eq!(
        members,
        [
            ("width".to_owned(), Some("number".to_owned())),
            ("id".to_owned(), Some("string".to_owned())),
        ]
    );
}

// ==========================================================================
// S4 gates: the restored tree
// ==========================================================================
//
// The S4 criteria in `TYPED-AST-DESIGN.md` §4.2, measured:
//
// 1. the precedence table is the grammar's, not a second copy of it;
// 2. `a + b * c` → `+(a, *(b, c))`;
// 3. `a - b - c` → `-(-(a, b), c)` (left);
// 4. `a = b = c` → `=(a, =(b, c))` (right);
// 5. `a ?? b ?? c` and `??` vs `?:` per the grammar's declared precedence;
// 6. `A | B | C` and `A | B & C` on the type side;
// 7. `2 ** 3 ** 2` → `**(2, **(3, 2))` (right);
// 8. the postfix chain folds before any binary operator;
// 9. what a prefix operator swallowed is hoisted back out;
// 10. operand conservation: restoring neither invents nor drops an atom;
// 11. five real `.ets` files restore their complex expressions;
// 12. every parsable `.ets` under `fixtures/` restores without a panic.
//
// Run `cargo test --features syntax --lib syntax::ast::tests:: -- --nocapture`
// for the printed ladders and trees; the assertions are the gate, the prints
// are the evidence the S4 report quotes.

use super::prec::{self, Assoc};

fn expr_of(input: &str) -> Expr {
    parse(input)
        .declarators()
        .find_map(|declarator| declarator.initializer())
        .unwrap_or_else(|| panic!("{input:?} has no initializer"))
}

/// The restored shape of one initializer, as the report prints it.
fn restored(input: &str) -> String {
    expr_of(input).tree().to_string()
}

fn ty_tree_text(input: &str) -> String {
    ty_of(input).tree().to_string()
}

// --------------------------------------------------- criterion 1: the table

#[test]
fn the_precedence_table_is_the_grammar_ladders() {
    // Nothing here is hand-written into the facade: `prec.rs` is generated from
    // `tree-sitter-typescript.grammar.json`'s `precedences` ladders, and the
    // literals come from the ABNF token rules. This test reads the generated
    // table back and checks the order it encodes.
    println!(
        "binary rows = {}, assignment rows = {}, type rows = {}, ternary rank = {}, conditional rank = {}",
        prec::BINARY.len(),
        prec::ASSIGN.len(),
        prec::TYPE.len(),
        prec::TERNARY_RANK,
        prec::CONDITIONAL_RANK
    );
    let mut rows: Vec<&prec::BinaryRow> = prec::BINARY.iter().collect();
    rows.sort_by_key(|row| row.rank);
    for row in &rows {
        println!(
            "  rank {:>2}  ops {:<12} {:?}  ({} — {:?})",
            row.rank,
            row.literal,
            row.op,
            match row.assoc {
                Assoc::Left => "left",
                Assoc::Right => "right",
            },
            row.kind
        );
    }

    assert_eq!(
        prec::BINARY.len(),
        25,
        "every binary_expression alternative"
    );
    assert_eq!(prec::ASSIGN.len(), 16, "= plus the fifteen augmented forms");
    assert_eq!(prec::TYPE.len(), 2, "union and intersection");

    // The ranks present, ascending. 9 is `binary_compare`, which the grammar's
    // ladder reserves but no operator uses (checked below).
    let ranks: Vec<u8> = {
        let mut ranks: Vec<u8> = rows.iter().map(|row| row.rank).collect();
        ranks.dedup();
        ranks
    };
    assert_eq!(ranks, [5, 6, 7, 8, 10, 11, 12, 13, 14, 15, 16, 17]);

    // The ECMAScript ladder, as a *check* on the JSON, not as its source.
    let order = |op: BinaryOp| op.rank();
    assert!(order(BinaryOp::Exp) < order(BinaryOp::Mul));
    assert!(order(BinaryOp::Mul) < order(BinaryOp::Add));
    assert!(order(BinaryOp::Add) < order(BinaryOp::Shl));
    assert!(order(BinaryOp::Shl) < order(BinaryOp::Lt));
    assert!(order(BinaryOp::Lt) < order(BinaryOp::Eq));
    assert!(order(BinaryOp::Eq) < order(BinaryOp::BitAnd));
    assert!(order(BinaryOp::BitAnd) < order(BinaryOp::BitXor));
    assert!(order(BinaryOp::BitXor) < order(BinaryOp::BitOr));
    assert!(order(BinaryOp::BitOr) < order(BinaryOp::LogicalAnd));
    assert!(order(BinaryOp::LogicalAnd) < order(BinaryOp::LogicalOr));
    assert!(order(BinaryOp::LogicalOr) < order(BinaryOp::Nullish));

    // Associativity is the `PREC_*` wrapper the grammar's alternative sits in.
    assert_eq!(BinaryOp::Exp.assoc(), Assoc::Right, "** is PREC_RIGHT");
    assert_eq!(BinaryOp::Nullish.assoc(), Assoc::Left, "?? is PREC_LEFT");
    assert_eq!(BinaryOp::Add.assoc(), Assoc::Left);
    assert_eq!(prec::TERNARY_ASSOC, Assoc::Right, "?: is PREC_RIGHT");
    assert_eq!(
        TypeOp::Intersection.rank(),
        0,
        "intersection is ladder entry 0"
    );
    assert_eq!(TypeOp::Union.rank(), 1, "union is ladder entry 1");
    assert_eq!(prec::CONDITIONAL_RANK, 2, "conditional is ladder entry 2");

    // Every row's token kind is the one the grammar gives that literal: parse
    // `a <op> b` and the restored root operator must be the row.
    for row in prec::BINARY {
        let input = format!("let v = a {} b;", row.literal);
        let tree = expr_of(&input);
        let binary = tree.binary().unwrap_or_else(|| {
            panic!(
                "{} did not restore to a binary: {}",
                row.literal,
                expr_of(&input).text()
            )
        });
        assert_eq!(
            binary.operator(),
            row.op,
            "{} restored to {:?}",
            row.literal,
            binary.operator()
        );
    }
    // The same for assignment: `a <op> b`.
    for row in prec::ASSIGN {
        let input = format!("let v = a {} b;", row.literal);
        let tree = expr_of(&input).tree();
        match tree {
            ExprTree::Assign(assign) => assert_eq!(assign.operator(), row.op, "{}", row.literal),
            other => panic!("{} did not restore to an assignment: {other}", row.literal),
        }
    }
}

// ------------------------------------------- criteria 2/3/4/5/7: associativity

#[test]
fn add_of_a_and_mul_of_b_and_c() {
    let expression = expr_of("let v = a + b * c;");
    // The access chain a consumer walks: one call each, no chain in sight.
    let tree = expression.tree();
    let sum = tree.binary().expect("the root is a binary");
    println!("a + b * c  =>  {tree}");
    println!(
        "  binary() -> op={:?} rank={} left={} right={}",
        sum.operator(),
        sum.rank(),
        sum.left(),
        sum.right()
    );
    let product = sum.right().binary().expect("right is a binary");
    println!(
        "  .right().binary() -> op={:?} rank={} left={} right={}",
        product.operator(),
        product.rank(),
        product.left(),
        product.right()
    );

    assert_eq!(tree.to_string(), "+(a, *(b, c))");
    assert_eq!(sum.operator(), BinaryOp::Add);
    assert_eq!(sum.left().to_string(), "a");
    assert_eq!(product.operator(), BinaryOp::Mul);
    assert_eq!(product.left().to_string(), "b");
    assert_eq!(product.right().to_string(), "c");
    // `a` is the leftmost atom, reached by walking left().
    assert_eq!(
        tree.leftmost_atom()
            .map(|atom| atom.text().trim().to_owned()),
        Some("a".to_owned())
    );
}

#[test]
fn subtraction_is_left_associative() {
    let tree = expr_of("let v = a - b - c;").tree();
    println!("a - b - c  =>  {tree}");
    assert_eq!(tree.to_string(), "-(-(a, b), c)");
    let outer = tree.binary().expect("binary");
    assert_eq!(outer.operator(), BinaryOp::Sub);
    assert_eq!(
        outer.left().binary().map(BinaryExpression::operator),
        Some(BinaryOp::Sub)
    );
}

#[test]
fn assignment_is_right_associative() {
    let tree = expr_of("let v = a = b = c;").tree();
    println!("a = b = c  =>  {tree}");
    assert_eq!(tree.to_string(), "=(a, =(b, c))");
    match &tree {
        ExprTree::Assign(outer) => {
            assert_eq!(outer.operator(), AssignOp::Assign);
            match outer.right() {
                ExprTree::Assign(inner) => assert_eq!(inner.operator(), AssignOp::Assign),
                other => panic!("right operand is {other:?}"),
            }
        }
        other => panic!("root is {other:?}"),
    }
}

#[test]
fn exponentiation_is_right_associative() {
    let tree = expr_of("let v = 2 ** 3 ** 2;").tree();
    println!("2 ** 3 ** 2  =>  {tree}");
    assert_eq!(tree.to_string(), "**(2, **(3, 2))");
    let row = BinaryOp::Exp.row().expect("exp has a row");
    println!(
        "  evidence: grammar wrapper for ** is a right-associative prec, rank {} ({:?})",
        row.rank, row.assoc
    );
    assert_eq!(row.assoc, Assoc::Right);
}

#[test]
fn nullish_associativity_is_what_the_grammar_declares() {
    // The grammar wraps `??` in PREC_LEFT with the precedence *name* `ternary`
    // (binary_expression's 24th alternative), and `precedences[0]` puts
    // `ternary` at position 17. So `??` is left-associative, not right.
    let row = BinaryOp::Nullish.row().expect("?? has a row");
    println!(
        "??  precedence name = ternary, rank {}, associativity = {:?}, wrapper = PREC_LEFT",
        row.rank, row.assoc
    );
    assert_eq!(row.assoc, Assoc::Left);

    let tree = expr_of("let v = a ?? b ?? c;").tree();
    println!("a ?? b ?? c  =>  {tree}");
    assert_eq!(tree.to_string(), "??(??(a, b), c)");

    // `?:` carries the same rank but is PREC_RIGHT; with the ranking equal, the
    // pending left-associative `??` folds first, which is the TypeScript tree.
    let mixed = expr_of("let v = a ?? b ? c : d;").tree();
    println!("a ?? b ? c : d  =>  {mixed}");
    assert_eq!(mixed.to_string(), "?(??(a, b), c, d)");

    // And the conditional is right-associative in its own right.
    let nested = expr_of("let v = a ? b : c ? d : e;").tree();
    println!("a ? b : c ? d : e  =>  {nested}");
    assert_eq!(nested.to_string(), "?(a, b, ?(c, d, e))");
}

// ------------------------------------------------- criterion 8: postfix first

#[test]
fn the_postfix_chain_folds_before_any_binary_operator() {
    let tree = expr_of("let v = a.b(x)[0]! as T;").tree();
    println!("a.b(x)[0]! as T  =>  {tree}");
    // `as` applies to the folded left-hand side, which is the whole postfix
    // chain: nothing here is a binary, and the suffix order is source order.
    match &tree {
        ExprTree::Cast(cast) => {
            assert_eq!(cast.operator(), CastOp::As);
            assert_eq!(cast.operand().to_string(), "a.b(x)[0]!");
        }
        other => panic!("root is {other:?}"),
    }

    // A suffix after a binary attaches to its right operand, not to the sum.
    let sum = expr_of("let v = a * b.c;").tree();
    println!("a * b.c  =>  {sum}");
    assert_eq!(sum.to_string(), "*(a, b.c)");

    let chain = expr_of("let v = a[0].b.c(1) + 1;").tree();
    println!("a[0].b.c(1) + 1  =>  {chain}");
    assert_eq!(chain.to_string(), "+(a[0].b.c(1), 1)");
}

// ------------------------------------------------- criterion 9: prefix hoisting

#[test]
fn a_prefix_operator_keeps_only_what_binds_tighter() {
    // The PEG rule `unary_expression = op _ expression` swallows the whole rest
    // of the expression, so the parse of `-a * b` is `-(a * b)`. The facade
    // hoists the swallowed chain back out.
    for (input, expected) in [
        ("let v = -a * b;", "*(-(a), b)"),
        ("let v = !a && b;", "&&(!(a), b)"),
        ("let v = typeof a === 'object';", "===(typeof(a), 'object')"),
        ("let v = ~a | b;", "|(~(a), b)"),
        ("let v = +a + b;", "+(+(a), b)"),
        ("let v = delete a[b] && c;", "&&(delete(a[b]), c)"),
    ] {
        let tree = expr_of(input).tree();
        println!("{input:<34} =>  {tree}");
        assert_eq!(tree.to_string(), expected, "{input}");
    }

    // A suffix binds tighter than a prefix, so it stays inside the operand.
    for (input, expected) in [
        ("let v = -f();", "-(f())"),
        ("let v = -a.b;", "-(a.b)"),
        ("let v = !a!;", "!(a!)"),
    ] {
        let tree = expr_of(input).tree();
        println!("{input:<34} =>  {tree}");
        assert_eq!(tree.to_string(), expected, "{input}");
    }

    // `await` is swallowed the same way and hoisted the same way.
    let awaited = expr_of("let v = await a + b;").tree();
    println!("let v = await a + b;             =>  {awaited}");
    assert_eq!(awaited.to_string(), "+(await(a), b)");
    let called = expr_of("let v = await f();").tree();
    println!("let v = await f();               =>  {called}");
    assert_eq!(called.to_string(), "await(f())");
}

// ------------------------------------------------- criterion 6: the type side

#[test]
fn union_is_left_associative_and_intersection_binds_tighter() {
    let union = ty_of("type T = A | B | C;");
    let tree = union.tree();
    println!("type T = A | B | C;  =>  {tree}");
    assert_eq!(tree.to_string(), "|(|(A, B), C)");
    let terms: Vec<String> = tree
        .union_terms()
        .iter()
        .map(|term| term.to_string())
        .collect();
    assert_eq!(terms, ["A", "B", "C"]);

    let mixed = ty_of("type T = A | B & C;");
    let mixed_tree = mixed.tree();
    println!("type T = A | B & C;  =>  {mixed_tree}");
    assert_eq!(mixed_tree.to_string(), "|(A, &(B, C))");
    let mixed_terms: Vec<String> = mixed_tree
        .union_terms()
        .iter()
        .map(|term| term.to_string())
        .collect();
    assert_eq!(mixed_terms, ["A", "&(B, C)"]);

    // Postfix array / lookup stay in front of the chain.
    let array = ty_of("type T = A | B[];");
    println!("type T = A | B[];    =>  {}", array.tree());
    assert_eq!(array.tree().to_string(), "|(A, B[])");

    let conditional = ty_of("type T = A extends B ? C : D;");
    println!("type T = A extends B ? C : D;  =>  {}", conditional.tree());
    assert_eq!(conditional.tree().to_string(), "?(A extends B ? C : D)");

    // The real-file union shapes from `fixtures/observed-property-kind`.
    assert_eq!(
        ty_tree_text("type T = string | number;"),
        "|(string, number)"
    );
    assert_eq!(ty_tree_text("type T = 'a' | 'b';"), "|('a', 'b')");
}

// ------------------------------------------------- criterion 10: conservation

#[test]
fn restoring_neither_invents_nor_drops_an_operand() {
    // Every `_EXPR_HEAD` in the snippet must appear as exactly one atom or one
    // prefix in the restored tree. Calls and parentheses are left out of the
    // list on purpose: their argument expressions are their own chains, and
    // their heads belong to those, not to this one.
    for input in [
        "let v = a + b * c;",
        "let v = a - b - c;",
        "let v = a * b + c * d - e / f % g;",
        "let v = a && b || c && d;",
        "let v = a = b = c;",
        "let v = 2 ** 3 ** 2;",
        "let v = a ?? b ?? c;",
        "let v = a < b === c;",
        "let v = -a * b + !c;",
        "let v = a in b instanceof c;",
        "let v = a ? b : c;",
        "let v = x += 1 + 2;",
    ] {
        let tree = parse(input);
        let expression = tree
            .declarators()
            .find_map(|declarator| declarator.initializer())
            .unwrap_or_else(|| panic!("{input:?} has no initializer"));
        let restored = expression.tree();
        // Count the chain's own heads: the direct `_EXPR_HEAD` plus the one
        // each `BINARY_EXPRESSION` tail carries. A prefix's swallowed chain is
        // counted by `atom_count`'s prefix walk, so add those back.
        let heads = expression.chain_head_count();
        let operands = restored.atom_count() + restored.prefix_count();
        println!(
            "{input:<34} heads={heads} atoms={} prefixes={}  {restored}",
            restored.atom_count(),
            restored.prefix_count()
        );
        assert_eq!(heads, operands, "{input}");
    }
}

// ---------------------------------------------------- criterion 11: real files

#[test]
fn five_real_ets_files_restore_their_complex_expressions() {
    for (relative, expected) in [
        (
            "fixtures/import-comment/input.ets",
            vec!["+(*(this.value, SCALE), OFFSET)"],
        ),
        (
            "fixtures/create-new-config/input.ets",
            vec!["+(BIND_SHEET_TITLE_LEFT_SYMBOL_WEIGHT, *(15, 2))"],
        ),
        (
            "fixtures/class-before-struct/input.ets",
            vec!["+(+(new OnlyClass().run(), leading()), new ClassAfter().v)"],
        ),
        (
            "fixtures/observed-property-kind/input.ets",
            vec!["|('a', 'b')", "|(string, number)"],
        ),
        (
            "fixtures/arkts-type-shapes/input.ets",
            vec!["?(T extends string ? number : boolean)"],
        ),
    ] {
        let path = manifest_dir().join(relative);
        let text = std::fs::read_to_string(&path).expect("read fixture");
        let tree =
            SyntaxTree::parse(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        assert_eq!(tree.text(), text, "{} is not lossless", relative);

        let mut restored_shapes: Vec<String> = Vec::new();
        for node in tree.root.descendants() {
            if node.kind() == SyntaxKind::EXPRESSION {
                if let Some(expression) = Expr::new(&node) {
                    let restored = expression.tree();
                    if restored.binaries().len() >= 2 {
                        restored_shapes.push(restored.to_string());
                    }
                }
            }
            if node.kind() == SyntaxKind::TYPE {
                if let Some(ty) = Ty::new(&node) {
                    if !ty.tails().is_empty() {
                        restored_shapes.push(ty.tree().to_string());
                    }
                }
            }
        }
        println!("{relative}");
        for shape in &restored_shapes {
            println!("    {shape}");
        }
        for want in expected {
            assert!(
                restored_shapes.iter().any(|shape| shape == want),
                "{relative} never restored {want}; got {restored_shapes:?}"
            );
        }
    }
}

/// D13 (SYNTAX-KNOWN-DIFF §2.13) closed: a mapped type is its own node.
///
/// The clause `[K in 'a' | 'b']` used to be a computed property name whose body was an
/// **expression**, so `in` and `|` showed up as operators and the type had no mapped shape.
/// The `mapped_type` / `mapped_type_clause` rules (`grammar/typescript.abnf:1122/1170`, batch
/// C12-C13, from TypeScript's `lookAhead(isStartOfMappedType)` and es2panda
/// `TSparser.cpp:887-903`) closed it: the tree carries `MAPPED_TYPE` / `MAPPED_TYPE_CLAUSE`, and
/// nothing inside the clause is an `EXPRESSION` any more.
#[test]
fn a_mapped_type_is_a_mapped_type_not_an_expression() {
    let source = "type M = { [K in 'a' | 'b']: number };";
    let tree = parse(source);
    assert!(
        tree.errors().is_empty(),
        "recovered regions: {:?}",
        tree.errors()
    );
    assert_eq!(tree.text(), source, "the tree is not lossless");
    let kinds: Vec<SyntaxKind> = tree.root.descendants().map(|node| node.kind()).collect();
    assert!(
        kinds.contains(&SyntaxKind::MAPPED_TYPE),
        "no MAPPED_TYPE node: {kinds:?}"
    );
    assert!(
        kinds.contains(&SyntaxKind::MAPPED_TYPE_CLAUSE),
        "no MAPPED_TYPE_CLAUSE node: {kinds:?}"
    );
    assert!(
        !kinds.contains(&SyntaxKind::EXPRESSION),
        "the mapped-type body still parses as an expression: {kinds:?}"
    );
}

// ------------------------------------------------- criterion 12: every fixture

#[test]
fn every_parsable_ets_under_fixtures_restores_without_a_panic() {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            // `file_type()`, not `path.is_dir()`: a fixture carries hvigor's
            // self-referential `project/project` / `golden/golden` links, and following one
            // walks the same files again until the path limit (1541 entries for 1381 files).
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if path.extension().and_then(|extension| extension.to_str()) == Some("ets") {
                out.push(path);
            }
        }
    }

    let mut files = Vec::new();
    walk(&manifest_dir().join("fixtures"), &mut files);
    let candidates = files.len();
    let mut parsed = 0usize;
    let mut expressions = 0usize;
    let mut binaries = 0usize;
    let mut type_trees = 0usize;
    for path in &files {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => continue,
        };
        let tree = match SyntaxTree::parse(&text) {
            Ok(tree) => tree,
            Err(_) => continue,
        };
        parsed += 1;
        for node in tree.root.descendants() {
            if node.kind() == SyntaxKind::EXPRESSION {
                if let Some(expression) = Expr::new(&node) {
                    let restored = expression.tree();
                    expressions += 1;
                    binaries += restored.binaries().len();
                }
            }
            if node.kind() == SyntaxKind::TYPE {
                if let Some(ty) = Ty::new(&node) {
                    let _ = ty.tree();
                    type_trees += 1;
                }
            }
        }
    }
    println!(
        "fixtures/*.ets candidates={candidates} parsed={parsed} expressions={expressions} binaries={binaries} type_nodes={type_trees}"
    );
    // The walk has to be big enough to mean something.
    assert!(parsed > 1000, "only {parsed} fixture files parsed");
    assert!(binaries > 100, "only {binaries} binary nodes restored");
}

// ------------------------------------------- known grammar gaps, on the record

#[test]
fn prefix_update_is_not_in_the_grammar_and_restores_as_two_unary_plus() {
    // `update_expression = plus_plus / minus_minus` in the rewritten grammar is
    // postfix only, so `++a` parses as `+(+a)`: two unary plus operators, not
    // an increment. The tree is lossless, the restoration reports what the
    // grammar actually says. This test should start failing (in a good way)
    // when `.abnf` gains a prefix update form.
    let tree = expr_of("let v = ++a;").tree();
    println!("++a  =>  {tree}");
    assert_eq!(tree.to_string(), "+(+(a))");

    // Postfix `++` is a suffix and restores as one.
    let postfix = expr_of("let v = a++;").tree();
    println!("a++  =>  {postfix}");
    assert_eq!(postfix.to_string(), "a++");
}

// ---------------------------------------------- criterion: S5, the three states

/// The verdict for the first item, or a panic naming the item.
fn first_semicolon(tree: &SyntaxTree) -> Semicolon {
    let item = tree.items().next().expect("at least one item");
    item.semicolon()
        .unwrap_or_else(|| panic!("{} has no _SEMICOLON node at all", item.debug_name()))
}

fn assert_inserted_at(semicolon: &Semicolon, offset: u32) {
    match semicolon {
        Semicolon::Inserted { offset: at } => assert_eq!(u32::from(*at), offset),
        other => panic!("expected Inserted at {offset}, got {other:?}"),
    }
}

fn assert_missing_at(semicolon: &Semicolon, offset: u32) {
    match semicolon {
        Semicolon::Missing { offset: at } => assert_eq!(u32::from(*at), offset),
        other => panic!("expected Missing at {offset}, got {other:?}"),
    }
}

#[test]
fn a_line_terminator_makes_the_missing_semicolon_inserted() {
    // Two statements, no `;` anywhere: the newline
    // before the second `let` licenses ASI for the first statement; the second
    // ends at end of input, which licenses it too.
    let tree = parse("let a = 1\nlet b = 2");
    let items: Vec<Item> = tree.items().collect();
    assert_eq!(items.len(), 2, "the newline is a statement separator");
    assert_eq!(items[0].name().as_deref(), Some("a"));
    assert_eq!(items[1].name().as_deref(), Some("b"));

    assert_inserted_at(&first_semicolon(&tree), 10);
    let second = items[1].semicolon().expect("second item ends the file");
    assert_inserted_at(&second, 19);

    // Lossless: the pessimistic reading of "ASI" never rewrites the text.
    assert_eq!(tree.text(), "let a = 1\nlet b = 2");
}

#[test]
fn the_same_text_on_one_line_is_missing_not_inserted() {
    // `let a = 1 let b = 2` — parsed as two statements all the same (the grammar
    // absorbs the space), but now there is no line terminator and no `}`, so the
    // first statement's semicolon is genuinely missing.
    let tree = parse("let a = 1 let b = 2");
    let items: Vec<Item> = tree.items().collect();
    assert_eq!(items.len(), 2);
    assert_missing_at(&first_semicolon(&tree), 10);
    let second = items[1].semicolon().expect("second item ends the file");
    assert_inserted_at(&second, 19);
}

#[test]
fn an_explicit_semicolon_is_present_and_carries_its_token() {
    let tree = parse("let a = 1;");
    let semicolon = first_semicolon(&tree);
    match &semicolon {
        Semicolon::Present(token) => {
            assert_eq!(token.text(), ";");
            assert_eq!(u32::from(token.text_range().start()), 9);
        }
        other => panic!("expected Present, got {other:?}"),
    }
    assert!(semicolon.is_present());
    assert_eq!(u32::from(semicolon.offset()), 9);
    assert_eq!(semicolon.token().map(|token| token.text()), Some(";"));
}

#[test]
fn a_closing_brace_inserts_a_semicolon_with_no_line_break_too() {
    // `}` is ASI's second licence: the statement ends where the block ends, with
    // no line break in front of it. `function f() { let a = 1 }` puts a
    // semicolon-less `let` right before the brace.
    let tree = parse("function f() { let a = 1 }");
    let function = tree.items().next().expect("one function");
    assert_eq!(function.debug_name(), "FUNCTION_DECLARATION");
    let inner = function.block_items().next().expect("one item in the body");
    let semicolon = inner.semicolon().expect("let inside a block has a slot");
    assert_inserted_at(&semicolon, 25);
    // The source has no line terminator at all, so this is genuinely the `}`
    // licence and not the newline one.
    assert!(!tree.text().contains('\n'));
}

#[test]
fn end_of_input_inserts_a_semicolon() {
    let tree = parse("let a = 1");
    assert_inserted_at(&first_semicolon(&tree), 9);
}

#[test]
fn items_without_a_semicolon_slot_report_none() {
    // Not every item ends in a semicolon; the facade says so with `None` rather
    // than inventing a fourth state.
    for source in [
        "class A {}",
        "if (a) b;",
        "{ let a = 1; }",
        "function f() {}",
    ] {
        let tree = parse(source);
        let items: Vec<Item> = tree.items().collect();
        assert!(!items.is_empty(), "{source}");
        for item in &items {
            let beast = item.debug_name();
            if beast == "LEXICAL_DECLARATION" || beast == "EXPRESSION_STATEMENT" {
                continue;
            }
            assert_eq!(item.semicolon(), None, "{source}: {beast}");
        }
    }
}

#[test]
fn the_line_terminator_verdict_is_a_kind_comparison_not_a_text_scan() {
    // The tree itself carries the distinction: `_WS_NL` in the trivia in front
    // of the zero-width `_SEMICOLON` versus `_WS_SP` only. That is what makes
    // the three states decidable without looking at the source bytes.
    let with_newline = parse("let a = 1\nlet b = 2");
    let without = parse("let a = 1 let b = 2");
    assert!(
        with_newline.dump().contains("_WS_NL"),
        "{}",
        with_newline.dump()
    );
    assert!(!without.dump().contains("_WS_NL"), "{}", without.dump());
    assert!(without.dump().contains("_WS_SP"));
}

#[test]
fn the_three_states_are_what_the_source_says() {
    // S5's acceptance table, row by row. `--nocapture` prints it.
    let rows = [
        ("let a = 1\nlet b = 2", 10, "Inserted", 2usize),
        ("let a = 1 let b = 2", 10, "Missing", 2),
        ("let a = 1;", 9, "Present", 1),
    ];
    for (source, offset, expected, statements) in rows {
        let tree = parse(source);
        let items: Vec<Item> = tree.items().collect();
        let semicolon = first_semicolon(&tree);
        let label = match &semicolon {
            Semicolon::Present(_) => "Present",
            Semicolon::Inserted { .. } => "Inserted",
            Semicolon::Missing { .. } => "Missing",
        };
        println!(
            "{source:?} -> first statement's semicolon is {label} at {}, {statements} statement(s)",
            u32::from(semicolon.offset())
        );
        assert_eq!(label, expected, "{source:?}");
        assert_eq!(u32::from(semicolon.offset()), offset, "{source:?}");
        assert_eq!(items.len(), statements, "{source:?}");
    }
}

// ------------------------------------------------- S6: the no-line-terminator trivia

#[test]
fn a_line_break_after_return_ends_the_statement() {
    // ECMAScript's `return [no LineTerminator here] Expression?`. Before S6 the
    // `_` after `return` was the ordinary greedy trivia, so `return\nx` came out
    // as **one** `RETURN_STATEMENT` returning `x`. S6 puts `_sp` (trivia without
    // a line terminator) there, so the line break is left for the trailing `_`
    // and the optional expression is skipped.
    let tree = parse("return\nx");
    let dump = tree.dump();
    println!("return\\nx:\n{dump}");

    let items: Vec<Item> = tree.items().collect();
    assert_eq!(items.len(), 2, "{}", tree.dump());
    assert_eq!(items[0].debug_name(), "RETURN_STATEMENT");
    assert_eq!(items[1].debug_name(), "EXPRESSION_STATEMENT");

    // The return statement stops at the keyword: nothing is returned.
    assert_eq!(items[0].text().trim_end(), "return");

    // Structural proof from the dump (pre-order, so a `_EXPRESSIONS` inside the
    // return statement would print between the two statements): the only
    // `_EXPRESSIONS` in the tree belongs to the *expression statement* `x`.
    let ret_at = dump.find("RETURN_STATEMENT").expect("a return statement");
    let expr_stmt_at = dump
        .find("EXPRESSION_STATEMENT")
        .expect("an expression statement");
    let first_expressions_at = dump.find("_EXPRESSIONS").expect("the `x` expression");
    assert!(ret_at < expr_stmt_at, "statement order\n{dump}");
    assert!(
        expr_stmt_at < first_expressions_at,
        "the return statement carries an expression after all\n{dump}"
    );

    // ASI: the `;` is inserted after the line break, which the `return` statement
    // consumed as trailing trivia.
    assert_inserted_at(&first_semicolon(&tree), 7);
}

#[test]
fn a_line_break_in_front_of_the_returned_expression_is_still_one_statement() {
    // The control case: no line break, so `x` really is the returned value and
    // the `_sp` change did not narrow the rule.
    let tree = parse("return x");
    let items: Vec<Item> = tree.items().collect();
    assert_eq!(items.len(), 1, "{}", tree.dump());
    assert_eq!(items[0].debug_name(), "RETURN_STATEMENT");
    assert_eq!(items[0].text().trim_end(), "return x");
}

#[test]
fn break_and_continue_take_their_label_only_without_a_line_break() {
    // `break foo` — the label binds through `_sp`.
    let with_label = parse("break foo");
    let items: Vec<Item> = with_label.items().collect();
    assert_eq!(items.len(), 1, "{}", with_label.dump());
    assert_eq!(items[0].debug_name(), "BREAK_STATEMENT");

    // `break\nfoo` — the label does not, so this is `break;` then `foo`.
    let broken = parse("break\nfoo");
    let dump = broken.dump();
    println!("break\\nfoo:\n{dump}");
    let items: Vec<Item> = broken.items().collect();
    assert_eq!(items.len(), 2, "{dump}");
    assert_eq!(items[0].debug_name(), "BREAK_STATEMENT");
    assert_eq!(items[1].debug_name(), "EXPRESSION_STATEMENT");
    assert_eq!(items[0].text().trim_end(), "break");

    let continued = parse("continue\nfoo");
    let items: Vec<Item> = continued.items().collect();
    assert_eq!(items.len(), 2, "{}", continued.dump());
    assert_eq!(items[0].debug_name(), "CONTINUE_STATEMENT");
}

#[test]
fn throw_still_requires_its_expression_on_the_same_line() {
    // `throw` has no optional-expression form: `throw\nx` is a syntax error in
    // TypeScript, and with `_sp` the grammar now fails to find the expression
    // instead of silently accepting a line break.
    let tree = parse("throw x");
    let items: Vec<Item> = tree.items().collect();
    assert_eq!(items.len(), 1, "{}", tree.dump());
    assert_eq!(items[0].debug_name(), "THROW_STATEMENT");
    assert_eq!(items[0].text().trim_end(), "throw x");

    let rejected = parse("throw\nx");
    println!("throw\\nx:\n{}", rejected.dump());
    // No `THROW_STATEMENT` anywhere: the rule could not match.
    assert!(!rejected.dump().contains("THROW_STATEMENT"));
}

#[test]
fn a_postfix_update_does_not_cross_a_line_break() {
    // `a++` is a postfix update — and it may not be preceded by a line
    // terminator, so the grammar spells it `( _sp update_expression )` outside
    // `_EXPR_TAIL`. Same line: one statement, a suffix in the restored tree.
    let same_line = parse("a++");
    let items: Vec<Item> = same_line.items().collect();
    assert_eq!(items.len(), 1, "{}", same_line.dump());
    assert_eq!(items[0].debug_name(), "EXPRESSION_STATEMENT");
    assert!(
        same_line.dump().contains("UPDATE_EXPRESSION"),
        "{}",
        same_line.dump()
    );

    // Across a line break the postfix operator must not bind. Measured tree:
    // `a` + `_EXPR_TAIL > BINARY_EXPRESSION` whose operand is a *unary* plus —
    // i.e. `a + (+b)`. It is **not** the TypeScript answer (`a;` then `++b`),
    // because prefix `++` is not a grammar rule at all (S4 recorded that:
    // `++a` parses as `+(+a)`); what S6 fixes is the ASI-visible half — no
    // `UPDATE_EXPRESSION` ever crosses a line terminator.
    let across = parse("a\n++b");
    let dump = across.dump();
    println!("a\\n++b:\n{dump}");
    assert!(
        !dump.contains("UPDATE_EXPRESSION"),
        "a postfix `++` crossed the line break\n{dump}"
    );
    assert!(dump.contains("BINARY_EXPRESSION"), "{dump}");
}

// ------------------------------------------------------------ S6: error recovery

/// The `TYPED-AST-DESIGN` §4.2 S6 acceptance table: three injected bad inputs,
/// each of which must leave a tree behind, keep the source bytes, and expose at
/// least one recovered region.
///
/// One correction to the design's list, measured rather than assumed: the design
/// names `class A { void }` as the member-level bad input, but this grammar
/// **accepts** it — `void` is a legal `_property_name`, so the body parses as a
/// field named `void` (0 error regions; see the test below). `class A { ( }` is
/// the same shape with a token no member rule can start with, and it recovers
/// exactly one byte.
const S6_BAD_INPUTS: [&str; 3] = ["let x = ;", "class A { ( }", "type T = {"];

#[test]
fn a_bad_input_still_yields_a_lossless_tree() {
    for source in S6_BAD_INPUTS {
        let tree = parse(source);
        println!("{source:?}:\n{}", tree.dump());
        // ② the hard property: the tree is still the source, byte for byte.
        assert_eq!(tree.text(), source, "{source:?}");
        // ① a tree exists at all: `parse` returned `Ok` (we are here), which
        // before S6 was impossible for these inputs.
        // ③ at least one recovered region.
        let errors = tree.errors();
        assert!(
            !errors.is_empty(),
            "{source:?}: no error region\n{}",
            tree.dump()
        );
        // The skipped bytes are the exact slice the region covers.
        for error in &errors {
            let start = u32::from(error.range().start()) as usize;
            let end = u32::from(error.range().end()) as usize;
            assert_eq!(error.text(), &source[start..end], "{source:?}");
            assert!(!error.is_empty(), "{source:?}: zero-width recovery");
            // The `_ERROR_TOK` tokens carry one character each; trivia between
            // them (the space in `= {`) is a nested `TRIVIA` node, so their
            // concatenation is at most the region's bytes.
            let rebuilt: String = error
                .tokens()
                .map(|token| token.text().to_owned())
                .collect();
            assert!(!rebuilt.is_empty(), "{source:?}");
            assert!(rebuilt.len() <= error.len(), "{source:?}");
            let without_space: String = error
                .text()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            assert_eq!(without_space, rebuilt, "{source:?}");
        }
    }
}

#[test]
fn the_real_statements_of_a_bad_input_are_still_parsed() {
    // `let x = ;`: `let x` is a real declaration, the stray `= ` is the recovered
    // region, and `;` is a real empty statement. Measured, not assumed.
    let tree = parse("let x = ;");
    let items: Vec<Item> = tree.items().collect();
    let kinds: Vec<(String, bool)> = items
        .iter()
        .map(|item| (item.debug_name(), item.is_error()))
        .collect();
    println!("let x = ;  ->  {kinds:?}");
    assert_eq!(kinds.len(), 3, "{}", tree.dump());
    assert_eq!(kinds[0], ("LEXICAL_DECLARATION".to_owned(), false));
    assert_eq!(kinds[1], ("ERROR_STATEMENT".to_owned(), true));
    assert!(!kinds[2].1);
    assert_eq!(items[1].kind(), ItemKind::Error);
    // Measured: the recovery branch stops at the `;`, so it takes the `=` and
    // the following space stays in the enclosing trivia.
    assert_eq!(
        items[1].error().map(|error| error.text()),
        Some("=".to_owned())
    );
    // Every real item still answers `semicolon()` without a panic.
    let _ = items[0].semicolon();

    // `class A { ( }`: the class parses, the member list has one recovered
    // region, and the class itself is not an error.
    let tree = parse("class A { ( }");
    let class = tree.items().next().expect("one class");
    assert_eq!(class.debug_name(), "CLASS_DECLARATION");
    assert!(!class.is_error());
    let members: Vec<(String, bool)> = class
        .members()
        .map(|member| (member.debug_name(), member.is_error()))
        .collect();
    println!("class A {{ ( }}  ->  {members:?}");
    assert_eq!(
        members,
        vec![("ERROR_STATEMENT".to_owned(), true)],
        "{}",
        tree.dump()
    );

    // The design's named input, measured: `void` is a legal property name, so
    // the grammar accepts the whole class and there is nothing to recover.
    let void_field = parse("class A { void }");
    assert!(void_field.errors().is_empty(), "{}", void_field.dump());

    // `type T = {`: the type alias fails, so the whole fragment is recovered —
    // and the tree still holds the source.
    let tree = parse("type T = {");
    println!(
        "type T = {{  ->  {:?}",
        tree.items()
            .map(|item| item.debug_name())
            .collect::<Vec<_>>()
    );
    assert_eq!(tree.errors().len(), 1, "{}", tree.dump());
}

#[test]
fn recovery_is_scoped_not_file_swallowing() {
    // S6's recovery has to stay *scoped*: one hole, and the rest of the file
    // still parses. Until `work/migrate-align/ABNF-C3C4.md` this ran on
    // `fixtures/definite-assign/input.ets` — `let value!: number;` was a
    // grammar gap, so 9 of its 176 bytes were recovered. C3-5 closed that gap
    // and every other one; the whole 1756-file `.ets` corpus now parses with
    // **zero** recovered regions, so no real fixture is left to point at. The
    // property is pinned on the smallest input that still reaches S6's
    // last-alternative branch: an unparseable class member (1 byte, `(`).
    let source = "let a = 1;\nclass A { ( }\nlet b = 2;\n";
    let tree = parse(source);
    assert_eq!(tree.text(), source, "lossless");
    let errors = tree.errors();
    println!(
        "scoped-recovery case: {} bytes, {} error region(s), {:?}",
        source.len(),
        errors.len(),
        errors
            .iter()
            .map(|error| (error.len(), error.text()))
            .collect::<Vec<_>>()
    );
    assert_eq!(errors.len(), 1, "{}", tree.dump());
    let skipped: usize = errors.iter().map(|error| error.len()).sum();
    assert!(
        skipped < source.len() / 4,
        "recovery swallowed {skipped} of {} bytes",
        source.len()
    );
    // The file still has real declarations, not just the error region.
    let real = tree.items().filter(|item| !item.is_error()).count();
    assert_eq!(real, 3, "{}", tree.dump());
}

#[test]
fn a_file_the_grammar_can_parse_has_no_recovered_regions() {
    // The ordered-choice guarantee, checked from the facade: recovery is the last
    // alternative, so an accepted file cannot contain an error node.
    for source in [
        LET_X,
        "class A { build() { let a = 1 } }",
        "function f(): number { return 1; }",
        "let a = 1\nlet b = 2",
    ] {
        let tree = parse(source);
        assert!(tree.errors().is_empty(), "{source:?}\n{}", tree.dump());
        assert!(tree.items().all(|item| !item.is_error()), "{source:?}");
    }
}
// ------------------------------------------------- the call tail (M4 defect fix)

/// `Expr::tails()` used to **lose every call tail**: `f(1)` answered zero tails,
/// because a transitive unwrap fell through `CALL_EXPRESSION` (which looks
/// transparent — its callee is the chain head, so all it holds is its `ARGUMENTS`)
/// into the `ARGUMENTS` node, and no arm of the tail table matches that. `ExprTree`
/// hid the same defect behind `SuffixOp::Other`: the rendered text was right, the
/// node and the operator were not.
///
/// Five shapes, measured: a bare call, a call of a call, a member call, a subscript
/// call and a call followed by a member access.
#[test]
fn a_call_tail_is_a_call_tail_and_not_an_arguments_node() {
    use super::ExprTailKind::{Call, Member, Subscript};

    let cases: [(&str, &[ExprTailKind]); 5] = [
        ("let v = f(1);", &[Call]),
        ("let v = f()();", &[Call, Call]),
        ("let v = a.b();", &[Member, Call]),
        ("let v = a[b]();", &[Subscript, Call]),
        // `f(1).g()` is call, member, **call** — the member access does not
        // swallow the call that follows it.
        ("let v = f(1).g();", &[Call, Member, Call]),
    ];
    for (source, expected) in cases {
        let tree = parse(source);
        let expression = tree
            .declarators()
            .next()
            .and_then(|declarator| declarator.initializer())
            .unwrap_or_else(|| panic!("no initializer in {source:?}"));
        let tails = expression.tails();
        let kinds: Vec<ExprTailKind> = tails.iter().map(|tail| tail.kind()).collect();
        assert_eq!(
            kinds.as_slice(),
            expected,
            "tails of {source:?} — a call tail must not disappear"
        );
        for tail in &tails {
            if tail.kind() == Call {
                assert_eq!(
                    tail.node().debug_name(),
                    "CALL_EXPRESSION",
                    "a call tail's node is the call, not its argument list ({source:?})"
                );
            }
        }
    }
    // A bare `f(1, 2)` now answers its two arguments, one call each way.
    let tree = parse("let v = f(1, 2);");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    assert_eq!(expression.call_arguments().len(), 2);
    assert_eq!(
        expression.call_arguments()[0].atom_text().as_deref(),
        Some("1")
    );

    // The restored tree keeps the same text, but the node behind a call is now the
    // call itself — this is the half `Display` was hiding.
    let tree = parse("let v = f(1);");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    assert_eq!(expression.tree().to_string(), "f(1)");
    assert_eq!(expression.tree().node().debug_name(), "CALL_EXPRESSION");
}

/// A literal's value, the arguments of a call and an object literal's keys, read
/// off the tree (M4's facade half).
#[test]
fn literal_values_and_object_keys_are_read_off_the_tree() {
    use super::LiteralValue;

    let tree = parse("let v = $r('a.b.c');");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    assert_eq!(expression.identifier().as_deref(), Some("$r"));
    let arguments = expression.call_arguments();
    assert_eq!(arguments.len(), 1);
    assert_eq!(
        arguments[0].literal(),
        Some(LiteralValue::String("a.b.c".to_string()))
    );

    let tree = parse("let v = { a: 1, b, ...rest };");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    assert_eq!(expression.object_keys(), ["a", "b"]);
    assert_eq!(expression.object_properties().len(), 1);

    let tree = parse("let v = new C({ value: 1 });");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    let arguments = expression.call_arguments();
    assert_eq!(arguments.len(), 1);
    assert_eq!(arguments[0].object_keys(), ["value"]);
    assert_eq!(arguments[0].object_properties()[0].0, "value".to_string());
}
// ------------------------------------------------ D10b gap 1: entity byte ranges

/// The bytes a span points at.
fn text_at(source: &str, span: (usize, usize)) -> &str {
    &source[span.0..span.1]
}

/// Every facade entity answers a byte range that **is its own bytes**: the item
/// includes the `;`, a declarator excludes the keyword and the `;`, an
/// initializer excludes the `=`.
#[test]
fn every_facade_entity_answers_its_own_byte_range() {
    let source = "let a: string = b, c = 2;";
    let tree = parse(source);
    let item = tree.items().next().expect("one item");
    assert_eq!(item.start(), 0);
    assert_eq!(item.span(), (0, 25));
    assert_eq!(text_at(source, item.span()), item.text());

    let declarators: Vec<_> = item.declarators().collect();
    assert_eq!(declarators.len(), 2);
    assert_eq!(text_at(source, declarators[0].span()), "a: string = b");
    assert_eq!(text_at(source, declarators[1].span()), "c = 2");
    assert_eq!(declarators[1].start(), 19);

    let initializer = declarators[1].initializer().expect("an initializer");
    assert_eq!(text_at(source, initializer.span()), "2");

    // A trailing newline is trivia, and trivia is never part of an entity: the
    // item still ends at the `;`. (The grammar lets a rule absorb the trivia that
    // follows it — `ETS2AIM-TYPED` §4.2 — so the trim is what makes the range
    // comparable with the oxc side.)
    let source = "export const v: number = 7;\n";
    let tree = parse(source);
    let item = tree.items().next().expect("one item");
    assert_eq!(text_at(source, item.span()), "export const v: number = 7;");
}

/// [`ExprTree::span`] is the written extent of the restored subtree, while
/// [`ExprTree::node`] is only the operator segment — the difference is what makes
/// a span-keyed comparison possible at all.
#[test]
fn an_expression_tree_span_covers_its_subtree_not_just_the_operator_node() {
    let source = "const w = (a + b) * c;";
    let tree = parse(source);
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    let restored = expression.tree();
    assert_eq!(restored.to_string(), "*((a + b), c)");
    assert_eq!(text_at(source, expression.span()), "(a + b) * c");
    // The concrete node behind the top `*` is `<star> c`, four bytes — not the
    // nine-byte product. The subtree's own range is the product.
    assert_eq!(
        text_at(source, (restored.node().start(), restored.node().end())),
        "* c"
    );
    assert_eq!(restored.span(), expression.span());

    let binary = restored.binary().expect("a binary root");
    assert_eq!(text_at(source, binary.left().span()), "(a + b)");
    assert_eq!(binary.left().span(), (10, 17));
    assert_eq!(text_at(source, binary.right().span()), "c");

    // A call tail: the head is one byte, the tail's node is the call, the
    // expression is all six bytes.
    let source = "const z = f(1).g;";
    let tree = parse(source);
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    assert_eq!(text_at(source, expression.span()), "f(1).g");
    let restored = expression.tree();
    assert_eq!(
        text_at(source, (restored.node().start(), restored.node().end())),
        ".g"
    );
    assert_eq!(restored.span(), expression.span());
    let atom = restored.leftmost_atom().expect("an atom");
    assert_eq!(text_at(source, (atom.start(), atom.end())), "f");
}

/// Conservation over the corpus: every item / declarator / initializer reports a
/// range whose bytes are its own text, and **every** restored expression tree's
/// extent equals the `EXPRESSION` node's extent — a wrong union (a dropped
/// operand, a tail counted twice) breaks the second equality.
#[test]
fn every_entity_span_in_the_fixture_corpus_is_its_own_text() {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            // `file_type()`, not `path.is_dir()`: a fixture carries hvigor's
            // self-referential `project/project` / `golden/golden` links, and following one
            // walks the same files again until the path limit (1541 entries for 1381 files).
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("ts") | Some("ets")
            ) {
                out.push(path);
            }
        }
    }

    let mut files = Vec::new();
    walk(&manifest_dir().join("fixtures"), &mut files);
    let mut parsed = 0usize;
    let mut items = 0usize;
    let mut declarators = 0usize;
    let mut expressions = 0usize;
    let mut types = 0usize;
    for path in &files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let Ok(tree) = SyntaxTree::parse(&text) else {
            continue;
        };
        parsed += 1;
        for item in tree.items() {
            items += 1;
            assert_eq!(
                text_at(&text, item.span()),
                item.text(),
                "{}: item span is not its text",
                path.display()
            );
            for declarator in item.declarators() {
                declarators += 1;
                assert_eq!(
                    text_at(&text, declarator.span()),
                    declarator.text(),
                    "{}: declarator span is not its text",
                    path.display()
                );
                assert_eq!(declarator.span().0, declarator.start());
                if let Some(initializer) = declarator.initializer() {
                    assert_eq!(
                        text_at(&text, initializer.span()),
                        initializer.text(),
                        "{}: initializer span is not its text",
                        path.display()
                    );
                }
            }
        }
        for node in tree.root.descendants() {
            if node.kind() != SyntaxKind::EXPRESSION {
                continue;
            }
            let Some(expression) = Expr::new(&node) else {
                continue;
            };
            expressions += 1;
            assert_eq!(
                text_at(&text, expression.span()),
                expression.text(),
                "{}: expression span is not its text",
                path.display()
            );
            assert_eq!(
                expression.tree().span(),
                expression.span(),
                "{}: restored tree extent != written expression",
                path.display()
            );
        }
        for node in tree.root.descendants() {
            if node.kind() != SyntaxKind::TYPE {
                continue;
            }
            let Some(ty) = Ty::new(&node) else {
                continue;
            };
            types += 1;
            assert_eq!(
                text_at(&text, ty.span()),
                ty.text(),
                "{}: type span is not its text",
                path.display()
            );
        }
    }
    println!(
        "span gate: {items} item(s), {declarators} declarator(s), {expressions} expression tree(s), {types} type node(s) over {parsed} file(s)"
    );
    assert!(items > 10_000, "only {items} items");
    assert!(expressions > 10_000, "only {expressions} expressions");
    assert!(types > 10_000, "only {types} types");
} // --------------------------------------- D10b gap 2: the TYPE_ANNOTATION range

/// The annotation range covers `: T` and the type range covers `T` — the two
/// different ranges `aim::TypeAnnotation` stores — in all four positions that
/// carry an annotation.
#[test]
fn the_type_annotation_range_covers_the_colon_and_the_type_range_does_not() {
    let source = "let a: string = b;";
    let tree = parse(source);
    let declarator = tree.declarators().next().expect("one declarator");
    let annotation = declarator.type_annotation_span().expect("an annotation");
    assert_eq!(annotation, (5, 13));
    assert_eq!(text_at(source, annotation), ": string");
    let ty = declarator.type_annotation().expect("a type");
    assert_eq!(ty.span(), (7, 13));
    assert_eq!(text_at(source, ty.span()), "string");
    // Three different ranges, none of them derived from another:
    // `: string` / `string` / `a: string = b`.
    assert_eq!(declarator.span(), (4, 17));

    // No annotation is `None`, not an empty range.
    let source = "let a = 1;";
    let tree = parse(source);
    assert_eq!(
        tree.declarators().next().unwrap().type_annotation_span(),
        None
    );

    // A parameter's annotation and a function's return annotation.
    let source = "function f(x: number): void {}";
    let tree = parse(source);
    let item = tree.items().next().expect("one item");
    let return_span = item.return_type_span().expect("a return annotation");
    assert_eq!(return_span, (21, 27));
    assert_eq!(text_at(source, return_span), ": void");
    let parameter = item.parameters().next().expect("one parameter");
    assert_eq!(parameter.type_annotation_span(), Some((12, 20)));
    assert_eq!(
        text_at(source, parameter.type_annotation_span().unwrap()),
        ": number"
    );

    // A field's annotation vs a method's *return* annotation: two different
    // accessors, because they are two different positions on the tree.
    let source = "class C { v: string; m(): void {} }";
    let tree = parse(source);
    let item = tree.items().next().unwrap();
    let members: Vec<_> = item.members().collect();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].type_annotation_span(), Some((11, 19)));
    assert_eq!(
        text_at(source, members[0].type_annotation_span().unwrap()),
        ": string"
    );
    assert_eq!(members[0].return_type_span(), None);
    assert_eq!(members[1].return_type_span(), Some((24, 30)));
    assert_eq!(
        text_at(source, members[1].return_type_span().unwrap()),
        ": void"
    );
    assert_eq!(members[1].type_annotation_span(), None);
} // -------------------------------------------------- D10b gap 3: literal families

/// The literal family as a value, and the one implementation of the cooked value.
#[test]
fn a_literal_answers_its_family_and_one_cooker_folds_every_spelling() {
    use super::{cook_string_body, LiteralClass};

    for (source, class) in [
        ("const v = 'a';", LiteralClass::String),
        ("const v = 1;", LiteralClass::Number),
        ("const v = true;", LiteralClass::Boolean),
        ("const v = null;", LiteralClass::Null),
        ("const v = /re/g;", LiteralClass::Regex),
        ("const v = `a${b}c`;", LiteralClass::Template),
    ] {
        let tree = parse(source);
        let expression = tree.declarators().next().unwrap().initializer().unwrap();
        assert_eq!(expression.literal_class(), Some(class), "{source}");
        assert_eq!(expression.literal().unwrap().class(), class, "{source}");
    }

    // A name, a call and a prefix expression are not literals — the accessor
    // answers `None` rather than inventing a family.
    for source in ["const v = a;", "const v = f(1);", "const v = -1;"] {
        let tree = parse(source);
        let expression = tree.declarators().next().unwrap().initializer().unwrap();
        assert_eq!(expression.literal_class(), None, "{source}");
    }

    // Escape decoding is one function, reachable from a bare body as well as from
    // the node: the L2 fact extractor has a body, the facade has a `STRING`.
    let body = "a\\nb\\u0041\\x42";
    let cooked = cook_string_body(body);
    assert_eq!(cooked, "a\nbAB");
    let tree = parse("const s = 'a\\nb\\u0041\\x42';");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    assert_eq!(
        expression.literal().unwrap().as_str(),
        Some(cooked.as_str())
    );

    // The unknown-escape policy: an escape this table does not know keeps its own
    // character instead of vanishing, so a grammar change shows up as a difference.
    assert_eq!(cook_string_body("a\\qb"), "aqb");
} // ------------------------------------------------ D10b gap 4: `let` vs `const`

/// A variable declaration answers its own keyword — and answers it through the
/// `export` wrapper — while `ItemKind` keeps reporting the grammar shape.
#[test]
fn a_variable_declaration_answers_its_keyword() {
    use super::VarKind;

    let tree = parse("var a = 1; let b = 2; const c = 3;");
    let kinds: Vec<_> = tree.items().map(|item| item.variable_kind()).collect();
    assert_eq!(
        kinds,
        [Some(VarKind::Var), Some(VarKind::Let), Some(VarKind::Const)]
    );

    // The grammar-shape answer is unchanged: `let`/`const` are still one
    // `LexicalDeclaration` kind, which is what the S7 label table and the
    // `ets2aim` adapter key on.
    assert_eq!(
        tree.items().nth(1).unwrap().kind(),
        ItemKind::LexicalDeclaration
    );

    // Through the wrapper: `export const d = 4` is an `Export` item whose
    // declaration is a `const`.
    let tree = parse("export const d = 4;");
    let item = tree.items().next().unwrap();
    assert_eq!(item.kind(), ItemKind::Export);
    assert_eq!(item.variable_kind(), Some(VarKind::Const));

    // Everything that is not a variable declaration answers `None`, including
    // the items that carry a declaration of another family.
    for source in ["class C {}", "function f() {}", "type T = string;"] {
        let tree = parse(source);
        assert_eq!(
            tree.items().next().unwrap().variable_kind(),
            None,
            "{source}"
        );
    }
} // ------------------------------------------------ D10b gap 5: directive prologue

/// The directive prologue is its own list, so a file can be counted the way oxc
/// counts it — `directives` + `body`, not `items`.
#[test]
fn a_file_level_directive_prologue_is_a_list_of_its_own() {
    // The exact fixture `ETS2AIM-TYPED` §4.3 measured as "unaligned": oxc reads
    // `directives = 1`, `body = 1`; the facade used to read only `items = 2`.
    let source = "\"use shared\";\nexport const sharedValue: number = 7;\n";
    let tree = parse(source);
    assert_eq!(tree.items().count(), 2);

    let directives: Vec<_> = tree.directives().collect();
    assert_eq!(directives.len(), 1);
    assert_eq!(directives[0].value().as_deref(), Some("use shared"));
    assert_eq!(directives[0].text(), "\"use shared\";");
    assert_eq!(directives[0].span(), (0, 13));
    assert_eq!(directives[0].start(), 0);

    let body: Vec<_> = tree.body().collect();
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].text(), "export const sharedValue: number = 7;");
    assert_eq!(directives.len() + body.len(), tree.items().count());

    // Several directives in a row, then the body.
    let tree = parse("\"use strict\";\n\"use shared\";\nlet a = 1;");
    assert_eq!(tree.directives().count(), 2);
    assert_eq!(tree.body().count(), 1);
    let values: Vec<_> = tree.directives().filter_map(|d| d.value()).collect();
    assert_eq!(values, ["use strict", "use shared"]);

    // A string statement *after* the prologue is not a directive, and neither is a
    // parenthesised or concatenated one — ECMAScript agrees.
    let tree = parse("let a = 1;\n\"use loose\";\n");
    assert_eq!(tree.directives().count(), 0);
    assert_eq!(tree.body().count(), 2);
    let tree = parse("(\"use strict\");\n");
    assert_eq!(tree.directives().count(), 0);
    let tree = parse("\"a\" + \"b\";\n");
    assert_eq!(tree.directives().count(), 0);
    // An expression statement that is not a string at all is not a directive.
    let tree = parse("f();\nlet a = 1;\n");
    assert_eq!(tree.directives().count(), 0);
} // ------------------------------------------------------- D10b gap 6: operator spellings

/// The operator spellings are reachable from outside the layer that knows the
/// operators.
#[test]
fn the_operator_spellings_are_public() {
    // Prefix: the punctuation and the keyword forms.
    assert_eq!(PrefixOp::Not.symbol(), "!");
    assert_eq!(PrefixOp::BitNot.symbol(), "~");
    assert_eq!(PrefixOp::Neg.symbol(), "-");
    assert_eq!(PrefixOp::Pos.symbol(), "+");
    assert_eq!(PrefixOp::TypeOf.symbol(), "typeof");
    assert_eq!(PrefixOp::Void.symbol(), "void");
    assert_eq!(PrefixOp::Delete.symbol(), "delete");
    assert_eq!(PrefixOp::Await.symbol(), "await");
    assert_eq!(PrefixOp::Yield.symbol(), "yield");
    assert_eq!(PrefixOp::YieldStar.symbol(), "yield*");
    assert_eq!(PrefixOp::TypeAssertion.symbol(), "<type>");

    // Suffix: same defect, same fix.
    assert_eq!(SuffixOp::Call.symbol(), "()");
    assert_eq!(SuffixOp::Member.symbol(), ".");
    assert_eq!(SuffixOp::Subscript.symbol(), "[]");
    assert_eq!(SuffixOp::NonNull.symbol(), "!");
    assert_eq!(SuffixOp::Increment.symbol(), "++");
    assert_eq!(SuffixOp::Decrement.symbol(), "--");

    // And it is the spelling the tree gives, not a parallel table: the operator a
    // parsed expression reports is the one whose symbol appears in the source.
    let source = "const v = typeof a;";
    let tree = parse(source);
    let restored = tree
        .declarators()
        .next()
        .unwrap()
        .initializer()
        .unwrap()
        .tree();
    let display = restored.to_string();
    assert_eq!(display, "typeof(a)");
    assert!(source.contains("typeof"));
}

// ------------------------------------------------ D10d: statement shapes

/// Walk the `fixtures/` corpus: every `.ts` / `.ets` file that parses.
fn corpus_trees() -> Vec<(PathBuf, String, SyntaxTree)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            // `file_type()`, not `path.is_dir()`: a fixture carries hvigor's
            // self-referential `project/project` / `golden/golden` links, and following one
            // walks the same files again until the path limit (1541 entries for 1381 files).
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("ts") | Some("ets")
            ) {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(&manifest_dir().join("fixtures"), &mut files);
    let mut trees = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(tree) = SyntaxTree::parse(&text) {
            trees.push((path, text, tree));
        }
    }
    trees
}

fn items_of_source(source: &str) -> Vec<Item> {
    parse(source).items().collect()
}

#[test]
fn an_if_answers_its_test_its_consequent_and_its_alternate() {
    let source = "if (a) { one(); } else if (b) two(); else three();";
    let items = items_of_source(source);
    assert_eq!(items.len(), 1);
    let shape = items[0].statement_shape().expect("an if is a statement");
    assert_eq!(shape.kind(), StatementKind::If);
    let StatementShape::If(statement) = shape else {
        panic!("expected If");
    };

    // The condition: one facade expression, no text scanning.
    let test = statement.test().expect("a condition");
    assert_eq!(test.text(), "a");
    assert_eq!(text_at(source, test.span()), "a");

    // The then-branch is a block, and it is an `Item` in its own right.
    let consequent = statement.consequent().expect("a consequent");
    assert_eq!(consequent.kind(), ItemKind::Statement);
    assert_eq!(
        consequent.statement_shape().expect("a shape").kind(),
        StatementKind::Block
    );
    assert_eq!(consequent.block_items().count(), 1);

    // `else if` chains: the alternate is *itself* an `if`, not a text suffix.
    let alternate = statement.alternate().expect("an alternate");
    assert_eq!(
        alternate.statement_shape().expect("a shape").kind(),
        StatementKind::If
    );
    let StatementShape::If(nested) = alternate.statement_shape().unwrap() else {
        panic!("expected a nested if");
    };
    assert_eq!(nested.test().expect("a condition").text(), "b");
    assert_eq!(
        nested
            .consequent()
            .unwrap()
            .statement_shape()
            .unwrap()
            .kind(),
        StatementKind::Expression
    );
    // ... and the nested `else` is the third call.
    let last = nested.alternate().expect("an alternate");
    let StatementShape::Expression(last) = last.statement_shape().unwrap() else {
        panic!("expected an expression statement");
    };
    assert_eq!(last.expression().expect("an expression").text(), "three()");

    // A flat `if`/`else` has one alternate and no nesting.
    let flat = items_of_source("if (a) f(); else g();");
    let StatementShape::If(flat) = flat[0].statement_shape().unwrap() else {
        panic!("expected If");
    };
    assert_eq!(
        flat.alternate().unwrap().statement_shape().unwrap().kind(),
        StatementKind::Expression
    );
}

#[test]
fn a_c_style_for_answers_its_three_clauses() {
    let source = "for (let i = 0; i < 3; i++) body();";
    let items = items_of_source(source);
    let StatementShape::For(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected For");
    };
    match statement.init().expect("an init clause") {
        ForInit::Declaration(declaration) => {
            assert_eq!(declaration.variable_kind(), Some(VarKind::Let));
            let declarator = declaration.declarator().expect("a declarator");
            assert_eq!(declarator.name().as_deref(), Some("i"));
            assert_eq!(declarator.initializer().expect("an init").text(), "0");
        }
        ForInit::Expression(expression) => panic!("expected a declaration, got {expression:?}"),
    }
    assert_eq!(statement.test().expect("a test").text(), "i < 3");
    assert_eq!(statement.update().expect("an update").text(), "i++");
    assert_eq!(
        statement.body().unwrap().statement_shape().unwrap().kind(),
        StatementKind::Expression
    );

    // An expression init clause.
    let items = items_of_source("for (i = 0; i < 3; i++) {}");
    let StatementShape::For(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected For");
    };
    match statement.init().expect("an init clause") {
        ForInit::Expression(expression) => assert_eq!(expression.text(), "i = 0"),
        ForInit::Declaration(_) => panic!("expected an expression"),
    }

    // Every clause omitted, and an empty body (`;` is the empty statement).
    let items = items_of_source("for (;;) ;");
    let StatementShape::For(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected For");
    };
    assert!(statement.init().is_none());
    assert!(statement.test().is_none());
    assert!(statement.update().is_none());
    assert_eq!(
        statement.body().unwrap().statement_shape().unwrap().kind(),
        StatementKind::Empty
    );

    // A missing update only.
    let items = items_of_source("for (let i = 0; i < 3;) {}");
    let StatementShape::For(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected For");
    };
    assert!(statement.init().is_some());
    assert!(statement.test().is_some());
    assert!(statement.update().is_none());
}

#[test]
fn a_for_in_or_of_answers_its_kind_binding_and_iterable() {
    let in_loop = items_of_source("for (const k in obj) {}");
    let StatementShape::ForIn(statement) = in_loop[0].statement_shape().unwrap() else {
        panic!("expected ForIn");
    };
    // `in` vs `of` is a token kind (`IN_KW` / `OF_KW`), never the spelling.
    assert_eq!(statement.kind(), Some(ForInOf::In));
    assert!(!statement.is_await());
    match statement.target().expect("a target") {
        ForInTarget::Binding {
            kind,
            name,
            initializer,
            name_span,
            declaration_span,
        } => {
            assert_eq!(kind, VarKind::Const);
            assert_eq!(name.as_deref(), Some("k"));
            assert!(initializer.is_none());
            // The two ranges `aim::VariableDeclaration` / `VariableDeclarator` store:
            // `for (const k in obj)` writes `const k` at 5..12 and `k` at 11..12.
            assert_eq!(declaration_span, Some((5, 12)));
            assert_eq!(name_span, Some((11, 12)));
        }
        ForInTarget::Expression(expression) => panic!("expected a binding, got {expression:?}"),
    }
    assert_eq!(statement.iterable().expect("an iterable").text(), "obj");
    assert_eq!(
        statement.body().unwrap().statement_shape().unwrap().kind(),
        StatementKind::Block
    );

    let of_loop = items_of_source("for (const v of list) {}");
    let StatementShape::ForIn(statement) = of_loop[0].statement_shape().unwrap() else {
        panic!("expected ForIn");
    };
    assert_eq!(statement.kind(), Some(ForInOf::Of));
    assert_eq!(statement.iterable().unwrap().text(), "list");

    // `for await (… of …)`: the `await` is a token of the loop, not of the header.
    let awaiting = items_of_source("for await (const v of list) {}");
    let StatementShape::ForIn(statement) = awaiting[0].statement_shape().unwrap() else {
        panic!("expected ForIn");
    };
    assert!(statement.is_await());
    assert_eq!(statement.kind(), Some(ForInOf::Of));

    // `var` and a destructuring binding.
    let mutating = items_of_source("for (var k in obj) {}");
    let StatementShape::ForIn(statement) = mutating[0].statement_shape().unwrap() else {
        panic!("expected ForIn");
    };
    let ForInTarget::Binding { kind, name, .. } = statement.target().unwrap() else {
        panic!("expected a binding");
    };
    assert_eq!(kind, VarKind::Var);
    assert_eq!(name.as_deref(), Some("k"));
}

#[test]
fn the_two_loops_answer_their_condition_and_body() {
    let items = items_of_source("while (x) { y(); }");
    let StatementShape::While(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected While");
    };
    assert_eq!(statement.test().expect("a condition").text(), "x");
    assert_eq!(statement.body().unwrap().block_items().count(), 1);

    let items = items_of_source("do { z(); } while (w);");
    let StatementShape::DoWhile(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected DoWhile");
    };
    assert_eq!(statement.test().expect("a condition").text(), "w");
    assert_eq!(statement.body().unwrap().block_items().count(), 1);
}

#[test]
fn a_switch_answers_its_discriminant_and_its_clauses() {
    let source = "switch (k) { case 1: a(); break; case 2: { b(); } default: c(); }";
    let items = items_of_source(source);
    let StatementShape::Switch(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Switch");
    };
    assert_eq!(statement.discriminant().expect("a value").text(), "k");

    let clauses = statement.clauses();
    assert_eq!(clauses.len(), 3);

    assert!(!clauses[0].is_default());
    assert_eq!(clauses[0].test().expect("a case value").text(), "1");
    // A case body is a statement *list*, not a block: two statements here.
    let first: Vec<String> = clauses[0]
        .statements()
        .map(|item| item.statement_shape().unwrap().kind())
        .map(|kind| format!("{kind:?}"))
        .collect();
    assert_eq!(first, ["Expression", "Break"]);
    assert_eq!(text_at(source, clauses[0].span()), "case 1: a(); break;");

    assert!(!clauses[1].is_default());
    assert_eq!(clauses[1].test().unwrap().text(), "2");
    assert_eq!(clauses[1].statements().count(), 1);
    assert_eq!(
        clauses[1]
            .statements()
            .next()
            .unwrap()
            .statement_shape()
            .unwrap()
            .kind(),
        StatementKind::Block
    );

    assert!(clauses[2].is_default());
    assert!(clauses[2].test().is_none());
    assert_eq!(clauses[2].statements().count(), 1);
}

#[test]
fn a_try_answers_the_three_blocks_and_the_caught_binding() {
    let source = "try { risky(); } catch (e) { handle(e); } finally { done(); }";
    let items = items_of_source(source);
    let StatementShape::Try(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Try");
    };
    assert_eq!(statement.block().expect("a block").block_items().count(), 1);

    let handler = statement.handler().expect("a handler");
    assert!(handler.has_parameter());
    assert_eq!(handler.parameter().as_deref(), Some("e"));
    assert!(handler.parameter_type().is_none());
    assert_eq!(handler.body().expect("a body").block_items().count(), 1);

    assert_eq!(
        statement
            .finalizer()
            .expect("a finalizer")
            .block_items()
            .count(),
        1
    );

    // `catch { }` without a binding, and `try`/`finally` with no handler.
    let items = items_of_source("try {} catch {}");
    let StatementShape::Try(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Try");
    };
    let handler = statement.handler().expect("a handler");
    assert!(!handler.has_parameter());
    assert!(handler.parameter().is_none());
    assert!(statement.finalizer().is_none());

    let items = items_of_source("try {} finally {}");
    let StatementShape::Try(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Try");
    };
    assert!(statement.handler().is_none());
    assert!(statement.finalizer().is_some());

    // A typed catch binding.
    let items = items_of_source("try {} catch (e: any) {}");
    let StatementShape::Try(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Try");
    };
    let handler = statement.handler().unwrap();
    assert_eq!(handler.parameter_type().expect("a type").text(), "any");
}

#[test]
fn return_throw_break_and_continue_answer_their_optional_payloads() {
    let items = items_of_source("return;");
    let StatementShape::Return(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Return");
    };
    assert!(statement.argument().is_none());

    let items = items_of_source("return value + 1;");
    let StatementShape::Return(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Return");
    };
    assert_eq!(
        statement.argument().expect("an argument").text(),
        "value + 1"
    );

    let items = items_of_source("throw err;");
    let StatementShape::Throw(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Throw");
    };
    assert_eq!(statement.argument().expect("an argument").text(), "err");

    let source = "break outer;";
    let items = items_of_source(source);
    let StatementShape::Break(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Break");
    };
    assert_eq!(statement.label().as_deref(), Some("outer"));
    let label = statement.label_span().expect("a label range");
    assert_eq!(text_at(source, label), "outer");

    let items = items_of_source("continue;");
    let StatementShape::Continue(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Continue");
    };
    assert!(statement.label().is_none());
    assert!(statement.label_span().is_none());
}

#[test]
fn the_remaining_statement_rules_have_shapes_too() {
    // A bare block: it is an item, and its statements are reachable — before
    // D10d `block_items()` answered an empty list for the block itself.
    let items = items_of_source("{ bare(); other(); }");
    let StatementShape::Block(block) = items[0].statement_shape().unwrap() else {
        panic!("expected Block");
    };
    assert_eq!(block.items().count(), 2);
    assert_eq!(items[0].block_items().count(), 2);

    // `label: stmt`
    let items = items_of_source("outer: foo();");
    let StatementShape::Labeled(labeled) = items[0].statement_shape().unwrap() else {
        panic!("expected Labeled");
    };
    assert_eq!(labeled.label().as_deref(), Some("outer"));
    assert_eq!(
        labeled.body().unwrap().statement_shape().unwrap().kind(),
        StatementKind::Expression
    );

    // `with (o) { … }`
    let items = items_of_source("with (o) { w(); }");
    let StatementShape::With(with) = items[0].statement_shape().unwrap() else {
        panic!("expected With");
    };
    assert_eq!(with.object().expect("an object").text(), "o");
    assert_eq!(with.body().unwrap().block_items().count(), 1);

    // The two shapes with no payload.
    assert_eq!(
        items_of_source("debugger;")[0]
            .statement_shape()
            .unwrap()
            .kind(),
        StatementKind::Debugger
    );
    assert_eq!(
        items_of_source(";")[0].statement_shape().unwrap().kind(),
        StatementKind::Empty
    );

    // An expression statement, and a comma sequence (which is a
    // `SEQUENCE_EXPRESSION`, not one `EXPRESSION`).
    let items = items_of_source("foo();");
    let StatementShape::Expression(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Expression");
    };
    assert_eq!(
        statement.expression().expect("an expression").text(),
        "foo()"
    );
    let items = items_of_source("foo(), bar();");
    let StatementShape::Expression(statement) = items[0].statement_shape().unwrap() else {
        panic!("expected Expression");
    };
    assert!(statement.expression().is_none());
}

#[test]
fn a_declaration_is_not_a_statement_shape() {
    for source in [
        "let a = 1;",
        "class C {}",
        "interface I {}",
        "function f() {}",
        "enum E {}",
        "namespace N {}",
        "type T = 1;",
        "import a from 'b';",
        "export const c = 1;",
        "declare const d: number;",
        "@Component struct S {}",
    ] {
        let items = items_of_source(source);
        assert_eq!(items.len(), 1, "{source}");
        assert!(
            items[0].statement_shape().is_none(),
            "{source}: a declaration must not answer a statement shape"
        );
    }
}

// --------------------------------------- builder / extend-attribute payloads

/// `builder_statement`'s four payloads, on a source that writes all four: a name, arguments
/// (one expression and one spread), a block, and a chain split around that block.
#[test]
fn a_builder_statement_carries_its_name_arguments_block_and_chain() {
    let source = "\
struct S {
  build() {
    Column(1, ...rest).width('100%') {
      Text('x')
      Row() {
        Text('y')
      }.reuseId('r')
    }
  }
}
";
    let tree = parse(source);
    let builders: Vec<BuilderStatement> = tree
        .statement_items()
        .into_iter()
        .filter_map(|item| match item.statement_shape() {
            Some(StatementShape::Builder(builder)) => Some(builder),
            _ => None,
        })
        .collect();
    assert_eq!(
        builders.len(),
        2,
        "Column and Row are the two block-bearing constructions"
    );

    let column = &builders[0];
    assert_eq!(column.name().as_deref(), Some("Column"));
    assert_eq!(column.span().0, source.find("Column").unwrap());
    assert_eq!(
        column.span().1,
        source.find("Column").unwrap() + "Column".len()
    );
    assert_eq!(
        column.argument_count(),
        2,
        "`...rest` is one argument even though it is not an Expr"
    );
    assert_eq!(
        column.arguments().len(),
        1,
        "the argument vector skips the spread"
    );
    let block = column.block().expect("Column opens a block");
    assert_eq!(
        block.len(),
        2,
        "the block's direct statements: Text and Row"
    );
    assert!(!block.is_empty());
    assert_eq!(
        column
            .attributes()
            .iter()
            .map(BuilderAttribute::name)
            .collect::<Vec<_>>(),
        vec!["width"],
        "the pre-block chain"
    );
    assert_eq!(column.attribute("width").unwrap().argument_count(), 1);
    assert!(column.attribute("width").unwrap().has_argument());
    assert!(column.has_attribute("width"));
    assert!(!column.has_attribute("reuseId"));

    let row = &builders[1];
    assert_eq!(row.name().as_deref(), Some("Row"));
    assert_eq!(
        row.attributes()
            .iter()
            .map(BuilderAttribute::name)
            .collect::<Vec<_>>(),
        vec!["reuseId"],
        "the post-block chain is the same chain"
    );
    assert_eq!(row.attribute("reuseId").unwrap().argument_count(), 1);
    assert_eq!(
        row.attribute("reuseId").unwrap().span().0,
        source.find(".reuseId").unwrap()
    );
    assert_eq!(row.block().expect("Row opens a block").len(), 1);
}

/// The spelling that has **no** block: `ReusableChild().reuseId('a')`. The grammar writes it as
/// an `expression_statement`, so it is not a `Builder` at all and the chain is read off the
/// expression's tails -- the accessor pair that makes the difference explicit.
#[test]
fn a_child_without_a_block_is_an_expression_statement() {
    let source = "\
@Component
struct S {
  build() {
    Column() {
      ReusableChild().reuseId('a')
    }
  }
}
";
    let tree = parse(source);
    let items = tree.statement_items();
    let builders: Vec<String> = items
        .iter()
        .filter_map(|item| match item.statement_shape() {
            Some(StatementShape::Builder(builder)) => builder.name(),
            _ => None,
        })
        .collect();
    assert_eq!(
        builders,
        vec!["Column".to_string()],
        "the block-less child is not a builder statement"
    );

    let statement = items
        .iter()
        .find_map(|item| match item.statement_shape() {
            Some(StatementShape::Expression(statement)) => Some(statement),
            _ => None,
        })
        .expect("the block-less child is an expression statement");
    let expression = statement.first_expression().expect("a call chain");
    let head = expression.head().expect("a head");
    assert_eq!(head.text(), "ReusableChild");
    let tails = expression.tails();
    assert_eq!(tails.len(), 3, "A() , .reuseId , ('a')");
    assert_eq!(tails[0].kind(), ExprTailKind::Call);
    assert_eq!(tails[1].kind(), ExprTailKind::Member);
    assert_eq!(tails[1].member_name().as_deref(), Some("reuseId"));
    assert_eq!(tails[2].kind(), ExprTailKind::Call);
    assert_eq!(tails[2].argument_count(), 1);
}

/// `@Extend`'s in-block attribute assignment: `extend_attribute_statement` is a chain and
/// nothing else, so it carries the same [`BuilderAttribute`] links a builder statement does.
#[test]
fn an_extend_attribute_statement_carries_the_chain_it_writes_in_the_block() {
    let source = "\
@Extend(Text) function bold(size: number) {
  .fontWeight(FontWeight.Bold)
  .fontSize(size)
}
";
    let tree = parse(source);
    let statements: Vec<ExtendAttributeStatement> = tree
        .statement_items()
        .into_iter()
        .filter_map(|item| match item.statement_shape() {
            Some(StatementShape::ExtendAttribute(statement)) => Some(statement),
            _ => None,
        })
        .collect();
    assert_eq!(
        statements.len(),
        1,
        "both `.` links are one attribute chain, not two statements"
    );
    let links = statements[0].attributes();
    assert_eq!(
        links.iter().map(BuilderAttribute::name).collect::<Vec<_>>(),
        vec!["fontWeight", "fontSize"],
        "the chain is in source order"
    );
    assert_eq!(links[0].argument_count(), 1);
    assert_eq!(links[1].argument_count(), 1);
    assert!(statements[0].has_attribute("fontSize"));
    assert_eq!(
        statements[0].attribute("fontWeight").unwrap().span().0,
        source.find(".fontWeight").unwrap()
    );
    assert_eq!(
        statements[0].span().0,
        source.find(".fontWeight").unwrap(),
        "the statement starts at its first `.`"
    );
}

/// Conservation over the corpus: every `.` under a `builder_statement` must fall inside
/// exactly one [`BuilderAttribute`] span, so a chain link the payload's walk missed turns the
/// test red instead of disappearing. This is the assertion that catches the
/// `property_identifier`-is-a-node mistake (measured as `2714 builder statement(s) /
/// 0 attribute(s)` before it was handled).
///
/// The line it prints is the reading `QUERY-M5M6.md` §5.3 pinned:
/// `3591 builder statement(s), 4054 attribute(s) ... 0 missed`.
#[test]
fn every_dot_in_a_builder_statement_belongs_to_an_attribute() {
    let mut files = 0usize;
    let mut statements = 0usize;
    let mut links = 0usize;
    let mut missed: Vec<String> = Vec::new();
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        for item in tree.statement_items() {
            let Some(StatementShape::Builder(builder)) = item.statement_shape() else {
                continue;
            };
            statements += 1;
            let Some(name) = builder.name() else {
                missed.push(format!(
                    "{}: builder statement at {} has no name",
                    path.display(),
                    builder.span().0
                ));
                continue;
            };
            let _ = name;
            let chain = builder.attributes();
            links += chain.len();
            let spans: Vec<(usize, usize)> = chain.iter().map(BuilderAttribute::span).collect();
            for token in structural_tokens(item.raw_node()) {
                if token.kind() != SyntaxKind::DOT {
                    continue;
                }
                let at = usize::from(token.text_range().start());
                if !spans.iter().any(|(start, end)| at >= *start && at < *end) {
                    missed.push(format!(
                        "{}: DOT at {at} is in no attribute",
                        path.display()
                    ));
                }
            }
        }
    }
    assert!(
        files > 0 && statements > 0 && links > 0,
        "the corpus walk found nothing: {files} files, {statements} statements, {links} links"
    );
    assert!(
        missed.is_empty(),
        "{} missed chain link(s): {:?}",
        missed.len(),
        &missed[..missed.len().min(5)]
    );
    eprintln!(
        "attribute gate: {statements} builder statement(s), {links} attribute(s) over {files} file(s), 0 missed"
    );
}

/// Conservation for [`SyntaxTree::statement_items`]: the whole-file statement walk must see
/// **exactly** the statement nodes the tree holds, one shape per node. On the whole fixture
/// corpus the number of `builder_statement`s the walk turns into [`StatementShape::Builder`]
/// must equal the number of `BUILDER_STATEMENT` nodes, and the same for expressions -- which is
/// what pins "the query layer's node set did not change" when it moved from a raw
/// `descendants()` walk to this one.
#[test]
fn the_statement_walk_sees_every_builder_and_expression_statement() {
    let mut files = 0usize;
    let mut statements = 0usize;
    let mut builders = 0usize;
    let mut expressions = 0usize;
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        let raw = |kind: SyntaxKind| {
            tree.root_node()
                .descendants()
                .filter(|node| node.kind() == kind)
                .count()
        };
        let shapes: Vec<StatementShape> = tree
            .statement_items()
            .into_iter()
            .filter_map(|item| item.statement_shape())
            .collect();
        statements += shapes.len();
        let walked_builders = shapes
            .iter()
            .filter(|shape| matches!(shape, StatementShape::Builder(_)))
            .count();
        let walked_expressions = shapes
            .iter()
            .filter(|shape| matches!(shape, StatementShape::Expression(_)))
            .count();
        builders += walked_builders;
        expressions += walked_expressions;
        assert_eq!(
            walked_builders,
            raw(SyntaxKind::BUILDER_STATEMENT),
            "{}: builder statements",
            path.display()
        );
        assert_eq!(
            walked_expressions,
            raw(SyntaxKind::EXPRESSION_STATEMENT),
            "{}: expression statements",
            path.display()
        );
    }
    assert!(
        files > 0 && builders > 0 && expressions > 0,
        "the corpus walk found nothing: {files} files, {builders} builder, {expressions} expression"
    );
    eprintln!(
        "statement walk: {statements} statement(s) over {files} file(s), {builders} builder, {expressions} expression"
    );
}

/// The label an **independent** raw-kind table gives a statement — the S7
/// `facts::statement_label` table plus the two shapes D10d added (`empty`,
/// `for-of` is already there). The gate compares this against the facade's
/// answer on the whole corpus, so neither side can drift alone.
fn raw_statement_label(item: &Item) -> &'static str {
    use SyntaxKind::*;
    let node = item.raw_node();
    let tokens = || {
        node.descendants_with_tokens()
            .filter_map(|element| element.into_token())
    };
    match node.kind() {
        IF_STATEMENT => "if",
        FOR_STATEMENT => "for",
        FOR_IN_STATEMENT => {
            if tokens().any(|token| token.kind() == OF_KW) {
                "for-of"
            } else {
                "for-in"
            }
        }
        WHILE_STATEMENT => "while",
        DO_STATEMENT => "do-while",
        SWITCH_STATEMENT => "switch",
        TRY_STATEMENT => "try",
        RETURN_STATEMENT => "return",
        THROW_STATEMENT => "throw",
        BREAK_STATEMENT => "break",
        CONTINUE_STATEMENT => "continue",
        STATEMENT_BLOCK => "block",
        EXPRESSION_STATEMENT => "expr",
        LABELED_STATEMENT => "labeled",
        WITH_STATEMENT => "with",
        DEBUGGER_STATEMENT => "debugger",
        BUILDER_STATEMENT => "builder",
        EXTEND_ATTRIBUTE_STATEMENT => "extend-attribute",
        ERROR_STATEMENT => "error",
        STATEMENT => {
            if tokens().any(|token| token.kind() == EMPTY_STATEMENT) {
                "empty"
            } else {
                "unknown"
            }
        }
        _ => "declaration",
    }
}

/// The facade's own label for a shape.
fn shape_statement_label(shape: &StatementShape) -> &'static str {
    match shape {
        StatementShape::ForIn(statement) => match statement.kind() {
            Some(ForInOf::Of) => "for-of",
            _ => "for-in",
        },
        other => match other.kind() {
            StatementKind::If => "if",
            StatementKind::For => "for",
            StatementKind::While => "while",
            StatementKind::DoWhile => "do-while",
            StatementKind::Switch => "switch",
            StatementKind::Try => "try",
            StatementKind::Return => "return",
            StatementKind::Throw => "throw",
            StatementKind::Break => "break",
            StatementKind::Continue => "continue",
            StatementKind::Block => "block",
            StatementKind::Expression => "expr",
            StatementKind::Labeled => "labeled",
            StatementKind::With => "with",
            StatementKind::Debugger => "debugger",
            StatementKind::Empty => "empty",
            StatementKind::Builder => "builder",
            StatementKind::ExtendAttribute => "extend-attribute",
            StatementKind::Error => "error",
            StatementKind::Other => "unknown",
            StatementKind::ForIn => "for-in",
        },
    }
}

/// Conservation over the corpus: **every** item is either a declaration (no
/// shape) or a statement whose shape the facade names, and the name agrees with
/// a raw-kind table derived independently inside the test.
#[test]
fn every_item_in_the_fixture_corpus_answers_the_statement_shape_the_grammar_wrote() {
    let mut counts: std::collections::BTreeMap<&'static str, usize> =
        std::collections::BTreeMap::new();
    let mut declarations = 0usize;
    let mut files = 0usize;
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        // **Every** statement, not just the top level: the shapes that a real
        // component file only ever writes inside a method body (`for`, `return`,
        // `try`, …) have to be exercised on real input too. A `STATEMENT` node is
        // what `items_of` collapses, so unwrapping one is the same construction
        // the facade uses.
        for node in tree.root_node().descendants() {
            if node.kind() != SyntaxKind::STATEMENT {
                continue;
            }
            let item = Item::new(unwrap_node(&node));
            let is_declaration = !matches!(item.kind(), ItemKind::Statement | ItemKind::Error);
            let shape = item.statement_shape();
            if is_declaration {
                declarations += 1;
                assert!(
                    shape.is_none(),
                    "{}: a declaration answered a shape ({:?})",
                    path.display(),
                    item.kind()
                );
                continue;
            }
            let shape = shape.unwrap_or_else(|| {
                panic!(
                    "{}: statement {:?} answered no shape",
                    path.display(),
                    item.debug_name()
                )
            });
            assert_eq!(
                shape_statement_label(&shape),
                raw_statement_label(&item),
                "{}: {:?}",
                path.display(),
                item.debug_name()
            );
            assert_ne!(
                shape.kind(),
                StatementKind::Other,
                "{}: {:?} fell into `Other`",
                path.display(),
                item.debug_name()
            );
            *counts.entry(shape_statement_label(&shape)).or_default() += 1;
        }
    }
    println!("statement shapes over {files} file(s): {declarations} declaration(s)");
    for (label, count) in &counts {
        println!("  {label:16} {count}");
    }
    let statements: usize = counts.values().sum();
    println!("  {:<16} {statements}", "total");
    // Measured on `fixtures/**` (3140 parseable files; 2026-12-05 task-255 de-dup removed
    // the 40x alias copies of four files), every `STATEMENT` node in every tree: 71 293
    // statements over the same 13 shapes. The floor pins *coverage*,
    // not a target, and the shape-count assertion is what catches a regression
    // that collapses several rules into one answer.
    assert!(statements > 70_000, "only {statements} statements");
    assert!(
        counts.len() >= 10,
        "only {} distinct statement shapes over the corpus",
        counts.len()
    );
    assert!(!counts.contains_key("unknown"), "an unclassified statement");
}

// -------------------------------------------- D10d: class element kinds

#[test]
fn a_class_element_answers_its_kind_its_modifiers_and_its_payloads() {
    let source = r#"class C extends B implements I {
  @Dec field: string = 'x';
  static readonly sfield = 1;
  private count?: number;
  constructor(a: number) { super(); }
  build(x: number): void { return; }
  get value(): number { return 1; }
  set value(v: number) {}
  static { init(); }
  async *gen(): AsyncGenerator<number> { yield 1; }
  [key: string]: unknown;
  #priv = 2;
  method2() {}
}"#;
    let items = items_of_source(source);
    let members: Vec<Member> = items[0].members().collect();
    let kinds: Vec<ClassElementKind> = members
        .iter()
        .map(|member| member.class_element_kind())
        .collect();
    use ClassElementKind::*;
    assert_eq!(
        kinds,
        [
            Field,
            Field,
            Field,
            Constructor,
            Method,
            Getter,
            Setter,
            StaticBlock,
            Method,
            IndexSignature,
            Field,
            Method,
        ]
    );

    // A field: its type and its initial value, and no modifiers.
    let field = &members[0];
    assert_eq!(field.type_annotation().expect("a type").text(), "string");
    assert_eq!(field.initializer().expect("an init").text(), "'x'");
    assert!(!field.is_static());
    assert!(!field.is_readonly());
    assert!(field.accessibility().is_none());
    assert!(!field.is_optional());

    // `static readonly sfield = 1`
    let sfield = &members[1];
    assert!(sfield.is_static());
    assert!(sfield.is_readonly());
    assert!(sfield.type_annotation().is_none());
    assert_eq!(sfield.initializer().expect("an init").text(), "1");

    // `private count?: number`
    let count = &members[2];
    assert_eq!(count.accessibility(), Some(Accessibility::Private));
    assert!(count.is_optional());
    assert_eq!(count.type_annotation().expect("a type").text(), "number");
    assert!(count.initializer().is_none());

    // The constructor, and the method payloads `Member` already had.
    assert_eq!(members[3].name().as_deref(), Some("constructor"));
    assert_eq!(members[4].parameters().count(), 1);
    assert_eq!(
        members[4].parameters().next().unwrap().name().as_deref(),
        Some("x")
    );
    assert_eq!(
        members[4].return_type().expect("a return type").text(),
        "void"
    );

    // Generators: `async *gen()` is a `Method`, and both modifier bits are tokens.
    assert!(members[8].is_async());
    assert!(members[8].is_generator());
    assert_eq!(members[8].class_element_kind(), Method);
    assert!(!members[8].is_static());

    // A static block is a member with a body, not a method with no parameters.
    assert_eq!(members[7].class_element_kind(), StaticBlock);
    assert!(members[7].is_static());
    assert!(members[7].name().is_none());

    // A private name is a `PRIVATE_PROPERTY_IDENTIFIER` and still answers a name.
    assert_eq!(members[10].name().as_deref(), Some("#priv"));

    // An interface member is a field or a method by the same rule.
    let items = items_of_source("interface I2 { field: number; method(x: string): void; }");
    let members: Vec<Member> = items[0].members().collect();
    assert_eq!(members[0].class_element_kind(), Field);
    assert_eq!(members[1].class_element_kind(), Method);
    assert!(members[1].is_method());
    assert_eq!(members[1].parameters().count(), 1);

    // An interface call signature is its own kind.
    let items = items_of_source("interface I3 { (x: number): string; }");
    let members: Vec<Member> = items[0].members().collect();
    assert_eq!(members[0].class_element_kind(), CallSignature);

    // Enum members, with and without an initialiser.
    let items = items_of_source("enum E { A, B = 2 }");
    let members: Vec<Member> = items[0].members().collect();
    assert_eq!(members[0].class_element_kind(), EnumMember);
    assert!(members[0].initializer().is_none());
    assert_eq!(members[1].class_element_kind(), EnumMember);
    assert_eq!(members[1].initializer().expect("an init").text(), "2");
}

#[test]
fn every_member_in_the_fixture_corpus_answers_a_class_element_kind() {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut members_seen = 0usize;
    for (path, _text, tree) in corpus_trees() {
        for item in tree.items() {
            for member in item.members() {
                members_seen += 1;
                let kind = member.class_element_kind();
                assert_ne!(
                    kind,
                    ClassElementKind::Other,
                    "{}: member {:?} fell into `Other`",
                    path.display(),
                    member.debug_name()
                );
                *counts.entry(format!("{kind:?}")).or_default() += 1;
            }
        }
    }
    println!("class element kinds over the corpus: {members_seen} member(s)");
    for (kind, count) in &counts {
        println!("  {kind:16} {count}");
    }
    assert!(members_seen > 1_000, "only {members_seen} members");
}

// ------------------------------------------------ D10d: import / export

#[test]
fn an_import_answers_its_specifiers_names_and_source() {
    // Default import.
    let items = items_of_source("import def from 'a';");
    let import = &items[0];
    assert_eq!(import.kind(), ItemKind::Import);
    assert_eq!(import.import_default().as_deref(), Some("def"));
    assert_eq!(import.import_namespace(), None);
    assert!(import.import_specifiers().is_empty());
    assert_eq!(import.import_source().as_deref(), Some("a"));
    assert!(!import.is_type_only_import());
    assert!(!import.is_side_effect_import());
    assert_eq!(import.import_equals(), None);

    // Namespace import.
    let items = items_of_source("import * as ns from 'b';");
    assert_eq!(items[0].import_namespace().as_deref(), Some("ns"));
    assert_eq!(items[0].import_default(), None);
    assert_eq!(items[0].import_source().as_deref(), Some("b"));

    // Named imports: the two names are separate answers.
    let items = items_of_source("import { a, b as c, type d } from 'c';");
    let specifiers = items[0].import_specifiers();
    assert_eq!(specifiers.len(), 3);
    assert_eq!(specifiers[0].imported().as_deref(), Some("a"));
    assert_eq!(specifiers[0].local().as_deref(), Some("a"));
    assert!(!specifiers[0].is_renamed());
    assert!(!specifiers[0].is_type_only());
    assert_eq!(specifiers[1].imported().as_deref(), Some("b"));
    assert_eq!(specifiers[1].local().as_deref(), Some("c"));
    assert!(specifiers[1].is_renamed());
    assert_eq!(specifiers[2].imported().as_deref(), Some("d"));
    assert_eq!(specifiers[2].local().as_deref(), Some("d"));
    assert!(specifiers[2].is_type_only());
    assert_eq!(
        text_at(
            "import { a, b as c, type d } from 'c';",
            specifiers[1].span()
        ),
        "b as c"
    );
    assert_eq!(items[0].import_source().as_deref(), Some("c"));

    // Default + named.
    let items = items_of_source("import def2, { e } from 'd';");
    assert_eq!(items[0].import_default().as_deref(), Some("def2"));
    assert_eq!(items[0].import_specifiers().len(), 1);
    assert_eq!(items[0].import_source().as_deref(), Some("d"));

    // Side-effect import and `import type`.
    let items = items_of_source("import 'side-effect';");
    assert!(items[0].is_side_effect_import());
    assert_eq!(items[0].import_default(), None);
    assert_eq!(items[0].import_source().as_deref(), Some("side-effect"));

    let items = items_of_source("import type { F } from 'e';");
    assert!(items[0].is_type_only_import());
    assert_eq!(
        items[0].import_specifiers()[0].local().as_deref(),
        Some("F")
    );

    // TypeScript's `import x = require('x')`.
    let items = items_of_source("import req = require('m');");
    assert_eq!(items[0].import_equals().as_deref(), Some("req"));
    assert_eq!(items[0].import_source().as_deref(), Some("m"));
    assert!(!items[0].is_side_effect_import());

    // The module specifier is the **cooked** value, not the spelling.
    let items = items_of_source("import a from 'x\\u0041y';");
    assert_eq!(items[0].import_source().as_deref(), Some("xAy"));
}

#[test]
fn an_export_answers_its_specifiers_names_and_source() {
    // `export * from 'x'`
    let items = items_of_source("export * from 'f';");
    assert!(items[0].is_export_all());
    assert_eq!(items[0].export_namespace(), None);
    assert_eq!(items[0].export_source().as_deref(), Some("f"));
    assert!(items[0].export_specifiers().is_empty());
    assert!(!items[0].is_default_export());

    // `export * as ns from 'x'` — a star re-export *with* a name is not
    // `is_export_all`.
    let items = items_of_source("export * as nsn from 'g';");
    assert!(!items[0].is_export_all());
    assert_eq!(items[0].export_namespace().as_deref(), Some("nsn"));
    assert_eq!(items[0].export_source().as_deref(), Some("g"));

    // `export { a, i as j } from 'h'` — local vs exported name.
    let items = items_of_source("export { h, i as j } from 'h';");
    let specifiers = items[0].export_specifiers();
    assert_eq!(specifiers.len(), 2);
    assert_eq!(specifiers[0].local().as_deref(), Some("h"));
    assert_eq!(specifiers[0].exported().as_deref(), Some("h"));
    assert!(!specifiers[0].is_renamed());
    assert_eq!(specifiers[1].local().as_deref(), Some("i"));
    assert_eq!(specifiers[1].exported().as_deref(), Some("j"));
    assert!(specifiers[1].is_renamed());
    assert_eq!(items[0].export_source().as_deref(), Some("h"));

    // `export { k };` — a local re-export with no module specifier.
    let items = items_of_source("export { k };");
    assert_eq!(items[0].export_specifiers().len(), 1);
    assert_eq!(items[0].export_source(), None);

    // `export type { L } from 'l'`
    let items = items_of_source("export type { L } from 'l';");
    assert!(items[0].is_type_only_export());
    assert_eq!(
        items[0].export_specifiers()[0].local().as_deref(),
        Some("L")
    );
    assert_eq!(items[0].export_source().as_deref(), Some("l"));

    // `export default function fn() {}` — the payload is a declaration.
    let items = items_of_source("export default function fn() {}");
    assert!(items[0].is_default_export());
    assert_eq!(
        items[0].declaration().expect("a declaration").kind(),
        ItemKind::Function
    );
    assert!(items[0].default_export_expression().is_none());

    // `export default 42` — the payload is an expression.
    let items = items_of_source("export default 42;");
    assert!(items[0].is_default_export());
    assert_eq!(
        items[0]
            .default_export_expression()
            .expect("an expression")
            .text(),
        "42"
    );

    // `export default class {}` — the grammar writes a class *expression*.
    let items = items_of_source("export default class {}");
    assert_eq!(
        items[0]
            .default_export_expression()
            .expect("an expression")
            .text(),
        "class {}"
    );

    // `export const q = 1;` — a declaration export: no specifiers, no source.
    let items = items_of_source("export const q = 1;");
    assert!(!items[0].is_default_export());
    assert!(items[0].export_specifiers().is_empty());
    assert_eq!(items[0].export_source(), None);
    assert_eq!(
        items[0]
            .declaration()
            .expect("a declaration")
            .variable_kind(),
        Some(VarKind::Const)
    );

    // `export = foo;` and `export as namespace NS;`
    let items = items_of_source("export = foo;");
    assert_eq!(
        items[0].export_assignment().expect("an expression").text(),
        "foo"
    );
    let items = items_of_source("export as namespace NS;");
    assert_eq!(items[0].export_as_namespace().as_deref(), Some("NS"));
}

#[test]
fn every_import_and_export_in_the_fixture_corpus_answers_its_source() {
    let mut modules = 0usize;
    let mut with_source = 0usize;
    let mut specifiers = 0usize;
    for (path, _text, tree) in corpus_trees() {
        for item in tree.items() {
            match item.kind() {
                ItemKind::Import => {
                    modules += 1;
                    if item.import_source().is_some() {
                        with_source += 1;
                    } else {
                        // Every import form the grammar has writes a module
                        // specifier; a missing one means the tree lost it.
                        panic!("{}: import without a module specifier", path.display());
                    }
                    specifiers += item.import_specifiers().len();
                }
                ItemKind::Export => {
                    // An export's source is optional by design (`export { a }`),
                    // but a specifier must always name something.
                    for specifier in item.export_specifiers() {
                        assert!(
                            specifier.local().is_some(),
                            "{}: export specifier without a name",
                            path.display()
                        );
                        specifiers += 1;
                    }
                    if item.is_export_all() {
                        assert!(
                            item.export_source().is_some(),
                            "{}: `export *` without a source",
                            path.display()
                        );
                        modules += 1;
                        with_source += 1;
                    }
                }
                _ => {}
            }
        }
    }
    println!(
        "module declarations over the corpus: {modules} import-star(s), {with_source} with a source, {specifiers} specifier(s)"
    );
    assert!(modules > 500, "only {modules} module declarations");
    assert!(specifiers > 1_000, "only {specifiers} specifiers");
}

// -------------------------------------------- D10d: suffix step payloads

#[test]
fn a_suffix_step_answers_its_payload() {
    let source = "const a = f(1, ...xs);";
    let tree = parse(source);
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    let tails = expression.tails();
    assert_eq!(tails.len(), 1);
    assert_eq!(tails[0].kind(), ExprTailKind::Call);
    assert_eq!(tails[0].call_arguments().len(), 1);
    assert_eq!(tails[0].call_arguments()[0].text(), "1");
    assert!(!tails[0].is_optional_chain());
    assert!(tails[0].member_name().is_none());
    assert!(tails[0].subscript_index().is_none());
    // The `ARGUMENTS` node is reachable for callers that key by span.
    let arguments = tails[0].call_arguments_node().expect("an arguments node");
    assert_eq!(
        text_at(source, super::content_span(&arguments)),
        "(1, ...xs)"
    );

    // Member steps carry the property name; `?.` is a token kind.
    let tree = parse("const b = obj.prop;");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    let tails = expression.tails();
    assert_eq!(tails[0].kind(), ExprTailKind::Member);
    assert_eq!(tails[0].member_name().as_deref(), Some("prop"));
    assert!(!tails[0].is_optional_chain());
    assert!(tails[0].call_arguments().is_empty());

    let tree = parse("const c = obj?.prop?.deep;");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    let tails = expression.tails();
    assert_eq!(tails.len(), 2);
    assert!(tails[0].is_optional_chain());
    assert_eq!(tails[0].member_name().as_deref(), Some("prop"));
    assert!(tails[1].is_optional_chain());
    assert_eq!(tails[1].member_name().as_deref(), Some("deep"));

    // Subscripts carry the index expression.
    let tree = parse("const d = t[0];");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    let tails = expression.tails();
    assert_eq!(tails[0].kind(), ExprTailKind::Subscript);
    assert_eq!(tails[0].subscript_index().expect("an index").text(), "0");
    assert!(!tails[0].is_optional_chain());

    let tree = parse("const e = t?.[k];");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    let tails = expression.tails();
    assert!(tails[0].is_optional_chain());
    assert_eq!(tails[0].subscript_index().expect("an index").text(), "k");

    // The folded view (`SuffixExpression`) answers the same four questions.
    let tree = parse("const g = f(1).g;");
    let expression = tree.declarators().next().unwrap().initializer().unwrap();
    let restored = expression.tree();
    let suffixes = restored.suffixes();
    assert_eq!(suffixes.len(), 2);
    assert_eq!(suffixes[0].operator(), SuffixOp::Call);
    assert_eq!(suffixes[0].call_arguments().len(), 1);
    assert_eq!(suffixes[1].operator(), SuffixOp::Member);
    assert_eq!(suffixes[1].member_name().as_deref(), Some("g"));
}

// ---------------------------------- D10d: the ASI span defect (fix + gate)

#[test]
fn an_asi_statement_span_stops_at_its_last_real_token() {
    // `oxc` answers 246..275 for this statement (`ETS2AIM-PHASE2` §1.2). Before
    // D10d the facade answered the node's raw range, which reaches past the
    // comment the export rule absorbed.
    let source = "export const helperConst: number = 2\n// CLASS_COMMENT\n";
    let tree = parse(source);
    let item = tree.items().next().expect("one item");
    assert_eq!(item.span(), (0, 36));
    assert_eq!(
        text_at(source, item.span()),
        "export const helperConst: number = 2"
    );
    assert_eq!(item.text(), "export const helperConst: number = 2");
    let declaration = item.declaration().expect("the wrapped declaration");
    assert_eq!(declaration.span(), (7, 36));
    assert_eq!(
        text_at(source, declaration.span()),
        "const helperConst: number = 2"
    );
    // The zero-width ASI marker sits *after* the absorbed trivia; the trim must
    // not be the marker's offset.
    assert!(declaration
        .semicolon()
        .expect("a semicolon verdict")
        .is_inserted());

    // The same mechanism on a `type` alias: `oxc` answers 1238..1264 in the
    // corpus; the shape here is the same, one line shorter.
    let source = "type LocalAlias = 'a' | 'b'\n";
    let tree = parse(source);
    let item = tree.items().next().expect("one item");
    assert_eq!(item.span(), (0, 27));
    assert_eq!(text_at(source, item.span()), "type LocalAlias = 'a' | 'b'");

    let source = "let a = 1\n// c\n";
    let tree = parse(source);
    assert_eq!(tree.items().next().unwrap().span(), (0, 9));

    let source = "const TAB: number = 16\n";
    let tree = parse(source);
    assert_eq!(tree.items().next().unwrap().span(), (0, 22));

    // A `;`-terminated statement is unaffected: the trim only ever removes
    // trivia the rule absorbed.
    let source = "let a = 1;\n// c\n";
    let tree = parse(source);
    assert_eq!(tree.items().next().unwrap().span(), (0, 10));
}

/// **The gate that would have caught it.** Before D10d `Item::text()` returned
/// the node's raw text and `Item::span()` the node's raw range, so the
/// conservation gate (`text_at(span) == text()`) compared two untrimmed things
/// and was blind to absorbed trivia. This one asserts the two independent
/// properties that were violated:
///
/// 1. an item's (and its inner declaration's) text never ends in trivia —
///    `trim_end` is idempotent, and the last byte is not a line terminator or a
///    comment byte;
/// 2. when ASI inserted the semicolon, the item's end is the end of its last
///    declarator, i.e. **before** the marker's offset.
#[test]
fn an_item_span_in_the_fixture_corpus_never_ends_in_absorbed_trivia() {
    let mut items = 0usize;
    let mut asi_declarations = 0usize;
    let mut trimmed = 0usize;
    for (path, text, tree) in corpus_trees() {
        for item in tree.items() {
            items += 1;
            check_item_span(&path, &text, &item, &mut trimmed);

            // The inner declaration sits one level down for `export …` /
            // `declare …` and is where the `_SEMICOLON` marker lives.
            let Some(declaration) = item.declaration() else {
                continue;
            };
            check_item_span(&path, &text, &declaration, &mut trimmed);
            if let Some(Semicolon::Inserted { offset }) = declaration.semicolon() {
                asi_declarations += 1;
                let last = declaration
                    .declarators()
                    .last()
                    .map(|declarator| declarator.span().1)
                    .or_else(|| declaration.type_alias_type().map(|ty| ty.span().1))
                    .unwrap_or(declaration.span().1);
                assert_eq!(
                    declaration.span().1,
                    last,
                    "{}: ASI declaration ends at {} — past its last payload at {} (marker at {})",
                    path.display(),
                    declaration.span().1,
                    last,
                    u32::from(offset)
                );
            }
        }
    }
    println!(
        "span gate (D10d): {items} item(s), {trimmed} span(s) shorter than the node's raw range, {asi_declarations} ASI declaration(s)"
    );
    assert!(items > 10_000, "only {items} items");
    // At least the three measured fixtures (`barrel-comment`,
    // `configuration-page`, and the `type` alias) must exercise the trim, or this
    // gate proves nothing.
    assert!(
        trimmed > 0,
        "no item span needed trimming — the gate is vacuous"
    );
}

fn check_item_span(path: &Path, text: &str, item: &Item, trimmed: &mut usize) {
    let span = item.span();
    let bytes = text_at(text, span);
    assert_eq!(
        bytes,
        item.text(),
        "{}: span is not the entity's text",
        path.display()
    );
    assert_eq!(
        bytes,
        bytes.trim_end(),
        "{}: the span ends in trivia the rule absorbed: {:?}",
        path.display(),
        bytes
    );
    assert!(
        !bytes.is_empty(),
        "{}: an item with an empty span",
        path.display()
    );
    let raw_end = u32::from(item.raw_node().text_range().end()) as usize;
    if span.1 < raw_end {
        *trimmed += 1;
    }
}

// ------------------------------------------------- G1: an operand's category
//
// `ETS2AIM-P3` §2.1 / §3 G1, as a gate. Before this batch `ExprTree::Atom`
// carried only a `Node`, and the one facade constructor (`Expr::new`) requires
// an `EXPRESSION` node — every operand node is `_IDENTIFIER` /
// `PRIMARY_EXPRESSION` / `PARENTHESIZED_EXPRESSION`, so it answered `None` for
// all of them (the probe in `SYNTAX-EXPR-OPERANDS.md` §3 prints that). These
// gates ask the new accessor and assert the **category taken from the tree**:
// no `debug_name`, no `SyntaxKind`, no source-text comparison.

#[test]
fn g1_an_identifier_operand_answers_its_category() {
    let atom = expr_of("const x = a;")
        .tree()
        .atom()
        .expect("`a` is a leaf");
    assert_eq!(atom.kind(), Some(AtomKind::Identifier));
    assert_eq!(atom.identifier().as_deref(), Some("a"));
    assert_eq!(atom.literal(), None, "a name is not a literal");
    assert_eq!(atom.span(), (10, 11));
}

#[test]
fn g1_a_literal_operand_answers_its_category_and_its_value() {
    let tree = expr_of("const u = 1 + 2 * 3;").tree();
    assert!(tree.atom().is_none(), "a binary tree is not a leaf");
    let sum = tree.binary().expect("`+` is the root");
    let one = sum.left().atom().expect("`1` is a leaf");
    assert_eq!(
        one.kind(),
        Some(AtomKind::Literal(LiteralValue::Number {
            text: "1".to_owned(),
            radix: 10,
        }))
    );
    assert_eq!(one.literal_class(), Some(LiteralClass::Number));
    assert_eq!(one.identifier(), None, "a number is not a name");
}

#[test]
fn g1_a_parenthesized_operand_is_penetrated() {
    let tree = expr_of("const x = (a + b) * c;").tree();
    let product = tree.binary().expect("`*` is the root");
    let left = product.left().atom().expect("`(a + b)` is one leaf");
    assert_eq!(left.kind(), Some(AtomKind::Parenthesized));
    assert_eq!(
        left.literal(),
        None,
        "the parens are structure: `(1)` is not a literal"
    );
    let inner = left
        .parenthesized()
        .expect("the parens hold an expression")
        .tree();
    let sum = inner.binary().expect("`+` is the root inside the parens");
    assert_eq!(
        sum.left()
            .atom()
            .and_then(|atom| atom.identifier())
            .as_deref(),
        Some("a")
    );
    assert_eq!(
        sum.right()
            .atom()
            .and_then(|atom| atom.identifier())
            .as_deref(),
        Some("b")
    );
    assert_eq!(
        product
            .right()
            .atom()
            .and_then(|atom| atom.identifier())
            .as_deref(),
        Some("c")
    );
}

#[test]
fn g1_both_operands_of_a_binary_tree_are_classifiable() {
    // `1 + 2 * 3`: the right operand is itself a binary tree, and each of ITS
    // operands answers a category — the nesting the restoration produced.
    let tree = expr_of("const u = 1 + 2 * 3;").tree();
    let right = tree
        .binary()
        .expect("`+` is the root")
        .right()
        .binary()
        .expect("`2 * 3` is the right operand");
    for atom in [right.left().atom(), right.right().atom()] {
        let atom = atom.expect("both operands are leaves");
        assert!(
            matches!(atom.kind(), Some(AtomKind::Literal(_))),
            "a numeric operand answers a literal category"
        );
        assert_eq!(atom.literal_class(), Some(LiteralClass::Number));
    }
}

// ------------------------------------------------- G5: import attribute clause
//
// `ETS2AIM-P3` §3 G5: `import … assert { type: 'json' }` was not merely
// unreadable, it was **undetectable** — nothing on `Item` said a clause was
// there. These accessors answer both halves: which keyword wrote it, and the
// entries it holds.

#[test]
fn g5_an_import_answers_its_attribute_clause() {
    let source = "import data from 'm' assert { type: 'json' };";
    let items = items_of_source(source);
    let item = &items[0];
    assert_eq!(
        item.import_attributes_keyword(),
        Some(ImportAttributesKeyword::Assert)
    );
    let attributes = item.import_attributes();
    assert_eq!(attributes.len(), 1, "`{{ type: 'json' }}` writes one entry");
    assert_eq!(attributes[0].key().as_deref(), Some("type"));
    let value = attributes[0]
        .value()
        .expect("`type: 'json'` writes a value expression");
    assert_eq!(value.literal_class(), Some(LiteralClass::String));
    assert_eq!(
        value.literal(),
        Some(LiteralValue::String("json".to_owned()))
    );
    assert_eq!(text_at(source, attributes[0].span()), "type: 'json'");

    // `with` is the same clause under the current keyword token.
    let with = items_of_source("import data from 'm' with { type: 'json' };");
    assert_eq!(
        with[0].import_attributes_keyword(),
        Some(ImportAttributesKeyword::With)
    );

    // No clause: the accessor says so instead of guessing from the text.
    let plain = items_of_source("import data from 'm';");
    assert_eq!(plain[0].import_attributes_keyword(), None);
    assert!(plain[0].import_attributes().is_empty());
}

#[test]
fn g5_every_attribute_clause_in_the_corpus_answers_its_keyword_and_entries() {
    let mut clauses = 0usize;
    for (path, _text, tree) in corpus_trees() {
        for item in tree.items() {
            let Some(keyword) = item.import_attributes_keyword() else {
                continue;
            };
            clauses += 1;
            let attributes = item.import_attributes();
            assert!(!attributes.is_empty(), "{path:?}: a clause with no entries");
            for attribute in &attributes {
                assert!(attribute.key().is_some(), "{path:?}: an entry with no key");
                assert!(
                    attribute.value().is_some(),
                    "{path:?}: an entry with no value"
                );
            }
            println!("{path:?}: {keyword:?} with {} entry(ies)", attributes.len());
        }
    }
    assert!(
        clauses >= 2,
        "the corpus writes the `assert {{ … }}` form at least twice"
    );
}
// The rest of the leaf forms, so `AtomKind` is measured rather than asserted:
// every variant a plain initializer can reach answers its own category, and the
// two payload kinds (`Literal` / `Parenthesized`) are pinned where they differ.
#[test]
fn g1_the_other_leaf_forms_answer_their_category() {
    fn kind_of(source: &str) -> Option<AtomKind> {
        expr_of(source).tree().atom().and_then(|atom| atom.kind())
    }

    assert_eq!(
        kind_of("const v = this.x;"),
        None,
        "a call/member tree is not a leaf"
    );
    assert_eq!(
        expr_of("const v = this.x;")
            .tree()
            .suffixes()
            .first()
            .and_then(|suffix| suffix.base().atom())
            .and_then(|atom| atom.kind()),
        Some(AtomKind::This)
    );
    assert_eq!(
        kind_of("const t = true;"),
        Some(AtomKind::Literal(LiteralValue::Boolean(true)))
    );
    assert_eq!(
        kind_of("const s = 'str';"),
        Some(AtomKind::Literal(LiteralValue::String("str".to_owned())))
    );
    assert_eq!(kind_of("const a = [1];"), Some(AtomKind::Array));
    assert_eq!(kind_of("const o = { a: 1 };"), Some(AtomKind::Object));
    assert_eq!(kind_of("const n = new Foo(1);"), Some(AtomKind::New));
    assert_eq!(kind_of("const f = () => 1;"), Some(AtomKind::ArrowFunction));

    // `(1)` keeps the parens as structure, and the literal is one level in.
    let atom = expr_of("const p = (1);").tree().atom().expect("a leaf");
    assert_eq!(atom.kind(), Some(AtomKind::Parenthesized));
    let inner = atom.parenthesized().expect("the parens hold an expression");
    assert_eq!(inner.literal_class(), Some(LiteralClass::Number));
}
// The remaining leaf forms, each one shape the grammar can leave in leaf
// position. `Super` and `Yield` are the two this file cannot reach from a
// top-level initializer: `super.m` only parses inside a class body (G2's gap),
// and a bare `yield;` only parses inside a generator body (G4's gap).
#[test]
fn g1_the_remaining_leaf_forms_answer_their_category() {
    fn kind_of(source: &str) -> Option<AtomKind> {
        expr_of(source).tree().atom().and_then(|atom| atom.kind())
    }

    assert_eq!(
        kind_of("const f = function () {};"),
        Some(AtomKind::FunctionExpression)
    );
    assert_eq!(
        kind_of("const g = function* () {};"),
        Some(AtomKind::GeneratorFunction)
    );
    assert_eq!(
        kind_of("const c = class {};"),
        Some(AtomKind::ClassExpression)
    );
    // `import.meta` / `new.target` **are** measured here since `SYNTAX-GAP`: the
    // grammar's ordered choice in `primary_expression` now tries `meta_property`
    // before `_identifier`, the same shape C1/C2 gave the five keyword literals.
    // Until then `_identifier` accepted the `import` / `new` keyword and the tree was
    // "identifier + member tail" (`_IDENTIFIER("import")` plus `_EXPR_TAIL >
    // MEMBER_EXPRESSION`), which this gate recorded as a grammar fact; the comment is
    // now the opposite fact, and `a_meta_property_is_a_meta_property` pins the shape.
    assert_eq!(
        kind_of("const m = import.meta;"),
        Some(AtomKind::MetaProperty)
    );
    assert_eq!(
        kind_of("const n = new.target;"),
        Some(AtomKind::MetaProperty)
    );
    assert_eq!(kind_of("const d = $$x;"), Some(AtomKind::DollarBinding));
}

// ------------------------------------------------------- G12–G16: the payloads
//
// `ETS2AIM-P3B` §4.1 measured the ceiling of the `ets2aim` slice: `AtomKind`
// could say "arrow" / "object" / "array" / "new" and nothing else, which blocked
// 2998 / 1558 / 82 / 81 statements. These gates ask the payload accessors and
// assert the **structure taken from the tree** — no `debug_name`, no
// `SyntaxKind`, no source-text comparison, except where the assertion *is* the
// lossless range (`text_at(source, span)` against what the accessor answers).

#[test]
fn g12_an_arrow_answers_its_parameters_and_its_body() {
    // `x => x + 1`: one bare parameter, and an **expression** body.
    let source = "const f = x => x + 1;";
    let atom = expr_of(source).tree().atom().expect("an arrow is a leaf");
    assert_eq!(atom.kind(), Some(AtomKind::ArrowFunction));
    let arrow = atom.arrow_parts().expect("an arrow answers its payload");
    let params = arrow.params();
    assert_eq!(params.len(), 1, "`x =>` writes exactly one parameter");
    assert_eq!(params[0].name().as_deref(), Some("x"));
    assert_eq!(params[0].span(), (10, 11));
    assert!(
        params[0].parameter().is_none(),
        "the bare spelling writes no parameter node"
    );
    assert_eq!(params[0].text(), "x");
    assert!(!arrow.is_async());
    assert!(
        arrow.return_type().is_none(),
        "the bare spelling cannot write one"
    );
    let body = arrow.body().expect("an arrow always has a body");
    assert!(body.is_expression(), "`x => x + 1` has an expression body");
    assert!(body.block().is_none());
    // The body is an `Expr`, so its own tree classifies again.
    let expression = body.expression().expect("the body expression");
    assert_eq!(expression.text(), "x + 1");
    let sum = expression.tree();
    assert_eq!(
        sum.leftmost_atom()
            .map(|node| node.text().to_string())
            .as_deref(),
        Some("x")
    );
    assert_eq!(arrow.span(), (10, 20));
    assert_eq!(arrow.text(), "x => x + 1");

    // `x => { return 1; }`: the **block** body, whose statements are `Item`s.
    let source = "const f = x => { return 1; };";
    let atom = expr_of(source).tree().atom().expect("an arrow is a leaf");
    let arrow = atom.arrow_parts().expect("an arrow");
    assert_eq!(arrow.params().len(), 1);
    let body = arrow.body().expect("a body");
    assert!(!body.is_expression(), "`{{ … }}` is the block spelling");
    assert!(body.expression().is_none());
    let block = body.block().expect("a block body");
    assert_eq!(block.items().count(), 1, "`return 1;` is one item");
    assert_eq!(arrow.text(), "x => { return 1; }");

    // `(a: number, b) => a`: a written parameter list, counted one by one.
    let atom = expr_of("const f = (a: number, b) => a;")
        .tree()
        .atom()
        .expect("an arrow is a leaf");
    let arrow = atom.arrow_parts().expect("an arrow");
    let params = arrow.params();
    assert_eq!(params.len(), 2, "two parameters, not one tuple");
    assert_eq!(params[0].name().as_deref(), Some("a"));
    assert_eq!(params[1].name().as_deref(), Some("b"));
    assert!(
        params[0].parameter().is_some(),
        "the list spelling writes nodes"
    );
    assert_eq!(
        params[0]
            .type_annotation()
            .expect("`a: number` writes a type")
            .text(),
        "number"
    );
    assert!(params[1].type_annotation().is_none());
    assert!(!params[0].is_optional());
    assert!(!params[0].is_rest());

    // `async` and a written return type are answers too.
    let atom = expr_of("const f = async (a) => a;")
        .tree()
        .atom()
        .expect("an arrow is a leaf");
    let arrow = atom.arrow_parts().expect("an arrow");
    assert!(arrow.is_async());
    assert_eq!(arrow.params().len(), 1);

    let atom = expr_of("const f = (a): number => a;")
        .tree()
        .atom()
        .expect("an arrow is a leaf");
    let arrow = atom.arrow_parts().expect("an arrow");
    assert_eq!(
        arrow.return_type().expect("a written return type").text(),
        "number"
    );
}

#[test]
fn g13_an_object_answers_its_entries_and_its_three_key_kinds() {
    // `{ a: 1, b, [k]: 2 }`: identifier key, shorthand, computed key.
    let source = "const o = { a: 1, b, [k]: 2 };";
    let atom = expr_of(source).tree().atom().expect("an object is a leaf");
    assert_eq!(atom.kind(), Some(AtomKind::Object));
    let entries = atom.object_entries();
    assert_eq!(entries.len(), 3);

    // `a: 1` — an identifier key, a value expression, one span.
    assert_eq!(entries[0].kind(), ObjectEntryKind::Pair);
    assert!(!entries[0].computed());
    assert_eq!(
        entries[0].key().expect("`a: 1` writes a key").text(),
        "a",
        "the key is the name, not the pair's text"
    );
    assert!(matches!(
        entries[0].key(),
        Some(ObjectKey::Identifier(name)) if name == "a"
    ));
    assert_eq!(entries[0].value().expect("a value").text(), "1");
    assert_eq!(entries[0].span(), (12, 16));
    assert_eq!(text_at(source, entries[0].span()), "a: 1");

    // `b` — a shorthand: a key and **no** value expression.
    assert_eq!(entries[1].kind(), ObjectEntryKind::Shorthand);
    assert!(entries[1].is_shorthand());
    assert!(!entries[1].is_method());
    assert_eq!(entries[1].key().expect("a shorthand has a key").text(), "b");
    assert!(
        entries[1].value().is_none(),
        "`{{ b }}` writes no value expression: the key carries the name"
    );

    // `[k]: 2` — a computed key, and the key stays a classifiable `Expr`.
    assert!(entries[2].computed());
    assert_eq!(entries[2].kind(), ObjectEntryKind::Pair);
    match entries[2].key().expect("a key") {
        ObjectKey::Computed(expression) => {
            assert_eq!(expression.text(), "k");
            assert_eq!(
                expression.tree().atom().and_then(|atom| atom.identifier()),
                Some("k".to_owned()),
                "the computed key's own atom still classifies"
            );
        }
        other => panic!("expected a computed key, got {other:?}"),
    }
    assert_eq!(entries[2].value().expect("a value").text(), "2");
    assert_eq!(
        entries[2].key().expect("a key").text(),
        "k",
        "the computed key answers its source text, the same rule `Expr::object_keys` uses"
    );
    assert_eq!(entries[2].span(), (21, 27));

    // The other two key families the grammar allows, and the two keyless /
    // valueless entries.
    let atom = expr_of("const o = { 'a': 1, 2: 'b' };")
        .tree()
        .atom()
        .expect("an object is a leaf");
    let entries = atom.object_entries();
    assert!(matches!(
        entries[0].key(),
        Some(ObjectKey::String(ref value)) if value == "a"
    ));
    assert!(
        !entries[0].computed(),
        "a quoted key is written, not computed"
    );
    assert!(matches!(
        entries[1].key(),
        Some(ObjectKey::Number(ref value)) if value == "2"
    ));
    // `#p` — a private name is a token of `_PROPERTY_NAME`, not a node, so it is
    // read off the holder; the whole point of asking is that `{ #p: 1 }` parses.
    let atom = expr_of("const o = { #p: 1 };")
        .tree()
        .atom()
        .expect("an object is a leaf");
    let entries = atom.object_entries();
    assert!(matches!(
        entries[0].key(),
        Some(ObjectKey::Private(ref name)) if name == "#p"
    ));
    assert_eq!(entries[0].key().expect("a key").text(), "#p");

    let atom = expr_of("const o = { ...rest, m() {}, get p() {} };")
        .tree()
        .atom()
        .expect("an object is a leaf");
    let entries = atom.object_entries();
    assert_eq!(entries.len(), 3);
    // `...rest` — no key, and the argument is the value.
    assert!(entries[0].is_spread());
    assert!(entries[0].key().is_none(), "a spread writes no key");
    assert_eq!(
        entries[0].value().expect("the spread argument").text(),
        "rest"
    );
    // `m() {}` — a key and no value: the method body is still the G17 gap.
    assert!(entries[1].is_method());
    assert_eq!(entries[1].key().expect("a method has a key").text(), "m");
    assert!(entries[1].value().is_none());
    assert_eq!(entries[1].accessor(), None);
    // `get p() {}` — the accessor token is read, not guessed from the text.
    assert_eq!(entries[2].accessor(), Some(AccessorKind::Get));
    assert_eq!(entries[2].key().expect("a getter has a key").text(), "p");

    // A non-object answers an empty list, and `kind()` says why.
    let atom = expr_of("const a = [1];")
        .tree()
        .atom()
        .expect("an array is a leaf");
    assert!(atom.object_entries().is_empty());
}

#[test]
fn g14_a_new_answers_its_callee_its_type_arguments_and_its_arguments() {
    let source = "const n = new Map<string, string>([]);";
    let atom = expr_of(source).tree().atom().expect("a new is a leaf");
    assert_eq!(atom.kind(), Some(AtomKind::New));
    let parts = atom.new_parts().expect("a new answers its payload");

    // The callee is a `primary_expression`, handed out as an `Atom` — the same
    // handle every other leaf arrives as, so it classifies the same way.
    let callee = parts.callee().expect("`new` always names a callee");
    assert_eq!(callee.kind(), Some(AtomKind::Identifier));
    assert_eq!(callee.identifier().as_deref(), Some("Map"));
    assert_eq!(callee.span(), (14, 17));
    assert_eq!(callee.text(), "Map");

    // The written type arguments, in source order.
    let types: Vec<String> = parts.type_arguments().iter().map(|ty| ty.text()).collect();
    assert_eq!(types, ["string", "string"]);

    // The arguments, one slot each.
    let arguments = parts.arguments();
    assert_eq!(arguments.len(), 1);
    assert!(parts.has_arguments(), "`new C()` writes an argument list");
    match &arguments[0] {
        Argument::Expression(expression) => assert_eq!(expression.text(), "[]"),
        other => panic!("expected an expression argument, got {other:?}"),
    }
    assert_eq!(parts.span(), (10, 37));
    assert_eq!(parts.text(), "new Map<string, string>([])");

    // `new Foo` — no argument list at all, and that is an answer, not an empty
    // one: `has_arguments` is the bit `0 arguments` would hide.
    let atom = expr_of("const n = new Foo;")
        .tree()
        .atom()
        .expect("a new is a leaf");
    let parts = atom.new_parts().expect("a new");
    assert_eq!(
        parts
            .callee()
            .and_then(|callee| callee.identifier())
            .as_deref(),
        Some("Foo")
    );
    assert!(!parts.has_arguments());
    assert!(parts.arguments().is_empty());
    assert!(parts.type_arguments().is_empty());

    // A spread argument is an argument, not a gap.
    let atom = expr_of("const n = new Foo(1, ...xs);")
        .tree()
        .atom()
        .expect("a new is a leaf");
    let parts = atom.new_parts().expect("a new");
    let arguments = parts.arguments();
    assert_eq!(arguments.len(), 2, "the spread is counted");
    match &arguments[1] {
        Argument::Spread(spread) => {
            assert_eq!(
                spread
                    .argument()
                    .expect("`...xs` spreads an expression")
                    .text(),
                "xs"
            );
            assert_eq!(spread.text(), "...xs");
        }
        other => panic!("expected a spread argument, got {other:?}"),
    }

    // A non-new answers `None`.
    let atom = expr_of("const a = [1];")
        .tree()
        .atom()
        .expect("an array is a leaf");
    assert!(atom.new_parts().is_none());
}

#[test]
fn g15_an_array_answers_its_elements_elisions_included() {
    let source = "const a = [1, ...rest];";
    let atom = expr_of(source).tree().atom().expect("an array is a leaf");
    assert_eq!(atom.kind(), Some(AtomKind::Array));
    let elements = atom.array_elements();
    assert_eq!(elements.len(), 2, "one element and one spread");
    match &elements[0] {
        ArrayElement::Expression(expression) => assert_eq!(expression.text(), "1"),
        other => panic!("expected an element, got {other:?}"),
    }
    match &elements[1] {
        ArrayElement::Spread(spread) => {
            assert_eq!(spread.argument().expect("a spread argument").text(), "rest");
            assert_eq!(spread.span(), (14, 21));
            assert_eq!(text_at(source, spread.span()), "...rest");
        }
        other => panic!("expected a spread element, got {other:?}"),
    }

    // `[1, , 3]` — the empty slot is an element of its own, at the gap the two
    // commas leave.
    let atom = expr_of("const a = [1, , 3];")
        .tree()
        .atom()
        .expect("an array is a leaf");
    let elements = atom.array_elements();
    assert_eq!(elements.len(), 3);
    assert!(matches!(elements[1], ArrayElement::Elision((13, 14))));

    // A trailing comma is a separator, not an elision; `[, a]` opens with one;
    // `[]` has none.
    let atom = expr_of("const a = [1,];")
        .tree()
        .atom()
        .expect("an array is a leaf");
    assert_eq!(atom.array_elements().len(), 1);
    let atom = expr_of("const a = [, 1];")
        .tree()
        .atom()
        .expect("an array is a leaf");
    let elements = atom.array_elements();
    assert!(matches!(elements[0], ArrayElement::Elision((11, 11))));
    assert_eq!(elements.len(), 2);
    let atom = expr_of("const a = [];")
        .tree()
        .atom()
        .expect("an array is a leaf");
    assert!(atom.array_elements().is_empty());

    // A non-array answers an empty list.
    let atom = expr_of("const o = { a: 1 };")
        .tree()
        .atom()
        .expect("an object is a leaf");
    assert!(atom.array_elements().is_empty());
}

#[test]
fn g16_a_cast_answers_the_type_it_names() {
    let atom = expr_of("const v = 1 as Foo;").tree();
    let cast = match atom {
        ExprTree::Cast(cast) => cast,
        other => panic!("expected a cast, got {other:?}"),
    };
    assert_eq!(cast.operator(), CastOp::As);
    assert_eq!(
        cast.cast_type().expect("`as` names a type").text(),
        "Foo",
        "the type the cast names, which `operator()` could not say"
    );
    assert_eq!(
        cast.operand().atom().and_then(|atom| atom.literal_class()),
        Some(LiteralClass::Number)
    );

    // `satisfies` is the same tail with another keyword.
    let tree = expr_of("const v = x satisfies Foo;").tree();
    let ExprTree::Cast(cast) = tree else {
        panic!("expected a cast");
    };
    assert_eq!(cast.operator(), CastOp::Satisfies);
    assert_eq!(cast.cast_type().expect("a type").text(), "Foo");
}

/// Every arrow / object / array / new in `fixtures/` answers its payload.
///
/// The single-file gates above pin the shapes; this one is the measurement that
/// the accessors are total over the corpus, and it is where the counts the
/// report quotes come from. `atom_of_node` is the raw door [`ExprTree::atom`]
/// cannot be for a corpus walk: only a whole initializer has a tree to ask.
#[test]
fn g12_to_g15_every_leaf_payload_in_the_corpus_answers_its_structure() {
    let mut arrows = 0usize;
    let mut bare_parameter_arrows = 0usize;
    let mut expression_bodies = 0usize;
    let mut block_bodies = 0usize;
    let mut objects = 0usize;
    let mut pairs = 0usize;
    let mut shorthands = 0usize;
    let mut methods = 0usize;
    let mut spreads = 0usize;
    let mut computed_keys = 0usize;
    let mut news = 0usize;
    let mut new_without_arguments = 0usize;
    let mut new_with_type_arguments = 0usize;
    let mut arrays = 0usize;
    let mut array_elements = 0usize;
    let mut array_spreads = 0usize;
    let mut elisions = 0usize;

    for (path, text, tree) in corpus_trees() {
        for node in tree.root_node().descendants() {
            let Some(atom) = atom_of_node(&node) else {
                continue;
            };
            match atom.kind() {
                Some(AtomKind::ArrowFunction) => {
                    arrows += 1;
                    let arrow = atom
                        .arrow_parts()
                        .unwrap_or_else(|| panic!("{path:?}: an arrow with no payload"));
                    let params = arrow.params();
                    if params.iter().any(|param| param.parameter().is_none()) {
                        bare_parameter_arrows += 1;
                    }
                    for param in &params {
                        assert!(
                            param.name().is_some() || param.parameter().is_some(),
                            "{path:?}: a parameter that is neither named nor node-backed"
                        );
                        assert!(
                            param.span().0 <= param.span().1,
                            "{path:?}: a parameter span that runs backwards"
                        );
                    }
                    match arrow
                        .body()
                        .unwrap_or_else(|| panic!("{path:?}: an arrow with no body"))
                    {
                        ArrowBody::Expression(_) => expression_bodies += 1,
                        ArrowBody::Block(_) => block_bodies += 1,
                    }
                }
                Some(AtomKind::Object) => {
                    objects += 1;
                    for entry in atom.object_entries() {
                        match entry.kind() {
                            ObjectEntryKind::Pair => {
                                pairs += 1;
                                assert!(entry.key().is_some(), "{path:?}: a pair with no key");
                                assert!(entry.value().is_some(), "{path:?}: a pair with no value");
                                if entry.computed() {
                                    computed_keys += 1;
                                }
                            }
                            ObjectEntryKind::Shorthand => {
                                shorthands += 1;
                                assert!(entry.key().is_some(), "{path:?}: a shorthand with no key");
                            }
                            ObjectEntryKind::Method => {
                                methods += 1;
                                assert!(entry.key().is_some(), "{path:?}: a method with no key");
                            }
                            ObjectEntryKind::Spread => {
                                spreads += 1;
                                assert!(entry.key().is_none(), "{path:?}: a spread with a key");
                                assert!(
                                    entry.value().is_some(),
                                    "{path:?}: a spread with no argument"
                                );
                            }
                        }
                        // Lossless: the span is the entry's own bytes.
                        assert_eq!(
                            text_at(&text, entry.span()),
                            entry.text(),
                            "{path:?}: an entry whose span and text disagree"
                        );
                    }
                }
                Some(AtomKind::New) => {
                    news += 1;
                    let parts = atom
                        .new_parts()
                        .unwrap_or_else(|| panic!("{path:?}: a new with no payload"));
                    let callee = parts
                        .callee()
                        .unwrap_or_else(|| panic!("{path:?}: a new with no callee"));
                    assert!(
                        callee.kind().is_some(),
                        "{path:?}: a callee this layer cannot classify"
                    );
                    if !parts.has_arguments() {
                        new_without_arguments += 1;
                        assert!(
                            parts.arguments().is_empty(),
                            "{path:?}: arguments without a list"
                        );
                    }
                    if !parts.type_arguments().is_empty() {
                        new_with_type_arguments += 1;
                    }
                    for argument in &parts.arguments() {
                        if let Argument::Spread(spread) = argument {
                            assert!(
                                spread.argument().is_some(),
                                "{path:?}: a spread with no argument"
                            );
                        }
                    }
                }
                Some(AtomKind::Array) => {
                    arrays += 1;
                    for element in atom.array_elements() {
                        array_elements += 1;
                        match element {
                            ArrayElement::Expression(_) => {}
                            ArrayElement::Spread(spread) => {
                                array_spreads += 1;
                                assert!(
                                    spread.argument().is_some(),
                                    "{path:?}: a spread element with no argument"
                                );
                            }
                            ArrayElement::Elision((start, end)) => {
                                elisions += 1;
                                assert!(start <= end, "{path:?}: an elision that runs backwards");
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    println!(
        "arrows {arrows} (bare-parameter {bare_parameter_arrows}, expression body \
         {expression_bodies}, block body {block_bodies})"
    );
    println!(
        "objects {objects} (pair {pairs}, shorthand {shorthands}, method {methods}, spread \
         {spreads}, computed key {computed_keys})"
    );
    println!(
        "new {news} (without an argument list {new_without_arguments}, with type arguments \
         {new_with_type_arguments})"
    );
    println!(
        "arrays {arrays} (elements {array_elements}, spreads {array_spreads}, elisions {elisions})"
    );

    // The accessors are total: the corpus writes all four payload kinds.
    // 2026-12-05 (task-255): re-measured on the de-duplicated 3140-file corpus -- arrows
    // 11 152 (bare 100, expression body 1 593, block body 9 559).
    assert!(arrows > 11_000, "the corpus writes 11152 arrows");
    assert!(
        bare_parameter_arrows >= 100,
        "the bare `x =>` spelling is 100 arrows"
    );
    // G22 (`ETS2AIM-ARROWBLOCK`): `arrow_function` now tries `statement_block` before
    // `expression`, so the 4085 `() => {}` that used to read as an empty **object** body are
    // block bodies. Measured here before/after: expression 6_637 -> 2_552, block
    // 20_323 -> 24_408 (same arrow total, 26_960).
    assert!(expression_bodies > 1_500 && block_bodies > 9_500);
    // The same correction moved two counters of this block: the old reading counted the 4085
    // block bodies as **object literals**, which inflated `objects` 21_613 -> 25_698 and turned
    // 186 block bodies into phantom `object_entries()` methods (2 -> 188). Measured after G22:
    // objects 21_613, pairs 54_055, methods 2 (the corpus writes two real object-literal
    // methods); `pairs` / `shorthands` / `spreads` did not move.
    // 2026-12-05 (task-255), de-duplicated corpus: objects 6 858, pairs 16 262, news
    // 3 324, arrays 1 134 (elements 645).
    assert!(objects > 6_800 && pairs > 16_000 && methods >= 2);
    assert!(news > 3_200 && arrays > 1_100 && array_elements > 600);
}

// ------------------------------------------------------ G3: the class head
//
// `ETS2AIM-P3` §3 G3: a `class` could be reached (`Item::members`), its members
// could be classified (D10d), and its body could be walked — but its **head**
// could not be read at all: no `super_class`, no `implements`, no `is_abstract`,
// no `type_parameters`. These gates ask the four new answers on structures taken
// from the tree, one case per spelling the grammar admits, and then on every
// class in `fixtures/**` against an independent raw-node count.

#[test]
fn g3_a_class_answers_its_super_class_in_every_reachable_spelling() {
    let source = "class Plain { }\n\
                  class A extends B { }\n\
                  class C extends ns.B { }\n\
                  class D extends mixin(B) { }\n\
                  class E extends (B) { }\n\
                  class F implements I { }";
    let items = items_of_source(source);
    assert_eq!(items.len(), 6);

    // `class Plain { }` — no heritage, both answers empty.
    assert!(items[0].super_class().is_none());
    assert!(items[0].implements().is_empty());

    // `class A extends B` — the identifier case: name, kind and span all come
    // from the tree, and the span's bytes are the answer's own text.
    let identifier = items[1].super_class().expect("an extends");
    assert_eq!(identifier.kind(), SuperClassKind::Identifier);
    assert_eq!(identifier.identifier().as_deref(), Some("B"));
    assert_eq!(identifier.text(), "B");
    assert_eq!(text_at(source, identifier.span()), "B");
    assert_eq!(identifier.expression().expect("an expression").text(), "B");
    assert!(identifier
        .expression()
        .expect("an expression")
        .tails()
        .is_empty());
    assert!(identifier.type_arguments().is_empty());

    // `class C extends ns.B` — a qualified name: the head is still an
    // identifier, the member access is a tail that answers its own name.
    let qualified = items[2].super_class().expect("an extends");
    assert_eq!(qualified.kind(), SuperClassKind::Qualified);
    assert_eq!(qualified.identifier().as_deref(), Some("ns"));
    assert_eq!(qualified.text(), "ns.B");
    assert_eq!(text_at(source, qualified.span()), "ns.B");
    let tails = qualified.expression().expect("an expression").tails();
    assert_eq!(tails.len(), 1);
    assert_eq!(tails[0].member_name().as_deref(), Some("B"));

    // `class D extends mixin(B)` — the heritage is called.
    let call = items[3].super_class().expect("an extends");
    assert_eq!(call.kind(), SuperClassKind::Call);
    assert_eq!(call.identifier().as_deref(), Some("mixin"));
    assert_eq!(call.text(), "mixin(B)");
    let tails = call.expression().expect("an expression").tails();
    assert_eq!(tails.len(), 1);
    assert_eq!(tails[0].call_arguments().len(), 1);
    assert_eq!(tails[0].call_arguments()[0].text(), "B");

    // `class E extends (B)` — the parens are structure, not a wrapper.
    let parenthesized = items[4].super_class().expect("an extends");
    assert_eq!(parenthesized.kind(), SuperClassKind::Parenthesized);
    assert_eq!(parenthesized.text(), "(B)");
    assert!(parenthesized.head().expect("a head").is_parenthesized());

    // `class F implements I` — an `implements` without an `extends`.
    assert!(items[5].super_class().is_none());
    assert_eq!(items[5].implements().len(), 1);

    // The `export` wrapper is not the declaration: `Item::super_class` looks
    // through it, the same way `members()` does.
    let exported = items_of_source("export class G extends B { }");
    let extends = exported[0].super_class().expect("an extends");
    assert_eq!(extends.identifier().as_deref(), Some("B"));
    assert!(exported[0].implements().is_empty());
}

#[test]
fn g3_a_class_answers_its_implements_one_entry_at_a_time() {
    let source = "class A implements C { }\n\
                  class B implements C, D { }\n\
                  class E implements C<T> { }\n\
                  class F extends B implements C, ns.D<string> { }\n\
                  class G { }";
    let items = items_of_source(source);
    assert_eq!(items.len(), 5);

    // One entry: a plain identifier type.
    let one = items[0].implements();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].text(), "C");
    assert_eq!(text_at(source, one[0].span()), "C");
    assert_eq!(one[0].form(), TyForm::Identifier);
    assert_eq!(one[0].name().as_deref(), Some("C"));
    assert!(one[0].type_arguments().is_empty());

    // Two entries, in source order.
    let two = items[1].implements();
    assert_eq!(
        two.iter().map(|ty| ty.text()).collect::<Vec<_>>(),
        ["C", "D"]
    );

    // A generic entry: `form` says so, and the argument is its own type.
    let generic = items[2].implements();
    assert_eq!(generic.len(), 1);
    assert_eq!(generic[0].text(), "C<T>");
    assert_eq!(text_at(source, generic[0].span()), "C<T>");
    assert_eq!(generic[0].form(), TyForm::Generic);
    assert_eq!(generic[0].name().as_deref(), Some("C"));
    let arguments = generic[0].type_arguments();
    assert_eq!(arguments.len(), 1);
    assert_eq!(arguments[0].text(), "T");

    // `extends` and `implements` are separate answers on the same item, and a
    // nested generic entry keeps its qualified name.
    let mixed = items[3].implements();
    assert_eq!(mixed.len(), 2);
    assert_eq!(mixed[0].text(), "C");
    assert_eq!(mixed[1].text(), "ns.D<string>");
    assert_eq!(mixed[1].form(), TyForm::Generic);
    assert_eq!(mixed[1].name().as_deref(), Some("ns.D"));
    assert_eq!(items[3].super_class().expect("an extends").text(), "B");

    // A class that implements nothing.
    assert!(items[4].implements().is_empty());
}

#[test]
fn g3_an_abstract_class_says_so_and_a_plain_one_does_not() {
    let source = "abstract class A { }\n\
                  class B { }\n\
                  export abstract class C extends B { }\n\
                  declare abstract class D { }\n\
                  abstract class E { abstract m(): void; }\n\
                  interface I { }\n\
                  function f(): void { }";
    let items = items_of_source(source);
    assert_eq!(items.len(), 7);

    // The modifier is a node kind of its own (`abstract_class_declaration`), so
    // the two spellings differ in the tree and both are answered.
    assert!(items[0].is_abstract());
    assert!(!items[1].is_abstract());

    // Through `export`: the wrapper is not the declaration.
    assert!(items[2].is_abstract());
    assert_eq!(
        items[2].super_class().expect("an extends").text(),
        "B",
        "an abstract class keeps its heritage"
    );

    // Through `declare`.
    assert!(items[3].is_abstract());

    // An abstract class with an abstract member: the item-level answer and the
    // member-level answer (`Member::is_abstract`, which existed before) are two
    // different questions and both are true here.
    assert!(items[4].is_abstract());
    let member = items[4].members().next().expect("a member");
    assert!(member.is_abstract());

    // Non-class items are never abstract.
    assert!(!items[5].is_abstract());
    assert!(!items[6].is_abstract());
}

#[test]
fn g3_a_class_answers_its_type_parameters_one_by_one() {
    let source = "class A { }\n\
                  class B<T> { }\n\
                  class C<T extends U> { }\n\
                  class D<T: U> { }\n\
                  class E<T extends U = V> { }\n\
                  class F<const T> { }\n\
                  class G<T, U extends V> { }\n\
                  interface I<K> { }\n\
                  type X<T> = T;\n\
                  function f<T extends U>(x: T): void { }";
    let items = items_of_source(source);
    assert_eq!(items.len(), 10);

    // No list.
    assert_eq!(items[0].type_parameters().count(), 0);

    // `class B<T>` — a bare parameter: name, no constraint, no default.
    let bare: Vec<TypeParameter> = items[1].type_parameters().collect();
    assert_eq!(bare.len(), 1);
    assert_eq!(bare[0].name().as_deref(), Some("T"));
    assert_eq!(bare[0].text(), "T");
    assert_eq!(text_at(source, bare[0].span()), "T");
    assert!(bare[0].constraint_kind().is_none());
    assert!(bare[0].constraint().is_none());
    assert!(bare[0].default_type().is_none());
    assert!(!bare[0].is_const());

    // `class C<T extends U>` — the `extends` spelling: the constraint is a `Ty`,
    // and the clause range includes the keyword while the type does not.
    let extends = items[2].type_parameters().next().expect("a parameter");
    assert_eq!(extends.name().as_deref(), Some("T"));
    assert_eq!(extends.text(), "T extends U");
    assert_eq!(extends.constraint_kind(), Some(ConstraintKind::Extends));
    assert_eq!(
        extends.constraint_kind().expect("a kind").keyword(),
        "extends"
    );
    assert_eq!(extends.constraint().expect("a constraint").text(), "U");
    assert_eq!(
        text_at(source, extends.constraint().expect("a constraint").span()),
        "U"
    );
    assert_eq!(
        text_at(source, extends.constraint_span().expect("a clause")),
        "extends U"
    );

    // `class D<T: U>` — the colon spelling, same three answers.
    let colon = items[3].type_parameters().next().expect("a parameter");
    assert_eq!(colon.constraint_kind(), Some(ConstraintKind::Colon));
    assert_eq!(colon.constraint_kind().expect("a kind").keyword(), ":");
    assert_eq!(colon.constraint().expect("a constraint").text(), "U");
    assert_eq!(
        text_at(source, colon.constraint_span().expect("a clause")),
        ": U"
    );

    // `class E<T extends U = V>` — a default is a second, separate type.
    let defaulted = items[4].type_parameters().next().expect("a parameter");
    assert_eq!(defaulted.constraint().expect("a constraint").text(), "U");
    assert_eq!(defaulted.default_type().expect("a default").text(), "V");
    assert_eq!(defaulted.text(), "T extends U = V");

    // `class F<const T>` — the `const` modifier is a token kind on the parameter.
    let constant = items[5].type_parameters().next().expect("a parameter");
    assert!(constant.is_const());
    assert_eq!(constant.name().as_deref(), Some("T"));
    assert_eq!(constant.text(), "const T");

    // Two parameters, in source order, each with its own constraint.
    let listed: Vec<TypeParameter> = items[6].type_parameters().collect();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].name().as_deref(), Some("T"));
    assert!(listed[0].constraint().is_none());
    assert_eq!(listed[1].name().as_deref(), Some("U"));
    assert_eq!(listed[1].constraint().expect("a constraint").text(), "V");

    // The list is not a class-only fact: an interface, a type alias and a
    // function all answer it from the same accessor (a function keeps its list
    // on `_CALL_SIGNATURE`, which the accessor looks through).
    assert_eq!(
        items[7]
            .type_parameters()
            .next()
            .expect("a parameter")
            .name()
            .as_deref(),
        Some("K")
    );
    assert_eq!(
        items[8]
            .type_parameters()
            .next()
            .expect("a parameter")
            .name()
            .as_deref(),
        Some("T")
    );
    let function = items[9].type_parameters().next().expect("a parameter");
    assert_eq!(function.name().as_deref(), Some("T"));
    assert_eq!(function.constraint().expect("a constraint").text(), "U");
}

/// G3's generic heritage. **This gate reversed on 2026-12-01** (`GRAMMAR-FIX`):
/// until then it pinned a *defect*, now it pins the fix.
///
/// The defect: `_extends_clause_single = expression _ [ type_arguments ]`
/// (`typescript.abnf:922`) let `expression` read `B<T>` as the comparison chain
/// `B < T > ...` (`_expr_tail` lists `binary_expression` before
/// `instantiation_expression`, `:1246`), so `class_body` then failed on `>` and
/// `class A extends B<T> { }` produced four `EXPRESSION_STATEMENT`s and **no**
/// class item. The rule is now
/// `( generic_type / expression _ [ type_arguments ] )`: the type-argument
/// spelling is tried first, exactly as `interface ... extends` already reads it
/// (`extends_type_clause`, `:948`).
///
/// `super_class().expression()` is `None` for this spelling and that is the
/// shape, not a gap: the heritage value is a `GENERIC_TYPE`, so there is no
/// `EXPRESSION` child to wrap. `identifier()` and `type_arguments()` answer it.
#[test]
fn g3_a_generic_extends_is_read_as_a_generic_heritage() {
    let source = "class A extends B<T> { }";
    let items = items_of_source(source);
    assert_eq!(
        items.len(),
        1,
        "{:?}",
        items.iter().map(|i| i.debug_name()).collect::<Vec<_>>()
    );
    assert_eq!(items[0].kind(), ItemKind::Class);
    let super_class = items[0].super_class().expect("a heritage");
    assert_eq!(super_class.identifier().as_deref(), Some("B"));
    assert_eq!(super_class.type_arguments().len(), 1);
    assert_eq!(super_class.type_arguments()[0].text(), "T");
    assert_eq!(super_class.type_arguments()[0].form(), TyForm::Identifier);
    assert_eq!(super_class.kind(), SuperClassKind::Identifier);
    assert_eq!(super_class.text(), "B<T>");
    assert!(
        super_class.expression().is_none(),
        "a generic heritage is a GENERIC_TYPE, not an EXPRESSION"
    );

    // The other two axes are unchanged: a generic heritage through `implements`
    // (a `type`, `:924`) and a generic class through `type_parameters` (`:619`).
    let reachable = items_of_source("class A<T> implements C<T> { }");
    assert_eq!(reachable.len(), 1);
    assert_eq!(reachable[0].type_parameters().count(), 1);
    assert_eq!(reachable[0].implements().len(), 1);
    assert_eq!(reachable[0].implements()[0].form(), TyForm::Generic);
}

// ------------------------------------------------- G3b: the interface head
//
// A class `extends` is an `extends_clause` (an expression) and an interface `extends` is an
// `extends_type_clause` (type references): two grammar rules, two node kinds, so
// `Item::super_class` cannot answer the second. `Item::extends_type_clause` does; these gates
// ask it one case per spelling the rule admits, then on every interface in `fixtures/**`.

// Only the bare-name spelling is reachable today: `extends_type_clause` writes the ordered
// choice `( _type_identifier / nested_type_identifier / generic_type )`
// (`typescript.abnf:972-973`), and the first alternative always matches the prefix of the other
// two — `extends ns.B` / `extends B<T>` therefore fail the clause and the declaration is
// recovered as statements. Measured on `fixtures/**` (`G3B-INTERFACE`, below): 13 of 3393
// interfaces extend anything, all 13 bare names, 0 comma lists. L0 is generated and is not
// hand-edited here, so this gate asks the reachable spelling (bare name, and the comma list of
// bare names) and the corpus gate asks every heritage the parser actually produced.
#[test]
fn g3b_an_interface_answers_its_parents_in_every_spelling_the_rule_admits() {
    let source = "interface Plain { count: number }\n\
                  interface A extends B { }\n\
                  interface E extends A, B { }\n\
                  interface G<T> extends B { }\n\
                  class H extends B { }\n\
                  export interface I extends A { }\n\
                  declare interface J extends A { }";
    let items = items_of_source(source);
    assert_eq!(
        items.len(),
        7,
        "{:?}",
        items
            .iter()
            .map(|item| item.debug_name())
            .collect::<Vec<_>>()
    );

    // No clause: the class-head answer and this one both stay empty.
    assert!(items[0].extends_type_clause().is_empty());

    // `extends B` -- a bare type reference: name, form, text and span are the reference's.
    let single = items[1].extends_type_clause();
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].form(), TyForm::Identifier);
    assert_eq!(single[0].name().as_deref(), Some("B"));
    assert_eq!(single[0].text(), "B");
    assert!(single[0].type_arguments().is_empty());
    let start = source.find("extends B { }").unwrap() + "extends ".len();
    assert_eq!(single[0].span(), (start, start + 1));

    // `extends A, B` -- the comma list, in source order.
    let list = items[2].extends_type_clause();
    let names: Vec<String> = list.iter().filter_map(|parent| parent.name()).collect();
    assert_eq!(names, ["A", "B"]);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].form(), TyForm::Identifier);
    assert_eq!(list[1].form(), TyForm::Identifier);

    // `interface G<T> extends B` -- the declaration's own type parameter does not hide the
    // heritage reference.
    let bound = items[3].extends_type_clause();
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].name().as_deref(), Some("B"));
    assert_eq!(items[3].type_parameters().count(), 1);

    // A class head is a different clause: the interface accessor answers nothing for it.
    assert!(items[4].extends_type_clause().is_empty());
    assert!(items[4].super_class().is_some());

    // Both wrappers the facade looks through answer the exported / declared interface.
    assert_eq!(items[5].extends_type_clause().len(), 1);
    assert_eq!(
        items[5].extends_type_clause()[0].name().as_deref(),
        Some("A")
    );
    assert_eq!(items[6].extends_type_clause().len(), 1);
    assert_eq!(
        items[6].extends_type_clause()[0].name().as_deref(),
        Some("A")
    );
}

#[test]
fn g3b_every_interface_heritage_in_the_corpus_answers_the_grammar_wrote() {
    use super::{content_span, structural_children};
    use crate::syntax::generated::SyntaxNode;
    use std::collections::BTreeMap;
    let mut files = 0usize;
    let mut interfaces = 0usize;
    let mut extended = 0usize;
    let mut entries = 0usize;
    let mut multi = 0usize;
    let mut forms: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            if node.kind() != SyntaxKind::INTERFACE_DECLARATION {
                continue;
            }
            interfaces += 1;
            let item = Item::new(node.clone());
            let clause = structural_children(&node)
                .find(|child| child.kind() == SyntaxKind::EXTENDS_TYPE_CLAUSE);
            let parents = item.extends_type_clause();
            let Some(clause) = clause else {
                assert!(
                    parents.is_empty(),
                    "{path:?}: an interface without a clause answered {} parents",
                    parents.len()
                );
                continue;
            };
            let raw: Vec<SyntaxNode> = structural_children(&clause)
                .filter(|child| {
                    matches!(
                        child.kind(),
                        SyntaxKind::_TYPE_IDENTIFIER
                            | SyntaxKind::NESTED_TYPE_IDENTIFIER
                            | SyntaxKind::GENERIC_TYPE
                    )
                })
                .collect();
            extended += 1;
            entries += raw.len();
            if raw.len() > 1 {
                multi += 1;
            }
            assert_eq!(
                parents.len(),
                raw.len(),
                "{path:?}: the clause has {} entries, the facade answered {}",
                raw.len(),
                parents.len()
            );
            for (parent, raw) in parents.iter().zip(&raw) {
                assert_eq!(
                    parent.span(),
                    content_span(raw),
                    "{path:?}: the parent span is not the reference's"
                );
                assert!(!parent.text().is_empty(), "{path:?}: an empty parent");
                assert!(
                    parent.name().is_some(),
                    "{path:?}: a reference without a name"
                );
                let label = match parent.form() {
                    TyForm::Identifier => "identifier",
                    TyForm::Nested => "nested",
                    TyForm::Generic => "generic",
                    other => panic!("{path:?}: unexpected parent form {other:?}"),
                };
                *forms.entry(label).or_default() += 1;
            }
        }
    }
    println!(
        "G3B-INTERFACE files={files} interfaces={interfaces} extended={extended} \
         entries={entries} multi={multi} forms={forms:?}"
    );
    assert!(files > 100, "corpus walk found only {files} files");
    assert!(interfaces > 0, "no interface declaration in the corpus");
    assert!(extended > 0, "no interface heritage in the corpus");
    assert_eq!(entries, forms.values().sum::<usize>());
}

#[test]
fn g3_every_class_head_in_the_corpus_answers_what_the_grammar_wrote() {
    use super::{content_span, structural_children};
    use std::collections::BTreeMap;
    let mut files = 0usize;
    let mut classes = 0usize;
    let mut extended = 0usize;
    let mut implements_clauses = 0usize;
    let mut implements_entries = 0usize;
    let mut abstract_classes = 0usize;
    let mut generic_classes = 0usize;
    let mut multiple_extends = 0usize;
    let mut kinds: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            // Class-shaped declarations only. A `class` **expression**
            // (`CLASS`) has no declaration name and is not an `Item`; the
            // heritage answers belong to the declaration forms.
            if !matches!(
                node.kind(),
                SyntaxKind::CLASS_DECLARATION
                    | SyntaxKind::ABSTRACT_CLASS_DECLARATION
                    | SyntaxKind::COMPONENT_DECLARATION
                    | SyntaxKind::STRUCT_DECLARATION
            ) {
                continue;
            }
            classes += 1;
            let item = Item::new(node.clone());
            let heritage =
                structural_children(&node).find(|child| child.kind() == SyntaxKind::CLASS_HERITAGE);

            // `extends`: the tree says whether the clause is there, the facade
            // must agree, and the answer's range must be the clause single's
            // own content range.
            let extends_clause = heritage.as_ref().and_then(|heritage| {
                structural_children(heritage)
                    .find(|child| child.kind() == SyntaxKind::EXTENDS_CLAUSE)
            });
            let extends = extends_clause.as_ref().and_then(|extends_clause| {
                structural_children(extends_clause)
                    .find(|child| child.kind() == SyntaxKind::_EXTENDS_CLAUSE_SINGLE)
            });
            // `super_class` answers the **first** entry of a heritage list. The
            // rule admits more than one (`extends_clause = extends_kw _ single
            // _*( comma _ single )`, `typescript.abnf:919`); if such a class
            // ever entered the corpus, answering one would drop the rest
            // silently — so the gate counts them and fails.
            if let Some(extends_clause) = &extends_clause {
                multiple_extends += structural_children(extends_clause)
                    .filter(|child| child.kind() == SyntaxKind::_EXTENDS_CLAUSE_SINGLE)
                    .count()
                    .saturating_sub(1);
            }
            match (extends, item.super_class()) {
                (None, None) => {}
                (Some(single), Some(super_class)) => {
                    extended += 1;
                    assert_eq!(
                        super_class.span(),
                        content_span(&single),
                        "{path:?}: the heritage span is not the clause single's"
                    );
                    assert!(
                        !super_class.text().trim().is_empty(),
                        "{path:?}: an empty heritage"
                    );
                    // A generic heritage (`extends B<T>`) is a `GENERIC_TYPE`
                    // and carries no `EXPRESSION`; every other spelling does.
                    // Either way the heritage must answer a name or an
                    // expression -- an empty handle would mean the tree lost it.
                    assert!(
                        super_class.expression().is_some() || super_class.identifier().is_some(),
                        "{path:?}: the heritage has neither an expression nor a name"
                    );
                    let label = match super_class.kind() {
                        SuperClassKind::Identifier => "identifier",
                        SuperClassKind::Qualified => "qualified",
                        SuperClassKind::Call => "call",
                        SuperClassKind::Parenthesized => "parenthesized",
                        SuperClassKind::Other => "other",
                    };
                    *kinds.entry(label).or_insert(0) += 1;
                }
                (extends, answered) => panic!(
                    "{path:?}: extends clause {}, super_class {}",
                    extends.is_some(),
                    answered.is_some()
                ),
            }

            // `implements`: one `Ty` per `TYPE` child, same order, same spans.
            let clause = heritage.as_ref().and_then(|heritage| {
                structural_children(heritage)
                    .find(|child| child.kind() == SyntaxKind::IMPLEMENTS_CLAUSE)
            });
            let expected: Vec<(usize, usize)> = clause
                .as_ref()
                .map(|clause| {
                    structural_children(clause)
                        .filter(|child| child.kind() == SyntaxKind::TYPE)
                        .map(|child| content_span(&child))
                        .collect()
                })
                .unwrap_or_default();
            if clause.is_some() {
                implements_clauses += 1;
            }
            let answered: Vec<(usize, usize)> =
                item.implements().iter().map(|ty| ty.span()).collect();
            assert_eq!(answered, expected, "{path:?}: implements entries");
            implements_entries += answered.len();
            for ty in item.implements() {
                assert_eq!(ty.text(), &_text[ty.span().0..ty.span().1], "{path:?}");
                assert!(!ty.text().is_empty(), "{path:?}: an empty implemented type");
            }

            // `abstract`: the modifier is the node kind, nothing else.
            let abstract_class = node.kind() == SyntaxKind::ABSTRACT_CLASS_DECLARATION;
            assert_eq!(
                item.is_abstract(),
                abstract_class,
                "{path:?}: is_abstract against the node kind"
            );
            if abstract_class {
                abstract_classes += 1;
            }

            // `type_parameters`: every `TYPE_PARAMETER` of the declaration's own
            // list is answerable, in order, with its own span and its name.
            let expected: Vec<(usize, usize)> = structural_children(&node)
                .find(|child| child.kind() == SyntaxKind::TYPE_PARAMETERS)
                .map(|list| {
                    structural_children(&list)
                        .filter(|child| child.kind() == SyntaxKind::TYPE_PARAMETER)
                        .map(|child| content_span(&child))
                        .collect()
                })
                .unwrap_or_default();
            let answered: Vec<TypeParameter> = item.type_parameters().collect();
            assert_eq!(
                answered.iter().map(|p| p.span()).collect::<Vec<_>>(),
                expected,
                "{path:?}: type parameters"
            );
            if !answered.is_empty() {
                generic_classes += 1;
            }
            for parameter in &answered {
                assert_eq!(
                    parameter.text(),
                    &_text[parameter.span().0..parameter.span().1]
                );
                assert!(
                    parameter.name().is_some(),
                    "{path:?}: a type parameter without a name"
                );
            }
        }
    }
    println!(
        "class heads over {files} file(s): {classes} class item(s), {extended} with extends \
         ({kinds:?}), {implements_clauses} with implements ({implements_entries} entr(ies)), \
         {abstract_classes} abstract, {generic_classes} generic, \
         {multiple_extends} extra extends entr(ies) after the first"
    );
    // Floors pin *coverage*, not a target: a gate that walked three files would
    // pass every assertion above vacuously.
    assert!(classes > 4_000, "only {classes} class items");
    assert!(extended > 2_000, "only {extended} classes with an extends");
    assert!(implements_clauses > 0, "no class implements anything");
    assert!(abstract_classes > 0, "no abstract class in the corpus");
    assert!(generic_classes > 0, "no generic class in the corpus");
    assert!(
        !kinds.contains_key("other"),
        "an unclassified heritage: {kinds:?}"
    );
    assert_eq!(
        multiple_extends, 0,
        "a class extends more than one thing; `super_class` answers one"
    );
}

// ------------------------------------------------------ G2: the member body
//
// `ETS2AIM-P3` §3 G2: the member body was reachable only as a `Node` on `Item`
// (`Item::member_body`), and `Member` had no statement list at all, so a class
// method / getter / setter / static block could not be rebuilt even after its
// kind was classified. `Member::block_items` is that list; these gates ask it on
// every member shape the grammar writes, and then on every member in
// `fixtures/**`.

#[test]
fn g2_a_member_answers_the_statements_of_its_block_body() {
    let source = "class A {\n\
                  \x20 m(x: number): void { a(); b(); }\n\
                  \x20 get v(): number { return 1; }\n\
                  \x20 set v(x: number) {}\n\
                  \x20 static { one(); two(); }\n\
                  \x20 n(): void;\n\
                  \x20 f = () => { go(); };\n\
                  \x20 g: number = 1;\n\
                  }";
    let items = items_of_source(source);
    assert_eq!(items.len(), 1);
    let members: Vec<Member> = items[0].members().collect();
    use ClassElementKind::*;
    let kinds: Vec<ClassElementKind> = members.iter().map(|m| m.class_element_kind()).collect();
    assert_eq!(
        kinds,
        [Method, Getter, Setter, StaticBlock, Method, Field, Field]
    );

    // `m(x: number): void { a(); b(); }` — two statements, in source order, each
    // a facade `Item` with its own span.
    let method = &members[0];
    assert!(method.has_block_body());
    let statements: Vec<Item> = method.block_items().collect();
    assert_eq!(statements.len(), 2);
    assert_eq!(
        statements
            .iter()
            .map(|item| item.text())
            .collect::<Vec<_>>(),
        ["a();", "b();"]
    );
    assert_eq!(
        statements
            .iter()
            .map(|item| item.statement_shape().map(|shape| shape.kind()))
            .collect::<Vec<_>>(),
        [
            Some(StatementKind::Expression),
            Some(StatementKind::Expression)
        ]
    );

    // A getter's block body is the same answer.
    let getter = &members[1];
    assert!(getter.has_block_body());
    let body: Vec<Item> = getter.block_items().collect();
    assert_eq!(body.len(), 1);
    assert_eq!(
        body[0].statement_shape().map(|shape| shape.kind()),
        Some(StatementKind::Return)
    );

    // The discriminating case: `set v(x: number) {}` **has** a block body, and
    // that body is empty — not the same fact as "no body".
    let setter = &members[2];
    assert!(setter.has_block_body());
    assert_eq!(setter.block_items().count(), 0);

    // A static block is not a callable but its body is a block too.
    let static_block = &members[3];
    assert!(static_block.has_block_body());
    assert_eq!(
        static_block
            .block_items()
            .map(|item| item.text())
            .collect::<Vec<_>>(),
        ["one();", "two();"]
    );

    // `n(): void;` — a signature, no body at all: the other side of the
    // discrimination above.
    let signature = &members[4];
    assert!(!signature.has_block_body());
    assert_eq!(signature.block_items().count(), 0);

    // `f = () => { go(); }` — the block belongs to the arrow, not to the member:
    // zero statements here, and the arrow's own body is reachable through the
    // payload accessors that already existed.
    let field = &members[5];
    assert!(!field.has_block_body());
    assert_eq!(field.block_items().count(), 0);
    let arrow = field
        .initializer()
        .expect("an initializer")
        .tree()
        .atom()
        .expect("an arrow atom")
        .arrow_parts()
        .expect("arrow parts");
    let arrow_body = arrow.body().expect("a body");
    assert_eq!(
        arrow_body.block().expect("a block").items().count(),
        1,
        "the arrow's block is one statement, reached through Atom::arrow_parts"
    );

    // A plain field has neither.
    let plain = &members[6];
    assert!(!plain.has_block_body());
    assert_eq!(plain.block_items().count(), 0);

    // "Same shape as `Item::block_items`": a bare block item answers the same
    // two statements through the accessor that already existed.
    let block_items = items_of_source("{ a(); b(); }");
    assert_eq!(block_items[0].block_items().count(), 2);
    assert_eq!(
        block_items[0]
            .block_items()
            .map(|item| item.text())
            .collect::<Vec<_>>(),
        statements
            .iter()
            .map(|item| item.text())
            .collect::<Vec<_>>()
    );
}

#[test]
fn g2_every_member_block_body_in_the_corpus_answers_its_statements() {
    use super::decl::is_member_kind;
    use super::stmt::items_of;
    use super::structural_children;
    let mut files = 0usize;
    let mut members = 0usize;
    let mut with_block = 0usize;
    let mut statements = 0usize;
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            // The three member containers `decl::members_in` accepts.
            if !matches!(
                node.kind(),
                SyntaxKind::CLASS_BODY | SyntaxKind::OBJECT_TYPE | SyntaxKind::ENUM_BODY
            ) {
                continue;
            }
            for child in structural_children(&node) {
                if !is_member_kind(child.kind()) {
                    continue;
                }
                members += 1;
                let member = Member::new(child.clone());
                let block = structural_children(&child)
                    .find(|inner| inner.kind() == SyntaxKind::STATEMENT_BLOCK);
                // `has_block_body` is the discriminating answer: `m() {}` and
                // `m();` both answer zero statements, and only this says which
                // one is in the tree.
                assert_eq!(
                    member.has_block_body(),
                    block.is_some(),
                    "{path:?}: has_block_body against the tree ({})",
                    member.text()
                );
                let expected: Vec<Item> = match &block {
                    Some(block) => items_of(block).collect::<Vec<Item>>(),
                    None => Vec::new(),
                };
                let answered: Vec<Item> = member.block_items().collect();
                assert_eq!(
                    answered.len(),
                    expected.len(),
                    "{path:?}: statements of {}(kind {:?})",
                    member.text(),
                    member.class_element_kind()
                );
                for (answered, expected) in answered.iter().zip(&expected) {
                    assert_eq!(answered.span(), expected.span(), "{path:?}");
                    assert_eq!(
                        &_text[answered.span().0..answered.span().1],
                        answered.text(),
                        "{path:?}"
                    );
                }
                if block.is_some() {
                    with_block += 1;
                    statements += answered.len();
                }
            }
        }
    }
    println!(
        "member bodies over {files} file(s): {members} member(s), {with_block} with a block body, \
         {statements} statement(s) in them"
    );
    // 2026-12-05 (task-255): de-duplicated corpus -- 28 421 members, 21 731 with a block
    // body, 37 414 statement(s) in them.
    assert!(members > 28_000, "only {members} members");
    assert!(with_block > 21_000, "only {with_block} block bodies");
    assert!(
        statements > 37_000,
        "only {statements} statements in bodies"
    );
}

// ------------------- G31–G34: the `SuffixOp::Call` payload (SYNTAX-CALL)
//
// `SuffixOp::Call` covers four written forms the facade could not tell apart and
// whose payload it could not reach:
//
// | written form | what the facade answered before this batch |
// |---|---|
// | `f(a, b)` | the two arguments, via `call_arguments()` |
// | `f(...args)` | **nothing** — `arguments_of` filters `EXPRESSION` and drops the `SPREAD_ELEMENT` |
// | ``tag`x${y}` `` | "a call with no arguments" — the same answer `f()` gives |
// | `f<T>(x)` | "a call with one argument" — the `<T>` was invisible |
//
// The four gates below ask the four questions the `ets2aim` consumer needs
// answered before it can let a call into the slice (`ETS2AIM-P3C` §5 G30: 6274
// statements, every one of the 1508 `if`s). Each one asserts the **shape read
// off the tree** (`node_kinds_of`) as well as the payload, because the payload
// accessor and the node layout have to agree.

/// The initialiser of the first variable declarator in `source`.
fn initialiser_of(source: &str) -> Expr {
    parse(source)
        .declarators()
        .next()
        .expect("one declarator")
        .initializer()
        .expect("an initialiser")
}

/// The flat call step of `source`'s initialiser and its restored tree — the two
/// views the facade offers, both asked by every gate below.
fn call_step(source: &str) -> (Vec<ExprTail>, ExprTree) {
    let expression = initialiser_of(source);
    let tails = expression.tails();
    let tree = expression.tree();
    (tails, tree)
}

/// The node kinds under `node`, trivia and tokens stripped: the measured shape
/// a gate pins when the *layout* is the answer (`f()` vs a tagged template).
fn node_kinds_of(node: &Node) -> Vec<String> {
    fn walk(node: &crate::syntax::generated::SyntaxNode, out: &mut Vec<String>) {
        out.push(kind_name(node.kind()));
        for child in structural_children(node) {
            walk(&child, out);
        }
    }
    let mut out = Vec::new();
    walk(node.raw(), &mut out);
    out
}

#[test]
fn g31_a_call_reaches_every_written_argument_and_keeps_spreads_apart() {
    // 1. `f(x, y)` — two plain arguments, each one still classifiable.
    let (tails, tree) = call_step("const v = f(x, y);");
    assert_eq!(tails[0].kind(), ExprTailKind::Call);
    let written = tails[0].arguments();
    assert_eq!(written.len(), 2);
    assert_eq!(
        written.len(),
        tails[0].argument_count(),
        "the list and the written count must agree"
    );
    let texts: Vec<String> = written
        .iter()
        .map(|argument| match argument {
            Argument::Expression(expression) => expression.text(),
            Argument::Spread(_) => panic!("`f(x, y)` writes no spread"),
        })
        .collect();
    assert_eq!(texts, ["x", "y"]);
    // The folded view answers the same list, not a copy with a different rule.
    let folded = tree.suffixes();
    let call = folded
        .iter()
        .find(|suffix| suffix.operator() == SuffixOp::Call)
        .expect("a call step");
    assert_eq!(call.arguments().len(), 2);

    // 2. `f(...args)` — ONE argument, and it is a spread. The old view answered
    //    an empty list, which read exactly like `f()`.
    let (tails, _tree) = call_step("const v = f(...args);");
    let written = tails[0].arguments();
    assert_eq!(written.len(), 1);
    assert_eq!(tails[0].argument_count(), 1);
    let Argument::Spread(spread) = &written[0] else {
        panic!("`f(...args)` must answer a spread, got {written:?}");
    };
    assert_eq!(
        spread.argument().expect("the spread operand").text(),
        "args"
    );
    assert!(
        tails[0].call_arguments().is_empty(),
        "the legacy expression-only view is short by the spreads -- never silently"
    );

    // 3. `f(a, ...rest)` — order preserved, the two kinds side by side.
    let (tails, tree) = call_step("const v = f(a, ...rest);");
    let written = tails[0].arguments();
    assert_eq!(written.len(), 2);
    assert_eq!(tails[0].argument_count(), 2);
    assert!(matches!(written[0], Argument::Expression(_)));
    assert!(matches!(written[1], Argument::Spread(_)));
    let folded = tree.suffixes();
    let call = folded
        .iter()
        .find(|suffix| suffix.operator() == SuffixOp::Call)
        .expect("a call step");
    assert!(matches!(call.arguments()[1], Argument::Spread(_)));

    // 4. `f()` — zero arguments, and the form says the step is an argument call
    //    rather than a tagged template.
    let (tails, _tree) = call_step("const v = f();");
    assert!(tails[0].arguments().is_empty());
    assert_eq!(tails[0].argument_count(), 0);
    assert_eq!(tails[0].call_form(), Some(CallForm::Arguments));

    // 5. `f<T>(...a)` — a spread under an explicit instantiation: both payloads
    //    on one step (the types are G33's question).
    let (tails, _tree) = call_step("const v = f<T>(...a);");
    let written = tails[0].arguments();
    assert_eq!(written.len(), 1);
    assert!(matches!(written[0], Argument::Spread(_)));
    assert!(tails[0].has_type_arguments());

    println!(
        "G31: `f(x, y)` 2 expr | `f(...args)` 1 spread | `f(a, ...rest)` expr+spread | `f()` 0 | `f<T>(...a)` spread+1 type"
    );
}

#[test]
fn g32_a_tagged_template_is_a_distinct_call_form_from_an_empty_call() {
    // 1. `f()` — `CALL_EXPRESSION > ARGUMENTS` (measured).
    let (empty, _tree) = call_step("const v = f();");
    assert_eq!(empty[0].kind(), ExprTailKind::Call);
    assert_eq!(
        node_kinds_of(empty[0].node()),
        ["CALL_EXPRESSION", "ARGUMENTS"]
    );
    assert_eq!(empty[0].call_form(), Some(CallForm::Arguments));
    assert!(empty[0].call_arguments_node().is_some());
    assert!(empty[0].tagged_template().is_none());

    // 2. ``tag`x${y}` `` — `CALL_EXPRESSION > TEMPLATE_STRING > …` (measured). No
    //    `ARGUMENTS` node at all, so "no arguments" cannot be the answer.
    let source = "const v = tag`x${y}`;";
    let (tagged, _tree) = call_step(source);
    assert_eq!(
        tagged[0].kind(),
        ExprTailKind::Call,
        "a tagged template is still a call step"
    );
    assert_eq!(
        node_kinds_of(tagged[0].node()),
        [
            "CALL_EXPRESSION",
            "TEMPLATE_STRING",
            "TEMPLATE_SUBSTITUTION",
            "_EXPRESSIONS",
            "EXPRESSION",
            "_EXPR_HEAD",
            "PRIMARY_EXPRESSION",
            "_IDENTIFIER",
        ]
    );
    assert_eq!(tagged[0].call_form(), Some(CallForm::TaggedTemplate));
    assert!(
        tagged[0].call_arguments_node().is_none(),
        "a tagged template writes no argument list"
    );
    assert!(tagged[0].arguments().is_empty());
    let template = tagged[0].tagged_template().expect("a quasi");
    assert_eq!(text_at(source, template.span()), "`x${y}`");
    assert_eq!(template.text(), "`x${y}`");
    assert_eq!(template.quasis(), ["x", ""]);
    assert_eq!(template.substitution_count(), 1);
    let substitutions = template.substitutions();
    assert_eq!(substitutions.len(), 1);
    assert_eq!(substitutions[0].text(), "y");

    // 3. ``tag`plain` `` — no holes. Still a tagged template, still not `f()`.
    let source = "const v = tag`plain`;";
    let (tagged, _tree) = call_step(source);
    let template = tagged[0].tagged_template().expect("a quasi");
    assert_eq!(template.substitution_count(), 0);
    assert!(template.substitutions().is_empty());
    assert_eq!(template.quasis(), ["plain"]);
    assert_eq!(tagged[0].call_form(), Some(CallForm::TaggedTemplate));

    // 4. The fragments are **aligned with the holes**: one per hole plus one,
    //    empty ones kept -- `quasis().len() == substitution_count() + 1`. The
    //    other spelling of the fragments in this facade
    //    (`LiteralValue::Template`) lists only the non-empty chunks, so it
    //    cannot be zipped with the substitutions; this list can.
    for (source, expected) in [
        ("const v = tag`a${y}b`;", vec!["a", "b"]),
        ("const v = tag`${y}`;", vec!["", ""]),
        ("const v = tag`x${y}`;", vec!["x", ""]),
    ] {
        let (tagged, _tree) = call_step(source);
        let template = tagged[0].tagged_template().expect("a quasi");
        assert_eq!(template.quasis(), expected, "{source}");
        assert_eq!(
            template.quasis().len(),
            template.substitution_count() + 1,
            "{source}"
        );
    }

    // 5. A hole that is a comma sequence (`${1, 2}`) is a `SEQUENCE_EXPRESSION`,
    //    not an `EXPRESSION`, so it is counted but not in `substitutions()` -- the
    //    same split `ExpressionStatement::expression` makes.
    let (sequence, _tree) = call_step("const v = tag`a${1, 2}b`;");
    let template = sequence[0].tagged_template().expect("a quasi");
    assert_eq!(template.substitution_count(), 1);
    assert!(template.substitutions().is_empty());
    assert_eq!(template.quasis(), ["a", "b"]);

    // 6. The two forms the old view could not tell apart: both answered "no
    //    arguments" through `call_arguments()` / `argument_count()`. The form is
    //    the answer, and it is reachable from both levels.
    assert!(empty[0].call_arguments().is_empty());
    assert!(tagged[0].call_arguments().is_empty());
    assert_eq!(empty[0].argument_count(), tagged[0].argument_count());
    assert_eq!(
        initialiser_of("const v = f();").call_form(),
        Some(CallForm::Arguments)
    );
    assert_eq!(
        initialiser_of("const v = tag`x`;").call_form(),
        Some(CallForm::TaggedTemplate)
    );

    println!("G32: `f()` = CALL_EXPRESSION > ARGUMENTS; `tag`x${{y}}`` = CALL_EXPRESSION > TEMPLATE_STRING > TEMPLATE_SUBSTITUTION > _EXPRESSIONS > EXPRESSION > _EXPR_HEAD > PRIMARY_EXPRESSION > _IDENTIFIER");
}

#[test]
fn g33_a_call_answers_its_explicit_type_arguments() {
    // 1. `f(x)` writes none.
    let (plain, tree) = call_step("const v = f(x);");
    assert!(!plain[0].has_type_arguments());
    assert!(plain[0].type_arguments().is_empty());
    let folded = tree.suffixes();
    let call = folded
        .iter()
        .find(|suffix| suffix.operator() == SuffixOp::Call)
        .expect("a call step");
    assert!(!call.has_type_arguments());
    assert!(call.type_arguments().is_empty());

    // 2. `f<T>(x)` writes one, and the layout says where it lives: the
    //    `TYPE_ARGUMENTS` node is the call's own child, before `ARGUMENTS`.
    let (one, _tree) = call_step("const v = f<T>(x);");
    assert!(one[0].has_type_arguments());
    let types: Vec<String> = one[0].type_arguments().iter().map(|ty| ty.text()).collect();
    assert_eq!(types, ["T"]);
    assert_eq!(
        node_kinds_of(one[0].node()),
        [
            "CALL_EXPRESSION",
            "TYPE_ARGUMENTS",
            "TYPE",
            "_TYPE_HEAD",
            "PRIMARY_TYPE",
            "_TYPE_IDENTIFIER",
            "ARGUMENTS",
            "EXPRESSION",
            "_EXPR_HEAD",
            "PRIMARY_EXPRESSION",
            "_IDENTIFIER",
        ]
    );

    // 3. `map<string, number>(x)` — two, in source order; the payload keeps
    //    classifying (`Ty`, not a node).
    let (two, _tree) = call_step("const v = map<string, number>(x);");
    let types: Vec<String> = two[0].type_arguments().iter().map(|ty| ty.text()).collect();
    assert_eq!(types, ["string", "number"]);
    assert_eq!(two[0].arguments().len(), 1);

    // 4. `f<T>(...a)` — instantiation and a spread on one step: the two payloads
    //    that used to cost `differ` (`ETS2AIM-P3B` §6.2) are on the same node.
    let (both, _tree) = call_step("const v = f<T>(...a);");
    assert!(both[0].has_type_arguments());
    assert_eq!(both[0].type_arguments().len(), 1);
    assert_eq!(both[0].arguments().len(), 1);
    assert!(matches!(both[0].arguments()[0], Argument::Spread(_)));

    println!(
        "G33: `f(x)` 0 type args | `f<T>(x)` 1 (`T`) | `map<string, number>(x)` 2 | `f<T>(...a)` 1 type arg + 1 spread"
    );
}

#[test]
fn g34_a_call_answers_the_optional_chain_it_rides_and_the_one_it_cannot() {
    // 1. `obj?.run()` — the `?.` sits on the member step, but the CALL is the
    //    optional one: if `obj` is null the call never happens. The flat step
    //    cannot see its base; the folded one can.
    let expression = initialiser_of("const v = obj?.run();");
    let tree = expression.tree();
    let folded = tree.suffixes();
    let call = folded
        .iter()
        .find(|suffix| suffix.operator() == SuffixOp::Call)
        .expect("a call step");
    assert!(
        !call.is_optional_chain(),
        "the call step itself writes no `?.` (that token is on the member step)"
    );
    assert!(
        call.is_in_optional_chain(),
        "the call rides an optional chain and must short-circuit"
    );
    assert!(call.is_optional_call());

    // 2. `obj.run()` — neither question is true.
    let expression = initialiser_of("const v = obj.run();");
    let tree = expression.tree();
    let folded = tree.suffixes();
    let call = folded
        .iter()
        .find(|suffix| suffix.operator() == SuffixOp::Call)
        .expect("a call step");
    assert!(!call.is_optional_chain());
    assert!(!call.is_in_optional_chain());
    assert!(!call.is_optional_call());

    // 3. `obj?.[k]()` — an optional subscript, then a call: still a chain.
    let expression = initialiser_of("const v = obj?.[k]();");
    let tree = expression.tree();
    let folded = tree.suffixes();
    let call = folded
        .iter()
        .find(|suffix| suffix.operator() == SuffixOp::Call)
        .expect("a call step");
    assert!(call.is_in_optional_chain());
    assert!(call.is_optional_call());

    // 4. `(obj?.run)()` — the parentheses end the chain, so this is NOT an
    //    optional call: the callee itself is undefined when `obj` is null.
    let expression = initialiser_of("const v = (obj?.run)();");
    let tree = expression.tree();
    let folded = tree.suffixes();
    let call = folded
        .iter()
        .find(|suffix| suffix.operator() == SuffixOp::Call)
        .expect("a call step");
    assert!(!call.is_in_optional_chain());
    assert!(!call.is_optional_call());

    // 5. `f?.()` -- PARSEABLE SINCE `GRAMMAR-FIX` (2026-12-01). The grammar
    //    gained the optional-call branch
    //    (`call_expression = [ type_arguments _ ] _ [ optional_chain _ ] _
    //    arguments`, `grammar/typescript.abnf:658`), so the `?.` now belongs to
    //    the call step itself. The accessor did not change to make this work: it
    //    was always a token question (`optional_chain_in`).
    let tree = parse("f?.();");
    assert!(tree.errors().is_empty(), "{:?}", tree.errors());
    let first = tree.body().next().expect("the statement");
    let StatementShape::Expression(statement) = first.statement_shape().expect("a statement shape")
    else {
        panic!("`f?.();` is an expression statement");
    };
    let expression = statement.expression().expect("`f?.()`");
    let tails = expression.tails();
    assert_eq!(tails.len(), 1, "one call step");
    assert_eq!(tails[0].kind(), ExprTailKind::Call);
    assert!(tails[0].is_optional_chain(), "the call writes its own `?.`");
    assert!(expression.call_form().is_some());
    let restored = expression.tree();
    let folded = restored.suffixes();
    let call = folded
        .iter()
        .find(|suffix| suffix.operator() == SuffixOp::Call)
        .expect("a call step");
    assert!(call.is_optional_chain(), "the `?.` is on the call");
    assert!(call.is_in_optional_chain(), "and the call is in a chain");
    assert!(call.is_optional_call(), "so the call short-circuits");

    println!(
        "G34: `obj?.run()` optional call = true | `obj.run()` = false | `obj?.[k]()` = true | `(obj?.run)()` = false | `f?.()` = 1 call step carrying `?.`"
    );
}
// ------------------------------------------- G4: the function head (SYNTAX-FUNCTION)
//
// `ETS2AIM-P3` §3 G4 measured the function head as the last missing shape before
// the `function` family could be rebuilt: `Item` answered no `is_async()` /
// `is_generator()`, so of the corpus's 1108 `function` statements (13 generic,
// 2 generator) the two facts the grammar records — the `async` modifier and the
// `*` — could not even be **asked for**. `type_parameters()` was answered by the
// class batch (`SYNTAX-CLASS` §1) and `Parameter::span()` already existed
// (`decl.rs:820`, added for `ArrowParam::span`); this batch answers the two
// remaining questions and pins all three with gates.
//
// Three grammar facts decide the implementations, and each gate proves one:
//
// * `async` is a **direct token of the rule it modifies** — `[ async_kw !_idc ]`
//   sits in `function_declaration` (`grammar/typescript.abnf:629`), on the
//   generator form (`:635`, which keeps the star *after* `function` and *before*
//   the name), on `function_signature` (`:901`), on `arkts_function_declaration`
//   (`:1304`) and on `arrow_function` (`:639`). So the item-level answer is a
//   token kind on the declaration node, never a text prefix.
// * A **function named `async`** carries `IDENTIFIER`, not `ASYNC_KW` (measured
//   below on `function async() {}`), and `const async = 1; async();` is a
//   binding plus a call — the ambiguity the task book named.
// * `function*` is a **rule of its own** (`generator_function_declaration`,
//   `:635`), so `is_generator()` is a node-kind fact; the star's position is
//   asserted from the source text, not from the facade.
//
// The arrow's `async` and the method's `async` are **not** item-level facts and
// were answered before this batch, by `ArrowParts::is_async`
// (`expr.rs:1154`) and `Member::is_async` (`decl.rs:733`). The gate below walks
// all three spellings through the facade anyway, so "async arrow / async method
// answer correctly" is measured instead of assumed.

#[test]
fn g4_an_async_function_item_answers_the_modifier_the_grammar_recorded() {
    let source = "async function f() {}\n\
                  function plain() {}\n\
                  export async function ef() {}\n\
                  declare async function df(): void;\n\
                  @Concurrent async function cf() {}\n\
                  async function awaited() { await g(); }\n\
                  function async() {}\n\
                  async function* both() { yield 1; }";
    let items = items_of_source(source);
    assert_eq!(items.len(), 8);

    // The plain spelling.
    assert!(items[0].is_async());
    assert!(!items[0].is_generator());
    assert_eq!(items[0].kind(), ItemKind::Function);
    assert_eq!(items[0].name().as_deref(), Some("f"));

    // No modifier: a function is not async by default.
    assert!(!items[1].is_async());

    // Through the `export` wrapper — the `EXPORT_STATEMENT` is not the
    // declaration, and the token lives on the declaration.
    assert!(items[2].is_async());
    assert_eq!(items[2].name().as_deref(), Some("ef"));

    // Through the `declare` wrapper: `AMBIENT_DECLARATION > DECLARATION >
    // FUNCTION_SIGNATURE` (`:926`, `:901`), and `async_kw` is on the signature.
    assert!(items[3].is_async());
    assert_eq!(items[3].name().as_deref(), Some("df"));

    // ArkTS: `arkts_function_declaration = +( _ decorator ) _ [ async_kw ] …`.
    assert!(items[4].is_async());
    assert_eq!(items[4].kind(), ItemKind::ArktsFunction);

    // `await` in the body is not what makes a function async — the modifier is.
    assert!(items[5].is_async());

    // The function **named** `async`: its name token is `IDENTIFIER`, so the
    // item answers `false` even though its text starts with `async`.
    assert!(!items[6].is_async());
    assert_eq!(items[6].name().as_deref(), Some("async"));

    // `async function*`: both bits are set, and they come from two places (a
    // token on the rule and the rule's own kind).
    assert!(items[7].is_async());
    assert!(items[7].is_generator());

    // Non-callable items never answer async, whatever their text contains.
    assert!(!items_of_source("const async = 1;")[0].is_async());
    assert!(!items_of_source("const f = async (x) => x;")[0].is_async());
    assert!(!items_of_source("class C { async m() {} }")[0].is_async());
}

#[test]
fn g4_a_generator_item_answers_the_star_and_the_star_sits_before_the_name() {
    let source = "function* g() { yield 1; }\n\
                  function *spaced() { yield 2; }\n\
                  async function* h() { yield 3; }\n\
                  function plain() {}\n\
                  function* async() { yield 4; }";
    let items = items_of_source(source);
    assert_eq!(items.len(), 5);

    assert!(items[0].is_generator());
    assert!(!items[0].is_async());
    assert_eq!(items[0].name().as_deref(), Some("g"));

    // The star is a token, so whitespace around it does not matter.
    assert!(items[1].is_generator());
    assert_eq!(items[1].name().as_deref(), Some("spaced"));

    assert!(items[2].is_generator());
    assert!(items[2].is_async());
    assert_eq!(items[2].name().as_deref(), Some("h"));

    assert!(!items[3].is_generator());
    assert!(!items[3].is_async());

    // A generator **named** `async`.
    assert!(items[4].is_generator());
    assert!(!items[4].is_async());
    assert_eq!(items[4].name().as_deref(), Some("async"));

    // The star's position: after the `function` keyword and before the name —
    // read off the item's own text, so the answer and the layout are two
    // independent channels.
    let text = items[2].text();
    let star = text.find('*').expect("a star");
    let function_keyword = text.find("function").expect("the keyword");
    let name = text.find("h(").expect("the name");
    assert!(
        function_keyword < star && star < name,
        "{text:?}: the star is not between `function` and the name"
    );
    // `async` sits in front of the whole `function` phrase, not between it and
    // the star.
    assert!(text.find("async").expect("the modifier") < function_keyword);
}

#[test]
fn g4_async_answers_where_the_fact_lives_for_arrows_and_methods() {
    // 1. A bare `async (x) => x` statement. The **item** is an expression
    //    statement — not an async function declaration — and the async fact
    //    belongs to the arrow, one facade walk away.
    let source = "async (x) => x";
    let items = items_of_source(source);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind(), ItemKind::Statement);
    assert!(
        !items[0].is_async(),
        "an expression statement is not an async function declaration"
    );
    let shape = items[0].statement_shape().expect("a statement");
    assert_eq!(shape.kind(), StatementKind::Expression);
    let StatementShape::Expression(statement) = shape else {
        panic!("expected an expression statement");
    };
    let expression = statement.expression().expect("one expression");
    let atom = expression.tree().atom().expect("an atom");
    assert_eq!(atom.kind(), Some(AtomKind::ArrowFunction));
    assert!(atom.arrow_parts().expect("arrow parts").is_async());

    // 2. The same arrow as an initialiser: the lexical declaration is not
    //    async, the arrow is, and the arrow's parameter has a range.
    let source = "const g = async (x) => x;";
    let item = items_of_source(source).remove(0);
    assert!(!item.is_async());
    assert_eq!(item.kind(), ItemKind::LexicalDeclaration);
    let declarator = item.declarator().expect("a declarator");
    let initializer = declarator.initializer().expect("an initialiser");
    let parts = initializer
        .tree()
        .atom()
        .and_then(|atom| atom.arrow_parts())
        .expect("an arrow");
    assert!(parts.is_async());
    let params = parts.params();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].span(), (17, 18));
    assert_eq!(text_at(source, params[0].span()), "x");

    // 3. A method: `Member::is_async` / `is_generator` are the member-level
    //    answers (they existed before this batch); the class item is not async.
    let source = "class C { async m() {} *g() {} async *h() {} }";
    let item = items_of_source(source).remove(0);
    assert!(!item.is_async());
    let members: Vec<Member> = item.members().collect();
    assert_eq!(members.len(), 3);
    assert!(members[0].is_async());
    assert!(!members[0].is_generator());
    assert!(!members[1].is_async());
    assert!(members[1].is_generator());
    assert!(members[2].is_async());
    assert!(members[2].is_generator());
}

#[test]
fn g4_async_is_a_modifier_only_where_the_rule_has_a_slot_for_it() {
    // `async` as a binding and as a callee: neither is a modifier.
    let source = "const async = 1; async();";
    let items = items_of_source(source);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].kind(), ItemKind::LexicalDeclaration);
    assert_eq!(items[0].name().as_deref(), Some("async"));
    assert!(!items[0].is_async());
    assert!(!items[0].is_generator());
    assert_eq!(items[1].kind(), ItemKind::Statement);
    assert!(!items[1].is_async());

    // `async` as a **parameter name**: a parameter list, not a modifier.
    let source = "const f = (async) => async;";
    let item = items_of_source(source).remove(0);
    assert!(!item.is_async());
    let parts = item
        .declarator()
        .and_then(|declarator| declarator.initializer())
        .and_then(|initializer| initializer.tree().atom())
        .and_then(|atom| atom.arrow_parts())
        .expect("an arrow");
    assert!(!parts.is_async());
    let params = parts.params();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].name().as_deref(), Some("async"));

    // One spelling the **grammar** still refuses -- measured here so the next
    // batch does not read it as a facade gap: bare `async => ...` reads `async`
    // as an identifier expression and leaves `=>` unparsed (`ERROR_STATEMENT`),
    // so there is no arrow to ask about.
    let bare = items_of_source("const f = async => async;");
    assert_eq!(bare.len(), 3);
    assert_eq!(bare[0].kind(), ItemKind::LexicalDeclaration);
    assert!(!bare[0].is_async());
    assert_eq!(bare[1].kind(), ItemKind::Error);
    assert_eq!(bare[1].text(), "=> async");
    assert_eq!(bare[2].kind(), ItemKind::Statement);

    // A method *named* `async` **used to be refused and no longer is**
    // (`GRAMMAR-FIX`, 2026-12-01). `method_definition`'s async slot is now
    // `[ async_kw !_idc !( _ l_paren ) ]` (`typescript.abnf:850`) -- the same
    // lookahead the rule already carried for `get` / `set` -- so `(` right after
    // `async` means the name, not the modifier. Before this, `async` was read as
    // a field and `() {` became an error member whose `}` closed the class body.
    let source = "class C { async() {} }";
    let named = items_of_source(source);
    assert_eq!(named.len(), 1);
    assert_eq!(named[0].kind(), ItemKind::Class);
    assert_eq!(
        text_at(source, named[0].span()).trim_end(),
        source,
        "the class item owns the whole source now"
    );
    let members: Vec<Member> = named[0].members().collect();
    assert_eq!(
        members.len(),
        1,
        "{:?}",
        members.iter().map(|m| m.debug_name()).collect::<Vec<_>>()
    );
    assert_eq!(members[0].debug_name(), "METHOD_DEFINITION");
    assert_eq!(members[0].name().as_deref(), Some("async"));
    assert!(
        !members[0].is_async(),
        "`async` here is the member name, and a name is not a modifier"
    );
}

#[test]
fn g4_a_parameter_answers_its_whole_range_type_and_default_included() {
    // Every parameter spelling the formal-parameter rules allow: a type
    // annotation, a default, an optional marker and a rest pattern.
    let source = "function f(a: number, b = 1, c?: string, ...rest: number[]) {}";
    let item = items_of_source(source).remove(0);
    let parameters: Vec<Parameter> = item.parameters().collect();
    assert_eq!(parameters.len(), 4);
    let expected = [
        ((11, 20), "a: number"),
        ((22, 27), "b = 1"),
        ((29, 39), "c?: string"),
        ((41, 58), "...rest: number[]"),
    ];
    for (parameter, (span, text)) in parameters.iter().zip(expected) {
        assert_eq!(parameter.span(), span, "{text:?}");
        assert_eq!(text_at(source, parameter.span()), text);
        // The content contract every facade entity keeps: `text()` is the bytes
        // of `span()`, so a range and a string cannot drift apart.
        assert_eq!(parameter.text(), text);
        assert_eq!(span.0 + text.len(), span.1);
    }
    // The whole parameter, not its name and not its annotation: the annotation
    // is strictly inside, so nothing here re-derives one range from the other.
    let annotation = parameters[0].type_annotation_span().expect(": number");
    assert_eq!(text_at(source, annotation), ": number");
    assert!(
        parameters[0].span().0 < annotation.0 && annotation.1 <= parameters[0].span().1,
        "the parameter range does not contain its annotation"
    );

    // Destructuring patterns, and a default that is itself a call.
    let source = "function f({a}: T, [b]: number[], x: string = \"s\", y = g(1, 2)) {}";
    let item = items_of_source(source).remove(0);
    let parameters: Vec<Parameter> = item.parameters().collect();
    assert_eq!(parameters.len(), 4);
    for (span, text) in parameters.iter().map(|parameter| {
        (
            parameter.span(),
            text_at(source, parameter.span()).to_owned(),
        )
    }) {
        assert_eq!(span.0 + text.len(), span.1);
    }
    assert_eq!(text_at(source, parameters[0].span()), "{a}: T");
    assert_eq!(text_at(source, parameters[2].span()), "x: string = \"s\"");
    assert_eq!(text_at(source, parameters[3].span()), "y = g(1, 2)");

    // A method's parameter list answers the same way.
    let source = "class C { m(a: T = 1): void {} }";
    let item = items_of_source(source).remove(0);
    let member = item.members().next().expect("a member");
    let parameter = member.parameters().next().expect("a parameter");
    let start = source.find("a: T = 1").expect("the parameter text");
    assert_eq!(parameter.span(), (start, start + "a: T = 1".len()));
    assert_eq!(text_at(source, parameter.span()), "a: T = 1");

    // An arrow's parameter is the same `Parameter` under `ArrowParam`, and the
    // two ranges cannot differ for the listed spelling.
    let source = "const arrow = (a: T = 1) => a;";
    let item = items_of_source(source).remove(0);
    let parts = item
        .declarator()
        .and_then(|declarator| declarator.initializer())
        .and_then(|initializer| initializer.tree().atom())
        .and_then(|atom| atom.arrow_parts())
        .expect("an arrow");
    let params = parts.params();
    assert_eq!(params.len(), 1);
    let start = source.find("a: T = 1").expect("the parameter text");
    assert_eq!(params[0].span(), (start, start + "a: T = 1".len()));
    let listed = params[0].parameter().expect("the listed spelling");
    assert_eq!(params[0].span(), listed.span());
}

#[test]
fn g4_every_function_item_in_the_corpus_answers_its_shape() {
    use std::collections::BTreeMap;
    let mut files = 0usize;
    let mut functions = 0usize;
    let mut generators = 0usize;
    let mut arkts_functions = 0usize;
    let mut signatures = 0usize;
    let mut async_functions = 0usize;
    let mut async_generators = 0usize;
    let mut parameters = 0usize;
    let mut kinds: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (path, text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            let label = match node.kind() {
                SyntaxKind::FUNCTION_DECLARATION => "function",
                SyntaxKind::GENERATOR_FUNCTION_DECLARATION => "generator",
                SyntaxKind::ARKTS_FUNCTION_DECLARATION => "arkts function",
                SyntaxKind::FUNCTION_SIGNATURE => "function signature",
                _ => continue,
            };
            *kinds.entry(label).or_default() += 1;
            match label {
                "function" => functions += 1,
                "generator" => generators += 1,
                "arkts function" => arkts_functions += 1,
                _ => signatures += 1,
            }
            let item = Item::new(node.clone());

            // Two independent channels: the facade's answer, and the declaration's
            // own non-trivia tokens (`async` in front of the `function` keyword,
            // a `*` between the keyword and the name). Comparing **token text**
            // keeps the gate off the implementation's `SyntaxKind` test.
            let tokens: Vec<_> = super::structural_tokens(&node)
                .filter(|token| !token.kind().is_trivia())
                .collect();
            let function_at = tokens
                .iter()
                .position(|token| token.text() == "function")
                .unwrap_or_else(|| panic!("{path:?}: a `{label}` with no `function` keyword"));
            let written_async = function_at > 0 && tokens[function_at - 1].text() == "async";
            let written_star = tokens
                .get(function_at + 1)
                .map(|token| token.text() == "*")
                .unwrap_or(false);
            assert_eq!(
                item.is_async(),
                written_async,
                "{path:?}: is_async against the token in front of `function` ({})",
                item.text()
            );
            assert_eq!(
                item.is_generator(),
                written_star,
                "{path:?}: is_generator against the token after `function` ({})",
                item.text()
            );
            if written_async {
                async_functions += 1;
                if written_star {
                    async_generators += 1;
                }
            }
            assert!(
                item.name().is_some(),
                "{path:?}: a `{label}` without a name"
            );

            // Every parameter's range is its own text, and its `text()` is the
            // bytes of that range.
            for parameter in item.parameters() {
                parameters += 1;
                let (start, end) = parameter.span();
                assert!(start < end, "{path:?}: an empty parameter range");
                assert_eq!(
                    &text[start..end],
                    parameter.text(),
                    "{path:?}: a parameter's range is not its text"
                );
            }
        }
    }
    println!(
        "function heads over {files} file(s): {functions} function(s), {generators} generator(s), \
         {arkts_functions} arkts function(s), {signatures} signature(s), \
         {async_functions} async, {async_generators} async generator(s), \
         {parameters} parameter(s); kinds={kinds:?}"
    );
    assert!(files > 3_000, "only {files} file(s)");
    // 2026-12-05 (task-255), de-duplicated corpus: 1 140 function(s), 4 generator(s),
    // 122 arkts function(s), 20 signature(s), 1 066 parameter(s).
    assert!(functions > 1_100, "only {functions} function(s)");
    assert!(generators >= 4, "only {generators} generator(s)");
    assert!(
        arkts_functions > 100,
        "only {arkts_functions} arkts function(s)"
    );
    assert!(signatures >= 20, "only {signatures} signature(s)");
    assert!(parameters > 1_000, "only {parameters} parameter(s)");
}

// ------------------------------------------------- G27 / G6 / G7 (SYNTAX-REST)
//
// The three statement shapes `ETS2AIM-P3C` §5 still could not answer, gated in
// the same shape as the batches before this one: one synthetic test per group
// that pins the structure **from the tree**, and one corpus test that compares
// the facade's answer against an independent channel read off the same nodes
// (a token's text, or the block's own children).

/// The block an arrow's **block** body hands out.
///
/// The path is the one `SYNTAX-CLASS` §2.3 recorded for a field's arrow:
/// `initializer` → `Expr::tree` → `ExprTree::atom` → `Atom::arrow_parts` →
/// `ArrowParts::body` → `ArrowBody::block`.
fn arrow_block(input: &str) -> BlockStatement {
    let atom = expr_of(input).tree().atom().expect("an arrow is a leaf");
    let arrow = atom.arrow_parts().expect("an arrow answers its payload");
    let body = arrow.body().expect("an arrow always has a body");
    body.block().expect("the block spelling").clone()
}

#[test]
fn g27_a_block_body_answers_its_range_and_its_directive_prologue() {
    // A block with **no** directive: the range is the block's own text and the
    // prologue is empty. `{ go(); }` sits at 16..25 in the source.
    let source = "const f = () => { go(); };";
    let block = arrow_block(source);
    assert_eq!(block.span(), (16, 25));
    assert_eq!(block.start(), 16);
    assert_eq!(block.text(), "{ go(); }");
    assert_eq!(&source[block.span().0..block.span().1], block.text());
    assert_eq!(block.directives().count(), 0, "`go();` is not a directive");
    assert_eq!(block.items().count(), 1);

    // A block **with** a directive: `"use strict"` is in `items()` (it is a
    // statement the grammar wrote) *and* in the prologue, and the prologue is the
    // prefix of that list — which is the whole reason the second list exists.
    let source = "const f = () => { \"use strict\"; go(); };";
    let block = arrow_block(source);
    assert_eq!(block.span(), (16, 39));
    assert_eq!(block.text(), "{ \"use strict\"; go(); }");
    assert_eq!(&source[block.span().0..block.span().1], block.text());
    assert_eq!(block.items().count(), 2);
    let directives: Vec<_> = block.directives().collect();
    assert_eq!(directives.len(), 1);
    assert_eq!(directives[0].value().as_deref(), Some("use strict"));
    assert_eq!(directives[0].raw().as_deref(), Some("use strict"));
    assert_eq!(directives[0].text(), "\"use strict\";");
    assert_eq!(directives[0].span(), (18, 31));
    assert_eq!(
        directives[0].text(),
        block.items().next().expect("the first item").text(),
        "the prologue is the prefix of the statement list"
    );

    // A **run** of two directives, and the statement after them is not one.
    let source = "const f = () => { \"use strict\"; \"use sendable\"; go(); };";
    let block = arrow_block(source);
    let values: Vec<String> = block.directives().filter_map(|d| d.value()).collect();
    assert_eq!(values, ["use strict", "use sendable"]);
    assert_eq!(block.directives().count(), 2);
    assert_eq!(block.items().count(), 3);
    assert_eq!(
        block
            .directives()
            .map(|directive| directive.text())
            .collect::<Vec<_>>(),
        block
            .items()
            .take(2)
            .map(|item| item.text())
            .collect::<Vec<_>>(),
        "two directives are exactly the first two items"
    );

    // An **escaped** directive: `raw()` keeps the spelling, `value()` decodes it.
    // This is the pair a consumer needs, because `aim::Block.directives` holds the
    // spelling (`oxc`'s `Directive::directive`).
    let source = "const f = () => { \"use\\x20strict\"; };";
    let block = arrow_block(source);
    let directive = block.directives().next().expect("one directive");
    assert_eq!(directive.raw().as_deref(), Some("use\\x20strict"));
    assert_eq!(directive.value().as_deref(), Some("use strict"));

    // Statements that **look** like directives and are not: a binary expression
    // and a parenthesized string. The prologue stops at the first of them, so a
    // directive written after one is not in the run either.
    let source = "const f = () => { (\"use strict\"); \"a\" + \"b\"; };";
    let block = arrow_block(source);
    assert_eq!(block.directives().count(), 0);
    assert_eq!(block.items().count(), 2);

    // A **bare** block statement reaches the same payload through
    // `Item::statement_shape`, because a block is a block wherever it is written.
    let source = "{ \"use strict\"; }";
    let tree = parse(source);
    let item = tree.items().next().expect("one item");
    let shape = item.statement_shape().expect("a statement");
    let StatementShape::Block(block) = shape else {
        panic!("`{source}` is not a block statement");
    };
    assert_eq!(block.span(), (0, source.len()));
    assert_eq!(block.text(), source);
    assert_eq!(block.directives().count(), 1);
    assert_eq!(block.items().count(), 1);
    assert_eq!(
        item.block_items().count(),
        1,
        "the item answers the same body"
    );
    assert!(item.has_block_body());
}

#[test]
fn g27_every_block_body_arrow_in_the_corpus_answers_a_range_that_is_its_text() {
    let mut files = 0usize;
    let mut arrows = 0usize;
    let mut blocks = 0usize;
    let mut directive_sites = 0usize;
    let mut directives = 0usize;
    let mut statement_lists = 0usize;
    for (path, text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            if node.kind() != SyntaxKind::ARROW_FUNCTION {
                continue;
            }
            arrows += 1;
            // The block is the arrow's own child; `BlockStatement::new` is the
            // one constructor the payload has, so the gate holds the same type a
            // caller gets from `ArrowParts::body`.
            let Some(block_node) = super::structural_children(&node)
                .find(|child| child.kind() == SyntaxKind::STATEMENT_BLOCK)
            else {
                continue;
            };
            blocks += 1;
            let block = BlockStatement::new(block_node);
            let (start, end) = block.span();
            assert!(start < end, "{path:?}: an empty block range");
            assert_eq!(
                &text[start..end],
                block.text(),
                "{path:?}: a block's range is not its text"
            );
            assert!(block.text().starts_with('{'), "{path:?}: no `{{`");
            assert!(block.text().ends_with('}'), "{path:?}: no `}}`");
            assert_eq!(block.start(), start, "{path:?}: two starts");

            // The prologue is a prefix of the statement list, and every directive
            // is one string literal the `Directive` type can decode.
            let items: Vec<String> = block.items().map(|item| item.text()).collect();
            statement_lists += 1;
            let mut prefix: Vec<String> = Vec::new();
            for directive in block.directives() {
                directives += 1;
                assert!(
                    directive.value().is_some(),
                    "{path:?}: a directive that is not a string literal: {:?}",
                    directive.text()
                );
                assert_eq!(
                    directive.raw(),
                    directive.value(),
                    "{path:?}: escapes in a corpus directive — measure before trusting"
                );
                prefix.push(directive.text());
            }
            if !prefix.is_empty() {
                directive_sites += 1;
            }
            assert_eq!(
                prefix,
                items[..prefix.len()].to_vec(),
                "{path:?}: the prologue is not the prefix of the statement list"
            );
        }
    }
    println!(
        "block-bodied arrows over {files} file(s): {arrows} arrow(s), {blocks} block bod(ies), \
         {statement_lists} statement list(s), {directives} directive(s) at {directive_sites} site(s)"
    );
    assert!(files > 3_000, "only {files} file(s)");
    assert!(arrows > 11_000, "only {arrows} arrow(s)");
    assert!(blocks > 9_500, "only {blocks} block-bodied arrow(s)");
}

#[test]
fn g6_a_const_enum_answers_the_modifier_the_grammar_recorded() {
    // `const enum E { … }`: the modifier is a token on the enum's own rule, and
    // the body is still the body.
    let tree = parse("const enum E { A, B }");
    let item = tree.items().next().expect("one item");
    assert!(item.is_const_enum());
    assert_eq!(item.name().as_deref(), Some("E"));
    assert_eq!(item.members().count(), 2);

    // A plain `enum` is the same node minus the token, and must answer `false`.
    let tree = parse("enum E { A, B }");
    let item = tree.items().next().expect("one item");
    assert!(!item.is_const_enum());
    assert_eq!(item.name().as_deref(), Some("E"));
    assert_eq!(item.members().count(), 2);

    // Through both wrappers: `export const enum` and `declare const enum`.
    let tree = parse("export const enum F { X }");
    let item = tree.items().next().expect("one item");
    assert!(item.is_const_enum());
    assert_eq!(item.name().as_deref(), Some("F"));
    let tree = parse("declare const enum G { Y }");
    let item = tree.items().next().expect("one item");
    assert!(item.is_const_enum());
    assert_eq!(item.name().as_deref(), Some("G"));
    let tree = parse("export enum H { Z }");
    let item = tree.items().next().expect("one item");
    assert!(!item.is_const_enum(), "`export enum` is not a `const enum`");

    // `const` in front of something that is not an `enum` is **not** this fact:
    // `const x = 1;` is a lexical declaration and already answers
    // `variable_kind() == VarKind::Const`.
    let tree = parse("const enumValue = 1;");
    let item = tree.items().next().expect("one item");
    assert!(!item.is_const_enum());
    assert_eq!(item.variable_kind(), Some(VarKind::Const));

    // A class / function / interface / namespace is not a const enum either.
    for source in [
        "class C {}",
        "function f() {}",
        "interface I {}",
        "namespace N { }",
        "enum E { A }",
    ] {
        let tree = parse(source);
        let item = tree.items().next().expect("one item");
        assert!(!item.is_const_enum(), "{source:?} is not a const enum");
    }
}

#[test]
fn g6_every_enum_in_the_corpus_answers_the_const_modifier_of_its_rule() {
    let mut enums = 0usize;
    let mut const_enums = 0usize;
    let mut files = 0usize;
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            if node.kind() != SyntaxKind::ENUM_DECLARATION {
                continue;
            }
            enums += 1;
            let item = Item::new(node.clone());
            // Independent channel: the non-trivia token in front of the `enum`
            // keyword. `enum_declaration = [ const_kw !_idc ] _ enum_kw …`
            // (`typescript.abnf:952`), so "was the modifier written" is a token
            // position, and the accessor has to agree with it everywhere.
            let tokens: Vec<_> = super::structural_tokens(&node)
                .filter(|token| !token.kind().is_trivia())
                .collect();
            let enum_at = tokens
                .iter()
                .position(|token| token.text() == "enum")
                .unwrap_or_else(|| panic!("{path:?}: an enum with no `enum` keyword"));
            let written_const = enum_at > 0 && tokens[enum_at - 1].text() == "const";
            if written_const {
                const_enums += 1;
            }
            assert_eq!(
                item.is_const_enum(),
                written_const,
                "{path:?}: is_const_enum against the token in front of `enum` ({})",
                item.text()
            );
            assert!(
                item.name().is_some(),
                "{path:?}: an enum without a name: {}",
                item.text()
            );
        }
    }
    println!("enums over {files} file(s): {enums} enum(s), {const_enums} const enum(s)");
    assert!(files > 3_000, "only {files} file(s)");
    // 2026-12-05 (task-255), de-duplicated corpus: 187 enum(s), 42 const enum(s).
    assert!(enums > 180, "only {enums} enum(s)");
    assert!(const_enums > 40, "only {const_enums} const enum(s)");
}

#[test]
fn g7_a_namespace_answers_the_statements_of_its_body() {
    // `namespace N { … }`: the block sits one level down inside `_MODULE`, and
    // the body's statements come out as `Item`s like any other block's.
    let tree = parse("namespace N { const x = 1; }");
    let item = tree.items().next().expect("one item");
    assert_eq!(item.kind(), ItemKind::Namespace);
    assert_eq!(item.name().as_deref(), Some("N"));
    assert!(item.has_block_body());
    let body: Vec<Item> = item.block_items().collect();
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].name().as_deref(), Some("x"));

    // `module M { … }` is the same rule under the other keyword
    // (`typescript.abnf:933` vs `:935`).
    let tree = parse("module M { let y = 2; }");
    let item = tree.items().next().expect("one item");
    assert_eq!(item.kind(), ItemKind::Namespace);
    assert_eq!(item.name().as_deref(), Some("M"));
    assert!(item.has_block_body());
    let body: Vec<Item> = item.block_items().collect();
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].name().as_deref(), Some("y"));

    // An **empty** block is still a block: `block_items() == 0` alone cannot tell
    // `namespace N {}` from a declaration that writes no body at all, which is why
    // `has_block_body()` exists (the `Member::block_items` /
    // `Member::has_block_body` pairing, one level up).
    let tree = parse("namespace Empty { }");
    let item = tree.items().next().expect("one item");
    assert!(item.has_block_body());
    assert_eq!(item.block_items().count(), 0);

    // The `export` inside the body is an item like any other, and the declaration
    // wrapper still resolves.
    let tree = parse("namespace N { export const a = 1; }");
    let item = tree.items().next().expect("one item");
    let body: Vec<Item> = item.block_items().collect();
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].kind(), ItemKind::Export);
    assert_eq!(
        body[0]
            .declaration()
            .and_then(|inner| inner.name())
            .as_deref(),
        Some("a")
    );

    // Through `declare`: `declare namespace D { … }` is an `AMBIENT_DECLARATION`
    // over the same `INTERNAL_MODULE`.
    let tree = parse("declare namespace D { function f(): void; }");
    let item = tree.items().next().expect("one item");
    assert_eq!(item.kind(), ItemKind::AmbientDeclaration);
    assert!(item.has_block_body());
    let body: Vec<Item> = item.block_items().collect();
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].name().as_deref(), Some("f"));

    // Nested: a namespace body's item is itself a namespace with a body.
    let tree = parse("namespace A { namespace B { const x = 1; } }");
    let outer = tree.items().next().expect("one item");
    let inner = outer.block_items().next().expect("one nested declaration");
    assert_eq!(inner.name().as_deref(), Some("B"));
    assert!(inner.has_block_body());
    assert_eq!(inner.block_items().count(), 1);

    // A **string**-named ambient module (`module "m" { … }`) answers its body the
    // same way, and its name too: `Item::name()` answered `None` for this spelling
    // while it was recorded as a limitation in `SYNTAX-REST` §7 #2 — a string name
    // is a `STRING` node, and `declared_name` reads only `IDENTIFIER` /
    // `TYPE_IDENTIFIER` tokens. `SYNTAX-G34` §2 G35 answers the bare name here and
    // keeps the quoting in `Item::namespace_name_is_string`.
    let tree = parse("module \"m\" { const z = 3; }");
    let item = tree.items().next().expect("one item");
    assert!(item.has_block_body());
    assert_eq!(item.block_items().count(), 1);
    assert_eq!(item.name().as_deref(), Some("m"));
    assert!(item.namespace_name_is_string());
}

#[test]
fn g7_every_namespace_in_the_corpus_answers_the_statements_of_its_block() {
    let mut files = 0usize;
    let mut namespaces = 0usize;
    let mut with_block = 0usize;
    let mut statements = 0usize;
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            if !matches!(
                node.kind(),
                SyntaxKind::MODULE | SyntaxKind::INTERNAL_MODULE
            ) {
                continue;
            }
            namespaces += 1;
            let item = Item::new(node.clone());
            // Independent channel: the `statement_block` inside `_MODULE`
            // (`_module = ( string / identifier / nested_identifier ) _ [ statement_block ]`,
            // `typescript.abnf:938`), and the `STATEMENT` children it holds.
            let block = super::child_of_kind(&node, &[SyntaxKind::_MODULE])
                .and_then(|module| super::child_of_kind(&module, &[SyntaxKind::STATEMENT_BLOCK]));
            assert_eq!(
                item.has_block_body(),
                block.is_some(),
                "{path:?}: has_block_body against the `_MODULE` block ({})",
                item.text()
            );
            let expected = match &block {
                Some(block) => super::structural_children(block)
                    .filter(|child| child.kind() == SyntaxKind::STATEMENT)
                    .count(),
                None => 0,
            };
            if block.is_some() {
                with_block += 1;
            }
            assert_eq!(
                item.block_items().count(),
                expected,
                "{path:?}: block_items against the block's own children ({})",
                item.text()
            );
            statements += expected;
        }
    }
    println!(
        "namespaces over {files} file(s): {namespaces} namespace declaration(s), \
         {with_block} with a block, {statements} body statement(s)"
    );
    assert!(files > 3_000, "only {files} file(s)");
    // 2026-12-05 (task-255), de-duplicated corpus: 31 namespace declaration(s).
    assert!(
        namespaces > 25,
        "only {namespaces} namespace declaration(s)"
    );
    assert!(statements > 0, "no namespace body statement at all");
}

// ==========================================================================
// GRAMMAR-FIX — four measured syntax-layer defects, two gates each.
//
// Every gate below was **red** against `src/syntax/generated/grammar.rs` as
// committed, and green after the `.abnf` change plus a regenerate. The red
// and green transcripts are in `work/migrate-align/GRAMMAR-FIX.md`.
//
// All four are grammar gaps, not facade gaps: the tree the grammar built did
// not contain the construct at all. So each gate first asserts the tree is
// **lossless and error-free** (`errors()` empty, one top-level item), and only
// then reads the facet it is about. No gate compares text to decide structure.
// ==========================================================================

// ---------------------------------------------------- 1) `extends B<T>`

/// `class C extends Base<T> { }` — the heritage's type arguments.
///
/// Was red: `_extends_clause_single = expression _ [ type_arguments ]`
/// (`typescript.abnf:922`) let `expression` read `Base<T` as the comparison
/// chain `Base < T` (`_expr_tail` lists `binary_expression` before
/// `instantiation_expression`, `:1246`), `class_body` then failed on `>`, and
/// the whole class degraded to four `EXPRESSION_STATEMENT`s with no class item.
#[test]
fn a_generic_extends_clause_is_one_class_that_answers_its_arguments() {
    // source, heritage head, the argument texts, heritage text
    let cases: [(&str, &str, &[&str], &str); 4] = [
        ("class C extends Base<T> { }", "Base", &["T"], "Base<T>"),
        (
            "class C extends Base<T, U> { }",
            "Base",
            &["T", "U"],
            "Base<T, U>",
        ),
        ("class C<T> extends Base<T> { }", "Base", &["T"], "Base<T>"),
        ("class C extends ns.Base<T> { }", "ns", &["T"], "ns.Base<T>"),
    ];
    for (source, head, arguments, text) in cases {
        let tree = parse(source);
        assert!(
            tree.errors().is_empty(),
            "{source}: recovery regions {:?}",
            tree.errors()
        );
        let items: Vec<Item> = tree.items().collect();
        assert_eq!(
            items.len(),
            1,
            "{source}: {:?}",
            items
                .iter()
                .map(|item| item.debug_name())
                .collect::<Vec<_>>()
        );
        assert_eq!(items[0].kind(), ItemKind::Class, "{source}");
        let super_class = items[0].super_class().unwrap_or_else(|| {
            panic!("{source}: the class answers no heritage at all");
        });
        assert_eq!(super_class.identifier().as_deref(), Some(head), "{source}");
        let got = super_class.type_arguments();
        let got: Vec<String> = got.iter().map(|ty| ty.text()).collect();
        assert_eq!(got, arguments, "{source}");
        // Each argument is a **type reference** (`T`), so its own form is
        // `Identifier` -- `Generic` is the *heritage* (`Base<T>`), which is a
        // `GENERIC_TYPE` node and not an argument.
        assert_eq!(
            super_class.type_arguments()[0].form(),
            TyForm::Identifier,
            "{source}: the argument is a type reference"
        );
        assert_eq!(super_class.text().trim(), text, "{source}");
        assert_eq!(text_at(source, super_class.span()).trim(), text, "{source}");
    }
}

/// The generic heritage is not a special case bolted on: it keeps the class
/// head (type parameters, `implements`, body) it shares with the plain one.
#[test]
fn a_generic_extends_clause_keeps_the_rest_of_the_class_head() {
    let source = "class C<T> extends Base<T> implements I { m() {} }";
    let tree = parse(source);
    assert!(tree.errors().is_empty(), "{:?}", tree.errors());
    let items: Vec<Item> = tree.items().collect();
    assert_eq!(items.len(), 1, "{:?}", items.len());
    let item = &items[0];
    assert_eq!(item.type_parameters().count(), 1);
    assert_eq!(item.implements().len(), 1);
    assert_eq!(item.members().count(), 1);
    assert_eq!(
        item.super_class().unwrap().identifier().as_deref(),
        Some("Base")
    );

    // `abstract` and the no-argument spelling reach the same heritage answer.
    for source in [
        "abstract class C extends Base<T> { }",
        "class C extends Base<T>{}",
    ] {
        let tree = parse(source);
        assert!(tree.errors().is_empty(), "{source}: {:?}", tree.errors());
        let items: Vec<Item> = tree.items().collect();
        assert_eq!(items.len(), 1, "{source}");
        assert_eq!(
            items[0].super_class().unwrap().identifier().as_deref(),
            Some("Base"),
            "{source}"
        );
        assert_eq!(
            items[0].super_class().unwrap().type_arguments().len(),
            1,
            "{source}"
        );
    }

    // Control: the two heritage shapes that already worked keep their answer.
    let plain = parse("class D extends Base { }");
    let items: Vec<Item> = plain.items().collect();
    let super_class = items[0].super_class().unwrap();
    assert_eq!(super_class.kind(), SuperClassKind::Identifier);
    assert!(super_class.type_arguments().is_empty());
    let called = parse("class E extends mixin(B) { }");
    let items: Vec<Item> = called.items().collect();
    assert_eq!(items[0].super_class().unwrap().kind(), SuperClassKind::Call);
}

// ------------------------------------------------------ 2) `async() {}`

/// `class C { async() {} }` — a member **named** `async`.
///
/// Was red: `method_definition`'s `[ async_kw !_idc ]`
/// (`typescript.abnf:850`) ate the name as the modifier and then failed on
/// `(`, so `class_body` fell through to `public_field_definition` and produced
/// `PUBLIC_FIELD_DEFINITION "async"` plus an `ERROR_STATEMENT "() {"`.
#[test]
fn a_member_named_async_is_a_method_not_a_field() {
    for source in [
        "class C { async() {} }",
        "class C { async(x: number) { return x; } }",
    ] {
        let tree = parse(source);
        assert!(
            tree.errors().is_empty(),
            "{source}: recovery regions {:?}",
            tree.errors()
        );
        let items: Vec<Item> = tree.items().collect();
        assert_eq!(items.len(), 1, "{source}");
        let members: Vec<Member> = items[0].members().collect();
        assert_eq!(
            members.len(),
            1,
            "{source}: {:?}",
            members.iter().map(|m| m.debug_name()).collect::<Vec<_>>()
        );
        let member = &members[0];
        assert_eq!(member.debug_name(), "METHOD_DEFINITION", "{source}");
        assert_eq!(member.name().as_deref(), Some("async"), "{source}");
        // `async` here is the name, not the modifier.
        assert!(!member.is_async(), "{source}");
        assert!(member.has_block_body(), "{source}");
    }

    // A parameter list and a body are read through the same member.
    let tree = parse("class C { async(x: number) { return x; } }");
    let items: Vec<Item> = tree.items().collect();
    let member = items[0].members().next().expect("one member");
    assert_eq!(member.parameters().count(), 1);
    assert_eq!(member.block_items().count(), 1);

    // Control: `async` as a *field* name is still a field — the guard is a
    // lookahead on `(`, not a ban on the spelling.
    for source in ["class C { async = 1; }", "class C { async; }"] {
        let tree = parse(source);
        assert!(tree.errors().is_empty(), "{source}: {:?}", tree.errors());
        let items: Vec<Item> = tree.items().collect();
        let members: Vec<Member> = items[0].members().collect();
        assert_eq!(members.len(), 1, "{source}");
        assert_eq!(
            members[0].debug_name(),
            "PUBLIC_FIELD_DEFINITION",
            "{source}"
        );
        assert_eq!(members[0].name().as_deref(), Some("async"), "{source}");
    }
}

/// `async` before a name is still the modifier, and the same rule serves the
/// object literal spelling.
#[test]
fn async_before_a_name_is_still_the_method_modifier() {
    // source, member name, is_async, is_generator
    let cases: [(&str, &str, bool, bool); 4] = [
        ("class C { async m() {} }", "m", true, false),
        ("class C { async *gen() {} }", "gen", true, true),
        ("class C { static async m() {} }", "m", true, false),
        (
            "class C { get async() { return 1; } }",
            "async",
            false,
            false,
        ),
    ];
    for (source, name, is_async, is_generator) in cases {
        let tree = parse(source);
        assert!(tree.errors().is_empty(), "{source}: {:?}", tree.errors());
        let items: Vec<Item> = tree.items().collect();
        let members: Vec<Member> = items[0].members().collect();
        assert_eq!(members.len(), 1, "{source}");
        assert_eq!(members[0].debug_name(), "METHOD_DEFINITION", "{source}");
        assert_eq!(members[0].name().as_deref(), Some(name), "{source}");
        assert_eq!(members[0].is_async(), is_async, "{source}");
        assert_eq!(members[0].is_generator(), is_generator, "{source}");
    }

    // The object literal goes through the same `method_definition` rule.
    let source = "const o = { async() {} };";
    let tree = parse(source);
    assert!(tree.errors().is_empty(), "{:?}", tree.errors());
    let item = tree.items().next().expect("one item");
    let initializer = item
        .declarators()
        .next()
        .and_then(|declarator| declarator.initializer())
        .expect("an initializer");
    let atom = initializer.tree().atom().expect("a literal atom");
    let entries = atom.object_entries();
    assert_eq!(entries.len(), 1, "{source}");
    assert!(
        entries[0].is_method(),
        "{source}: a method entry, not a pair"
    );
    assert_eq!(
        entries[0].key().map(|key| key.text()).as_deref(),
        Some("async"),
        "{source}: the entry is named `async`"
    );
    assert_eq!(
        entries[0].accessor(),
        None,
        "{source}: no `get`/`set` in front of the name"
    );
}

// ------------------------------------------------- 3) `namespace A.B {}`

/// `namespace A.B { … }` — a dotted namespace is **one** declaration.
///
/// Was red: `_module = ( string / identifier / nested_identifier ) …
/// (`typescript.abnf:938`) put `identifier` first; PEG does not backtrack, so
/// `_MODULE` ate `A` and `.B { … }` became an `ERROR_STATEMENT`.
#[test]
fn a_dotted_namespace_is_one_declaration_with_its_body() {
    let cases: [(&str, usize, &str); 3] = [
        ("namespace A.B { const x = 1; }", 1, "A.B"),
        ("namespace A.B.C { export const y = 2; }", 1, "A.B.C"),
        ("module M.N { let z = 3; }", 1, "M.N"),
    ];
    for (source, body, path) in cases {
        let tree = parse(source);
        assert!(
            tree.errors().is_empty(),
            "{source}: recovery regions {:?}",
            tree.errors()
        );
        let items: Vec<Item> = tree.items().collect();
        assert_eq!(
            items.len(),
            1,
            "{source}: {:?}",
            items
                .iter()
                .map(|item| item.debug_name())
                .collect::<Vec<_>>()
        );
        let item = &items[0];
        assert_eq!(item.kind(), ItemKind::Namespace, "{source}");
        assert!(item.has_block_body(), "{source}");
        assert_eq!(item.block_items().count(), body, "{source}");
        // **One declaration owns the whole spelling.** `items.len() == 1` with a
        // clean `errors()` already says the `.B` half was not spilled into a
        // recovery region; the byte assertion says the item owns exactly this
        // text, so nothing was quietly trimmed either.
        assert_eq!(item.text().trim_end(), source.trim_end(), "{source}");
        assert!(
            item.text().contains(path),
            "{source}: {:?} does not carry {path}",
            item.text()
        );
        // A dotted path is **one name position the facade does not join**:
        // `declared_name` walks to the first `IDENTIFIER` token, so `A.B.C`
        // answers `A`. The path is not lost (the item owns its bytes, asserted
        // above) but it is not joined either; joining it would have to answer
        // `A.B.C`, which no `Item::name` contract does today. Pinned so a later
        // accessor change shows up as a diff here.
        assert_eq!(
            item.name().as_deref(),
            Some(path.split('.').next().expect("a path")),
            "{source}: the leftmost name, not the joined path"
        );
    }
}

/// The single-name spelling is untouched, at the top level and nested.
#[test]
fn a_single_name_namespace_keeps_its_name_and_body() {
    for (source, name, body) in [
        ("namespace A { }", "A", 0),
        ("namespace A { const x = 1; }", "A", 1),
        ("module M { let y = 2; }", "M", 1),
    ] {
        let tree = parse(source);
        assert!(tree.errors().is_empty(), "{source}: {:?}", tree.errors());
        let items: Vec<Item> = tree.items().collect();
        assert_eq!(items.len(), 1, "{source}");
        assert_eq!(items[0].kind(), ItemKind::Namespace, "{source}");
        assert_eq!(items[0].name().as_deref(), Some(name), "{source}");
        assert!(items[0].has_block_body(), "{source}");
        assert_eq!(items[0].block_items().count(), body, "{source}");
    }

    // A dotted namespace nested inside another one.
    let tree = parse("namespace A { namespace B.C { const x = 1; } }");
    assert!(tree.errors().is_empty(), "{:?}", tree.errors());
    let outer = tree.items().next().expect("an outer item");
    assert_eq!(outer.kind(), ItemKind::Namespace);
    assert_eq!(outer.name().as_deref(), Some("A"));
    let body: Vec<Item> = outer.block_items().collect();
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].kind(), ItemKind::Namespace);
    // `B` -- the leftmost name of the dotted path `B.C`.
    assert_eq!(body[0].name().as_deref(), Some("B"));
    assert!(body[0].has_block_body());
    assert_eq!(body[0].block_items().count(), 1);

    // ... and one behind `declare`, where the namespace is the ambient
    // declaration's payload rather than the item itself.
    let tree = parse("declare namespace D.E { function f(): void; }");
    assert!(tree.errors().is_empty(), "{:?}", tree.errors());
    let ambient = tree.items().next().expect("an ambient item");
    assert_eq!(ambient.kind(), ItemKind::AmbientDeclaration);
    let namespace = ambient.declaration().expect("the declared namespace");
    assert_eq!(namespace.kind(), ItemKind::Namespace);
    assert_eq!(namespace.name().as_deref(), Some("D"));
    assert!(namespace.has_block_body());
    let body: Vec<Item> = namespace.block_items().collect();
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].kind(), ItemKind::Function);
}

// --------------------------------------------------------- 4) `f?.()`

/// `f?.()` — an optional call is a **call step**.
///
/// Was red: `call_expression = [ type_arguments _ ] _ arguments /
/// template_string` (`typescript.abnf:658`) had no optional branch, so `?.(` matched
/// nothing and was eaten by the S6 recovery region.
#[test]
fn an_optional_call_is_a_call_step() {
    let source = "f?.();";
    let tree = parse(source);
    assert!(
        tree.errors().is_empty(),
        "{source}: recovery regions {:?}",
        tree.errors()
    );
    let items: Vec<Item> = tree.items().collect();
    assert_eq!(items.len(), 1, "{source}");
    let statement = items[0].statement_shape().expect("a statement");
    let StatementShape::Expression(expression_statement) = statement else {
        panic!("{source}: not an expression statement");
    };
    let expression = expression_statement.expression().expect("one expression");
    let tails = expression.tails();
    assert_eq!(tails.len(), 1, "{source}: {:?}", tails);
    assert_eq!(tails[0].kind(), ExprTailKind::Call, "{source}");
    assert!(
        tails[0].is_optional_chain(),
        "{source}: the `?.` is on the call"
    );
    assert_eq!(tails[0].call_arguments().len(), 0);

    // Two arguments, and the argument list is still a real `ARGUMENTS` node.
    let tree = parse("f?.(1, 2);");
    assert!(tree.errors().is_empty(), "{:?}", tree.errors());
    let expression = {
        let items: Vec<Item> = tree.items().collect();
        let StatementShape::Expression(statement) = items[0].statement_shape().unwrap() else {
            panic!("not an expression statement");
        };
        statement.expression().unwrap()
    };
    let tails = expression.tails();
    assert_eq!(tails.len(), 1);
    assert_eq!(tails[0].kind(), ExprTailKind::Call);
    assert!(tails[0].is_optional_chain());
    assert_eq!(tails[0].call_arguments().len(), 2);
    assert!(tails[0].call_arguments_node().is_some());
}

/// The operator lands on the step that wrote it: a chain keeps one optional
/// step and the plain steps stay plain.
#[test]
fn the_optional_operator_lands_on_the_step_that_wrote_it() {
    // source, tail kinds, which tail index carries `?.`
    let cases: [(&str, Vec<ExprTailKind>, Vec<usize>); 4] = [
        ("f?.x;", vec![ExprTailKind::Member], vec![0]),
        ("f();", vec![ExprTailKind::Call], vec![]),
        (
            "a.b?.(x);",
            vec![ExprTailKind::Member, ExprTailKind::Call],
            vec![1],
        ),
        (
            "f?.().g();",
            vec![ExprTailKind::Call, ExprTailKind::Member, ExprTailKind::Call],
            vec![0],
        ),
    ];
    for (source, kinds, optional) in cases {
        let tree = parse(source);
        assert!(
            tree.errors().is_empty(),
            "{source}: recovery regions {:?}",
            tree.errors()
        );
        let items: Vec<Item> = tree.items().collect();
        assert_eq!(items.len(), 1, "{source}");
        let StatementShape::Expression(statement) = items[0].statement_shape().unwrap() else {
            panic!("{source}: not an expression statement");
        };
        let tails = statement.expression().unwrap().tails();
        let got: Vec<ExprTailKind> = tails.iter().map(|tail| tail.kind()).collect();
        assert_eq!(got, kinds, "{source}");
        let got_optional: Vec<usize> = tails
            .iter()
            .enumerate()
            .filter(|(_, tail)| tail.is_optional_chain())
            .map(|(index, _)| index)
            .collect();
        assert_eq!(got_optional, optional, "{source}");
    }

    // A generic optional call keeps its type arguments on the same step.
    let tree = parse("f<T>?.();");
    assert!(tree.errors().is_empty(), "{:?}", tree.errors());
    let items: Vec<Item> = tree.items().collect();
    let StatementShape::Expression(statement) = items[0].statement_shape().unwrap() else {
        panic!("not an expression statement");
    };
    let tails = statement.expression().unwrap().tails();
    assert_eq!(tails.len(), 1);
    assert_eq!(tails[0].kind(), ExprTailKind::Call);
    assert!(tails[0].is_optional_chain());
    assert_eq!(tails[0].type_arguments().len(), 1);
}

// ------------------------------- G31 / G36 / G35 red gates (SYNTAX-G34 batch)
//
// `ETS2AIM-SHAPES` §4 measured four facade gaps on the consumer side. Each gate
// below was written **before** its accessor existed and asserts the answer the
// source wrote; the batch report (`SYNTAX-G34.md` §3) quotes the red run.
//
// This block uses only the existing API on purpose, so the red is a **runtime**
// failure carrying `left`/`right` — the point is that today's facade answers a
// different thing, not that the question cannot be spelled.

/// **G31** — `undefined` is an identifier-shaped operand.
///
/// The grammar gives it a token rule of its own (`undefined = $( "undefined" )`,
/// `typescript.abnf:811`) and wraps it in `_identifier = ( undefined !_idc /
/// identifier )` (`:777`), so every operand question must answer
/// `AtomKind::Identifier` plus the name — and must **not** answer
/// `LiteralValue`: `undefined` is a name, not a literal, which is how `oxc`
/// reads it (`IdentifierReference { name: "undefined" }`).
#[test]
fn g31_undefined_is_an_identifier_operand() {
    // 1) as an initializer
    let atom = initialiser_of("const a = undefined;")
        .tree()
        .atom()
        .expect("`undefined` is a leaf operand");
    assert_eq!(atom.kind(), Some(AtomKind::Identifier), "initializer kind");
    assert_eq!(
        atom.identifier().as_deref(),
        Some("undefined"),
        "initializer name"
    );
    assert_eq!(atom.literal(), None, "`undefined` is not a literal");

    // 2) as the right operand of a comparison
    let tree = initialiser_of("const b = x === undefined;").tree();
    let ExprTree::Binary(binary) = &tree else {
        panic!("`x === undefined` is not a binary expression: {tree}");
    };
    let right = binary.right().atom().expect("the right operand");
    assert_eq!(right.kind(), Some(AtomKind::Identifier), "comparison kind");
    assert_eq!(
        right.identifier().as_deref(),
        Some("undefined"),
        "comparison name"
    );

    // 3) as a bare expression statement
    let items = items_of_source("undefined;");
    let shape = items[0].statement_shape().expect("an expression statement");
    let StatementShape::Expression(statement) = shape else {
        panic!("`undefined;` is not an expression statement");
    };
    let expression = statement.expression().expect("one expression");
    let atom = expression.tree().atom().expect("a leaf operand");
    assert_eq!(atom.kind(), Some(AtomKind::Identifier), "bare kind");
    assert_eq!(atom.identifier().as_deref(), Some("undefined"), "bare name");
}

/// **G36** — a member's span runs through the `;` the source wrote.
///
/// `oxc` answers `Property span=10..16` for `class A { x = 1; }` and `10..15` for
/// `class A { x = 1 }`; the facade answered `10..15` for both, because this
/// grammar writes the member's terminator as a **sibling** `_SEMICOLON` inside
/// `CLASS_BODY` (`class_body = l_curly _ *( _ ( … ) _ ( _semicolon / comma ) … )`,
/// `typescript.abnf:831`). A member's range is the member as written, so the
/// written `;` belongs to it — the same relation `Item::span` already has with a
/// declaration's `;` (`let a = 1;` answers `0..10`, the `;` included).
#[test]
fn g36_a_member_span_ends_at_the_semicolon_it_wrote() {
    // 1) a field with `;`
    let source = "class A { x = 1; }";
    let class = items_of_source(source).remove(0);
    let member = class.members().next().expect("one member");
    assert_eq!(member.span(), (10, 16), "`x = 1;` is 10..16");
    assert_eq!(text_at(source, member.span()), "x = 1;");

    // 2) the same field without `;` — the ASI spelling, unchanged
    let source = "class A { x = 1 }";
    let class = items_of_source(source).remove(0);
    let member = class.members().next().expect("one member");
    assert_eq!(member.span(), (10, 15), "`x = 1` is 10..15");
    assert_eq!(text_at(source, member.span()), "x = 1");

    // 3) an empty class has no member to ask
    let class = items_of_source("class E {}").remove(0);
    assert_eq!(class.members().count(), 0);

    // 4) a method with a body, written with `;`
    let source = "class M { m() { go(); }; }";
    let class = items_of_source(source).remove(0);
    let member = class.members().next().expect("one member");
    assert_eq!(text_at(source, member.span()), "m() { go(); };");

    // 5) an abstract method signature with `;` (`oxc`: 19..38 for
    //    `abstract class D { abstract m(): void; }`)
    let source = "abstract class D { abstract m(): void; }";
    let class = items_of_source(source).remove(0);
    let member = class.members().next().expect("one member");
    assert_eq!(member.span(), (19, 38), "`abstract m(): void;` is 19..38");
}

/// **G35 (a)** — a string-named module answers its name.
///
/// `module "m" { … }` writes the name as a `string` (`_module = ( string /
/// identifier !( _ dot ) / nested_identifier ) _ [ statement_block ]`,
/// `typescript.abnf:938`). `aim::NamespaceDeclaration.name` holds the bare name
/// and `name_is_string` the quoting, so the facade must answer `m`, not `None`;
/// `Item::name` answering `None` here was recorded as a limitation in
/// `SYNTAX-REST` §7 #2 and is what this batch removes.
#[test]
fn g35_a_string_named_module_answers_its_name() {
    let item = items_of_source("module \"m\" { const z = 3; }").remove(0);
    assert_eq!(item.kind(), ItemKind::Namespace);
    assert_eq!(
        item.name().as_deref(),
        Some("m"),
        "the bare name, no quotes"
    );
    assert!(item.has_block_body());
}

// ------------------------------------- G34 / G35 accessor gates (SYNTAX-G34)
//
// These two groups ask questions the facade had **no accessor** for at all, so
// the red run is a compile error naming the missing method (`E0599`), quoted in
// `SYNTAX-G34.md` §3.3. They are the shapes `ETS2AIM-SHAPES` §4 G34 / G35 asked
// for, each pinned from the tree.

/// **G34** — a function's / a method's body is handed out as a `BlockStatement`.
///
/// `Item::block_items()` answers the statements and `has_block_body()` the yes/no,
/// but nothing answered "the body **as a block**", so `aim::Block.span` and
/// `aim::Block.directives` — the two fields `lower_function_body` fills from
/// `oxc`'s `FunctionBody` — had no facade answer for either side
/// (`ETS2AIM-SHAPES` §4.1: 1203 functions + 500 classes).
#[test]
fn g34_a_function_body_is_a_block_statement() {
    // 1) a function with a body: the block is `{ go(); }` at 13..22
    let source = "function f() { go(); }";
    let item = items_of_source(source).remove(0);
    let block = item.block_body().expect("a function body");
    assert_eq!(block.span(), (13, 22));
    assert_eq!(text_at(source, block.span()), "{ go(); }");
    assert_eq!(block.items().count(), 1);
    assert_eq!(block.directives().count(), 0);
    assert_eq!(
        block.items().count(),
        item.block_items().count(),
        "the handle and `block_items()` walk the same block"
    );

    // 2) a method with a body
    let source = "class A { m() { go(); } }";
    let class = items_of_source(source).remove(0);
    let member = class.members().next().expect("one member");
    let block = member.block_body().expect("a method body");
    assert_eq!(text_at(source, block.span()), "{ go(); }");
    assert_eq!(block.items().count(), 1);

    // 3) an empty body is still a block (the answer `has_block_body()` cannot
    //    give on its own); a body-less signature has none at all.
    let item = items_of_source("function e() {}").remove(0);
    let block = item.block_body().expect("an empty body is a block");
    assert_eq!(block.span(), (13, 15));
    assert_eq!(block.items().count(), 0);
    assert!(item.has_block_body());
    let item = items_of_source("declare function s(): void;").remove(0);
    assert!(item.block_body().is_none(), "a signature writes no block");

    // 4) the directive prologue travels with the handle — this is the pair
    //    `aim::Block.directives` holds (`oxc`'s `Directive::directive`, the
    //    spelling, not the cooked value).
    let source = "function d() { \"use strict\"; go(); }";
    let item = items_of_source(source).remove(0);
    let block = item.block_body().expect("a body with a prologue");
    let directives: Vec<_> = block.directives().collect();
    assert_eq!(directives.len(), 1);
    assert_eq!(directives[0].raw().as_deref(), Some("use strict"));
    assert_eq!(block.items().count(), 2);

    // 5) a bare block statement is its own body, and an `export`ed function
    //    answers through the wrapper.
    let item = items_of_source("{ go(); }").remove(0);
    let block = item.block_body().expect("a bare block is a block");
    assert_eq!(block.items().count(), 1);
    let item = items_of_source("export function f() { go(); }").remove(0);
    assert_eq!(item.kind(), ItemKind::Export);
    assert_eq!(
        item.block_body().expect("through `export`").items().count(),
        1
    );
}

/// **G35 (b)** — which keyword wrote the namespace, and the whole dotted path.
///
/// `namespace N {}` / `module M {}` / `declare global {}` all answer
/// `ItemKind::Namespace`-or-`AmbientDeclaration`, and `Item::name()` answers only
/// the **leftmost** name of a dotted path (`A` for `A.B.C`, pinned by
/// `a_dotted_namespace_is_one_declaration_with_its_body`). `aim`'s
/// `NamespaceDeclaration` stores `kind` and `name_is_string`, and the consumer
/// needs the whole path, so the two answers get accessors of their own.
#[test]
fn g35_a_namespace_answers_its_keyword_and_its_full_path() {
    // 1) `namespace` → the `namespace` keyword
    let item = items_of_source("namespace A { const x = 1; }").remove(0);
    assert_eq!(item.kind(), ItemKind::Namespace);
    assert_eq!(item.namespace_kind(), Some(NamespaceKind::Namespace));
    assert_eq!(item.namespace_path().as_deref(), Some("A"));
    assert!(!item.namespace_name_is_string());

    // 2) `module` → the `module` keyword. The two spellings differ *only* in the
    //    keyword (both names are identifiers), which is why `ItemKind` cannot
    //    answer it and a token read is the only honest answer.
    let item = items_of_source("module M { const x = 1; }").remove(0);
    assert_eq!(item.kind(), ItemKind::Namespace);
    assert_eq!(item.namespace_kind(), Some(NamespaceKind::Module));
    assert_eq!(item.name().as_deref(), Some("M"));

    // 3) `declare global { … }` → the `global` spelling
    //    (`ambient_declaration = declare_kw !_idc _ ( declaration / global_kw
    //    !_idc _ statement_block / … )`, `typescript.abnf:928`)
    let item = items_of_source("declare global { interface X { a: number } }").remove(0);
    assert_eq!(item.kind(), ItemKind::AmbientDeclaration);
    assert_eq!(item.namespace_kind(), Some(NamespaceKind::Global));
    let block = item.block_body().expect("the global block");
    assert_eq!(block.items().count(), 1);

    // 4) a string name: the bare name and the `name_is_string` bit
    let item = items_of_source("module \"m\" { }").remove(0);
    assert_eq!(item.namespace_kind(), Some(NamespaceKind::Module));
    assert_eq!(item.name().as_deref(), Some("m"));
    assert!(item.namespace_name_is_string());

    // 5) a dotted path: `name()` stays the leftmost name (its contract for all
    //    five declaration families), `namespace_path()` answers the whole path
    for (source, path) in [
        ("namespace A.B { const x = 1; }", "A.B"),
        ("namespace A.B.C { const x = 1; }", "A.B.C"),
        ("module M.N { let z = 3; }", "M.N"),
    ] {
        let item = items_of_source(source).remove(0);
        assert_eq!(
            item.name().as_deref(),
            Some(path.split('.').next().expect("a path")),
            "{source}: `name()` is the leftmost name"
        );
        assert_eq!(item.namespace_path().as_deref(), Some(path), "{source}");
    }

    // 6) `declare namespace D.E` through the ambient wrapper: the keyword and
    //    the path are answered off the declaration, not the wrapper.
    let item = items_of_source("declare namespace D.E { function f(): void; }").remove(0);
    assert_eq!(item.kind(), ItemKind::AmbientDeclaration);
    let namespace = item.declaration().expect("the declared namespace");
    assert_eq!(namespace.namespace_kind(), Some(NamespaceKind::Namespace));
    assert_eq!(namespace.namespace_path().as_deref(), Some("D.E"));

    // 7) a non-namespace item answers neither question: this accessor does not
    //    invent a keyword for a class or a function.
    let item = items_of_source("class C { x = 1; }").remove(0);
    assert_eq!(item.namespace_kind(), None);
    assert_eq!(item.namespace_path(), None);
    assert!(!item.namespace_name_is_string());
}

// ---------------------------- G31 / G34 / G35 / G36 corpus gates (SYNTAX-G34)
//
// One walk per gap over `fixtures/**`, each comparing the facade's answer against
// an **independent channel** read off the same nodes (a token's text, the node
// kind of the name position, the marker's own bytes) — the shape every earlier
// group in this file uses, so a corpus-sized disagreement cannot hide behind the
// synthetic cases.

/// **G31 corpus** — every `undefined` operand answers `Identifier` and its name.
///
/// Independent channel: the operand node's own `UNDEFINED` token
/// (`undefined = $( "undefined" )`, `typescript.abnf:811`).
#[test]
fn g31_every_undefined_operand_in_the_corpus_answers_its_name() {
    let mut files = 0usize;
    let mut operands = 0usize;
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            if node.kind() != SyntaxKind::_IDENTIFIER {
                continue;
            }
            let spelled_undefined =
                super::structural_tokens(&node).any(|token| token.kind() == SyntaxKind::UNDEFINED);
            if !spelled_undefined {
                continue;
            }
            operands += 1;
            let atom = super::expr::atom_of_node(&node)
                .unwrap_or_else(|| panic!("{}: `undefined` is not a leaf operand", path.display()));
            assert_eq!(
                atom.kind(),
                Some(AtomKind::Identifier),
                "{}: `undefined` operand",
                path.display()
            );
            assert_eq!(
                atom.identifier().as_deref(),
                Some("undefined"),
                "{}: `undefined` operand name",
                path.display()
            );
        }
    }
    println!("G31 corpus: {operands} `undefined` operand(s) over {files} file(s)");
    assert!(
        files > 100,
        "only {files} file(s) — run from the crate root"
    );
    assert!(operands > 100, "only {operands} `undefined` operand(s)");
}

/// **G34 corpus** — every body the facade claims is handed out as a block, and
/// the three answers about it (span, text, statements) agree.
#[test]
fn g34_every_body_in_the_corpus_is_handed_out_as_a_block() {
    let mut files = 0usize;
    let mut item_bodies = 0usize;
    let mut member_bodies = 0usize;
    let mut prologued = 0usize;
    for (path, text, tree) in corpus_trees() {
        files += 1;
        for item in tree.items() {
            if item.has_block_body() {
                item_bodies += 1;
                let block = item.block_body().unwrap_or_else(|| {
                    panic!("{}: no block for a body ({})", path.display(), item.text())
                });
                assert_eq!(
                    text_at(&text, block.span()),
                    block.text(),
                    "{}: the block's span is not its text",
                    path.display()
                );
                assert_eq!(
                    block.items().count(),
                    item.block_items().count(),
                    "{}: the handle and `block_items()` disagree",
                    path.display()
                );
                prologued += block.directives().count();
            }
            for member in item.members() {
                if !member.has_block_body() {
                    continue;
                }
                member_bodies += 1;
                let block = member.block_body().unwrap_or_else(|| {
                    panic!(
                        "{}: no block for a member body ({})",
                        path.display(),
                        member.text()
                    )
                });
                assert_eq!(
                    text_at(&text, block.span()),
                    block.text(),
                    "{}: the member block's span is not its text",
                    path.display()
                );
                assert_eq!(
                    block.items().count(),
                    member.block_items().count(),
                    "{}: the member handle and `block_items()` disagree",
                    path.display()
                );
                prologued += block.directives().count();
            }
        }
    }
    println!(
        "G34 corpus: {item_bodies} item bod(ies), {member_bodies} member bod(ies), {prologued} directive(s) over {files} file(s)"
    );
    assert!(files > 100, "only {files} file(s)");
    assert!(item_bodies > 100, "only {item_bodies} item bod(ies)");
    assert!(member_bodies > 100, "only {member_bodies} member bod(ies)");
}

/// **G35 corpus** — every module declaration answers its keyword, its whole name
/// and whether the name is a string, against the name position of its `_MODULE`.
#[test]
fn g35_every_namespace_in_the_corpus_answers_its_keyword_and_its_name() {
    use std::collections::BTreeMap;

    let mut files = 0usize;
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut string_names = 0usize;
    let mut dotted = 0usize;
    let mut declared = 0usize;
    for (path, _text, tree) in corpus_trees() {
        files += 1;
        for node in tree.root_node().descendants() {
            // Independent channel: the node kind of the declaration, plus the name
            // position of its `_MODULE` (`_module = ( string / identifier !( _ dot )
            // / nested_identifier ) _ [ statement_block ]`, `typescript.abnf:938`).
            let expected = match node.kind() {
                SyntaxKind::MODULE => NamespaceKind::Module,
                SyntaxKind::INTERNAL_MODULE => NamespaceKind::Namespace,
                SyntaxKind::AMBIENT_DECLARATION => {
                    if !super::structural_tokens(&node)
                        .any(|token| token.kind() == SyntaxKind::GLOBAL_KW)
                    {
                        continue;
                    }
                    declared += 1;
                    NamespaceKind::Global
                }
                _ => continue,
            };
            let item = Item::new(node.clone());
            assert_eq!(
                item.namespace_kind(),
                Some(expected),
                "{}: namespace kind",
                path.display()
            );
            let kind_name = format!("{expected:?}");
            *kinds.entry(kind_name).or_default() += 1;
            if expected == NamespaceKind::Global {
                assert_eq!(item.namespace_path().as_deref(), Some("global"));
                assert!(!item.namespace_name_is_string());
                continue;
            }
            let module = super::child_of_kind(&node, &[SyntaxKind::_MODULE])
                .unwrap_or_else(|| panic!("{}: no `_MODULE`", path.display()));
            let is_string = super::child_of_kind(&module, &[SyntaxKind::STRING]).is_some();
            assert_eq!(
                item.namespace_name_is_string(),
                is_string,
                "{}: `name_is_string`",
                path.display()
            );
            if is_string {
                string_names += 1;
            }
            if super::child_of_kind(&module, &[SyntaxKind::NESTED_IDENTIFIER]).is_some() {
                dotted += 1;
            }
            // Independent channel for the path: the **bytes** of the name holder
            // (`node.text()` of the `NESTED_IDENTIFIER`, or the bare `IDENTIFIER`
            // token), or the string's body — a read that shares no code with the
            // accessor beyond the node kinds the grammar wrote.
            let expected_path = match super::child_of_kind(&module, &[SyntaxKind::STRING]) {
                Some(string) => super::expr::string_body(&string),
                None => super::structural_children(&module)
                    .find(|child| {
                        matches!(
                            child.kind(),
                            SyntaxKind::NESTED_IDENTIFIER | SyntaxKind::NESTED_TYPE_IDENTIFIER
                        )
                    })
                    .map(|holder| holder.text().to_string().trim().to_owned())
                    .or_else(|| {
                        super::structural_tokens(&module)
                            .find(|token| {
                                matches!(
                                    token.kind(),
                                    SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER
                                )
                            })
                            .map(|token| token.text().to_owned())
                    }),
            };
            assert_eq!(
                item.namespace_path(),
                expected_path,
                "{}: namespace path",
                path.display()
            );
            assert_eq!(
                item.name(),
                expected_path.as_deref().map(|path| path
                    .split('.')
                    .next()
                    .unwrap_or(path)
                    .to_owned()),
                "{}: `name()` is the leftmost name",
                path.display()
            );
        }
    }
    let counted: usize = kinds.values().sum();
    println!(
        "G35 corpus: {counted} namespace declaration(s) {kinds:?}, {string_names} string name(s), {dotted} dotted, {declared} `declare global` over {files} file(s)"
    );
    assert!(files > 100, "only {files} file(s)");
    assert!(counted > 10, "only {counted} namespace declaration(s)");
}

/// **G36 corpus** — a member whose `;` is written answers a span that ends at it,
/// and one that is ASI-terminated does not.
#[test]
fn g36_every_member_terminator_in_the_corpus_is_inside_its_span() {
    let mut files = 0usize;
    let mut members = 0usize;
    let mut written = 0usize;
    let mut inserted = 0usize;
    let mut none = 0usize;
    for (path, text, tree) in corpus_trees() {
        files += 1;
        for item in tree.items() {
            for member in item.members() {
                members += 1;
                let (start, end) = member.span();
                assert!(
                    start < end && end <= text.len(),
                    "{}: member span {start}..{end} out of bounds",
                    path.display()
                );
                let slice = &text[start..end];
                match member.semicolon() {
                    Some(verdict) if verdict.is_present() => {
                        written += 1;
                        assert!(
                            slice.ends_with(';'),
                            "{}: span does not end at the written `;`: {slice:?}",
                            path.display()
                        );
                    }
                    Some(verdict) => {
                        assert!(verdict.is_inserted() || verdict.is_missing());
                        inserted += 1;
                        assert!(
                            !slice.ends_with(';'),
                            "{}: ASI-terminated member's span ends in `;`: {slice:?}",
                            path.display()
                        );
                    }
                    None => {
                        none += 1;
                        assert!(
                            !slice.ends_with(';'),
                            "{}: member without a semicolon slot ends in `;`: {slice:?}",
                            path.display()
                        );
                    }
                }
            }
        }
    }
    println!(
        "G36 corpus: {members} member(s) over {files} file(s) — {written} written `;`, {inserted} ASI, {none} no slot"
    );
    assert!(files > 100, "only {files} file(s)");
    assert!(members > 1000, "only {members} member(s)");
    assert!(written > 0, "no member with a written `;` in the corpus");
}

// ------------------------------------------- `SYNTAX-GAP`: the six measured gaps
//
// `ets2aim-stmt-nested` widened `StatementIn` to sixteen statement shapes and took the
// dual-base gate's `COMPARED` from 8 527 to 9 396. The first run that reached the six
// source shapes below answered them the other way round from `oxc` — measured on the
// tree that batch landed on: **differ 2** (`function isString(value: string | number):
// value is string`, where `oxc`'s `ReturnType` is `raw="value is string" span=198..215`
// and this base answered `none`) and **boundary (typed only) 13** (a destructuring
// parameter answering `binding="x"`, `return import('m')` lowered as
// `Call(Identifier "import")`, `let value!: number` lowered with `definite=false`,
// `return new.target` lowered as `StaticMember property="target"`, and
// `return this.#hidden` lowered as `StaticMember property="#hidden"`).
//
// Four of the six are facade questions and are asked here through the accessors a
// consumer asks; the other two are grammar questions, and the only thing a gate can
// assert about them is what the tree says, so those two read `AtomKind` and the rule's
// own token sequence.

#[test]
fn a_destructuring_parameter_answers_no_name() {
    fn names_of(source: &str) -> Vec<Option<String>> {
        items_of_source(source)
            .into_iter()
            .next()
            .expect("one function")
            .parameters()
            .map(|parameter| parameter.name())
            .collect()
    }

    // `{ … }` and `[ … ]` are patterns in parameter position: the tree spells them as
    // `_PARAMETER_NAME > PATTERN > _LHS_EXPRESSION > PRIMARY_EXPRESSION > OBJECT / ARRAY`,
    // so the object's first property is *not* the parameter's name.
    assert_eq!(names_of("function f({ x, y }: T) {}"), [None]);
    assert_eq!(names_of("function g([a, b]: T) {}"), [None]);
    assert_eq!(names_of("function h({ a: b }: T) {}"), [None]);
    assert_eq!(names_of("function h({ a: { b } }: T) {}"), [None]);
    assert_eq!(names_of("function h([a, ...b]: T) {}"), [None]);
    // One destructuring parameter does not swallow its neighbours.
    assert_eq!(
        names_of("function k({ a, b }: T, c: number) {}"),
        [None, Some("c".to_owned())]
    );
    // The two spellings that do bind a name keep it.
    assert_eq!(names_of("function i(x: T) {}"), [Some("x".to_owned())]);
    assert_eq!(
        names_of("function j(...xs: T[]) {}"),
        [Some("xs".to_owned())]
    );
    // An arrow's parameter list is the same `_PARAMETER_NAME` rule, read through
    // `ArrowParam::name`, which delegates here for both spellings.
    let arrow = expr_of("const h = ({ x }: T) => x;")
        .tree()
        .atom()
        .expect("an arrow is a leaf");
    let parts = arrow.arrow_parts().expect("an arrow answers its payload");
    assert_eq!(parts.params()[0].name(), None);
    let arrow = expr_of("const h = (x: T) => x;")
        .tree()
        .atom()
        .expect("an arrow is a leaf");
    let parts = arrow.arrow_parts().expect("an arrow answers its payload");
    assert_eq!(parts.params()[0].name().as_deref(), Some("x"));
}

/// The `BindingPattern` reader answers **both** node families through one type.
///
/// A declarator writes the **pattern** family (`_DESTRUCTURING_PATTERN > OBJECT_PATTERN` /
/// `ARRAY_PATTERN`); a parameter and an assignment target write the **expression** family
/// (`_PARAMETER_NAME > PATTERN > … > OBJECT` / `ARRAY`). The consumer's target shape is
/// `aim::BindingPattern`, which knows nothing about the split, so the facade must not leak it
/// either — every assertion below reads the same enum whichever family the source wrote.
#[test]
fn a_binding_pattern_answers_both_of_its_node_families() {
    // Declarator position: `{ a, b: c }` — a shorthand and a renamed binding.
    let source = "const { a, b: c } = holder;";
    let declarator = items_of_source(source)
        .into_iter()
        .next()
        .expect("one declaration")
        .declarators()
        .next()
        .expect("one declarator");
    let binding = declarator.binding().expect("a pattern");
    let BindingKind::Object(object) = binding.kind() else {
        panic!("expected an object pattern, got {binding:?}");
    };
    assert_eq!(object.properties.len(), 2);
    assert_eq!(object.properties[0].0, "a");
    assert!(matches!(
        object.properties[0].1.kind(),
        BindingKind::Identifier { name, .. } if name == "a"
    ));
    assert_eq!(object.properties[1].0, "b");
    assert!(matches!(
        object.properties[1].1.kind(),
        BindingKind::Identifier { name, .. } if name == "c"
    ));
    // The span is the pattern's own bytes, with the annotation widening it when written.
    assert_eq!(&source[object.span.0..object.span.1], "{ a, b: c }");
    assert!(object.rest.is_none());

    // A plain declarator answers the same type with the identifier.
    let declarator = items_of_source("const x = 1;")
        .into_iter()
        .next()
        .expect("one declaration")
        .declarators()
        .next()
        .expect("one declarator");
    assert!(matches!(
        declarator.binding().expect("a binding").kind(),
        BindingKind::Identifier { name, .. } if name == "x"
    ));

    // An array pattern counts its **holes**: `[a, , b]` is three slots, the middle empty.
    let declarator = items_of_source("const [a, , b] = xs;")
        .into_iter()
        .next()
        .expect("one declaration")
        .declarators()
        .next()
        .expect("one declarator");
    let binding = declarator.binding().expect("a pattern");
    let BindingKind::Array(array) = binding.kind() else {
        panic!("expected an array pattern, got {binding:?}");
    };
    assert_eq!(array.elements.len(), 3);
    assert!(array.elements[1].is_none(), "the middle slot is a hole");

    // A rest element keeps its target; `aim` stores only its name.
    let declarator = items_of_source("const [a, ...rest] = xs;")
        .into_iter()
        .next()
        .expect("one declaration")
        .declarators()
        .next()
        .expect("one declarator");
    let binding = declarator.binding().expect("a pattern");
    let BindingKind::Array(array) = binding.kind() else {
        panic!("expected an array pattern, got {binding:?}");
    };
    assert!(matches!(
        array.rest.as_deref().map(|rest| rest.kind()),
        Some(BindingKind::Rest { .. })
    ));

    // A default (`{ a = 1 }`) is a binding assignment carrying its right-hand expression.
    let source = "const { a = 1 } = x;";
    let declarator = items_of_source(source)
        .into_iter()
        .next()
        .expect("one declaration")
        .declarators()
        .next()
        .expect("one declarator");
    let binding = declarator.binding().expect("a pattern");
    let BindingKind::Object(object) = binding.kind() else {
        panic!("expected an object pattern, got {binding:?}");
    };
    let BindingKind::Assignment(assignment) = object.properties[0].1.kind() else {
        panic!("expected a default, got {:?}", object.properties[0].1);
    };
    assert_eq!(&source[assignment.span.0..assignment.span.1], "a = 1");
    assert_eq!(assignment.right.text(), "1");

    // Parameter position: the **expression** family, and the written annotation widens the
    // pattern's span because `oxc` hangs it on the `BindingPattern`.
    let source = "function f({ x, y }: Point) {}";
    let parameter = items_of_source(source)
        .into_iter()
        .next()
        .expect("one function")
        .parameters()
        .next()
        .expect("one parameter");
    let binding = parameter.binding().expect("a pattern");
    let BindingKind::Object(object) = binding.kind() else {
        panic!("expected an object pattern, got {binding:?}");
    };
    assert_eq!(object.properties.len(), 2);
    assert_eq!(&source[object.span.0..object.span.1], "{ x, y }: Point");

    // Assignment-target position: `[values[0], values[1]] = xs` — the elements are member
    // expressions, which AIM keeps as `BindingPattern::Member`.
    let tree = expr_of("const t = [values[0], values[1]] = xs;").tree();
    let ExprTree::Assign(assign) = &tree else {
        panic!("expected an assignment, got {tree:?}");
    };
    let atom = assign.left().atom().expect("the target is a leaf");
    let pattern = atom.binding_pattern().expect("an array target");
    let BindingKind::Array(array) = pattern.kind() else {
        panic!("expected an array pattern, got {pattern:?}");
    };
    assert_eq!(array.elements.len(), 2);
    for element in &array.elements {
        assert!(matches!(
            element.as_ref().map(|element| element.kind()),
            Some(BindingKind::Expression(_))
        ));
    }
}

#[test]
fn a_private_name_member_answers_its_privacy() {
    let source = "class C { #hidden = 1; m() { return this.#hidden; } }";
    let class = items_of_source(source)
        .into_iter()
        .next()
        .expect("one class");
    let members: Vec<Member> = class.members().collect();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].name().as_deref(), Some("#hidden"));
    assert!(members[0].is_private(), "#hidden is a private name");
    assert_eq!(
        members[0].accessibility(),
        None,
        "`#hidden` writes no accessibility modifier"
    );
    assert_eq!(members[1].name().as_deref(), Some("m"));
    assert!(!members[1].is_private());

    // `private x: number` is the *other* fact: an accessibility modifier, not a private
    // name. Both are answered, and neither is inferred from the other.
    let class = items_of_source("class D { private v: number = 1; }")
        .into_iter()
        .next()
        .expect("one class");
    let member = class.members().next().expect("one member");
    assert!(!member.is_private());
    assert_eq!(member.accessibility(), Some(Accessibility::Private));

    // The member **step**: `this.#hidden` is a `MEMBER_EXPRESSION` whose name is a
    // `PRIVATE_PROPERTY_IDENTIFIER` token, and that step is where `aim`'s
    // `StaticMember.property = "#hidden"` comes from.
    let tree = expr_of("const x = this.#hidden;").tree();
    let steps = tree.suffixes();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].member_name().as_deref(), Some("#hidden"));
    assert!(steps[0].is_private_name());
    for (source, expected) in [
        ("const y = this.hidden;", false),
        ("const z = obj[key];", false),
        ("const w = a.b;", false),
    ] {
        let tree = expr_of(source).tree();
        assert_eq!(tree.suffixes()[0].is_private_name(), expected, "{source}");
    }
}

#[test]
fn a_definite_declaration_answers_its_bang() {
    // `variable_declarator`'s first alternative is `identifier _ bang _ type_annotation`,
    // so the `!` is a `BANG` token of the declarator and nothing else has to be guessed.
    let source = "let x!: T;";
    let declarator = parse(source).declarators().next().expect("one declarator");
    assert!(declarator.is_definite());
    assert_eq!(declarator.name().as_deref(), Some("x"));
    assert_eq!(
        declarator.type_annotation().map(|ty| ty.name()),
        Some(Some("T".to_owned()))
    );
    let declarator = parse("const y!: string;")
        .declarators()
        .next()
        .expect("one declarator");
    assert!(declarator.is_definite());
    // The spellings without the bang answer `false` — including the one that has the same
    // annotation range, so the bit is not standing in for "has a type".
    for source in ["let z: T;", "let w = 1;", "let v: T = 1;"] {
        let declarator = parse(source).declarators().next().expect("one declarator");
        assert!(!declarator.is_definite(), "{source}");
        assert!(declarator.type_annotation_span().is_some() == source.contains(':'));
    }
    // The class field writes the same `( question / bang )` slot on the *member*.
    let class = items_of_source("class C { x!: number; y?: number = 1; }")
        .into_iter()
        .next()
        .expect("one class");
    let members: Vec<Member> = class.members().collect();
    assert!(members[0].is_definite());
    assert!(!members[0].is_optional());
    assert!(!members[1].is_definite());
    assert!(members[1].is_optional());
    // An interface field has no `bang` slot at all, so it cannot answer `true`.
    let interface = items_of_source("interface I { a: number; b?: number; }")
        .into_iter()
        .next()
        .expect("one interface");
    assert!(interface.members().all(|member| !member.is_definite()));
}

#[test]
fn a_type_predicate_return_answers_its_annotation_range() {
    // A predicate annotation is still an annotation: `_call_signature` allows
    // `type_predicate_annotation` where `type_annotation` goes. Its range covers the
    // colon and the whole `v is string`, and the written type's own range is the
    // predicate — exactly the two ranges `oxc` reports for a `TSTypePredicate`.
    let source = "function f(v: unknown): v is string { return true; }";
    let item = items_of_source(source)
        .into_iter()
        .next()
        .expect("one function");
    let annotation = item
        .return_type_span()
        .expect("a predicate is still an annotation");
    assert_eq!(text_at(source, annotation), ": v is string");
    let ty = item
        .return_type()
        .expect("the predicate is the written return");
    assert_eq!(ty.form(), TyForm::TypePredicate);
    assert_eq!(text_at(source, ty.span()), "v is string");

    // The corpus spelling, whose two ranges `oxc` reports as 198..215 and 200..215 in
    // `fixtures/arkts-no-is/actual.ts`.
    let source = "function isString(value: string | number): value is string { return true; }";
    let item = items_of_source(source)
        .into_iter()
        .next()
        .expect("one function");
    assert_eq!(
        item.return_type_span()
            .map(|span| text_at(source, span).to_owned()),
        Some(": value is string".to_owned())
    );
    assert_eq!(
        item.return_type()
            .map(|ty| text_at(source, ty.span()).to_owned()),
        Some("value is string".to_owned())
    );

    // An interface method writes the same annotation, one node further down: the member
    // is a `PROPERTY_SIGNATURE` joined with a `CALL_SIGNATURE`.
    let source = "interface I { m(v: unknown): v is string; }";
    let member = items_of_source(source)
        .into_iter()
        .next()
        .expect("one interface")
        .members()
        .next()
        .expect("one member");
    assert_eq!(
        member
            .return_type_span()
            .map(|span| text_at(source, span).to_owned()),
        Some(": v is string".to_owned())
    );
    assert_eq!(
        member.return_type().map(|ty| ty.form()),
        Some(TyForm::TypePredicate)
    );

    // A plain return type keeps answering what it answered before, both ranges.
    let source = "function g(): string { return ''; }";
    let item = items_of_source(source)
        .into_iter()
        .next()
        .expect("one function");
    assert_eq!(
        item.return_type().map(|ty| ty.form()),
        Some(TyForm::Predefined)
    );
    assert_eq!(
        item.return_type_span()
            .map(|span| text_at(source, span).to_owned()),
        Some(": string".to_owned())
    );
    assert_eq!(
        item.return_type()
            .map(|ty| text_at(source, ty.span()).to_owned()),
        Some("string".to_owned())
    );
}

#[test]
fn a_dynamic_import_is_an_import_expression() {
    fn leftmost_kind(tree: &ExprTree) -> Option<AtomKind> {
        let node = tree.leftmost_atom()?;
        atom_of_node(node.raw()).and_then(|atom| atom.kind())
    }

    // `import_expression = import_kw !_idc _ arguments`, appended to the grammar by
    // `SYNTAX-GAP`, and `primary_expression` tries it before `_identifier`. Before that
    // `import` was an `_IDENTIFIER` and `(` a `CALL_EXPRESSION` tail, so the operand was a
    // `Call(Identifier "import")` — a head plus a call step, not a leaf.
    let tree = expr_of("const p = import('m');").tree();
    assert_eq!(leftmost_kind(&tree), Some(AtomKind::ImportExpression));
    assert_eq!(
        tree.suffixes().len(),
        0,
        "a dynamic import is a head, not a call"
    );
    let atom = tree.atom().expect("a leaf operand");
    assert_eq!(atom.kind(), Some(AtomKind::ImportExpression));
    assert_eq!(atom.node().raw().kind(), SyntaxKind::IMPORT_EXPRESSION);
    assert_eq!(atom.text(), "import('m')");
    let tokens: Vec<SyntaxKind> = structural_tokens(atom.node().raw())
        .map(|token| token.kind())
        .collect();
    assert_eq!(tokens, [SyntaxKind::IMPORT_KW]);
    // A non-literal argument is the same node.
    let atom = expr_of("const q = import(name);")
        .tree()
        .atom()
        .expect("a leaf operand");
    assert_eq!(atom.kind(), Some(AtomKind::ImportExpression));
    assert_eq!(atom.text(), "import(name)");
    // It is a head, not a call: the `.then(f)` chain is two suffixes on top of it.
    let tree = expr_of("const r = import('m').then(f);").tree();
    assert_eq!(leftmost_kind(&tree), Some(AtomKind::ImportExpression));
    assert_eq!(tree.suffixes().len(), 2);
    assert_eq!(tree.suffixes()[0].member_name().as_deref(), Some("then"));
    // Negative controls: an ordinary call keeps its call step, and a static import is
    // still a statement with no expression in it.
    let tree = expr_of("const s = f('m');").tree();
    assert_eq!(leftmost_kind(&tree), Some(AtomKind::Identifier));
    assert_eq!(tree.suffixes().len(), 1);
    assert_eq!(tree.suffixes()[0].call_arguments().len(), 1);
    let items = items_of_source("import { X } from 'm';");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text(), "import { X } from 'm';");
}

#[test]
fn a_meta_property_is_a_meta_property() {
    fn leftmost_kind(tree: &ExprTree) -> Option<AtomKind> {
        let node = tree.leftmost_atom()?;
        atom_of_node(node.raw()).and_then(|atom| atom.kind())
    }
    fn tokens_of(atom: &Atom) -> Vec<SyntaxKind> {
        structural_tokens(atom.node().raw())
            .map(|token| token.kind())
            .collect()
    }

    // `meta_property = ( new_kw !_idc _ dot _ target_kw !_idc / import_kw !_idc _ dot _
    // meta_kw !_idc )` was written from the start but could never match: `_identifier`
    // came first in `primary_expression` and accepts `new` / `import`, so the tree was
    // "identifier + member tail". `SYNTAX-GAP` moved `meta_property` in front of
    // `_identifier`, the shape C1/C2 gave the five keyword literals.
    let tree = expr_of("const n = new.target;").tree();
    assert_eq!(leftmost_kind(&tree), Some(AtomKind::MetaProperty));
    assert_eq!(
        tree.suffixes().len(),
        0,
        "`new.target` is a leaf, not a member step"
    );
    let atom = tree.atom().expect("a leaf operand");
    assert_eq!(atom.kind(), Some(AtomKind::MetaProperty));
    assert_eq!(atom.node().raw().kind(), SyntaxKind::META_PROPERTY);
    assert_eq!(atom.text(), "new.target");
    assert_eq!(
        tokens_of(&atom),
        [SyntaxKind::NEW_KW, SyntaxKind::DOT, SyntaxKind::TARGET_KW]
    );

    let atom = expr_of("const m = import.meta;")
        .tree()
        .atom()
        .expect("a leaf operand");
    assert_eq!(atom.kind(), Some(AtomKind::MetaProperty));
    assert_eq!(atom.text(), "import.meta");
    assert_eq!(
        tokens_of(&atom),
        [SyntaxKind::IMPORT_KW, SyntaxKind::DOT, SyntaxKind::META_KW]
    );

    // Negative controls: `new C()` is still a `new` expression, a bare `target` is an
    // identifier, and `imp.meta` is still a member step (`meta_property` requires the
    // keyword itself, so the two spellings do not collapse).
    assert_eq!(
        expr_of("const c = new C();")
            .tree()
            .atom()
            .and_then(|atom| atom.kind()),
        Some(AtomKind::New)
    );
    assert_eq!(
        expr_of("const t = target;")
            .tree()
            .atom()
            .and_then(|atom| atom.kind()),
        Some(AtomKind::Identifier)
    );
    let tree = expr_of("const a = imp.meta;").tree();
    assert_eq!(leftmost_kind(&tree), Some(AtomKind::Identifier));
    assert_eq!(tree.suffixes().len(), 1);
    // A meta property is a *head* too: `new.target.foo` keeps the meta property and adds
    // one member step on top of it.
    let tree = expr_of("const b = new.target.foo;").tree();
    assert_eq!(leftmost_kind(&tree), Some(AtomKind::MetaProperty));
    assert_eq!(tree.suffixes().len(), 1);
    assert_eq!(tree.suffixes()[0].member_name().as_deref(), Some("foo"));
}

#[test]
fn a_computed_member_name_answers_its_bit() {
    // `_property_name`'s fifth alternative is `computed_property_name` — a **node**
    // (`l_brack _ expression _ r_brack`) — so a member knows its name is computed even
    // though `Member::name` can only report that node's first token for it. Both bases
    // refuse a computed class key today (`aim::Property.key` is a `String`), and this bit
    // is what lets the typed base reach the same verdict instead of storing `"["`.
    let class = items_of_source("class C { [key]: number = 0; plain: number = 1; }")
        .into_iter()
        .next()
        .expect("one class");
    let members: Vec<Member> = class.members().collect();
    assert_eq!(members.len(), 2);
    assert!(members[0].is_computed());
    assert!(!members[0].is_private());
    assert!(!members[1].is_computed());
    assert_eq!(members[1].name().as_deref(), Some("plain"));
    // The other four spellings of `_property_name` are written, not computed — and a
    // computed **method** name is computed too, because the slot is the same one.
    for (source, computed) in [
        ("class C { 'a': number = 1; }", false),
        ("class C { 1: number = 1; }", false),
        ("class C { #x = 1; }", false),
        ("class C { m() {} }", false),
        ("class C { [k]() {} }", true),
        ("class C { [k] = 1; }", true),
    ] {
        let member = items_of_source(source)
            .into_iter()
            .next()
            .expect("one class")
            .members()
            .next()
            .expect("one member");
        assert_eq!(member.is_computed(), computed, "{source}");
    }
    // An enum member is a bare `_PROPERTY_NAME`, not a computed one.
    let enumeration = items_of_source("enum E { A, B = 2 }")
        .into_iter()
        .next()
        .expect("one enum");
    assert!(enumeration.members().all(|member| !member.is_computed()));
}

// --------------------------------------------------------- parameter properties

/// G38's three modifiers are answered by the *parameter*, not the member.
///
/// `_parameter_name = *( _ decorator ) _ [ accessibility_modifier ] _ [ override_modifier
/// !_idc ] _ [ readonly_kw !_idc ] _ ( pattern / this !_idc )` (`typescript.abnf:985`), so
/// `constructor(public readonly a: number)` puts the modifier inside `_PARAMETER_NAME` — a
/// level below the parameter — and the grammar spells `override` through
/// `override_modifier`, whose token kind is `OVERRIDE_MODIFIER` (not `OVERRIDE_KW`). Measured
/// on the dump before this accessor existed; the assertions below pin the answer.
#[test]
fn a_constructor_parameter_property_answers_its_three_modifiers() {
    let tree = parse(
        "class C { constructor(public readonly a: number, override b: string, private c = 1, d: boolean) {} }",
    );
    let class = tree.items().next().expect("one class");
    let constructor = class
        .members()
        .find(|member| member.class_element_kind() == ClassElementKind::Constructor)
        .expect("a constructor");
    let params: Vec<Parameter> = constructor.parameters().collect();
    assert_eq!(params.len(), 4);

    // `public readonly a: number`
    assert_eq!(params[0].accessibility(), Some(Accessibility::Public));
    assert!(params[0].is_readonly());
    assert!(!params[0].is_override());

    // `override b: string`
    assert!(params[1].accessibility().is_none());
    assert!(!params[1].is_readonly());
    assert!(params[1].is_override());

    // `private c = 1`
    assert_eq!(params[2].accessibility(), Some(Accessibility::Private));
    assert!(!params[2].is_readonly());
    assert!(!params[2].is_override());

    // A plain parameter writes no parameter property; the three bits are what the consumer
    // asks to decide that, so this is the shape G38 used to refuse as well.
    assert!(params[3].accessibility().is_none());
    assert!(!params[3].is_readonly());
    assert!(!params[3].is_override());
}

// ---------------------------------------------------------------------------
// ets2aim slice: the plain template literal's aligned payload
// ---------------------------------------------------------------------------

#[test]
fn a_plain_template_literal_pairs_its_fragments_with_its_holes() {
    let input = "let v = `a${x}b${y}`;";
    let expression = expr_of(input);
    let atom = expression
        .tree()
        .atom()
        .expect("a template literal is a leaf");
    assert!(matches!(
        atom.kind(),
        Some(AtomKind::Literal(LiteralValue::Template(_)))
    ));

    let template = atom
        .template_literal()
        .expect("a TEMPLATE_STRING answers its aligned payload");
    println!(
        "`a${{x}}b${{y}}` => quasis {:?}, holes {:?}, text {:?}",
        template.quasis(),
        template
            .substitutions()
            .iter()
            .map(|hole| hole.text().trim().to_owned())
            .collect::<Vec<_>>(),
        template.text()
    );

    // One fragment per hole plus one: the aligned list, not the chunk list
    // `LiteralValue::Template` carries.
    assert_eq!(
        template.quasis(),
        vec!["a".to_owned(), "b".to_owned(), String::new()]
    );
    assert_eq!(template.substitution_count(), 2);
    assert_eq!(
        template
            .substitutions()
            .iter()
            .map(|hole| hole.text().trim().to_owned())
            .collect::<Vec<_>>(),
        vec!["x".to_owned(), "y".to_owned()]
    );
    assert_eq!(template.text(), "`a${x}b${y}`");
    // The span is the template's own bytes, backticks included.
    let (start, end) = template.span();
    assert_eq!(&input[start..end], "`a${x}b${y}`");

    // An operand that is not a template answers nothing.
    assert!(expr_of("let v = 1;")
        .tree()
        .atom()
        .unwrap()
        .template_literal()
        .is_none());
}

// ---------------------------------------------------------------------------
// ets2aim slice: an object string key keeps its source spelling
// ---------------------------------------------------------------------------

#[test]
fn an_object_string_key_keeps_its_source_spelling() {
    let input = "let o = { \"id\": 1, 'a': 2, b: 3 };";
    let expression = expr_of(input);
    let atom = expression
        .tree()
        .atom()
        .expect("an object literal is a leaf");
    let entries: Vec<ObjectEntry> = atom.object_entries();
    let keys: Vec<String> = entries.iter().filter_map(ObjectEntry::key_text).collect();
    println!("keys => {keys:?}");
    // The spelling AIM stores (`aim::ObjectProperty.key`): quotes kept on a string
    // key, the bare name for an identifier key.
    assert_eq!(
        keys,
        vec!["\"id\"".to_owned(), "'a'".to_owned(), "b".to_owned()]
    );

    // The range is the key's own bytes, so text and range cannot drift.
    let (start, end) = entries[0].key_span().expect("a key");
    assert_eq!(&input[start..end], "\"id\"");
    let (start, end) = entries[1].key_span().expect("a key");
    assert_eq!(&input[start..end], "'a'");

    // The **cooked** value is still what `key()` answers; it is not the spelling.
    assert_eq!(entries[0].key().expect("a key").text(), "id");
    assert!(!entries[0].computed());

    // A spread writes no key at all.
    let spread = expr_of("let o = { ...rest };")
        .tree()
        .atom()
        .expect("an object literal is a leaf");
    let spread_entry = spread
        .object_entries()
        .into_iter()
        .next()
        .expect("an entry");
    assert!(spread_entry.key_text().is_none());
    assert!(spread_entry.key_span().is_none());
}

// ---------------------------------------------------------------------------
// ets2aim slice: a decorator answers whether it was written as a call
// ---------------------------------------------------------------------------

#[test]
fn a_decorator_answers_whether_it_was_written_as_a_call() {
    // `@Entry` — a bare name, no parentheses.
    let tree = parse("@Entry class A { @Prop value: number = 0; }");
    let item = tree.items().next().expect("one class");
    let class_decorators: Vec<Decorator> = item.decorators().collect();
    assert_eq!(class_decorators.len(), 1);
    println!(
        "class decorator => name {:?} is_call {} arguments {:?}",
        class_decorators[0].name(),
        class_decorators[0].is_call(),
        class_decorators[0].argument_count()
    );
    assert_eq!(class_decorators[0].name().as_deref(), Some("Entry"));
    assert!(!class_decorators[0].is_call());
    assert!(class_decorators[0].arguments().is_empty());

    // A field's decorator is a child of the field node (`@Prop value: number = 0;`).
    let member = item.members().next().expect("one field");
    let member_decorators: Vec<Decorator> = member.decorators().collect();
    assert_eq!(member_decorators.len(), 1);
    assert_eq!(member_decorators[0].name().as_deref(), Some("Prop"));
    assert!(!member_decorators[0].is_call());

    // `@Foo()`: the parentheses are the bit, with an empty argument list.
    let tree = parse("@Foo() class D {}");
    let item = tree.items().next().expect("one class");
    let decorator = item.decorators().next().expect("one decorator");
    assert!(decorator.is_call());
    assert!(decorator.arguments().is_empty());

    // `@ns.Dec(1)`: a dotted name and one argument.
    let tree = parse("@ns.Dec(1) class E {}");
    let item = tree.items().next().expect("one class");
    let decorator = item.decorators().next().expect("one decorator");
    assert_eq!(decorator.name().as_deref(), Some("ns.Dec"));
    assert!(decorator.is_call());
    assert_eq!(decorator.arguments().len(), 1);
    assert_eq!(decorator.arguments()[0].text().trim(), "1");

    // `@Watch('a') @State v: number = 0;` — two decorators on one field, source order.
    let tree = parse("class F { @Watch('a') @State v: number = 0; }");
    let item = tree.items().next().expect("one class");
    let member = item.members().next().expect("one field");
    let names: Vec<String> = member.decorators().filter_map(|d| d.name()).collect();
    assert_eq!(names, vec!["Watch".to_owned(), "State".to_owned()]);
    let calls: Vec<bool> = member.decorators().map(|d| d.is_call()).collect();
    assert_eq!(calls, vec![true, false]);
}

// ---------------------------------------------------------------------------
// ets2aim slice: a member's AIM span includes its decorators
// ---------------------------------------------------------------------------

#[test]
fn a_member_span_with_decorators_starts_at_the_at_sign() {
    // A **method**'s decorator is a sibling in `CLASS_BODY`, so `Member::span()`
    // starts at the method name while `oxc` starts `MethodDefinition.span` at `@`.
    let method = "@Computed get doubled() { return 1; }";
    let full = format!("class K {{ {method} }}");
    let tree = parse(&full);
    let item = tree.items().next().expect("one class");
    let member = item.members().next().expect("one getter");
    let (start, end) = member.span();
    assert_eq!(&full[start..end], "get doubled() { return 1; }");
    let (start, end) = member.span_with_decorators();
    assert_eq!(&full[start..end], method);

    // A **field**'s decorator is a child of the field node, so both answers agree.
    let tree = parse("class K { @Prop value: number = 0; }");
    let item = tree.items().next().expect("one class");
    let member = item.members().next().expect("one field");
    assert_eq!(member.span(), member.span_with_decorators());
    assert_eq!(member.span().0, 10);
}

#[test]
fn g39_an_abstract_field_is_one_member_with_its_span() {
    // `abstract name: string;` is two `PUBLIC_FIELD_DEFINITION`s in the tree (the modifier
    // wins the all-optional first alternative of `public_field_definition`'s modifier group),
    // and `oxc` has one `PropertyDefinition`. `members_in` joins them onto one member whose
    // range starts at the modifier.
    let tree = parse("abstract class Base implements Named { abstract name: string; }");
    let item = tree.items().next().expect("one item");
    assert!(item.is_abstract());
    let members: Vec<_> = item.members().collect();
    assert_eq!(members.len(), 1, "an abstract field is one member");
    assert!(members[0].is_abstract());
    assert_eq!(members[0].name().as_deref(), Some("name"));
    let (start, end) = members[0].span();
    assert_eq!(
        &"abstract class Base implements Named { abstract name: string; }"[start..end],
        "abstract name: string;"
    );
    // An abstract **method** is one rule of its own and stays one member.
    let tree = parse("abstract class E { abstract m(): void; }");
    let item = tree.items().next().expect("one item");
    let members: Vec<_> = item.members().collect();
    assert_eq!(members.len(), 1);
    assert!(members[0].is_abstract());
}

// ------------------------------------------------- using declaration (P6.2)

/// `using x = y();` — TS 5.2 explicit resource management.
///
/// The grammar has read the declaration since GRAMMAR-USING (`USING_DECLARATION`,
/// `typescript.abnf:1385`); this gate pins the three façade answers the ETS2AIM typed base
/// consumes — the declaration kind, the keyword and the binding list — and that a declaration
/// still answers no statement shape.
#[test]
fn a_using_declaration_answers_its_kind_keyword_and_bindings() {
    let tree = parse("using x = y();");
    let item = tree.items().next().expect("one item");
    assert_eq!(item.kind(), ItemKind::UsingDeclaration);
    assert_eq!(item.variable_kind(), Some(VarKind::Using));
    assert!(
        item.statement_shape().is_none(),
        "a declaration has no statement shape"
    );
    assert_eq!(item.name().as_deref(), Some("x"));

    let tree = parse("using a = open(), b = open();");
    let item = tree.items().next().expect("one item");
    assert_eq!(item.kind(), ItemKind::UsingDeclaration);
    let names: Vec<String> = item.declarators().filter_map(|d| d.name()).collect();
    assert_eq!(names, ["a", "b"]);

    // `using` as an identifier is the same expression statement it always was.
    let tree = parse("using = 1;");
    assert_eq!(tree.items().next().unwrap().kind(), ItemKind::Statement);

    // A wrapper changes the item kind, not the declaration kind: `export using` parses, and
    // the inner declaration still answers `UsingDeclaration` (whether either lowering admits
    // it is the lowering's question, pinned in `ets2aim`'s gate).
    let tree = parse("export using x = y();");
    let export = tree.items().next().expect("one item");
    assert_eq!(export.kind(), ItemKind::Export);
    assert_eq!(
        export
            .declaration()
            .expect("the exported declaration")
            .kind(),
        ItemKind::UsingDeclaration
    );
}
