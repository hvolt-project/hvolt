//! The plain lowering: a file that declares no component.
//!
//! A plain `.ets`/`.ts` file is ordinary TypeScript with at most two ArkTS-only spellings of
//! its own: the `@Sendable` / `@Concurrent` decorators (they have no TypeScript form, so they
//! travel as `DirectiveFlags` and the print writes the `"use sendable"` / `"use concurrent"`
//! prologue) and, rarely, an `@AnimatableExtend` declaration whose body is a leading-dot
//! attribute chain. Both are read off the syntax tree — the file is parsed as it is, never
//! through a masked copy — and the staged text is the source with exactly those spellings
//! blanked and the imports the reference expands written in. Nothing re-prints the program: a
//! statement's own bytes are what `es2abc` compiles.
//!
//! This module is the plain counterpart of [`crate::build::lower::ets_component`]; both end in
//! [`crate::build::lower::ets_output`], which owns the layout the two routes still share.

use std::collections::BTreeMap;

use crate::aim::node::AimFile;
use crate::build::ets::sendable::SendableFacts;
use crate::build::stage::process_import::{emit_import, KitEntry, ValueArm};

/// Lower one plain module to the TypeScript that `es2abc` compiles.
///
/// Every statement is carried over as written; an import is rewritten from its tree node — the
/// request it names, and the bindings the file actually reads — and the two ArkTS-only
/// decorators are blanked, their directive facts handed to [`lower_to_aim`]'s AIM stage.
///
/// A source the parser rejects is an error rather than a fallback: a second, text-based path
/// would produce a file the compiler cannot fully describe, and the failure would surface as a
/// missing symbol at run time instead of here.
pub(crate) fn lower(
    src: &str,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Result<String, String> {
    // The text carries no directive prologue: the `@Sendable` / `@Concurrent` facts travel as
    // `DirectiveFlags` and the AIM print writes them (see [`lower_to_aim`]). The transpile chain
    // hands the facts over itself, so it asks for the text alone here.
    prepare(src, kits).map(|(opened, _)| opened)
}

/// What the plain route hands its caller: the lowered file as AIM nodes, or the text the
/// pre-P6.2 pipeline produced.
pub(crate) enum PlainFile {
    /// The file became AIM. `source` is the text the nodes were lowered from: the printer's
    /// input, and the fallback if printing would lose a comment.
    Aim { nodes: AimFile, source: String },
    /// The lowered text: the AIM stage is off, the currency is `ts`, or the file is outside the
    /// lowering's slice.
    Text(String),
}

impl PlainFile {
    /// The TypeScript `es2abc` consumes.
    pub(crate) fn text(self) -> String {
        match self {
            PlainFile::Aim { nodes, source } => {
                crate::build::lower::aim_stage::print_aim(&source, &nodes)
            }
            PlainFile::Text(text) => text,
        }
    }
}

/// Lower one plain module to the AIM currency, with its `@Sendable` / `@Concurrent` declarations
/// recorded as `DirectiveFlags`.
///
/// The directive prologue is written where `es2abc` reads it: `aim_stage::print_aim` rebuilds
/// `"use sendable"` / `"use concurrent"` from the flags, so this route never injects the directive
/// as text. `HVOLT_AIM=off` and `HVOLT_AIM_CURRENCY=ts` keep the old text writer
/// (`sendable::apply_directives`) as the rollback path, exactly as the transpile route does.
pub(crate) fn lower_to_aim(
    src: &str,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Result<PlainFile, String> {
    let (opened, facts) = prepare(src, kits)?;
    // The AIM currency is entered for **every** plain module, with or without a directive
    // prologue to rebuild. That used to be gated on `facts.is_empty()` because printing a file
    // there was a normalisation (`plain-ts-shorthand`, `common-vpn-service`, measured
    // 2026-12-03); the printer is retired (D11-4: `print_aim` releases the passes' edits into the
    // text it was given and prints nothing), so the reason is gone and the gate was keeping the
    // pass chain -- P3's values, P4's `const enum` literals and P5's JavaScript half -- out of
    // every plain `.ts` module. `fixtures/probe-tsnocheck-ts`'s `helper.ts` is exactly that file
    // shape (`D11-4-JS-HALF.md` §1.3/§5).
    Ok(if crate::build::lower::aim_stage::wants_aim() {
        match crate::build::lower::aim_stage::aim_file(&opened, &facts) {
            Ok(nodes) => PlainFile::Aim {
                nodes,
                source: opened,
            },
            // The text is always good enough to compile, and the reason is named on stderr. The
            // AIM print would have written the prologue, so this path keeps the text writer.
            Err(reason) => {
                eprintln!("AIM: kept the lowered text ({reason})");
                PlainFile::Text(crate::build::ets::sendable::apply_directives(
                    &opened, &facts,
                ))
            }
        }
    } else {
        PlainFile::Text(crate::build::lower::aim_stage::through_aim(opened, &facts))
    })
}

fn prepare(
    src: &str,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Result<(String, SendableFacts), String> {
    // Keep the file as written: `settle_system_imports` later needs the original to see what
    // the lowering erased (a decorator's import, for one).
    let written = src;
    // A file that declares a top-level `@Builder function` carries view code the plain printing
    // would copy out untouched: the body is a component block, and the reference expands it into
    // the view stack whether or not the file also declares a struct (`PipManager.ets`,
    // `Popup.ets`, `Xb_Menu.ets`). The marker is the declaration itself, never the file name.
    if let Some(expanded) = crate::build::lower::ets_component::expand_helpers_only(src, kits)? {
        // This exit is text: it skips the AIM chain at the end of this function, so the enum
        // passes (P3/P4/P5) cannot run on it. All this exit owes the chain is the per-file fact
        // the next lowering reads, and it has to be published even when the answer is `false`,
        // because the flag is a thread-local shared by every file this thread lowers.
        crate::build::lower::aim_stage::note_js_half(crate::build::ets_transform::emits_js(
            written,
        ));
        return Ok((expanded, SendableFacts::default()));
    }
    // The two rewrites that do not depend on the route: the API-level comparison and the bare
    // `animateTo(…)` receiver. Both change the source's own text, and the shared lowering reads
    // the result, so they run before the tree is built.
    let source = crate::build::ets_compile::rewrite_api_available(src);
    let animated = crate::build::stage::process_ui_syntax::rewrite_animate_to(&source);
    // `struct` -> `class`: a no-op for the shapes this route receives (a file with a component
    // spelling is `ets_transpile`'s), kept because the staging loop also hands this route a
    // package file that declared a bare `struct`.
    let source = crate::build::ets_compile::preprocess(&animated);
    // One tree answers everything this route has to know about the text: which items are
    // imports, and which decorators are ArkTS-only. Nothing is masked and nothing is printed.
    let (lowered, facts) = rewrite_from_tree(&source, kits)?;
    // The `@kit.*` lines this pass expanded are settled here, where the file's own readings
    // are known: an unread symbol is erased and a type-only one stays `import type`, so
    // neither reaches the module's request array. Module-relative requests are left as
    // written for the assembly pass, which owns their urls.
    let settled = crate::build::ets_transform::settle_system_imports(&lowered, written);
    // P3 (`aim::pass::enum_members`) owns the members' values, P4 (`aim::pass::const_enum`) the
    // `const enum` uses and P5 (`aim::pass::js_half_emit`) the JavaScript half; all three are AIM
    // passes and the printer releases P3/P4 into the text (`aim_stage::settled_text`). P5 needs
    // no release — the back end reads its AIM — so all this tail owes the chain is the per-file
    // half fact (see `ets_transpile`).
    crate::build::lower::aim_stage::note_js_half(crate::build::ets_transform::emits_js(written));
    // `ESObject` is ArkTS's dynamic type and is printed `any` by the reference compiler
    // (`process_ui_syntax.js`): a source-shape fix, since es2abc erases type annotations
    // (measured: the rewrite does not move the bytecode of `EntryAbility`).
    let opened = crate::build::ets_transform::es_object_to_any(&settled);
    Ok((opened, facts))
}

/// The staged text and the directive facts, read off one syntax tree.
///
/// Three questions are answered from the tree, and nothing else changes:
///
/// * **which top-level items are imports** — a `@kit.*` clause becomes one statement per symbol
///   and a `.so` request its normalized url, both written by [`emit_import`];
/// * **which decorators are ArkTS-only** — `@Sendable` / `@Concurrent` cannot reach a TypeScript
///   parser, so they are blanked; the declaration each one decorates is recorded as a fact
///   ([`SendableFacts`]), which is how the AIM stage settles `DirectiveFlags`;
/// * **whether a declaration carries `@AnimatableExtend`** — its body is a leading-dot attribute
///   chain with no TypeScript form and no emitted helper on this route, so the declaration is
///   blanked whole, the shape the masking pass used to produce for it.
///
/// The blanking keeps every byte's width and every line break, so a span measured on the tree is
/// the same offset in the staged text and in the AIM lowered from it.
fn rewrite_from_tree(
    source: &str,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Result<(String, SendableFacts), String> {
    use crate::syntax::ast::{Decorator, ItemKind, SyntaxTree};

    let tree = SyntaxTree::parse(source)
        .map_err(|error| format!("plain source does not parse: {error}"))?;
    if let Some(error) = tree.errors().first() {
        let range = error.range();
        return Err(format!(
            "plain source does not parse: a recovered region at {}..{}: {}",
            u32::from(range.start()),
            u32::from(range.end()),
            error.text()
        ));
    }
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    // Every name the file reads as a value, for the `import type` decision a kit line takes.
    let value_used = ValueArm::of_build().names(source);
    for item in tree.body() {
        if !matches!(item.kind(), ItemKind::Import) {
            continue;
        }
        let (start, end) = item.span();
        // A comment written above the statement belongs to it the way the source wrote it; the
        // import it becomes carries the statement only (`emit_import` reads from the first real
        // token and drops the leading run, which is what the statement printer did too).
        let with_comments =
            crate::build::lower::ets_output::with_leading_comments(source, start, end);
        let from = end - with_comments.len();
        let emitted = emit_import(&with_comments, &value_used, kits);
        if emitted.is_empty() {
            continue;
        }
        // The statement's own line break lies outside the span and stays: the replacement ends
        // where the statement did, so the source's line structure is not rewritten.
        edits.push((from, end, emitted.join("\n")));
    }
    // The directive facts: only a class / function the decorator picks takes one. A method, a
    // parameter, a variable or a type alias is blanked below but settles no flag -- a class'
    // constructor is the one body `"use sendable"` goes into, and the class arm answers that.
    let decorations = crate::syntax::query::decorators::Decorations::of(&tree);
    let mut facts = SendableFacts::default();
    for decoration in decorations.hits() {
        match decoration.name() {
            Some("Sendable") => {
                let name = decoration.anchor().name().map(str::to_string);
                match decoration.anchor().declaration_kind() {
                    Some(ItemKind::Class) => facts.classes.extend(name),
                    Some(ItemKind::Function | ItemKind::ArktsFunction) => {
                        facts.functions.extend(name)
                    }
                    _ => {}
                }
            }
            Some("Concurrent") => {
                if matches!(
                    decoration.anchor().declaration_kind(),
                    Some(ItemKind::Function | ItemKind::ArktsFunction)
                ) {
                    facts
                        .concurrent
                        .extend(decoration.anchor().name().map(str::to_string));
                }
            }
            _ => {}
        }
    }
    // The two decorators themselves, wherever they stand: a declaration, a class member, a
    // parameter, a variable. The blanking reads the spelling only, so the raw node walk covers
    // one the anchor walk cannot place as well; the fixture corpus has none, but the blanking
    // has no reason to depend on that.
    for node in tree.root_node().descendants() {
        if node.kind() != crate::syntax::generated::SyntaxKind::DECORATOR {
            continue;
        }
        let decorator = Decorator::new(node);
        if !matches!(decorator.name().as_deref(), Some("Sendable" | "Concurrent")) {
            continue;
        }
        let (start, end) = decorator.span();
        edits.push((start, end, blank_of(source, start, end)));
    }
    for decoration in decorations.on_declarations() {
        if decoration.name() != Some("AnimatableExtend") {
            continue;
        }
        let (start, end) = decoration.anchor().span();
        edits.push((start, end, blank_of(source, start, end)));
    }
    Ok((
        crate::build::ets_assemble::apply_replacements(source, &edits),
        facts,
    ))
}

/// `source[start..end]` blanked to spaces, line breaks kept.
///
/// The replacement is read by offsets measured on the source, so it has to keep every byte's
/// width: a multi-byte character becomes one space per byte, the newlines stay the newlines.
fn blank_of(source: &str, start: usize, end: usize) -> String {
    let end = end.min(source.len());
    let start = start.min(end);
    let bytes: Vec<u8> = source.as_bytes()[start..end]
        .iter()
        .map(|byte| match byte {
            b'\n' | b'\r' => *byte,
            _ => b' ',
        })
        .collect();
    String::from_utf8(bytes).expect("a blank of spaces and line breaks")
}
