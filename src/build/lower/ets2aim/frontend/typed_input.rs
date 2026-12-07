//! The typed-AST base: `crate::syntax`'s facade behind the neutral [`AstInput`] trait.
//!
//! **This is the only file in `ets2aim` that names `crate::syntax`**, and it is behind
//! `#[cfg(feature = "syntax")]`. That is what keeps the default build's dependency graph free
//! of `rowan` while the abstraction itself stays in the default build (`frontend/mod.rs`'s
//! "Feature gating" section).
//!
//! ## Phase 1's four fallbacks are gone (P1)
//!
//! The first slice could not get four things out of the facade and derived them instead; each
//! derivation was listed in `ETS2AIM-TYPED.md` §5.2 and each was replaced here in P1 by the
//! facade accessor that D10b (`SYNTAX-FACADE-GAPS.md`) added. Nothing in this file now decides
//! a category from a *spelling*:
//!
//! | was (phase 1) | is (P1) |
//! |---|---|
//! | `Item::raw_node().text_range()` for the item's range | [`Item::span`] — the content range, trailing trivia already trimmed |
//! | declarator ranges recovered by zipping the declaration node's structural children with its declarators (plus a text-prefix check) | [`Declarator::span`] |
//! | the declaration's end = last declarator end + a following `;` found by scanning bytes | [`Item::semicolon`]'s token, or [`Declarator::span`] when ASI inserted one |
//! | `TYPE_ANNOTATION` range found by walking back from the type to a `:` | [`Declarator::type_annotation_span`] + [`Ty::span`] |
//! | `let` vs `const` from the declaration's leading keyword spelling | [`Item::variable_kind`] |
//! | literal family from a lexical test on the atom's spelling | [`Expr::literal_class`] |
//!
//! Two things are still derived, and both are *positions*, not categories:
//!
//! * the binding **name's** range is the declarator's first `name.len()` bytes — the facade
//!   answers the name as a `String` ([`Declarator::name`]) and has no `name_span()`. The `oxc`
//!   adapter derives the same range the same way from its own pattern span, so the two bases
//!   agree by construction;
//! * an atom must *cover* the whole expression, checked by comparing [`ExprTree::span`] with
//!   [`Expr::span`] — a parenthesised operand (`(1)`, `(a + b)`) is one atom inside a wider
//!   expression, and `oxc` refuses it at its variant match, so this side refuses it too.

use super::{
    AccessIn, ArgumentIn, ArrayElementIn, ArrowBodyIn, AssignmentTargetIn, AstInput,
    BindingPatternIn, BlockIn, BlockListIn, CastIn, CatchClauseIn, ClassElementIn, ClassIn, DeclIn,
    DeclarationIn, DecoratorIn, EnumMemberIn, ExportIn, ExportedDeclIn, ExprIn, ForInitIn,
    ForTargetIn, ImportSpecifierIn, MethodKindIn, ModuleIn, NamespaceKindIn, ObjectEntryIn,
    ParamIn, PropertyKindIn, StatementIn, SwitchCaseIn, TypeAnnIn, TypeParamIn, VarDeclIn,
    VarKindIn,
};
use crate::aim::node as aim;
use crate::aim::span::AimSpan;
use crate::syntax::ast::{
    AccessorKind, Argument, ArrayElement, ArrowBody, AtomKind, BindingKind, BindingPattern,
    BlockStatement, CallForm, CastOp, ClassElementKind, Declarator, Decorator, Directive, Expr,
    ExprTree, ForInOf, ForInTarget, ForInit, Item, ItemKind, LiteralValue, NamespaceKind,
    ObjectEntryKind, Parameters, PrefixOp, StatementShape, SuffixExpression, SuffixOp, SyntaxTree,
    Ty, VarKind,
};

/// A whole typed-AST program, viewed through the trait.
pub(crate) struct TypedInput<'a> {
    tree: &'a SyntaxTree,
}

impl<'a> TypedInput<'a> {
    pub(crate) fn new(tree: &'a SyntaxTree) -> Self {
        Self { tree }
    }
}

/// Does this suffix chain write `?.` on any step? The typed tree is one
/// `SuffixExpression` per step with the next step down as its `base`, so the answer is the
/// step's own two flags (`is_optional_chain` for the token, `is_optional_call` for the
/// semantic call half) or the answer of the chain below it.
fn suffix_chain_writes_optional(suffix: &SuffixExpression) -> bool {
    if suffix.is_optional_chain() || suffix.is_optional_call() {
        return true;
    }
    match suffix.base() {
        ExprTree::Suffix(inner) => suffix_chain_writes_optional(inner),
        _ => false,
    }
}

/// A facade range as an [`AimSpan`].
fn span_of(range: (usize, usize)) -> AimSpan {
    AimSpan::new(range.0 as u32, range.1 as u32)
}

/// One type position's [`aim::TypeFacts`] on the **typed** base: the descriptor is that
/// function's answer for the same bytes (`Ty::text` is the type node's own range, the same
/// bytes `abc/lower.rs::type_name` trims), the spelling is that text kept for the printer,
/// and the references are read off the tree by [`Ty::qualified_roots`] -- never by scanning
/// the spelling.
fn type_facts_of_ty(ty: &Ty) -> aim::TypeFacts {
    let spelling = ty.text();
    aim::TypeFacts {
        descriptor: Some(crate::aim::types::descriptor_from_text(&spelling)),
        references: ty.qualified_roots(),
    }
}

impl<'a> AstInput for TypedInput<'a> {
    type Item = Item;
    type Declarator = Declarator;
    type Expr = Expr;

    fn items(&self) -> Vec<Self::Item> {
        // `body()`, not `items()`: the facade's `items()` includes the directive prologue
        // (`SyntaxTree::directives`), while `oxc`'s `Program.body` — what this trait's list
        // means — excludes it. That split was the one unaligned corpus file
        // (`fixtures/probe-build-share-path/golden/share/util.ts`, `body=1` against
        // `items=2`, recorded as `UNALIGNED = 1`); it is the same on both bases now.
        self.tree.body().collect()
    }

    fn directives(&self) -> Vec<String> {
        // `Directive::raw()` is the spelling between the quotes (`oxc`'s
        // `Directive.directive`), which is what `aim::AimFile.directives` stores; `value()`
        // would be the cooked string and would differ on an escape.
        self.tree
            .directives()
            .filter_map(|directive| directive.raw())
            .collect()
    }

    fn comments(&self) -> Vec<aim::AimComment> {
        // The facade has no comment list (a comment is trivia and has no syntax shape to
        // answer), so the typed base reads the one input it shares with the `oxc` base: the
        // source. `comments_in` reproduces `oxc`'s attachment algorithm verbatim; the gate
        // compares the two answers over the whole corpus.
        super::comments_in(&self.tree.text())
    }

    fn module_declaration(&self, item: Self::Item) -> Option<ModuleIn<Self::Expr>> {
        if item.kind() == ItemKind::Import {
            return self.import(&item);
        }
        if item.kind() != ItemKind::Export {
            return None;
        }
        let span = span_of(item.span());
        // The five `export` shapes are told apart by the façade's own accessors, not by
        // looking at the source: `export as namespace NS` / `export = expr` / `export default
        // <expression>` / `export * [as ns] from 'm'` / `export { … } [from 'm']`.
        if let Some(name) = item.export_as_namespace() {
            return Some(ModuleIn::ExportAsNamespace { span, name });
        }
        if let Some(expression) = item.export_assignment() {
            return Some(ModuleIn::ExportAssignment { span, expression });
        }
        if item.is_default_export() {
            // `export default <expression>` — the only default-export form this method answers.
            // `export default class {}` / `export default function f() {}` are declarations:
            // `default_export_expression()` is `None` for them and
            // [`AstInput::exported_declaration`] answers the wrapper.
            return item
                .default_export_expression()
                .map(|expression| ModuleIn::ExportDefaultExpression { span, expression });
        }
        if item.export_specifiers().is_empty()
            && (item.is_export_all() || item.export_namespace().is_some())
        {
            // `export * from 'm'` and `export * as ns from 'm'`: the module string is the only
            // payload, and `export_namespace()` is exactly the `as ns` half.
            return item.export_source().map(|source| ModuleIn::ExportAll {
                span,
                source,
                exported: item.export_namespace(),
            });
        }
        if item.declaration().is_some() {
            // `export const x = 1` / `export function f() {}` / `export interface I {}`:
            // answered by `exported_declaration` or by `pending_declaration`, so this method
            // stays silent about them.
            return None;
        }
        // `export { a, b as c } [from 'm']`, including the empty `export {}`. The façade
        // answers the two names of every specifier separately (`local` is this file's,
        // `exported` is the module's), which is the pair AIM stores.
        let specifiers = item
            .export_specifiers()
            .iter()
            .filter_map(|specifier| Some((specifier.local()?, specifier.exported()?)))
            .collect();
        Some(ModuleIn::ExportNamed {
            span,
            specifiers,
            source: item.export_source(),
            // The façade answers names and source, not the clause's kind yet.
            type_only: false,
        })
    }

    fn variable_declaration(&self, item: Self::Item) -> Option<VarDeclIn<Self::Declarator>> {
        // The item is the declaration itself. `export const x = 1` is not this method's item:
        // [`AstInput::exported_declaration`] answers the wrapper and hands the declaration it
        // wraps to this same payload, so both spellings share one range (`const x = 1`, without
        // `export`).
        // The keyword is the facade's own verdict (`Item::variable_kind`), which reads the
        // `let` / `const` **token kind**. `None` for `declare` and every non-variable item —
        // exactly the set `oxc_input` refuses, so the boundary stays symmetric.
        let kind = match item.variable_kind()? {
            VarKind::Var => VarKindIn::Var,
            VarKind::Let => VarKindIn::Let,
            VarKind::Const => VarKindIn::Const,
            // `using` answers its own keyword now, and AIM stores it as
            // `aim::Declaration::Using`, not as a `VariableDeclaration` with a keyword:
            // `declaration_of` builds that node, so this payload must not build a second
            // shape for the same source.
            VarKind::Using => return None,
        };
        let declarations: Vec<Declarator> = item.declarators().collect();
        if declarations.is_empty() {
            return None;
        }
        let span = declaration_span(&item, &declarations)?;
        Some(VarDeclIn {
            kind,
            declarations,
            span,
        })
    }

    fn declarator(&self, declarator: Self::Declarator) -> Option<DeclIn<Self::Expr>> {
        let span = span_of(declarator.span());
        Some(DeclIn {
            // A plain name or a `_destructuring_pattern` (`let { a } = x`): the façade's
            // [`Declarator::binding`] answers both spellings and the shared lowering builds
            // `aim::VariableDeclarator.binding` once.
            binding: self.declarator_binding(&declarator.binding()?)?,
            type_annotation: annotation_of(&declarator),
            init: declarator.initializer(),
            // `let x!: T` — `Declarator::is_definite()` reads the `BANG` token kind, which is
            // the same question `oxc`'s `VariableDeclarator.definite` answers, so both bases
            // build `aim::VariableDeclarator.definite` and neither has to refuse the declarator.
            definite: declarator.is_definite(),
            span,
        })
    }

    fn statement(&self, item: Self::Item) -> Option<StatementIn<Self::Item, Self::Declarator>> {
        // `Item::statement_shape()` is the facade's own answer to "which statement rule is
        // this", one variant per rule (`shape.rs`). Every rule AIM has a node for is lifted
        // here through that rule's own accessors; a rule the façade answers no payload for
        // (`for (const k in xs)`'s binding, a `catch` clause's range) is refused here, and
        // `oxc_input` refuses the same shape, so the gate counts it as "skipped by both"
        // rather than as a boundary.
        let span = span_of(item.span());
        Some(match item.statement_shape()? {
            StatementShape::If(if_statement) => StatementIn::If {
                // `test()` answers `None` for a comma sequence (`if (a, b)`), whose inner node
                // is a `SEQUENCE_EXPRESSION` rather than an `EXPRESSION`; the statement is then
                // outside the slice on this base, and `oxc_input` refuses it too.
                test: self.expression(if_statement.test()?)?,
                consequent: if_statement.consequent()?,
                alternate: if_statement.alternate(),
                span,
            },
            StatementShape::Block(block) => StatementIn::Block {
                items: block.items().collect(),
                span,
            },
            StatementShape::Expression(expression_statement) => StatementIn::Expression {
                expression: self.expression(expression_statement.expression()?)?,
                span,
            },
            // `return [argument];` — a bare `return;` answers no argument. The argument is an
            // already-lowered operand, so a `return` whose payload is outside the expression
            // slice takes the enclosing statement (and therefore the enclosing declaration)
            // out with it, symmetrically on both bases.
            StatementShape::Return(return_statement) => StatementIn::Return {
                argument: match return_statement.argument() {
                    Some(argument) => Some(self.expression(argument)?),
                    None => None,
                },
                span,
            },
            // `throw argument;` — the rule requires an argument, so there is no `None` arm to
            // tell apart from error recovery.
            StatementShape::Throw(throw_statement) => StatementIn::Throw {
                argument: self.expression(throw_statement.argument()?)?,
                span,
            },
            // `break [label];` / `continue [label];`: one façade type (`JumpStatement`)
            // answers both rules' label, and `statement_shape()` already said which rule this
            // is — the label is the only payload either AIM node stores.
            StatementShape::Break(jump) => StatementIn::Break {
                label: jump.label(),
                span,
            },
            StatementShape::Continue(jump) => StatementIn::Continue {
                label: jump.label(),
                span,
            },
            // `for (init; test; update) body`. The `init` clause has two spellings and the
            // façade answers each as its own type: a declaration (`for (let i = 0; …)`) is the
            // same `VarDeclIn` payload a statement-level declaration answers, so the shared
            // lowering builds it through one helper; an expression clause is one operand.
            StatementShape::For(for_statement) => {
                let init = match for_statement.init() {
                    Some(ForInit::Declaration(declaration)) => Some(ForInitIn::Declaration(
                        self.for_init_declaration(declaration)?,
                    )),
                    Some(ForInit::Expression(expression)) => {
                        Some(ForInitIn::Expression(self.expression(expression)?))
                    }
                    None => None,
                };
                StatementIn::For {
                    init,
                    test: match for_statement.test() {
                        Some(test) => Some(self.expression(test)?),
                        None => None,
                    },
                    update: match for_statement.update() {
                        Some(update) => Some(self.expression(update)?),
                        None => None,
                    },
                    body: for_statement.body()?,
                    span,
                }
            }
            StatementShape::While(while_statement) => StatementIn::While {
                test: self.expression(while_statement.test()?)?,
                body: while_statement.body()?,
                span,
            },
            StatementShape::DoWhile(do_while_statement) => StatementIn::DoWhile {
                body: do_while_statement.body()?,
                test: self.expression(do_while_statement.test()?)?,
                span,
            },
            // `switch (discriminant) { clauses }`. A clause's `test` is `None` for `default:`
            // **and** for a `case` whose condition is a comma sequence; the façade answers
            // which spelling it is (`SwitchClause::is_default`), so the second is refused
            // rather than silently built as a `default`.
            StatementShape::Switch(switch_statement) => {
                let mut cases: Vec<SwitchCaseIn<Self::Item>> = Vec::new();
                for clause in switch_statement.clauses() {
                    let test = match clause.test() {
                        Some(test) => Some(self.expression(test)?),
                        None => None,
                    };
                    if test.is_none() && !clause.is_default() {
                        return None;
                    }
                    cases.push(SwitchCaseIn {
                        test,
                        statements: clause.statements().collect(),
                        span: span_of(clause.span()),
                    });
                }
                StatementIn::Switch {
                    discriminant: self.expression(switch_statement.discriminant()?)?,
                    cases,
                    span,
                }
            }
            // `try { … } finally { … }`. The `catch` half is refusable on both bases only —
            // `aim::CatchClause.span` is a field and the façade's `CatchClause` answers
            // `parameter` / `has_parameter` / `parameter_type` / `body`, never a range — so a
            // `try` that writes a handler is outside the slice, symmetrically.
            StatementShape::Try(try_statement) => {
                // The `catch` half: `CatchClause::has_parameter()` tells `catch { … }` (no
                // binding) from `catch (e)` / `catch ({ … })`, and `parameter()` answers the
                // name. A destructuring binding has `has_parameter() == true` but no name, so
                // it is refused — `aim::CatchClause.binding` is a `BindingPattern` and this
                // layer has no pattern reader.
                let handler = match try_statement.handler() {
                    Some(handler) => {
                        let binding = match handler.has_parameter() {
                            true => Some(handler.parameter()?),
                            false => None,
                        };
                        Some(CatchClauseIn {
                            binding,
                            // `catch (e: Error)`: the facade's `parameter_type()` is the
                            // annotation's `Ty`, so the facts come from the same builder a
                            // property declaration uses.
                            type_annotation: handler.parameter_type().map(|ty| TypeAnnIn {
                                span: span_of(ty.span()),
                                type_span: span_of(ty.span()),
                                facts: type_facts_of_ty(&ty),
                            }),
                            body: self.block_list(handler.body()?)?,
                            span: span_of(handler.span()),
                        })
                    }
                    None => None,
                };
                StatementIn::Try {
                    block: self.block_list(try_statement.block()?)?,
                    handler,
                    finalizer: match try_statement.finalizer() {
                        Some(finalizer) => Some(self.block_list(finalizer)?),
                        None => None,
                    },
                    span,
                }
            }
            // `for (const k in xs) body` — AIM's `ForInStatement`, admitted for the `in`
            // spelling with the **declaration** left only: the facade answers that spelling's
            // keyword, name and two ranges (`ForInTarget::Binding`), while `for … of` is a
            // different AIM node and the expression left is answered only when the header
            // parenthesised it — `oxc` refuses both of those too, so the pair stays symmetric.
            StatementShape::ForIn(for_in) => {
                if for_in.kind()? != ForInOf::In {
                    return None;
                }
                let left = match for_in.target()? {
                    ForInTarget::Binding {
                        kind,
                        name_span,
                        declaration_span,
                        initializer,
                        ..
                    } => ForTargetIn::Variable {
                        kind: match kind {
                            VarKind::Var => VarKindIn::Var,
                            VarKind::Let => VarKindIn::Let,
                            VarKind::Const => VarKindIn::Const,
                            // `_for_header` takes `let` / `const` / `var` only, so a
                            // `using` binding cannot reach this position; the arm keeps
                            // the match exhaustive rather than guessing a shape.
                            VarKind::Using => return None,
                        },
                        name: span_of(name_span?),
                        type_annotation: None,
                        init: match initializer {
                            Some(initializer) => Some(self.tree(&initializer.tree())?),
                            None => None,
                        },
                        declaration: span_of(declaration_span?),
                        span: span_of(name_span?),
                    },
                    // No base builds the expression spelling (see `ForTargetIn`), and a
                    // destructuring binding answers no name range — both stay outside.
                    ForInTarget::Expression(_) => return None,
                };
                StatementIn::ForIn {
                    left,
                    right: Box::new(self.expression(for_in.iterable()?)?),
                    body: for_in.body()?,
                    span,
                }
            }
            // `with (object) body` — `aim::WithStatement`: the object is an ordinary
            // expression, the body a nested statement; both are facade answers.
            StatementShape::With(with_statement) => StatementIn::With {
                object: Box::new(self.expression(with_statement.object()?)?),
                body: with_statement.body()?,
                span,
            },
            StatementShape::Labeled(labeled) => StatementIn::Labeled {
                label: labeled.label()?,
                body: labeled.body()?,
                span,
            },
            // `;` and `debugger;` carry no payload but their own range.
            StatementShape::Empty => StatementIn::Empty { span },
            StatementShape::Debugger => StatementIn::Debugger { span },
            // `with`, the ArkUI construction rules (`builder` / `@Extend`), the error-recovery
            // shape and `Other`: no AIM statement node of the slice's kind, so they stay
            // outside it on both bases.
            _ => return None,
        })
    }

    fn declaration(&self, item: Self::Item) -> Option<DeclarationIn<Self::Expr, Self::Item>> {
        // `declare global { … }` is the one namespace spelling with **no declaration node**
        // (`ambient_declaration` / `:928` is `declare_kw _ ( declaration / global_kw _
        // statement_block / … )`), so an unwrap loop alone would answer `None` and lose it.
        // G35's `Item::namespace_kind()` reads the `GLOBAL_KW` token, so the whole item is the
        // declaration — no unwrapping, and the body is the item's own `block_body()`.
        if item.namespace_kind() == Some(NamespaceKind::Global) {
            return self.namespace_declaration(&item, true, Some(span_of(item.span())));
        }
        self.declaration_of(&item, item.clone())
    }

    fn exported_declaration(
        &self,
        item: Self::Item,
    ) -> Option<ExportIn<Self::Expr, Self::Declarator, Self::Item>> {
        if item.kind() != ItemKind::Export {
            return None;
        }
        // The wrapper's own range covers `export`; the declaration inside it keeps its own.
        let span = self.export_span(&item);
        if item.is_default_export() {
            // `export default <expression>` is `module_declaration`'s answer; only the two
            // declaration forms (`class` / `function`) are this method's.
            if item.default_export_expression().is_some() {
                return None;
            }
            let inner = item.declaration()?;
            let declaration = self.declaration_of(&item, inner)?;
            return Some(ExportIn::Default {
                span,
                declaration: ExportedDeclIn::Declaration(declaration),
            });
        }
        let inner = item.declaration()?;
        // `export using x = y();` is outside the slice on **both** bases: `oxc`'s
        // `exported_declaration` routes it through `var_decl_in`, which refuses the `Using`
        // keyword, and `declaration_of` refuses the same wrapper below. Admitting it on one
        // base only would turn a symmetric skip into a boundary difference.
        if inner.kind() == ItemKind::UsingDeclaration {
            return None;
        }
        // `export var/let/const`: the same `VarDeclIn` a bare declaration hands over.
        if inner.variable_kind().is_some() {
            return Some(ExportIn::Named {
                span,
                declaration: ExportedDeclIn::Variable(self.variable_declaration(inner)?),
            });
        }
        let declaration = self.declaration_of(&item, inner)?;
        Some(ExportIn::Named {
            span,
            declaration: ExportedDeclIn::Declaration(declaration),
        })
    }

    fn expression(&self, expression: Self::Expr) -> Option<ExprIn<Item>> {
        self.tree(&expression.tree())
    }
}

impl<'a> TypedInput<'a> {
    /// The declarator's binding, with each default's expression left as the base's own
    /// [`Expr`] handle — exactly how [`DeclIn::init`] is carried, so the shared lowering maps
    /// both through the same [`AstInput::expression`].
    /// The `export` wrapper's range: the item's own range with the decorator run in front of it
    /// skipped.
    ///
    /// `@Observed export class C {}`: the grammar puts the run on the `EXPORT_STATEMENT`, one
    /// level above the declaration (`decl.rs:539`), so `Item::span()` starts at the first
    /// decorator while `oxc`'s `ExportNamedDeclaration.span` starts at the `export` keyword —
    /// and the second is the range production stores (`aim::ExportNamedDeclaration.span`).
    /// What separates the last decorator from `export` is trivia (whitespace, possibly a
    /// comment), so this skips it by trivia kind without reading any syntax shape.
    fn export_span(&self, item: &Item) -> AimSpan {
        let span = span_of(item.span());
        let mut decorators = item.decorators();
        let Some(last) = decorators.next() else {
            return span;
        };
        let mut end = span_of(last.span()).end as usize;
        for decorator in decorators {
            end = end.max(span_of(decorator.span()).end as usize);
        }
        let source = self.tree.text();
        let bytes = source.as_bytes();
        loop {
            while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                end += 1;
            }
            if source[end..].starts_with("//") {
                while end < bytes.len() && bytes[end] != b'\n' {
                    end += 1;
                }
            } else if source[end..].starts_with("/*") {
                end += 2;
                while end + 1 < bytes.len() && !source[end..].starts_with("*/") {
                    end += 1;
                }
                end = (end + 2).min(bytes.len());
            } else {
                break;
            }
        }
        AimSpan::new(end as u32, span.end)
    }

    /// The declaration body, shared by a bare declaration and by the declaration an `export`
    /// wrapper carries.
    ///
    /// `outer` supplies the decorator run (`@Observed export class C {}` keeps its decorators
    /// on the `EXPORT_STATEMENT`, one level above the class, so the **outer** item is where
    /// `Item::decorators()` sees them), and `item` is the node the wrappers are peeled off
    /// (`export`, then `declare`). The faces are the same on both paths, which is what lets the
    /// wrapper slot carry a declaration without a second lowering.
    fn declaration_of(&self, outer: &Item, item: Item) -> Option<DeclarationIn<Expr, Item>> {
        let decorators: Vec<Decorator> = outer.decorators().collect();
        // `export enum E {}` / `declare enum E {}`: the facade keeps the wrapper on the item
        // ("being exported is a fact about the item") and `Item::declaration()` peels **one**
        // wrapper per call, so unwrapping is a loop rather than a re-reading of the tree. The
        // declaration inside reports the range `oxc` reports — `enum E { … }` without
        // `export` — and that inner declaration is what AIM's wrapper slot carries.
        let mut inner = item;
        let mut ambient = false;
        let mut exported = false;
        // `declare function f(): void;`: `oxc`'s `Function.span` starts at the `declare`
        // keyword, so the **wrapper's** own range is the one that answers it — a façade
        // answer (`Item::span` of the `AMBIENT_DECLARATION` item), not a derived one.
        let mut ambient_span: Option<AimSpan> = None;
        loop {
            match inner.kind() {
                ItemKind::Export => {
                    exported = true;
                    inner = inner.declaration()?;
                }
                ItemKind::AmbientDeclaration => {
                    ambient = true;
                    ambient_span = Some(span_of(inner.span()));
                    inner = inner.declaration()?;
                }
                _ => break,
            }
        }
        match inner.kind() {
            // `enum E { A, B = 2 }` / `const enum E { A }`: the modifier comes from
            // `Item::is_const_enum()` (the `CONST_KW` **token** on the enum rule), the names
            // from `Member::name()`, the initializers from `Member::initializer()` — an
            // `Expr`, lowered through the same expression layer as every other initializer —
            // and each member's own range from `Member::span()`.
            ItemKind::Enum => {
                let mut members: Vec<EnumMemberIn<Expr>> = Vec::new();
                for member in inner.members() {
                    // `Item::members()` is the class/interface/enum member list; an enum body
                    // holds `ENUM_ASSIGNMENT` / `_PROPERTY_NAME` nodes, which the façade
                    // classifies as `EnumMember`. Anything else in that list is not a member
                    // this lowering knows, so the enum stays outside the slice.
                    if !matches!(member.class_element_kind(), ClassElementKind::EnumMember) {
                        return None;
                    }
                    members.push(EnumMemberIn {
                        name: member.name()?,
                        init: member.initializer(),
                        span: span_of(member.aim_span()),
                    });
                }
                Some(DeclarationIn::Enum {
                    name: inner.name()?,
                    members,
                    is_const: inner.is_const_enum(),
                    span: span_of(inner.span()),
                })
            }
            // `function f<T>(a: T): T;` — a callable declaration **without a body**: the
            // `await`/`async` bit is `Item::is_async()` (the rule's own `ASYNC_KW` token), the
            // generator bit `Item::is_generator()` (`GENERATOR_FUNCTION_DECLARATION`), the
            // parameters `Item::parameters()` and the return type as `Ty` **plus** its
            // annotation range (`Item::return_type_span`, colon included).
            //
            // A **body-bearing** function is admitted too: `Item::block_body()` (G34) hands the
            // body out as a `BlockStatement`, which is exactly the three fields
            // `aim::FunctionDeclaration.body` stores (`span`, `directives`, `statements`).
            // What still takes the whole function out of the slice is a body whose statements
            // the slice does not build — the shared lowering then answers `None` for the
            // declaration, symmetrically on both bases.
            ItemKind::Function | ItemKind::ArktsFunction => {
                let body = match inner.block_body() {
                    Some(block) => self.block_in(&block),
                    None => None,
                };
                let mut type_parameters: Vec<TypeParamIn> = Vec::new();
                for parameter in inner.type_parameters() {
                    type_parameters.push(TypeParamIn {
                        name: parameter.name()?,
                        // The constraint and the default are stored as **types** (their own
                        // ranges), which is what `TypeParameter::constraint` /
                        // `default_type` answer — the `extends` / `=` spelling is not part of
                        // the range AIM keeps.
                        constraint: parameter.constraint().map(|ty| span_of(ty.span())),
                        default: parameter.default_type().map(|ty| span_of(ty.span())),
                        span: span_of(parameter.span()),
                    });
                }
                Some(DeclarationIn::Function {
                    name: inner.name()?,
                    // `declare function f(): void;`: AIM's `is_declare` is the `declare`
                    // keyword, and on this base it is the wrapper the unwrap loop peeled
                    // (`AMBIENT_DECLARATION`), not a spelling.
                    is_declare: ambient,
                    type_parameters,
                    params: self.declaration_parameters(inner.parameters())?,
                    return_type: match inner.return_type() {
                        Some(ty) => Some(TypeAnnIn {
                            span: span_of(inner.return_type_span()?),
                            type_span: span_of(ty.span()),
                            facts: type_facts_of_ty(&ty),
                        }),
                        None => None,
                    },
                    body,
                    is_async: inner.is_async(),
                    is_generator: inner.is_generator(),
                    // `@Sendable` / `@Concurrent` written in front of the declaration. The
                    // run is `outer`'s when the declaration is exported (the `export`
                    // statement owns it) and the declaration's own otherwise —
                    // `Item::decorators` answers both, `arkts_function_declaration`
                    // (`typescript.abnf:1304`) included.
                    decorators: self.decorator_ins(decorators)?,
                    span: ambient_span.unwrap_or_else(|| span_of(inner.span())),
                })
            }
            // `class A extends B implements I { … }`: the head from `Item::name` /
            // `SuperClass::expression` / `Item::implements` / `Item::is_abstract` /
            // `Item::type_parameters` (AIM's `ClassDeclaration` has no type-parameter field —
            // 档 1a deleted it — so nothing is written), `declare` from the wrapper the unwrap
            // loop peeled, and the members from [`Member`]'s accessors.
            ItemKind::Class => self
                .class_in(&inner, ambient, decorators)
                .map(DeclarationIn::Class),
            // `namespace N { … }` / `module M { … }` / `module "m" { … }` /
            // `declare module "m" { … }`: the keyword and the string-name bit are G35's
            // (`Item::namespace_kind()` / `Item::namespace_name_is_string()`), the name is
            // `Item::namespace_path()` and the body is `Item::block_body()` (G34) — the same
            // block a function body comes from, read one level down inside `_MODULE`.
            ItemKind::Namespace => self.namespace_declaration(&inner, ambient, ambient_span),
            // `using a = open(), b = open();` — TS 5.2 explicit resource management. The
            // facade classifies the rule (`ItemKind::UsingDeclaration`) and answers its
            // binding list through the same `Item::declarators()` a `let` uses, so the
            // shared lowering builds the same `aim::VariableDeclarator` shape and the
            // printer maps `aim::Declaration::Using` back to `VariableDeclarationKind::Using`.
            // `is_await` is `false`: the grammar has no `await using` rule, the same reason
            // `oxc_input` refuses `AwaitUsing`. A wrapper is refused because AIM's
            // `UsingDeclaration` has no `is_declare` field and `oxc` refuses `export using`
            // through `var_decl_in`; `declare using` is refused with it.
            ItemKind::UsingDeclaration => {
                if exported || ambient {
                    return None;
                }
                let declarators: Vec<Declarator> = inner.declarators().collect();
                if declarators.is_empty() {
                    return None;
                }
                // The declaration's range covers the written `;`, which is the range `oxc`'s
                // `VariableDeclaration.span` covers: `declaration_span` extends the range to
                // the semicolon and falls back to the last declarator under ASI, while
                // `span_of(inner.span())` would stop at the last declarator.
                let span = declaration_span(&inner, &declarators)?;
                let mut declarations: Vec<DeclIn<Expr>> = Vec::with_capacity(declarators.len());
                for declarator in declarators {
                    declarations.push(self.declarator(declarator)?);
                }
                Some(DeclarationIn::Using {
                    declarations,
                    is_await: false,
                    span,
                })
            }
            // `interface I { … }` / `declare interface I { … }`: AIM's node keeps the name and
            // the range. `Item::span()` covers the declaration the grammar rule wrote (the
            // wrapper's range is `ambient_span` when a `declare` preceded it, the same rule the
            // function arm applies), and the members are type positions AIM does not model.
            ItemKind::Interface => Some(DeclarationIn::Interface {
                name: inner.name()?,
                span: ambient_span.unwrap_or_else(|| span_of(inner.span())),
            }),
            // `type A = B;` / `export type A = B;`: the range covers the statement's terminator
            // (`type_alias_span`), because the JS half erases a type declaration whole and a
            // leftover `;` would be one statement more than the reference leaves behind.
            ItemKind::TypeAlias => Some(DeclarationIn::TypeAlias {
                name: inner.name()?,
                span: ambient_span.unwrap_or_else(|| type_alias_span(&inner, inner.start())),
            }),
            _ => None,
        }
    }

    fn declarator_binding(&self, pattern: &BindingPattern) -> Option<BindingPatternIn<Expr>> {
        self.binding_in(pattern, &mut |expression| Some(expression.clone()))
    }

    /// Map the façade's [`BindingPattern`] into the neutral payload, lifting every default's
    /// expression through `lift`.
    ///
    /// `rest` is flattened to its **name**: `aim::ObjectBinding.rest` / `aim::ArrayBinding.rest`
    /// are `Option<String>`, so a rest element binding anything else has no AIM shape and both
    /// bases refuse the statement.
    fn binding_in<E>(
        &self,
        pattern: &BindingPattern,
        lift: &mut dyn FnMut(&Expr) -> Option<E>,
    ) -> Option<BindingPatternIn<E>> {
        fn rest_name(rest: Option<&BindingPattern>) -> Option<Option<String>> {
            match rest {
                None => Some(None),
                Some(pattern) => Some(Some(pattern.without_rest().identifier_name()?.to_string())),
            }
        }
        Some(match pattern.kind() {
            BindingKind::Identifier { name, .. } => {
                BindingPatternIn::Identifier { name: name.clone() }
            }
            BindingKind::Object(object) => {
                let mut properties: Vec<(String, BindingPatternIn<E>)> =
                    Vec::with_capacity(object.properties.len());
                for (key, value) in &object.properties {
                    properties.push((key.clone(), self.binding_in(value, &mut *lift)?));
                }
                BindingPatternIn::Object {
                    properties,
                    rest: rest_name(object.rest.as_deref())?,
                    span: span_of(object.span),
                }
            }
            BindingKind::Array(array) => {
                let mut elements: Vec<Option<BindingPatternIn<E>>> =
                    Vec::with_capacity(array.elements.len());
                for element in &array.elements {
                    elements.push(match element {
                        Some(element) => Some(self.binding_in(element, &mut *lift)?),
                        None => None,
                    });
                }
                BindingPatternIn::Array {
                    elements,
                    rest: rest_name(array.rest.as_deref())?,
                    span: span_of(array.span),
                }
            }
            BindingKind::Assignment(assignment) => BindingPatternIn::Assignment {
                left: Box::new(self.binding_in(&assignment.left, &mut *lift)?),
                right: Box::new(lift(&assignment.right)?),
                span: span_of(assignment.span),
            },
            BindingKind::Expression(expression) => BindingPatternIn::Member {
                expression: Box::new(lift(expression)?),
            },
            // A rest element belongs to its object / array, and a rest **parameter** has its
            // `...` on `ParamIn::rest` with the accessor already unwrapped — one that reaches
            // here is no shape this slice builds.
            BindingKind::Rest { .. } => return None,
        })
    }

    /// The class lowering: the head from `Item`'s accessors and the members from [`Member`]'s.
    ///
    /// `Member::span()` runs to the member's own terminator (G36) and `Member::block_body()`
    /// hands out a method's body (G34), which are the two accessor holes
    /// `ETS2AIM-SHAPES` §4.1 measured — so a class is now built instead of refused.
    ///
    /// The payload is [`ClassIn`] with every expression slot already [`ExprIn`], because the
    /// same function answers a class **expression** (`Atom::class_item()` wraps the `CLASS`
    /// node as an `Item`, and every head / member accessor is `Item`'s own).
    /// One `struct` / `@Component` item and its members, lowered to the `class` shape AIM's
    /// public API takes (`R7C`: a component's user methods and fields are text in
    /// `ComponentInfo`, and a direct `Declaration::Class` has to read them from the typed tree).
    ///
    /// The grammar spells a struct as `class_body`
    /// (`struct_declaration = *( _ decorator ) _ struct_kw !_idc _ _type_identifier _ [class_heritage] _ class_body`),
    /// so the member accessors are the class ones. The item's own decorators stay out of the
    /// answer -- the component emission consumes them before the class statement is built -- while
    /// each member's decorators are kept.
    pub(crate) fn component_class(
        &self,
        source: &str,
        item: &Item,
    ) -> Option<aim::ClassDeclaration> {
        let class = self.class_in(item, false, Vec::new())?;
        super::lower_class(self, source, class)
    }

    fn class_in(
        &self,
        inner: &Item,
        ambient: bool,
        decorators: Vec<Decorator>,
    ) -> Option<ClassIn<Item>> {
        // `@Entry` / `@Observed export class C {}`: the list comes from the **outer** item
        // (`Item::decorators`), which is where the `export` wrapper keeps its run. Every
        // decorator is built from the façade's four answers — `name`, `is_call`,
        // `arguments`, `span` — so the class and its members no longer need a refusal.
        let decorators = self.decorator_ins(decorators)?;
        // **G39**: an `abstract` class is inside the slice now — `members_in` joins the
        // grammar's split-off `abstract` modifier onto the field behind it, so an abstract
        // field is one member with `is_abstract: true`, which is `oxc`'s one
        // `PropertyDefinition`.
        let mut members: Vec<ClassElementIn<ExprIn<Item>, Item>> = Vec::new();
        for member in inner.members() {
            // `@Prop value = 0` / `@Builder card() {}` — one `DecoratorIn` per written
            // decorator, in source order; the shared lowering builds `aim::Decorator` from
            // the same four fields the class-level list uses.
            let member_decorators = self.decorator_ins(member.decorators().collect())?;
            // `accessor x = 1`: `oxc` has a node of its own for it, the typed grammar
            // spells it as a field with the `accessor` token — two different AIM shapes
            // for one source, so both bases refuse it (`ClassElementIn`).
            if member.is_accessor() {
                return None;
            }
            match member.class_element_kind() {
                // `[key: string]: T` has no runtime existence and production drops it
                // from the class body; dropping it here is the same answer.
                ClassElementKind::IndexSignature => continue,
                // `static { … }` — AIM's `StaticBlock { body, span }`: the statements come
                // from the block `Member::block_body()` answers, the range is the member's own
                // (G36), and the directive prologue is not stored because `oxc`'s
                // `StaticBlock` is a bare statement list.
                ClassElementKind::StaticBlock => {
                    let block = member.block_body()?;
                    members.push(ClassElementIn::StaticBlock {
                        // `BlockStatement::items()` is the whole list, prologue included:
                        // `aim::StaticBlock` has no directives field, and `oxc`'s
                        // `StaticBlock.body` is a plain statement list.
                        items: block.items().collect(),
                        span: span_of(member.aim_span()),
                    });
                }
                ClassElementKind::Field => {
                    // `[k]: T` — a computed key: AIM stores the key expression's own source
                    // spelling with `computed: true`, which `Member::computed_key_text()`
                    // answers (production slices the key's range the same way). `#hidden: T` —
                    // a private field: AIM stores the spelling **with** its `#` (what
                    // `Member::name()` answers and what production's `member_key_name` builds),
                    // and the access `this.#hidden` is buildable since
                    // `SuffixExpression::private_name()` answers the bare name, so the field
                    // and the access no longer have to be refused together.
                    let computed = member.is_computed();
                    let key = match computed {
                        true => member.computed_key_text()?,
                        false => member.name()?,
                    };
                    let type_annotation = match member.type_annotation() {
                        Some(ty) => Some(TypeAnnIn {
                            span: span_of(member.type_annotation_span()?),
                            type_span: span_of(ty.span()),
                            facts: type_facts_of_ty(&ty),
                        }),
                        None => None,
                    };
                    members.push(ClassElementIn::Property {
                        key,
                        computed,
                        type_annotation,
                        init: match member.initializer() {
                            Some(initializer) => Some(self.expression(initializer)?),
                            None => None,
                        },
                        is_static: member.is_static(),
                        readonly: member.is_readonly(),
                        accessibility: member.accessibility().map(access_in),
                        optional: member.is_optional(),
                        is_abstract: member.is_abstract(),
                        // `x!: T` — the definite-assignment assertion, the same `BANG`
                        // token question `Member::is_optional` asks for `?`
                        // (`Member::is_definite()`).
                        definite: member.is_definite(),
                        decorators: member_decorators,
                        // `oxc` starts a field's span at its `@`; a field's decorators are
                        // children of the field node, so this equals `Member::span()`, and
                        // asking the decorator-aware accessor keeps the two member shapes on
                        // one rule.
                        span: span_of(member.aim_span_with_decorators()),
                    });
                }
                kind @ (ClassElementKind::Method
                | ClassElementKind::Constructor
                | ClassElementKind::Getter
                | ClassElementKind::Setter) => {
                    // The body, when the member writes one: `Member::block_body()` (G34)
                    // answers the block's own range and its directive prologue, the two
                    // fields `aim::MethodDefinition.body` stores besides the statements.
                    let body = match member.block_body() {
                        Some(block) => Some(self.block_in(&block)?),
                        None => None,
                    };
                    let parameters = member.parameters();
                    members.push(ClassElementIn::Method {
                        kind: match kind {
                            ClassElementKind::Constructor => MethodKindIn::Constructor,
                            ClassElementKind::Getter => MethodKindIn::Get,
                            ClassElementKind::Setter => MethodKindIn::Set,
                            _ => MethodKindIn::Method,
                        },
                        key: member.name()?,
                        type_parameters: member
                            .type_parameters()
                            .map(|parameter| span_of(parameter.span()))
                            .collect(),
                        computed: false,
                        params: self.declaration_parameters(parameters)?,
                        return_type: match member.return_type() {
                            Some(ty) => Some(TypeAnnIn {
                                span: span_of(member.return_type_span()?),
                                type_span: span_of(ty.span()),
                                facts: type_facts_of_ty(&ty),
                            }),
                            None => None,
                        },
                        body,
                        is_static: member.is_static(),
                        is_abstract: member.is_abstract(),
                        is_async: member.is_async(),
                        is_generator: member.is_generator(),
                        accessibility: member.accessibility().map(access_in),
                        decorators: member_decorators,
                        // A **method**'s decorators are siblings in `CLASS_BODY`, so
                        // `Member::span()` starts at `m` while `oxc` starts
                        // `MethodDefinition.span` at the `@` (measured: `@Computed get
                        // doubled()` → `762..836` there, `776..836` here before this line).
                        span: span_of(member.aim_span_with_decorators()),
                    });
                }
                _ => return None,
            }
        }
        Some(ClassIn {
            // A class **expression** may write no name (`class { … }`); `Item::name()` answers
            // `None` there, and AIM (like production's `lower_class_declaration`) stores the
            // empty string. A class declaration always writes one, so nothing else changes.
            name: inner.name().unwrap_or_default(),
            decorators,
            extends: match inner
                .super_class()
                .and_then(|super_class| super_class.expression())
            {
                Some(expression) => Some(self.expression(expression)?),
                None => None,
            },
            type_parameters: inner
                .type_parameters()
                .map(|parameter| span_of(parameter.span()))
                .collect(),
            implements: inner
                .implements()
                .iter()
                .map(|ty| span_of(ty.span()))
                .collect(),
            members,
            is_abstract: inner.is_abstract(),
            // The `declare` wrapper the unwrap loop peeled — the same fact `oxc`'s
            // `class.declare` carries.
            is_declare: ambient,
            span: span_of(inner.span()),
        })
    }

    /// A `namespace` / `module` / `declare global` declaration as
    /// `aim::NamespaceDeclaration`'s payload.
    ///
    /// The two bits that made this family unreachable are G35's: `Item::namespace_kind()`
    /// answers **which keyword** was written (`namespace` vs `module` vs `declare global`) and
    /// `Item::namespace_name_is_string()` answers whether the name was spelled as a string. The
    /// name is `Item::namespace_path()` — the bare body of a string name (`m`, quotes dropped,
    /// the same `module_name` reduction production applies) or the keyword `global`.
    ///
    /// `inner` is the **declaration** node the unwrap loop peeled, except for
    /// `declare global { … }`, which has no declaration node at all: there the whole
    /// `AMBIENT_DECLARATION` item is passed in and its `GLOBAL_KW` token is what
    /// `namespace_kind()` reads. `ambient_span` is the wrapper's range, which is the range
    /// `oxc` reports (`declare module "m" { … }` starts at `declare`).
    fn namespace_declaration(
        &self,
        inner: &Item,
        ambient: bool,
        ambient_span: Option<AimSpan>,
    ) -> Option<DeclarationIn<Expr, Item>> {
        let kind = inner.namespace_kind()?;
        let path = inner.namespace_path()?;
        // `declare global` has no name position — the keyword is the name — so `Item::name()`
        // answers `None` there and the path is the only answer. Every other spelling answers
        // its leftmost name, which for `namespace A.B { … }` is `A` and therefore differs from
        // the path: a dotted declaration is outside the slice on both bases, because `oxc`
        // models it as nested declarations and the typed grammar as one declaration with a
        // dotted name. Measured: 0 dotted names in the corpus's 115 namespace declarations.
        let name = match kind {
            NamespaceKind::Global => path.clone(),
            _ => inner.name()?,
        };
        if name != path {
            return None;
        }
        // The body: a namespace body is a statement list in AIM (`aim::NamespaceDeclaration.body`
        // is `Vec<Statement>`, not a `Block`), so the block's own range and prologue are not
        // stored — production's `lower_module_body` drops `TSModuleBlock.directives` the same
        // way, and both lists are read from the same block.
        let mut items: Vec<Item> = Vec::new();
        if let Some(block) = inner.block_body() {
            let (_, statements) = self.block_parts(&block)?;
            items = statements;
        }
        Some(DeclarationIn::Namespace {
            name,
            kind: match kind {
                NamespaceKind::Namespace => NamespaceKindIn::Namespace,
                NamespaceKind::Module => NamespaceKindIn::Module,
                NamespaceKind::Global => NamespaceKindIn::Global,
            },
            is_declare: ambient,
            name_is_string: inner.namespace_name_is_string(),
            items,
            span: ambient_span.unwrap_or_else(|| span_of(inner.span())),
        })
    }

    /// One written decorator list as the neutral vocabulary.
    ///
    /// Every field is a façade answer: `Decorator::name()` (the spelling without `@`
    /// and without the argument list, so `@ns.Dec` answers `ns.Dec`), `is_call()`
    /// (`@Foo()` vs `@Foo`), `arguments()` (the written `EXPRESSION` arguments —
    /// a spread is skipped by production too, see [`DecoratorIn`]) and `span()`
    /// (`@` through the last real token, trailing trivia excluded). An argument
    /// outside the slice refuses the decorator, which refuses the declaration.
    fn decorator_ins(&self, decorators: Vec<Decorator>) -> Option<Vec<DecoratorIn<Item>>> {
        let mut out: Vec<DecoratorIn<Item>> = Vec::with_capacity(decorators.len());
        for decorator in decorators {
            let mut arguments: Vec<ExprIn<Item>> = Vec::new();
            for argument in decorator.arguments() {
                arguments.push(self.tree(&argument.tree())?);
            }
            out.push(DecoratorIn {
                name: decorator.name()?,
                arguments,
                is_call: decorator.is_call(),
                span: span_of(decorator.span()),
            });
        }
        Some(out)
    }

    /// A block a declaration or a class member writes, as the neutral [`BlockIn`].
    fn block_in(&self, block: &BlockStatement) -> Option<BlockIn<Item>> {
        let (directives, items) = self.block_parts(block)?;
        Some(BlockIn::new(items, directives, span_of(block.span())))
    }

    /// A block's directive prologue (**as the spelling**) and its statements without it.
    ///
    /// `BlockStatement::items()` includes the prologue — it is a statement list, and the
    /// façade counts directives there too — while `aim::Block` stores `FunctionBody.statements`
    /// and `FunctionBody.directives` as two fields. The façade's own docs state the relation
    /// ("[`BlockStatement::directives`] is the second list, not a filter over this one"), and
    /// the prologue is a *leading run*, so the split is "the first `directives.len()` items".
    fn block_parts(&self, block: &BlockStatement) -> Option<(Vec<String>, Vec<Item>)> {
        let prologue: Vec<Directive> = block.directives().collect();
        let mut directives: Vec<String> = Vec::with_capacity(prologue.len());
        for directive in &prologue {
            // `Directive::raw()` is the spelling, which is what `oxc`'s `Directive.directive`
            // holds and what production stores; it answers `None` only when the literal is not
            // a `STRING` node, and `aim::Block.directives` has no way to say that — so such a
            // block is outside the slice rather than silently emptied.
            directives.push(directive.raw()?);
        }
        let items: Vec<Item> = block.items().skip(directives.len()).collect();
        Some((directives, items))
    }

    /// A statement list AIM stores as a **prologue-less** `aim::Block` — the `try` block and
    /// the `finally` block (`aim::TryStatement.block` / `.finalizer`).
    ///
    /// It is read through the same two façade answers a bare block statement is
    /// (`BlockStatement::items()` and `BlockStatement::span()`), and `statement_shape()` says
    /// the item *is* a block, so no shape is inferred from text. The prologue is not dropped
    /// here the way [`block_parts`](TypedInput::block_parts) drops a function body's: a
    /// `BlockStatement` in `oxc` has no `directives` field, so a `"use strict";` written inside
    /// a `try` block is an ordinary expression statement on both bases and belongs in `items`.
    fn block_list(&self, item: Item) -> Option<BlockListIn<Item>> {
        let StatementShape::Block(block) = item.statement_shape()? else {
            return None;
        };
        Some(BlockListIn {
            items: block.items().collect(),
            span: span_of(block.span()),
        })
    }

    /// A C-style `for`'s **declaration clause** as the neutral payload.
    ///
    /// Two answers ([`variable_declaration`](TypedInput::variable_declaration)'s kind and
    /// declarators) and one difference: the
    /// **span**. A `for` header's declaration clause carries its own `;` *inside* the
    /// declaration node — [`ForStatement::clauses`](crate::syntax::ast::ForStatement) says so
    /// and explains the separator walk — while `oxc`'s `VariableDeclaration.span` in that same
    /// position stops at the last declarator. Measured on
    /// `function g(n: number) { for (let i = 0; i < n; i++) { } }`: `oxc` reports `48..57` for
    /// `let i = 0`, the façade's declaration node `48..58` (the `;`). The `;` is the loop
    /// header's separator, not part of the declaration AIM stores, so the span is the
    /// declaration's start through its last declarator's end — the same range
    /// [`declaration_span`] answers for an ASI-terminated statement.
    fn for_init_declaration(&self, item: Item) -> Option<VarDeclIn<Declarator>> {
        let mut declaration = self.variable_declaration(item)?;
        let end = declaration.declarations.last()?.span().1 as u32;
        declaration.span = AimSpan::new(declaration.span.start, end);
        Some(declaration)
    }

    /// A written parameter list as the neutral vocabulary.
    ///
    /// Five of AIM's nine `Parameter` fields come from here; the other four are constants for a
    /// written parameter (see [`ParamIn`]). A destructuring parameter answers no name and is
    /// refused — `oxc_input::parameter_in` refuses the same shape, so the two bases stay
    /// symmetric.
    fn declaration_parameters(&self, parameters: Parameters) -> Option<Vec<ParamIn<Item>>> {
        let mut params: Vec<ParamIn<Item>> = Vec::new();
        for parameter in parameters {
            // A plain name or a destructuring pattern (`function f({ x })`), through the
            // façade's [`Parameter::binding`]; a default's expression is lowered here
            // because a parameter's payload is already [`ExprIn`].
            let binding = self.binding_in(&parameter.binding()?, &mut |expression| {
                self.expression(expression.clone())
            })?;
            let type_annotation = match parameter.type_annotation() {
                Some(ty) => Some(TypeAnnIn {
                    span: span_of(parameter.type_annotation_span()?),
                    type_span: span_of(ty.span()),
                    facts: type_facts_of_ty(&ty),
                }),
                None => None,
            };
            let default = match parameter.default_value() {
                Some(default) => Some(Box::new(self.tree(&default.tree())?)),
                None => None,
            };
            params.push(ParamIn {
                binding,
                type_annotation,
                default,
                rest: parameter.is_rest(),
                optional: parameter.is_optional(),
                // `constructor(public readonly x: T)` — the three modifiers the parameter
                // writes. `Parameter::accessibility` / `is_readonly` / `is_override` answer
                // them; a plain parameter writes none.
                accessibility: parameter.accessibility().map(access_in),
                readonly: parameter.is_readonly(),
                is_override: parameter.is_override(),
                span: span_of(parameter.span()),
            });
        }
        Some(params)
    }

    /// One node of the restored [`ExprTree`], lifted into the neutral vocabulary.
    ///
    /// Every leaf question goes through [`crate::syntax::ast::Atom`]:
    /// `ExprTree::atom()` answers the leaf handle, and `Atom::kind()` / `identifier()` /
    /// `literal()` / `parenthesized()` answer the category and the payload. That is what
    /// `ETS2AIM-P3` §3 G1 recorded as missing — before it, an operand was a bare `Node` with
    /// no category accessor, so **every** expression with an operand was outside the slice.
    ///
    /// What is refused here is refused for a **measured** reason: the facade answers the
    /// category but not the payload, so the AIM node cannot be built without guessing. Each
    /// refusal is named in the `AtomKind` arm below; the counts each one costs are in
    /// `ETS2AIM-P3B.md` §4.
    fn tree(&self, node: &ExprTree) -> Option<ExprIn<Item>> {
        self.tree_inner(node, true)
    }

    /// One `Argument` list as the neutral expression payload, with every spread **refused**.
    ///
    /// `new C(a, ...b)` and `import(a)` both need this: AIM's `NewExpression.arguments` and
    /// `ImportExpression` carry plain expressions, so a spread has no slot there and the whole
    /// statement stays outside the slice on both bases. A **call** keeps its spreads apart
    /// through `ArgumentIn`, so it does not route through this.
    fn arguments_in(&self, arguments: Vec<Argument>) -> Option<Vec<ExprIn<Item>>> {
        let mut lowered: Vec<ExprIn<Item>> = Vec::new();
        for argument in arguments {
            match argument {
                Argument::Expression(expression) => lowered.push(self.tree(&expression.tree())?),
                Argument::Spread(_) => return None,
            }
        }
        Some(lowered)
    }

    /// The same read, plus whether this frame is the **root of a suffix chain** — the one
    /// frame that owns the `aim::ChainExpression` wrapper when any step below writes `?.`
    /// ([`ExprIn::Chain`]).
    fn tree_inner(&self, node: &ExprTree, chain_root: bool) -> Option<ExprIn<Item>> {
        let span = span_of(node.span());
        let built = match node {
            ExprTree::Atom(_) => {
                let atom = node.atom()?;
                match atom.kind()? {
                    AtomKind::Identifier => ExprIn::Identifier {
                        name: atom.identifier()?,
                        span,
                    },
                    AtomKind::Literal(value) => match value {
                        // AIM stores the **cooked** value (`'a\u0041'` → `aA`), which the
                        // facade already answers decoded; the span stays the source range.
                        LiteralValue::String(text) => ExprIn::StringValue { value: text, span },
                        LiteralValue::Number { .. } => ExprIn::Numeric { span },
                        LiteralValue::Boolean(_) => ExprIn::Boolean { span },
                        LiteralValue::Null => ExprIn::Null { span },
                        LiteralValue::Regex { .. } => ExprIn::Regex { span },
                        // `` `a${x}b` `` — `Atom::template_literal()` answers the static
                        // fragments **aligned with the holes** and the hole expressions, which
                        // are exactly `aim::TemplateLiteral`'s three fields. The value form
                        // (`LiteralValue::Template`) lists only the non-empty chunks and pairs
                        // no hole with them, so the node is built from the handle, not from it.
                        // A hole read as a comma sequence has no `Expr`; shortening the list
                        // would build a template whose quasis do not line up with its holes, so
                        // the whole statement stays outside the slice (same rule as the tagged
                        // spelling below).
                        LiteralValue::Template(_) => {
                            let template = atom.template_literal()?;
                            let substitutions = template.substitutions();
                            if template.substitution_count() != substitutions.len() {
                                return None;
                            }
                            let mut holes: Vec<ExprIn<Item>> =
                                Vec::with_capacity(substitutions.len());
                            for substitution in substitutions {
                                holes.push(self.tree(&substitution.tree())?);
                            }
                            ExprIn::Template {
                                quasis: template.quasis(),
                                substitutions: holes,
                                span,
                            }
                        }
                    },
                    AtomKind::This => ExprIn::This { span },
                    // `super` — `super.read()` / `super(...)`. AIM's `Super` node stores only
                    // its span, and the façade classifies the atom as `AtomKind::Super`, so
                    // every field is answered. Refusing it here is what kept the 2630
                    // constructors whose bodies call `super(...)` outside the slice.
                    AtomKind::Super => ExprIn::Super { span },
                    // `$$x` — `dollar_binding_expression = dollar_dollar _ primary_expression`
                    // (`grammar/typescript.abnf:1357`). The façade classifies the atom as
                    // `AtomKind::DollarBinding` and the atom's range covers the whole head
                    // (`$$this`: measured `DOLLAR_BINDING_EXPRESSION@44..50` for
                    // `TextInput({ text: $$this.text })`), which is exactly the identifier name
                    // the `oxc` base reads for the same bytes (`oxc` lexes `$` as an identifier
                    // character). Refusing it here is what kept the 4 two-way-binding construct
                    // parameters outside the slice (`RECORDED_DOLLAR_BINDING_DROPS`).
                    AtomKind::DollarBinding => ExprIn::DollarBinding { span },
                    AtomKind::Parenthesized => {
                        // `parenthesized_expression = l_paren ( expression / sequence_expression )
                        // r_paren`: the facade answers the two spellings through two handles.
                        // A single expression is one operand; a comma sequence is
                        // `Sequence{ expressions, span }` under the same parens — the shape
                        // production builds from `oxc`'s `ParenthesizedExpression {
                        // expression: SequenceExpression }`.
                        let inner = match atom.parenthesized() {
                            Some(inner) => self.tree(&inner.tree())?,
                            None => {
                                let sequence = atom.parenthesized_sequence()?;
                                let expressions = sequence.expressions()?;
                                let mut lowered: Vec<ExprIn<Item>> =
                                    Vec::with_capacity(expressions.len());
                                for expression in expressions {
                                    lowered.push(self.tree(&expression.tree())?);
                                }
                                ExprIn::Sequence {
                                    expressions: lowered,
                                    span: span_of(sequence.span()),
                                }
                            }
                        };
                        ExprIn::Parenthesized {
                            expression: Box::new(inner),
                            span,
                        }
                    }
                    // A bare `yield` with no operand is the one operand-less leaf AIM models as
                    // an operator node; the operand-bearing form arrives as `ExprTree::Prefix`.
                    AtomKind::Yield => ExprIn::Yield {
                        argument: None,
                        delegate: false,
                        span,
                    },
                    // `new C<T>(a, b)`: `Atom::new_parts()` answers the callee (as an `Atom`,
                    // so it is classified again rather than re-read), the written type
                    // arguments and the arguments **with spreads in the list** — which
                    // `Expr::call_arguments` cannot do.
                    //
                    // Two shapes are outside the slice (`ExprIn::New`): a spread argument (AIM's
                    // `arguments` is `Vec<Expression>`, so production panics on `new C(...xs)`)
                    // and a callee that is not an identifier, `this` or a parenthesised operand
                    // (a member chain, `new a.b.C()`, answers no `AtomKind`).
                    AtomKind::New => {
                        let parts = atom.new_parts()?;
                        // G24: the callee is a `primary_expression` **plus** the rule's own
                        // member / subscript loop, so it can be a member chain
                        // (`new a.b.C()`). [`NewParts::callee_chain`] folds the two back into
                        // the tree the expression layer builds; the head is checked to be one
                        // of the three leaf shapes the `oxc` base accepts, so a construction
                        // whose callee is a literal / array / arrow stays refused on both.
                        let head = parts.callee()?;
                        if !matches!(
                            head.kind()?,
                            AtomKind::Identifier | AtomKind::This | AtomKind::Parenthesized
                        ) {
                            return None;
                        }
                        let callee = self.tree(&parts.callee_chain()?)?;
                        let arguments = self.arguments_in(parts.arguments())?;
                        ExprIn::New {
                            callee: Box::new(callee),
                            type_arguments: parts
                                .type_arguments()
                                .iter()
                                .map(|ty| span_of(ty.span()))
                                .collect(),
                            arguments,
                            span,
                        }
                    }
                    // `[1, ...xs]`: `Atom::array_elements()` answers the three element kinds,
                    // elisions included (`[a, , b]` is one empty slot between two commas).
                    AtomKind::Array => {
                        let mut elements: Vec<ArrayElementIn<Item>> = Vec::new();
                        for element in atom.array_elements() {
                            match element {
                                ArrayElement::Expression(expression) => {
                                    elements.push(ArrayElementIn::Expression(Box::new(
                                        self.tree(&expression.tree())?,
                                    )))
                                }
                                ArrayElement::Spread(spread) => {
                                    elements.push(ArrayElementIn::Spread {
                                        argument: Box::new(self.tree(&spread.argument()?.tree())?),
                                        span: span_of(spread.span()),
                                    })
                                }
                                // The empty slot is outside the slice on both bases: AIM stores
                                // the comma's span (production lowers `oxc`'s `elision.span`,
                                // which is `cur_token().span()` at
                                // `oxc_parser-0.75.1/src/js/expression.rs:449`), while
                                // `ArrayElement::Elision` answers the **gap between the two
                                // commas** — measured on `[1, , 3]`: `13..14` here against
                                // `14..15` from `oxc`.
                                ArrayElement::Elision(_) => return None,
                            }
                        }
                        ExprIn::Array { elements, span }
                    }
                    // `{ a: 1, ...rest }`: the entries come from `Atom::object_entries()`, one
                    // per property, each with its own `kind()` / `key()` / `key_text()` /
                    // `computed()` / `value()`. Two entry shapes stay outside the slice, and
                    // each one is a facade answer that differs from the AIM field rather than a
                    // field this file declined to read (`ExprIn::Object`):
                    //
                    // * a **method** / `get` / `set` — `value()` answers `None`, its body being
                    //   the signature-and-body family;
                    // * a **shorthand** — `{ a }` writes no value expression, so `value()`
                    //   answers `None` while AIM stores the `a: a` pair.
                    //
                    // A **string key** used to be a third: AIM stores the key's source
                    // spelling (`'a'`, quotes included, which is what production slices), and
                    // `ObjectKey::String` answers the **cooked** value. `ObjectEntry::key_text()`
                    // is the façade answer to the same question, so the pair is admitted with
                    // the quoted spelling rather than refused.
                    AtomKind::Object => {
                        let mut entries: Vec<ObjectEntryIn<Item>> = Vec::new();
                        for entry in atom.object_entries() {
                            match entry.kind() {
                                ObjectEntryKind::Pair => {
                                    // The key **as AIM stores it** — the source spelling, so a
                                    // string key keeps its quotes (`{ "id": 125832654 }` →
                                    // `"id"`, exactly the bytes production slices off the key's
                                    // own range) and a computed key is the expression without its
                                    // brackets.
                                    let value = entry.value()?;
                                    let value_tree = value.tree();
                                    // `{ m: function () {} }`: production marks an `Init` pair
                                    // whose value is a function expression as a method, so the
                                    // neutral entry carries the same bit.
                                    let method = matches!(
                                        value_tree.atom().and_then(|atom| atom.kind()),
                                        Some(AtomKind::FunctionExpression)
                                    );
                                    entries.push(ObjectEntryIn::Pair {
                                        key: entry.key_text()?,
                                        computed: entry.computed(),
                                        value: Box::new(self.tree(&value_tree)?),
                                        method,
                                        span: span_of(entry.span()),
                                    });
                                }
                                ObjectEntryKind::Spread => {
                                    entries.push(ObjectEntryIn::Spread {
                                        value: Box::new(self.tree(&entry.value()?.tree())?),
                                        span: span_of(entry.span()),
                                    });
                                }
                                // `{ a }` — the key token is the value identifier too.
                                ObjectEntryKind::Shorthand => {
                                    entries.push(ObjectEntryIn::Shorthand {
                                        key: entry.key_text()?,
                                        key_span: span_of(entry.key_span()?),
                                        span: span_of(entry.span()),
                                    })
                                }
                                // `{ m() {} }` / `{ get a() {} }` — the value is a function
                                // body, which `FunctionParts` answers field for field; the
                                // property kind comes from the entry's own accessor answer.
                                ObjectEntryKind::Method => {
                                    let parts = entry.function_parts()?;
                                    let kind = match entry.accessor() {
                                        Some(AccessorKind::Get) => PropertyKindIn::Get,
                                        Some(AccessorKind::Set) => PropertyKindIn::Set,
                                        None => PropertyKindIn::Init,
                                    };
                                    let return_type = match parts.return_type() {
                                        Some(ty) => Some(TypeAnnIn {
                                            span: span_of(parts.return_type_span()?),
                                            type_span: span_of(ty.span()),
                                            facts: type_facts_of_ty(&ty),
                                        }),
                                        None => None,
                                    };
                                    entries.push(ObjectEntryIn::Method {
                                        key: entry.key_text()?,
                                        computed: entry.computed(),
                                        kind,
                                        params: self.declaration_parameters(parts.parameters())?,
                                        return_type,
                                        body: self.block_in(&parts.body()?)?,
                                        is_async: parts.is_async(),
                                        is_generator: parts.is_generator(),
                                        function_span: span_of(parts.method_span()?),
                                        span: span_of(entry.span()),
                                    });
                                }
                            }
                        }
                        ExprIn::Object { entries, span }
                    }
                    // `x => x + 1` / `(a: T, b) => a` / `x => { … }`: the payload comes from
                    // `Atom::arrow_parts()` — parameters one by one (`params()`, both the
                    // parameter-list and the bare `x =>` spelling), `is_async()`, and the body
                    // (`body()`, which tells the expression spelling from the block one).
                    //
                    // One shape stays outside the slice, and it is a facade answer that does
                    // not exist rather than a field this file declined to read: a
                    // **destructuring parameter** — `ArrowParam::name()` answers `None` and
                    // `Parameter.binding` would be a pattern. It is refused on the `oxc` base
                    // too (`ExprIn::Arrow`). The **written return type** (`(a): number => a`)
                    // is inside since `ArrowParts::return_type_span()` joined `return_type()`
                    // (the `: T` range against the `T`). The block body
                    // is **inside** the slice since the G22/G27 batch: the grammar reads
                    // `() => {}` as a `STATEMENT_BLOCK` (G22), and `BlockStatement::span()` /
                    // `directives()` answer the two fields `aim::Block` stores (G27, the two
                    // accessors `SYNTAX-REST` §1 added).
                    AtomKind::ArrowFunction => {
                        let parts = atom.arrow_parts()?;
                        // `(a): number => a` — the written return annotation, from the two
                        // façade answers that describe it: `return_type()` is the `T` (AIM's
                        // `raw`), `return_type_span()` the `: T` range (AIM's `span`). The bare
                        // `x =>` spelling has neither.
                        let return_type = match parts.return_type() {
                            Some(ty) => Some(TypeAnnIn {
                                span: span_of(parts.return_type_span()?),
                                type_span: span_of(ty.span()),
                                facts: type_facts_of_ty(&ty),
                            }),
                            None => None,
                        };
                        // The two body spellings. `kind()` said this is an arrow; the
                        // grammar said whether the body is an `expression` or a
                        // `STATEMENT_BLOCK`, and `body()` answers exactly that — never a
                        // spelling test.
                        let body = match parts.body()? {
                            ArrowBody::Expression(expression) => {
                                ArrowBodyIn::Expression(Box::new(self.tree(&expression.tree())?))
                            }
                            // The same neutral block a declaration's body uses: statements
                            // with the directive prologue dropped, the prologue as its
                            // **spelling** (`Directive::raw()`, which is what `oxc`'s
                            // `Directive.directive` holds and what production stores), and the
                            // body's own range (`BlockStatement::span()`).
                            ArrowBody::Block(block) => ArrowBodyIn::Block(self.block_in(&block)?),
                        };
                        let mut params: Vec<ParamIn<Item>> = Vec::new();
                        for parameter in parts.params() {
                            // `ArrowParam::binding` answers both spellings — the bare
                            // `x =>` name and a parameter-list pattern (`({ a }) => …`).
                            let binding = self
                                .binding_in(&parameter.binding()?, &mut |expression| {
                                    self.expression(expression.clone())
                                })?;
                            let type_annotation = match parameter.type_annotation() {
                                Some(ty) => Some(TypeAnnIn {
                                    span: span_of(parameter.parameter()?.type_annotation_span()?),
                                    type_span: span_of(ty.span()),
                                    facts: type_facts_of_ty(&ty),
                                }),
                                None => None,
                            };
                            let default = match parameter
                                .parameter()
                                .and_then(|parameter| parameter.default_value())
                            {
                                Some(default) => Some(Box::new(self.tree(&default.tree())?)),
                                None => None,
                            };
                            // An arrow parameter can write the same three modifiers in the
                            // grammar (`_parameter_name` is shared); `ArrowParam::parameter()`
                            // is the node that answers them, and the bare `x =>` spelling has
                            // no parameter node and writes none.
                            let modifiers = parameter.parameter();
                            params.push(ParamIn {
                                binding,
                                type_annotation,
                                default,
                                rest: parameter.is_rest(),
                                optional: parameter.is_optional(),
                                accessibility: modifiers
                                    .as_ref()
                                    .and_then(|parameter| parameter.accessibility())
                                    .map(access_in),
                                readonly: modifiers
                                    .as_ref()
                                    .is_some_and(|parameter| parameter.is_readonly()),
                                is_override: modifiers
                                    .as_ref()
                                    .is_some_and(|parameter| parameter.is_override()),
                                span: span_of(parameter.span()),
                            });
                        }
                        ExprIn::Arrow {
                            params,
                            return_type,
                            body,
                            is_async: parts.is_async(),
                            span,
                        }
                    }
                    // `import('m')` — the grammar's own `import_expression` rule; the
                    // arguments are the facade's `Argument` list (spreads kept apart). AIM
                    // stores the source plus the optional second argument, so a spread or a
                    // third argument has no AIM shape and stays outside.
                    AtomKind::ImportExpression => {
                        let parts = atom.import_parts()?;
                        let arguments = self.arguments_in(parts.arguments())?;
                        let mut arguments = arguments.into_iter();
                        let source = arguments.next()?;
                        let options = arguments.next().map(Box::new);
                        if arguments.next().is_some() {
                            return None;
                        }
                        ExprIn::Import {
                            source: Box::new(source),
                            options,
                            span,
                        }
                    }
                    // `new.target` / `import.meta`: the raw spelling is the node's own text,
                    // which is what production builds from the two names.
                    AtomKind::MetaProperty => ExprIn::MetaProperty {
                        raw: atom.meta_property_text()?,
                        span,
                    },
                    // `function () {}` / `function* () {}`: the payload is the four answers
                    // `FunctionParts` gives (name, parameters, return annotation, body block)
                    // plus the two flags.
                    AtomKind::FunctionExpression | AtomKind::GeneratorFunction => {
                        let parts = atom.function_parts()?;
                        let body = self.block_in(&parts.body()?)?;
                        let return_type = match parts.return_type() {
                            Some(ty) => Some(TypeAnnIn {
                                span: span_of(parts.return_type_span()?),
                                type_span: span_of(ty.span()),
                                facts: type_facts_of_ty(&ty),
                            }),
                            None => None,
                        };
                        ExprIn::Function {
                            name: parts.name(),
                            params: self.declaration_parameters(parts.parameters())?,
                            return_type,
                            body,
                            is_async: parts.is_async(),
                            is_generator: parts.is_generator(),
                            span,
                        }
                    }
                    // `class { … }` / `class C { … }` in expression position — AIM's
                    // `ClassExpression`, whose payload is the same [`ClassIn`] a class
                    // declaration builds. `Atom::class_item()` answers the `CLASS` node as an
                    // `Item`, so `Item`'s own head / member / decorator accessors answer it.
                    AtomKind::ClassExpression => {
                        let item = atom.class_item()?;
                        let decorators: Vec<Decorator> = item.decorators().collect();
                        ExprIn::Class {
                            class: Box::new(self.class_in(&item, false, decorators)?),
                            span,
                        }
                    }
                    // The remaining atoms (`InternalModule`, and an operand the grammar could
                    // not class): AIM has no node for them, so both bases refuse.
                    _ => return None,
                }
            }
            ExprTree::Prefix(prefix) => {
                let operator = prefix.operator();
                let argument = Box::new(self.tree(prefix.operand())?);
                // AIM's `Unary` / `Await` / `Yield` span is the operator's first byte through
                // the operand's last byte (`oxc`'s `unary.span`), and **not** `ExprTree::span()`
                // for this shape: the grammar's `unary_expression` holds the whole inner
                // `EXPRESSION`, so its node absorbs a binary tail the façade's tree reader
                // lifts back out — `typeof a === b` is
                // `UNARY_EXPRESSION@_ > TYPEOF_KW EXPRESSION > PRIMARY_EXPRESSION _EXPR_TAIL >
                // BINARY_EXPRESSION`, and that node's content span therefore runs to `b`
                // (measured: `fixtures/arkts-no-is` answered 226..251 for a `typeof value`
                // that `oxc` reports as 226..238). The extent is composed from the two facade
                // answers that do describe it — the prefix node's start and the operand's own
                // span — which is a **position**, the same kind of derivation
                // `Declarator::name`'s range already is.
                let span = AimSpan::new(
                    prefix.node().start() as u32,
                    prefix.operand().span().1 as u32,
                );
                match operator {
                    PrefixOp::Not
                    | PrefixOp::BitNot
                    | PrefixOp::Neg
                    | PrefixOp::Pos
                    | PrefixOp::TypeOf
                    | PrefixOp::Void
                    | PrefixOp::Delete => ExprIn::Unary {
                        operator: operator.symbol(),
                        argument,
                        span,
                    },
                    PrefixOp::Await => ExprIn::Await { argument, span },
                    PrefixOp::Yield => ExprIn::Yield {
                        argument: Some(argument),
                        delegate: false,
                        span,
                    },
                    PrefixOp::YieldStar => ExprIn::Yield {
                        argument: Some(argument),
                        delegate: true,
                        span,
                    },
                    // `<T>expr`: `aim::TsTypeAssertion` stores the asserted type, and
                    // `PrefixExpression::type_assertion_span()` answers it from the
                    // `TYPE_ARGUMENTS` the rule writes (`type_assertion = type_arguments _
                    // expression`) — the same range production's `type_from_span` stores.
                    PrefixOp::TypeAssertion => ExprIn::TypeAssertion {
                        expression: argument,
                        type_span: span_of(prefix.type_assertion_span()?),
                        span,
                    },
                }
            }
            ExprTree::Suffix(suffix) => {
                // `a?.b` / `t?.[k]` / `a?.b()`: the typed tree answers the step with an
                // "optional" flag (`SuffixExpression::is_optional_chain`, and the semantic
                // `is_optional_call` for the call half), while `oxc` wraps the whole thing in
                // one `ChainExpression` whose outermost `ChainElement` holds the next element
                // down. The two views are the same nesting: each step's `base` **is** the next
                // element down, so the flat chain folds back into `aim::ChainExpression` by
                // wrapping the outermost step, and only that step — `chain_root` says which
                // frame that is. `aim::ChainExpression.expression` is the outermost element
                // with the step's own `optional` flag preserved on the element that wrote `?.`,
                // exactly what `aim::frontend`'s `lower_chain_element` builds.
                // `base` is the next step down (or the atom at the bottom), and every
                // frame entered this way is an **inner** frame: only the outermost one owns
                // the chain wrapper.
                let base = Box::new(self.tree_inner(suffix.base(), false)?);
                let built = match suffix.operator() {
                    // `f(a, ...rest)` / `` tag`x${y}` `` — the two `call_expression`
                    // alternatives, which `SuffixExpression::call_form()` tells apart (an
                    // `ARGUMENTS` child against a `TEMPLATE_STRING` child; `SYNTAX-CALL.md`
                    // §3). Both used to be one "call with no payload".
                    SuffixOp::Call => match suffix.call_form() {
                        Some(CallForm::Arguments) => {
                            let mut arguments: Vec<ArgumentIn<Item>> = Vec::new();
                            for argument in suffix.arguments() {
                                match argument {
                                    Argument::Expression(expression) => {
                                        arguments.push(ArgumentIn::Expression(Box::new(
                                            self.tree(&expression.tree())?,
                                        )))
                                    }
                                    Argument::Spread(spread) => {
                                        arguments.push(ArgumentIn::Spread {
                                            argument: Box::new(
                                                self.tree(&spread.argument()?.tree())?,
                                            ),
                                            span: span_of(spread.span()),
                                        })
                                    }
                                }
                            }
                            ExprIn::Call {
                                callee: base,
                                arguments,
                                // `f<T>(x)`: the grammar puts `TYPE_ARGUMENTS` **inside**
                                // `CALL_EXPRESSION` (`typescript.abnf:658`), so the flat chain
                                // folded the instantiation into this step and
                                // `type_arguments()` is where it became visible again. AIM
                                // stores each written type as its own range
                                // (`type_from_span`: `raw` = `source[range]`, `span` = range).
                                type_arguments: suffix
                                    .type_arguments()
                                    .iter()
                                    .map(|ty| span_of(ty.span()))
                                    .collect(),
                                // The call's **own** `?.` (`f?.()`), which the grammar cannot
                                // spell yet; an optional chain is refused above, symmetrically
                                // with `oxc`'s `ChainExpression`.
                                optional: suffix.is_optional_chain(),
                                span,
                            }
                        }
                        Some(CallForm::TaggedTemplate) => {
                            let template = suffix.tagged_template()?;
                            let quasis = template.quasis();
                            let substitutions =
                                template.substitutions().into_iter().collect::<Vec<_>>();
                            // A hole the grammar read as a comma sequence has no expression,
                            // so the aligned fragment list would be longer than the hole list
                            // and AIM's `quasis.len() == expressions.len() + 1` would not
                            // hold. Outside the slice rather than a shortened template.
                            if template.substitution_count() != substitutions.len() {
                                return None;
                            }
                            ExprIn::TaggedTemplate {
                                tag: base,
                                quasis,
                                substitutions: substitutions
                                    .into_iter()
                                    .map(|substitution| self.tree(&substitution.tree()))
                                    .collect::<Option<Vec<ExprIn<Item>>>>()?,
                                quasi_span: span_of(template.span()),
                                span,
                            }
                        }
                        None => return None,
                    },
                    // `this.#hidden` — a **private name** member step. `aim` models it as
                    // `Expression::PrivateField` (`private_name` without the `#`), while
                    // `Member::name()` / `SuffixExpression::member_name()` answer the spelling
                    // `#hidden`; the `#` is the one thing neither an index nor a strip can
                    // recover from a shape answer, so the step is refused rather than turned
                    // into a `StaticMember property="#hidden"` (which is what it looks like
                    // until `SuffixExpression::is_private_name()` is asked). `oxc_input` has no
                    // arm for `PrivateFieldExpression`, so both bases refuse together.
                    // `this.#hidden` — AIM's `PrivateField`: the object, the **bare** private
                    // name (`SuffixExpression::private_name()`, the identifier below the
                    // token's `#`) and the step's own `?.`.
                    SuffixOp::Member if suffix.is_private_name() => ExprIn::PrivateField {
                        object: base,
                        private_name: suffix.private_name()?,
                        optional: suffix.is_optional_chain(),
                        span,
                    },
                    SuffixOp::Member => ExprIn::StaticMember {
                        object: base,
                        property: suffix.member_name()?,
                        optional: suffix.is_optional_chain(),
                        span,
                    },
                    SuffixOp::Subscript => ExprIn::ComputedMember {
                        object: base,
                        index: Box::new(self.expression(suffix.subscript_index()?)?),
                        optional: suffix.is_optional_chain(),
                        span,
                    },
                    SuffixOp::NonNull => ExprIn::TsNonNull {
                        expression: base,
                        span,
                    },
                    SuffixOp::Increment | SuffixOp::Decrement => ExprIn::Update {
                        operator: suffix.operator().symbol(),
                        target: base,
                        prefix: false,
                        span,
                    },
                    // `F<T>(…)`: the instantiation's type arguments have no accessor, and a
                    // suffix this table does not know has no AIM shape.
                    SuffixOp::Instantiation | SuffixOp::Other => return None,
                };
                // The chain wrapper belongs to the **outermost** step only: an inner step is
                // already inside the element above it, and wrapping it there would nest a
                // `Chain` where `oxc` has a plain member. `chain_root` is `false` for every
                // frame the fold enters through `suffix.base()`.
                if chain_root && suffix_chain_writes_optional(suffix) {
                    ExprIn::Chain {
                        expression: Box::new(built),
                        span,
                    }
                } else {
                    built
                }
            }
            ExprTree::Binary(binary) => {
                let operator = binary.operator();
                // Compose the extent from the two operands rather than taking the tree's own
                // span: for `x === y ? c : d` the binary's concrete node is the whole
                // `x === y ? c : d` tail's operator segment and absorbs the ternary, so its
                // content span over-runs the right operand (measured on
                // `fixtures/common-vpn-service`: the typed base answered `1492..1553` while
                // `oxc` reports `1492..1530`). This is the same over-absorption the `Prefix`
                // arm records, and the same composition answers it.
                let span = AimSpan::new(
                    binary.left().span().0 as u32,
                    binary.right().span().1 as u32,
                );
                let left = Box::new(self.tree(binary.left())?);
                let right = Box::new(self.tree(binary.right())?);
                // `&&` / `||` / `??` are AIM's `Logical`; every other operator is `Binary`.
                // The split is the operator enum's, not a spelling comparison.
                match operator.text() {
                    "&&" | "||" | "??" => ExprIn::Logical {
                        operator: operator.text(),
                        left,
                        right,
                        span,
                    },
                    text => ExprIn::Binary {
                        operator: text,
                        left,
                        right,
                        span,
                    },
                }
            }
            ExprTree::Assign(assign) => {
                // A destructuring target (`{ a } = x`, `[a] = xs`) is a `BindingPattern` in
                // AIM; `Atom::binding_pattern()` answers it from the same `OBJECT` / `ARRAY`
                // node the atom classifies, so the target is built here and every other
                // target stays an ordinary expression node.
                let target = match assign.left().atom().and_then(|atom| atom.kind()) {
                    Some(AtomKind::Object) | Some(AtomKind::Array) => {
                        let atom = assign.left().atom()?;
                        let pattern = atom.binding_pattern()?;
                        AssignmentTargetIn::Pattern(
                            self.binding_in(&pattern, &mut |expression| {
                                self.expression(expression.clone())
                            })?,
                        )
                    }
                    _ => AssignmentTargetIn::Expression(Box::new(self.tree(assign.left())?)),
                };
                ExprIn::Assignment {
                    target,
                    operator: assign.operator().text(),
                    right: Box::new(self.tree(assign.right())?),
                    span,
                }
            }
            // `as T` / `satisfies T`: `CastExpression::cast_type()` answers the type the cast
            // names and `operator()` which of the two spellings it is — the one payload P3B §4.1
            // G16 counted at 4 statements.
            ExprTree::Cast(cast) => ExprIn::Cast {
                expression: Box::new(self.tree(cast.operand())?),
                type_span: span_of(cast.cast_type()?.span()),
                operator: match cast.operator() {
                    CastOp::As => CastIn::As,
                    CastOp::Satisfies => CastIn::Satisfies,
                },
                span,
            },
            ExprTree::Ternary(ternary) => ExprIn::Conditional {
                test: Box::new(self.tree(ternary.condition())?),
                consequent: Box::new(self.tree(ternary.consequence())?),
                alternate: Box::new(self.tree(ternary.alternative())?),
                span,
            },
        };
        Some(built)
    }
}

impl<'a> TypedInput<'a> {
    /// One `import` statement, through the accessors the façade grew for it.
    ///
    /// Every field AIM's [`aim::ImportDeclaration`] stores is answered directly:
    /// `import_source` (cooked), `import_default` / `import_namespace` / `import_specifiers`
    /// (the three binding kinds), `is_type_only_import` (`import type`), and the attribute
    /// clause — `import_attributes_keyword` (**token kind**: `WITH_KW` / `ASSERT_KW`) plus
    /// `import_attributes` (`key()` / `value()` / `span()`). Before those two accessors the
    /// clause was invisible, which is why all 1136 corpus `import`s were outside the slice
    /// (`ETS2AIM-P3` §3 G5).
    ///
    /// The binding **order** is reconstructed from the grammar, and the reason is recorded
    /// rather than hidden: `import_clause` (`typescript.abnf:219`) is
    /// `_import_default [ , ( namespace_import / named_imports ) ] / namespace_import /
    /// named_imports`, so the default binding can only come first and a namespace binding
    /// can never coexist with a named list. `item.import_specifiers()` answers the named
    /// ones **in source order**, and `import_default` / `import_namespace` answer the other
    /// two. That is a rule of the grammar, not a shape guessed from the tree — and the gate
    /// checks it field by field over every `import` in the corpus.
    fn import(&self, item: &Item) -> Option<ModuleIn<Expr>> {
        // `import x = require('m')` is a *declaration* in `oxc` (`TSImportEqualsDeclaration`),
        // not a module declaration, so this base must stay silent about it for the two bases'
        // boundaries to be symmetric.
        if item.import_equals().is_some() {
            return None;
        }
        let source = item.import_source()?;
        let mut specifiers = Vec::new();
        if let Some(local) = item.import_default() {
            specifiers.push(ImportSpecifierIn::Default { local });
        }
        if let Some(local) = item.import_namespace() {
            specifiers.push(ImportSpecifierIn::Namespace { local });
        }
        for specifier in item.import_specifiers() {
            specifiers.push(ImportSpecifierIn::Named {
                imported: specifier.imported()?,
                local: specifier.local()?,
                // `import { type a }` — the specifier's own spelling, a different fact from the
                // statement's `import type` (`D11-DESIGN.md` §3.3 P6).
                type_only: specifier.is_type_only(),
            });
        }
        let mut attributes = Vec::new();
        for attribute in item.import_attributes() {
            // AIM stores the attribute value's **cooked** string and re-emits the quotes, so a
            // clause whose value is not a string literal (`{ type: someConst }`) answers
            // nothing here and the statement stays outside the slice.
            let value = match attribute.value()?.literal()? {
                LiteralValue::String(text) => text,
                _ => return None,
            };
            attributes.push((attribute.key()?, value, span_of(attribute.span())));
        }
        Some(ModuleIn::Import {
            span: span_of(item.span()),
            specifiers,
            source,
            is_type_only: item.is_type_only_import(),
            attributes,
            // `ImportAttributesKeyword::symbol()` is the spelling AIM stores in
            // `with_keyword`; the *decision* ("is this clause `with` or `assert`") came from
            // the token kind above, not from this string.
            keyword: item
                .import_attributes_keyword()
                .map(|keyword| keyword.symbol().to_string()),
        })
    }
}

/// A façade `Accessibility` as the neutral vocabulary's — the three names are the same
/// three, and the façade reads them from the `ACCESSIBILITY_MODIFIER` node, not from text.
fn access_in(accessibility: crate::syntax::ast::Accessibility) -> AccessIn {
    match accessibility {
        crate::syntax::ast::Accessibility::Public => AccessIn::Public,
        crate::syntax::ast::Accessibility::Protected => AccessIn::Protected,
        crate::syntax::ast::Accessibility::Private => AccessIn::Private,
    }
}

/// A `type` alias from `start` to its last real token.
///
/// `Item::span()` is *not* that range when ASI applies, for the same measured reason as
/// [`declaration_span`]: the declaration node carries a zero-width `_SEMICOLON` marker whose
/// offset sits past the trivia the rule absorbed. One corpus alias shows it —
/// `type LocalAlias = 'a' | 'b'\n` reports `Item::span() = 1238..1266` while `oxc` reports
/// `1238..1264`. The alias's own type answers the exact end (and the `;` token does when the
/// grammar wrote one).
fn type_alias_span(item: &Item, start: usize) -> AimSpan {
    let end = match item.semicolon() {
        Some(semicolon) if semicolon.is_present() => semicolon
            .token()
            .map(|token| u32::from(token.text_range().end())),
        _ => None,
    }
    .or_else(|| item.type_alias_type().map(|ty| ty.span().1 as u32))
    .unwrap_or(item.span().1 as u32);
    AimSpan::new(start as u32, end)
}

/// The declaration's range: its first token, to its `;` when the grammar wrote one, otherwise
/// to the end of its last declarator.
///
/// `Item::span()` cannot answer this one, and the reason is measured rather than suspected: when
/// ASI applies, the declaration node carries a **zero-width `_SEMICOLON` marker whose offset sits
/// past the trivia the rule absorbed**, so `content_span`'s "last non-trivia descendant" is the
/// marker and nothing is trimmed. Two corpus statements show it:
///
/// ```text
/// export const helperConst: number = 2\n// CLASS_COMMENT   → span=(246, 293), Inserted{offset: 293}, last declarator ends 275
/// const TAB_CONTENT_TITLE_FONT_SIZE: number = 16\n…         → span=(3228, 3275), Inserted{offset: 3275}, last declarator ends 3274
/// ```
///
/// `oxc` reports `246..275` and `3228..3274` — the entity without the absorbed trivia. The two
/// answers that *are* exact are the semicolon token (when the grammar wrote one) and
/// `Declarator::span()`; using them keeps this a question of "which span", not a byte scan.
fn declaration_span(item: &Item, declarations: &[Declarator]) -> Option<AimSpan> {
    let start = item.start() as u32;
    let end = match item.semicolon() {
        Some(semicolon) if semicolon.is_present() => {
            u32::from(semicolon.token()?.text_range().end())
        }
        _ => declarations.last()?.span().1 as u32,
    };
    Some(AimSpan::new(start, end))
}

/// The `: T` annotation as the two ranges AIM stores.
///
/// AIM's `TypeAnnotation` holds `{ raw, span }` where `span` covers `: T` and `raw` is `T`
/// alone, so both ranges come from the facade: the annotation node for `span`, the type node
/// for `raw`.
fn annotation_of(declaration: &Declarator) -> Option<TypeAnnIn> {
    let span = span_of(declaration.type_annotation_span()?);
    let ty: Ty = declaration.type_annotation()?;
    Some(TypeAnnIn {
        span,
        type_span: span_of(ty.span()),
        facts: type_facts_of_ty(&ty),
    })
}
