//! Route transpiled TypeScript through AIM.
//!
//! AIM sits between the front end (`ets_transpile`) and the byte code compiler (`es2abc`).
//! This module is the bridge: it lowers a transpiled file into AIM nodes and prints them
//! back out, so every real build exercises the intermediate layer instead of only the
//! fixture round-trip gate.
//!
//! `HVOLT_AIM=1` turns it on. A file AIM cannot handle yet falls back to the transpiled
//! text and says so on stderr, so completing the intermediate layer never breaks a build.
//!
//! ## One syntax base
//!
//! The AIM nodes and the print are the same whichever parser recognised the syntax; the only
//! base left is `crate::syntax`'s [`SyntaxTree`] plus `ets2aim`'s shared lowering, the
//! production front end since P6.1. [`Base`] keeps the name — and `HVOLT_AIM_BASE` keeps
//! accepting `typed` — because the switch used to select a second base, and a rollback level
//! must not silently become a no-op: `HVOLT_AIM=off` is the one that bypasses the stage whole.
//!
//! [`SyntaxTree`]: crate::syntax::ast::SyntaxTree

use crate::build::stage::trace::Switch;

use crate::aim::node::{
    AimFile, ClassDeclaration, ClassElement, Declaration, FunctionDeclaration, MethodKind,
};
use crate::aim::pass::{self, DeclarationPosition, PassFacts};
use crate::build::ets::sendable::{self, SendableFacts};

/// How the bridge is set to behave for this build.
///
/// Default is `check`: the build routes every file through AIM and reports any file whose
/// round-trip is not byte-identical. `HVOLT_AIM=trace` adds a per-file line, `HVOLT_AIM=off`
/// bypasses the layer, and `HVOLT_AIM=1` routes without reporting.
fn mode() -> Option<String> {
    match Switch::AimMode.value() {
        Some(value) if value == "off" || value == "0" => None,
        Some(value) => Some(value),
        None => Some("check".to_string()),
    }
}

/// Which syntax base the round trip parses with: `crate::syntax`'s tree is the only one left.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Base {
    Typed,
}

impl Base {
    /// The spelling `HVOLT_AIM_BASE` accepts, for messages.
    fn name(self) -> &'static str {
        match self {
            Base::Typed => "typed",
        }
    }
}

/// The base a build uses when `HVOLT_AIM_BASE` says nothing: the typed base, the only one.
const DEFAULT_BASE: Base = Base::Typed;

/// The base `HVOLT_AIM_BASE` names, or the default when it is unset.
///
/// A value that names no base is an error rather than a silent default: a misspelled switch must
/// not look like it took effect.
fn base_from(value: Option<&str>) -> Result<Base, String> {
    match value {
        None => Ok(DEFAULT_BASE),
        Some("typed") => Ok(Base::Typed),
        Some(other) => Err(format!("HVOLT_AIM_BASE={other} is not a base (typed)")),
    }
}

/// The base for the current process.
fn base() -> Base {
    match base_from(Switch::AimBase.value().as_deref()) {
        Ok(base) => base,
        Err(message) => {
            eprintln!("AIM: {message}; using {}", DEFAULT_BASE.name());
            DEFAULT_BASE
        }
    }
}

/// Lower `source` into AIM with `base` recognising the syntax (without printing it).
///
/// From P6.2 on the currency the transpile hands the assembler is the AIM file itself: the nodes
/// are printed once, where the text is still what `es2abc` consumes.
fn lower(source: &str, base: Base) -> Result<crate::aim::node::AimFile, String> {
    match base {
        #[cfg(feature = "syntax")]
        Base::Typed => lower_typed(source),
        // `crate::syntax` is not compiled without the feature, so the typed base cannot run.
        // Naming the build that can honour it is the point of keeping the switch: the
        // alternative — quietly skipping the intermediate layer — is the silent fallback P6.1
        // has to rule out.
        #[cfg(not(feature = "syntax"))]
        Base::Typed => {
            let _ = source;
            Err(format!(
                "HVOLT_AIM_BASE={} needs a build with the `syntax` feature",
                Base::Typed.name()
            ))
        }
    }
}

/// Lower `source` into AIM and print it back: the text currency (`HVOLT_AIM_CURRENCY=ts`), kept
/// byte for byte so the pre-P6.2 return value survives behind the switch.
fn roundtrip(source: &str, base: Base, facts: &SendableFacts) -> Result<(String, bool), String> {
    // The printer is retired from the production path (PR batch): the text currency is the
    // text the lowering read, with the prologue the directive flags name written back. The
    // lowering still runs -- it is where a refused file and the flags come from -- but nothing
    // is printed.
    let mut rebuilt = lower_with_facts(source, base, facts)?;
    // The same order `print_aim` uses: the settled members and enum values are released as
    // text first, then the directive prologue is written. The flag says whether the release
    // edited anything, which is what keeps the round-trip report quiet for those files.
    let (rewritten, settled) = settled_text(source, &mut rebuilt);
    let seen = text_directive_facts(&mut rebuilt);
    Ok((
        crate::build::ets::sendable::apply_directives(&rewritten, &seen),
        settled,
    ))
}

/// Lower, then settle the directive flags from the masks' name lists.
///
/// Population A of the flag producers (`PASS12-DESIGN.md` §1.2): the transpile path erased the
/// decorator before the parser saw it, so the fact travels as the mask's name list and is
/// matched against the declaration by name — the same names `inject_sendable` matched. The
/// settling itself is P1 (`aim::pass::directives::run`), the first AIM→AIM pass; this function
/// keeps only the wiring: lower, run the passes in their data order (P1, then P2, which reads
/// the class flag P1 settles), say what they edited.
fn lower_with_facts(source: &str, base: Base, facts: &SendableFacts) -> Result<AimFile, String> {
    let file = lower(source, base)?;
    settle(file, source, facts)
}

/// The pass chain on a file that is already AIM.
///
/// The direct front end (R7C: `ets2aim::lower_component_file`) builds its nodes off the typed
/// tree; the six passes read the nodes and the build-side facts, never the staged text, so the
/// same chain settles a constructed file. `source` is where the per-binding import answer and
/// the text release are measured; a constructed file passes the source it was built from.
fn settle(mut file: AimFile, source: &str, facts: &SendableFacts) -> Result<AimFile, String> {
    // The build-side facts AIM must not carry (`D11-DESIGN.md` §3.1): the project's `const enum`
    // tables — `ets_assemble` collects them from AIM before it lowers any file, and publishes them
    // here — and whether this file is the reference's JavaScript half. The table lives behind a
    // thread-local because it is published once per build, the same choice the
    // `@AnimatableExtend` table makes; `PassFacts` is what the passes read it through.
    let const_enums = crate::build::lower::enum_init::project_const_enums();
    // P6's value-position judgement is per binding and needs the source's scope resolution: a name
    // an inner parameter rebinds is not a read of the import (`D11-5-IMPORTS.md` §5). The answer is
    // the same per-binding rule the retired text pass used — `imports::value_bindings`'s
    // `get_resolved_references(symbol).any(flags().is_value())` — and its typed re-implementation
    // is `syntax::query::names::import_bindings_as_values`: every value-position reference is asked
    // which declaration answers it, and only an `import` answers count. Both bases' sets are held
    // equal file by file (`build/imports.rs`'s `typed_parity_gate`), so the pass stays
    // base-independent; the `syntax`-off build has no resolver compiled and passes `None`, which
    // leaves P6 on its own walk (`D11-6A-DIRECT-AIM.md` carve-out).
    let import_values = take_import_values().unwrap_or_else(|| import_value_bindings(source));
    let pass_facts = PassFacts {
        const_enums: &const_enums,
        emits_js: js_half_file(),
        sendable: facts,
        import_values: import_values.as_ref(),
    };
    // The pass contract (`D11-DESIGN.md` §3.1) is one entry per pass and one report per run. A
    // refusal keeps the file the lowering produced, the same "keep going, say so" rule
    // `aim_file`'s panic guard follows; P1 has no refusing shape today, so the arm is the
    // contract made visible rather than a path the corpus takes.
    report_pass(
        pass::directives::NAME,
        pass::directives::run(&mut file, &pass_facts),
    );
    // P2 reads the class flag P1 settled, so it runs after it (`D11-DESIGN.md` §3.2).
    report_pass(
        pass::optional_members::NAME,
        pass::optional_members::run(&mut file, &pass_facts),
    );
    // P3 has no producer to wait for: the member values are the source-language facts the text
    // pass used to write.
    report_pass(
        pass::enum_members::NAME,
        pass::enum_members::run(&mut file, &pass_facts),
    );
    // P4 reads P3's values plus the project table, and it runs before P5: a `const enum` use is a
    // literal by the time P5 drops the declaration that named it.
    report_pass(
        pass::const_enum::NAME,
        pass::const_enum::run(&mut file, &pass_facts),
    );
    // The staged text's release is measured **here**, before P5 runs, because P5's arm 1 is a
    // deletion: afterwards the AIM no longer carries the declaration the release has to erase, and
    // the `const enum` literal P4 substituted (whose span is the access it replaced) can no longer
    // be resolved against a table this file no longer declares. So the four tables are built on
    // the file the passes have settled and before the half settles it, and `settled_text` applies
    // them. That ordering is what P3/P4's cross-file carve-outs need: a `const enum` declared in a
    // file the reference emits as JavaScript is in this file's table, and its literal reaches the
    // staged text like any other (`D11-4-JS-HALF.md` §1.3).
    let mut release = sendable::optional_member_edits(source, &mut file);
    release.extend(crate::build::lower::enum_init::enum_member_edits(
        source, &mut file,
    ));
    release.extend(crate::build::lower::enum_init::const_enum_uses_edits(
        source, &mut file,
    ));
    if pass_facts.emits_js {
        release.extend(pass::js_half::edits(source, &file));
    }
    set_text_release(release);
    // P5 is the reference's JavaScript half (`ets_transform::emits_js`): a `const enum`
    // declaration goes, a non-`const` one becomes the object TypeScript's emit builds. It runs
    // last because both arms read P3's settled values and P4's substitution.
    report_pass(
        pass::js_half::NAME,
        pass::js_half::run(&mut file, &pass_facts),
    );
    // P6 is last (`D11-DESIGN.md` §3.2): the runtime visibility of an import binding is a fact
    // about the code the other passes left. P4 replaces a `const enum` use with a literal and P5
    // deletes the JavaScript half's type-only statements, so a binding's last value read can be
    // gone by the time this pass looks — judging before them would keep an import the program no
    // longer runs.
    report_pass(
        pass::imports::NAME,
        pass::imports::run(&mut file, &pass_facts),
    );
    Ok(file)
}

/// The imported bindings `source` reads in a value position, with the source's scope resolution
/// applied (`syntax::query::names::import_bindings_as_values`).
///
/// `None` means "no answer": the text does not parse whole, or the build has no typed tree to ask
/// (`syntax` off). P6 then falls back to its own identifier walk, the pre-D11-6a reading. A file
/// with no `import` token cannot bind a name by importing it, so the shortcut answers "nothing was
/// read as an import's value" without a parse — the property P6 is asking about.
fn import_value_bindings(source: &str) -> Option<std::collections::HashSet<String>> {
    #[cfg(feature = "syntax")]
    {
        if !source.contains("import") {
            return Some(std::collections::HashSet::new());
        }
        let tree = crate::syntax::ast::SyntaxTree::parse(source).ok()?;
        if !tree.errors().is_empty() {
            return None;
        }
        Some(crate::syntax::query::names::import_bindings_as_values(
            &tree,
        ))
    }
    #[cfg(not(feature = "syntax"))]
    {
        let _ = source;
        None
    }
}

/// Log one pass's report (`D11-DESIGN.md` §3.1 clause 7): a pass that edited something says
/// so, and a refusal keeps the file as it was and says why.
fn report_pass(name: &'static str, result: Result<pass::PassReport, pass::PassError>) {
    match result {
        Ok(report) if report.edits > 0 => {
            eprintln!("AIM-PASS {} edits={}", report.name, report.edits);
        }
        Ok(_) => {}
        Err(error) => eprintln!("AIM: {name} refused ({error})"),
    }
}

/// The base: `crate::syntax`'s tree recognises the syntax, and `ets2aim`'s shared lowering builds
/// the AIM nodes — the lowering the nodes were always built with.
///
/// `lower_program` answers `None` when **any** statement of the file is outside its slice. That
/// is a whole-file refusal, not a per-node one, and it stays visible: the message names the base
/// so a build log separates it from a parse failure and from a dropped comment. A file refused
/// this way keeps its transpiled text (`through_aim`'s fallback), which is what makes an
/// off-corpus shape (`declare`) a degradation instead of a wrong build.
#[cfg(feature = "syntax")]
#[expect(deprecated)] // `PendingDeclaration` is the channel `lower_file` stays total with.
fn lower_typed(source: &str) -> Result<crate::aim::node::AimFile, String> {
    // One reading for both the raw `.ets` front end and the staged text: `lower_file` parses
    // the file with `crate::syntax`, lowers every top-level item through the shared lowering,
    // and carries the component declarations (none on a staged text, which is a class).
    let file = crate::build::lower::ets2aim::lower_file(source)?;
    let lowered_whole = !file.statements.iter().any(|statement| {
        matches!(
            statement,
            crate::aim::node::Statement::PendingDeclaration(_)
        )
    });
    if !lowered_whole {
        return Err(
            "the typed base's shared lowering does not cover this whole file (a statement is \
             outside the slice)"
                .to_string(),
        );
    }
    Ok(file)
}

/// What the transpile hands its caller: the AIM nodes (the P6.2 currency) or the printed text
/// (the pre-P6.2 return value).
///
/// `HVOLT_AIM_CURRENCY=ts` restores the text currency; a file the lowering refuses falls back to
/// text whatever the currency says, because the transpiled text is always good enough to compile.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Currency {
    Aim,
    Text,
}

/// The switch that selects the currency: `HVOLT_AIM_CURRENCY=aim|ts`. Unset means `aim`.
pub(crate) const CURRENCY_ENV: &str = "HVOLT_AIM_CURRENCY";

/// The currency `HVOLT_AIM_CURRENCY` names, or `Aim` when it is unset.
///
/// A misspelled value is an error rather than a silent default, the rule `base_from` follows.
fn currency_from(value: Option<&str>) -> Result<Currency, String> {
    match value {
        None | Some("aim") => Ok(Currency::Aim),
        Some("ts") => Ok(Currency::Text),
        Some(other) => Err(format!("{CURRENCY_ENV}={other} is not a currency (aim|ts)")),
    }
}

/// The currency for the current process.
fn currency() -> Currency {
    match currency_from(std::env::var(CURRENCY_ENV).ok().as_deref()) {
        Ok(currency) => currency,
        Err(message) => {
            eprintln!("AIM: {message}; using aim");
            Currency::Aim
        }
    }
}

thread_local! {
    /// The staged text's release: the edit lists P2/P3/P4/P5 measured on the settled file, built
    /// by [`lower_with_facts`] and applied once by [`settled_text`].
    ///
    /// A pass cannot hand a renderer its input through the nodes when the pass's own answer is a
    /// deletion, and the staged text is still the back end's input until D11-6. Publishing the
    /// list here keeps the enumeration where the contract puts it (the AIM) and the read where
    /// the text is written, the same boundary `note_js_half` uses for a fact.
    static TEXT_RELEASE: std::cell::RefCell<Vec<(usize, usize, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Publish the staged text's release for the file being lowered.
fn set_text_release(edits: Vec<(usize, usize, String)>) {
    TEXT_RELEASE.with(|cell| *cell.borrow_mut() = edits);
}

/// Take the staged text's release, leaving none behind: one lowering publishes one list.
fn take_text_release() -> Vec<(usize, usize, String)> {
    TEXT_RELEASE.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
}

thread_local! {
    /// Whether the file being lowered right now is the reference's **JavaScript half**.
    ///
    /// A per-file build-side fact (`ets_transform::emits_js`), and the pass chain needs it as one:
    /// P5 (`aim::pass::js_half`) is that half's own pass, and no other pass reads the flag — the
    /// `const enum` uses are values on both branches (P4), and only P5 knows which declarations a
    /// JavaScript emit keeps. The setter sits where the flag is computed — the transpile's tail
    /// and the staging loop's second lowering — the same way `enum_init::set_const_enums`
    /// publishes the project tables.
    static JS_HALF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Record whether the file about to be lowered is the reference's JavaScript half.
pub(crate) fn note_js_half(value: bool) {
    JS_HALF.with(|cell| cell.set(value));
}

/// Whether the file being lowered is the reference's JavaScript half (`note_js_half`).
fn js_half_file() -> bool {
    JS_HALF.with(|cell| cell.get())
}

thread_local! {
    /// The import bindings the file reads in a value position, already answered by the typed
    /// tree the direct route parsed (R7C: `aim_stage` no longer reparses the source for it).
    ///
    /// The outer `Option` is "published or not": a route that holds the typed tree publishes the
    /// answer (`note_import_values`) and `settle` takes it; a route that does not leaves it empty
    /// and `settle` falls back to `import_value_bindings`'s own parse. The inner `Option` is the
    /// answer itself (`None` = no resolver, P6 walks its own identifiers). Taking leaves none
    /// behind, so one file's answer never reaches the next.
    static IMPORT_VALUES: std::cell::RefCell<Option<Option<std::collections::HashSet<String>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Publish the import value-bindings the direct route's typed tree already answered.
pub(crate) fn note_import_values(value: Option<std::collections::HashSet<String>>) {
    IMPORT_VALUES.with(|cell| *cell.borrow_mut() = Some(value));
}

/// Take the published import value-bindings, leaving none behind (`None` = nothing published).
fn take_import_values() -> Option<Option<std::collections::HashSet<String>>> {
    IMPORT_VALUES.with(|cell| cell.borrow_mut().take())
}

/// Whether this build hands AIM to its caller: the stage runs (`HVOLT_AIM` is not `off`) and the
/// currency is AIM.
pub(crate) fn wants_aim() -> bool {
    mode().is_some() && currency() == Currency::Aim
}

/// Lower `source` to AIM without printing it: the AIM currency's entry point.
///
/// Containment is the same as `through_aim`'s: an unimplemented node calls `todo!()`, which must
/// never take the build down over the intermediate layer, so the lowering runs under a panic
/// guard and a caught panic becomes a fallback reason (the caller keeps the transpiled text).
pub(crate) fn aim_file(source: &str, facts: &SendableFacts) -> Result<AimFile, String> {
    let base = base();
    let lowered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lower(source, base)));
    let lowered = match lowered {
        Ok(result) => result,
        Err(_) => return Err(format!("unsupported node ({} base)", base.name())),
    };
    let result = aim_file_from_nodes(lowered?, source, facts);
    // `trace` names the currency so a build log says which return path it took, not only the
    // bytes: the text currency's line comes later, from `through_aim`'s own print.
    if result.is_ok() && mode().as_deref() == Some("trace") {
        eprintln!("AIM: lowered to nodes ({} base, aim currency)", base.name());
    }
    result
}

/// Settle an `AimFile` a front end constructed, without parsing anything.
///
/// This is the entry the direct component route hands its nodes to (R7C): the same six passes,
/// the same containment (`todo!()` in a pass must not take the build down), the same release for
/// the staged text. `source` is the text the nodes were built from, used only where the passes
/// ask the source a question (the per-binding import answer, the text release offsets).
pub(crate) fn aim_file_from_nodes(
    file: AimFile,
    source: &str,
    facts: &SendableFacts,
) -> Result<AimFile, String> {
    let settled =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| settle(file, source, facts)));
    settled.unwrap_or_else(|_| Err("unsupported node in the pass chain (direct base)".to_string()))
}

/// Print an AIM file for the assembler: the one place the AIM currency becomes the text `es2abc`
/// consumes.
///
/// A printer panic and a comment the printer cannot place both keep the transpiled text, exactly
/// as `through_aim` does; only the moment of printing moved.
pub(crate) fn print_aim(source: &str, file: &AimFile) -> String {
    print_aim_with_edits(source, file).0
}

/// [`print_aim`] with the edit list of every text transform it applied, in the order they
/// applied: the merged settled table (P2/P3/P4/P5's releases) first, then the directive
/// prologue's two transforms (`sendable`, then `concurrent`). The staging keeps them to build
/// the record's [`crate::aim::backend::abc::writer::SpanMap`]: the AIM's spans are offsets into
/// `source`, and the staged text is `source` after these transforms (D11-6b).
pub(crate) fn print_aim_with_edits(source: &str, file: &AimFile) -> (String, sendable::TextStages) {
    // **The printer is retired from the production path** (PR batch). The AIM currency hands
    // its caller the text the lowering read, not a re-printed program: printing was the last
    // consumer that needed `TypeFacts::spelling` and the `Option<String>` type carriers, and
    // the product (`program_emit`) now takes the AIM nodes directly instead of re-parsing this
    // text. What the printer did here that the product still needs is the directive prologue:
    // the mask took it out of the source, so the declaration flags are read back off the AIM
    // and written into the text by the same writer the old fallback used. The same boundary
    // releases P2's settled optional members (`sendable::optional_member_edits`), because AIM
    // keeps no type text for the printer to write.
    let mut rebuilt = file.clone();
    // P2's optional members and P3's enum values reach the staged text here, before the
    // directive prologue is written: the renderers read source spans, which the prologue
    // insertion would move.
    let settled_edits = disjoint(take_text_release());
    let settled = !settled_edits.is_empty();
    let rewritten = sendable::apply_edits(source, settled_edits.clone());
    let seen = text_directive_facts(&mut rebuilt);
    let (printed, prologue_edits) = sendable::apply_directives_with_edits(&rewritten, &seen);
    let mut stages = Vec::with_capacity(prologue_edits.len() + 1);
    stages.push(settled_edits);
    stages.extend(prologue_edits);
    report_roundtrip(source, &printed, &seen, settled);
    (printed, stages)
}

/// Release the AIM-settled facts the staged text still needs: P2's optional members, P3's enum
/// values and P4's `const enum` literals.
///
/// All three renderers measure positions on the same `source`, so the edit lists are merged and
/// applied **once**. Applying one renderer's output to another's edit list would leave the later
/// list pointing into a text it did not measure (`D11-2-ENUM-MEMBERS.md` §2.3).
fn settled_text(source: &str, _file: &mut AimFile) -> (String, bool) {
    // The tables are the ones the pass chain measured (`set_text_release`): P2's optional members,
    // P3's enum values, P4's `const enum` literals and P5's two arms. All four are measured on the
    // same `source`, so they are applied **once** -- applying one renderer's output to another's
    // edit list would leave the later list pointing into a text it did not measure
    // (`D11-2-ENUM-MEMBERS.md` §2.3) -- and they are measured before P5 deletes anything.
    let edits = take_text_release();
    let settled = !edits.is_empty();
    (sendable::apply_edits(source, disjoint(edits)), settled)
}

/// Drop the edits an earlier one already covers.
///
/// The four tables are measured against different node kinds and can nest: P3 writes a member's
/// value **inside** a declaration P5 replaces whole, and the earlier edit is the one that has to
/// survive (the member line is part of the replacement). Sorting by start with the widest edit
/// first, an edit that starts before the cursor is covered and goes.
fn disjoint(mut edits: Vec<(usize, usize, String)>) -> Vec<(usize, usize, String)> {
    edits.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| right.1.cmp(&left.1)));
    let mut kept: Vec<(usize, usize, String)> = Vec::with_capacity(edits.len());
    let mut cursor = 0usize;
    for edit in edits {
        if edit.0 < cursor {
            continue;
        }
        debug_assert!(edit.0 <= edit.1, "an edit range runs backwards: {:?}", edit);
        cursor = edit.1;
        kept.push(edit);
    }
    kept
}

// ---------------------------------------------------------------------------
// `DirectiveFlags` -> directive prologue
// ---------------------------------------------------------------------------

/// The directive prologue the **text** still needs: read the flags back off the AIM and answer
/// the declarations whose body does not carry the directive yet.
///
/// This is the read-only projection the text currency still needs (`D11-0-HANDOFF.md` §7): the
/// mask took the decorator out of the source, so `sendable::apply_directives` has to write the
/// prologue back into the text. It writes no node and settles no flag --- that is P1
/// (`aim::pass::directives`), which has already run on this file; only its flags are read here.
///
/// The walk is `aim::pass`'s declaration walk, the same one P1 uses, so the list this answers
/// comes out in the order the old hand-written recursion produced it.
fn text_directive_facts(file: &mut AimFile) -> SendableFacts {
    let mut seen = SendableFacts::default();
    pass::visit_declarations(&mut file.statements, &mut |position| match position {
        DeclarationPosition::Declaration(Declaration::Function(function))
        | DeclarationPosition::ExportDefaultFunction(function) => {
            function_text_directive(function, &mut seen)
        }
        DeclarationPosition::Declaration(Declaration::Class(class))
        | DeclarationPosition::ExportDefaultClass(class) => class_text_directive(class, &mut seen),
        _ => {}
    });
    seen
}

/// One function's contribution to the text prologue: the directives its body does not spell.
///
/// A bodiless declaration contributes nothing: the text writer inserts at the body head and
/// there is none (the old `function_directives` answered the same way by returning early).
fn function_text_directive(function: &FunctionDeclaration, seen: &mut SendableFacts) {
    let Some(body) = &function.body else {
        return;
    };
    if function.directives.sendable
        && !body
            .directives
            .iter()
            .any(|directive| directive == "use sendable")
    {
        seen.functions.push(function.name.clone());
    }
    if function.directives.concurrent
        && !body
            .directives
            .iter()
            .any(|directive| directive == "use concurrent")
    {
        seen.concurrent.push(function.name.clone());
    }
}

/// One class's contribution to the text prologue: only a class the writer still has to write
/// the constructor directive for (see [`class_needs_text_directive`]) is listed.
fn class_text_directive(class: &ClassDeclaration, seen: &mut SendableFacts) {
    if class.directives.sendable && class_needs_text_directive(class) {
        seen.classes.push(class.name.clone());
    }
}

/// Whether the prologue still has to be written into the **text** for this class.
///
/// The printer used to insert it into the AIM node (`sendable_class_directive`). Nothing prints
/// AIM any more (PR batch), so the text writer inserts it instead, and this read-only answer is
/// what filters `seen`: `true` means the text has no `"use sendable"` for the class yet.
///
/// The three constructor states are the reference's: an existing body takes the directive, a
/// declared-without-body constructor is left alone (`updateSendableConstructor`), and a class
/// with no constructor gets the one `addConstructorForSendableClass` synthesizes -- the text
/// writer synthesizes that one, so this answers `true` and does not build the node.
fn class_needs_text_directive(class: &ClassDeclaration) -> bool {
    let mut with_body: Option<usize> = None;
    let mut any_constructor = false;
    for (index, member) in class.members.iter().enumerate() {
        let ClassElement::Method(method) = member else {
            continue;
        };
        if !matches!(method.kind, MethodKind::Constructor) {
            continue;
        }
        any_constructor = true;
        if method.body.is_some() && with_body.is_none() {
            with_body = Some(index);
        }
    }
    match with_body {
        Some(index) => {
            let ClassElement::Method(method) = &class.members[index] else {
                return false;
            };
            let Some(body) = &method.body else {
                return false;
            };
            !body
                .directives
                .iter()
                .any(|directive| directive == "use sendable")
        }
        // A bodiless declaration takes no directive; the text writer leaves it alone too.
        None if any_constructor => false,
        None => true,
    }
}

/// Report a printed file the way `HVOLT_AIM` asks: `trace` logs sizes, `check` reports a
/// difference, `1` stays quiet.
fn report_roundtrip(source: &str, printed: &str, rebuilt: &SendableFacts, settled: bool) {
    let Some(mode) = mode() else {
        return;
    };
    match mode.as_str() {
        "trace" => eprintln!("AIM: {} -> {} bytes", source.len(), printed.len()),
        // The build doubles as the gate: a file the fixture corpus never showed would otherwise
        // round-trip silently in production. Reports, does not fail.
        "check" => {
            // A declaration whose prologue the printer rebuilt from `DirectiveFlags` is
            // *supposed* to differ from the printer's input: the transpiled source never
            // carried the directive (the mask took the decorator out, and the text injection
            // is gone from this path). The byte equivalence for those files is the
            // inject-as-oracle test, which re-lowers the injected text and compares printer
            // output with printer output; this line stays quiet so a build does not report a
            // difference it asked for.
            // The node-level facts this batch releases into the text are the same kind of
            // requested difference: P2's optional members and P3's enum values are written from
            // AIM, so a source that does not carry them yet differs on purpose.
            if !rebuilt.is_empty() || settled {
                return;
            }
            if printed != source {
                let first = source.lines().zip(printed.lines()).find(|(a, b)| a != b);
                match first {
                    Some((want, got)) => {
                        eprintln!("AIM: round-trip differs\n  want {want:?}\n  got  {got:?}")
                    }
                    None => eprintln!(
                        "AIM: round-trip differs (length {} -> {})",
                        source.len(),
                        printed.len()
                    ),
                }
            }
        }
        _ => {}
    }
}

/// Take `source` through AIM when the bridge is enabled (the text currency).
pub(crate) fn through_aim(source: String, facts: &SendableFacts) -> String {
    if mode().is_none() {
        // `HVOLT_AIM=off` bypasses the stage, not the directive: `es2abc` still needs the
        // prologue, so the text path writes it the way it always has.
        return sendable::apply_directives(&source, facts);
    }
    let base = base();
    // Lowering an unimplemented node calls `todo!()`, which would take the build down over the
    // intermediate layer. Contain it: the transpiled text is always good enough to compile.
    // The containment needs `panic = "unwind"`; `[profile.release]` sets it, because under
    // `panic = "abort"` (the pre-P6.1 setting) nothing is caught and the process dies.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        roundtrip(&source, base, facts)
    }));
    let result = match result {
        Ok(result) => result,
        Err(_) => Err(format!("unsupported node ({} base)", base.name())),
    };
    match result {
        Ok((printed, settled)) => {
            report_roundtrip(&source, &printed, facts, settled);
            printed
        }
        // The printer is what writes the prologue on this currency; this path never reached
        // it, so the text keeps the old writer.
        Err(error) => {
            eprintln!("AIM: kept the transpiled text ({error})");
            sendable::apply_directives(&source, facts)
        }
    }
}
