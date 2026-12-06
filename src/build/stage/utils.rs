// process stage: `utils.js` — the shared model and the helpers the stages share.
//
// The reference keeps the per-program registries in `utils.js` (`componentInfo.componentNames`,
// `storedFileInfo`) and the small predicates every stage calls (`hasDecorator`,
// `isSimpleType`'s declaration-side half). hvolt's equivalents are the struct description the
// parser produces (`ComponentInfo`, `FieldInfo`, `ComponentFile`) and the predicates below;
// they live here so no stage owns another stage's input.

// The diagnostic channel: `utils.js` has one (`LogType`, `addLog`, `emitLogInfo`), and nothing
// here re-creates it. `stage/ets_checker.rs::Diagnostic` already carries the same facts, so the
// comparison is recorded as this note rather than as a second accumulation API that would have
// to be kept in step with the first for no gain.
//
// | `utils.js` | hvolt | reading |
// |---|---|---|
// | `LogType = {ERROR, WARN, NOTE}` (`utils.js`: `e.ERROR="ERROR",e.WARN="WARN",e.NOTE="NOTE"`) | `Diagnostic.severity`, written `"ERROR"` / `"WARN"` | `NOTE` is emitted by no stage: it occurs twice in the whole loader tree, both inside `utils.js`'s own `emitLogInfo` switch, so no message can reach a build without the other two |
// | `addLog(type, message, pos, logArray, sourceFile, extra)` | `Diagnostic { severity, code, file, line, column, message }` | `addLog` resolves `pos` through `getLineAndCharacterOfPosition` and spreads `extra` (`{code:"10905339"}`) into the record; `Diagnostic` holds the same six fields with the position already resolved |
// | `emitLogInfo` / `emitLogInfoFromLoader` / `buildErrorInfoFromLogInfo` / `getTransformLog` | `Diagnostic::line()` plus the caller's `eprintln!` | `getMessage` prints `BUILD<type> File: <file>:<line>:<column>  <message>`; `Diagnostic::line()` prints the one line `scripts/oracle/diagnostics.py` canonicalises *both* sides into, which is what the oracle compares. `addLog` accumulates into one array per file (`transformLog.errors`) that is printed once the file's transform ends — the same shape as `check_file_with` returning a `Vec<Diagnostic>` for its caller to print |
// | `storedFileInfo` (`ProcessFileInfo`) | — | not a diagnostic: it maps file → resource (`collectResourceInFile`, `fileToResourceList`, `hasEntry`, `recycleComponents`, `routerInfo`) and is read back by the incremental cache (`saveCacheFileInfo`) and by hvigor's watch build. hvolt has neither a watch nor an incremental build (`HANDOFF.md` items 11 and 12), so there is no reader to hand a file list to; adding the map without that reader would be a registry nothing consults |
// | `CompilationTimeStatistics` | `ffi::report::stage` / `ffi::report::timed` | both are timings around a named stage (`createProgramTime`, `runArkTSLinterTime`, `processKitImportTime` versus the five `timed` call sites in `deps/pipeline.rs`), not diagnostics |
//
// So the only parts of the reference's `utils.js` logging hvolt does not mirror are the
// unreachable `NOTE` severity and the watch-mode file map. Neither is a diagnostic capability,
// and the error side — accumulate per file, split by severity, print with a code and a position
// — is the one `Diagnostic` implements.

use oxc_allocator::Allocator;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_ast::ast::Statement;
use oxc_ast::ast::{Argument, ArrowFunctionExpression, CallExpression, Expression};
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_span::GetSpan;
use oxc_span::SourceType;

use crate::build::compile::ets_source_map::{ComponentPositions, SourcePosition};

// ---------------------------------------------------------------------------
// C5: which arm answers a residual expression read, and the typed primitives
// the arms share
// ---------------------------------------------------------------------------

/// Which arm answers one of the residual expression reads C5 covers (`BuilderCallCollector`,
/// `with_expression` / `with_statements`, `xcomponent_container`, the arrow bodies
/// `prepare_build_body` reads).
///
/// The `syntax` build answers from the typed tree; the `oxc` body of each read stays in the
/// file and is what the default build runs and what a typed refusal falls back to. Nothing is
/// deleted by the switch — the two arms are the same question asked of two trees.
#[allow(dead_code)] // `Typed` is constructed only under `syntax`; the enum is shared by both builds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ExprArm {
    Oxc,
    Typed,
}

impl ExprArm {
    /// The arm this build answers with.
    pub(crate) fn of_build() -> ExprArm {
        #[cfg(feature = "syntax")]
        {
            ExprArm::Typed
        }
        #[cfg(not(feature = "syntax"))]
        {
            ExprArm::Oxc
        }
    }
}

#[cfg(all(test, feature = "syntax"))]
thread_local! {
    /// The arm a gate forces, overriding [`ExprArm::of_build`] for the current thread.
    static FORCED_ARM: std::cell::Cell<Option<ExprArm>> = const { std::cell::Cell::new(None) };
}

/// The arm the residual expression reads answer with.
#[cfg_attr(not(feature = "syntax"), allow(dead_code))] // the default build has one arm only
pub(crate) fn expr_arm() -> ExprArm {
    #[cfg(all(test, feature = "syntax"))]
    if let Some(arm) = FORCED_ARM.with(|cell| cell.get()) {
        return arm;
    }
    ExprArm::of_build()
}

/// Force one arm, for the C5 gate's same-text comparison of the two readings.
#[cfg(all(test, feature = "syntax"))]
pub(crate) fn force_expr_arm(arm: Option<ExprArm>) {
    FORCED_ARM.with(|cell| cell.set(arm));
}

/// What the typed arm refused to read, counted apart — a refusal is never an empty answer.
///
/// `parse_failures` and `recovery_regions` are the two ways a text has no typed reading at all
/// (`SyntaxTree::parse`'s `Err`, and a tree whose `errors()` is non-empty); `fallbacks` counts
/// the reads the `oxc` arm had to answer for. The three are separate because the second is a
/// recovered tree, not a failed one, and collapsing them would hide which happened.
#[cfg(feature = "syntax")]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Refusals {
    pub(crate) parse_failures: usize,
    pub(crate) recovery_regions: usize,
    pub(crate) fallbacks: usize,
}

#[cfg(feature = "syntax")]
thread_local! {
    static REFUSALS: std::cell::Cell<Refusals> = const {
        std::cell::Cell::new(Refusals {
            parse_failures: 0,
            recovery_regions: 0,
            fallbacks: 0,
        })
    };
}

/// Read the refusal counts and clear them, the way the stage's other counters are read.
#[cfg(feature = "syntax")]
#[cfg_attr(not(test), allow(dead_code))] // read by the C5 gate, not by a production pass
pub(crate) fn take_refusals() -> Refusals {
    REFUSALS.with(|cell| cell.replace(Refusals::default()))
}

#[cfg(feature = "syntax")]
fn record_refusal(parse_failure: bool) {
    REFUSALS.with(|cell| {
        let mut refusals = cell.get();
        if parse_failure {
            refusals.parse_failures += 1;
        } else {
            refusals.recovery_regions += 1;
        }
        cell.set(refusals);
    });
}

/// Parse one text with the typed grammar.
///
/// `None` means the text has no typed reading — a parse failure or a recovered tree — and the
/// caller must fall back to the `oxc` arm; it never means "read and found nothing". Both
/// refusals are counted apart.
#[cfg(feature = "syntax")]
pub(crate) fn typed_parse(source: &str) -> Option<crate::syntax::ast::SyntaxTree> {
    match crate::syntax::ast::SyntaxTree::parse(source) {
        Err(_) => {
            record_refusal(true);
            None
        }
        Ok(tree) if !tree.errors().is_empty() => {
            record_refusal(false);
            None
        }
        Ok(tree) => Some(tree),
    }
}

/// Run the `oxc` body after a typed refusal, counting the fallback.
#[cfg(feature = "syntax")]
pub(crate) fn fall_back<T>(oxc: impl FnOnce() -> T) -> T {
    REFUSALS.with(|cell| {
        let mut refusals = cell.get();
        refusals.fallbacks += 1;
        cell.set(refusals);
    });
    oxc()
}

/// The typed primitives both arms of C5 read the same facts with.
///
/// Each function is one question the `oxc` bodies ask of an `oxc` node (`this_member_name` is
/// `this.<name>`, `whole_call` is `Expression::CallExpression`, `arguments_text` is
/// `first.span .. last.span`); they live here so the expression reads in
/// `process_component_build` and the arrow-body read in this file cannot answer the same
/// question two ways.
#[cfg(feature = "syntax")]
pub(crate) mod typed_core {
    use crate::syntax::ast::{
        Argument, ArrowBody, ArrowParts, AtomKind, ExprTree, SuffixExpression, SuffixOp,
    };

    /// One written range of `source`, cut out and trimmed — `node_text` on the typed tree.
    pub(crate) fn text_at(source: &str, span: (usize, usize), shift: usize) -> String {
        let (Some(start), Some(end)) = (span.0.checked_sub(shift), span.1.checked_sub(shift))
        else {
            return String::new();
        };
        source
            .get(start..end)
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    /// The written span of one argument (`Expression` or `...spread`).
    pub(crate) fn argument_span(argument: &Argument) -> (usize, usize) {
        match argument {
            Argument::Expression(expression) => expression.span(),
            Argument::Spread(spread) => spread.span(),
        }
    }

    /// The first through the last written argument — `arguments_text` on the typed tree.
    pub(crate) fn arguments_text(call: &SuffixExpression, source: &str, shift: usize) -> String {
        let arguments = call.arguments();
        let (Some(first), Some(last)) = (arguments.first(), arguments.last()) else {
            return String::new();
        };
        let (start, _) = argument_span(first);
        let (_, end) = argument_span(last);
        text_at(source, (start, end), shift)
    }

    /// `this.<name>`, when the callee is exactly that property access — `this_builder_name` on
    /// the typed tree (`member_builder_name`'s two facts: the receiver is `this`, the property
    /// is the name).
    pub(crate) fn this_member_name(callee: &ExprTree) -> Option<String> {
        let ExprTree::Suffix(member) = callee else {
            return None;
        };
        if member.operator() != SuffixOp::Member {
            return None;
        }
        let this = member.base().atom()?;
        if this.kind() != Some(AtomKind::This) {
            return None;
        }
        member.member_name()
    }

    /// The whole expression as one call step, when it is one (`Expression::CallExpression`).
    pub(crate) fn whole_call(tree: &ExprTree) -> Option<&SuffixExpression> {
        match tree {
            ExprTree::Suffix(call) if call.operator() == SuffixOp::Call => Some(call),
            _ => None,
        }
    }

    /// The block-bodied arrow one argument writes, when the argument is one — `block_arrow`.
    pub(crate) fn block_arrow(argument: &Argument) -> Option<ArrowParts> {
        let Argument::Expression(expression) = argument else {
            return None;
        };
        let atom = expression.tree().atom()?;
        if atom.kind() != Some(AtomKind::ArrowFunction) {
            return None;
        }
        let parts = atom.arrow_parts()?;
        match parts.body()? {
            ArrowBody::Block(_) => Some(parts),
            ArrowBody::Expression(_) => None,
        }
    }

    /// Every suffix of one expression, **outermost first**, with the written span of the
    /// subtree that ends at it.
    ///
    /// The base of a suffix is the tree up to that step, so descending the bases is the chain
    /// the `oxc` visitor reaches node by node. A prefix / cast operator's operand holds the
    /// chain it was applied to (`!f(x)` visits `f(x)`), so it is descended too.
    pub(crate) fn chain_suffixes(tree: &ExprTree) -> Vec<(&SuffixExpression, (usize, usize))> {
        let mut out = Vec::new();
        let mut current = tree;
        loop {
            match current {
                ExprTree::Suffix(suffix) => {
                    out.push((suffix, current.span()));
                    current = suffix.base();
                }
                ExprTree::Prefix(prefix) => current = prefix.operand(),
                ExprTree::Cast(cast) => current = cast.operand(),
                _ => return out,
            }
        }
    }

    /// The member name a call's callee access names (`x.each(…)` → `each`).
    pub(crate) fn callee_member_name(call: &SuffixExpression) -> Option<String> {
        let ExprTree::Suffix(member) = call.base() else {
            return None;
        };
        if member.operator() != SuffixOp::Member {
            return None;
        }
        member.member_name()
    }

    /// The bare-identifier name a call's callee writes (`ForEach(…)` → `ForEach`).
    pub(crate) fn callee_identifier(call: &SuffixExpression) -> Option<String> {
        call.base().atom()?.identifier()
    }

    /// The call's argument list, in written order (spreads kept apart, as `oxc` keeps them).
    pub(crate) fn call_arguments(call: &SuffixExpression) -> Vec<Argument> {
        call.arguments()
    }
}

/// The arrow bodies `prepare_build_body` has to skip, read off the typed tree.
///
/// Same three rules as [`super::user_arrow_body_ranges`] (a component's child block, a loop's
/// item generator, a `Repeat` chain's `.each` / `.template` callback), asked of the typed
/// facade instead of the `oxc` visitor: every block-bodied arrow's body is collected, and the
/// ones the reference expands are removed from it.
#[cfg(feature = "syntax")]
mod typed_arrow_bodies {
    use super::typed_core::{
        argument_span, block_arrow, call_arguments, callee_identifier, callee_member_name,
        chain_suffixes,
    };
    use crate::syntax::ast::{ArrowBody, AtomKind, ExprTree, SuffixExpression, SuffixOp};
    use crate::syntax::query::walk::{walk, WalkNode, WalkStack, WalkVisitor};

    /// The byte ranges of the arrow bodies whose statements the reference copies instead of
    /// expanding; `None` when the body has no typed reading.
    pub(super) fn user_arrow_body_ranges(body: &str) -> Option<Vec<(usize, usize)>> {
        let tree = super::typed_parse(body)?;
        let mut collector = Arrows::default();
        walk(&tree, &mut collector);
        let mut bodies = collector.all;
        bodies.retain(|span| !collector.expanded.contains(span));
        Some(bodies)
    }

    #[derive(Default)]
    struct Arrows {
        all: Vec<(usize, usize)>,
        expanded: Vec<(usize, usize)>,
    }

    impl WalkVisitor for Arrows {
        fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
            // Every block-bodied arrow is a candidate: `() => expr` has no statement list, and
            // the `oxc` visitor records the same two facts (body span, block-or-expression).
            let Some(atom) = node.atom() else {
                return;
            };
            if atom.kind() != Some(AtomKind::ArrowFunction) {
                return;
            }
            let Some(parts) = atom.arrow_parts() else {
                return;
            };
            let Some(ArrowBody::Block(block)) = parts.body() else {
                return;
            };
            let span = block.span();
            self.all.push(span);
            if expanded_in(stack, atom.span()) {
                self.expanded.push(span);
            }
        }
    }

    /// Whether the arrow is one of the three UI-body arrows, read off the nearest enclosing
    /// expression that takes it as a call argument.
    fn expanded_in(stack: &WalkStack<'_>, arrow: (usize, usize)) -> bool {
        for frame in stack.frames().iter().rev() {
            let Some(expression) = frame.node().expr() else {
                continue;
            };
            if let Some(expanded) = expanded_call(&expression.tree(), arrow) {
                return expanded;
            }
        }
        false
    }

    /// The three rules, asked of one expression's call chain: `Some(answer)` when the arrow is
    /// an argument of one of its calls, `None` when this expression does not take it.
    fn expanded_call(tree: &ExprTree, arrow: (usize, usize)) -> Option<bool> {
        for (call, _) in chain_suffixes(tree) {
            if call.operator() != SuffixOp::Call {
                continue;
            }
            let generator = is_loop_call(call) || is_repeat_generator(call);
            let child_block = is_component_construction(call);
            let arguments = call_arguments(call);
            for (index, argument) in arguments.iter().enumerate() {
                let (start, end) = argument_span(argument);
                if arrow.0 < start || arrow.1 > end {
                    continue;
                }
                let Some(parts) = block_arrow(argument) else {
                    return Some(false);
                };
                return Some(if generator {
                    // `ForEach(source, (item) => { … }, key)`: only the generator is expanded.
                    index == 1
                } else if child_block {
                    // A component's child block is written without parameters; the trailing
                    // arrow of a construction that carries a callback keeps it.
                    index + 1 == arguments.len() && parts.params().is_empty()
                } else {
                    false
                });
            }
        }
        None
    }

    /// `ForEach(source, item => …)` / `LazyForEach(…)`.
    fn is_loop_call(call: &SuffixExpression) -> bool {
        matches!(
            callee_identifier(call).as_deref(),
            Some("ForEach" | "LazyForEach")
        )
    }

    /// `Repeat(source).each(source, (item) => …)` / `.template(…)`.
    fn is_repeat_generator(call: &SuffixExpression) -> bool {
        let Some(name) = callee_member_name(call) else {
            return false;
        };
        if name != "each" && name != "template" {
            return false;
        }
        let base = call.base();
        let ExprTree::Suffix(member) = base else {
            return false;
        };
        let mut object = member.base();
        loop {
            match object {
                ExprTree::Suffix(inner) if inner.operator() == SuffixOp::Call => {
                    if callee_identifier(inner).as_deref() == Some("Repeat") {
                        return true;
                    }
                    object = inner.base();
                }
                ExprTree::Suffix(inner) if inner.operator() == SuffixOp::Member => {
                    object = inner.base();
                }
                _ => return false,
            }
        }
    }

    /// Whether the call constructs a component: its callee is a bare name written with a
    /// capital (`Column(…)`, `ListItemGroup(…)`).
    fn is_component_construction(call: &SuffixExpression) -> bool {
        callee_identifier(call)
            .is_some_and(|name| name.starts_with(|first: char| first.is_ascii_uppercase()))
    }
}
/// One class field of a component struct, with every decorator it carries.
pub(crate) struct FieldInfo {
    pub(crate) name: String,
    /// Position of the field's own name in the source (parser coordinates, one-based).
    pub(crate) position: SourcePosition,
    /// The same place as a byte offset, so a member can be slotted among the methods.
    pub(crate) offset: usize,
    /// `readonly name: T`: the modifier survives into the emitted declaration.
    pub(crate) is_readonly: bool,
    /// `static name: T`: a static member is not state. The reference pushes the declaration
    /// through untouched (`process_component_class.js::isStaticProperty`), so it keeps its
    /// modifiers and its initializer and never becomes a backstore or a `_Params` member.
    pub(crate) is_static: bool,
    /// The accessibility modifier the source wrote (`private` / `protected` / `public`), verbatim.
    ///
    /// V1 defaults to `private` when the source wrote none (`createPropertyDeclaration`:
    /// `concatenateDecoratorsAndModifiers(undefined, s || [private])`), V2 keeps exactly what the
    /// source wrote (`concatenateDecoratorsAndModifiers(s, getModifiers(e))`). Measured:
    /// `fixtures/_pending-member-modifiers`.
    pub(crate) accessibility: Option<String>,
    /// The comment block written immediately above the member, in source order.
    ///
    /// The reference keeps the whole block: `updatePropertyDeclaration` rewrites the node in
    /// place and the printer emits the leading trivia, so a two-line stack above a member comes
    /// out as two lines (measured: `fixtures/comment-leading`, markers `MEMBER_STATE` and
    /// `MEMBER_STATE_SECOND`). `compare.js` compares comments separately from the tree, so
    /// dropping them reports a difference even when every node matches.
    pub(crate) comment: Vec<String>,
    /// The column the member's comment block (or its decorator) starts at, zero-based.
    ///
    /// A block whose continuation lines carry no `*` keeps its own columns, so the lines move
    /// by `printer column - this` instead of collapsing (`ConfigInfo.ts` keeps `/*@State` and
    /// its second line in the same column; collapsing put the second line one deeper).
    pub(crate) comment_indent: usize,
    /// The comment written on the same line as the declaration, after it (`@State x = 0; // X`),
    /// in source order. The reference keeps it at the end of the emitted declaration line.
    pub(crate) trailing_comment: Vec<String>,
    /// The method named by `@Watch('name')`, when the field carries one.
    pub(crate) watch_method: Option<String>,
    /// Every decorator on the field, in source order (`State`, `Param`, `Once`, …).
    ///
    /// The V1 shape drops them (the backstore class carries the meaning), the V2 shape
    /// keeps them: `ViewV2` reads `@Local` / `@Param` / `@Once` / `@Event` / `@Provider` /
    /// `@Consumer` off the field at runtime (measured: component-v2 golden, 2026-11-05).
    pub(crate) decorators: Vec<String>,
    /// The decorators as written (`@Provide('theme')`), for the V2 declaration.
    pub(crate) decorator_texts: Vec<String>,
    /// First argument of `@Provide` / `@Consume` / `@StorageLink` / `@StorageProp` /
    /// `@LocalStorageLink` / `@LocalStorageProp`, verbatim (`'theme'` or `KEY`).
    pub(crate) key_expr: Option<String>,
    /// Where the key argument sits in the prepared source, as a stage-own `(start, end)` pair.
    ///
    /// A printed string literal needs its original position for `print_program`'s source-text
    /// pass to keep the quote style the file wrote (`'key'` stays single-quoted, `"key"` stays
    /// double). Without it the printer falls back to its own default and every key changes
    /// quotes. The pair carries the parser span's two byte offsets, nothing else: the AIM
    /// boundary (`ets2aim/members.rs`) converts it to `AimSpan`, so `stage` does not import
    /// `oxc_span::Span` (nor `aim`) for this field.
    pub(crate) key_span: Option<(usize, usize)>,
    /// That argument's text when it is a string literal.
    pub(crate) key_value: Option<String>,
    /// Declared type text, verbatim (e.g. "number", "string", "audio.AudioCapturer | undefined").
    pub(crate) type_text: Option<String>,
    /// Written with a `?` (`x?: T`). The V2 declaration keeps it; the V1 `_Params` interface
    /// is optional for every member and the backstores carry the value.
    pub(crate) is_optional: bool,
    /// Initializer expression text, verbatim.
    pub(crate) initial: Option<String>,
}

/// The V1 decorators that lower a field to an observed property.
///
/// `INNER_COMPONENT_MEMBER_DECORATORS` minus `@Watch` / `@BuilderParam` / `@Require` /
/// `@Env`: those do not create a backstore of their own (process_component_member.js
/// `processStateDecorators`).
pub(crate) const V1_FIELD_DECORATORS: &[&str] = &[
    "State",
    "Prop",
    "Link",
    "Provide",
    "Consume",
    "ObjectLink",
    "StorageLink",
    "StorageProp",
    "LocalStorageLink",
    "LocalStorageProp",
];

impl FieldInfo {
    /// The V1 decorator that gives this field a backstore, if any.
    pub(crate) fn decorator(&self) -> Option<&str> {
        self.decorators
            .iter()
            .map(String::as_str)
            .find(|d| V1_FIELD_DECORATORS.contains(d))
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.decorators.iter().any(|d| d == name)
    }

    /// The key as a string literal, when the decorator carried a literal.
    pub(crate) fn key_literal(&self) -> Option<String> {
        self.key_value.as_ref().map(|value| {
            format!(
                "\"{}\"",
                crate::build::ets_compile::escape_string_literal(value)
            )
        })
    }

    pub(crate) fn is_immutable(&self) -> bool {
        // `immutableDecorators` in process_component_member.js: these get no setter.
        self.has("ObjectLink") || self.has("BuilderParam") || self.has("Env")
    }

    /// The `: T` a declaration carries, or nothing.
    ///
    /// A field written without a type annotation is declared without one: the reference copies
    /// the type node it found and writes none when there was none (`private uiContext;`,
    /// measured 2026-11-06 on clashbox's `HomePage`). Inventing `Object` changed the shape of
    /// every such member and of its `_Params` entry.
    pub(crate) fn type_annotation(&self) -> String {
        match self.type_text.as_deref() {
            Some(text) => format!(": {text}"),
            None => String::new(),
        }
    }
}

/// A method declaration without the decorators it opens with (`@Builder`, `@LocalBuilder`).
///
/// The method's span opens at its first decorator, and the node records every decorator's own
/// span, so the declaration begins where the last one ends. The old version re-tokenized the
/// text to find that boundary; the node already carries it.
#[cfg(any(not(feature = "syntax"), test))]
pub(crate) fn strip_leading_decorators<'a>(
    prepared: &'a str,
    method: &oxc_ast::ast::MethodDefinition<'_>,
    end: usize,
) -> &'a str {
    let start = method
        .decorators
        .last()
        .map_or(method.span().start, |decorator| decorator.span.end)
        .max(method.span().start);
    prepared.get(start as usize..end).unwrap_or("")
}

/// A struct-level `@Builder` method: a component-producing body compiled like `build()`.
pub(crate) struct StructBuilderMethod {
    /// Declaration up to its opening brace, modifiers included (`private badge(text: string)`).
    pub(crate) signature: String,
    pub(crate) body: String,
    /// Where the declaration starts in the source, so the class can keep the struct's order.
    pub(crate) offset: usize,
    /// The comment block written above the declaration, in source order.
    ///
    /// Read while the source is at hand: the emitter prints it directly above the method
    /// (`fixtures/declaration-comments`: `METHOD_DECL_COMMENT` comes out on the line before
    /// `item(name: string, parent = null) {`, and a block of several lines keeps its order).
    pub(crate) comment: Vec<String>,
    /// 1-based line of the source file where `body` starts, so a child construction inside this
    /// method can carry the coordinate the reference puts in its constructor call.
    ///
    /// `build()` has had its own line since the beginning ([`ComponentInfo::build_body_line`]);
    /// this is the same fact for a `@Builder` method, and it is a different one — a struct's
    /// methods do not start on `build()`'s line (`Index.ets`'s `build()` body starts at 334 and
    /// `WelcomeSheet()`'s at 571, so the `CrashPage()` they both reach is reported 34 lines off
    /// before this is used).
    #[allow(dead_code)] // read path lands with the emitter; the field is populated now
    pub(crate) body_line: usize,
}

/// 1-based line where a method body starts: the line of its opening brace.
///
/// `body_start` is where the body span (`{ … }`) begins in `source`, and the count is the one
/// `build()`'s body line is measured with (`ets_component::read_component_file`).
///
/// The brace's line, not the first statement's: `parse_build_at` adds the node's own offset
/// from the start of the body text, which begins at the brace, so the two add up to the source
/// line the reference writes into the construction's `{ page, line, col }`.
pub(crate) fn body_start_line(source: &str, body_start: usize) -> usize {
    source[..body_start].matches('\n').count() + 1
}

pub(crate) struct ComponentInfo {
    pub(crate) name: String,
    /// Position of the struct's name in the source (parser coordinates, one-based).
    pub(crate) declaration: SourcePosition,
    /// Where the declaration starts in the source, decorators included. The emitted file keeps
    /// every statement at its own position, so a class is emitted where its struct stood.
    pub(crate) declaration_offset: usize,
    /// Position of the `build` keyword, when the struct declares `build()`.
    pub(crate) build_position: Option<SourcePosition>,
    pub(crate) is_entry: bool,
    /// `@CustomDialog`: the class carries the controller setter its call site assigns through.
    pub(crate) is_dialog: bool,
    /// `@ComponentV2` (or any V2-only decorator) lowers this struct to `ViewV2`; a V1 struct
    /// in the same file keeps `ViewPU`.
    pub(crate) is_v2: bool,
    /// `@Reusable`: the struct is in the file's `recycleComponents`, which is what makes the
    /// reference emit `updateRecycleElmtId` (`processMembers` asks
    /// `recycleComponents.has(name)` before `addDeleteParamsFunc(E, true)`), and what the V2
    /// reuse pool keys on.
    ///
    /// It is **not** the gate of `resetStateVarsOnReuse`: at compatible 26 that method is
    /// emitted for every V1 component, reused or not (measured: the plain `Index` of
    /// probe-memopt-members). See `emit_v1_reset_state_vars`.
    pub(crate) is_reusable: bool,
    /// `@Component({ freezeWhenInactive: … })` of this struct's own options, as the initializer
    /// the constructor hands down; `None` for every component that does not declare it.
    ///
    /// `process_component_class.js` reads the property off the struct's own decorator node
    /// (`decoratorAssignParams` → `isFreezeComponents`) and passes the same expression into
    /// `super["initAllowComponentFreeze"](…)`, so the field holds that text rather than a flag.
    pub(crate) freeze_when_inactive: Option<String>,
    /// `@Reusable({ memoryOptimizationStrategy: … })` of this struct's own options, as the
    /// initializer the constructor hands down; `None` for every component that does not declare
    /// it.
    ///
    /// `process_component_class.js` reads the property off the struct's own decorator nodes
    /// (`decoratorAssignParamsForReusable` → `isReuseMemOptComponents`) and passes the same
    /// expression into `super["__setReusableMemOptStrategy__Internal"](…)`, so the field holds
    /// that text rather than a flag.
    pub(crate) mem_opt_strategy: Option<String>,
    /// `export struct X`: the generated class has to stay exported, or every importer of the
    /// component fails at link time.
    pub(crate) is_exported: bool,
    pub(crate) fields: Vec<FieldInfo>,
    /// `@Computed` getter names (V2). `resetStateVarsOnReuse` calls `resetComputed` for each.
    pub(crate) computed: Vec<String>,
    /// Whether the struct declares a `@Monitor` method (V2). Reuse resets the monitors.
    pub(crate) has_monitor: bool,
    /// Top-level statements that are not imports and not the component class
    /// (consts, interfaces, helper classes), in source order.
    pub(crate) top_level: Vec<String>,
    /// User methods from the struct body (everything except `build`), verbatim.
    pub(crate) methods: Vec<String>,
    /// Where each of `methods` starts in the source, parallel to it.
    pub(crate) method_offsets: Vec<usize>,
    /// Where `build` starts in the source (the order slot `initialRender` takes).
    pub(crate) build_offset: usize,
    /// The statements of `build()` (without the braces), if present.
    pub(crate) build_body: Option<String>,
    /// The comment written above `build()`. The reference prints it ahead of `initialRender()`.
    /// The comment block written above `build()`, in source order.
    ///
    /// The whole block, not just its first line: the reference prints every line of it
    /// (`Index.ts` keeps `// TODO 6.0(20)光效` and `// @Provide lightSourceType …` above the
    /// same `initialRender`), and taking only the first dropped the rest.
    pub(crate) build_comment: Vec<String>,
    /// 1-based line in the source file where `build_body` starts, so a child component can carry
    /// the source coordinate the reference puts in its constructor call.
    pub(crate) build_body_line: usize,
    /// `@Builder` functions (top-level declarations), with their source bodies.
    pub(crate) builders: Vec<crate::build::ets_compile::Builder>,
    /// Struct-level `@Builder` method names (call sites become bound calls).
    pub(crate) struct_builders: Vec<String>,
    /// The `@Builder` methods themselves, emitted with their bodies transformed.
    pub(crate) struct_builder_methods: Vec<StructBuilderMethod>,
    /// `@Extend` functions: emitted once, called from the chain by name.
    pub(crate) extends: Vec<crate::build::ets_compile::ExtendFn>,
    /// `@Styles` functions: inlined at each call site.
    pub(crate) styles: Vec<crate::build::ets_compile::StyleFn>,
    /// The typed tree's reading of this struct's `build()` body (P4 batch 4, read by C4's two
    /// position consumers as well).
    ///
    /// `None` when the file was not read by the typed tree or the struct declares no `build()`:
    /// `emit_initial_render` then takes the text path, and the callers count that fallback
    /// instead of reading it as "no statements".
    #[cfg(feature = "syntax")]
    pub(crate) typed_render: Option<TypedRender>,
}

/// One struct's `build()` body as the typed tree spells it.
///
/// Attached per file by `ets_component::attach_typed_bodies`; the three consumers that read
/// positions off it are `process_component_build::emit_initial_render` (the render),
/// [`ComponentInfo::source_positions`] (the source map's call anchors) and
/// `ets2aim::build::frame_of` (the AIM frame), all in **source** coordinates.
#[cfg(feature = "syntax")]
pub(crate) struct TypedRender {
    /// The body, statement by statement, with the two body rewrites
    /// (`wrap_raw_object_reads`'s `GetRawObject` and the statement-level builder binding)
    /// applied on the tree (`process_component_build::typed_ui`).
    pub(crate) items: Vec<crate::build::stage::process_component_build::UiItem>,
    /// The builder table this reading was made under.
    pub(crate) builders: Vec<crate::build::ets_compile::Builder>,
}

/// The component calls of one `build()` body, read the way the masked text spells it: the body
/// `prepare_build_body` hands `parse_build_at`, whose positions take the child-block widening
/// back off (`column_shift`). This is the default build's reading and the typed one's fallback.
fn body_calls(body: &str, info: &ComponentInfo, calls: &mut Vec<(String, SourcePosition)>) {
    let (prepared_body, _builders) = prepare_build_body(body, info);
    let types = collect_array_types(info);
    if let Ok(items) =
        crate::build::ets_compile::parse_build_at(&prepared_body, &types, info.build_body_line)
    {
        crate::build::compile::ets_source_map::collect_calls(&items, calls);
    }
}

impl ComponentInfo {
    /// The source positions the emitted source map needs for this struct.
    ///
    /// The calls come from the typed render when the file was read by the typed tree (C4): those
    /// nodes carry **source** coordinates, the same ones the reference writes, so no widening
    /// has to be taken back off. A struct without a typed reading (a file the grammar refused, or
    /// one with no `build()`) keeps the masked reading, which the C4 gate counts per component
    /// rather than treating as an empty list.
    pub(crate) fn source_positions(&self) -> ComponentPositions {
        let mut calls = Vec::new();
        #[cfg(feature = "syntax")]
        if let Some(render) = &self.typed_render {
            crate::build::compile::ets_source_map::collect_calls(&render.items, &mut calls);
        } else if let Some(body) = &self.build_body {
            body_calls(body, self, &mut calls);
        }
        #[cfg(not(feature = "syntax"))]
        if let Some(body) = &self.build_body {
            body_calls(body, self, &mut calls);
        }
        ComponentPositions {
            name: self.name.clone(),
            declaration: self.declaration,
            build: self.build_position,
            fields: self
                .fields
                .iter()
                .map(|field| (field.name.clone(), field.position))
                .collect(),
            calls,
        }
    }
}

pub(crate) fn decorator_name(expr: &oxc_ast::ast::Expression<'_>) -> Option<String> {
    match expr {
        oxc_ast::ast::Expression::Identifier(id) => Some(id.name.to_string()),
        oxc_ast::ast::Expression::CallExpression(call) => {
            if let oxc_ast::ast::Expression::Identifier(callee) = &call.callee {
                Some(callee.name.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// An import statement: `import …`, `import type …`, or `import x = require(…)`.
///
/// The statement node decides it, so a leading comment that spells `import` is not mistaken for
/// one and a re-export stays an ordinary top-level statement.
#[cfg(any(not(feature = "syntax"), test))]
pub(crate) fn is_import_stmt(statement: &Statement<'_>) -> bool {
    matches!(
        statement,
        Statement::ImportDeclaration(_) | Statement::TSImportEqualsDeclaration(_)
    )
}

pub(crate) fn take_with_comments(prepared: &str, start: usize, end: usize) -> String {
    let text = crate::build::lower::ets_output::with_leading_comments(prepared, start, end);
    // `with_leading_comments` reaches back over every comment, including one written after the
    // previous statement on its own line. That one belongs to the previous declaration (the
    // reference keeps it on the declaration's line), so it is not part of this node's text
    // (measured: `fixtures/trailing-comment`, `TRAILING_*` markers).
    let from = end.saturating_sub(text.len());
    let mut at = from;
    for token in crate::build::lex::tokenize(&prepared[from..end]) {
        if token.kind != crate::build::lex::Kind::Comment {
            break;
        }
        let comment_at = from + token.start;
        let line_start = prepared[..comment_at]
            .rfind('\n')
            .map_or(0, |newline| newline + 1);
        if !prepared[line_start..comment_at].trim().is_empty() {
            at = from + token.end;
            // Skip the line break that ends the comment.
            at = prepared[at..end]
                .find('\n')
                .map_or(at, |offset| at + offset + 1);
            continue;
        }
        at = from + token.start;
        break;
    }
    // The slice begins at the comment token, which drops the indentation written in front of
    // it while the block's continuation lines keep theirs: one comment arrived as `/**` at
    // column zero with ` * …` at three (`fixtures/indent-unit`). Start at the line instead —
    // but only when nothing but whitespace stands between the two, so a comment trailing code
    // on the same line keeps the current behaviour.
    let line_start = prepared[..at].rfind('\n').map_or(0, |newline| newline + 1);
    let start = if prepared[line_start..at].trim().is_empty() {
        line_start
    } else {
        at
    };
    reindent_to_printer(prepared[start..end].to_string())
}

/// The printer's indentation unit: every statement it re-emits sits at four spaces per level.
const PRINTER_INDENT: usize = 4;

/// A member or statement moved from the source's indent unit to the printer's four spaces.
///
/// A text that carries a comment keeps its own spelling, so it also keeps the source's
/// indentation — two spaces per level in this corpus — while everything the printer re-emits
/// sits at four. One file then held both units (`fixtures/indent-unit`; the comment classifier's
/// `indent-only` files).
///
/// Rules, all measured on `fixtures/indent-unit`:
///
/// * a code line moves from `level * unit` to `level * 4`;
/// * a block comment's continuation is the level's indent plus one, so it moves from
///   `level * unit + 1` to `level * 4 + 1` (`[2, 3, 3]` becomes `[4, 5, 5]`; scaling by two
///   would give `[4, 6, 6]`);
/// * a leading comment block belongs to the declaration that follows it, so it takes that
///   declaration's level however the source indented it;
/// * a line inside a template literal is content, not layout: not one space of it moves;
/// * a line whose indent is not a multiple of the unit, and a text with no code line or no
///   indent at all (a top-level statement reaches the printer already at column zero), are
///   left as written rather than guessed.
pub(crate) fn reindent_to_printer(text: String) -> String {
    let unit = source_indent_unit(&text);
    // A text whose first code line sits at column zero (a top-level `class` / `function`) still
    // has indented members inside it, so the conversion runs; only a text with no indented code
    // line at all is left alone.
    let base = first_code_indent(&text);
    if unit == 0 || unit == PRINTER_INDENT {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut in_block_comment = false;
    let mut in_template = false;
    let mut seen_code = false;
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let leading = line.len() - line.trim_start().len();
        let body = &line[leading..];
        if in_template {
            out.push_str(line);
            if closes_template(body) {
                in_template = false;
            }
            continue;
        }
        let continuation = in_block_comment || body.starts_with('*');
        let opening = body.starts_with("/*");
        let anchored = base > 0 && !seen_code && (continuation || opening);
        let level = if anchored {
            Some(base / unit)
        } else if continuation {
            (leading > 1).then(|| (leading - 1) / unit)
        } else if leading == 0 || leading % unit != 0 {
            None
        } else {
            Some(leading / unit)
        };
        match level {
            Some(level) => {
                let width = if continuation {
                    level * PRINTER_INDENT + 1
                } else {
                    level * PRINTER_INDENT
                };
                for _ in 0..width {
                    out.push(' ');
                }
            }
            None => {
                for _ in 0..leading {
                    out.push(' ');
                }
            }
        }
        out.push_str(body);
        if !body.is_empty() && !opening && !continuation {
            seen_code = true;
        }
        if opening && !body.contains("*/") {
            in_block_comment = true;
        } else if in_block_comment && body.contains("*/") {
            in_block_comment = false;
        }
        if opens_template(body) {
            in_template = true;
        }
    }
    out
}

/// The source's indentation unit: the smallest positive indent among the text's code lines.
///
/// Block comment lines are skipped — a continuation sits at the level's indent plus one, so a
/// comment at the top level would otherwise report `1` as the unit.
fn source_indent_unit(text: &str) -> usize {
    let mut unit = 0usize;
    // A block of commented-out code is not code: its lines sit at whatever indent the old
    // implementation had (`ConfigInfo.ets` keeps one at a single space), which would halve the
    // unit and double every level (`fixtures/indent-unit` shares the same tracking). The two
    // state transitions match `reindent_to_printer`'s own loop exactly.
    let mut in_block_comment = false;
    for line in text.lines() {
        let leading = line.len() - line.trim_start().len();
        let body = line.trim_start();
        if in_block_comment {
            if body.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if body.starts_with("/*") {
            if !body.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }
        if leading == 0 || body.is_empty() || body.starts_with('*') {
            continue;
        }
        if unit == 0 || leading < unit {
            unit = leading;
        }
    }
    unit
}

/// The indent of the text's first code line, which a leading comment block inherits.
fn first_code_indent(text: &str) -> usize {
    // A block of commented-out code is not code either: `ConfigInfo.ets` keeps a whole old
    // implementation inside `/* … */` after a member's comment, and its lines sit at four
    // spaces while the member itself sits at two. Reading one of those as the first code line
    // anchored the comment one level too deep (8 where the reference writes 4).
    let mut in_block_comment = false;
    for line in text.lines() {
        let leading = line.len() - line.trim_start().len();
        let body = line.trim_start();
        if in_block_comment {
            if body.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if body.starts_with("/*") {
            if !body.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }
        if body.is_empty() || body.starts_with('*') {
            continue;
        }
        return leading;
    }
    0
}

/// Whether this line's backticks leave a template literal open.
fn opens_template(body: &str) -> bool {
    body.bytes().filter(|byte| *byte == b'`').count() % 2 == 1
}

/// Whether this line closes the template literal the previous lines opened.
fn closes_template(body: &str) -> bool {
    opens_template(body)
}

/// Where a class statement's text begins: at its first decorator, when it has one.
///
/// ArkTS writes a class decorator ahead of the keyword it decorates (`@Observed export class`),
/// and the parser starts the exported statement at `export` — the decorators sit outside its
/// span. Slicing from there dropped them, so a `@Observed` class arrived without the marker the
/// runtime observation machinery keys on. The class node keeps the decorators, so their own
/// span gives the text back; a class without decorators keeps the statement's start.
pub(crate) fn class_decorator_start(
    class: &oxc_ast::ast::Class<'_>,
    statement_start: usize,
) -> usize {
    class
        .decorators
        .first()
        .map(|decorator| decorator.span.start as usize)
        .filter(|start| *start < statement_start)
        .unwrap_or(statement_start)
}

/// Element type of `xxx[]` / `Array<xxx>` / `xxx`, as written.
pub(crate) fn element_type(ty: &str) -> Option<String> {
    // `T[]` and `Array<T>`, both read from the token stream: the brackets and the angle
    // brackets are punctuation tokens, so the element type is the text between them.
    let tokens = crate::build::lex::tokenize(ty);
    let significant: Vec<_> = tokens
        .iter()
        .filter(|t| t.kind != crate::build::lex::Kind::Comment)
        .collect();
    if significant.len() >= 2
        && significant[significant.len() - 2].is_punct('[')
        && significant[significant.len() - 1].is_punct(']')
    {
        let end = significant[significant.len() - 2].start;
        return Some(ty[..end].trim().to_string());
    }
    let is_array = significant
        .first()
        .is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "Array");
    if is_array && significant.len() >= 3 && significant[1].is_punct('<') {
        let close = crate::build::lex::matching_delimiter(ty, significant[1].start)?;
        return Some(ty[significant[1].end..close].trim().to_string());
    }
    None
}

/// Map variable name → element type for ForEach arrays: top-level
/// `const MODELS: ModelSpec[] = …` and component fields (`{name}: T[]`).
/// The reference's checker supplies these to the key function; here they come from the
/// written annotations instead of from inference.
pub(crate) fn collect_array_types(
    comp: &ComponentInfo,
) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for stmt in &comp.top_level {
        let text = stmt.trim_start();
        // `const name: Type = …` read as tokens.
        let tokens: Vec<_> = crate::build::lex::tokenize(text).into_iter().collect();
        let mut index = 0usize;
        if tokens
            .get(index)
            .is_none_or(|t| t.kind != crate::build::lex::Kind::Ident || t.text != "const")
        {
            continue;
        }
        index += 1;
        let Some(name_token) = tokens.get(index) else {
            continue;
        };
        if name_token.kind != crate::build::lex::Kind::Ident {
            continue;
        }
        index += 1;
        if tokens.get(index).is_none_or(|t| !t.is_punct(':')) {
            continue;
        }
        index += 1;
        let type_start = tokens.get(index).map(|t| t.start);
        let mut equals = None;
        for (offset, token) in tokens.iter().enumerate().skip(index) {
            if token.is_punct('=') {
                equals = Some(offset);
                break;
            }
        }
        let (Some(type_start), Some(equals)) = (type_start, equals) else {
            continue;
        };
        let name = name_token.text;
        let ty = text[type_start..tokens[equals].start].trim();
        if let Some(elem) = element_type(ty) {
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                map.insert(name.to_string(), elem);
            }
        }
    }
    for f in &comp.fields {
        if let Some(ty) = &f.type_text {
            if let Some(elem) = element_type(ty) {
                map.insert(f.name.clone(), elem);
            }
        }
    }
    map
}

/// Rewrite `this.badge(...)` into `this.badge.bind(this)(...)` and pull each
/// such call out of the parsed body as a verbatim statement (the call-on-call
/// shape is unparseable by the view walker). Returns the remaining body and
/// the raw statement texts, in source order.
/// The body a component emits, plus the builder table it needs.
///
/// A statement-level `this.name(…)` on a struct `@Builder` becomes a bare `name(…)` so the
/// walker emits `this.name(…)` at that exact position; a call inside an argument list keeps
/// its `this.` form and is left to normal expression handling.
pub(crate) fn prepare_build_body(
    body: &str,
    comp: &ComponentInfo,
) -> (String, Vec<crate::build::ets_compile::Builder>) {
    let mut prepared = String::new();
    // The bound form is written only outside an arrow the source wrote: the reference binds a
    // statement at the top of `build()`, and leaves the same statement inside
    // `builder: () => { … }` as written (measured: `fixtures/builder-arrow-call`). A loop's item
    // generator is not one of those — it is a component block the reference expands statement by
    // statement — which is what [`user_arrow_body_ranges`] reads from the nodes.
    let arrow_bodies = user_arrow_body_ranges(body);
    let mut line_starts: Vec<usize> = vec![0];
    for (index, byte) in body.bytes().enumerate() {
        if byte == b'\n' && index + 1 < body.len() {
            line_starts.push(index + 1);
        }
    }
    // The statement's argument may span several lines (an object literal the source wrapped),
    // so the call is measured on the whole body rather than on one line.
    let mut copied = 0usize;
    for (index, &start) in line_starts.iter().enumerate() {
        if start < copied
            || arrow_bodies
                .iter()
                .any(|(from, to)| start >= *from && start < *to)
        {
            continue;
        }
        let line_end = line_starts.get(index + 1).copied().unwrap_or(body.len());
        let line = &body[start..line_end];
        let trimmed = line.trim_start();
        let Some(bname) = comp
            .struct_builders
            .iter()
            .map(String::as_str)
            .find(|name| trimmed.starts_with(&format!("this.{name}(")))
        else {
            continue;
        };
        let indent = &line[..line.len() - trimmed.len()];
        let paren = start + indent.len() + "this.".len() + bname.len();
        let Some(close) = matching_paren(&body[paren..]) else {
            continue;
        };
        let inner = &body[paren + 1..paren + close];
        let arguments =
            crate::build::stage::process_custom_component::builder_param_proxy(bname, inner)
                .unwrap_or_else(|| inner.to_string());
        prepared.push_str(&body[copied..start]);
        prepared.push_str(indent);
        prepared.push_str(&format!("this.{bname}.bind(this)({arguments})"));
        let after = paren + close + 1;
        // The walker prints statements with their terminator; a statement the source left open
        // takes one too.
        let tail_end = line_starts
            .iter()
            .copied()
            .find(|&next| next > after)
            .unwrap_or(body.len());
        if !body[after..tail_end].trim().starts_with(';') && body[after..tail_end].trim().is_empty()
        {
            prepared.push(';');
        }
        copied = after;
    }
    prepared.push_str(&body[copied..]);
    let mut builders = comp.builders.clone();
    for other in &comp.struct_builder_methods {
        let name = other
            .signature
            .split('(')
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .last()
            .unwrap_or_default()
            .to_string();
        if !name.is_empty() && !builders.iter().any(|b| b.name == name) {
            builders.push(crate::build::ets_compile::Builder {
                name,
                params: Vec::new(),
                body: String::new(),
                is_export: false,
                order: 0,
                comment: Vec::new(),
            });
        }
    }
    (prepared, builders)
}

/// The offset of the `)` that closes the `(` at offset 0 of `text`, skipping quoted text.
fn matching_paren(text: &str) -> Option<usize> {
    if !text.starts_with('(') {
        return None;
    }
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut i = 0usize;
    while let Some(c) = text[i..].chars().next() {
        if let Some(open) = quote {
            if c == '\\' {
                i += 1;
                i += text[i..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
            if c == open {
                quote = None;
            }
            i += c.len_utf8();
            continue;
        }
        match c {
            '\'' | '"' | '`' => quote = Some(c),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += c.len_utf8();
    }
    None
}

/// The byte ranges of the arrow bodies whose statements the reference copies instead of
/// expanding — every arrow the source wrote that is not a component block.
///
/// The distinction is a property of the node, not of a line. A block the reference reaches
/// through a component is expanded statement by statement (`processComponentChild`,
/// `process_component_build.js`), and the loop item generator is walked the same way; every
/// other arrow it meets is an ordinary argument it copies. In the body this pass receives, the
/// walker's own shape makes the two nodes tell themselves apart:
///
/// * a child block is the trailing arrow argument of a component construction
///   (`Column(() => { … })`, `Column({ space: 4 }, () => { … })`);
/// * a loop's item generator is `ForEach` / `LazyForEach`'s second argument, and the
///   `Repeat` chain's `.each(…)` / `.template(…)` callback — `ProxyPage.ts:824` carries
///   `this.TabBuilder.bind(this)(group.name, index);` because of exactly this rule, and the
///   same shape appears in `Xb_TabComponent.ts:96`, `CardEdit.ts:143`, `PXSecScreen.ts:294`
///   and `Resources.ts:1322`.
///
/// Everything else — a `builder:` property value, an `onClick` callback, a `bindSheet` argument
/// — is returned here, so `prepare_build_body` leaves the statements inside it as written
/// (`fixtures/builder-arrow-call`: the call inside `builder: () => { … }` keeps its plain form).
#[cfg(feature = "syntax")]
fn user_arrow_body_ranges(body: &str) -> Vec<(usize, usize)> {
    match typed_arrow_bodies::user_arrow_body_ranges(body) {
        Some(ranges) => ranges,
        None => fall_back(|| user_arrow_body_ranges_oxc(body)),
    }
}

/// [`user_arrow_body_ranges`] on the default build: the `oxc` visitor's reading only.
#[cfg(not(feature = "syntax"))]
fn user_arrow_body_ranges(body: &str) -> Vec<(usize, usize)> {
    user_arrow_body_ranges_oxc(body)
}

/// The `oxc` body of [`user_arrow_body_ranges`] — the default build's reading and the typed
/// arm's refusal fallback (function body 0 行改动).
fn user_arrow_body_ranges_oxc(body: &str) -> Vec<(usize, usize)> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, body, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        // `parse_build_at` parses the same text right after this pass and reports the failure
        // there; with no node to read there is no arrow to tell apart either.
        return Vec::new();
    }
    let mut collector = ArrowBodies::default();
    collector.visit_program(&parsed.program);
    let mut bodies = collector.all;
    bodies.retain(|span| !collector.expanded.contains(span));
    bodies
}

/// Every arrow body in a build body, and the ones the reference expands as a component block.
#[derive(Default)]
struct ArrowBodies {
    all: Vec<(usize, usize)>,
    expanded: Vec<(usize, usize)>,
}

impl<'a> Visit<'a> for ArrowBodies {
    fn visit_arrow_function_expression(&mut self, arrow: &ArrowFunctionExpression<'a>) {
        // `() => expr` has no statement list: there is nothing to rewrite inside it.
        if !arrow.expression {
            let span = arrow.body.span;
            self.all.push((span.start as usize, span.end as usize));
        }
        walk::walk_arrow_function_expression(self, arrow);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        // The decision is made where the argument position is known, not from the callee's
        // spelling alone.
        let generator = is_loop_call(call) || is_repeat_generator(call);
        let child_block = is_component_construction(call);
        for (index, argument) in call.arguments.iter().enumerate() {
            let Argument::ArrowFunctionExpression(arrow) = argument else {
                continue;
            };
            if arrow.expression {
                continue;
            }
            let expanded = if generator {
                // `ForEach(source, (item) => { … }, key)`: only the generator is expanded.
                index == 1
            } else if child_block {
                // A component's child block is written without parameters; the trailing arrow
                // of a construction that carries a callback keeps it (`@BuilderParam` sites are
                // read the same way the source wrote them).
                index + 1 == call.arguments.len() && arrow.params.items.is_empty()
            } else {
                false
            };
            if expanded {
                let span = arrow.body.span;
                self.expanded.push((span.start as usize, span.end as usize));
            }
        }
        walk::walk_call_expression(self, call);
    }
}

/// `ForEach(source, item => …)` / `LazyForEach(…)`: the loop whose item generator the reference
/// renders as a component block.
fn is_loop_call(call: &CallExpression<'_>) -> bool {
    matches!(callee_identifier(call), Some("ForEach" | "LazyForEach"))
}

/// `Repeat(source).each(source, (item) => …)` / `.template(…)`: the same role, one link later.
///
/// The link is on the `Repeat` chain, so the receiver is unwrapped until the name is known:
/// `Repeat(…)` directly, or a chain of attribute calls standing on it.
fn is_repeat_generator(call: &CallExpression<'_>) -> bool {
    let Expression::StaticMemberExpression(member) = &call.callee else {
        return false;
    };
    if member.property.name != "each" && member.property.name != "template" {
        return false;
    }
    let mut object = &member.object;
    loop {
        match object {
            Expression::CallExpression(inner) => {
                if callee_identifier(inner) == Some("Repeat") {
                    return true;
                }
                object = &inner.callee;
            }
            Expression::StaticMemberExpression(inner) => object = &inner.object,
            _ => return false,
        }
    }
}

/// Whether the call constructs a component: its callee is a bare name, which the walker prints
/// with a capital (`Column(…)`, `ListItemGroup(…)`). A member call is an attribute or a plain
/// function of the file and never takes a child block.
fn is_component_construction(call: &CallExpression<'_>) -> bool {
    callee_identifier(call).is_some_and(|name| name.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// The name a call invokes, when the callee is a bare identifier.
fn callee_identifier<'a>(call: &'a CallExpression<'a>) -> Option<&'a str> {
    match &call.callee {
        Expression::Identifier(id) => Some(id.name.as_str()),
        _ => None,
    }
}

/// Parse the `@Entry @Component struct` blocks and their fields.
/// Struct-level `@Builder` method names, scanned from the raw source: their
/// decorators are masked before oxc parses, so the names must be collected here
/// (a `@Builder`-masked method looks like an ordinary method to the parser).
pub(crate) fn struct_builder_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    for (i, _) in source.match_indices("@Builder") {
        let after = &source[i + "@Builder".len()..];
        let head = after.trim_start();
        let head = head.strip_prefix("private").unwrap_or(head).trim_start();
        let head = head.strip_prefix("public").unwrap_or(head).trim_start();
        let name_end = head
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .count();
        if name_end > 0 {
            names.push(head[..name_end].to_string());
        }
    }
    names
}

/// Names declared as methods inside a `struct` body.
///
/// A method and a component call can share a name (`Title(t: ResourceStr) { … }` next to
/// `this.Title(x)`), and only the declaration must keep its parameter list. Declarations
/// sit one level inside the struct, so the indent is the signal used here.
/// Decorators that only exist in the V2 protocol. Their presence lowers the struct to
/// `ViewV2` even when `@ComponentV2` is not spelled out.
pub(crate) const V2_DECORATORS: &[&str] = &[
    "ComponentV2",
    "Local",
    "Param",
    "Once",
    "Event",
    "Provider",
    "Consumer",
    "Monitor",
    "Computed",
    "ObservedV2",
    "Trace",
    "LocalBuilder",
];

/// The protocol a component lowers to. The file-level `protocol` is the default the caller
/// selected; a struct whose own decorators say otherwise overrides it.
pub(crate) fn protocol_for(comp: &ComponentInfo, default: Protocol) -> Protocol {
    if comp.is_v2 == default.v2 {
        default
    } else if comp.is_v2 {
        V2_PROTOCOL
    } else {
        V1_PROTOCOL
    }
}

pub(crate) fn struct_method_names(source: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut in_struct = false;
    let mut depth = 0i32;
    for line in source.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        // `struct X`, `export struct X` and `export default struct X` all declare one; missing
        // the exported spellings leaves every method of that struct uncollected, and the
        // builder rewriter then treats their declarations as calls.
        // `struct X` / `export struct X` / `export default struct X`, read from the first
        // tokens so a comment above the line does not change the answer.
        let declares_struct = {
            let tokens: Vec<_> = crate::build::lex::tokenize(trimmed)
                .into_iter()
                .filter(|t| t.kind != crate::build::lex::Kind::Comment)
                .collect();
            let mut at = 0usize;
            if tokens
                .get(at)
                .is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "export")
            {
                at += 1;
            }
            if tokens
                .get(at)
                .is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "default")
            {
                at += 1;
            }
            tokens
                .get(at)
                .is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "struct")
        };
        if !in_struct && declares_struct && line.contains('{') {
            in_struct = true;
            depth = line.matches('{').count() as i32 - line.matches('}').count() as i32;
            continue;
        }
        if !in_struct {
            continue;
        }
        if indent == 2 {
            let name_end = trimmed
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .count();
            if name_end > 0 {
                let rest = &trimmed[name_end..];
                if rest.starts_with('(') {
                    // Every struct member that takes a parameter list counts: the rewriter
                    // needs to tell a declaration from a call, and a `@LocalBuilder` method
                    // may start with either case (`dialogContent` is lowercase).
                    let name = &trimmed[..name_end];
                    if !names.contains(&name.to_string()) {
                        names.push(name.to_string());
                    }
                }
            }
        }
        depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
        if depth <= 0 {
            in_struct = false;
        }
    }
    names
}

/// One component file, read once.
///
/// The parser sees the prepared text — masked decorators, `struct` → `class`, child blocks
/// rewritten — so every node span indexes into [`ComponentFile::prepared`]. Reading the file
/// once means the import list and the components describe the same parse; a caller never
/// re-scans the source line by line to find what the parser already knows.
pub(crate) struct ComponentFile {
    /// Every name the file reads as a value, so the kit expansion drops a binding that only
    /// appears in a type — decided on the tree, not by scanning the text.
    pub(crate) value_used: std::collections::HashSet<String>,
    /// Every `import` declaration in source order, taken by node span so a clause spread over
    /// several lines (or carrying a comment) comes out whole.
    pub(crate) imports: Vec<String>,
    pub(crate) components: Vec<ComponentInfo>,
    /// Top-level statements with the source offset they start at, `@Builder` declarations
    /// excluded. A file with no struct still needs them in order around its helpers.
    pub(crate) top_level_ordered: Vec<(usize, String)>,
    /// The file's `@Builder function` table, whether or not it declares a struct.
    pub(crate) builders: Vec<crate::build::ets::Builder>,
    pub(crate) extends: Vec<crate::build::ets::ExtendFn>,
    /// The file's `@AnimatableExtend` declarations as `(component, property)`.
    ///
    /// A call site for one of these is not `{Comp}.{attr}(…)`: the reference appends
    /// `elmtId`, `isInitialRender` and `this` and emits a bare `{property}(…)` call
    /// (`process_component_build.js::isExtendFunctionNode`), so the attribute list needs to know
    /// which `(component, name)` pairs came from an animatable extend rather than a plain
    /// `@Extend`.
    ///
    /// The attribute list is reached without the file, so the same table is published to it by
    /// `process_ui_syntax::set_animatable_extends` when this struct is built
    /// (`read_component_file`); this copy keeps the declarations on the file for callers that
    /// already hold it.
    #[allow(dead_code)] // read path is the published thread-local; see the doc above
    pub(crate) animatable_extends: Vec<(String, String)>,
}

#[derive(Clone, Copy)]
pub(crate) struct Protocol {
    /// V2 (`@ComponentV2`) semantics.
    pub(crate) v2: bool,
}

pub(crate) const V1_PROTOCOL: Protocol = Protocol { v2: false };
pub(crate) const V2_PROTOCOL: Protocol = Protocol { v2: true };

#[cfg(test)]
mod tests {
    use crate::build::lower::ets_transpile::{transpile, TranspileOptions};

    /// Lower one source file with no project context (the kit config dirs and the project
    /// builder table are only read by the `@kit.*` and cross-file passes).
    fn lower(source: &str) -> String {
        let opts = TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        transpile(source, &opts).expect("the fixture lowers").text()
    }

    /// A `@Builder` call written inside a `ForEach` item generator takes the bound form.
    ///
    /// The generator's body is a component block, not a callback: the reference walks it with
    /// the same statement pass `build()` gets, so `this.tab(…)` becomes
    /// `this.tab.bind(this)(…)` and never a component frame (measured on the packed reference:
    /// `ProxyPage.ts:824`, `Xb_TabComponent.ts:96`, `CardEdit.ts:143`, `PXSecScreen.ts:294`).
    #[test]
    fn a_builder_call_in_a_loop_item_body_is_bound() {
        let out = lower(
            r#"
@Entry
@Component
struct Page {
  @Builder
  tab(name: string, index: number) {
    Text(name)
  }

  build() {
    Column() {
      List() {
        ForEach(this.names, (name: string, index: number) => {
          this.tab(name, index)
        })
      }
    }
  }
}
"#,
        );
        assert!(out.contains("this.tab.bind(this)(name, index)"), "{out}");
        assert!(!out.contains("tab.observeComponentCreation2"), "{out}");
    }

    /// A `@Builder` method's body line is its own, not `build()`'s.
    ///
    /// Each field feeds the `{ page, line, col }` a child construction writes, so the two must
    /// differ whenever the methods start on different lines.
    #[test]
    fn a_builder_method_carries_its_own_body_line() {
        let source = r#"
@Entry
@Component
struct Page {
  build() {
    Column() {
      Text('x')
    }
  }

  @Builder
  sheet() {
    if (this.show) {
      Text('y')
    }
  }
}
"#;
        let components = crate::build::lower::ets_component::parse_components(source, &[])
            .expect("the fixture parses");
        let page = &components[0];
        assert_eq!(page.build_body_line, 5);
        assert_eq!(page.struct_builder_methods.len(), 1);
        assert_eq!(page.struct_builder_methods[0].body_line, 12);
    }

    /// The same call inside a callback the source wrote stays as written.
    ///
    /// `fixtures/builder-arrow-call` measures the rule for a `builder:` property; an `onClick`
    /// is the other shape that must not be bound, because its body is an argument the reference
    /// copies rather than a block it expands.
    #[test]
    fn a_builder_call_inside_a_callback_is_left_as_written() {
        let out = lower(
            r#"
@Entry
@Component
struct Page {
  @Builder
  tab(name: string) {
    Text(name)
  }

  build() {
    Column() {
      Text('host')
        .onClick(() => {
          this.tab('clicked')
        })
    }
  }
}
"#,
        );
        assert!(out.contains("this.tab('clicked')"), "{out}");
        assert!(!out.contains("this.tab.bind(this)('clicked')"), "{out}");
    }
}
