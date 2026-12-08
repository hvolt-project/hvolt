//! P7 `settle_assembly`: the assembly-time rewrites, as AIM→AIM passes.
//!
//! D11-6b carried the six rewrites the staging applies to a file's *text* into the AIM by
//! re-reading the rewritten text with the shared front end (`ets_assemble::patch_touched_statements`).
//! That made every touched statement a reading of the staged text; this pass is the D11-6c-1
//! replacement. It takes the AIM the lowering produced, the build-side facts that decided the
//! rewrite (the request→url rules, the package urls a dynamic import resolves through, the
//! resource table, the component index), and rewrites the **nodes** so the writer reads the
//! rewrite's semantics directly and no second lowering sees the staged text.
//!
//! The staged text is still produced, byte for byte, by the text half of the pipeline until
//! D11-6c-2 closes it: the oracle's `actual.ts` is that text. This pass is therefore an
//! *additional* semantic carrier, and the A/B baseline is D11-6b's full direct delivery
//! (`512630c0`): a byte of `modules.abc` may not move.
//!
//! D11-6c-1 carried four of the six; D11-6c-1b carries the remaining two (`$r` and the dialog
//! builder) and the empty-file clause, so no rewrite stage re-reads the staged text any more
//! (`ets_assemble`'s six slots are still written, for the span map and for `actual.ts`, and the
//! plans beside them are what this pass applies).
//!
//! ## What each rewrite does to the tree
//!
//! | rewrite | text half (still the staged text) | this half (the writer's AIM) |
//! |---|---|---|
//! | imports / re-exports | `ets_transform::rewrite_imports` splits each clause by value/type, erases unread bindings, expands a `@kit.*` clause, adds the attribute class of an external component | the *plans* the text pass decided are applied to the module declarations: each clause becomes the statement(s) the text wrote, with the request the url rule resolved |
//! | entry re-root | `ets_transform::reroot_entry_requests` | a module entry's relative requests move under the source root |
//! | dynamic import | `rewrite_dynamic_package_imports` | an `import('…')`'s string becomes the package url |
//! | `$r` / `$rawfile` | `compile::ets_resources::rewrite` | the call becomes the resource object literal |
//! | dialog builder | `rewrite_dialog_builders` | the component call becomes the controller's construction (and the arrow the reference writes into the builder property) |
//! | `has_runtime_code` | `ets_transform::has_runtime_code` | the file's statement family decides the same question on the tree |
//!
//! ## Why the imports half consumes a plan rather than re-deriving one
//!
//! (The dialog builder and `$r` halves do the same: their rules live in the text pass, and the
//! plan is the decision as data — see [`DialogPlan`] and
//! [`crate::build::compile::ets_resources::ResourcePlan`].)
//!
//! A clause's fate is decided by rules that read the *program*: which local names the file reads
//! in a value position (`syntax::query::names`), whether the target module declares a name as a
//! type (`declares_type`), what a Kit's table says, which specifiers the external-component
//! table adds. Those rules already live in the text pass, and the staged text is judged against
//! the reference by them; re-implementing them here would be two engines that can disagree —
//! the drift the D11 contract forbids. The text pass therefore answers with a **plan** (the
//! statements it wrote) and this pass builds the AIM nodes natively, from the plan's fields, not
//! from its text. `D11-6C1-NATIVE-AIM.md` records the boundary.

use std::collections::HashSet;

use crate::aim::node as aim;
use crate::aim::span::AimSpan;

/// The keyword a planned statement is written with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PlannedKeyword {
    Import,
    Export,
}

/// One module declaration the text pass wrote in place of a source clause.
///
/// The fields are the clause's *semantics*: everything the module record reads (request,
/// bindings, value/type side, namespace, star) and nothing about its layout, quote style or
/// indentation. The text renderer keeps its own copy of the bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlannedStatement {
    pub(crate) keyword: PlannedKeyword,
    /// `import type …` / `export type …`.
    pub(crate) type_only: bool,
    /// `import X from …`'s local name.
    pub(crate) default: Option<String>,
    /// `(imported, local)` for an import, `(local, exported)` for a re-export.
    pub(crate) named: Vec<(String, String)>,
    /// `import * as ns` / `export * as ns`.
    pub(crate) namespace: Option<String>,
    /// `export * from …`.
    pub(crate) star: bool,
    /// The request the statement is addressed by (already resolved when the url rule resolved
    /// it — the same string the text wrote between the quotes).
    pub(crate) source: String,
    /// A re-export the source wrote above the file's first class: the lowering deferred it, and
    /// the reference emits declarations in source order, so the node goes back where it was
    /// written.
    pub(crate) early: bool,
}

/// What one source clause became: the statement(s) the text wrote, in order, plus the identity
/// of the clause they replaced.
///
/// `entries` empty means the text erased the statement; this pass removes the node, exactly as
/// the reference's import elision leaves nothing behind.
#[derive(Clone, Debug)]
pub(crate) struct ImportPlan {
    /// The clause this plan replaces: `true` for a re-export, `false` for an import.
    pub(crate) is_export: bool,
    /// The request as the source spelled it (the identity's request, not the resolved one).
    pub(crate) request: String,
    /// The source clause's own `import type` / `export type`.
    pub(crate) type_only: bool,
    pub(crate) default: Option<String>,
    pub(crate) named: Vec<(String, String)>,
    pub(crate) namespace: Option<String>,
    pub(crate) star: bool,
    pub(crate) entries: Vec<PlannedStatement>,
}

/// The fields a plan matches its source clause on. A clause's request, bindings and spelling are
/// what a rewrite preserves, so they identify it across the lowering without a source offset.
impl ImportPlan {
    fn matches(&self, statement: &ModuleIdentity) -> bool {
        self.is_export == statement.is_export
            && self.request == statement.request
            && self.type_only == statement.type_only
            && self.default == statement.default
            && self.named == statement.named
            && self.namespace == statement.namespace
            && self.star == statement.star
    }
}

/// The identity of one module declaration in the tree, in the same fields as [`ImportPlan`].
#[derive(PartialEq, Eq)]
struct ModuleIdentity {
    is_export: bool,
    request: String,
    type_only: bool,
    default: Option<String>,
    named: Vec<(String, String)>,
    namespace: Option<String>,
    star: bool,
}

fn identity(statement: &aim::Statement) -> Option<ModuleIdentity> {
    let aim::Statement::ModuleDeclaration(declaration) = statement else {
        return None;
    };
    match declaration {
        aim::ModuleDeclaration::Import(import) => {
            let mut named = Vec::new();
            let mut default = None;
            let mut namespace = None;
            for specifier in &import.specifiers {
                match specifier {
                    aim::ImportSpecifier::Named {
                        imported, local, ..
                    } => {
                        named.push((imported.clone(), local.clone()));
                    }
                    aim::ImportSpecifier::Default { local, .. } => default = Some(local.clone()),
                    aim::ImportSpecifier::Namespace { local, .. } => {
                        namespace = Some(local.clone())
                    }
                }
            }
            Some(ModuleIdentity {
                is_export: false,
                request: import.source.clone(),
                type_only: import.is_type_only,
                default,
                named,
                namespace,
                star: false,
            })
        }
        aim::ModuleDeclaration::ExportNamed(export) => {
            let source = export.source.clone()?;
            Some(ModuleIdentity {
                is_export: true,
                request: source,
                type_only: export.type_only,
                default: None,
                named: export.specifiers.clone(),
                namespace: None,
                star: false,
            })
        }
        aim::ModuleDeclaration::ExportAll(export) => Some(ModuleIdentity {
            is_export: true,
            request: export.source.clone(),
            type_only: false,
            default: None,
            named: Vec::new(),
            namespace: export.exported.clone(),
            star: true,
        }),
        _ => None,
    }
}

/// Build the AIM node one planned statement stands for.
fn statement_of(planned: &PlannedStatement, span: AimSpan) -> aim::Statement {
    match planned.keyword {
        PlannedKeyword::Import => {
            let mut specifiers: Vec<aim::ImportSpecifier> = Vec::new();
            if let Some(namespace) = &planned.namespace {
                specifiers.push(aim::ImportSpecifier::Namespace {
                    local: namespace.clone(),
                    value_used: !planned.type_only,
                });
            } else {
                if let Some(default) = &planned.default {
                    specifiers.push(aim::ImportSpecifier::Default {
                        local: default.clone(),
                        value_used: !planned.type_only,
                    });
                }
                for (imported, local) in &planned.named {
                    specifiers.push(aim::ImportSpecifier::Named {
                        imported: imported.clone(),
                        local: local.clone(),
                        value_used: !planned.type_only,
                    });
                }
            }
            // The reference's two facts, from the one the plan wrote: a type-only clause binds
            // nothing at run time, a value clause runs; a clause with no binding at all is a
            // side-effect import and runs unconditionally (`record.rs::module_record`,
            // `aim::pass::imports`).
            let runtime_referenced = !planned.type_only;
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::Import(
                aim::ImportDeclaration {
                    specifiers,
                    source: planned.source.clone(),
                    is_type_only: planned.type_only,
                    runtime_referenced,
                    with_entries: Vec::new(),
                    with_keyword: None,
                    span,
                },
            ))
        }
        PlannedKeyword::Export => {
            if planned.star {
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportAll(
                    aim::ExportAllDeclaration {
                        source: planned.source.clone(),
                        exported: planned.namespace.clone(),
                        span,
                    },
                ))
            } else {
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(
                    aim::ExportNamedDeclaration {
                        declaration: None,
                        specifiers: planned.named.clone(),
                        source: Some(planned.source.clone()),
                        type_only: planned.type_only,
                        span,
                    },
                ))
            }
        }
    }
}

fn is_class(statement: &aim::Statement) -> bool {
    matches!(
        statement,
        aim::Statement::Declaration(aim::Declaration::Class(_))
    )
}

/// Replace every module declaration the text pass rewrote with the planned nodes.
///
/// The matched clauses are consumed in file order; a clause the plan list does not name is left
/// as the lowering read it. Answers how many statements the pass touched (the `edits` reading).
pub(crate) fn settle_imports(file: &mut aim::AimFile, plans: &[ImportPlan]) -> usize {
    if plans.is_empty() {
        return 0;
    }
    let mut next = 0usize;
    let mut rebuild: Vec<aim::Statement> = Vec::with_capacity(file.statements.len());
    // A re-export the source wrote above the file's first class is put back there: the
    // lowering defers `export { … }` clauses it cannot resolve yet, and the reference emits
    // declarations in source order (`ets_transform::rewrite_imports`'s early blocks).
    let mut early: Vec<aim::Statement> = Vec::new();
    let mut first_class: Option<usize> = None;
    let mut edits = 0usize;
    for statement in file.statements.drain(..) {
        let stmt_identity = identity(&statement);
        let matched = next < plans.len()
            && stmt_identity
                .as_ref()
                .is_some_and(|identity| plans[next].matches(identity));
        // The direct AIM construction may already carry the plan's single expanded clause
        // (the kit import lowered to its underlying module before this pass runs). The cursor
        // still advances past that plan — the statement is the plan's own output, so it stays
        // as written and the following plans (the kit re-export expansions) keep their turn.
        if !matched
            && next < plans.len()
            && plans[next].entries.len() == 1
            && stmt_identity.as_ref().is_some_and(|sid| {
                identity(&statement_of(&plans[next].entries[0], AimSpan::new(0, 0)))
                    .is_some_and(|pid| pid == *sid)
            })
        {
            next += 1;
            if first_class.is_none() && is_class(&statement) {
                first_class = Some(rebuild.len());
            }
            rebuild.push(statement);
            continue;
        }
        if matched {
            let span = match &statement {
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::Import(import)) => {
                    import.span
                }
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                    export.span
                }
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportAll(export)) => {
                    export.span
                }
                _ => AimSpan::new(0, 0),
            };
            for planned in &plans[next].entries {
                let node = statement_of(planned, span);
                if planned.early {
                    early.push(node);
                } else {
                    rebuild.push(node);
                }
            }
            next += 1;
            edits += 1;
            continue;
        }
        if first_class.is_none() && is_class(&statement) {
            first_class = Some(rebuild.len());
        }
        rebuild.push(statement);
    }
    if !early.is_empty() {
        let at = first_class.unwrap_or(rebuild.len());
        for (offset, node) in early.into_iter().enumerate() {
            rebuild.insert(at + offset, node);
        }
    }
    file.statements = rebuild;
    edits
}

/// Re-root an entry module's relative requests under the source root (the flat layout's
/// counterpart of the reference's `<module>/src/main/ets` tree).
///
/// Only a request still written `./…` is re-rooted; one the import half resolved is a module url
/// by then, and one that already names the root is left alone so the pass is idempotent — the
/// same rules `ets_transform::reroot_entry_requests` applies to the text.
pub(crate) fn settle_reroot(file: &mut aim::AimFile) -> usize {
    let root = crate::build::compile::abc_compile::MODULE_SOURCE_ROOT;
    let mut edits = 0usize;
    let mut reroot = |request: &mut String| {
        let Some(rest) = request.strip_prefix("./") else {
            return;
        };
        let rooted = root_with(root, rest);
        if rooted.is_none() {
            return;
        }
        *request = format!("./{root}/{rest}");
        edits += 1;
    };
    for statement in &mut file.statements {
        let aim::Statement::ModuleDeclaration(declaration) = statement else {
            continue;
        };
        match declaration {
            aim::ModuleDeclaration::Import(import) => reroot(&mut import.source),
            aim::ModuleDeclaration::ExportNamed(export) => {
                if let Some(source) = &mut export.source {
                    reroot(source);
                }
            }
            aim::ModuleDeclaration::ExportAll(export) => reroot(&mut export.source),
            _ => {}
        }
    }
    edits
}

/// `None` when `rest` already names the source root.
fn root_with(root: &str, rest: &str) -> Option<()> {
    if rest == root || rest.starts_with(&format!("{root}/")) {
        return None;
    }
    Some(())
}

/// Resolve a package dynamic import's request to the url the runtime loads.
///
/// The text pass's `rewrite_dynamic_package_imports` walks the same `import('…')` calls and
/// asks the same package table; only the string's value carries into the AIM (spans are the
/// literal's own).
pub(crate) fn settle_dynamic_imports(
    file: &mut aim::AimFile,
    url_of: &dyn Fn(&str) -> Option<String>,
) -> usize {
    let mut edits = 0usize;
    walk_file_expressions(file, &mut |expression| {
        let aim::Expression::Import(import) = expression else {
            return;
        };
        let aim::Expression::String(literal) = import.source.as_mut() else {
            return;
        };
        let Some(url) = url_of(&literal.value) else {
            return;
        };
        literal.value = url;
        edits += 1;
    });
    edits
}

/// Visit every expression in a whole file: its statements and the `@Component` structs carried
/// beside them.
///
/// The structs are not statements (a component is a platform fact, not a source declaration), so
/// a rewrite that has to reach the code generated for one — the component transform's command
/// style body, where a `$r` call or a dialog construction lives — must walk them separately.
/// Their *field initialisers* are raw source text in AIM (`StateField::initial`), so they have no
/// expression to rewrite; nothing here can reach one.
pub(crate) fn walk_file_expressions(
    file: &mut aim::AimFile,
    visit: &mut impl FnMut(&mut aim::Expression),
) {
    walk_expressions_mut(&mut file.statements, visit);
    for component in &mut file.components {
        for decorator in &mut component.decorators {
            for argument in &mut decorator.arguments {
                walk_expression(argument, visit);
            }
        }
        for method in &mut component.methods {
            if let Some(body) = &mut method.body {
                walk_expressions_mut(&mut body.statements, visit);
            }
        }
        for lifecycle in &mut component.lifecycle {
            if let Some(body) = &mut lifecycle.body {
                walk_expressions_mut(&mut body.statements, visit);
            }
        }
        for item in &mut component.build {
            walk_frame_item(item, visit);
        }
    }
}

/// Visit the expressions one build-body item holds. Attribute arguments are not modelled (see
/// `ets2aim::build`'s docs), so the chain contributes nothing here.
fn walk_frame_item(item: &mut aim::FrameItem, visit: &mut impl FnMut(&mut aim::Expression)) {
    match item {
        aim::FrameItem::Frame(frame) => walk_frame(frame, visit),
        aim::FrameItem::If(branching) => {
            for branch in &mut branching.branches {
                if let Some(condition) = &mut branch.condition {
                    walk_expression(condition, visit);
                }
                for item in &mut branch.body {
                    walk_frame_item(item, visit);
                }
            }
        }
        aim::FrameItem::Loop(looped) => {
            walk_expression(&mut looped.source, visit);
            if let Some(key) = &mut looped.key {
                walk_expression(key, visit);
            }
            for item in &mut looped.body {
                walk_frame_item(item, visit);
            }
        }
        aim::FrameItem::Repeat(repeat) => {
            for argument in &mut repeat.source {
                walk_expression(argument, visit);
            }
            for link in &mut repeat.links {
                for argument in &mut link.arguments {
                    walk_expression(argument, visit);
                }
                if let Some(body) = &mut link.body {
                    for item in body {
                        walk_frame_item(item, visit);
                    }
                }
            }
        }
        aim::FrameItem::Statement(statement) => {
            walk_expressions_mut(std::slice::from_mut(statement), visit);
        }
    }
}

fn walk_frame(frame: &mut aim::Frame, visit: &mut impl FnMut(&mut aim::Expression)) {
    for argument in &mut frame.construct_params {
        walk_expression(argument, visit);
    }
    if let Some(generator) = &mut frame.param_generator {
        if let Some(body) = &mut generator.body {
            walk_expressions_mut(&mut body.statements, visit);
        }
    }
    for child in &mut frame.children {
        walk_frame_item(child, visit);
    }
}

/// Visit every expression in a statement list, in source order, entering expression positions
/// (but not declarations' binding patterns, which carry no expression the rewrites touch).
///
/// The walk is exhaustive on [`aim::Expression`], so a new variant cannot be silently skipped
/// (the rule `aim/pass/mod.rs` states for the pass framework).
pub(crate) fn walk_expressions_mut(
    statements: &mut [aim::Statement],
    visit: &mut impl FnMut(&mut aim::Expression),
) {
    for statement in statements {
        walk_statement(statement, visit);
    }
}

fn walk_statement(statement: &mut aim::Statement, visit: &mut impl FnMut(&mut aim::Expression)) {
    use aim::Statement as S;
    match statement {
        S::Block(block) => walk_expressions_mut(&mut block.statements, visit),
        S::Expression(statement) => walk_expression(&mut statement.expression, visit),
        S::Return(statement) => {
            if let Some(argument) = &mut statement.argument {
                walk_expression(argument, visit);
            }
        }
        S::Throw(statement) => walk_expression(&mut statement.argument, visit),
        S::If(statement) => {
            walk_expression(&mut statement.test, visit);
            walk_statement(&mut statement.consequent, visit);
            if let Some(alternate) = &mut statement.alternate {
                walk_statement(alternate, visit);
            }
        }
        S::For(statement) => {
            if let Some(init) = &mut statement.init {
                match init {
                    aim::ForInit::VariableDeclaration(declaration) => {
                        walk_variable_declaration(declaration, visit)
                    }
                    aim::ForInit::Expression(expression) => walk_expression(expression, visit),
                }
            }
            if let Some(test) = &mut statement.test {
                walk_expression(test, visit);
            }
            if let Some(update) = &mut statement.update {
                walk_expression(update, visit);
            }
            walk_statement(&mut statement.body, visit);
        }
        S::ForIn(statement) => {
            walk_expression(&mut statement.right, visit);
            walk_statement(&mut statement.body, visit);
        }
        S::ForOf(statement) => {
            walk_expression(&mut statement.right, visit);
            walk_statement(&mut statement.body, visit);
        }
        S::While(statement) => {
            walk_expression(&mut statement.test, visit);
            walk_statement(&mut statement.body, visit);
        }
        S::DoWhile(statement) => {
            walk_statement(&mut statement.body, visit);
            walk_expression(&mut statement.test, visit);
        }
        S::Switch(statement) => {
            walk_expression(&mut statement.discriminant, visit);
            for case in &mut statement.cases {
                if let Some(test) = &mut case.test {
                    walk_expression(test, visit);
                }
                walk_expressions_mut(&mut case.statements, visit);
            }
        }
        S::Try(statement) => {
            walk_expressions_mut(&mut statement.block.statements, visit);
            if let Some(handler) = &mut statement.handler {
                walk_expressions_mut(&mut handler.body.statements, visit);
            }
            if let Some(finalizer) = &mut statement.finalizer {
                walk_expressions_mut(&mut finalizer.statements, visit);
            }
        }
        S::Labeled(statement) => walk_statement(&mut statement.body, visit),
        S::With(statement) => {
            walk_expression(&mut statement.object, visit);
            walk_statement(&mut statement.body, visit);
        }
        S::Declaration(declaration) => walk_declaration(declaration, visit),
        S::ModuleDeclaration(declaration) => match declaration {
            aim::ModuleDeclaration::ExportNamed(export) => {
                if let Some(declaration) = &mut export.declaration {
                    walk_declaration(declaration, visit);
                }
            }
            aim::ModuleDeclaration::ExportDefault(export) => match &mut export.declaration {
                aim::ExportDefaultDeclarationKind::Function(function) => {
                    if let Some(body) = &mut function.body {
                        walk_expressions_mut(&mut body.statements, visit);
                    }
                }
                aim::ExportDefaultDeclarationKind::Class(class) => {
                    walk_class(class, visit);
                }
                aim::ExportDefaultDeclarationKind::Expression(expression) => {
                    walk_expression(expression, visit)
                }
            },
            _ => {}
        },
        _ => {}
    }
}

fn walk_variable_declaration(
    declaration: &mut aim::VariableDeclaration,
    visit: &mut impl FnMut(&mut aim::Expression),
) {
    for declarator in &mut declaration.declarations {
        if let Some(init) = &mut declarator.init {
            walk_expression(init, visit);
        }
    }
}

fn walk_declaration(
    declaration: &mut aim::Declaration,
    visit: &mut impl FnMut(&mut aim::Expression),
) {
    use aim::Declaration as D;
    match declaration {
        D::Variable(declaration) => walk_variable_declaration(declaration, visit),
        D::Function(function) => {
            if let Some(body) = &mut function.body {
                walk_expressions_mut(&mut body.statements, visit);
            }
        }
        D::Class(class) => walk_class(class, visit),
        D::Using(declaration) => {
            for declarator in &mut declaration.declarations {
                if let Some(init) = &mut declarator.init {
                    walk_expression(init, visit);
                }
            }
        }
        D::Enum(declaration) => {
            for member in &mut declaration.members {
                if let Some(init) = &mut member.init {
                    walk_expression(init, visit);
                }
            }
        }
        D::Namespace(declaration) => walk_expressions_mut(&mut declaration.body, visit),
        // A TypeScript-only declaration holds no expression: its payload is the binding name
        // and the range (`aim::InterfaceDeclaration`), and AIM models no type position (S9).
        D::Interface(_) | D::TypeAlias(_) => {}
    }
}

fn walk_class(class: &mut aim::ClassDeclaration, visit: &mut impl FnMut(&mut aim::Expression)) {
    for element in &mut class.members {
        match element {
            aim::ClassElement::Method(method) => {
                if let Some(body) = &mut method.body {
                    walk_expressions_mut(&mut body.statements, visit);
                }
            }
            aim::ClassElement::Property(property) => {
                if let Some(init) = &mut property.init {
                    walk_expression(init, visit);
                }
            }
            aim::ClassElement::StaticBlock(block) => {
                walk_expressions_mut(&mut block.body, visit);
            }
            aim::ClassElement::Accessor(_) => {}
        }
    }
}

/// Visit the node, then its children. The pre-order call is what a rewrite site needs (it hands
/// the node itself over), and children are visited so a site nested in a larger expression is
/// reached.
pub(crate) fn walk_expression(
    expression: &mut aim::Expression,
    visit: &mut impl FnMut(&mut aim::Expression),
) {
    visit(expression);
    use aim::Expression as E;
    match expression {
        E::Template(template) => {
            for expression in &mut template.expressions {
                walk_expression(expression, visit);
            }
        }
        E::Array(array) => {
            for element in &mut array.elements {
                match element {
                    aim::ArrayElement::Expression(expression) => walk_expression(expression, visit),
                    aim::ArrayElement::Spread(spread) => {
                        walk_expression(&mut spread.argument, visit)
                    }
                    aim::ArrayElement::Elision(_) => {}
                }
            }
        }
        E::Arrow(arrow) => match &mut arrow.body {
            aim::ArrowBody::Block(block) => walk_expressions_mut(&mut block.statements, visit),
            aim::ArrowBody::Expression(expression) => walk_expression(expression, visit),
        },
        E::Assignment(assignment) => walk_expression(&mut assignment.right, visit),
        E::Await(await_) => walk_expression(&mut await_.argument, visit),
        E::Binary(binary) => {
            walk_expression(&mut binary.left, visit);
            walk_expression(&mut binary.right, visit);
        }
        E::Call(call) => {
            walk_expression(&mut call.callee, visit);
            for argument in &mut call.arguments {
                if let aim::Argument::Expression(expression) = argument {
                    walk_expression(expression, visit);
                }
            }
        }
        E::Chain(chain) => walk_expression(&mut chain.expression, visit),
        E::Conditional(conditional) => {
            walk_expression(&mut conditional.test, visit);
            walk_expression(&mut conditional.consequent, visit);
            walk_expression(&mut conditional.alternate, visit);
        }
        E::Function(function) => {
            walk_expressions_mut(&mut function.body.statements, visit);
        }
        E::Import(import) => walk_expression(&mut import.source, visit),
        E::Logical(logical) => {
            walk_expression(&mut logical.left, visit);
            walk_expression(&mut logical.right, visit);
        }
        E::New(new) => {
            walk_expression(&mut new.callee, visit);
            for argument in &mut new.arguments {
                walk_expression(argument, visit);
            }
        }
        E::Object(object) => {
            for property in &mut object.properties {
                if let Some(value) = &mut property.value {
                    walk_expression(value, visit);
                }
            }
        }
        E::Parenthesized(parenthesized) => walk_expression(&mut parenthesized.expression, visit),
        E::Sequence(sequence) => {
            for expression in &mut sequence.expressions {
                walk_expression(expression, visit);
            }
        }
        E::TaggedTemplate(tagged) => {
            walk_expression(&mut tagged.tag, visit);
            for expression in &mut tagged.quasi.expressions {
                walk_expression(expression, visit);
            }
        }
        E::Unary(unary) => walk_expression(&mut unary.argument, visit),
        E::Update(update) => walk_expression(&mut update.argument, visit),
        E::Yield(yield_) => {
            if let Some(argument) = &mut yield_.argument {
                walk_expression(argument, visit);
            }
        }
        E::TsAs(as_) => walk_expression(&mut as_.expression, visit),
        E::TsSatisfies(satisfies) => walk_expression(&mut satisfies.expression, visit),
        E::TsTypeAssertion(assertion) => walk_expression(&mut assertion.expression, visit),
        E::TsNonNull(non_null) => walk_expression(&mut non_null.expression, visit),
        E::ComputedMember(member) => {
            walk_expression(&mut member.object, visit);
            walk_expression(&mut member.expression, visit);
        }
        E::StaticMember(member) => walk_expression(&mut member.object, visit),
        E::PrivateField(field) => walk_expression(&mut field.object, visit),
        E::Class(class) => walk_class(&mut class.class, visit),
        E::JsxElement(_) | E::JsxFragment(_) => {}
        _ => {}
    }
}

/// `true` when the file declares anything a running program can observe — the tree-side answer
/// to `ets_transform::has_runtime_code`, asked on the settled tree instead of on the text.
///
/// The families that erase are the reference's: an `interface` / `type` alias (AIM's
/// `Declaration::Interface` / `Declaration::TypeAlias`, bare or behind an `export`), an
/// `import type`, an `export type` or an empty export, an empty statement, and a directive
/// prologue. Everything else keeps the module. The text half answers
/// `None` when the text does not parse and the caller then keeps the module; there is no such
/// state here, because the tree exists only for a file that lowered.
#[expect(deprecated)]
pub(crate) fn has_runtime_code(file: &aim::AimFile) -> bool {
    for statement in &file.statements {
        let erased = match statement {
            // `interface` / `type` alias: AIM's transparent carrier for the declarations it has
            // no node for, and the reference emits nothing for either.
            aim::Statement::PendingDeclaration(_) => true,
            aim::Statement::Empty(_) => true,
            // `interface` / `type`: a declaration a running program cannot observe, so it keeps
            // the module only if something else does.
            aim::Statement::Declaration(
                aim::Declaration::Interface(_) | aim::Declaration::TypeAlias(_),
            ) => true,
            aim::Statement::ModuleDeclaration(declaration) => match declaration {
                // A side-effect import runs code elsewhere, so it keeps the module.
                aim::ModuleDeclaration::Import(import) => import.is_type_only,
                aim::ModuleDeclaration::ExportNamed(export) => {
                    export.type_only
                        // `export interface I {}` / `export type A = B`: the wrapper exports a
                        // declaration the reference emits nothing for.
                        || matches!(
                            export.declaration.as_deref(),
                            Some(aim::Declaration::Interface(_) | aim::Declaration::TypeAlias(_))
                        )
                        || (export.declaration.is_none()
                            && export.source.is_none()
                            && export.specifiers.is_empty())
                }
                _ => false,
            },
            // A directive prologue (`"use strict"`) is not a runtime declaration.
            aim::Statement::Expression(expression) => {
                matches!(expression.expression, aim::Expression::String(_))
            }
            _ => false,
        };
        if !erased {
            return true;
        }
    }
    false
}

/// Every request a file's module declarations name, for the value-position resolution the
/// import plan needs (kept for the caller's own reporting).
#[allow(dead_code)]
pub(crate) fn requests(file: &aim::AimFile) -> HashSet<String> {
    let mut out = HashSet::new();
    for statement in &file.statements {
        if let Some(identity) = identity(statement) {
            out.insert(identity.request);
        }
    }
    out
}
// ---------------------------------------------------------------------------
// `$r` / `$rawfile`: the resource object literal
// ---------------------------------------------------------------------------

/// The span of one expression node (every variant carries one; `body/walker`'s `expr_span` is
/// private to the writer, so the pass keeps its own copy).
pub(crate) fn span_of(expression: &aim::Expression) -> AimSpan {
    use aim::Expression::*;
    match expression {
        Boolean(v) => v.span,
        Null(v) => v.span,
        Numeric(v) => v.span,
        BigInt(v) => v.span,
        RegExp(v) => v.span,
        String(v) => v.span,
        Template(v) => v.span,
        Identifier(v) => v.span,
        MetaProperty(v) => v.span,
        Super(v) => v.span,
        Array(v) => v.span,
        Arrow(v) => v.span,
        Assignment(v) => v.span,
        Await(v) => v.span,
        Binary(v) => v.span,
        Call(v) => v.span,
        Chain(v) => v.span,
        Class(v) => v.span,
        Conditional(v) => v.span,
        Function(v) => v.span,
        Import(v) => v.span,
        Logical(v) => v.span,
        New(v) => v.span,
        Object(v) => v.span,
        Parenthesized(v) => v.span,
        Sequence(v) => v.span,
        TaggedTemplate(v) => v.span,
        This(v) => v.span,
        Unary(v) => v.span,
        Update(v) => v.span,
        Yield(v) => v.span,
        PrivateIn(v) => v.span,
        JsxElement(v) => v.span,
        JsxFragment(v) => v.span,
        TsAs(v) => v.span,
        TsSatisfies(v) => v.span,
        TsTypeAssertion(v) => v.span,
        TsNonNull(v) => v.span,
        TsInstantiation(v) => v.span,
        ComputedMember(v) => v.span,
        StaticMember(v) => v.span,
        PrivateField(v) => v.span,
    }
}

fn set_span_of(expression: &mut aim::Expression, span: AimSpan) {
    use aim::Expression::*;
    match expression {
        Boolean(v) => v.span = span,
        Null(v) => v.span = span,
        Numeric(v) => v.span = span,
        BigInt(v) => v.span = span,
        RegExp(v) => v.span = span,
        String(v) => v.span = span,
        Template(v) => v.span = span,
        Identifier(v) => v.span = span,
        MetaProperty(v) => v.span = span,
        Super(v) => v.span = span,
        Array(v) => v.span = span,
        Arrow(v) => v.span = span,
        Assignment(v) => v.span = span,
        Await(v) => v.span = span,
        Binary(v) => v.span = span,
        Call(v) => v.span = span,
        Chain(v) => v.span = span,
        Class(v) => v.span = span,
        Conditional(v) => v.span = span,
        Function(v) => v.span = span,
        Import(v) => v.span = span,
        Logical(v) => v.span = span,
        New(v) => v.span = span,
        Object(v) => v.span = span,
        Parenthesized(v) => v.span = span,
        Sequence(v) => v.span = span,
        TaggedTemplate(v) => v.span = span,
        This(v) => v.span = span,
        Unary(v) => v.span = span,
        Update(v) => v.span = span,
        Yield(v) => v.span = span,
        PrivateIn(v) => v.span = span,
        JsxElement(v) => v.span = span,
        JsxFragment(v) => v.span = span,
        TsAs(v) => v.span = span,
        TsSatisfies(v) => v.span = span,
        TsTypeAssertion(v) => v.span = span,
        TsNonNull(v) => v.span = span,
        TsInstantiation(v) => v.span = span,
        ComputedMember(v) => v.span = span,
        StaticMember(v) => v.span = span,
        PrivateField(v) => v.span = span,
    }
}

/// Move every expression span in a subtree by `delta`.
///
/// A copied argument keeps its own internal layout (the loader copies the written text), so the
/// subtree only has to answer "where does this node sit relative to the copied range's start".
/// Statement spans inside an arrow argument are not shifted; the resource arguments that
/// actually occur are value expressions (`item.name`, `this.icon`), and a statement inside one
/// would be a shape the text pass's own `params.join(", ")` cannot carry either.
fn shift_expression_spans(expression: &mut aim::Expression, delta: i64) {
    walk_expression(expression, &mut |node| {
        let span = span_of(node);
        set_span_of(
            node,
            AimSpan::new(
                (span.start as i64 + delta).clamp(0, u32::MAX as i64) as u32,
                (span.end as i64 + delta).clamp(0, u32::MAX as i64) as u32,
            ),
        );
    });
}

/// The content offset of a node span, whichever coordinate system it is in: the first lowering's
/// spans are opened offsets (below `base`), a statement D11-6b re-read carries `base + staged`.
fn content_offset(offset: u32, base: u32, content_of: &dyn Fn(u32) -> u32) -> u32 {
    if offset >= base {
        offset - base
    } else {
        content_of(offset)
    }
}

/// One planned `$r` / `$rawfile` site: the object literal the loader writes, as nodes.
fn resource_object(
    plan: &crate::build::compile::ets_resources::ResourcePlan,
    arguments: &[aim::Argument],
    base: u32,
    content_of: &dyn Fn(u32) -> u32,
) -> Option<aim::Expression> {
    use crate::build::compile::ets_resources::ResourcePlanKind;
    let Some(kind) = &plan.kind else {
        return None;
    };
    let layout = &plan.layout;
    let anchor = base + plan.final_start as u32;
    let at = |range: (usize, usize)| AimSpan::new(anchor + range.0 as u32, anchor + range.1 as u32);
    // The arguments the loader copies into `params`: a `$r` call's arguments after the key, a
    // `$rawfile(<expression>)` call's every argument, and none for a raw file name.
    let copied: &[aim::Argument] = match kind {
        ResourcePlanKind::Named { .. } => arguments.get(1..).unwrap_or_default(),
        ResourcePlanKind::RawFileValue => arguments,
        ResourcePlanKind::RawFileName { .. } => &[],
    };
    if copied.len() != layout.param_elements.len() {
        // The tree's argument list and the plan disagree; leaving the call alone is the only
        // faithful answer (the A/B reading shows it rather than hiding it).
        return None;
    }
    let mut elements: Vec<aim::ArrayElement> = Vec::with_capacity(copied.len());
    if let ResourcePlanKind::RawFileName { name } = kind {
        let span = layout.raw_name.map(at).unwrap_or_else(|| at((0, 0)));
        elements.push(aim::ArrayElement::Expression(aim::Expression::String(
            aim::StringLiteral {
                value: name.clone(),
                span,
            },
        )));
    } else {
        for (argument, element) in copied.iter().zip(&layout.param_elements) {
            let aim::Argument::Expression(expression) = argument else {
                return None;
            };
            let mut expression = expression.clone();
            // The copied text keeps the argument's internal layout, so the subtree only moves:
            // its start goes to the fragment's element position.
            let start = span_of(&expression).start;
            let delta =
                anchor as i64 + element.0 as i64 - content_offset(start, base, content_of) as i64;
            shift_expression_spans(&mut expression, delta);
            elements.push(aim::ArrayElement::Expression(expression));
        }
    }
    let params = aim::Expression::Array(aim::ArrayExpression {
        elements,
        span: at(layout.params),
    });
    let id = match kind {
        ResourcePlanKind::Named { id, .. } => aim::Expression::Numeric(aim::NumericLiteral {
            raw: id.to_string(),
            span: at(layout.id),
        }),
        ResourcePlanKind::RawFileName { .. } => aim::Expression::Numeric(aim::NumericLiteral {
            raw: String::from("0"),
            span: at(layout.id),
        }),
        ResourcePlanKind::RawFileValue => aim::Expression::Unary(aim::UnaryExpression {
            operator: String::from("-"),
            argument: Box::new(aim::Expression::Numeric(aim::NumericLiteral {
                raw: String::from("1"),
                span: layout.negative.map(at).unwrap_or_else(|| at(layout.id)),
            })),
            span: at(layout.id),
        }),
    };
    let code = match kind {
        ResourcePlanKind::Named { code, .. } => *code,
        _ => 30000,
    };
    let type_member = aim::Expression::Numeric(aim::NumericLiteral {
        raw: code.to_string(),
        span: at(layout.type_member),
    });
    let bundle = aim::Expression::String(aim::StringLiteral {
        value: plan.bundle.clone(),
        span: at(layout.bundle),
    });
    let module_name = aim::Expression::String(aim::StringLiteral {
        value: plan.module.clone(),
        span: at(layout.module),
    });
    let property = |key: &str, value: aim::Expression| aim::ObjectProperty {
        kind: aim::PropertyKind::Init,
        key: Some(key.to_string()),
        computed: false,
        span: span_of(&value),
        value: Some(value),
        method: false,
        shorthand: false,
    };
    Some(aim::Expression::Object(aim::ObjectExpression {
        properties: vec![
            property("id", id),
            property("type", type_member),
            property("params", params),
            property("bundleName", bundle),
            property("moduleName", module_name),
        ],
        span: at(layout.object),
    }))
}

/// Replace every planned `$r` / `$rawfile` call with the object literal the loader writes.
///
/// The plans come from the rewrite that also produces the staged text (one resolution engine,
/// two appliers — `ets_resources`), and the tree walk consumes them in the order the text pass
/// emitted them: a call the loader leaves as written has a plan with no replacement, so the walk
/// steps over it and the next site keeps its plan.
///
/// `base` is the offset every synthesised span starts from (`opened.len() + 1`): the writer's
/// `SpanMap` maps `>= base` straight onto the staged text, which is where the generated
/// literal's positions are.
pub(crate) fn settle_resources(
    file: &mut aim::AimFile,
    plans: &[crate::build::compile::ets_resources::ResourcePlan],
    base: u32,
    content_of: &dyn Fn(u32) -> u32,
) -> usize {
    if plans.is_empty() {
        return 0;
    }
    // A site is identified by where it sits, not by its order in the walk: the file's statements
    // and its structs are two separate lists, so the walk order is not the source order. The
    // plan's `start` is in the coordinates of the text before this rewrite, which is exactly
    // what `content_of` answers for a node span, so the two meet on one number.
    let mut by_start: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for (index, plan) in plans.iter().enumerate() {
        by_start.insert(plan.start as u32, index);
    }
    let mut edits = 0usize;
    walk_file_expressions(file, &mut |expression| {
        let aim::Expression::Call(call) = expression else {
            return;
        };
        let aim::Expression::Identifier(callee) = call.callee.as_ref() else {
            return;
        };
        let callee_name = callee.name.as_str();
        if callee_name != "$r" && callee_name != "$rawfile" {
            return;
        }
        let opened = call.span.start;
        let offset = content_offset(opened, base, content_of);
        let Some(&index) = by_start.get(&offset) else {
            return;
        };
        let plan = &plans[index];
        // The tree's call has to be the one the plan was written for: the first argument's string
        // is the loader's key, and a `$r` the loader leaves alone is not in the plan list.
        let first = match call.arguments.first() {
            Some(aim::Argument::Expression(aim::Expression::String(literal))) => {
                Some(literal.value.clone())
            }
            _ => None,
        };
        if plan.callee != callee_name || plan.first_string != first || plan.kind.is_none() {
            return;
        }
        let Some(object) = resource_object(plan, &call.arguments, base, content_of) else {
            return;
        };
        *expression = object;
        edits += 1;
    });
    edits
}

// ---------------------------------------------------------------------------
// The dialog builder: the controller's construction and the arrow the reference writes
// ---------------------------------------------------------------------------

/// One decision the dialog stage made, as data: the text half wrote [`Self::replacement`] in the
/// site's place, and the AIM pass builds the same nodes from that text.
///
/// The plan exists for the reason [`ImportPlan`] and
/// [`crate::build::compile::ets_resources::ResourcePlan`] do (`D11-6C1-NATIVE-AIM.md` §2.1): the
/// rule that decides what the loader writes lives in one place, and the pass must not keep a
/// second copy of it.
#[derive(Clone, Debug)]
pub(crate) struct DialogPlan {
    pub(crate) kind: DialogPlanKind,
    /// Offset of the node the plan applies to, in the coordinates of the text the dialog rewrite
    /// ran on: the `Call`'s start for a builder site, the `new` keyword's for the owner.
    pub(crate) anchor: usize,
    /// The range the text pass replaced, in those coordinates. The owner insertion is zero-width
    /// and sits at the controller's closing `)`.
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// Where the replacement's first byte sits in the rewritten text: an earlier replacement of a
    /// different length moves it (the same rule [`crate::build::compile::ets_resources::ResourcePlan`]
    /// carries, `final_start`).
    pub(crate) final_start: usize,
    /// What the text pass wrote in the site's place.
    pub(crate) replacement: String,
    /// The component the AIM `Call` must name; empty for the owner insertion.
    pub(crate) component: String,
    pub(crate) link_fields: Vec<String>,
    pub(crate) params_text: String,
    pub(crate) params_offsets: Vec<usize>,
    pub(crate) resource_indices: Vec<usize>,
    pub(crate) controller: Option<String>,
    pub(crate) page: String,
    pub(crate) line: usize,
    pub(crate) column: usize,
}

/// What the dialog stage decided for one site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogPlanKind {
    /// `builder: X(…)` outside a dialog controller: the reference still constructs the view
    /// (`new X(this, params, undefined, -1, () => {}, {})`).
    Construction,
    /// `builder: X(…)` inside a controller, `X` not a dialog: the inline component call.
    ComponentCall,
    /// `builder: X(…)` inside a controller, `X` a dialog: the arrow the reference writes into the
    /// builder property (`process_ui_syntax::custom_dialog_builder`).
    DialogBuilder,
    /// `new CustomDialogController({ … })` gains its owner as the second argument.
    ControllerOwner,
}

fn dialog_backstore(name: &str, span: AimSpan) -> aim::Expression {
    aim::Expression::StaticMember(aim::StaticMemberExpression {
        object: Box::new(aim::Expression::This(aim::ThisExpression { span })),
        property: format!("__{name}"),
        optional: false,
        span,
    })
}

fn dialog_params(call: &aim::CallExpression, links: &[String]) -> Option<aim::Expression> {
    let mut params = match call.arguments.first() {
        None => aim::Expression::Object(aim::ObjectExpression {
            properties: Vec::new(),
            span: call.span,
        }),
        Some(aim::Argument::Expression(expression)) => expression.clone(),
        Some(aim::Argument::Spread(_)) => return None,
    };
    if let aim::Expression::Object(object) = &mut params {
        for property in &mut object.properties {
            let Some(key) = property.key.clone() else {
                continue;
            };
            if !links.contains(&key) {
                continue;
            }
            let field = match property.value.as_ref() {
                Some(aim::Expression::Identifier(identifier)) => {
                    identifier.name.trim_start_matches("$").to_string()
                }
                Some(aim::Expression::StaticMember(member)) => {
                    member.property.trim_start_matches("$").to_string()
                }
                _ => key.clone(),
            };
            property.value = Some(dialog_backstore(&field, property.span));
            property.shorthand = false;
        }
    }
    Some(params)
}

fn dialog_construction(plan: &DialogPlan, params: aim::Expression) -> aim::Expression {
    let span = span_of(&params);
    aim::Expression::New(aim::NewExpression {
        callee: Box::new(aim::Expression::Identifier(aim::Identifier {
            name: plan.component.clone(),
            span,
        })),
        arguments: vec![
            aim::Expression::This(aim::ThisExpression { span }),
            params,
            aim::Expression::Identifier(aim::Identifier {
                name: "undefined".to_string(),
                span,
            }),
            aim::Expression::Unary(aim::UnaryExpression {
                operator: "-".to_string(),
                argument: Box::new(aim::Expression::Numeric(aim::NumericLiteral {
                    raw: "1".to_string(),
                    span,
                })),
                span,
            }),
            aim::Expression::Arrow(aim::ArrowFunctionExpression {
                params: Vec::new(),
                return_type_facts: aim::TypeFacts::none(),
                body: aim::ArrowBody::Block(aim::Block {
                    directives: Vec::new(),
                    statements: Vec::new(),
                    span,
                }),
                is_async: false,
                span,
            }),
            aim::Expression::Object(aim::ObjectExpression {
                properties: Vec::new(),
                span,
            }),
        ],
        span,
    })
}

fn positioned_dialog_params(
    params: &aim::Expression,
    plan: &DialogPlan,
    base: u32,
    occurrence: usize,
) -> aim::Expression {
    let mut positioned = params.clone();
    let target = base as i64 + plan.final_start as i64 + occurrence as i64;
    let delta = target - span_of(params).start as i64;
    shift_expression_spans(&mut positioned, delta);
    positioned
}

fn settle_dialog_param_resources(
    params: &mut aim::Expression,
    plan: &DialogPlan,
    resource_plans: &[crate::build::compile::ets_resources::ResourcePlan],
    base: u32,
    resource_content_of: &dyn Fn(u32) -> u32,
) {
    let mut used = std::collections::BTreeSet::new();
    walk_expression(params, &mut |expression| {
        let aim::Expression::Call(call) = expression else {
            return;
        };
        let aim::Expression::Identifier(callee) = call.callee.as_ref() else {
            return;
        };
        if callee.name != "$r" && callee.name != "$rawfile" {
            return;
        }
        let first = match call.arguments.first() {
            Some(aim::Argument::Expression(aim::Expression::String(literal))) => {
                Some(literal.value.clone())
            }
            _ => None,
        };
        let candidate = plan
            .resource_indices
            .iter()
            .enumerate()
            .find(|(position, index)| {
                if used.contains(position) {
                    return false;
                }
                let resource = &resource_plans[**index];
                resource.callee == callee.name
                    && resource.first_string == first
                    && resource.kind.is_some()
            });
        let Some((position, index)) = candidate else {
            return;
        };
        let resource = &resource_plans[*index];
        let Some(object) = resource_object(resource, &call.arguments, base, resource_content_of)
        else {
            return;
        };
        used.insert(position);
        *expression = object;
    });
}

fn generated_dialog_node(
    plan: &DialogPlan,
    call: &aim::CallExpression,
    base: u32,
    resource_plans: &[crate::build::compile::ets_resources::ResourcePlan],
    resource_content_of: &dyn Fn(u32) -> u32,
) -> Option<aim::Expression> {
    let mut params = dialog_params(call, &plan.link_fields)?;
    settle_dialog_param_resources(&mut params, plan, resource_plans, base, resource_content_of);
    let first = *plan.params_offsets.first()?;
    let construction_params = positioned_dialog_params(&params, plan, base, first);
    let mut node = match plan.kind {
        DialogPlanKind::Construction => dialog_construction(plan, construction_params),
        DialogPlanKind::ComponentCall => {
            let mut rewritten = call.clone();
            rewritten.arguments = vec![aim::Argument::Expression(construction_params)];
            aim::Expression::Call(rewritten)
        }
        DialogPlanKind::DialogBuilder => {
            let controller = plan.controller.as_deref()?;
            let second = *plan.params_offsets.get(1)?;
            let lambda_params = positioned_dialog_params(&params, plan, base, second);
            crate::build::stage::process_ui_syntax::custom_dialog_builder_aim(
                &plan.component,
                construction_params,
                lambda_params,
                crate::build::stage::process_ui_syntax::ControllerOwner {
                    name: controller,
                    comments: &[],
                },
                &plan.page,
                plan.line,
                plan.column,
            )
        }
        DialogPlanKind::ControllerOwner => return None,
    };
    let at = base.saturating_add(plan.final_start as u32);
    set_span_of(&mut node, AimSpan::new(at, at));
    Some(node)
}

pub(crate) fn settle_dialog_builders(
    file: &mut aim::AimFile,
    plans: &[DialogPlan],
    base: u32,
    content_of: &dyn Fn(u32) -> u32,
    resource_plans: &[crate::build::compile::ets_resources::ResourcePlan],
    resource_content_of: &dyn Fn(u32) -> u32,
) -> usize {
    if plans.is_empty() {
        return 0;
    }
    let mut by_anchor: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for (index, plan) in plans.iter().enumerate() {
        by_anchor.insert(plan.anchor as u32, index);
    }
    let mut edits = 0usize;
    walk_file_expressions(file, &mut |expression| {
        // The controller's owner: the construction gains `this` as its second argument. `this`
        // starts two bytes into the inserted `", this"` (`, ` then the keyword).
        if let aim::Expression::New(new) = expression {
            let at = content_offset(new.span.start, base, content_of);
            if let Some(&index) = by_anchor.get(&at) {
                if plans[index].kind == DialogPlanKind::ControllerOwner {
                    let start = base + plans[index].final_start as u32 + 2;
                    new.arguments
                        .push(aim::Expression::This(aim::ThisExpression {
                            span: AimSpan::new(start, start + 4),
                        }));
                    edits += 1;
                }
            }
            return;
        }
        let aim::Expression::Call(call) = expression else {
            return;
        };
        // Only a call whose callee is the planned component is the planned site: the coordinate
        // alone would also name an owner plan, and a `builder: this.X()` shape is not a site.
        let aim::Expression::Identifier(callee) = call.callee.as_ref() else {
            return;
        };
        let at = content_offset(call.span.start, base, content_of);
        let Some(&index) = by_anchor.get(&at) else {
            return;
        };
        let plan = &plans[index];
        if plan.kind == DialogPlanKind::ControllerOwner || plan.component != callee.name {
            return;
        }
        let Some(node) =
            generated_dialog_node(plan, call, base, resource_plans, resource_content_of)
        else {
            return;
        };
        *expression = node;
        edits += 1;
    });
    edits
}

pub(crate) fn settle_empty_file(file: &mut aim::AimFile, base: u32) -> usize {
    file.statements = vec![aim::Statement::ModuleDeclaration(
        aim::ModuleDeclaration::ExportNamed(aim::ExportNamedDeclaration {
            declaration: None,
            specifiers: Vec::new(),
            source: None,
            type_only: false,
            span: AimSpan::new(base, base + 9),
        }),
    )];
    1
}

#[cfg(test)]
mod dialog_settle_tests {
    use super::*;

    /// The field initializer of a component moves into the constructor body; the `builder:`
    /// call sits there, and `settle_dialog_builders` must reach it through the class walk.
    /// `fixtures/customdialog-no-params` pins this: its `ProbeDialog()` builder is a field
    /// initializer, and the reference writes the dialog arrow there.
    #[test]
    fn a_builder_call_in_a_constructor_body_is_settled() {
        let src = "class C {\n    constructor() {\n        this.dlg = new CustomDialogController({ builder: ProbeDialog() });\n    }\n}\n";
        let mut file = crate::build::lower::staged_text::lower(src).expect("parses");
        let call_start = src.find("ProbeDialog()").expect("the call is written") as u32;
        let plan = DialogPlan {
            kind: DialogPlanKind::DialogBuilder,
            anchor: call_start as usize,
            start: call_start as usize,
            end: call_start as usize + "ProbeDialog()".len(),
            final_start: call_start as usize,
            replacement: "() => { let jsDialog = 1; }".to_string(),
            component: "ProbeDialog".to_string(),
            link_fields: Vec::new(),
            params_text: "{}".to_string(),
            params_offsets: vec![0, 0],
            resource_indices: Vec::new(),
            controller: Some("dialog".to_string()),
            page: "entry/src/main/ets/pages/Index.ets".to_string(),
            line: 1,
            column: 1,
        };
        let edits = settle_dialog_builders(&mut file, &[plan], 0, &|o| o, &[], &|o| o);
        assert_eq!(
            edits, 1,
            "the constructor-body builder call must be settled"
        );
    }
}
