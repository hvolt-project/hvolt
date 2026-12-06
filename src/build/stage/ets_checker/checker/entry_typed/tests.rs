//! C14 gates — the typed checker against the **reference**, one base.
//!
//! CMIG-2 (2026-12-06, task-261) replaced the arm-to-arm comparison this module used to hold.
//! Under `--features typed-checker` (the default since CMIG-1) `dispatch.rs`'s `impl Visit` sends
//! `check_with_oxc_arm`'s `visit_program` to `typed_walk::run` as well, so the "reference arm" of
//! that comparison ran the same walker as the arm under test: it could only disagree about the
//! tables and the entry helpers, never about a rule (E-2 in
//! `work/migrate-align/COVERAGE-COMPLETE-SURVEY.md` §3.4). The genuine rule parity is C10's
//! (`typed_walk/tests.rs`, `legacy_walk = true` forces the `oxc` walker), and the answer that
//! matters for the product is the reference implementation's own: `golden/diagnostics.txt`,
//! recorded by `hvigorw`.
//!
//! * `c14_typed_view_parse_covers_the_corpus` — the typed grammar parses the masked view `oxc`
//!   parses for every fixture file.
//! * `c14_typed_arm_matches_the_reference_on_every_fixture_diagnostics` — the main gate: every
//!   fixture that carries a `golden/diagnostics.txt` (all 555) is judged against that answer,
//!   with the **project-level** tables installed (`ProgramModel::build().install()`: the
//!   component attributes and the SDK globals are what four attribute chains and the any-cascade
//!   need, and `ProgramModel::default()` cannot see them — E-1). `input.ets` is byte-identical to
//!   `project/src/pages/Index.ets` in every fixture (measured over the 316 with a non-empty
//!   answer: 316/316), so it is judged as the page the reference names.
//! * `c14_typed_arm_diagnostics_match_golden` — the two fixtures whose typed answer used to be
//!   two false positives, kept as a cheap named gate (the corpus gate covers them too).
//! * `c14_typed_arm_covers_the_three_gap_shapes` — the three shapes at their source, so a
//!   regression names the rule instead of one fixture.
//! * `c14_typed_walk_parses_every_source_the_view_answered` — D-3: `entry_typed::check` decides
//!   the arm has a tree on the masked **view**, while `typed_walk::run` parses the raw **source**
//!   again; the implication "view answered ⇒ source parses" is what keeps a whole-file text-only
//!   downgrade from happening silently.

use super::super::super::{parser_view, parser_view_without_bodies};
use super::{check as typed_check, typed_tree};
use crate::build::stage::program::{FileModel, ProgramModel};
use std::path::{Path, PathBuf};

/// `C14_FILTER` narrows the corpus to the files whose path contains it (debugging aid; the
/// reading line always states how many files ran, so a narrowed run cannot be mistaken for the
/// full one).
fn filter() -> Option<String> {
    std::env::var("C14_FILTER")
        .ok()
        .filter(|filter| !filter.is_empty())
}

fn corpus() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".ets") || name.ends_with(".ts"))
            {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new("fixtures"), &mut paths);
    paths.sort();
    if let Some(filter) = filter() {
        paths.retain(|path| path.display().to_string().contains(&filter));
    }
    paths
}

fn rows(
    diagnostics: &[super::super::super::Diagnostic],
) -> Vec<(String, String, usize, usize, String)> {
    diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic.severity.to_string(),
                diagnostic.code.to_string(),
                diagnostic.line,
                diagnostic.column,
                diagnostic.message.clone(),
            )
        })
        .collect()
}

#[test]
fn c14_typed_view_parse_covers_the_corpus() {
    let mut files = 0usize;
    let mut typed_unavailable = 0usize;
    let mut samples: Vec<String> = Vec::new();
    for path in corpus() {
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        files += 1;
        let view = parser_view(&source);
        let mut typed = typed_tree(&view);
        if typed.is_none() {
            let without = parser_view_without_bodies(&source);
            typed = typed_tree(&without);
        }
        if typed.is_none() {
            typed_unavailable += 1;
            if samples.len() < 8 {
                samples.push(path.display().to_string());
            }
        }
    }
    println!("C14-VIEW-PARSE files={files} typed-unavailable={typed_unavailable}");
    for sample in &samples {
        println!("C14-VIEW-PARSE-UNAVAILABLE {sample}");
    }
    assert_eq!(typed_unavailable, 0, "the typed grammar refused a view");
}

/// One `golden/diagnostics.txt` row as the checker reports it: severity, code, line, column,
/// message.
type Row = (String, String, usize, usize, String);

/// The reference's answer for the page, and the rows this per-file gate cannot own.
///
/// **Owned** (`page`): the page's own rows at their line/column, which is the one text the typed
/// arm judges here.
///
/// **Not owned** (`other`), three kinds, none of which a per-file checker reading can answer:
///
/// * a row for another source file of the fixture (`ets/lib/…`): the fixture's page is the file
///   under judgement, and the reference names the sibling file;
/// * the ArkTS-FAQ warning: the build prints it once the linter spoke
///   (`ets_checker::finish_diagnostics` records `linter_hit`, `ets_assemble`'s `type_errors`
///   prints the line), so it is a console line, not a diagnostic of any file;
/// * a file-level row from another stage: measured on the corpus there is exactly one,
///   `10311002`, which the OhmUrl resolver prints (`fixtures/dts-only-module`).
fn reference_rows(text: &str, page: &str) -> (Vec<Row>, Vec<Row>) {
    const FAQ: &str = "For details about ArkTS syntax errors, see FAQs";
    let mut owned = Vec::new();
    let mut other = Vec::new();
    for line in text.lines() {
        let mut fields = line.splitn(3, ' ');
        let (Some(severity), Some(code), Some(rest)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (position, message) = rest.split_once(' ').unwrap_or((rest, ""));
        let mut parts = position.split(':');
        let file = parts.next().unwrap_or("");
        let line_number = parts
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let column = parts
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let row = (
            severity.to_string(),
            code.to_string(),
            line_number,
            column,
            message.to_string(),
        );
        if file == "-" || message == FAQ || file != page {
            other.push(row);
            continue;
        }
        owned.push(row);
    }
    (owned, other)
}

/// Every fixture that carries the reference implementation's own answer, sorted by name.
fn reference_fixtures() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("fixtures") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let golden = entry.path().join("golden/diagnostics.txt");
        if golden.is_file() {
            out.push((entry.file_name().to_string_lossy().to_string(), golden));
        }
    }
    out.sort();
    out
}

/// The names the **lowered-name pass** refuses in one fixture's recorded lowered text.
///
/// `ets_assemble::check_lowered` hands `semantic_check::check_file` the lowered `.ts` the build
/// staged (recorded here as `fixtures/<fixture>/actual.ts`), and prints its `«name» is not
/// defined` answers translated to `Cannot find name '«name»'.` at the source position. That is a
/// different channel from the page's checker reading: the checker answers names through the
/// declaration model, the pass answers them by parsing the lowered text. Reproducing the names
/// here is what lets the corpus gate tell the two apart instead of blaming the checker for a row
/// another stage emitted.
fn lowered_unresolved_names(fixture: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(format!("fixtures/{fixture}/actual.ts")) else {
        return Vec::new();
    };
    crate::build::stage::semantic_check::check_file("ets/pages/Index.ets", &text)
        .into_iter()
        .filter_map(|diagnostic| {
            diagnostic
                .message
                .strip_suffix(" is not defined")
                .map(|name| name.to_string())
        })
        .collect()
}

/// A row the module/package resolution stage owns, not the page's checker reading: the bare
/// specifier a project import names is resolved from `oh_modules` / `hvigor.lock`
/// (`src/build/imports.rs:393`, `src/build/deps/npm.rs:505`) before compilation, and the checker's
/// own import rules answer against that same graph. The per-file reading below has no graph, so
/// the two forms it prints are set aside and counted, never silently dropped.
fn is_module_resolution_row(row: &Row) -> bool {
    row.4.starts_with("Cannot find module ") || row.4.contains("has no exported member")
}

/// The typed arm against the reference on **the whole fixture corpus** — the single base CMIG-2
/// put in place of the arm-to-arm comparison (E-1 + E-2 in
/// `work/migrate-align/COVERAGE-COMPLETE-SURVEY.md` §3.4).
///
/// Every fixture with a `golden/diagnostics.txt` (555: 316 with rows, 239 empty) is read once:
///
/// * the tables the build installs before compiling are installed first:
///   `ProgramModel::build().install()` (component attributes, SDK globals, primitives, dialogs —
///   `ProgramModel::default()` cannot judge the four attribute chains or the any-cascade at all,
///   which is E-1), then the project's `@Extend` names (`publish_extend_styles`, the table that
///   makes a sibling file's `@Extend` visible to the page) and its resource names
///   (`publish_resource_names`);
/// * the page is read through the `FileModel` of its own module directory, the same one
///   `check_types` builds, and compared with the reference's sorted rows;
/// * the empty answers matter as much as the non-empty ones: a false positive is a difference
///   too, and `invented` below fails on it with no exclusion at all.
///
/// `input.ets` is the page: measured over the 316 fixtures whose answer has page rows, it is
/// byte-identical to `project/src/pages/Index.ets` in all of them (316/316), and the reference
/// names the page by its module path (`ets/pages/Index.ets`), which is the name that also turns
/// the page-only rules on (`file.contains("/pages/")`).
///
/// **Rows this per-file base cannot produce.** The reference's answer is the whole build's, and
/// two of its producers are not a page's checker reading: the lowered-name pass (`check_lowered`)
/// and the module/package graph. Those rows are attributed **by reproduction** — the gate runs
/// the lowered-name pass on the fixture's recorded lowered text and only sets a row aside when
/// that pass names the same symbol (a new row is not "registered", it is attributed or it fails);
/// the module forms are counted and printed. The counts are asserted below, so a new difference
/// cannot join them silently.
#[test]
fn c14_typed_arm_matches_the_reference_on_every_fixture_diagnostics() {
    let Some(_sdk) = crate::sdk::manage::sdk_root() else {
        eprintln!("no SDK installed: the component and global tables are unavailable, skipping");
        return;
    };
    // One build, one model: the per-file readings below borrow it exactly as `check_types` does.
    ProgramModel::build().install();
    // The `@Extend` names are project-level and process-wide (`EXTEND_STYLES`): production scans
    // the project it builds, so the gate installs the union over the fixture tree once (a name
    // from another fixture can only *suppress* a row, which shows up as `unreported` and fails
    // the gate — it cannot hide a difference).
    crate::build::ets_assemble::publish_extend_styles(Path::new("fixtures"));
    const PAGE: &str = "ets/pages/Index.ets";
    let fixtures = reference_fixtures();
    let mut total = 0usize;
    let mut silent = 0usize;
    let mut differing: Vec<String> = Vec::new();
    let mut missing_source: Vec<String> = Vec::new();
    let mut other_rows: Vec<String> = Vec::new();
    let mut lowered_rows = 0usize;
    let mut module_rows = 0usize;
    let mut attributed: Vec<String> = Vec::new();
    for (fixture, golden_path) in &fixtures {
        let golden = std::fs::read_to_string(golden_path)
            .unwrap_or_else(|error| panic!("{}: {error}", golden_path.display()));
        let source_path = PathBuf::from(format!("fixtures/{fixture}/input.ets"));
        let Ok(source) = std::fs::read_to_string(&source_path) else {
            // No page to judge: these fixtures fail before a page is compiled. Their answer must
            // be empty ("the reference reported nothing"), which is the same claim the corpus
            // gate makes for an empty golden with a page.
            assert!(
                golden.trim().is_empty(),
                "{fixture} has an answer but no `input.ets`"
            );
            missing_source.push(fixture.clone());
            continue;
        };
        total += 1;
        let (page_rows, others) = reference_rows(&golden, PAGE);
        for row in &others {
            other_rows.push(format!("{fixture}: {row:?}"));
        }
        // The project's resources, published per module exactly as the build publishes them.
        let project = PathBuf::from(format!("fixtures/{fixture}/project"));
        crate::build::ets_assemble::publish_resource_names(&project, "entry");
        if page_rows.is_empty() {
            silent += 1;
        }
        let mut expected = page_rows;
        expected.sort();
        let dir = PathBuf::from(format!("fixtures/{fixture}/project/src/pages"));
        let mut actual = crate::build::stage::program::current(|program| {
            let model = FileModel::for_source(program, Some(dir.as_path()), &source);
            rows(&typed_check(PAGE, &source, &model))
        });
        actual.sort();
        // Attribute first, then judge: a reference row the page's checker reading does not answer
        // is set aside only when another producer of this build is shown to answer it. The
        // lowered-name pass is asked for the names it refuses on this fixture's recorded lowered
        // text; the module/package graph is what the two import forms name.
        let lowered_names = lowered_unresolved_names(fixture);
        let mut unexplained: Vec<Row> = Vec::new();
        for row in expected.iter().filter(|row| !actual.contains(row)) {
            let by_lowered = row.4.starts_with("Cannot find name ")
                && lowered_names
                    .iter()
                    .any(|name| row.4.contains(&format!("'{name}'")));
            if by_lowered {
                lowered_rows += 1;
                attributed.push(format!("{fixture}: lowered-name {row:?}"));
                continue;
            }
            if is_module_resolution_row(row) {
                module_rows += 1;
                attributed.push(format!("{fixture}: module-graph {row:?}"));
                continue;
            }
            unexplained.push(row.clone());
        }
        let invented: Vec<Row> = actual
            .iter()
            .filter(|row| !expected.contains(row))
            .cloned()
            .collect();
        if !unexplained.is_empty() || !invented.is_empty() {
            println!(
                "C14-CORPUS-DIFF {fixture}\n  unreported={unexplained:?}\n  invented={invented:?}"
            );
            differing.push(fixture.clone());
        }
    }
    // The two tables the harness publishes are process-wide (`RESOURCE_NAMES` / `EXTEND_STYLES`),
    // exactly as production leaves them for the rest of its build. A unit test shares the
    // process, so put them back to "nothing published" when the reading is over: an empty
    // resource table and an empty `@Extend` set are the state every other test already ran in
    // before this gate existed.
    crate::build::ets_assemble::publish_resource_names(Path::new("."), "cmig12-restore");
    crate::build::stage::program::publish_styles(std::collections::HashSet::new());
    println!(
        "C14-CORPUS fixtures={total} silent={silent} differing={} other-rows={} lowered-name-rows={lowered_rows} module-rows={module_rows}",
        differing.len(),
        other_rows.len()
    );
    for row in &other_rows {
        println!("C14-CORPUS-OTHER {row}");
    }
    for row in &attributed {
        println!("C14-CORPUS-ATTRIBUTED {row}");
    }
    // The corpus is 554 top-level fixtures with an answer: 555 `golden/diagnostics.txt` files
    // exist, but one of them belongs to a fixture nested inside another
    // (`fixtures/computed-setter/resource-audit`), which is not a top-level fixture of this
    // corpus. Four fixtures carry an empty answer and no page source (`har-member-present`,
    // `multi-package-shared`, `three-package-shared`, `two-hap-one-shared`): they fail before a
    // page is compiled, so "no page" is their whole answer, and it is an empty one.
    assert_eq!(
        missing_source.len(),
        4,
        "a fixture without a page source appeared: {missing_source:?}"
    );
    assert_eq!(
        total, 550,
        "the reference corpus is no longer 550 judged pages; the fixture set is frozen, so this \
         gate must be updated together with it"
    );
    // 3 rows for sibling files (`ets/lib/…`), 120 FAQ lines, 1 OhmUrl `10311002`.
    assert_eq!(
        other_rows.len(),
        124,
        "a row no page reading can own appeared: {other_rows:?}"
    );
    // 11 page rows the reference attributes to another producer of the build: 2 to the
    // lowered-name pass (its `<name> is not defined` answers, reproduced here on each fixture's
    // recorded lowered text) and 9 to the module/package graph. Each is printed above
    // (`C14-CORPUS-ATTRIBUTED`) so the report can carry them one by one; the count is pinned so a
    // new row cannot join them silently.
    assert_eq!(
        lowered_rows + module_rows,
        11,
        "a page row was set aside for another producer: lowered-name={lowered_rows} \
         module={module_rows}"
    );
    assert!(
        differing.is_empty(),
        "the typed arm disagrees with the reference on {} fixture(s): {differing:?}",
        differing.len()
    );
}

/// The three gap shapes at their source, so a regression names the rule instead of one fixture.
/// The component tables are installed like a build installs them (an attribute name is judged
/// against the SDK's declarations, so without the model there is nothing to judge with).
#[test]
fn c14_typed_arm_covers_the_three_gap_shapes() {
    let Some(_sdk) = crate::sdk::manage::sdk_root() else {
        eprintln!("no SDK installed: the component tables are unavailable, skipping");
        return;
    };
    ProgramModel::build().install();
    let page = "ets/pages/Index.ets";
    let check = |source: &str| {
        crate::build::stage::program::current(|program| {
            let model = FileModel::for_source(program, None, source);
            rows(&typed_check(page, source, &model))
        })
    };
    // A stand-alone `this` in a static method draws `10605093` and **no** static-member hint:
    // the hint is what L4631 answers for an instance-side `this.<static>`, and the reference
    // suppresses it on the line `arkts-no-standalone-this` already spoke for.
    let static_this = "\nclass Counter {\n  static total: number = 0;\n\n  static bump(): number {\n    return this.total + 1;\n  }\n}\n";
    let got = check(static_this);
    assert!(
        got.iter()
            .any(|row| row.1 == "10605093" && row.2 == 6 && row.3 == 12),
        "10605093 is missing: {got:?}"
    );
    assert!(
        !got.iter()
            .any(|row| row.1 == "10505001"
                && row.4.contains("Did you mean to access the static member")),
        "the static-member hint is invented: {got:?}"
    );
    // An attribute link on a construction written **without** a block is a direct child's chain
    // like any other; its anchor is the attribute name.
    let attribute = "\n@Entry\n@Component\nstruct BatchProbe62a {\n  build() {\n    Column() {\n      Text(\"x\")\n        .missingAttr(true)\n    }\n  }\n}\n";
    let got = check(attribute);
    assert!(
        got.iter().any(|row| row.1 == "10505001"
            && row.2 == 8
            && row.3 == 10
            && row.4 == "Property 'missingAttr' does not exist on type 'TextAttribute'."),
        "the attribute-link judgement is missing: {got:?}"
    );
    // A declaration that takes its type from a member call the primitive does not have is `any`.
    let any_cascade = "function anyCascade() {\n  const text: string = \"x\";\n  const bad = text.notARealMethod();\n  return `${bad}`;\n}\n";
    let got = check(any_cascade);
    assert!(
        got.iter()
            .any(|row| row.1 == "10605008" && row.2 == 3 && row.3 == 9),
        "the any cascade is missing: {got:?}"
    );
}

/// D-3, the latent downgrade: `entry_typed::check` decides the arm has a tree from the masked
/// **view** (`typed_tree(&view)`), then `typed_walk::run` parses the raw **source** a second time
/// (`typed_walk.rs:561`). A file whose view parses and whose source does not would take the
/// text-only path and lose every walker code (63) plus the rest of the typed entry, without the
/// build reporting anything wrong — the same answer an `oxc` parse failure gets, so no reading
/// would tell the two apart.
///
/// The implication is asserted here: for every corpus file the entry reaches the walker with, the
/// raw source must parse with no recovery region. The corpus measured 0 refusals when this gate
/// was added, which is what makes the latent path a statement instead of a hope.
#[test]
fn c14_typed_walk_parses_every_source_the_view_answered() {
    let mut files = 0usize;
    let mut reached = 0usize;
    let mut refused: Vec<String> = Vec::new();
    for path in corpus() {
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        files += 1;
        // The entry answers these from the text before any view is parsed; the walker is never
        // reached, so there is no implication to assert for them.
        if super::loader_syntax_unparsable(&source) {
            continue;
        }
        let mut view = parser_view(&source);
        let mut tree = typed_tree(&view);
        if tree.is_none() {
            view = parser_view_without_bodies(&source);
            tree = typed_tree(&view);
        }
        if tree.is_none() {
            // No view answered: the entry takes the text-only path, exactly as the `oxc` arm does
            // when neither of its views parses. Not a walker refusal.
            continue;
        }
        reached += 1;
        match crate::syntax::ast::SyntaxTree::parse(&source) {
            Ok(tree) if tree.errors().is_empty() => {}
            Ok(tree) => refused.push(format!(
                "{}: {} recovery region(s) in the raw source",
                path.display(),
                tree.errors().len()
            )),
            Err(error) => refused.push(format!("{}: {error}", path.display())),
        }
    }
    println!(
        "C14-WALK-SOURCE files={files} reached-run={reached} refused={}",
        refused.len()
    );
    for file in &refused {
        println!("C14-WALK-SOURCE-REFUSED {file}");
    }
    assert!(reached > 0, "no corpus file reached the typed walker");
    assert!(
        refused.is_empty(),
        "the typed walker would refuse {} corpus file(s) the entry had a view for, and answer \
         them text-only: {refused:?}",
        refused.len()
    );
}
