//! Unwrapped statements and declarations — the [`Item`] a caller navigates.
//!
//! `PROGRAM` holds `STATEMENT` nodes; a statement that is a declaration holds
//! exactly one `DECLARATION` node; the declaration holds exactly one node of
//! its own kind. Every one of those three is *transparent* under the rule in
//! the parent module, so [`items_of`] collapses all of them: an `Item` is
//! already a `CLASS_DECLARATION` / `LEXICAL_DECLARATION` / `IMPORT_STATEMENT`,
//! never a `STATEMENT` or a `DECLARATION`.
//!
//! Two wrappers deliberately survive, because they are not shape but meaning:
//!
//! * `EXPORT_STATEMENT` — being exported is a fact about the item
//!   ([`Item::declaration`] reaches the exported declaration),
//! * `AMBIENT_DECLARATION` — `declare` likewise.
//!
//! `TRIVIA` never survives: [`items_of`] walks structural children only.

use rowan::{NodeOrToken, TextSize, TokenAtOffset};

use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};

use super::decl::{
    members_of, type_parameters_of, Declarator, Declarators, Decorator, Decorators, Members,
    Parameters, SuperClass, TypeParameters,
};
use super::expr::{string_body, Expr, LiteralValue};
use super::shape::BlockStatement;
use super::ty::Ty;
use super::ErrorNode;
use super::{
    child_of_kind, children_of_kind, declared_name, structural_children, structural_tokens,
    unwrap_node, Node,
};

/// What an [`Item`] is, at the altitude a consumer cares about.
///
/// Declaration kinds are flattened into this one enum instead of one struct per
/// grammar rule: the facade's job is to answer "what is this and what is inside
/// it", and 20 generated newtypes would just move the same `match` into the
/// caller. The precise generated kind stays available as
/// [`Item::debug_name`] for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Import,
    Export,
    Class,
    Function,
    Interface,
    Enum,
    Namespace,
    TypeAlias,
    /// `let …` / `const …`
    LexicalDeclaration,
    /// `var …`
    VariableDeclaration,
    /// `using x = y();` — TS 5.2 explicit resource management (`USING_DECLARATION`,
    /// `typescript.abnf:1385`). AIM stores this declaration as its own node
    /// (`aim::Declaration::Using`), never as a [`ItemKind::VariableDeclaration`]
    /// carrying a keyword; the binding list is [`Item::declarators`], the same
    /// iterator a `let` answers.
    UsingDeclaration,
    /// `declare …`: an [`Item::declaration`] is nested inside.
    AmbientDeclaration,
    /// `@Dec function f() {}` — `ARKTS_FUNCTION_DECLARATION`, the ArkTS form of a
    /// decorated free function (`typescript.abnf:1304`). A plain
    /// `function f() {}` is [`ItemKind::Function`]; this one is a rule of its own
    /// because the grammar only lets *this* alternative carry decorators.
    ArktsFunction,
    /// `@Component struct Foo {}` — `COMPONENT_DECLARATION` (`:1292`), the
    /// decorated struct that is an ArkUI component.
    Component,
    /// `struct Foo {}` — `STRUCT_DECLARATION` (`:1297`), the undecorated form
    /// (and the anonymous `struct { … }` of rule #34, whose name is `None`).
    Struct,
    /// Any statement that is not a declaration (`if`, `for`, a block, …).
    Statement,
    /// A recovered region (S6): source text the grammar could not place. Its
    /// [`Item::error`] holds the skipped bytes and their range; a consumer that
    /// needs a tree should skip the whole item rather than look inside.
    Error,
}

/// The keyword a name-binding declaration is written with.
///
/// [`ItemKind`] deliberately keeps `let` / `const` together: `LexicalDeclaration`
/// is the *grammar shape* answer that `ItemKind::of_kind` can give from a node
/// kind alone, while `aim::VariableDeclaration` needs the keyword, which only the
/// node carries. `ETS2AIM-TYPED` §5.2 #4 offered either shape — extra `ItemKind`
/// variants or an accessor — and this is the accessor, for one measured reason:
/// the caller keyed on `ItemKind::LexicalDeclaration`
/// (`build/lower/ets2aim/frontend/typed_input.rs:83`) is outside this batch's
/// write domain, and splitting the enum makes that call site fall into its
/// `_ => return None` arm, turning its 539-statement comparison into boundary
/// differences. With the accessor, that gate stays at 0 differ / 0 boundary
/// (`SYNTAX-FACADE-GAPS` §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VarKind {
    /// `var x`
    Var,
    /// `let x`
    Let,
    /// `const x`
    Const,
    /// `using x = y();` — the keyword TS 5.2 explicit resource management writes
    /// (`using_declaration`, `typescript.abnf:1385`).
    ///
    /// There is no `AwaitUsing` variant: this grammar has no `await using` rule, so
    /// the facade can never classify one and `aim::UsingDeclaration.is_await` stays
    /// `false` (the same reason `oxc_input` refuses `AwaitUsing`).
    Using,
}

/// **Which keyword** wrote a `namespace` / `module` declaration — the answer
/// [`ItemKind`] deliberately does not carry.
///
/// All three spellings are module declarations and all three can be named
/// `M` (the name of `module M` is an identifier exactly like the name of
/// `namespace M`), so the *node kind* separates only two of them:
/// `INTERNAL_MODULE` is `namespace_kw !_idc _ _module` and `MODULE` is
/// `module_kw !_idc _ _module` (`typescript.abnf:933` / `:935`). The third,
/// `declare global { … }`, is not a module declaration node at all — the grammar
/// writes it as one alternative of `ambient_declaration = declare_kw !_idc _
/// ( declaration / global_kw !_idc _ statement_block / module_kw … )`
/// (`:928`) — so it can only be recognised by the `GLOBAL_KW` token.
///
/// `aim::NamespaceDeclaration.kind` is exactly this three-way answer (it is
/// `oxc`'s `TSModuleDeclarationKind`); `ETS2AIM-SHAPES` §4.2 measured that the
/// facade answered `ItemKind::Namespace` for all three and could not be asked
/// which one, which cost the whole namespace family (59 declarations).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NamespaceKind {
    /// `namespace N { … }` — `INTERNAL_MODULE`.
    Namespace,
    /// `module M { … }` / `module "m" { … }` — `MODULE`.
    Module,
    /// `declare global { … }` — the `global_kw` alternative of
    /// `ambient_declaration`.
    Global,
}

/// One top-level (or block-level) statement, with the `STATEMENT > DECLARATION`
/// layers already gone.
#[derive(Debug, Clone)]
pub struct Item {
    node: SyntaxNode,
}

impl Item {
    pub(crate) fn new(node: SyntaxNode) -> Item {
        Item { node }
    }

    /// The precise generated kind, for diagnostics (`LEXICAL_DECLARATION`).
    pub fn debug_name(&self) -> String {
        super::kind_name(self.node.kind())
    }

    /// The L0 node behind the item, for the L2 query layer: a label table has to
    /// name the statement rule, and naming it through `debug_name` would be a
    /// string-shaped structure decision (`TYPED-AST-DESIGN` §1.5).
    pub(crate) fn raw_node(&self) -> &SyntaxNode {
        &self.node
    }

    pub fn text(&self) -> String {
        // The bytes of `span()`, not the node's raw text: `self.node.text()`
        // includes the trivia a rule absorbed, and `span()` does not
        // (`super::content_text`'s docs have the measurement).
        super::content_text(&self.node)
    }

    /// The item's **content** byte range: from its first token to the end of its
    /// last non-trivia token. Trailing trivia is trimmed because the grammar lets
    /// a rule absorb it (an export form can swallow a whole comment line — the
    /// measurement is `ETS2AIM-TYPED` §4.2), while whitespace is never part of
    /// the entity. `Item::text()` is the bytes of this same range — both go
    /// through `super::content_span` / `super::content_text`, so they cannot
    /// drift apart.
    ///
    /// **D10d fix.** Until this batch the trim never happened: `content_span`
    /// took a `max` over `node.descendants_with_tokens()`, which yields the node
    /// itself first, so the answer was always the raw range. On an ASI statement
    /// with trailing trivia that range runs past the entity — `export const
    /// helperConst: number = 2\n// CLASS_COMMENT` answered `(246, 293)` where
    /// `oxc` answers `246..275`, and `type LocalAlias = 'a' | 'b'\n` answered
    /// `1238..1266` where `oxc` answers `1238..1264`. Both are now the trimmed
    /// range; `ast::tests::an_asi_statement_span_stops_at_its_last_token` pins
    /// them.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(&self.node)
    }

    /// The byte offset of the item's first token: the same relation to
    /// [`Item::span`] that [`super::decl::Decorator::start`] has to
    /// [`super::decl::Decorator::span`].
    pub fn start(&self) -> usize {
        u32::from(self.node.text_range().start()) as usize
    }

    /// The semantic category ([`ItemKind`]).
    pub fn kind(&self) -> ItemKind {
        // A node that is not a statement at all still answers `Statement` here:
        // `Item` is only ever built around a `STATEMENT` (or a node already
        // unwrapped out of one), and the L2 layer asks `ItemKind::of_kind` when
        // it needs "is this a declaration" instead.
        ItemKind::of_kind(self.node.kind()).unwrap_or(ItemKind::Statement)
    }

    /// The declaration carried by an `export …` or `declare …` item, unwrapped
    /// in turn. One call, whatever the nesting.
    pub fn declaration(&self) -> Option<Item> {
        match self.node.kind() {
            SyntaxKind::EXPORT_STATEMENT | SyntaxKind::AMBIENT_DECLARATION => {
                child_of_kind(&self.node, &[SyntaxKind::DECLARATION])
                    .map(|inner| Item::new(unwrap_node(&inner)))
            }
            _ => None,
        }
    }

    /// The keyword this item declares a variable with: `Var` / `Let` / `Const`,
    /// read off the declaration node's own token. `None` for every item that does
    /// not declare variables.
    ///
    /// The keyword is a **token kind** comparison (`LET_KW` / `CONST_KW`), never a
    /// text prefix: `let` vs `const` is a fact the grammar records, and
    /// `typed_input`'s `starts_with("let")` is one of the four fallbacks this
    /// accessor replaces (`ETS2AIM-TYPED` §5.2 #4).
    ///
    /// Looks through `export` / `declare`, so `export const d = 4` answers
    /// `Some(Const)`.
    pub fn variable_kind(&self) -> Option<VarKind> {
        let node = self.declaration_node();
        match node.kind() {
            SyntaxKind::VARIABLE_DECLARATION => Some(VarKind::Var),
            // `using x = y();` — the rule writes `using` as its own keyword
            // (`USING_DECLARATION`, `typescript.abnf:1385`). AIM still keeps `using`
            // out of `aim::VariableDeclaration` (it has `Declaration::Using`), so a
            // consumer that asks this accessor reads [`Item::kind`] first before
            // choosing the node shape; `typed_input`'s `declaration_of` does.
            SyntaxKind::USING_DECLARATION => Some(VarKind::Using),
            // `lexical_declaration = ( let_kw / const_kw ) …`: the keyword is a
            // direct token of the declaration node.
            SyntaxKind::LEXICAL_DECLARATION => {
                structural_tokens(&node).find_map(|token| match token.kind() {
                    SyntaxKind::LET_KW => Some(VarKind::Let),
                    SyntaxKind::CONST_KW => Some(VarKind::Const),
                    _ => None,
                })
            }
            _ => None,
        }
    }

    /// The variable declarators of a `let` / `const` / `var` / `using` item;
    /// empty for everything else.
    ///
    /// A `using` declaration's binding list needs no reader of its own:
    /// `using_declaration` reuses `variable_declarator` (`typescript.abnf:1385`), so
    /// the declarator children this walks are the same shape a `let` answers.
    pub fn declarators(&self) -> Declarators {
        Declarators::from_owner(&self.node)
    }

    /// The first declarator — [`Item::declarators`]`().next()`, spelled once.
    pub fn declarator(&self) -> Option<Declarator> {
        self.declarators().next()
    }

    /// The declared name: the variable name for a `let`, the class/function/
    /// interface name for a declaration, the inner name for `export`.
    ///
    /// For a `namespace` / `module` declaration the answer is the name the rule
    /// writes in its name position: the identifier for `namespace N`, the
    /// **string body** for `module "m"` (`m`, no quotes — `aim`'s
    /// `NamespaceDeclaration.name` stores the bare name and
    /// [`Item::namespace_name_is_string`] the quoting), and the leftmost name for
    /// a dotted path (`A` for `A.B.C`; the whole path is
    /// [`Item::namespace_path`]). Answering `None` for the string spelling was
    /// the recorded limitation `SYNTAX-REST` §7 #2 and is what `SYNTAX-G34` §2
    /// removed: `declared_name` only reads `IDENTIFIER` / `TYPE_IDENTIFIER`
    /// tokens, and a string name is a `STRING` node.
    pub fn name(&self) -> Option<String> {
        match self.kind() {
            ItemKind::LexicalDeclaration
            | ItemKind::VariableDeclaration
            | ItemKind::UsingDeclaration => {
                self.declarator().and_then(|declarator| declarator.name())
            }
            ItemKind::Export | ItemKind::AmbientDeclaration => {
                self.declaration().and_then(|inner| inner.name())
            }
            ItemKind::Namespace => self.namespace_name(),
            _ => declared_name(&self.node),
        }
    }

    /// `true` for a recovered region — the grammar could not place this text,
    /// and no semantic reading of it exists.
    pub fn is_error(&self) -> bool {
        self.node.kind() == SyntaxKind::ERROR_STATEMENT
    }

    /// The recovered region, when this item is one. `None` for every item the
    /// grammar actually parsed.
    ///
    /// S6's recovery keeps the source bytes, so `error.text()` is exactly the
    /// text that was skipped and `error.range()` points at it.
    pub fn error(&self) -> Option<ErrorNode> {
        if self.is_error() {
            Some(ErrorNode::from_node(&self.node))
        } else {
            None
        }
    }

    /// The right-hand side of `type X = …` as a [`Ty`].
    pub fn type_alias_type(&self) -> Option<Ty> {
        match self.kind() {
            ItemKind::TypeAlias => {
                child_of_kind(&self.node, &[SyntaxKind::TYPE]).and_then(|node| Ty::new(&node))
            }
            ItemKind::Export | ItemKind::AmbientDeclaration => {
                self.declaration().and_then(|inner| inner.type_alias_type())
            }
            _ => None,
        }
    }

    /// Class / component / struct / interface / enum / object members; empty for
    /// everything else.
    pub fn members(&self) -> Members {
        // Through the `export` / `declare` wrapper: `export class C { … }` is a
        // class with members, not an export with none.
        members_of(&self.declaration_node())
    }

    /// The statements of the body: a bare block, a function's block, the
    /// consequent of an `if` / `for` / `while` (which the grammar wraps in one
    /// more `STATEMENT`, so the lookup has to look through it), or a
    /// `namespace` / `module` body (which lives one level down, inside
    /// `_MODULE` — see [`block_of`]).
    ///
    /// A namespace body answers here **too** (`ETS2AIM-P3C` §5 G7): the block is
    /// the same rule and the same payload as a function body, so a second
    /// accessor for it would be a second truth about `statement_block`.
    /// [`Item::has_block_body`] is its companion, for the same reason
    /// [`Member::has_block_body`] exists.
    pub fn block_items(&self) -> Items {
        if let Some(body) = block_of(&self.node) {
            return items_of(&body);
        }
        if let Some(inner) = self.declaration() {
            return inner.block_items();
        }
        Items::empty()
    }

    /// `true` when this item's body **is a block** — a bare `{ … }`, a function
    /// body, or a `namespace` / `module` body.
    ///
    /// The companion [`Item::block_items`] answers zero statements both for an
    /// item with no block and for one with an empty one (`namespace Empty {}` vs
    /// a declaration that writes no block at all), so a consumer that has to emit
    /// a `aim::Block` must ask this. Same pairing as
    /// [`Member::block_items`] / [`Member::has_block_body`], which
    /// `ETS2AIM-P3` §3 G2 measured for members.
    pub fn has_block_body(&self) -> bool {
        block_of(&self.declaration_node()).is_some()
    }

    /// **The body itself**, as a [`BlockStatement`] — the handle
    /// [`Item::block_items`] and [`Item::has_block_body`] are two halves of.
    ///
    /// `Some` for the same four spellings those two accept: a bare `{ … }`
    /// statement, a function / method / accessor body, a `namespace` / `module`
    /// body (one level down inside `_MODULE`), and the `declare global { … }`
    /// block; `None` for a declaration that writes no block (`declare function
    /// f(): void;`, `class C {}`, an `interface`).
    ///
    /// **This is the accessor `ETS2AIM-SHAPES` §4.1 G34 measured as missing.**
    /// A consumer rebuilding `aim::Block` needs `aim::Block.span` (production:
    /// `FunctionBody.span`) and `aim::Block.directives` (production:
    /// `FunctionBody.directives`, the **spelling** — [`Directive::raw`]), and the
    /// facade handed out neither: `block_items()` answers statements,
    /// `has_block_body()` answers yes/no, and the only two doors to a
    /// `BlockStatement` (`statement_shape()`'s `StatementShape::Block`,
    /// `ArrowParts::body()`'s `ArrowBody::Block`) serve statements and arrows.
    /// The answer is the same `STATEMENT_BLOCK` node [`block_of`] finds, so this
    /// accessor cannot disagree with the other two: they walk one function.
    pub fn block_body(&self) -> Option<BlockStatement> {
        block_of(&self.declaration_node()).map(BlockStatement::new)
    }
}

// ------------------------------------------------------ namespace declarations

impl Item {
    /// Which keyword wrote this `namespace` / `module` declaration, as a
    /// [`NamespaceKind`]; `None` for every other item.
    ///
    /// Looks through the `export` / `declare` wrappers
    /// ([`Item::declaration_node`]), so `declare module "m" { … }` answers
    /// `Module` and `declare namespace D { … }` answers `Namespace` about the
    /// declaration rather than about the wrapper. `declare global { … }` is the
    /// one spelling with **no declaration node**: it is the `global_kw`
    /// alternative of `ambient_declaration` (`typescript.abnf:928`), so the
    /// answer is read off that token — the same bit `oxc` reports as
    /// `TSModuleDeclarationKind::Global`.
    pub fn namespace_kind(&self) -> Option<NamespaceKind> {
        let node = self.declaration_node();
        match node.kind() {
            SyntaxKind::MODULE => Some(NamespaceKind::Module),
            SyntaxKind::INTERNAL_MODULE => Some(NamespaceKind::Namespace),
            SyntaxKind::AMBIENT_DECLARATION => structural_tokens(&node)
                .any(|token| token.kind() == SyntaxKind::GLOBAL_KW)
                .then_some(NamespaceKind::Global),
            _ => None,
        }
    }

    /// The **whole name** the declaration writes: `A` for `namespace A`, `A.B.C`
    /// for `namespace A.B.C`, the bare string for `module "m"`, and `global` for
    /// `declare global { … }`; `None` for every other item.
    ///
    /// This is the second half of the name answer: [`Item::name`] is the same
    /// accessor every other declaration family has and answers the **leftmost**
    /// name of a path (`A`), because that is what `declared_name` answers for
    /// `class` / `function` / `interface` too and what
    /// `a_dotted_namespace_is_one_declaration_with_its_body` pins. The grammar
    /// spells a path as `nested_identifier = identifier *( _ ( dot _
    /// property_identifier ) )` (`typescript.abnf:585`) — one node holding the
    /// dots — so the joined spelling is the tokens of that node, and answering it
    /// here keeps `name()`'s contract for all five families intact.
    ///
    /// `global` is the keyword's own spelling: the grammar has no name token for
    /// that spelling, and `oxc` reports the keyword text as the declaration's
    /// `id` (`TSModuleDeclarationName::Identifier("global")`), which is what
    /// `aim::NamespaceDeclaration.name` holds.
    pub fn namespace_path(&self) -> Option<String> {
        if let Some(module) = module_of(&self.declaration_node()) {
            return namespace_path_of(&module);
        }
        (self.namespace_kind() == Some(NamespaceKind::Global)).then(|| "global".to_owned())
    }

    /// `true` when the name is written as a **string** — `module "m"` — and
    /// `false` for an identifier name (`namespace M`, `module M`, `declare
    /// global`) and for every item that is not a namespace.
    ///
    /// The bit `aim::NamespaceDeclaration.name_is_string` stores: the grammar's
    /// name position is `( string / identifier !( _ dot ) / nested_identifier )`
    /// (`typescript.abnf:938`), so "which alternative" is a node-kind question
    /// here and a boolean there.
    pub fn namespace_name_is_string(&self) -> bool {
        module_of(&self.declaration_node())
            .is_some_and(|module| child_of_kind(&module, &[SyntaxKind::STRING]).is_some())
    }

    /// The name **in its own spelling**: the identifier for `namespace N`, the
    /// string body for `module "m"`, and the leftmost name for a dotted path —
    /// the answer [`Item::name`] gives for a namespace item.
    ///
    /// Kept apart from [`Item::namespace_path`] so that neither has to know about
    /// the other's contract: this one is "the name position, read one way" and is
    /// private because `name()` is the public spelling of it for every item.
    fn namespace_name(&self) -> Option<String> {
        module_of(&self.declaration_node()).and_then(|module| namespace_name_of(&module))
    }
}

/// The `_MODULE` node of a `namespace` / `module` declaration.
///
/// `module = module_kw !_idc _ _module` and `internal_module = namespace_kw !_idc
/// _ _module` (`typescript.abnf:933` / `:935`) — one rule for the name position
/// and the optional block, which is why both accessors above start here.
fn module_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    match node.kind() {
        SyntaxKind::MODULE | SyntaxKind::INTERNAL_MODULE => {
            child_of_kind(node, &[SyntaxKind::_MODULE])
        }
        _ => None,
    }
}

/// The name position of a `_MODULE`, read as the name itself (one hop).
fn namespace_name_of(module: &SyntaxNode) -> Option<String> {
    for element in module.children_with_tokens() {
        match element {
            NodeOrToken::Node(inner) => {
                if inner.kind().is_trivia() {
                    continue;
                }
                if inner.kind() == SyntaxKind::STRING {
                    return string_body(&inner);
                }
                if matches!(
                    inner.kind(),
                    SyntaxKind::NESTED_IDENTIFIER
                        | SyntaxKind::_IDENTIFIER
                        | SyntaxKind::_TYPE_IDENTIFIER
                ) {
                    return structural_tokens(&inner)
                        .find(|token| {
                            matches!(
                                token.kind(),
                                SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER
                            )
                        })
                        .map(|token| token.text().to_owned());
                }
            }
            NodeOrToken::Token(token) => {
                if matches!(
                    token.kind(),
                    SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER
                ) {
                    return Some(token.text().to_owned());
                }
            }
        }
    }
    None
}

/// The name position of a `_MODULE`, read as the **whole path** (`A.B.C`), the
/// string body for a string name.
///
/// A dotted path is one `NESTED_IDENTIFIER` node (`nested_identifier = identifier
/// *( _ ( dot _ property_identifier ) )`, `typescript.abnf:585`), so joining its
/// non-trivia tokens answers `A.B.C` — the same read [`Decorator::name`] does for
/// `@ns.Dec`, one rule and one walk.
fn namespace_path_of(module: &SyntaxNode) -> Option<String> {
    if let Some(string) = child_of_kind(module, &[SyntaxKind::STRING]) {
        return string_body(&string);
    }
    let holder = structural_children(module).find(|child| {
        matches!(
            child.kind(),
            SyntaxKind::NESTED_IDENTIFIER
                | SyntaxKind::NESTED_TYPE_IDENTIFIER
                | SyntaxKind::_IDENTIFIER
                | SyntaxKind::_TYPE_IDENTIFIER
        )
    });
    match holder {
        Some(holder) => {
            let mut path = String::new();
            for element in holder.descendants_with_tokens() {
                if let NodeOrToken::Token(token) = element {
                    if !token.kind().is_trivia() {
                        path.push_str(token.text());
                    }
                }
            }
            (!path.is_empty()).then_some(path)
        }
        // `identifier` is a **token** rule (`identifier = $( … )`,
        // `typescript.abnf:780`), so a single name is a token of `_MODULE`
        // itself, not a node holding one.
        None => structural_tokens(module)
            .find(|token| {
                matches!(
                    token.kind(),
                    SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER
                )
            })
            .map(|token| token.text().to_owned()),
    }
}

/// The `STATEMENT_BLOCK` that is `node`'s own body, when it has one.
///
/// Three spellings, one answer:
///
/// * the node **is** the block (`{ a(); }` as a statement — without this arm the
///   lookup below finds one of the block's own statements and then fails to see a
///   `STATEMENT_BLOCK`, answering an empty list, measured before D10d);
/// * the node holds a `STATEMENT_BLOCK` child, reached through the one
///   `STATEMENT` wrapper the grammar puts around an `if` / `for` / `while` body;
/// * the node is a `namespace` / `module` declaration, which keeps its block one
///   level further down: `module = module_kw !_idc _ _module` and
///   `_module = ( string / identifier / nested_identifier ) _ [ statement_block ]`
///   (`typescript.abnf:933` / `:938`), so the block is a child of `_MODULE`, not
///   of the declaration.
///
/// The last arm is `ETS2AIM-P3C` §5 G7: until it was here, `namespace N { … }`
/// answered `block_items() == 0` while its tree held a `STATEMENT_BLOCK` with
/// the body's statements inside.
pub(crate) fn block_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    if node.kind() == SyntaxKind::STATEMENT_BLOCK {
        return Some(node.clone());
    }
    if let Some(body) = direct_block(node) {
        return Some(body);
    }
    let module = child_of_kind(node, &[SyntaxKind::_MODULE])?;
    direct_block(&module)
}

/// The block that is a **direct** child of `node`, through the one `STATEMENT`
/// wrapper an `if` / `for` / `while` body puts around it.
fn direct_block(node: &SyntaxNode) -> Option<SyntaxNode> {
    let body = unwrap_node(&child_of_kind(
        node,
        &[SyntaxKind::STATEMENT_BLOCK, SyntaxKind::STATEMENT],
    )?);
    (body.kind() == SyntaxKind::STATEMENT_BLOCK).then_some(body)
}

/// The statements of `node`'s block body; empty when it has none.
///
/// [`Item::block_items`] and `decl::Member::block_items` both answer through this
/// one function, so a function body and a member body cannot drift apart.
pub(crate) fn block_items_of(node: &SyntaxNode) -> Items {
    match block_of(node) {
        Some(body) => items_of(&body),
        None => Items::empty(),
    }
}

/// The [`Item`]s of a parent node (`PROGRAM`, `STATEMENT_BLOCK`, …).
pub(crate) fn items_of(parent: &SyntaxNode) -> Items {
    let items: Vec<Item> = structural_children(parent)
        .filter(|child| child.kind() == SyntaxKind::STATEMENT)
        .map(|child| Item::new(unwrap_node(&child)))
        .collect();
    Items {
        inner: items.into_iter(),
    }
}

// ------------------------------------------------------- directives (D10b)

/// One **file-level directive**: `"use shared";` / `"use strict";` at the head of
/// a file, before any statement that is not one.
///
/// ECMAScript's *directive prologue* is a leading run of expression statements
/// that each consist of exactly one string literal. oxc models it separately from
/// the body (`Program::directives` vs `Program::body`), which is why
/// `ETS2AIM-TYPED` §4.3 measured `body=1` against `items=2` on
/// `fixtures/probe-build-share-path/golden/share/util.ts` and had to call that file
/// "unaligned": the facade had no concept for it.
///
/// [`SyntaxTree::items`] still includes the directive statements — the S7 oracle's
/// statement count is pinned to that list — so the split is handed out as
/// [`SyntaxTree::directives`] and [`SyntaxTree::body`], the same two lists oxc
/// already has.
#[derive(Debug, Clone)]
pub struct Directive {
    node: SyntaxNode,
}

impl Directive {
    pub fn text(&self) -> String {
        // The bytes of `span()`, not the node's raw text — see
        // `super::content_text`.
        super::content_text(&self.node)
    }

    /// The **cooked** value of the directive's string: `"use shared"` answers
    /// `use shared`.
    ///
    /// This is the *meaning* of the spelling; see [`Directive::raw`] for the
    /// spelling itself, which is the other of the two answers a directive can
    /// have. They differ exactly when the body contains an escape sequence.
    pub fn value(&self) -> Option<String> {
        let expressions = child_of_kind(&self.node, &[SyntaxKind::_EXPRESSIONS])?;
        let expression = structural_children(&expressions).next()?;
        match Expr::new(&expression)?.literal()? {
            LiteralValue::String(value) => Some(value),
            _ => None,
        }
    }

    /// The directive's **body bytes**: the text between the quotes, escapes left
    /// alone — `"use\x20strict"` answers `use\x20strict`.
    ///
    /// This is what `aim::Block.directives` / `AimFile.directives` hold: `oxc`'s
    /// `Directive::directive` is `&source_text[span.start + 1..span.end - 1]`
    /// (`oxc_parser-0.75.1/src/js/statement.rs:59-62`), i.e. the **spelling**, not
    /// the value — `aim/frontend/statement.rs:190-200` records the same fact from
    /// the consumer side ("转义保持原样"). [`Directive::value`] is the cooked
    /// answer, so a consumer that must agree with `lower_function_body` on an
    /// escaped directive has to ask this one.
    ///
    /// Measured on `fixtures/**`: 8 file-level directives, 0 block-level ones, and
    /// **0** of the 8 contain an escape — so on the whole corpus the two answers
    /// are equal and only a synthetic case tells them apart
    /// (`g27_a_block_body_answers_its_range_and_its_directive_prologue`).
    ///
    /// `None` when the directive's string is not a `STRING` node (a template
    /// literal has no quote tokens to strip) — [`is_directive_statement`] still
    /// accepts it if it cooks to a string, and there `value()` is the only answer.
    pub fn raw(&self) -> Option<String> {
        let expressions = child_of_kind(&self.node, &[SyntaxKind::_EXPRESSIONS])?;
        let expression = structural_children(&expressions).next()?;
        // `is_directive_statement` accepted this statement as exactly one string
        // literal with no tail, so the expression's only `STRING` descendant is
        // the literal itself; `string_body` does the quote-stripping, the same
        // walk `Expr::literal` folds.
        let string = expression
            .descendants()
            .find(|node| node.kind() == SyntaxKind::STRING)?;
        super::expr::string_body(&string)
    }

    /// The directive statement's content range, semicolon included.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(&self.node)
    }

    pub fn start(&self) -> usize {
        u32::from(self.node.text_range().start()) as usize
    }
}

/// Iterator over [`Directive`]s, in source order.
#[derive(Debug, Clone)]
pub struct Directives {
    inner: std::vec::IntoIter<Directive>,
}

impl Iterator for Directives {
    type Item = Directive;

    fn next(&mut self) -> Option<Directive> {
        self.inner.next()
    }
}

/// The directive prologue of a parent node — `PROGRAM`, or a `STATEMENT_BLOCK` for
/// a function body: the leading run of string-literal expression statements, and
/// nothing after the first statement that is not one.
pub(crate) fn directives_of(parent: &SyntaxNode) -> Directives {
    let mut found: Vec<Directive> = Vec::new();
    for child in structural_children(parent) {
        if child.kind() != SyntaxKind::STATEMENT {
            continue;
        }
        let item = unwrap_node(&child);
        if !is_directive_statement(&item) {
            break;
        }
        found.push(Directive { node: item });
    }
    Directives {
        inner: found.into_iter(),
    }
}

/// `true` for a statement that is **exactly** one string literal.
///
/// Deliberately not "an expression statement that contains a string":
/// `("use strict")` is a `PARENTHESIZED_EXPRESSION` (not transparent — the parens
/// are structure), and `"a" + "b"` has a tail. Neither is a directive in
/// ECMAScript either.
fn is_directive_statement(node: &SyntaxNode) -> bool {
    if node.kind() != SyntaxKind::EXPRESSION_STATEMENT {
        return false;
    }
    let Some(expressions) = child_of_kind(node, &[SyntaxKind::_EXPRESSIONS]) else {
        return false;
    };
    // One expression, not a comma sequence.
    let mut expressions = structural_children(&expressions);
    let Some(expression) = expressions.next() else {
        return false;
    };
    if expressions.next().is_some() {
        return false;
    }
    let Some(expression) = Expr::new(&expression) else {
        return false;
    };
    // No tail and the head *is* the literal: `"a" + "b"` has a tail, and
    // `("use strict")` has a `PARENTHESIZED_EXPRESSION` head that is not a literal.
    expression.tails().is_empty() && matches!(expression.literal(), Some(LiteralValue::String(_)))
}

/// Iterator over [`Item`]s.
#[derive(Debug, Clone)]
pub struct Items {
    inner: std::vec::IntoIter<Item>,
}

impl Items {
    pub(crate) fn empty() -> Items {
        Items {
            inner: Vec::new().into_iter(),
        }
    }
}

impl FromIterator<Item> for Items {
    fn from_iter<I: IntoIterator<Item = Item>>(iter: I) -> Items {
        Items {
            inner: iter.into_iter().collect::<Vec<_>>().into_iter(),
        }
    }
}

impl Iterator for Items {
    type Item = Item;

    fn next(&mut self) -> Option<Item> {
        self.inner.next()
    }
}

// ------------------------------------------------------------------- ASI (S5)

/// The three states a statement's semicolon can be in.
///
/// The grammar answers only "is a `;` token here": `_semicolon` is
/// `[ semicolon ]`, it always succeeds, and the `_SEMICOLON` node it emits is
/// zero width when the token is absent. Whether that absence is *legal* is
/// automatic semicolon insertion, and this type is where the verdict lives.
///
/// The line-terminator half of the ASI condition is a **kind comparison**, not
/// a text scan: S5 split the whitespace token into `_WS_NL` (the four
/// ECMAScript line terminators: LF, CR, U+2028, U+2029) and `_WS_SP` (every
/// other space), so "was there a line break before the insertion point" is
/// answered by the kinds of the tokens inside the `TRIVIA` node that precedes
/// `_SEMICOLON`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Semicolon {
    /// A `;` is in the source. The token is its position.
    Present(SyntaxToken),
    /// No `;`, but inserting one is legal: a line terminator comes right before
    /// the insertion point, or the next significant token is `}` / there is
    /// none (end of input). This is the normal ASI result, not an error.
    Inserted {
        /// Where the `;` would go: the end of the statement's real content,
        /// which is the start offset of the zero-width `_SEMICOLON` node.
        offset: TextSize,
    },
    /// No `;` and nothing that licenses an insertion: real TypeScript rejects
    /// this. The facade *classifies*; reporting the diagnostic belongs to the
    /// checker, which this layer deliberately does not do (design §2.3).
    Missing {
        /// Where the missing `;` should have been.
        offset: TextSize,
    },
}

impl Semicolon {
    /// `true` for [`Semicolon::Present`].
    pub fn is_present(&self) -> bool {
        matches!(self, Semicolon::Present(_))
    }

    /// `true` for [`Semicolon::Inserted`] — the legal ASI result.
    pub fn is_inserted(&self) -> bool {
        matches!(self, Semicolon::Inserted { .. })
    }

    /// `true` for [`Semicolon::Missing`] — the illegal one.
    pub fn is_missing(&self) -> bool {
        matches!(self, Semicolon::Missing { .. })
    }

    /// The byte offset this verdict is about: the `;` token's start when
    /// present, the insertion point otherwise.
    pub fn offset(&self) -> TextSize {
        match self {
            Semicolon::Present(token) => token.text_range().start(),
            Semicolon::Inserted { offset } | Semicolon::Missing { offset } => *offset,
        }
    }

    /// The `;` token — [`Semicolon::Present`] only.
    pub fn token(&self) -> Option<&SyntaxToken> {
        match self {
            Semicolon::Present(token) => Some(token),
            _ => None,
        }
    }
}

impl Item {
    /// The semicolon this item ends with, in all three states.
    ///
    /// `None` means the item has no `_SEMICOLON` node at all: either its rule
    /// cannot end in a semicolon (`class`, `if`, a block, …), or it is one of
    /// the four optional forms (`export_statement`, `do_statement`,
    /// `function_signature`, `ambient_declaration`) whose grammar omits the
    /// node rather than leaving it empty.
    pub fn semicolon(&self) -> Option<Semicolon> {
        semicolon_of(&self.node)
    }
}

fn semicolon_of(node: &SyntaxNode) -> Option<Semicolon> {
    let marker = child_of_kind(node, &[SyntaxKind::_SEMICOLON])?;
    Some(semicolon_of_marker(&marker))
}

/// The three-state verdict of **one `_SEMICOLON` marker** — `;` written, ASI
/// inserted, or illegal.
///
/// Split out of [`semicolon_of`] so the class-body reader can ask the same
/// question about a terminator that is a **sibling** rather than a child:
/// `class_body` writes it as `… _ ( _semicolon / comma )`
/// (`typescript.abnf:831`), so [`crate::syntax::ast::Member::semicolon`] finds
/// the marker next to the member and this function judges it — one rule, one
/// implementation, no second ASI table (`SYNTAX-G34` §2 G36).
pub(crate) fn semicolon_of_marker(marker: &SyntaxNode) -> Semicolon {
    if let Some(token) =
        structural_tokens(marker).find(|token| token.kind() == SyntaxKind::SEMICOLON)
    {
        return Semicolon::Present(token);
    }
    let offset = marker.text_range().start();
    if line_terminator_precedes(marker) || insertion_allowed_at(marker, offset) {
        Semicolon::Inserted { offset }
    } else {
        Semicolon::Missing { offset }
    }
}

/// Does a `_WS_NL` token sit in the trivia between the statement's last real
/// element and `marker`? Consecutive trivia nodes are walked (the grammar spells
/// `… _ _semicolon`, and the repetition's `_` and the trailing `_` can both be
/// present), stopping at the first non-trivia element. Since S6 there are two
/// trivia kinds — `TRIVIA` and `_SP` — and both are walked; only `TRIVIA` can
/// hold a `_WS_NL`, so the walk is unchanged in effect.
fn line_terminator_precedes(marker: &SyntaxNode) -> bool {
    let mut previous = marker.prev_sibling_or_token();
    while let Some(element) = previous {
        let trivia = match element {
            NodeOrToken::Node(node) => node,
            NodeOrToken::Token(_) => return false,
        };
        if !trivia.kind().is_trivia() {
            return false;
        }
        let saw_newline = trivia
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .any(|token| token.kind() == SyntaxKind::_WS_NL);
        if saw_newline {
            return true;
        }
        previous = trivia.prev_sibling_or_token();
    }
    false
}

/// ASI's other two licences: a statement may also end just before `}` or at end
/// of input, with no line break. (`return`/`yield`/prefix `++` have their own
/// restrictions — those are grammar-shape questions, not this one.)
fn insertion_allowed_at(node: &SyntaxNode, offset: TextSize) -> bool {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    if offset >= root.text_range().end() {
        return true;
    }
    next_significant_token(&root, offset).is_none_or(|token| token.kind() == SyntaxKind::R_CURLY)
}

/// The first token at or after `offset` that is not inside a trivia node.
fn next_significant_token(root: &SyntaxNode, offset: TextSize) -> Option<SyntaxToken> {
    let mut current = match root.token_at_offset(offset) {
        TokenAtOffset::None => return None,
        TokenAtOffset::Single(token) => Some(token),
        TokenAtOffset::Between(_, right) => Some(right),
    };
    while let Some(token) = current {
        let in_trivia = token
            .parent()
            .is_some_and(|parent| parent.kind().is_trivia());
        if !in_trivia {
            return Some(token);
        }
        current = token.next_token();
    }
    None
}

impl ItemKind {
    /// The item kind a **node kind** reports, or `None` when that node is not a
    /// statement or a declaration at all.
    ///
    /// [`Item::kind`] unwraps this to `Statement`, because an `Item` is by
    /// construction a statement. The L2 layer asks this form directly when it
    /// holds a bare node — a decorator's anchor, a member's owner — and needs to
    /// know whether what it is looking at is a declaration.
    pub(crate) fn of_kind(kind: SyntaxKind) -> Option<ItemKind> {
        use SyntaxKind::*;
        Some(match kind {
            IMPORT_STATEMENT | IMPORT_ALIAS => ItemKind::Import,
            EXPORT_STATEMENT => ItemKind::Export,
            // `CLASS` is the **class expression** rule (`class {}` in expression position);
            // it shares the declaration reader's accessors (`Item::members`, `name`,
            // `super_class`, `implements`), so it is an `Item` of the same kind — the one
            // difference is the optional name, which `Item::name` already answers as `None`.
            CLASS | CLASS_DECLARATION | ABSTRACT_CLASS_DECLARATION => ItemKind::Class,
            FUNCTION_DECLARATION | GENERATOR_FUNCTION_DECLARATION | FUNCTION_SIGNATURE => {
                ItemKind::Function
            }
            INTERFACE_DECLARATION => ItemKind::Interface,
            ENUM_DECLARATION => ItemKind::Enum,
            MODULE | INTERNAL_MODULE => ItemKind::Namespace,
            TYPE_ALIAS_DECLARATION => ItemKind::TypeAlias,
            LEXICAL_DECLARATION => ItemKind::LexicalDeclaration,
            VARIABLE_DECLARATION => ItemKind::VariableDeclaration,
            // `using x = y();` — a declaration of its own (`USING_DECLARATION`,
            // `typescript.abnf:1385`), not a variable declaration with a keyword:
            // `aim::Declaration::Using` is a different node from
            // `aim::Declaration::Variable`.
            USING_DECLARATION => ItemKind::UsingDeclaration,
            AMBIENT_DECLARATION => ItemKind::AmbientDeclaration,
            ERROR_STATEMENT => ItemKind::Error,
            STATEMENT => ItemKind::Statement,
            ARKTS_FUNCTION_DECLARATION => ItemKind::ArktsFunction,
            COMPONENT_DECLARATION => ItemKind::Component,
            STRUCT_DECLARATION => ItemKind::Struct,
            _ => return None,
        })
    }
}

impl Item {
    /// Every decorator in front of this item, in source order.
    ///
    /// Covers the `export` spelling: `@Sendable export function f()` puts the
    /// `DECORATOR` on the `EXPORT_STATEMENT`, one level above the declaration it
    /// exports (`typescript.abnf:350`), so this walks the wrapper first and then
    /// the declaration. For every other item the decorators are its own children
    /// (or the class-body run in front of it, for a member — see
    /// [`Member::decorators`]).
    pub fn decorators(&self) -> Decorators {
        let mut found: Vec<Decorator> = super::decl::decorators_of(&self.node).collect();
        if self.node.kind() == SyntaxKind::EXPORT_STATEMENT {
            if let Some(inner) = self.declaration() {
                found.extend(inner.decorators());
            }
        }
        found.into_iter().collect()
    }
}

impl Item {
    /// The body node that holds this declaration's members, when it has one — a
    /// `class` / `component` / `struct` / `interface` / `enum` / `declare global`
    /// object type. `None` for everything else.
    pub fn member_body(&self) -> Option<Node> {
        super::decl::member_container(&self.declaration_node()).map(Node::new)
    }

    /// The parameter list of a callable declaration (`function f(x: number)`,
    /// `build(): void`); empty for everything else.
    pub fn parameters(&self) -> Parameters {
        match self.signature_node() {
            Some(signature) => super::decl::parameters_of(&signature),
            None => Parameters::empty(),
        }
    }

    /// The written return type of a callable declaration.
    pub fn return_type(&self) -> Option<Ty> {
        super::decl::return_type_of(&self.signature_node()?)
    }

    /// The **return** annotation's byte range, colon included.
    pub fn return_type_span(&self) -> Option<(usize, usize)> {
        let signature = self.signature_node()?;
        super::decl::type_annotation_span(&signature)
    }

    /// `true` for a declaration the grammar lets be **nameless**.
    ///
    /// Only `struct` can be: `struct_declaration = … struct_kw _ [ !(extends_kw)
    /// !(implements_kw) _type_identifier ] …` (`typescript.abnf:1297`) makes the
    /// name optional, and `component_declaration` (`:1292`) repeats that shape, so
    /// `struct { … }` parses while `class { … }` does not. Rule #34's "匿名
    /// struct" is exactly this, and it is a *shape* question — the anonymous
    /// declaration is not a parse error.
    pub fn is_anonymous(&self) -> bool {
        matches!(
            self.node.kind(),
            SyntaxKind::STRUCT_DECLARATION | SyntaxKind::COMPONENT_DECLARATION
        ) && declared_name(&self.node).is_none()
    }

    /// The declaration node behind the `export` / `declare` wrappers (which are
    /// not the declaration itself).
    fn declaration_node(&self) -> SyntaxNode {
        match self.node.kind() {
            SyntaxKind::EXPORT_STATEMENT | SyntaxKind::AMBIENT_DECLARATION => {
                match self.declaration() {
                    Some(inner) => inner.declaration_node(),
                    None => self.node.clone(),
                }
            }
            _ => self.node.clone(),
        }
    }

    /// The signature node of a callable item, looking through `export` / `declare`.
    fn signature_node(&self) -> Option<SyntaxNode> {
        match self.node.kind() {
            SyntaxKind::EXPORT_STATEMENT | SyntaxKind::AMBIENT_DECLARATION => {
                self.declaration()?.signature_node()
            }
            _ => super::decl::signature_of(&self.node),
        }
    }
}

impl Item {
    /// What `extends` names, for a `class` / `abstract class` / `@Component
    /// struct` heritage; `None` for every other item and for every declaration
    /// that does not extend anything.
    ///
    /// `ETS2AIM-P3` §3 G3 measured this as the class head's first missing
    /// answer: `aim::ClassDeclaration::extends` is an `Option<Expression>`, and
    /// the facade had no path to it at all — `Item::member_body` gave the body,
    /// nothing gave the heritage. The answer is a [`SuperClass`], not a [`Node`]:
    /// it says what the heritage **is** (identifier / qualified name / call /
    /// parenthesized) and hands out the expression behind it.
    ///
    /// `typescript.abnf:923` lets one `extends` carry a comma list. The grammar
    /// admits it, TypeScript rejects it for classes, and `fixtures/**` contains
    /// it zero times (measured, `SYNTAX-CLASS.md` §6); this accessor answers the
    /// **first** entry and the comma list itself is not dropped silently — it is
    /// recorded as a gap in that report rather than invented here.
    pub fn super_class(&self) -> Option<SuperClass> {
        let declaration = self.declaration_node();
        let heritage = child_of_kind(&declaration, &[SyntaxKind::CLASS_HERITAGE])?;
        let clause = child_of_kind(&heritage, &[SyntaxKind::EXTENDS_CLAUSE])?;
        let single = child_of_kind(&clause, &[SyntaxKind::_EXTENDS_CLAUSE_SINGLE])?;
        Some(SuperClass::new(single))
    }

    /// The `implements` list, **one entry at a time**, in source order; empty for
    /// every item that implements nothing.
    ///
    /// Each entry is a `Ty`, because that is what the grammar writes —
    /// `implements_clause = implements_kw !_idc _ type _ *( _ ( comma _ type ) )`
    /// (`typescript.abnf:924`) — so every entry can be classified again:
    /// `form` says `Identifier` / `Nested` / `Generic`, `name` gives the name,
    /// `type_arguments` its arguments, and `text` + `span` are exactly the
    /// `{ raw, span }` pair `aim::ClassDeclaration::implements` holds.
    pub fn implements(&self) -> Vec<Ty> {
        let declaration = self.declaration_node();
        let Some(heritage) = child_of_kind(&declaration, &[SyntaxKind::CLASS_HERITAGE]) else {
            return Vec::new();
        };
        let Some(clause) = child_of_kind(&heritage, &[SyntaxKind::IMPLEMENTS_CLAUSE]) else {
            return Vec::new();
        };
        children_of_kind(&clause, &[SyntaxKind::TYPE])
            .iter()
            .filter_map(Ty::new)
            .collect()
    }

    /// The parent list of an `interface`, **one entry at a time**, in source order;
    /// empty for every item that is not an interface and for every interface that
    /// extends nothing.
    ///
    /// An interface heritage is a **type-reference list**, not an expression list:
    /// `interface_declaration = interface_kw !_idc _ _type_identifier _ [ type_parameters ]
    /// _ [ extends_type_clause ] _ interface_body` (`typescript.abnf:969-970`) and
    /// `extends_type_clause = extends_kw !_idc _ ( _type_identifier / nested_type_identifier /
    /// generic_type ) _ *( _ ( comma _ ( … ) ) )` (`:972-973`). The upstream parser builds
    /// one `TSTypeReference(expr, typeParamInst)` per entry there (`ParseTsInterfaceExtends`,
    /// `parser/statementParser.cpp:845-899`), the expression an `Identifier` or a qualified
    /// reference — so `Base`, `ns.Base` and `Base<T>` are one question with three spellings.
    ///
    /// Each entry is a [`Ty`] built by [`Ty::new_reference`] (`ty.rs`), so `form` /
    /// `name` / `type_arguments` / `span` / `text` classify it again. This is the
    /// interface counterpart of [`Item::super_class`], which reads a class's `extends`:
    /// that one is `extends_clause` (an expression, `typescript.abnf:919-922`) inside
    /// `CLASS_HERITAGE` (`:917`), a node an interface declaration never writes.
    ///
    /// Looks through `export` / `declare` (`Item::declaration_node`), so
    /// `export interface A extends B {}` and `declare interface C extends D {}` answer
    /// their parent lists.
    pub fn extends_type_clause(&self) -> Vec<Ty> {
        let declaration = self.declaration_node();
        let Some(clause) = child_of_kind(&declaration, &[SyntaxKind::EXTENDS_TYPE_CLAUSE]) else {
            return Vec::new();
        };
        children_of_kind(
            &clause,
            &[
                SyntaxKind::_TYPE_IDENTIFIER,
                SyntaxKind::NESTED_TYPE_IDENTIFIER,
                SyntaxKind::GENERIC_TYPE,
            ],
        )
        .iter()
        .filter_map(Ty::new_reference)
        .collect()
    }

    /// `abstract class X` — the `abstract` modifier, read where the grammar keeps
    /// it.
    ///
    /// `typescript.abnf:930` gives the spelling its **own rule**
    /// (`abstract_class_declaration = … abstract_kw !_idc _ class_kw …`), so the
    /// fact is a node kind (`ABSTRACT_CLASS_DECLARATION`) and not a token on the
    /// class node; that is a grammar fact, not a choice made here. Looks through
    /// `export` / `declare`, so `export abstract class A {}` answers `true`.
    ///
    /// A non-class item is never abstract: a function / variable / enum answers
    /// `false`, and an `abstract` **member** (`abstract m(): void;`) is a
    /// different question — `Member::is_abstract`.
    pub fn is_abstract(&self) -> bool {
        self.declaration_node().kind() == SyntaxKind::ABSTRACT_CLASS_DECLARATION
    }

    /// `const enum E { … }` — the `const` modifier, read where the grammar keeps
    /// it.
    ///
    /// `enum_declaration = [ const_kw !_idc ] _ enum_kw !_idc _ identifier _ enum_body`
    /// (`typescript.abnf:952`) writes the modifier as the **first optional token
    /// of the enumeration's own rule**, unlike `abstract class` (`:930`), which
    /// the grammar gives a rule of its own. So the fact is a token kind on the
    /// declaration node — not a node kind (as `is_abstract` is) and not a spell-
    /// ing test: `const enum E` and `enum E` are otherwise the **same** node.
    ///
    /// The name is `is_const_enum`, not `is_const`: [`Item::variable_kind`] also
    /// answers `VarKind::Const`, for `const x = 1;`, and one method name for two
    /// different modifiers would be exactly the ambiguity this batch removes.
    /// `const` in front of `enum` is therefore never read off a lexical
    /// declaration — the declaration node is asked first and the token is only
    /// looked for on an `ENUM_DECLARATION`, so `const enumValue = 1;` answers
    /// `false`.
    ///
    /// Looks through `export` / `declare` (`Item::declaration_node`), so
    /// `export const enum F {}` and `declare const enum G {}` answer `true`.
    ///
    /// Measured on `fixtures/**`: 507 `ENUM_DECLARATION` nodes, **122** of them
    /// `const enum` — a quarter of the corpus's enums, which is why the two must
    /// not be the same answer.
    pub fn is_const_enum(&self) -> bool {
        let declaration = self.declaration_node();
        if declaration.kind() != SyntaxKind::ENUM_DECLARATION {
            return false;
        }
        // Bound to a local first: the iterator borrows `declaration`, and a tail
        // expression's temporaries outlive the block's locals (the same E0597
        // `is_async` worked around).
        let const_kw =
            structural_tokens(&declaration).any(|token| token.kind() == SyntaxKind::CONST_KW);
        const_kw
    }

    /// The `<…>` list of a declaration, **one parameter at a time**; empty when
    /// it writes none.
    ///
    /// Two spellings, both read here so a caller never has to know which one it
    /// holds: a `class` / `abstract class` / `interface` / `type` alias / `struct`
    /// / `component` keeps `TYPE_PARAMETERS` as a **direct child**
    /// (`typescript.abnf:619/930/945/962/1292/1297`), while a `function` keeps it
    /// inside `_CALL_SIGNATURE` (`_call_signature = [ type_parameters ] _ …`,
    /// `:643`), which `signature_node` reaches.
    ///
    /// Each [`TypeParameter`] answers `name` / `constraint` / `constraint_kind` /
    /// `default_type` / `is_const` / `span` — the four fields of
    /// `aim::TypeParameter` plus the two discriminating facts.
    pub fn type_parameters(&self) -> TypeParameters {
        let declaration = self.declaration_node();
        if child_of_kind(&declaration, &[SyntaxKind::TYPE_PARAMETERS]).is_some() {
            return type_parameters_of(&declaration);
        }
        match self.signature_node() {
            Some(signature) => type_parameters_of(&signature),
            None => TypeParameters::empty(),
        }
    }
}
// ------------------------------------------------ function head (G4, SYNTAX-FUNCTION)
//
// `ETS2AIM-P3` §3 G4 measured the function head as the last shape gap in front of
// the `function` family: of the corpus's 1108 `function` statements, the 13
// generic ones and the 2 generator ones could not even be **identified** — `Item`
// answered neither `is_async()` nor `is_generator()`. The other two head answers
// were already here (`Parameter::span()`, `decl.rs:820`; `type_parameters()`,
// `SYNTAX-CLASS` §1); these two methods close the head.
//
// Both answers are grammar facts, not text rules:
//
// * `[ async_kw !_idc ]` sits on every callable declaration rule —
//   `function_declaration` (`grammar/typescript.abnf:629`),
//   `generator_function_declaration` (`:635`), `function_signature` (`:901`) and
//   `arkts_function_declaration` (`:1304`) — as a **direct token** of the rule, so
//   the answer is a token kind. `Member::is_async` (`decl.rs:733`) and
//   `ArrowParts::is_async` (`expr.rs:1154`) read the same fact at their own
//   positions on the tree; an item is the third position, not a fourth spelling.
// * `function*` is a rule of its own: `generator_function_declaration` (`:635`)
//   writes `function_kw !_idc _ star _ identifier`, so "is this a generator" is a
//   node kind. A token lookup would additionally have to know that the star sits
//   **after** `function` and **before** the name — the rule already encodes it.
//
// The ambiguity the task book named — `async` is a legal identifier — is decided
// by where the token sits, never by its spelling: a function **named** `async`
// carries `IDENTIFIER` for its name (measured, `SYNTAX-FUNCTION` §3), so it
// answers `false`; `const async = 1; async();` is a binding plus a call; and a
// bare `async (x) => x` statement is an expression statement whose **arrow**
// answers async itself (`ArrowParts::is_async`), not the item.

impl Item {
    /// `true` when this item is a callable declaration and the grammar wrote the
    /// `async` modifier on it.
    ///
    /// Answers `true` for all four rules that have the slot —
    /// `async function f() {}` (`function_declaration`, `typescript.abnf:629`),
    /// `async function* g() {}` (`generator_function_declaration`, `:635` — both
    /// bits are set), `async function h(): void;` (`function_signature`, `:901`,
    /// the ambient form) and `@Concurrent async function c() {}`
    /// (`arkts_function_declaration`, `:1304`) — and looks through the `export` /
    /// `declare` wrappers first, because neither wrapper is the declaration
    /// (`Item::declaration_node`).
    ///
    /// Answers `false` for every item that is not one of those four, and that is
    /// the delicate half:
    ///
    /// * a **function named `async`** — `function async() {}` — parses with
    ///   `IDENTIFIER` for its name, not `ASYNC_KW` (measured, `SYNTAX-FUNCTION`
    ///   §3), so the answer is `false` and [`Item::name`] still says `async`;
    /// * `const async = 1; async();` — an identifier binding and a call
    ///   expression, neither of which is a modifier position;
    /// * an **expression statement** that holds an async arrow
    ///   (`async (x) => x`) — the item is a statement; the async fact belongs to
    ///   the arrow, which answers it through `Atom::arrow_parts`
    ///   (`ArrowParts::is_async`);
    /// * a **class / interface / enum / type alias / variable** item is not async
    ///   however its members or initialisers are written (`Member::is_async` is
    ///   the member-level question).
    pub fn is_async(&self) -> bool {
        let declaration = self.declaration_node();
        if !is_callable_declaration_kind(declaration.kind()) {
            return false;
        }
        // Bound to a local first: the iterator borrows `declaration`, and a tail
        // expression's temporaries outlive the block's locals (the same E0597
        // `TypeParameter::constraint_kind` hit, `SYNTAX-CLASS` §4.2).
        let async_kw =
            structural_tokens(&declaration).any(|token| token.kind() == SyntaxKind::ASYNC_KW);
        async_kw
    }

    /// `true` for a `function*` declaration — `generator_function_declaration`
    /// (`typescript.abnf:635`), whose star sits **after** the `function` keyword
    /// and **before** the name.
    ///
    /// The same rule is the one `async function*` uses, so
    /// [`Item::is_async`] and this method can both be true for one item; that is
    /// the `2 generator` statements `ETS2AIM-P3` §3 G4 counted. Looks through the
    /// `export` wrapper (`export function* g() {}`).
    ///
    /// A **class** / **interface** member written `*g() {}` is not this question:
    /// the member's own answer is `Member::is_generator`, and the containing item
    /// is a class, which answers `false`.
    pub fn is_generator(&self) -> bool {
        self.declaration_node().kind() == SyntaxKind::GENERATOR_FUNCTION_DECLARATION
    }
}

/// Is this node kind one of the declaration rules that write a function head?
///
/// `function_declaration` (`typescript.abnf:629`),
/// `generator_function_declaration` (`:635`), `function_signature` (`:901`) and
/// `arkts_function_declaration` (`:1304`) — the four rules that write
/// `function_kw`, and the only four that may carry `async_kw` as a direct token.
/// [`Item::is_async`] restricts itself to them instead of sniffing whatever
/// declaration node it was handed.
fn is_callable_declaration_kind(kind: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        kind,
        FUNCTION_DECLARATION
            | GENERATOR_FUNCTION_DECLARATION
            | ARKTS_FUNCTION_DECLARATION
            | FUNCTION_SIGNATURE
    )
}
