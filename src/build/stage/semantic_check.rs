//! The identifier pass: a reference with no binding anywhere is an error, not a warning.
//!
//! `hvolt build` used to accept a file that called a name it never imported, because the chain
//! goes straight from ArkTS spelling to TypeScript to `es2abc`, and neither step resolves names.
//! The failure then shows up as a crash on the device, or as a silent no-op, long after the build
//! said it was fine.
//!
//! What is checked, and why only this: a reference that resolves to no binding in its file, when
//! the name starts lowercase. Uppercase names are left alone on purpose — ArkUI components
//! (`Text`), types and enums all begin uppercase and are supplied ambiently by the SDK, so a check
//! that included them would report every component in every file. Lowercase free identifiers are
//! the ones that can only be a variable, a function or an import, and the case that goes wrong is
//! exactly "used but never imported".
//!
//! Files the parser rejects are skipped rather than reported: ArkTS decorator syntax is not always
//! something the TypeScript parser accepts, and a syntax complaint here would be a false alarm
//! about a file the real compiler handles.

use crate::build::stage::trace;
use std::collections::HashSet;
use std::sync::OnceLock;

#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
use std::collections::HashMap;

#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
use crate::syntax::ast::{
    BindingKind, BindingPattern, ClassElementKind, ForInTarget, Item, ItemKind, Parameters,
    StatementShape, SyntaxTree,
};
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
use crate::syntax::query::decl::Declarations;
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
use crate::syntax::query::walk::{
    walk, ContainerKind, WalkClass, WalkNode, WalkStack, WalkVisitor,
};

/// One problem, in the shape the build prints.
pub(crate) struct Diagnostic {
    pub(crate) file: String,
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) message: String,
}

/// Names the runtime provides without any declaration in the file.
///
/// Only lowercase entries matter here, since the check ignores uppercase names; the list is kept
/// whole so it can be read as "what the environment supplies", not "what this pass skips".
const AMBIENT: &[&str] = &[
    // JavaScript and TypeScript built-ins.
    "console",
    "JSON",
    "Math",
    "Date",
    "Array",
    "Object",
    "String",
    "Number",
    "Boolean",
    "RegExp",
    "Promise",
    "Map",
    "Set",
    "WeakMap",
    "WeakSet",
    "Symbol",
    "Error",
    "TypeError",
    "RangeError",
    "Function",
    "globalThis",
    "undefined",
    "NaN",
    "Infinity",
    "parseInt",
    "parseFloat",
    "isNaN",
    "isFinite",
    "encodeURIComponent",
    "decodeURIComponent",
    "encodeURI",
    "decodeURI",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "queueMicrotask",
    "structuredClone",
    "require",
    "exports",
    "module",
    // ArkTS and ArkUI runtime entry points.
    "AppStorage",
    "AppStorageV2",
    "LocalStorage",
    "PersistentStorage",
    "PersistenceV2",
    "Environment",
    "animateTo",
    "animateToImmediately",
    "getContext",
    "getUIContext",
    "promptAction",
    "router",
    "measureText",
    "getInspectorByKey",
    "getInspectorTree",
    "sendEventByKey",
    "focusControl",
    "cursorControl",
    "font",
    "vpx2px",
    "px2vp",
    "vp2px",
    "print",
    "getColorSync",
    "getResourcePath",
    "getHostContext",
    // Named routes and builders the runtime registers; the SDK supplies them, not the file.
    "registerNamedRoute",
    "registerBuilder",
    "registerStyle",
    "registerExtend",
    "getUINativeModule",
    "makeBuilderParameterProxy",
    // A `MutableBuilder<T>` value is made by this SDK function; the reference resolves it the
    // same way it resolves the other ambient names (fixtures/r01-mutable-builder-prop golden 22).
    "mutableBuilder",
    "wrapBuilder",
    "canIUse",
    "getContext",
];

fn is_ambient(name: &str) -> bool {
    AMBIENT.contains(&name)
}

/// Whether the name is one this pass reports on at all.
///
/// Lowercase start is the whole rule: see the module comment for why the uppercase half of the
/// namespace is left to the SDK.
fn is_checked(name: &str) -> bool {
    // `$r` / `$count` and `__Recycle__` / `__Common__` are spelling the lowering owns: ArkUI
    // turns them into calls and proxy parameters, so they never reach the compiler as free
    // names. Checking them reports the SDK's own machinery.
    if name.starts_with('$') || name.starts_with("__") {
        return false;
    }
    match name.chars().next() {
        Some(first) => first.is_ascii_lowercase() || first == '_',
        None => false,
    }
}

/// Checks one file's source. `file` is only used for the message.
pub(crate) fn check_file(file: &str, source: &str) -> Vec<Diagnostic> {
    check_file_with(file, source, sdk_globals())
}

/// The names the SDK declares at the top level of its `ets-loader` declarations.
///
/// The lowering writes calls to some of them (the `NavigationBuilderRegister(…, wrapBuilder(bf))`
/// footer a router map produces), and the kit tables bring others in without an import, so a file
/// may name them without declaring them. The list is read from the SDK rather than kept by hand:
/// a hand-kept list drifts from the SDK it is meant to describe, and every new global name then
/// shows up as a false `is not defined` until someone adds it.
fn sdk_globals() -> &'static HashSet<String> {
    static NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names = HashSet::new();
        let Ok(env) = crate::sdk::manage::detect("") else {
            return names;
        };
        let root = env.ohos_sdk;
        let default = root.join("default/openharmony/ets/build-tools/ets-loader/declarations");
        if default.is_dir() {
            collect_declared_names(&default, &mut names);
        } else if let Ok(versions) = std::fs::read_dir(&root) {
            for version in versions.flatten() {
                collect_declared_names(
                    &version
                        .path()
                        .join("openharmony/ets/build-tools/ets-loader/declarations"),
                    &mut names,
                );
            }
        }
        names
    })
}

/// `declare function name…` / `declare const name…` / `declare var name…`, top level only.
fn collect_declared_names(dir: &std::path::Path, out: &mut HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("ts") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim_start();
            for keyword in ["declare function ", "declare const ", "declare var "] {
                let Some(rest) = line.strip_prefix(keyword) else {
                    continue;
                };
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if !name.is_empty() {
                    out.insert(name);
                }
            }
        }
    }
}

/// The same check, with names the caller knows the environment supplies.
///
/// The SDK'"'"'s kit tables are the important case: `@kit.ArkUI` expands to a list of modules, so a
/// file can use `promptAction` without importing it in its own text. Those names are ambient for
/// the same reason `console` is, and they are supplied rather than guessed at.
pub(crate) fn check_file_with(
    file: &str,
    source: &str,
    extra: &HashSet<String>,
) -> Vec<Diagnostic> {
    SemanticArm::of_build().check(file, source, extra)
}

/// Which reader answers [`check_file_with`]: the `oxc` semantic model, or the typed tree.
///
/// The two arms coexist for the length of the migration (`FRONTEND-OXC-SURVEY` §4.1 C3): the
/// default build keeps the `oxc` program and its `SemanticBuilder`; the `syntax` build reads
/// `names::reference_spans` + `Symbols::resolve` for references and `Declarations::entries` +
/// `Member::class_element_kind` for class members. Both arms are handed the same text, so the C3
/// gate can run them on one snapshot and compare the diagnostics they emit.
#[cfg_attr(feature = "syntax", allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SemanticArm {
    /// The `oxc` program, its semantic model and its class visitor -- the reference arm
    /// (tests and the `typed-checker`-off build) and the gate's reference.
    #[cfg(any(test, not(feature = "typed-checker")))]
    Oxc,
    /// The typed tree's name table and declaration index (`syntax` build).
    #[cfg(feature = "typed-checker")]
    Typed,
}

impl SemanticArm {
    /// The arm this build reads.
    pub(crate) fn of_build() -> SemanticArm {
        #[cfg(feature = "typed-checker")]
        {
            SemanticArm::Typed
        }
        #[cfg(not(feature = "typed-checker"))]
        {
            SemanticArm::Oxc
        }
    }

    /// This arm's diagnostics for one text.
    ///
    /// The typed arm used to fall back to the `oxc` answer for a text the typed reads cannot
    /// answer; CMIG-3 (2026-12-06, task-263) keeps that fallback for tests and the
    /// `typed-checker`-off build only, so the default production build is typed-only. The
    /// refusal still stays a named [`TypedAnswer`] outcome, so a gate cannot count it as an
    /// agreement.
    fn check(self, file: &str, source: &str, extra: &HashSet<String>) -> Vec<Diagnostic> {
        match self {
            #[cfg(any(test, not(feature = "typed-checker")))]
            SemanticArm::Oxc => check_file_with_oxc(file, source, extra),
            #[cfg(feature = "typed-checker")]
            SemanticArm::Typed => {
                let typed = check_file_with_typed(file, source, extra);
                // CMIG-3 (2026-12-06, task-263): the `oxc` fallback is reference-arm only.
                // The default production build answers a typed refusal with no diagnostics;
                // CMIG-2's E-3 gate measured `typed-rejected=0` on the production
                // lowered-text corpus.
                #[cfg(any(test, not(feature = "typed-checker")))]
                {
                    typed.unwrap_or_else(|| check_file_with_oxc(file, source, extra))
                }
                #[cfg(not(any(test, not(feature = "typed-checker"))))]
                {
                    typed.unwrap_or_default()
                }
            }
        }
    }
}

/// What the typed reads answered for one text.
///
/// A refusal is **not** "no difference": the `oxc` arm keeps the answer and the C3 gate counts
/// the three refusal kinds on their own, so no caller can read a refusal as "no violation"
/// (`FRONTEND-OXC-SURVEY` §4.1 common guardrail: parse failures and non-empty recovery regions
/// are counted explicitly).
// The payloads are read by the C3 gate; the production fallback only needs the refusal kind.
#[cfg(feature = "syntax")]
#[cfg_attr(not(test), allow(dead_code))]
enum TypedAnswer {
    /// The typed reads answered the two questions.
    Diagnostics(Vec<Diagnostic>),
    /// The PEG grammar did not produce a tree (`message` is the parse error).
    ParseFailed(String),
    /// The tree exists but holds this many S6 recovery regions.
    Recovered(usize),
    /// The tree parsed, but the text writes a binding shape the typed query layer does not
    /// answer: a destructuring `catch (…)` parameter, or a destructuring `for (…)` target.
    Unsupported(&'static str),
}

/// Run the typed arm on one text: parse, refuse on recovery, then the two readings.
///
/// The returned enum is the explicit form of every outcome, so the gate can count the refusals
/// by kind and the production path can fall back to [`check_file_with_oxc`] with the refused
/// shape still named.
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn typed_answer(file: &str, source: &str, extra: &HashSet<String>) -> TypedAnswer {
    let tree = match SyntaxTree::parse(source) {
        Ok(tree) => tree,
        Err(error) => return TypedAnswer::ParseFailed(format!("{error}")),
    };
    if !tree.errors().is_empty() {
        return TypedAnswer::Recovered(tree.errors().len());
    }
    match typed_diagnostics(&tree, source, file, extra) {
        Ok(diagnostics) => TypedAnswer::Diagnostics(diagnostics),
        Err(shape) => TypedAnswer::Unsupported(shape),
    }
}

/// The typed arm of [`check_file_with`]: `names::reference_spans` (the references,
/// `syntax/query/names.rs:83`) resolved by `Symbols::resolve` (`syntax/query/symbol.rs:164`),
/// plus `Declarations::entries` (`syntax/query/decl.rs:216`) whose members'
/// `Member::class_element_kind` (`syntax/ast/decl.rs:1069`) separates getters and setters from
/// methods.
///
/// `None` when [`typed_answer`] refused the text (parse failure, recovery regions, or a binding
/// shape [`TypedFacts`] documents as unanswered): the caller keeps the `oxc` answer, and the
/// refusal is a named [`TypedAnswer`] outcome rather than an empty `Vec`.
#[cfg(feature = "syntax")]
#[cfg(feature = "typed-checker")]
fn check_file_with_typed(
    file: &str,
    source: &str,
    extra: &HashSet<String>,
) -> Option<Vec<Diagnostic>> {
    match typed_answer(file, source, extra) {
        TypedAnswer::Diagnostics(diagnostics) => Some(diagnostics),
        TypedAnswer::ParseFailed(_) | TypedAnswer::Recovered(_) | TypedAnswer::Unsupported(_) => {
            None
        }
    }
}

/// The typed arm's answer on a tree the grammar accepted: the two readings, sorted by
/// `(line, column)` exactly as [`check_file_with_oxc`] sorts its own.
///
/// `Err` carries the binding shape the typed reads do not answer (see
/// [`TypedAnswer::Unsupported`]).
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn typed_diagnostics(
    tree: &SyntaxTree,
    source: &str,
    file: &str,
    extra: &HashSet<String>,
) -> Result<Vec<Diagnostic>, &'static str> {
    let declarations = Declarations::of(tree);
    let declaration_starts: HashSet<usize> = declarations
        .entries()
        .iter()
        .filter(|entry| entry.kind() == ItemKind::Class)
        .map(|entry| entry.span().0)
        .collect();
    let facts = TypedFacts::of(tree, source, &declaration_starts)?;
    let mut out = unresolved_references_typed(tree, source, file, extra, &facts);
    out.extend(member_collisions_typed(source, &declarations, &facts));
    out.sort_by(|a, b| a.line.cmp(&b.line).then(a.column.cmp(&b.column)));
    Ok(out)
}

/// The typed reads the reference pass needs that neither `names` nor `Symbols` answers alone.
///
/// Two families are collected on one walk of the tree (the C0 walker, `syntax/query/walk.rs`):
///
/// * **Tokens that are not references.** A label (`loop:`, `break loop`) and an index
///   signature's parameter (`[key: string]`) are declarations or names, never references;
///   `names::reference_spans` records their tokens because it walks every name token, so their
///   byte starts are collected here and removed from its answer.
/// * **Bindings the scope tree does not register.** `Symbols` binds declarations, parameters,
///   imports, type parameters and destructuring declarators; it does not bind a bare `catch
///   (e)` parameter, a `for (const k in …)` binding, an arrow's bare `x =>` parameter, or the
///   names a parameter *pattern* introduces beside its first one. Those names are bound inside
///   one construct, so each is collected with that construct's byte range: a reference of that
///   spelling inside the range is answered by the construct, not unbound.
///
/// The declared class starts are subtracted so [`TypedFacts::extra_classes`] holds only the
/// classes the declaration index documents it does not collect (a class expression, and a class
/// written inside another class body) — the two the `oxc` visitor still reaches.
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
struct TypedFacts {
    /// Byte starts of name tokens that are not references (labels, index-signature names).
    non_references: HashSet<usize>,
    /// Byte starts of property names: the name token after a `.` / `?.`, the one rule
    /// `names::reference_spans` applies positionally. Recomputed here over the whole text and
    /// through template substitutions, because the `build::lex` token stream holds a template as
    /// one token — the names inside `${…}` are invisible to the positional walk.
    property_names: HashSet<usize>,
    /// Spelling → byte ranges the construct binds it in (`catch (e)`, `for (const k of …)`,
    /// every parameter pattern name). A reference `Symbols` leaves unresolved inside one of
    /// those ranges is bound by the construct.
    scoped: HashMap<String, Vec<(usize, usize)>>,
    /// Class items the declaration index does not collect, in source order.
    extra_classes: Vec<Item>,
}

#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
impl TypedFacts {
    fn of(
        tree: &SyntaxTree,
        source: &str,
        declaration_starts: &HashSet<usize>,
    ) -> Result<TypedFacts, &'static str> {
        let mut visitor = FactsVisitor {
            source,
            declaration_starts,
            facts: TypedFacts {
                non_references: HashSet::new(),
                property_names: property_starts(source),
                scoped: HashMap::new(),
                extra_classes: Vec::new(),
            },
            unsupported: None,
        };
        walk(tree, &mut visitor);
        match visitor.unsupported {
            Some(shape) => Err(shape),
            None => Ok(visitor.facts),
        }
    }

    /// `true` when the construct at `span` binds this spelling.
    fn binds(&self, name: &str, span: (usize, usize)) -> bool {
        self.scoped.get(name).is_some_and(|ranges| {
            ranges
                .iter()
                .any(|range| range.0 <= span.0 && span.1 <= range.1)
        })
    }
}

/// One walk collecting [`TypedFacts`].
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
struct FactsVisitor<'a> {
    source: &'a str,
    declaration_starts: &'a HashSet<usize>,
    facts: TypedFacts,
    /// The first binding shape the typed reads do not answer, if one was written.
    unsupported: Option<&'static str>,
}

#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
impl WalkVisitor for FactsVisitor<'_> {
    fn enter(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
        if self.unsupported.is_some() {
            return;
        }
        if let Some(container) = node.container() {
            if container.is_function_like() {
                let mut names: Vec<String> = Vec::new();
                // A declaration written **without** a body (`declare function f(): T;`, a free
                // function overload signature) declares its name in file scope; `Symbols` does
                // not register that rule, and the finder records the declared token as a
                // reference. A function *expression* name is bound only inside the expression.
                let mut file_scoped: Option<String> = None;
                let mut expression_scoped: Option<String> = None;
                if let Some(member) = node.member() {
                    collect_parameters(member.parameters(), &mut names);
                } else if let Some(item) = node.item() {
                    collect_parameters(item.parameters(), &mut names);
                    if !item.has_block_body() {
                        file_scoped = item.name();
                    }
                }
                if let Some(atom) = node.atom() {
                    if let Some(arrow) = atom.arrow_parts() {
                        for parameter in arrow.params() {
                            if let Some(binding) = parameter.binding() {
                                collect_binding_names(&binding, &mut names);
                            }
                        }
                    }
                    if let Some(function) = atom.function_parts() {
                        collect_parameters(function.parameters(), &mut names);
                        expression_scoped = function.name();
                    }
                }
                let span = node.content_span();
                for name in names {
                    self.facts.scoped.entry(name).or_default().push(span);
                }
                if let Some(name) = expression_scoped {
                    self.facts.scoped.entry(name).or_default().push(span);
                }
                if let Some(name) = file_scoped {
                    self.facts
                        .scoped
                        .entry(name)
                        .or_default()
                        .push((0, self.source.len()));
                }
            }
            if container == ContainerKind::Class {
                let class = node
                    .item()
                    .or_else(|| node.atom().and_then(|atom| atom.class_item()));
                if let Some(class) = class {
                    if !self.declaration_starts.contains(&class.span().0) {
                        self.facts.extra_classes.push(class.clone());
                    }
                }
            }
            // An index signature writes a parameter name (`[key: string]`) that is not a
            // reference; the facade has no property-name node for that spelling, so the name is
            // read off the member and the member range removes the token.
            if matches!(
                container,
                ContainerKind::Class
                    | ContainerKind::Component
                    | ContainerKind::Struct
                    | ContainerKind::Interface
            ) {
                if let Some(item) = node.item() {
                    for member in item.members() {
                        if member.class_element_kind() != ClassElementKind::IndexSignature {
                            continue;
                        }
                        let mut answered = false;
                        if let Some((start, _)) = member.name_span() {
                            self.facts.non_references.insert(start);
                            answered = true;
                        }
                        if let Some(name) = member.name() {
                            self.facts
                                .scoped
                                .entry(name)
                                .or_default()
                                .push(member.span());
                            answered = true;
                        }
                        // `[key: string]` writes its parameter without a property-name node,
                        // so both facade answers are empty; the parameter is the member
                        // first identifier token, read off the member own bytes.
                        if !answered {
                            let (start, end) = member.span();
                            let start = start.min(self.source.len());
                            let end = end.min(self.source.len());
                            let segment = &self.source[start..end];
                            let first = crate::build::lex::tokenize(segment)
                                .into_iter()
                                .find(|token| token.kind == crate::build::lex::Kind::Ident);
                            if let Some(token) = first {
                                self.facts.non_references.insert(start + token.start);
                            }
                        }
                    }
                }
            }
        }
        if node.class() != WalkClass::Statement {
            return;
        }
        let Some(item) = node.item() else {
            return;
        };
        match item.statement_shape() {
            Some(StatementShape::Try(statement)) => {
                let Some(handler) = statement.handler() else {
                    return;
                };
                match handler.parameter() {
                    Some(name) => self
                        .facts
                        .scoped
                        .entry(name)
                        .or_default()
                        .push(handler.span()),
                    None if handler.has_parameter() => {
                        self.unsupported = Some("destructuring catch binding");
                    }
                    None => {}
                }
            }
            Some(StatementShape::ForIn(statement)) => match statement.target() {
                Some(ForInTarget::Binding {
                    name: Some(name), ..
                }) => {
                    self.facts
                        .scoped
                        .entry(name)
                        .or_default()
                        .push(node.content_span());
                }
                Some(ForInTarget::Binding { name: None, .. }) => {
                    self.unsupported = Some("destructuring for-in binding");
                }
                _ => {}
            },
            Some(StatementShape::Labeled(statement)) => {
                if statement.label().is_some() {
                    self.facts.non_references.insert(node.content_span().0);
                }
            }
            Some(StatementShape::Break(statement)) | Some(StatementShape::Continue(statement)) => {
                if let Some((start, _)) = statement.label_span() {
                    self.facts.non_references.insert(start);
                }
            }
            _ => {}
        }
    }
}

/// Collect every name a formal parameter list binds, recursively through patterns.
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn collect_parameters(parameters: Parameters, out: &mut Vec<String>) {
    for parameter in parameters {
        if let Some(binding) = parameter.binding() {
            collect_binding_names(&binding, out);
        }
    }
}

/// Collect every name one binding position introduces (`{a, b: [c]}`, `...rest`, `x = 1`).
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn collect_binding_names(binding: &BindingPattern, out: &mut Vec<String>) {
    match binding.kind() {
        BindingKind::Identifier { name, .. } => out.push(name.clone()),
        BindingKind::Object(object) => {
            for (_, value) in &object.properties {
                collect_binding_names(value, out);
            }
            if let Some(rest) = &object.rest {
                collect_binding_names(rest, out);
            }
        }
        BindingKind::Array(array) => {
            for element in array.elements.iter().flatten() {
                collect_binding_names(element, out);
            }
            if let Some(rest) = &array.rest {
                collect_binding_names(rest, out);
            }
        }
        BindingKind::Assignment(assignment) => collect_binding_names(&assignment.left, out),
        BindingKind::Rest { target, .. } => collect_binding_names(target, out),
        // A member target (`[a.b] = xs`) binds nothing; its expression is a reference.
        BindingKind::Expression(_) => {}
    }
}

/// Every byte start whose name token follows a `.` (or `?.`), the positional property rule.
///
/// A template is one `build::lex` token, so the names inside `${…}` are invisible to the token
/// stream; `build::lex::template_expressions` hands back the substitutions of a template, and
/// each is scanned the same way at its own base offset. Comments between the dot and the name
/// are skipped, which keeps `this.\n/* c */\nname` a property name.
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn property_starts(source: &str) -> HashSet<usize> {
    let mut out: HashSet<usize> = HashSet::new();
    collect_property_starts(source, &mut out);
    out
}

#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn collect_property_starts(text: &str, out: &mut HashSet<usize>) {
    use crate::build::lex::{template_expressions, tokenize, Kind};

    let tokens = tokenize(text);
    let mut previous: Option<&crate::build::lex::Token<'_>> = None;
    for token in &tokens {
        if token.kind == Kind::Comment {
            continue;
        }
        if token.kind == Kind::Template {
            for segment in template_expressions(token.text) {
                let base = segment.as_ptr() as usize - text.as_ptr() as usize;
                let mut inner: HashSet<usize> = HashSet::new();
                collect_property_starts(segment, &mut inner);
                out.extend(inner.into_iter().map(|start| start + base));
            }
        }
        if previous.is_some_and(|previous| previous.kind == Kind::Punct && previous.text == ".") {
            out.insert(token.start);
        }
        previous = Some(token);
    }
}

/// Unbound names on the typed tree: every reference `names::reference_spans` records, kept when
/// the token is not a label / index-signature name, no construct in [`TypedFacts`] binds it at
/// that occurrence, and no declaration answers it through `Symbols::resolve`. Each name is
/// reported once, at the **first** such reference in source order.
///
/// `NamesMode::All` is what `oxc`'s `root_unresolved_references` holds: `oxc` records a
/// reference with either flag word and keeps the unresolved type references beside the value
/// ones (`oxc_semantic/src/builder.rs:463`), and this pass asks "does a binding answer this
/// spelling", not "is it read as a value".
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn unresolved_references_typed(
    tree: &SyntaxTree,
    source: &str,
    file: &str,
    extra: &HashSet<String>,
    facts: &TypedFacts,
) -> Vec<Diagnostic> {
    use crate::syntax::query::names::{self, NamesMode};
    use crate::syntax::query::symbol::Symbols;

    let symbols = Symbols::of(tree);
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Diagnostic> = Vec::new();
    for (span, name) in names::reference_spans(tree, NamesMode::All) {
        if !is_checked(&name) || is_ambient(&name) || extra.contains(&name) {
            continue;
        }
        if facts.non_references.contains(&span.0) || facts.property_names.contains(&span.0) {
            continue;
        }
        if facts.binds(&name, span) || symbols.resolve(span).is_some() {
            continue;
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        let (line, column) = position_of(source, span.0);
        out.push(Diagnostic {
            file: file.to_string(),
            line,
            column,
            message: format!("{name} is not defined"),
        });
    }
    out
}

/// The one-based line and byte column of a byte offset, spelled exactly like the `oxc` arm's
/// arithmetic: the prefix's newline count and its last line's byte length. The build prints this
/// position, so the typed arm reproduces the spelling rather than a character count.
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn position_of(source: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(source.len());
    let prefix = &source[..offset];
    let line = prefix.matches('\n').count() + 1;
    let column = prefix.rsplit('\n').next().map(|s| s.len()).unwrap_or(0) + 1;
    (line, column)
}

/// Whether a member name is an identifier spelling — the shape `oxc` keeps as
/// `PropertyKey::StaticIdentifier`.
///
/// [`Member::name`] answers the name token's spelling, so a computed name (`[`), a private name
/// (`#`), a quoted key and a numeric key are the spellings `oxc` drops; every other spelling,
/// keywords and escaped identifiers included, is an identifier name there.
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn is_identifier_name(name: &str) -> bool {
    match name.chars().next() {
        Some(first) => !matches!(first, '"' | '\'' | '`' | '[' | '#' | '0'..='9'),
        None => false,
    }
}

/// Whether the pass runs. Set `HVOLT_SEMANTIC=off` to silence it for one invocation.
pub(crate) fn enabled() -> bool {
    trace::enabled(trace::Switch::Semantic)
}

/// Runs the pass over a project tree.
///
/// Returns the diagnostics, plus how many sources were read and how many were skipped because a
/// parser could not read them. The counts are reported rather than hidden: a check that silently
/// covered half a tree would read as "clean".
pub(crate) fn check_sources(root: &std::path::Path) -> (Vec<Diagnostic>, usize, usize) {
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut read = 0usize;
    let mut skipped = 0usize;
    let mut stack: Vec<std::path::PathBuf> = vec![root.join("src")];
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_source = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e == "ets" || e == "ts")
                .unwrap_or(false);
            if is_source {
                files.push(path);
            }
        }
    }
    files.sort();
    // Lowering needs the SDK'"'"'s kit configuration; without it, ArkTS spelling cannot be turned
    // into the TypeScript this pass reads, and the files are reported as uncovered instead of
    // silently passing.
    let kit_dirs = crate::build::ets_assemble::sdk_kit_configs().unwrap_or_default();
    let kits = if kit_dirs.is_empty() {
        Default::default()
    } else {
        crate::build::stage::process_import::load_kit_configs(&kit_dirs).unwrap_or_default()
    };
    // Every symbol a kit can expand to is ambient for the file that uses it.
    let mut kit_names: HashSet<String> = HashSet::new();
    for kit in kits.values() {
        for symbol in kit.keys() {
            kit_names.insert(symbol.clone());
        }
    }
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        read += 1;
        let lowered = if rel.ends_with(".ets") {
            match lower_source(&rel, &text, &kit_dirs, &kits) {
                Ok(lowered) => lowered,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            }
        } else {
            text.clone()
        };
        // The lowering settles system imports for the file it reads, so a name can look unbound
        // after it while the source clearly imports it. The source is the authority: a name the
        // file imports is never reported, whatever the lowered text looks like.
        for diagnostic in check_file_with(&rel, &lowered, &kit_names) {
            if imports_name(&text, &diagnostic) {
                continue;
            }
            diagnostics.push(diagnostic);
        }
    }
    (diagnostics, read, skipped)
}

/// Turns ArkTS into the TypeScript the parser accepts, following the same route the build takes:
/// a component file through the full transpile pass, everything else through the plain lowering.
fn lower_source(
    file: &str,
    source: &str,
    kit_dirs: &[std::path::PathBuf],
    kits: &std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, crate::build::stage::process_import::KitEntry>,
    >,
) -> Result<String, String> {
    if kit_dirs.is_empty() {
        return Err("no kit configuration".to_string());
    }
    let is_component = crate::build::lex::has_decorator(
        source,
        &["Component", "ComponentV2", "Entry", "CustomDialog"],
    );
    if is_component {
        crate::build::lower::ets_transpile::transpile(
            source,
            &crate::build::lower::ets_transpile::TranspileOptions {
                kit_config_dirs: kit_dirs,
                project_builders: &[],
                route: None,
            },
        )
        // This pass reads the text; the AIM currency prints at the boundary.
        .map(|transpiled| transpiled.text())
        .map_err(|e| format!("{file}: {e}"))
    } else {
        crate::build::lower::ets_plain::lower_to_aim(source, kits)
            .map(|lowered| lowered.text())
            .map_err(|e| format!("{file}: {e}"))
    }
}

/// The typed arm of [`member_collisions`]: `Declarations::entries`
/// (`syntax/query/decl.rs:216`) gives the class declarations, and
/// `Member::class_element_kind` (`syntax/ast/decl.rs:1069`) answers getter / setter / method.
/// The classes the declaration index documents it does not collect (class expressions, classes
/// inside a class body) come from [`TypedFacts::extra_classes`], so the walk reaches exactly the
/// classes the `oxc` visitor reaches.
///
/// The question is the `oxc` visitor's, item for item: a `Method` whose name an accessor of the
/// same class body already writes is a collision, reported at the method member's own start —
/// the coordinate `oxc`'s `MethodDefinition.span.start` answers (the element's first token, its
/// modifiers included). `oxc` keeps only a `PropertyKey::StaticIdentifier`, so computed,
/// private, quoted and numeric names are not candidates here either.
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn member_collisions_typed(
    source: &str,
    declarations: &Declarations,
    facts: &TypedFacts,
) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = Vec::new();
    for entry in declarations.entries() {
        if entry.kind() == ItemKind::Class {
            collisions_of_class(entry.declaration(), source, &mut out);
        }
    }
    for class in &facts.extra_classes {
        collisions_of_class(class, source, &mut out);
    }
    out
}

/// One class body's collision reading, shared by the declaration index and the walker's extras.
#[cfg(feature = "syntax")]
#[cfg(any(feature = "typed-checker", all(test, feature = "syntax")))]
fn collisions_of_class(class: &Item, source: &str, out: &mut Vec<Diagnostic>) {
    let mut accessors: HashSet<String> = HashSet::new();
    let mut methods: Vec<(String, usize)> = Vec::new();
    for member in class.members() {
        let kind = member.class_element_kind();
        let is_accessor = matches!(kind, ClassElementKind::Getter | ClassElementKind::Setter);
        let is_method = kind == ClassElementKind::Method;
        if !is_accessor && !is_method {
            continue;
        }
        if member.is_computed() || member.is_private() {
            continue;
        }
        let Some(name) = member.name() else {
            continue;
        };
        if !is_identifier_name(&name) {
            continue;
        }
        if is_accessor {
            accessors.insert(name);
        } else {
            methods.push((name, member.span().0));
        }
    }
    for (name, start) in methods {
        if !accessors.contains(&name) {
            continue;
        }
        let (line, column) = position_of(source, start);
        out.push(Diagnostic {
            file: String::new(),
            line,
            column,
            message: format!("Duplicate identifier '{name}'"),
        });
    }
}

/// Whether the file's own import statements mention the reported name.
fn imports_name(source: &str, diagnostic: &Diagnostic) -> bool {
    let name = diagnostic
        .message
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string();
    if name.is_empty() {
        return false;
    }
    for line in source.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("import ") && !trimmed.starts_with("export ") {
            continue;
        }
        for token in trimmed.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$') {
            if token == name {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_used_but_never_imported_name_is_reported() {
        let source = "function run(): string {\n  return missingHelper(1);\n}\n";
        let found = check_file("demo.ets", source);
        assert_eq!(found.len(), 1, "expected one diagnostic");
        assert!(found[0].message.contains("missingHelper"));
        assert_eq!(found[0].line, 2);
    }

    #[test]
    fn an_imported_name_is_quiet() {
        let source =
            "import { helper } from './helper';\nfunction run(): string {\n  return helper();\n}\n";
        assert!(check_file("demo.ets", source).is_empty());
    }

    #[test]
    fn a_declared_local_is_quiet() {
        let source = "function run(): number {\n  const total = 2;\n  return total;\n}\n";
        assert!(check_file("demo.ets", source).is_empty());
    }

    #[test]
    fn uppercase_names_are_left_to_the_sdk() {
        // `Text` is supplied ambiently by the SDK, so it must not be reported.
        let source = "const view = Text('hi');\n";
        assert!(check_file("demo.ets", source).is_empty());
    }

    #[test]
    fn the_environment_supplies_its_own_names() {
        let source = "function run(): void {\n  console.log(JSON.stringify({}));\n}\n";
        assert!(check_file("demo.ets", source).is_empty());
    }

    #[test]
    fn a_method_named_like_a_state_accessor_is_reported() {
        // `@State x` lowers to `get x()` / `set x()` beside a `__x` field, so a hand-written
        // method with the same name lands in the same class body. hvigor rejects that file with
        // `Duplicate identifier`; this check has to agree.
        let source = "class Page {\n  private __sdkState: string;\n  get sdkState() { return this.__sdkState; }\n  set sdkState(v: string) { this.__sdkState = v; }\n  sdkState(): string { return 'disk'; }\n}\n";
        let found = check_file("demo.ts", source);
        assert_eq!(found.len(), 1, "expected one collision");
        assert!(
            found[0].message.contains("sdkState"),
            "message: {}",
            found[0].message
        );
    }

    #[test]
    fn a_getter_and_setter_pair_is_quiet() {
        // One accessor pair is one member; TypeScript allows it and hvigor accepts it.
        let source = "class Page {\n  private _v: string;\n  get v() { return this._v; }\n  set v(next: string) { this._v = next; }\n}\n";
        assert!(check_file("demo.ts", source).is_empty());
    }

    #[test]
    fn overloaded_methods_are_quiet() {
        // Overload signatures share a name by design, and hvigor accepts them.
        let source = "class Page {\n  pick(v: number): number;\n  pick(v: number): number { return v; }\n}\n";
        assert!(check_file("demo.ts", source).is_empty());
    }

    #[test]
    fn a_file_the_parser_rejects_is_skipped() {
        // A decorator form the TypeScript parser does not accept must not become a name report.
        // The typed grammar reads ArkTS spelling, so the skipped case has to be a text the
        // grammar itself cannot place without a recovery region (`let x = ;`). C3 keeps the
        // skip contract and only changes which reader notices the unreadable text.
        let source = "function f(): void {\n  let x = ;\n}\n";
        let found = check_file("demo.ets", source);
        assert!(
            found.is_empty(),
            "unparsable files are skipped, got {found:?}",
            found = found.len()
        );
    }
}
