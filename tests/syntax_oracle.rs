//! S7 — the oxc oracle: five structural facts, on the real `.ts` corpus.
//!
//! The same file is parsed twice — once by `oxc_parser` (today's production
//! front end) and once by `crate::syntax` (the typed AST) — and the two parses
//! are compared on five **structural** facts, never on text:
//!
//! 1. statement count;
//! 2. declaration kinds and their counts (label sequence, source order);
//! 3. identifier names, in source order;
//! 4. literal values and radices;
//! 5. binary / unary operator sequences, as the *restored* nesting.
//!
//! Facts 1, 2 and 5 are read through the facade: [`hvolt::syntax::facts_of`]
//! uses `Item` / `ItemKind` for 1–2 and `Expr::tree` (S4's operator-precedence
//! restoration) for 5, so the comparison is a nested tree on both sides and the
//! grammar's flattened chain never leaks into the verdict.
//!
//! **Why oxc is the oracle.** It is the current production path, so it is the
//! only reference that stands for "parses today". After S7 it is demoted to
//! oracle, the same disposition `PIPELINE.md` §5.1 gives the other retained
//! assets.
//!
//! **Nothing here is allowed to be green by being lenient.** A difference is a
//! difference: it is printed per file and per category, counted, and explained
//! in `work/migrate-align/SYNTAX-KNOWN-DIFF.md`. The pinned counts in
//! [`RECORDED`] are what makes a *new* difference fail this test instead of
//! silently joining the pile — when the numbers move, the document and the
//! table move together.
//!
//! Runs only under `--features syntax`; with the feature off this file is an
//! empty test crate and the default build sees nothing.
//!
//! ```text
//! cargo test --features syntax --test syntax_oracle -- --nocapture
//! SYNTAX_ORACLE_ONLY=configuration-page cargo test --features syntax --test syntax_oracle -- --nocapture
//! SYNTAX_ORACLE_DUMP=/abs/path/report.txt cargo test --features syntax --test syntax_oracle
//! ```

#![cfg(feature = "syntax")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use hvolt::syntax::{facts_of, Facts};
use oxc_allocator::Allocator;
use oxc_ast::ast::{
    AssignmentTarget, BigIntLiteral, BooleanLiteral, ChainElement, ComputedMemberExpression,
    Declaration, ExportDefaultDeclarationKind, Expression, IdentifierName, IdentifierReference,
    JSXIdentifier, LabelIdentifier, NullLiteral, NumericLiteral, PrivateFieldExpression,
    PrivateIdentifier, Program, RegExpLiteral, Statement, StaticMemberExpression, StringLiteral,
    TemplateLiteral,
};
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use oxc_syntax::number::{BigintBase, NumberBase};
use oxc_syntax::operator::{
    AssignmentOperator, BinaryOperator, LogicalOperator, UnaryOperator, UpdateOperator,
};

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

/// Every `.ts` under `fixtures/`, walked exactly as `aim::gate::corpus` walks it
/// (the `aim::roundtrip` corpus), so this oracle judges the same files the AIM
/// round-trip gate judges.
///
/// The walk skips directory symlinks. A fixture carries hvigor's self-referential
/// `project/project` / `golden/golden` links, and following one used to re-enter the
/// same directory until the symlink limit, which is why the corpus was 1541 entries
/// for 1381 distinct files: the 160 aliases were four `golden/Index.ts` files repeated
/// 41 times each. They are still in the corpus once, so skipping the links judges the
/// same 1381 files; both numbers are printed and are equal now.
fn corpus() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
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
            } else if path.extension().is_some_and(|extension| extension == "ts") {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new("fixtures"), &mut paths);
    paths.sort();
    match std::env::var("SYNTAX_ORACLE_ONLY") {
        Ok(needle) => paths
            .into_iter()
            .filter(|path| path.to_string_lossy().contains(needle.as_str()))
            .collect(),
        Err(_) => paths,
    }
}

// ---------------------------------------------------------------------------
// The oxc side
// ---------------------------------------------------------------------------

/// The facts as they are collected: the three ordered ones keep their byte
/// offset so they can be put in source order before comparison.
#[derive(Default)]
struct OxcFacts {
    declarations: Vec<String>,
    identifiers: Vec<(u32, String)>,
    literals: Vec<(u32, String)>,
    operators: Vec<(u32, String)>,
}

impl OxcFacts {
    fn finish(mut self) -> Facts {
        // Source order, defined by byte offset: an AST walk order is *usually*
        // source order, and this makes it exactly that on both sides.
        self.identifiers.sort();
        self.literals.sort();
        self.operators.sort_by_key(|(start, _)| *start);
        // oxc materialises the *same* source occurrence twice where ESTree has
        // two fields for it: `export { X }` / `import { X }` carry `local` and
        // `exported`, `{ X } = obj` carries a key and a binding. Both copies sit
        // at one offset, and the grammar sees one token — so one fact.
        self.identifiers.dedup();
        self.literals.dedup();
        Facts {
            statements: self.declarations.len(),
            declarations: self.declarations,
            identifiers: self.identifiers.into_iter().map(|(_, text)| text).collect(),
            literals: self.literals.into_iter().map(|(_, text)| text).collect(),
            operators: self
                .operators
                .into_iter()
                .map(|(start, text)| (start as usize, text))
                .collect(),
            // oxc has no recovered regions: a file it cannot place is rejected
            // outright (`ParserReturn::errors`), and such a file is never
            // compared.
            errors: 0,
        }
    }
}

fn oxc_facts<'a>(source: &'a str, program: &Program<'a>) -> Facts {
    // oxc hoists directives (`"use strict";`) out of `body`; the grammar sees
    // them as ordinary expression statements, so the oracle folds them back in
    // rather than letting the AST's two lists disagree about the statement count.
    let mut facts = OxcFacts {
        declarations: program
            .directives
            .iter()
            .map(|_| "expr".to_string())
            .chain(program.body.iter().map(statement_label))
            .collect(),
        ..Default::default()
    };
    let declarations = facts.declarations.clone();

    let mut visitor = OxcVisitor {
        source,
        facts: &mut facts,
        inside_operator: false,
    };
    visitor.visit_program(program);
    let mut finished = facts.finish();
    finished.declarations = declarations;
    finished.statements = finished.declarations.len();
    finished
}

struct OxcVisitor<'facts, 'source> {
    source: &'source str,
    facts: &'facts mut OxcFacts,
    inside_operator: bool,
}

impl<'a> Visit<'a> for OxcVisitor<'_, '_> {
    fn visit_expression(&mut self, expression: &Expression<'a>) {
        let skeleton = operator_skeleton(expression);
        if let Some(skeleton) = &skeleton {
            if !self.inside_operator {
                self.facts
                    .operators
                    .push((expression.span().start, skeleton.clone()));
            }
        }
        let saved = self.inside_operator;
        self.inside_operator = saved || skeleton.is_some();
        walk::walk_expression(self, expression);
        self.inside_operator = saved;
    }

    // -- fact 3: names -- one hook per identifier-bearing node kind -----------
    fn visit_identifier_reference(&mut self, identifier: &IdentifierReference<'a>) {
        self.facts
            .identifiers
            .push((identifier.span.start, identifier.name.to_string()));
    }

    fn visit_binding_identifier(&mut self, identifier: &oxc_ast::ast::BindingIdentifier<'a>) {
        self.facts
            .identifiers
            .push((identifier.span.start, identifier.name.to_string()));
    }

    fn visit_identifier_name(&mut self, identifier: &IdentifierName<'a>) {
        self.facts
            .identifiers
            .push((identifier.span.start, identifier.name.to_string()));
    }

    fn visit_label_identifier(&mut self, identifier: &LabelIdentifier<'a>) {
        self.facts
            .identifiers
            .push((identifier.span.start, identifier.name.to_string()));
    }

    fn visit_private_identifier(&mut self, identifier: &PrivateIdentifier<'a>) {
        self.facts
            .identifiers
            .push((identifier.span.start, identifier.name.to_string()));
    }

    fn visit_ts_index_signature_name(
        &mut self,
        signature: &oxc_ast::ast::TSIndexSignatureName<'a>,
    ) {
        // oxc keeps the `[key: string]` name in a node of its own instead of a
        // `BindingIdentifier`; the grammar calls it an identifier too.
        self.facts
            .identifiers
            .push((signature.span.start, signature.name.to_string()));
    }

    fn visit_jsx_identifier(&mut self, identifier: &JSXIdentifier<'a>) {
        self.facts
            .identifiers
            .push((identifier.span.start, identifier.name.to_string()));
    }

    // -- fact 4: literals --
    fn visit_numeric_literal(&mut self, literal: &NumericLiteral<'a>) {
        let radix = match literal.base {
            NumberBase::Float | NumberBase::Decimal => 10,
            NumberBase::Binary => 2,
            NumberBase::Octal => 8,
            NumberBase::Hex => 16,
        };
        self.facts.literals.push((
            literal.span.start,
            format!("num:{radix}:{:016x}", literal.value.to_bits()),
        ));
    }

    fn visit_big_int_literal(&mut self, literal: &BigIntLiteral<'a>) {
        let radix = match literal.base {
            BigintBase::Decimal => 10,
            BigintBase::Binary => 2,
            BigintBase::Octal => 8,
            BigintBase::Hex => 16,
        };
        // `value` is base 10 with no underscores, which is the same canonical
        // form the typed AST side computes.
        self.facts
            .literals
            .push((literal.span.start, format!("big:{radix}:{}", literal.value)));
    }

    fn visit_string_literal(&mut self, literal: &StringLiteral<'a>) {
        self.facts.literals.push((
            literal.span.start,
            format!("str:{:?}", literal.value.as_str()),
        ));
    }

    fn visit_boolean_literal(&mut self, literal: &BooleanLiteral) {
        let value = if literal.value { "true" } else { "false" };
        self.facts
            .literals
            .push((literal.span.start, value.to_string()));
    }

    fn visit_null_literal(&mut self, literal: &NullLiteral) {
        self.facts
            .literals
            .push((literal.span.start, "null".to_string()));
    }

    fn visit_reg_exp_literal(&mut self, literal: &RegExpLiteral<'a>) {
        let span = literal.span;
        let text = self
            .source
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default();
        self.facts
            .literals
            .push((literal.span.start, format!("re:{text}")));
    }

    fn visit_template_literal(&mut self, literal: &TemplateLiteral<'a>) {
        // The quasis' *values* are not compared; the counts are (see
        // `SYNTAX-KNOWN-DIFF.md`, entry `template-quasi-value`). The
        // substitutions must still be walked — they are ordinary expressions.
        self.facts.literals.push((
            literal.span.start,
            format!(
                "tmpl:{}:{}",
                literal.quasis.len(),
                literal.expressions.len()
            ),
        ));
        walk::walk_template_literal(self, literal);
    }
}

// -- fact 2 on the oxc side --------------------------------------------------

/// One label per statement, in the same taxonomy the typed AST side uses
/// (`export.class`, `for-of`, `var`, `expr`, …).
fn statement_label(statement: &Statement<'_>) -> String {
    match statement {
        Statement::ImportDeclaration(_) | Statement::TSImportEqualsDeclaration(_) => {
            "import".to_string()
        }
        Statement::ExportAllDeclaration(_)
        | Statement::TSExportAssignment(_)
        | Statement::TSNamespaceExportDeclaration(_) => "export".to_string(),
        Statement::ExportNamedDeclaration(export) => match &export.declaration {
            Some(declaration) => format!("export.{}", declaration_label(declaration)),
            None => "export".to_string(),
        },
        Statement::ExportDefaultDeclaration(export) => match &export.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(_) => "export.fn".to_string(),
            ExportDefaultDeclarationKind::ClassDeclaration(_) => "export.class".to_string(),
            _ => "export".to_string(),
        },
        other => match (other.as_declaration(), other.as_module_declaration()) {
            (Some(declaration), _) => declaration_label(declaration),
            (None, Some(_)) => "export".to_string(),
            (None, None) => statement_kind_label(other).to_string(),
        },
    }
}

fn declaration_label(declaration: &Declaration<'_>) -> String {
    match declaration {
        Declaration::VariableDeclaration(_) => "var",
        Declaration::FunctionDeclaration(_) => "fn",
        Declaration::ClassDeclaration(_) => "class",
        Declaration::TSTypeAliasDeclaration(_) => "type",
        Declaration::TSInterfaceDeclaration(_) => "interface",
        Declaration::TSEnumDeclaration(_) => "enum",
        Declaration::TSModuleDeclaration(_) => "namespace",
        Declaration::TSImportEqualsDeclaration(_) => "import",
    }
    .to_string()
}

fn statement_kind_label(statement: &Statement<'_>) -> &'static str {
    match statement {
        Statement::BlockStatement(_) => "block",
        Statement::BreakStatement(_) => "break",
        Statement::ContinueStatement(_) => "continue",
        Statement::DebuggerStatement(_) => "debugger",
        Statement::DoWhileStatement(_) => "do-while",
        Statement::EmptyStatement(_) => "empty",
        Statement::ExpressionStatement(_) => "expr",
        Statement::ForInStatement(_) => "for-in",
        Statement::ForOfStatement(_) => "for-of",
        Statement::ForStatement(_) => "for",
        Statement::IfStatement(_) => "if",
        Statement::LabeledStatement(_) => "labeled",
        Statement::ReturnStatement(_) => "return",
        Statement::SwitchStatement(_) => "switch",
        Statement::ThrowStatement(_) => "throw",
        Statement::TryStatement(_) => "try",
        Statement::WhileStatement(_) => "while",
        Statement::WithStatement(_) => "with",
        // Declarations and module declarations were peeled off before this call;
        // this arm exists only because the enum is flat.
        _ => "other",
    }
}

// -- fact 5 on the oxc side: the same skeleton the facade produces ------------

/// The restored operator skeleton of one oxc expression, or `None` when it has
/// no operator at the top.
///
/// Deliberately mirrors `syntax::query::facts`'s rules, because the two sides
/// must mean the same thing before a difference means anything:
///
/// * a call, member access, private member, tagged template, `!` assertion or
///   optional-chain wrapper is **transparent** — the grammar keeps them in the
///   same flat chain as their operand, so `i++.toString()` and `i++` share a
///   skeleton;
/// * a parenthesised expression is an **atom** (`$`), because the typed AST keeps
///   it as one node too;
/// * every other expression is an atom (`$`).
fn operator_skeleton(expression: &Expression<'_>) -> Option<String> {
    match expression {
        Expression::BinaryExpression(binary) => Some(format!(
            "{}({},{})",
            binary_op_text(binary.operator),
            operand(&binary.left),
            operand(&binary.right)
        )),
        Expression::LogicalExpression(logical) => Some(format!(
            "{}({},{})",
            logical_op_text(logical.operator),
            operand(&logical.left),
            operand(&logical.right)
        )),
        Expression::AssignmentExpression(assignment) => Some(format!(
            "{}({},{})",
            assign_op_text(assignment.operator),
            assignment_target_operand(&assignment.left),
            operand(&assignment.right)
        )),
        Expression::ConditionalExpression(conditional) => Some(format!(
            "?:({},{},{})",
            operand(&conditional.test),
            operand(&conditional.consequent),
            operand(&conditional.alternate)
        )),
        Expression::UnaryExpression(unary) => Some(format!(
            "{}({})",
            unary_op_text(unary.operator),
            operand(&unary.argument)
        )),
        Expression::UpdateExpression(update) => {
            // The typed AST has postfix `++` only (the grammar has no prefix
            // form; `++a` parses as `+(+(a))` today — S6 §1.5). A prefix update
            // is therefore a *difference*, and the marker keeps it visible.
            // The operand of `++` / `--` is an assignment target — a binding or
            // a member access — which is an atom on both sides, so it is `$`.
            let symbol = update_op_text(update.operator);
            if update.prefix {
                // The typed AST has no prefix form today (`++a` parses as
                // `+(+(a))`), so the marker keeps the two shapes apart.
                Some(format!("{symbol}pre($)"))
            } else {
                Some(format!("($){symbol}"))
            }
        }
        Expression::AwaitExpression(awaited) => {
            Some(format!("await({})", operand(&awaited.argument)))
        }
        Expression::YieldExpression(yielded) => {
            let symbol = if yielded.delegate { "yield*" } else { "yield" };
            match &yielded.argument {
                Some(argument) => Some(format!("{symbol}({})", operand(argument))),
                None => Some(format!("{symbol}(none)")),
            }
        }
        Expression::TSAsExpression(cast) => Some(format!("as({})", operand(&cast.expression))),
        Expression::TSSatisfiesExpression(cast) => {
            Some(format!("satisfies({})", operand(&cast.expression)))
        }
        Expression::TSTypeAssertion(cast) => Some(format!("<type>({})", operand(&cast.expression))),
        // Transparent suffixes: the grammar's flat chain puts these beside the
        // operand, so they must not hide an operator underneath.
        Expression::CallExpression(call) => operator_skeleton(&call.callee),
        Expression::TaggedTemplateExpression(tagged) => operator_skeleton(&tagged.tag),
        Expression::ChainExpression(chain) => chain_element_skeleton(&chain.expression),
        Expression::ComputedMemberExpression(member) => computed_member_skeleton(member),
        Expression::StaticMemberExpression(member) => static_member_skeleton(member),
        Expression::PrivateFieldExpression(member) => private_member_skeleton(member),
        _ => None,
    }
}

fn chain_element_skeleton(element: &ChainElement<'_>) -> Option<String> {
    match element {
        ChainElement::CallExpression(call) => operator_skeleton(&call.callee),
        ChainElement::TSNonNullExpression(member) => operator_skeleton(&member.expression),
        ChainElement::ComputedMemberExpression(member) => computed_member_skeleton(member),
        ChainElement::StaticMemberExpression(member) => static_member_skeleton(member),
        ChainElement::PrivateFieldExpression(member) => private_member_skeleton(member),
    }
}

fn computed_member_skeleton(member: &ComputedMemberExpression<'_>) -> Option<String> {
    operator_skeleton(&member.object)
}

fn static_member_skeleton(member: &StaticMemberExpression<'_>) -> Option<String> {
    operator_skeleton(&member.object)
}

fn private_member_skeleton(member: &PrivateFieldExpression<'_>) -> Option<String> {
    operator_skeleton(&member.object)
}

fn operand(expression: &Expression<'_>) -> String {
    operator_skeleton(expression).unwrap_or_else(|| "$".to_string())
}

/// The left operand of an assignment. A valid assignment target is a binding, a
/// member access or a destructuring pattern — never an operator expression — so
/// it renders as `$` on both sides.
fn assignment_target_operand(target: &AssignmentTarget<'_>) -> String {
    match target {
        AssignmentTarget::ComputedMemberExpression(member) => {
            computed_member_skeleton(member).unwrap_or_else(|| "$".to_string())
        }
        AssignmentTarget::StaticMemberExpression(member) => {
            static_member_skeleton(member).unwrap_or_else(|| "$".to_string())
        }
        AssignmentTarget::PrivateFieldExpression(member) => {
            private_member_skeleton(member).unwrap_or_else(|| "$".to_string())
        }
        _ => "$".to_string(),
    }
}

fn binary_op_text(operator: BinaryOperator) -> &'static str {
    match operator {
        BinaryOperator::Equality => "==",
        BinaryOperator::Inequality => "!=",
        BinaryOperator::StrictEquality => "===",
        BinaryOperator::StrictInequality => "!==",
        BinaryOperator::LessThan => "<",
        BinaryOperator::LessEqualThan => "<=",
        BinaryOperator::GreaterThan => ">",
        BinaryOperator::GreaterEqualThan => ">=",
        BinaryOperator::Addition => "+",
        BinaryOperator::Subtraction => "-",
        BinaryOperator::Multiplication => "*",
        BinaryOperator::Division => "/",
        BinaryOperator::Remainder => "%",
        BinaryOperator::Exponential => "**",
        BinaryOperator::ShiftLeft => "<<",
        BinaryOperator::ShiftRight => ">>",
        BinaryOperator::ShiftRightZeroFill => ">>>",
        BinaryOperator::BitwiseOR => "|",
        BinaryOperator::BitwiseXOR => "^",
        BinaryOperator::BitwiseAnd => "&",
        BinaryOperator::In => "in",
        BinaryOperator::Instanceof => "instanceof",
    }
}

fn logical_op_text(operator: LogicalOperator) -> &'static str {
    match operator {
        LogicalOperator::Or => "||",
        LogicalOperator::And => "&&",
        LogicalOperator::Coalesce => "??",
    }
}

fn unary_op_text(operator: UnaryOperator) -> &'static str {
    match operator {
        UnaryOperator::UnaryPlus => "+",
        UnaryOperator::UnaryNegation => "-",
        UnaryOperator::LogicalNot => "!",
        UnaryOperator::BitwiseNot => "~",
        UnaryOperator::Typeof => "typeof",
        UnaryOperator::Void => "void",
        UnaryOperator::Delete => "delete",
    }
}

fn update_op_text(operator: UpdateOperator) -> &'static str {
    match operator {
        UpdateOperator::Increment => "++",
        UpdateOperator::Decrement => "--",
    }
}

fn assign_op_text(operator: AssignmentOperator) -> &'static str {
    match operator {
        AssignmentOperator::Assign => "=",
        AssignmentOperator::Addition => "+=",
        AssignmentOperator::Subtraction => "-=",
        AssignmentOperator::Multiplication => "*=",
        AssignmentOperator::Division => "/=",
        AssignmentOperator::Remainder => "%=",
        AssignmentOperator::Exponential => "**=",
        AssignmentOperator::ShiftLeft => "<<=",
        AssignmentOperator::ShiftRight => ">>=",
        AssignmentOperator::ShiftRightZeroFill => ">>>=",
        AssignmentOperator::BitwiseOR => "|=",
        AssignmentOperator::BitwiseXOR => "^=",
        AssignmentOperator::BitwiseAnd => "&=",
        AssignmentOperator::LogicalOr => "||=",
        AssignmentOperator::LogicalAnd => "&&=",
        AssignmentOperator::LogicalNullish => "??=",
    }
}

// ---------------------------------------------------------------------------
// The comparison
// ---------------------------------------------------------------------------

/// The five facts, as a name the report can print.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fact {
    Statements,
    Declarations,
    Identifiers,
    Literals,
    Operators,
}

const FACTS: [Fact; 5] = [
    Fact::Statements,
    Fact::Declarations,
    Fact::Identifiers,
    Fact::Literals,
    Fact::Operators,
];

impl Fact {
    fn name(self) -> &'static str {
        match self {
            Fact::Statements => "1 statement count",
            Fact::Declarations => "2 declaration kinds",
            Fact::Identifiers => "3 identifier names",
            Fact::Literals => "4 literal values",
            Fact::Operators => "5 operator sequences",
        }
    }
}

/// One diverging fact in one file, attributed to a named category.
struct Diff {
    file: PathBuf,
    fact: Fact,
    /// What kind of difference this is. The set of values is the report's
    /// "difference categories" table; a `…-unexplained` value means the
    /// mechanical attribution could not account for it, and it must be read by
    /// hand.
    category: String,
    detail: String,
}

/// Compare the two parses of one file, fact by fact.
fn compare(file: &Path, typed: &Facts, oxc: &Facts) -> Vec<Diff> {
    let mut diffs = Vec::new();
    let mut push = |fact: Fact, category: String, detail: String| {
        diffs.push(Diff {
            file: file.to_path_buf(),
            fact,
            category,
            detail,
        })
    };
    if typed.statements != oxc.statements {
        push(
            Fact::Statements,
            "statement-count".to_string(),
            format!("typed={} oxc={}", typed.statements, oxc.statements),
        );
    }
    if let Some(detail) = first_mismatch(&typed.declarations, &oxc.declarations) {
        // A statement-level difference makes every later fact on the same file a
        // *consequence*: the report says so instead of counting it twice as an
        // independent defect.
        let category = if typed.statements != oxc.statements {
            "declaration-kind-cascade"
        } else {
            "declaration-kind"
        }
        .to_string();
        push(Fact::Declarations, category, detail);
    }
    if let Some(detail) = first_mismatch(&typed.identifiers, &oxc.identifiers) {
        let category = classify_names(
            &typed.identifiers,
            &oxc.identifiers,
            typed.statements != oxc.statements
                || first_mismatch(&typed.declarations, &oxc.declarations).is_some(),
            typed.errors > 0,
        );
        let detail = with_multiset_difference(detail, &typed.identifiers, &oxc.identifiers);
        push(Fact::Identifiers, category, detail);
    }
    if let Some(detail) = first_mismatch(&typed.literals, &oxc.literals) {
        let category = if is_keyword_literal_shift(&typed.literals, &oxc.literals) {
            "keyword-literal-as-identifier"
        } else if typed.statements != oxc.statements
            || first_mismatch(&typed.declarations, &oxc.declarations).is_some()
        {
            "literal-cascade"
        } else if multiset(&typed.literals) == multiset(&oxc.literals) {
            "literal-order"
        } else {
            "literal-value"
        }
        .to_string();
        let detail = with_multiset_difference(detail, &typed.literals, &oxc.literals);
        push(Fact::Literals, category, detail);
    }
    if let Some(detail) = first_mismatch(&typed.operators, &oxc.operators) {
        let category = if typed.statements != oxc.statements
            || first_mismatch(&typed.declarations, &oxc.declarations).is_some()
        {
            "operator-cascade"
        } else if typed.operators.len() == oxc.operators.len() {
            "operator-nesting"
        } else {
            "operator-count"
        }
        .to_string();
        push(Fact::Operators, category, detail);
    }
    // A file the grammar could only place with S6 recovery explains every fact
    // about it at once, so the class is appended to whatever category was found.
    if typed.errors > 0 {
        for diff in &mut diffs {
            diff.category.push_str("+error-recovery");
        }
    }
    diffs
}

/// The first place two sequences part company, rendered for the report: the
/// index, both values, and the lengths.
fn first_mismatch<T: PartialEq + std::fmt::Debug>(typed: &[T], oxc: &[T]) -> Option<String> {
    match typed.iter().zip(oxc.iter()).position(|(a, b)| a != b) {
        Some(index) => Some(format!(
            "@{index} typed={:?} oxc={:?} (typed {} vs oxc {} item(s))",
            typed[index],
            oxc[index],
            typed.len(),
            oxc.len()
        )),
        None if typed.len() != oxc.len() => {
            let longer = if typed.len() > oxc.len() {
                "typed"
            } else {
                "oxc"
            };
            let extra = if typed.len() > oxc.len() {
                &typed[oxc.len()..]
            } else {
                &oxc[typed.len()..]
            };
            Some(format!(
                "@{} {} has {:?} (typed {} vs oxc {} item(s))",
                typed.len().min(oxc.len()),
                longer,
                &extra[..extra.len().min(4)],
                typed.len(),
                oxc.len()
            ))
        }
        None => None,
    }
}

// ---------------------------------------------------------------------------
// Attribution
// ---------------------------------------------------------------------------

/// Append `(+typed-only, -oxc-only)` to a first-mismatch detail: the names one
/// side has and the other does not say far more about *what* diverged than the
/// index of the first difference does.
fn with_multiset_difference(detail: String, typed: &[String], oxc: &[String]) -> String {
    let typed_counts = multiset(typed);
    let oxc_counts = multiset(oxc);
    let mut typed_only: Vec<&str> = Vec::new();
    let mut oxc_only: Vec<&str> = Vec::new();
    for (name, count) in &typed_counts {
        let extra = count.saturating_sub(oxc_counts.get(name).copied().unwrap_or(0));
        for _ in 0..extra.min(4) {
            typed_only.push(name);
        }
    }
    for (name, count) in &oxc_counts {
        let extra = count.saturating_sub(typed_counts.get(name).copied().unwrap_or(0));
        for _ in 0..extra.min(4) {
            oxc_only.push(name);
        }
    }
    format!("{detail} +typed{typed_only:?} -typed{oxc_only:?}")
}

/// Names the typed AST reports as identifiers where oxc reports a keyword.
///
/// See `SYNTAX-KNOWN-DIFF.md`, entry `keyword-as-identifier`: the grammar's
/// `primary_expression` is
/// `… / _identifier / this / super / number / string / … / true / false / null / …`,
/// so `_identifier` (a plain character-class token) matches `this`, `super`,
/// `true`, `false` and `null` before their own rules are ever tried, and the
/// same ordered choice does it to keyword-shaped names in other positions.
const KEYWORD_NAMES: [&str; 67] = [
    "abstract",
    "any",
    "as",
    "assert",
    "asserts",
    "async",
    "await",
    "bigint",
    "boolean",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "declare",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "get",
    "global",
    "if",
    "implements",
    "import",
    "in",
    "infer",
    "instanceof",
    "interface",
    "is",
    "keyof",
    "let",
    "module",
    "namespace",
    "never",
    "new",
    "null",
    "number",
    "object",
    "of",
    "override",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "satisfies",
    "set",
    "static",
    "string",
    "super",
    "switch",
    "symbol",
    "this",
    "throw",
    "true",
    "typeof",
    "var",
];

/// Names only oxc reports, and why each one is not a defect:
///
/// * `default` — `export default …` / `export { x as default }` gives the exported
///   name an AST node of its own (`ModuleExportName::IdentifierName`), while the
///   grammar keeps it a keyword token.
/// * `const` — `x as const`: oxc models the `const` of an `as const` assertion as
///   a *type reference* named `const`; the grammar has a keyword there.
/// * `assert` — an import assertion's `assert` keyword is an `IdentifierName` in
///   oxc's `ImportAttribute` list; the grammar has `assert_kw`.
const OXC_ONLY_NAMES: [&str; 3] = ["default", "const", "assert"];

/// Names only the typed AST reports, and why: in a *type* position the grammar
/// lexes `undefined` as a type name, where oxc has a dedicated
/// `TSUndefinedKeyword` that carries no name.
const TYPED_ONLY_NAMES: [&str; 1] = ["undefined"];

/// Reserved words that the grammar can eat out of the front of a longer name
/// because the token has no `!_idc` word-boundary guard. `set` / `get` come from
/// the accessor alternatives, `const` / `class` / `new` and friends from the
/// ordered choices that try a keyword before the identifier rule.
const RESERVED_PREFIXES: [&str; 62] = [
    "abstract",
    "accessor",
    "any",
    "as",
    "assert",
    "asserts",
    "async",
    "await",
    "bigint",
    "boolean",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "declare",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "get",
    "if",
    "implements",
    "import",
    "in",
    "infer",
    "instanceof",
    "interface",
    "is",
    "keyof",
    "let",
    "module",
    "namespace",
    "never",
    "new",
    "null",
    "number",
    "object",
    "of",
    "override",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "satisfies",
    "set",
    "static",
    "string",
    "super",
    "switch",
    "symbol",
    "this",
];

/// A multiset of strings, for the "same items, different order" and "same items
/// plus one known class of extra" questions.
fn multiset(items: &[String]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for item in items {
        *counts.entry(item.clone()).or_insert(0) += 1;
    }
    counts
}

fn multiset_without(items: &[String], drop: &[&str]) -> BTreeMap<String, usize> {
    multiset(
        &items
            .iter()
            .filter(|item| !drop.contains(&item.as_str()))
            .cloned()
            .collect::<Vec<_>>(),
    )
}

/// Fact 3's category: the `+`-joined list of classes that account for this
/// file's difference, in a fixed order, or `identifier-unexplained` when the
/// classes do not account for all of it.
///
/// Every class is *detected* by taking its names out of the comparison, so a
/// file lands in `keyword-as-identifier+reserved-prefix-split` only if both
/// classes were really present and nothing else was left over.
fn classify_names(typed: &[String], oxc: &[String], cascade: bool, recovered: bool) -> String {
    if multiset(typed) == multiset(oxc) {
        return "identifier-order".to_string();
    }
    let mut typed_left = multiset(typed);
    let oxc_counts = multiset(oxc);

    // 1. Keyword-shaped names the typed AST reports as identifiers.
    let mut keyword = false;
    for name in KEYWORD_NAMES {
        let extra = typed_left
            .get(name)
            .copied()
            .unwrap_or(0)
            .saturating_sub(oxc_counts.get(name).copied().unwrap_or(0));
        if extra > 0 {
            keyword = true;
            *typed_left.get_mut(name).expect("present") -= extra;
        }
    }

    // 2. Names split after a reserved word (`setInitiallyProvidedValue`).
    let mut split = false;
    let mut oxc_unmatched: BTreeMap<String, usize> = BTreeMap::new();
    for (name, count) in &oxc_counts {
        let exact = typed_left.get(name).copied().unwrap_or(0).min(*count);
        if exact > 0 {
            *typed_left.get_mut(name).expect("present") -= exact;
        }
        for _ in exact..*count {
            let candidate = typed_left
                .iter()
                .find(|(candidate, left)| {
                    **left > 0
                        && *candidate != name
                        && name.ends_with(candidate.as_str())
                        && RESERVED_PREFIXES.contains(&&name[..name.len() - candidate.len()])
                })
                .map(|(candidate, _)| candidate.clone());
            match candidate {
                Some(candidate) => {
                    *typed_left.get_mut(&candidate).expect("present") -= 1;
                    split = true;
                }
                None => *oxc_unmatched.entry(name.clone()).or_insert(0) += 1,
            }
        }
    }

    // 3. The two definitional classes, each a single name.
    let mut default_name = false;
    let mut other_oxc = false;
    for (name, count) in &oxc_unmatched {
        if *count == 0 {
            continue;
        }
        if OXC_ONLY_NAMES.contains(&name.as_str()) {
            default_name = true;
        } else {
            other_oxc = true;
        }
    }
    let mut undefined_name = false;
    let mut other_typed = false;
    for (name, count) in &typed_left {
        if *count == 0 {
            continue;
        }
        if TYPED_ONLY_NAMES.contains(&name.as_str()) {
            undefined_name = true;
        } else {
            other_typed = true;
        }
    }

    if !keyword && !split && !default_name && !undefined_name && !cascade {
        return "identifier-unexplained".to_string();
    }
    // A file whose statement structure already differs has different name lists
    // for that reason alone; saying so is honest, and it keeps the residual
    // (no statement difference, no detected class) visible instead of blended in.
    if (other_oxc || other_typed) && !cascade && !recovered {
        return "identifier-unexplained".to_string();
    }
    let mut classes: Vec<&str> = Vec::new();
    if keyword {
        classes.push("keyword-as-identifier");
    }
    if split {
        classes.push("reserved-prefix-split");
    }
    if default_name {
        classes.push("default-export-name");
    }
    if undefined_name {
        classes.push("undefined-as-type-name");
    }
    if cascade {
        classes.push("cascade");
    }
    classes.join("+")
}

/// Fact 4's category: is the difference exactly "the literals oxc has and the
/// typed AST does not are `null` / `true` / `false`"?
fn is_keyword_literal_shift(typed: &[String], oxc: &[String]) -> bool {
    let keywords = ["null", "true", "false"];
    if multiset_without(typed, &keywords) == multiset_without(oxc, &keywords) {
        return true;
    }
    multiset(typed) == multiset_without(oxc, &keywords)
}

// ---------------------------------------------------------------------------
// The recorded verdict
// ---------------------------------------------------------------------------

/// How many files the S7 report records as differing, per fact.
///
/// These are the numbers `work/migrate-align/SYNTAX-KNOWN-DIFF.md` lists entry
/// by entry. They are pinned so that a *new* difference fails this test instead
/// of quietly joining an already-large pile: when the numbers move, the fix (or
/// the new document entry) and this table move together.
///
/// C3/C4 (`work/migrate-align/ABNF-C3C4.md`) moved all five: 61 → 0,
/// 63 → 2, 179 → 115, 124 → 71, 62 → 2. Statement count is now *exactly* oxc's
/// on all 1381 entries, and the corpus needs no error recovery at all
/// (0 regions, down from 59 files / 67 regions).
// 2026-12-05 (task-255): re-recorded on the 1381-file corpus (the walk no longer follows
// the fixtures' hvigor self-links; see `corpus()`). The 160 entries that left were aliases
// of four `golden/Index.ts` files that remain in the corpus: statements/declarations/
// literals held at 0/2/0, identifiers 115 → 69, operators 2 → 0. The table was already
// stale before this batch (the HEAD corpus read 109/0, pinned 115/2), so this is its first
// correct pin since the corpus moved.
const RECORDED: [(Fact, usize); 5] = [
    (Fact::Statements, 0),
    (Fact::Declarations, 2),
    (Fact::Identifiers, 69),
    (Fact::Literals, 0),
    (Fact::Operators, 0),
];

// ---------------------------------------------------------------------------
// The known gaps, pinned
// ---------------------------------------------------------------------------

/// Every entry of `SYNTAX-KNOWN-DIFF.md` §3, as an executable check.
///
/// This is the other half of the ledger: the corpus run counts the differences,
/// and this test holds the *reason* for each one still true. If the grammar is
/// fixed, or oxc changes how it models the construct, one of these fails — which
/// is the signal to move the entry out of the document instead of letting a
/// stale excuse sit in it.
#[test]
fn known_grammar_gaps_are_where_the_document_says() {
    // Every statement-level gap this test used to pin is now closed
    // (`work/migrate-align/ABNF-C3C4.md`): C4-1 the type predicate, C4-2 the
    // class *expression*, C4-3 `import { X as Y }`, C3-1 `const enum`, and the
    // anonymous `export default function` (same `primary_expression` ordering
    // as C4-2: `function` was an identifier). The rows are kept — with both
    // sides at 1 — because that is exactly the assertion that goes red if the
    // grammar regresses: no repo-wide counts, one minimal repro per gap.
    // (source, statements on the typed side, statements oxc sees, what it was)
    let closed_statement_gaps: &[(&str, usize, usize, &str)] = &[
        (
            "new Foo(1);",
            1,
            1,
            "the TYPE-FAMILY-REPORT §6.4 drift; closed since S5/S6",
        ),
        (
            "function f(v: string | number): v is string { return true; }",
            1,
            1,
            "C4-1 a type predicate (`v is T`) in a return position",
        ),
        (
            "const A = class { v = 1; };",
            1,
            1,
            "C4-2 a class *expression* in an initializer",
        ),
        (
            "import { y as z } from 'm';",
            1,
            1,
            "C4-3 `import { X as Y }`",
        ),
        (
            "const enum E { A = 1 }",
            1,
            1,
            "C3-1 `const enum` (S6 §4.1 lists it as a gap)",
        ),
        (
            "export default function () {}",
            1,
            1,
            "C4-2's ordering: `function` used to be matched by `_identifier`",
        ),
    ];
    for (source, typed_statements, oxc_statements, why) in closed_statement_gaps {
        let typed = facts_of(source).expect("typed parse");
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
        assert!(
            parsed.errors.is_empty() && !parsed.panicked,
            "oxc rejects the repro {source:?}, so it is not an oracle: {why}"
        );
        let oxc = oxc_facts(source, &parsed.program);
        assert_eq!(
            typed.statements, *typed_statements,
            "typed statement count moved for {source:?}: {why}"
        );
        assert_eq!(
            oxc.statements, *oxc_statements,
            "oxc statement count moved for {source:?}: {why}"
        );
    }

    // The §6.4 drift is recorded as *closed*: `new` is a keyword token and the
    // whole `new Foo(1)` is one statement, so nothing is left to document.
    let typed = facts_of("new Foo(1);").expect("typed parse");
    assert_eq!(
        typed.identifiers,
        vec!["Foo".to_string()],
        "the `new Foo(1);` drift from TYPE-FAMILY-REPORT §6.4 came back"
    );

    // (source, name, whether the typed side reports it as an identifier, why)
    // C1 and C2 were fixed as one batch (work/migrate-align/ABNF-C1C2.md):
    // `primary_expression` now tries `this` / `super` / `true` / `false` / `null`
    // in front of `_identifier`, and every keyword token reference carries a
    // `!_idc` word-boundary guard. The three `name_gaps` entries that used to
    // pin `this` / `null` / `true` as identifiers therefore moved into their own
    // loop below, and the two `setValue` entries flipped. Nothing else in this
    // test changed: the comparison and the classification are untouched.
    for (source, keyword) in [
        ("const a = this;", "this"),
        ("const a = null;", "null"),
        ("const a = true;", "true"),
    ] {
        let typed = facts_of(source).expect("typed parse");
        assert!(
            !typed.identifiers.iter().any(|seen| seen == keyword),
            "C1 came back: `{keyword}` is an identifier again in {source:?}"
        );
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
        let oxc = oxc_facts(source, &parsed.program);
        assert!(
            !oxc.identifiers.iter().any(|seen| seen == keyword),
            "oxc now reports {keyword:?} as an identifier for {source:?}; the C1 oracle is gone"
        );
    }

    // C2 fixed in ABNF-C1C2: the accessor keyword `set` no longer eats the front
    // of a real name, so both sides see exactly one name (`setValue`) and
    // neither sees `Value`. These were two `name_gaps` rows before the fix; they
    // cannot be rows any more because both sides now answer the same way.
    let setter = "class C { setValue(v: number) {} }";
    let typed = facts_of(setter).expect("typed parse");
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, setter, SourceType::ts()).parse();
    let oxc = oxc_facts(setter, &parsed.program);
    assert!(
        typed.identifiers.iter().any(|seen| seen == "setValue")
            && !typed.identifiers.iter().any(|seen| seen == "Value"),
        "C2 regressed: the typed side splits setValue into set + Value again"
    );
    assert!(
        oxc.identifiers.iter().any(|seen| seen == "setValue")
            && !oxc.identifiers.iter().any(|seen| seen == "Value"),
        "the oxc side moved for setValue; the C2 oracle is gone"
    );

    let name_gaps: &[(&str, &str, bool, &str)] = &[(
        "const x = y as const;",
        "const",
        false,
        "D9 `as const` is a keyword token here and a type name in oxc",
    )];
    for (source, name, on_typed_side, why) in name_gaps {
        let typed = facts_of(source).expect("typed parse");
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
        let oxc = oxc_facts(source, &parsed.program);
        assert!(
            typed.identifiers.iter().any(|seen| seen == name) == *on_typed_side,
            "typed side's names moved for {source:?} / {name:?}: {why}"
        );
        if *on_typed_side {
            assert!(
                !oxc.identifiers.iter().any(|seen| seen == name),
                "oxc now reports {name:?} as an identifier for {source:?}: {why}"
            );
        } else {
            assert!(
                oxc.identifiers.iter().any(|seen| seen == name),
                "oxc no longer reports {name:?} as an identifier for {source:?}: {why}"
            );
        }
    }

    // D13 (mapped type), closed 2026-12-05: `[K in 'a' | 'b']` used to be a computed property
    // name whose body was an **expression**, so `in` and `|` were operators on the typed
    // side and absent on oxc's. The `mapped_type` / `mapped_type_clause` rules
    // (`grammar/typescript.abnf:1122/1170`, batch C12-C13, from TypeScript's
    // `lookAhead(isStartOfMappedType)` / es2panda `TSparser.cpp:887-903`) closed it; the
    // structural pin is `syntax::ast::tests::a_mapped_type_is_a_mapped_type_not_an_expression`.
    // The oracle checks the observable consequence: both sides agree on the operator list and
    // the old `|(in(...),...)` skeleton is gone.
    let mapped = "type M = { [K in 'a' | 'b']: number };";
    let typed = facts_of(mapped).expect("typed parse");
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, mapped, SourceType::ts()).parse();
    let oxc = oxc_facts(mapped, &parsed.program);
    assert!(
        !typed
            .operators
            .iter()
            .any(|(_, skeleton)| skeleton.starts_with("|(in(")),
        "D13 came back: the mapped-type body parses as an expression again"
    );
    assert_eq!(
        typed.operators, oxc.operators,
        "the mapped type's operator list disagrees with oxc (D13)"
    );

    // C3-4 (was D11): a member whose *name* is `get` / `set` used to be a
    // METHOD_SIGNATURE followed by a recovered `{ … }` region, because the
    // accessor prefix ate the name and `_property_name` then failed on `(`.
    // It is a real METHOD_DEFINITION now — zero recovered regions.
    let generic = "class Box<T> { set(next: T): void { this.value = next; } }";
    let typed = facts_of(generic).expect("typed parse");
    assert_eq!(
        typed.errors, 0,
        "C3-4 regressed: a method named `set` needs an error region again"
    );
    assert!(
        typed.identifiers.iter().any(|seen| seen == "set"),
        "C3-4 regressed: the typed side lost the method name `set`"
    );
}

#[test]
fn five_structural_facts_match_oxc_on_the_ts_corpus() {
    let files = corpus();
    assert!(!files.is_empty(), "no .ts file under fixtures/");
    let distinct = {
        let mut seen = std::collections::BTreeSet::new();
        for file in &files {
            seen.insert(fs::canonicalize(file).unwrap_or_else(|_| file.clone()));
        }
        seen.len()
    };

    let mut diffs: Vec<Diff> = Vec::new();
    let mut typed_errors: Vec<(PathBuf, String)> = Vec::new();
    let mut oxc_errors: Vec<(PathBuf, String)> = Vec::new();
    let mut compared = 0usize;
    let mut recovered_files = 0usize;
    let mut recovered_regions = 0usize;

    for file in &files {
        let source = match fs::read_to_string(file) {
            Ok(source) => source,
            Err(error) => {
                typed_errors.push((file.clone(), format!("read: {error}")));
                continue;
            }
        };

        // oxc: the oracle. A file it rejects cannot be compared at all.
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, &source, SourceType::ts()).parse();
        if parsed.panicked || !parsed.errors.is_empty() {
            let detail = parsed
                .errors
                .iter()
                .take(3)
                .map(|error| format!("{error:?}"))
                .collect::<Vec<_>>()
                .join("; ");
            oxc_errors.push((file.clone(), detail));
            continue;
        }

        // The typed AST. Since S6 a bad file still yields a tree (with
        // `ERROR_STATEMENT` regions), so a failure here is a lost comparison.
        let typed = match facts_of(&source) {
            Ok(facts) => facts,
            Err(error) => {
                typed_errors.push((file.clone(), error));
                continue;
            }
        };

        let oxc = oxc_facts(&source, &parsed.program);
        compared += 1;
        if typed.errors > 0 {
            recovered_files += 1;
            recovered_regions += typed.errors;
        }
        diffs.extend(compare(file, &typed, &oxc));
    }

    // -- the layered count: per fact, identical / differing / not comparable --
    let mut per_fact: BTreeMap<Fact, usize> = FACTS.iter().map(|fact| (*fact, 0)).collect();
    for diff in &diffs {
        *per_fact.get_mut(&diff.fact).expect("known fact") += 1;
    }

    let mut per_category: BTreeMap<(Fact, String), usize> = BTreeMap::new();
    for diff in &diffs {
        *per_category
            .entry((diff.fact, diff.category.clone()))
            .or_insert(0) += 1;
    }

    let mut summary = format!(
        "oxc oracle: {} corpus entr(ies) ({} distinct file(s)); {} compared; {} typed-AST parse \
         failure(s); {} oxc rejection(s); {} file(s) needed error recovery ({} region(s))\n",
        files.len(),
        distinct,
        compared,
        typed_errors.len(),
        oxc_errors.len(),
        recovered_files,
        recovered_regions
    );
    for fact in FACTS {
        let differing = per_fact[&fact];
        summary.push_str(&format!(
            "  {:<24} identical {:>5}   differing {:>4}   not comparable {:>2}\n",
            fact.name(),
            compared.saturating_sub(differing),
            differing,
            files.len() - compared
        ));
        for ((fact_of, category), count) in &per_category {
            if *fact_of == fact {
                summary.push_str(&format!("  {:<24}   category {category}: {count}\n", ""));
            }
        }
    }
    print!("{summary}");

    let mut report = String::new();
    if !typed_errors.is_empty() {
        report.push_str("\n== typed-AST parse failures ==\n");
        for (file, error) in &typed_errors {
            report.push_str(&format!("{}: {error}\n", file.display()));
        }
    }
    if !oxc_errors.is_empty() {
        report.push_str("\n== oxc rejections ==\n");
        for (file, error) in &oxc_errors {
            report.push_str(&format!("{}: {error}\n", file.display()));
        }
    }
    report.push_str("\n== differences ==\n");
    for diff in &diffs {
        report.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            diff.fact.name(),
            diff.category,
            diff.file.display(),
            diff.detail
        ));
    }

    if let Ok(path) = std::env::var("SYNTAX_ORACLE_DUMP") {
        fs::write(&path, format!("{summary}{report}")).expect("write SYNTAX_ORACLE_DUMP");
    }

    // Print a bounded sample to the test log; the dump has all of it.
    for diff in diffs.iter().take(400) {
        println!(
            "DIFF {} [{}] :: {} :: {}",
            diff.fact.name(),
            diff.category,
            diff.file.display(),
            diff.detail
        );
    }
    if diffs.len() > 400 {
        println!("... {} more difference(s)", diffs.len() - 400);
    }

    // -- assertions: the comparison happened, and the verdict is the recorded one --
    assert!(
        typed_errors.is_empty(),
        "{} file(s) have no typed-AST tree: {:?}",
        typed_errors.len(),
        &typed_errors[..typed_errors.len().min(5)]
    );
    assert!(
        oxc_errors.is_empty(),
        "{} file(s) are rejected by oxc, so there is no oracle for them: {:?}",
        oxc_errors.len(),
        &oxc_errors[..oxc_errors.len().min(5)]
    );

    let mut unexpected = String::new();
    for (fact, recorded) in RECORDED {
        let actual = per_fact[&fact];
        if actual != recorded {
            unexpected.push_str(&format!(
                "\n  {}: {} differing file(s), recorded {}",
                fact.name(),
                actual,
                recorded
            ));
        }
    }
    assert!(
        unexpected.is_empty(),
        "the oracle's verdict changed; update SYNTAX-KNOWN-DIFF.md and RECORDED together:{unexpected}\n\
         \n{report}"
    );
}
