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
//! ## Two syntax bases
//!
//! The AIM nodes and the printer are the same whichever parser recognised the syntax; only the
//! recognition differs. `HVOLT_AIM_BASE` picks which parser runs:
//!
//! * `typed` — `crate::syntax`'s [`SyntaxTree`] plus `ets2aim`'s shared lowering. The default in
//!   a build with the `syntax` feature, and the production front end from P6.1 on.
//! * `oxc` — `oxc_parser` plus `aim::frontend`, the pair production used before P6.1, kept
//!   here verbatim. The default without the `syntax` feature, because `crate::syntax` is not
//!   compiled there (and `rowan` stays out of the default build's dependency graph).
//!
//! The two switches are also the two inner rollback levels: `HVOLT_AIM_BASE=oxc` returns the
//! AIM stage to the pre-P6.1 parser and lowering while keeping the stage, and `HVOLT_AIM=off`
//! bypasses the stage whole.
//!
//! [`SyntaxTree`]: crate::syntax::ast::SyntaxTree

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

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

/// Which syntax base the round trip parses with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Base {
    Oxc,
    Typed,
}

impl Base {
    /// The spelling `HVOLT_AIM_BASE` accepts, for messages.
    fn name(self) -> &'static str {
        match self {
            Base::Oxc => "oxc",
            Base::Typed => "typed",
        }
    }
}

/// The base a build uses when `HVOLT_AIM_BASE` says nothing.
///
/// `typed` needs `crate::syntax`, which is not compiled without the `syntax` feature; the
/// default build therefore keeps the `oxc` pair and its dependency graph. This is the one place
/// the two configurations differ, so the switch cannot drift away from `cargo tree`.
#[cfg(feature = "syntax")]
const DEFAULT_BASE: Base = Base::Typed;
#[cfg(not(feature = "syntax"))]
const DEFAULT_BASE: Base = Base::Oxc;

/// The base `HVOLT_AIM_BASE` names, or the default when it is unset.
///
/// A value that names no base is an error rather than a silent default: a misspelled switch must
/// not look like it took effect.
fn base_from(value: Option<&str>) -> Result<Base, String> {
    match value {
        None => Ok(DEFAULT_BASE),
        Some("oxc") => Ok(Base::Oxc),
        Some("typed") => Ok(Base::Typed),
        Some(other) => Err(format!("HVOLT_AIM_BASE={other} is not a base (oxc|typed)")),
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

/// Lower `source` into AIM and print it back, with `base` recognising the syntax.
///
/// Input and output are both the TypeScript `es2abc` consumes, so the result can replace the
/// transpiled text directly. The printer is `ets_output::print_program` — the one place
/// output formatting is defined — which also means a difference here is a difference in the
/// nodes, not in how they are spelled.
/// Lower `source` into AIM with `base` recognising the syntax (without printing it).
///
/// From P6.2 on the currency the transpile hands the assembler is the AIM file itself: the nodes
/// are printed once, where the text is still what `es2abc` consumes.
fn lower(source: &str, base: Base) -> Result<crate::aim::node::AimFile, String> {
    match base {
        #[cfg(feature = "syntax")]
        Base::Typed => lower_typed(source),
        // `crate::syntax` is not compiled without the feature, so the typed base cannot run.
        // Naming the build that can honour it is the point of having the switch at all: the
        // alternative — quietly using `oxc` — is the silent fallback P6.1 has to rule out.
        #[cfg(not(feature = "syntax"))]
        Base::Typed => Err(format!(
            "HVOLT_AIM_BASE={} needs a build with the `syntax` feature; this binary has the oxc base only",
            Base::Typed.name()
        )),
        Base::Oxc => lower_oxc(source),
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
    let mut file = lower(source, base)?;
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
    let import_values = import_value_bindings(source);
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

/// The `oxc` base: `oxc_parser` recognises the syntax, `aim::frontend` builds the AIM nodes.
///
/// This is the pair production used before P6.1, kept verbatim so `HVOLT_AIM_BASE=oxc` restores
/// exactly the text that build produced. The typed base was held to it statement by statement
/// (the production bridge in `ets2aim/frontend/tests.rs`) and file by file (the whole-file
/// tally), which is what makes the default switch a one-line risk instead of a rewrite.
fn lower_oxc(source: &str) -> Result<crate::aim::node::AimFile, String> {
    let alloc = Allocator::default();
    let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return Err(format!("parse: {:?}", parsed.errors));
    }

    let ctx = crate::build::lower::ets2aim::frontend::legacy::LowerCtx::new(source);
    Ok(crate::build::lower::ets2aim::frontend::legacy::lower_program(&ctx, &parsed.program))
}

/// The `oxc` base as text: `roundtrip_oxc` is the pre-P6.2 pair this module began with, and the
/// tests below hold the two bases to it.
#[cfg(all(test, feature = "syntax"))]
fn roundtrip_oxc(source: &str) -> Result<String, String> {
    roundtrip(source, Base::Oxc, &SendableFacts::default()).map(|(text, _)| text)
}

/// The typed base: `crate::syntax`'s tree recognises the syntax, `ets2aim`'s shared lowering
/// builds the AIM nodes — the same lowering the `oxc` base's nodes were compared against.
///
/// `lower_program` answers `None` when **any** statement of the file is outside its slice. That
/// is a whole-file refusal, not a per-node one, and it stays visible: the message names the base
/// so a build log separates it from a parse failure and from a dropped comment. A file refused
/// this way keeps its transpiled text (`through_aim`'s fallback), which is what makes an
/// off-corpus shape (`declare`) a degradation instead of a wrong build.
#[cfg(feature = "syntax")]
fn lower_typed(source: &str) -> Result<crate::aim::node::AimFile, String> {
    let tree = crate::syntax::ast::SyntaxTree::parse(source)
        .map_err(|error| format!("parse (typed): {error}"))?;
    let input = crate::build::lower::ets2aim::frontend::typed_input::TypedInput::new(&tree);
    crate::build::lower::ets2aim::frontend::lower_program(&input, source).ok_or_else(|| {
        "the typed base's shared lowering does not cover this whole file (a statement is \
         outside the slice)"
            .to_string()
    })
}

/// The typed base as text: the pre-P6.2 pair, kept for the tests and for the text currency.
#[cfg(all(feature = "syntax", test))]
fn roundtrip_typed(source: &str) -> Result<String, String> {
    roundtrip(source, Base::Typed, &SendableFacts::default()).map(|(text, _)| text)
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
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        lower_with_facts(source, base, facts)
    }));
    let result = match result {
        Ok(result) => result,
        Err(_) => Err(format!("unsupported node ({} base)", base.name())),
    };
    // `trace` names the currency so a build log says which return path it took, not only the
    // bytes: the text currency's line comes later, from `through_aim`'s own print.
    if result.is_ok() && mode().as_deref() == Some("trace") {
        eprintln!("AIM: lowered to nodes ({} base, aim currency)", base.name());
    }
    result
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hvolt_aim_base_names_a_base() {
        assert_eq!(base_from(None), Ok(DEFAULT_BASE));
        assert_eq!(base_from(Some("oxc")), Ok(Base::Oxc));
        assert_eq!(base_from(Some("typed")), Ok(Base::Typed));
        // A misspelled switch is an error, not a silent default.
        assert_eq!(
            base_from(Some("typo")),
            Err("HVOLT_AIM_BASE=typo is not a base (oxc|typed)".to_string())
        );
    }

    /// The AIM currency must print the text the text currency printed: `aim_file` + `print_aim`
    /// is P6.2's split of `through_aim`, so the split itself is judged here.
    #[test]
    fn the_aim_currency_prints_the_same_text_as_the_text_currency() {
        let source = "const a = 1;\nfunction f(x: number): number {\n\treturn x + a;\n}\n";
        let nodes =
            aim_file(source, &SendableFacts::default()).expect("the default base lowers this file");
        assert_eq!(
            print_aim(source, &nodes),
            roundtrip(source, base(), &SendableFacts::default())
                .map(|(text, _)| text)
                .expect("the text currency prints it")
        );
    }

    /// The text currency's prologue projection: a flag P1 settled becomes exactly one written
    /// directive, and a directive the source already spells is not written a second time.
    #[test]
    fn the_text_projection_writes_the_prologue_once() {
        let facts = SendableFacts {
            classes: vec!["Box".to_string()],
            ..Default::default()
        };
        let without_constructor = "class Box {\n\tvalue: number = 0;\n}\n";
        let nodes =
            aim_file(without_constructor, &facts).expect("the default base lowers this file");
        let printed = print_aim(without_constructor, &nodes);
        assert_eq!(
            printed.matches("\"use sendable\"").count(),
            1,
            "one directive, not two: {printed}"
        );

        let already = "class Box {\n\tconstructor() {\n\t\t\"use sendable\";\n\t}\n}\n";
        let nodes = aim_file(already, &facts).expect("the default base lowers this file");
        assert_eq!(
            print_aim(already, &nodes),
            already,
            "a body that already spells the directive is left alone"
        );
    }

    #[test]
    fn hvolt_aim_currency_names_a_currency() {
        // P6.2's default is AIM; `ts` is the new rollback path to the pre-P6.2 return value.
        assert_eq!(currency_from(None), Ok(Currency::Aim));
        assert_eq!(currency_from(Some("aim")), Ok(Currency::Aim));
        assert_eq!(currency_from(Some("ts")), Ok(Currency::Text));
        // A misspelled switch is an error, not a silent default.
        assert_eq!(
            currency_from(Some("typo")),
            Err("HVOLT_AIM_CURRENCY=typo is not a currency (aim|ts)".to_string())
        );
    }

    /// The two bases are the same lowering on either side of the parser, so the printed text is
    /// the contract: whichever base recognised the syntax, the file prints the same.
    #[cfg(feature = "syntax")]
    #[test]
    fn the_two_bases_print_the_same_text() {
        let source = "const a = 1;\nfunction f(x: number): number {\n\treturn x + a;\n}\n";
        let oxc = roundtrip_oxc(source).expect("the oxc base lowers this file");
        let typed = roundtrip_typed(source).expect("the typed base lowers this file");
        assert_eq!(typed, oxc);
    }

    /// A file whose whole lowering is refused has to say why. Measured (printed with
    /// `--nocapture`) so the reading is on record: this is the R3 fallback, and a build that hits
    /// it must be able to see it.
    #[cfg(feature = "syntax")]
    #[test]
    fn the_typed_base_refuses_a_file_it_cannot_lower_whole() {
        // `declare` is outside the lowering's slice on both bases, so the whole file is refused.
        let error = roundtrip_typed("declare const x: number;\n").expect_err("outside the slice");
        println!("declare -> {error}");
        assert!(
            error.contains("does not cover this whole file"),
            "unexpected message: {error}"
        );
        // Refused, not panicked: the caller keeps the transpiled text.
        assert_eq!(
            roundtrip(
                "declare const x: number;\n",
                Base::Typed,
                &SendableFacts::default()
            )
            .map(|(text, _)| text),
            roundtrip_typed("declare const x: number;\n")
        );
    }

    /// `using x = y();` is a declaration the typed grammar reads now: `using_declaration`
    /// (`grammar/typescript.abnf:1385`) takes `using` plus a `BindingList` on the same line
    /// (TS 5.2 explicit resource management, `UsingDeclaration : using [no LineTerminator
    /// here] BindingList ;`), so the typed tree holds one declaration statement. Before the
    /// grammar fix `using_kw` was a token no production named (`:159`), the source read as two
    /// statements, and this test pinned the print that lost the declaration
    /// (`"using;\nx = y();\n"`). The AIM slice still has no `using` node — lowering it is the
    /// lowering's business, not the grammar's — so the typed base refuses the whole file and
    /// the caller keeps the transpiled text; what the declaration must never do again is get
    /// printed away. Measured 2026-12-02, the same reading P6.1 recorded: 0 of the 1381-file corpus
    /// files and 0 of the 22 staged files of the three real projects carry a `using`
    /// declaration, so this shape has no production effect either way.
    #[cfg(feature = "syntax")]
    #[test]
    fn a_using_declaration_is_covered_by_the_typed_grammar() {
        let source = "using x = y();\n";
        println!(
            "oxc   -> {:?}",
            roundtrip(source, Base::Oxc, &SendableFacts::default())
        );
        let typed = roundtrip(source, Base::Typed, &SendableFacts::default()).map(|(text, _)| text);
        println!("typed -> {typed:?}");
        // The typed base reads it as one declaration, not as two statements.
        let tree =
            crate::syntax::ast::SyntaxTree::parse(source).expect("the typed grammar parses it");
        let items: Vec<_> = tree.items().collect();
        assert_eq!(items.len(), 1, "one declaration, not two statements");
        assert_eq!(items[0].debug_name(), "USING_DECLARATION");
        // The print contract: either the slice lowers it (it does not, today) or the file
        // is refused and the transpiled text is kept. Never the lost form.
        match typed {
            Ok(printed) => assert_eq!(printed, source),
            Err(error) => assert!(
                error.contains("does not cover this whole file"),
                "unexpected typed-base error: {error}"
            ),
        }
    }

    /// P2 across the two syntax bases: one source settles to one AIM whichever parser
    /// recognised it, so the pass cannot drift with the base.
    ///
    /// `fingerprint::file` renders every field of every node, so a difference in a span, a
    /// descriptor or an operand is visible. The reading is printed (`FINGERPRINT-P2`) because
    /// it is the pass-level criterion `D11-DESIGN.md` §3.1 asks for.
    #[cfg(feature = "syntax")]
    #[test]
    fn the_two_bases_settle_the_same_sendable_optional_members() {
        use crate::build::ets::sendable::SendableFacts;
        use crate::build::lower::ets2aim::frontend::fingerprint;

        /// `fixtures/*/{actual,golden}.ts` whose text carries the prologue a staged file of a
        /// `@Sendable` class is written with.
        fn sendable_staged_paths() -> Vec<std::path::PathBuf> {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
            let mut out = Vec::new();
            let Ok(entries) = std::fs::read_dir(&root) else {
                return out;
            };
            for entry in entries.flatten() {
                for name in ["actual.ts", "golden.ts"] {
                    let path = entry.path().join(name);
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    if text.contains("\"use sendable\"") || text.contains("'use sendable'") {
                        out.push(path);
                    }
                }
            }
            out.sort();
            out
        }

        let sources: [(&str, &[&str]); 6] = [
            ("class Box {\n  value?: number;\n}\n", &["Box"]),
            ("class Box {\n  init?: string = 'i';\n}\n", &["Box"]),
            ("class Box {\n  value?: number | undefined;\n}\n", &["Box"]),
            (
                "class Box {\n  value?: number;\n  plain: boolean = false;\n}\n",
                &["Box"],
            ),
            (
                "export default class Box {\n  value?: number;\n}\n",
                &["Box"],
            ),
            ("class Point {\n  x: number = 0\n}\n", &["Point"]),
        ];
        let mut compared = 0usize;
        let mut differ = 0usize;
        let mut compare = |source: &str, facts: &SendableFacts| -> bool {
            let settle = |base: Base| {
                let mut file = self::lower(source, base).expect("both bases lower the shape");
                report_pass(
                    pass::directives::NAME,
                    pass::directives::run(&mut file, &PassFacts::none(facts)),
                );
                report_pass(
                    pass::optional_members::NAME,
                    pass::optional_members::run(&mut file, &PassFacts::none(facts)),
                );
                file
            };
            let typed = fingerprint::file(&settle(Base::Typed));
            let oxc = fingerprint::file(&settle(Base::Oxc));
            compared += 1;
            let same = typed == oxc;
            if !same {
                differ += 1;
                println!("FINGERPRINT-DIFF {source:?}");
            }
            same
        };
        let mut shapes = 0usize;
        for (source, classes) in sources {
            let facts = SendableFacts {
                classes: classes.iter().map(|name| name.to_string()).collect(),
                functions: Vec::new(),
                concurrent: Vec::new(),
            };
            assert!(
                compare(source, &facts),
                "the two bases must settle the same AIM"
            );
            shapes += 1;
        }
        // The corpus side: every staged `.ts` of a fixture that carries a `@Sendable`
        // prologue. An earlier build wrote them already settled, so P2 rewrites nothing -- the
        // reading is that the pass leaves a settled member alone on both bases.
        let mut files = 0usize;
        for path in sendable_staged_paths() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            if !compare(&source, &SendableFacts::default()) {
                println!("FINGERPRINT-CORPUS-DIFF {}", path.display());
            }
            files += 1;
        }
        println!(
            "FINGERPRINT-P2 bases=2 shapes={shapes} files={files} compared={compared} \
             differ={differ}"
        );
        assert_eq!(differ, 0, "the two bases must settle the same AIM");
    }

    /// P3 across the two syntax bases: one enum settles to one AIM whichever parser recognised
    /// it, so a settled value (or a chain state) cannot drift with the base.
    ///
    /// `fingerprint::file` renders every field, `EnumMember::value` included. The reading is
    /// printed (`FINGERPRINT-P3`) because it is the pass-level criterion `D11-DESIGN.md` §3.1
    /// asks for. Only the shapes are required to lower on both bases; a corpus file one base
    /// refuses is counted, not failed (the same rule the sendable gate uses for its files).
    #[cfg(feature = "syntax")]
    #[test]
    fn the_two_bases_settle_the_same_enum_members() {
        use crate::build::ets::sendable::SendableFacts;
        use crate::build::lower::ets2aim::frontend::fingerprint;

        let facts = SendableFacts::default();
        let mut compared = 0usize;
        let mut differ = 0usize;
        let mut compare = |source: &str| -> Option<bool> {
            let settle = |base: Base| -> Option<crate::aim::node::AimFile> {
                let mut file = self::lower(source, base).ok()?;
                for (name, result) in [
                    (
                        pass::directives::NAME,
                        pass::directives::run(&mut file, &PassFacts::none(&facts)),
                    ),
                    (
                        pass::optional_members::NAME,
                        pass::optional_members::run(&mut file, &PassFacts::none(&facts)),
                    ),
                    (
                        pass::enum_members::NAME,
                        pass::enum_members::run(&mut file, &PassFacts::none(&facts)),
                    ),
                ] {
                    report_pass(name, result);
                }
                Some(file)
            };
            let typed = settle(Base::Typed)?;
            let oxc = settle(Base::Oxc)?;
            let same = fingerprint::file(&typed) == fingerprint::file(&oxc);
            compared += 1;
            if !same {
                differ += 1;
                println!("FINGERPRINT-P3-DIFF {source:?}");
            }
            Some(same)
        };
        let shapes = [
            "enum Mode {\n  Off,\n  On\n}\n",
            "enum Level {\n  Low = 3,\n  Mid = Low * 2,\n  High\n}\n",
            "enum E {\n  A = 0x10,\n  B = (1 + 2),\n  C = -1,\n  D = 1 << 31\n}\n",
            "enum Named {\n  X = 'x',\n  Y = 'y',\n  Z\n}\n",
            "enum E {\n  A = call(),\n  B\n}\n",
            "export enum Outer {\n  A\n}\n",
            "namespace N {\n  export enum Inner {\n    B = 2\n  }\n}\n",
        ];
        let mut shapes_settled = 0usize;
        for source in shapes {
            assert_eq!(
                compare(source),
                Some(true),
                "both bases must lower and settle the shape: {source}"
            );
            shapes_settled += 1;
        }
        // The corpus side: every fixture `.ts` whose text mentions `enum` (the staged trees and
        // the project sources). A base may refuse a real file; the shapes may not.
        let mut files = 0usize;
        let mut refused = 0usize;
        for path in crate::build::lower::enum_init::enum_corpus_paths() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compare(&source)));
            match outcome {
                Ok(Some(true)) => {}
                Ok(Some(false)) => println!("FINGERPRINT-P3-CORPUS-DIFF {}", path.display()),
                Ok(None) | Err(_) => refused += 1,
            }
            files += 1;
        }
        println!(
            "FINGERPRINT-P3 bases=2 shapes={shapes_settled} files={files} \
             compared={compared} refused={refused} differ={differ}"
        );
        assert_eq!(differ, 0, "the two bases must settle the same AIM");
    }

    /// P4's node-level criterion (`D11-DESIGN.md` §3.1 clause 3): the substituted literal — its value
    /// and the span of the access it replaced — cannot drift with the base. The tables are built
    /// from each base's own AIM, so the collection is judged here too: a base that reads a member
    /// differently would show up as a different table, not only as a different node.
    #[cfg(feature = "syntax")]
    #[test]
    fn the_two_bases_settle_the_same_const_enum_uses() {
        use crate::build::ets::sendable::SendableFacts;
        use crate::build::lower::ets2aim::frontend::fingerprint;

        let facts = SendableFacts::default();
        let mut compared = 0usize;
        let mut differ = 0usize;
        let mut compare = |source: &str| -> Option<bool> {
            let settle = |base: Base| -> Option<crate::aim::node::AimFile> {
                let mut file = self::lower(source, base).ok()?;
                for (name, result) in [
                    (
                        pass::directives::NAME,
                        pass::directives::run(&mut file, &PassFacts::none(&facts)),
                    ),
                    (
                        pass::optional_members::NAME,
                        pass::optional_members::run(&mut file, &PassFacts::none(&facts)),
                    ),
                    (
                        pass::enum_members::NAME,
                        pass::enum_members::run(&mut file, &PassFacts::none(&facts)),
                    ),
                ] {
                    report_pass(name, result);
                }
                // The project table is the file's own declarations here: a per-file corpus has no
                // cross-file declaration to read.
                let tables = {
                    let mut pairs = [(&mut file, source)];
                    pass::const_enum::collect(
                        pairs
                            .iter_mut()
                            .map(|(file, source)| (&mut **file, *source)),
                    )
                };
                let facts = PassFacts {
                    const_enums: &tables,
                    emits_js: false,
                    sendable: &SendableFacts::default(),
                    // P4 does not read the import readings; P6's gate is the one that does.
                    import_values: None,
                };
                report_pass(
                    pass::const_enum::NAME,
                    pass::const_enum::run(&mut file, &facts),
                );
                Some(file)
            };
            let typed = settle(Base::Typed)?;
            let oxc = settle(Base::Oxc)?;
            let same = fingerprint::file(&typed) == fingerprint::file(&oxc);
            compared += 1;
            if !same {
                differ += 1;
                println!("FINGERPRINT-P4-DIFF {source:?}");
            }
            Some(same)
        };
        let shapes = [
            "const enum K {\n  A = 1,\n  B = 2\n}\nlet x = K.A + K.B;\n",
            "const enum K {\n  A = 'a'\n}\nlet s = K.A;\n",
            "const enum K {\n  A = 7\n}\nlet s = K.A.toString();\n",
            "const enum K {\n  A,\n  B = 5\n}\nlet v = K.B;\n",
            "enum Plain {\n  P = 1\n}\nlet p = Plain.P;\n",
        ];
        let mut shapes_settled = 0usize;
        for source in shapes {
            assert_eq!(
                compare(source),
                Some(true),
                "both bases must lower and settle the shape: {source}"
            );
            shapes_settled += 1;
        }
        let mut files = 0usize;
        let mut refused = 0usize;
        for path in crate::build::lower::enum_init::enum_corpus_paths() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compare(&source)));
            match outcome {
                Ok(Some(true)) => {}
                Ok(Some(false)) => println!("FINGERPRINT-P4-CORPUS-DIFF {}", path.display()),
                Ok(None) | Err(_) => refused += 1,
            }
            files += 1;
        }
        println!(
            "FINGERPRINT-P4 bases=2 shapes={shapes_settled} files={files} \
             compared={compared} refused={refused} differ={differ}"
        );
        assert_eq!(differ, 0, "the two bases must substitute the same literals");
    }

    /// P6 across the two syntax bases: one import clause settles to one AIM whichever parser
    /// recognised it, so which bindings the program runs cannot drift with the base.
    ///
    /// `fingerprint::file` renders every field, `ImportSpecifier.value_used` and
    /// `ImportDeclaration.runtime_referenced` included. The reading is printed (`FINGERPRINT-P6`)
    /// because it is the pass-level criterion `D11-DESIGN.md` §3.1 asks for. Only the shapes are
    /// required to lower on both bases; a corpus file one base refuses is counted, not failed
    /// (the rule the P3/P4 gates follow).
    #[cfg(feature = "syntax")]
    #[test]
    fn the_two_bases_settle_the_same_imports() {
        use crate::build::ets::sendable::SendableFacts;
        use crate::build::lower::ets2aim::frontend::fingerprint;

        let facts = SendableFacts::default();
        let mut compared = 0usize;
        let mut differ = 0usize;
        let mut compare = |source: &str| -> Option<bool> {
            // The import reading is the source's, not a base's (`import_value_bindings` is the
            // typed resolver either way), so one set serves both runs — and the gate then judges
            // the pass, not the two parsers. It is what production hands P6 (`lower_with_facts`).
            let import_values = import_value_bindings(source);
            let pass_facts = PassFacts {
                const_enums: &[],
                emits_js: false,
                sendable: &facts,
                import_values: import_values.as_ref(),
            };
            let settle = |base: Base| -> Option<crate::aim::node::AimFile> {
                let mut file = self::lower(source, base).ok()?;
                for (name, result) in [
                    (
                        pass::directives::NAME,
                        pass::directives::run(&mut file, &pass_facts),
                    ),
                    (
                        pass::optional_members::NAME,
                        pass::optional_members::run(&mut file, &pass_facts),
                    ),
                    (
                        pass::enum_members::NAME,
                        pass::enum_members::run(&mut file, &pass_facts),
                    ),
                    (
                        pass::imports::NAME,
                        pass::imports::run(&mut file, &pass_facts),
                    ),
                ] {
                    report_pass(name, result);
                }
                Some(file)
            };
            let typed = settle(Base::Typed)?;
            let oxc = settle(Base::Oxc)?;
            let same = fingerprint::file(&typed) == fingerprint::file(&oxc);
            compared += 1;
            if !same {
                differ += 1;
                println!("FINGERPRINT-P6-DIFF {source:?}");
            }
            Some(same)
        };
        // The shapes a clause can have, both spellings of type-ness included: the whole
        // statement's `import type`, the specifier's `{ type A }`, a default, a namespace and a
        // bare side-effect import, plus a name only a `interface` mentions (erased from AIM, so
        // the pass has to settle it from the absence of a value read).
        let shapes = [
            "import { A } from './m';\nA();\n",
            "import { A, B } from './m';\nA();\n",
            "import type { A } from './m';\nlet x = 1;\n",
            "import { type A, B } from './m';\nB();\n",
            "import D from './m';\nD();\n",
            "import * as ns from './m';\nns.run();\n",
            "import './m';\n",
            "import { A } from './m';\ninterface I extends A {}\n",
            "import { A, B } from './m';\nexport { A };\n",
            // The shadow the walk cannot see (`D11-5-IMPORTS.md` §5): every read of `window` in
            // the body belongs to the parameter, so the import is type-only on both bases.
            "import { window } from './m';\nfunction f(window: Window) {\n  window.run();\n}\n",
        ];
        let mut shapes_settled = 0usize;
        for source in shapes {
            assert_eq!(
                compare(source),
                Some(true),
                "both bases must lower and settle the shape: {source}"
            );
            shapes_settled += 1;
        }
        // The corpus side: every staged page that names an import. A file whose import is only
        // mentioned by a type is the case the pass exists for, and a file that reads one is the
        // case it must not touch.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let mut paths = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                for name in ["actual.ts", "golden.ts"] {
                    let path = entry.path().join(name);
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    if text.starts_with("import ") || text.contains("\nimport ") {
                        paths.push(path);
                    }
                }
            }
        }
        paths.sort();
        let mut files = 0usize;
        let mut refused = 0usize;
        for path in paths {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compare(&source)));
            match outcome {
                Ok(Some(true)) => {}
                Ok(Some(false)) => println!("FINGERPRINT-P6-CORPUS-DIFF {}", path.display()),
                Ok(None) | Err(_) => refused += 1,
            }
            files += 1;
        }
        println!(
            "FINGERPRINT-P6 bases=2 shapes={shapes_settled} files={files} \
             compared={compared} refused={refused} differ={differ}"
        );
        assert_eq!(
            differ, 0,
            "the two bases must settle the same import visibility"
        );
    }
}
