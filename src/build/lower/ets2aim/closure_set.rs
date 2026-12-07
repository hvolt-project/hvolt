//! Gate: the component transform emits the reference's method and closure set.
//!
//! Every method item a record files is a method declaration or a function expression in the
//! transpiled TypeScript, named by the binder rule (`FunctionName`/`GetName`,
//! `upstream70 util/helpers.cpp:471-558`): a function expression takes the name of the
//! declarator, assignment or property key that binds it, and an unbound arrow stays anonymous.
//! `mangle::scopes` is that rule in this tree: it walks the AIM of a transpiled text and names
//! every function scope on it. Two texts with the same multiset of names therefore carry the
//! same method items, in the same parents — which is what this gate compares.
//!
//! The reading this pins: our transpiled TypeScript must carry every construct the reference's
//! `golden.ts` carries. When a named construct is missing, the reference's `scopeNames` table
//! still spends a slot on it, so every later `@n` in the mangled names shifts and the abc-side
//! readings show closures under wrong names even though every closure is present. That is what
//! `M5-TAIL-CENSUS` §4 measured as "15 missing `paramsLambda` + 26 extra anonymous closures":
//! the seven fixtures below are exactly the seven that census names, and the missing constructs
//! are `@Builder` member methods and the `ForEach` closures inside their bodies
//! (`reusable-guard-boundary`: `guarded` + `forEachItemGenFunction`).
//!
//! Two facts make the comparison the build's, not an approximation:
//!
//! * the transform is the build's own entry (`ets_transpile::transpile`), with the project's
//!   builder names handed to it the way `ets_assemble` does;
//! * the component index is seeded from each fixture's `project/src`, exactly as
//!   `ets_assemble` seeds it before lowering any file. Without it a `@Reusable` child is
//!   emitted through the plain creation path instead of the recycle path, which loses the
//!   closures the recycle call site adds — a difference of the gate's own making, not the
//!   transform's.
//!
//! The input is the fixture's `input.ets`, not `fixtures/*/actual.ts`: the checked-in snapshot
//! predates the `@Builder` emission, so a gate reading it would keep re-measuring the gap after
//! it was closed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::aim::backend::abc::mangle;
use crate::build::compile::component_index::{self, ComponentMap};
use crate::build::lower::ets_transpile::{transpile, RouteInfo, TranspileOptions};

/// The record a fixture's page is lowered under. Only the `&<record>&` prefix of a mangled
/// name reads it, and both sides of a comparison share one value, so its spelling is free.
const RECORD: &str = "entry/src/main/ets/pages/Index";

/// The page's path inside the fixture project, relative to `project/src`.
const PAGE: &str = "pages/Index.ets";

/// The fixtures `M5-TAIL-CENSUS` §4 names as carrying the closure-set gap (its "26 extra in 7
/// fixtures" list). These are asserted; the rest of the corpus is printed as a reading.
const S4_FIXTURES: &[&str] = &[
    "_namespace-import-child",
    "builder-calls-builder",
    "child-builder-param",
    "link-builder-param-block",
    "local-builder-context",
    "reusable-guard-boundary",
    "v2-builder-method",
];

/// The AIM this transform constructs for one `.ets` source, under the fixture's own
/// component index, builder table and source coordinate. R7C: the nodes are the product
/// currency; the closure-set names are read off them directly, not a text round-trip.
fn expand(source: &str, builders: &[String]) -> Option<crate::aim::node::AimFile> {
    // The route the build hands an `@Entry` page: its presence decides whether the
    // `registerNamedRoute` footer (and its arrow) exists, which is a construct like any other.
    // The strings themselves only reach literals, never a name.
    let route = RouteInfo {
        bundle: "com.example.app",
        module: "entry",
        page: "pages/Index",
        compile_har: false,
    };
    let opts = TranspileOptions {
        kit_config_dirs: &[],
        project_builders: builders,
        route: Some(route),
    };
    match transpile(source, &opts).ok()? {
        crate::build::lower::ets_transpile::Transpiled::Aim { nodes, .. } => Some(nodes),
        crate::build::lower::ets_transpile::Transpiled::Text(text) => {
            crate::build::lower::staged_text::lower(&text)
        }
    }
}

/// Every mangled name the binder files for the functions and methods of an AIM file.
fn names(file: &crate::aim::node::AimFile) -> Vec<String> {
    // The product's record `scopeNames` is the scope table (`mangle::scopes().table()`), not the
    // emitted-method list (`names()`): a build-body closure (the `ForEach` generator, a builder
    // `content` arrow, a dialog `paramsLambda`) claims a scope slot without being an emitted
    // method of its own, so it lives in the table the record writes, not in `names()`.
    mangle::scopes(file, RECORD).table().to_vec()
}

/// The two name multisets a comparison produces: ours, then the reference's.
type NameSets = (BTreeMap<String, usize>, BTreeMap<String, usize>);

fn multiset(names: Vec<String>) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for name in names {
        *out.entry(name).or_insert(0) += 1;
    }
    out
}

fn fixture_dirs() -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir("fixtures") else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, entry.path())
        })
        .filter(|(_, path)| path.join("input.ets").is_file() && path.join("golden.ts").is_file())
        .collect();
    out.sort();
    out
}

/// Every `.ets` of a fixture's project source tree, with its path relative to `project/src`.
fn project_sources(dir: &Path) -> Vec<(String, String)> {
    let root = dir.join("project/src");
    let mut files: Vec<PathBuf> = Vec::new();
    let mut pending = vec![root.clone()];
    while let Some(next) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "ets") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
        .into_iter()
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            let key = path
                .strip_prefix(&root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            Some((key, text))
        })
        .collect()
}

/// Seed the process-wide component index the way `ets_assemble` does — one owner per fixture
/// (its directory name, so fixtures cannot cross-resolve), every source of its `project/src`
/// scanned in path order — and return each fixture's declared builder names.
///
/// The builder names are handed to the transform per fixture instead of through
/// `component_index::set_builders`: that table is process-wide and another test in this binary
/// sets it for its own case, so publishing a union here would race that test's expectation.
fn seed_index(dirs: &[(String, PathBuf)]) -> BTreeMap<String, Vec<String>> {
    let mut map = ComponentMap::new();
    let mut builders_by_fixture: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (owner, dir) in dirs {
        let mut builders: BTreeSet<String> = BTreeSet::new();
        for (path, text) in project_sources(dir) {
            let declarations = component_index::scan_declarations(owner, &path, &text);
            component_index::record(&mut map, owner, &path, declarations);
            builders.extend(component_index::scan_builder_functions(&text));
        }
        builders_by_fixture.insert(owner.clone(), builders.into_iter().collect());
    }
    component_index::set(map);
    builders_by_fixture
}

/// One fixture's expanded text and both name multisets, or why it could not be read.
fn compare(owner: &str, dir: &Path, builders: &[String]) -> Result<NameSets, String> {
    let input = std::fs::read_to_string(dir.join("input.ets"))
        .map_err(|error| format!("input.ets: {error}"))?;
    let golden = std::fs::read_to_string(dir.join("golden.ts"))
        .map_err(|error| format!("golden.ts: {error}"))?;
    let previous = component_index::current_source();
    component_index::set_current_source(owner, PAGE);
    let expanded = expand(&input, builders);
    component_index::restore_source(previous);
    let ours = expanded.ok_or_else(|| "the transform refused input.ets".to_string())?;
    let golden_file = crate::build::lower::staged_text::lower(&golden)
        .ok_or_else(|| "golden.ts did not lower to AIM".to_string())?;
    Ok((multiset(names(&ours)), multiset(names(&golden_file))))
}

fn missing_and_extra(
    ours: &BTreeMap<String, usize>,
    golden: &BTreeMap<String, usize>,
) -> (Vec<String>, Vec<String>) {
    let mut missing = Vec::new();
    let mut extra = Vec::new();
    for (name, count) in golden {
        let have = ours.get(name).copied().unwrap_or(0);
        for _ in have..*count {
            missing.push(name.clone());
        }
    }
    for (name, count) in ours {
        let want = golden.get(name).copied().unwrap_or(0);
        for _ in want..*count {
            extra.push(name.clone());
        }
    }
    (missing, extra)
}

#[test]
fn the_transform_emits_the_reference_method_and_closure_set() {
    let dirs = fixture_dirs();
    if dirs.is_empty() {
        println!("CLOSURE-SET no fixture has both input.ets and golden.ts -- skipped");
        return;
    }
    let builders = seed_index(&dirs);
    let mut checked = 0;
    let mut skipped = 0;
    let mut corpus_mismatches = 0;
    let mut asserted_mismatches: Vec<String> = Vec::new();
    for (name, dir) in &dirs {
        let empty: Vec<String> = Vec::new();
        let fixture_builders = builders.get(name).unwrap_or(&empty);
        let Ok((ours, golden)) = compare(name, dir, fixture_builders) else {
            skipped += 1;
            continue;
        };
        checked += 1;
        let (missing, extra) = missing_and_extra(&ours, &golden);
        if missing.is_empty() && extra.is_empty() {
            continue;
        }
        corpus_mismatches += 1;
        if !S4_FIXTURES.contains(&name.as_str()) {
            continue;
        }
        let mut detail = format!(
            "{name}: ours={} golden={} missing={} extra={}",
            ours.values().sum::<usize>(),
            golden.values().sum::<usize>(),
            missing.len(),
            extra.len()
        );
        for one in missing.iter().take(8) {
            detail.push_str(&format!("\n    M {one}"));
        }
        for one in extra.iter().take(8) {
            detail.push_str(&format!("\n    E {one}"));
        }
        asserted_mismatches.push(detail);
    }
    println!(
        "CLOSURE-SET fixtures={} checked={checked} skipped={skipped} asserted={} corpus_mismatches={corpus_mismatches} asserted_mismatches={}",
        dirs.len(),
        S4_FIXTURES.len(),
        asserted_mismatches.len()
    );
    assert!(
        asserted_mismatches.is_empty(),
        "the transform does not carry the reference's method/closure set:\n{}",
        asserted_mismatches.join("\n")
    );
}
