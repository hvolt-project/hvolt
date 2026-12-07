//! program_emit: the build's whole-program emission -- the product's `aim2abc` route.
//!
//! `es2abc` built **one** item container for a whole module: `AsmEmitter::EmitPrograms`
//! creates every record, function, string and literal array in one pass
//! (`assembler/assembly-emitter.cpp:1371-1397`, `MakeItemsForSingleProgram:1351-1368`), and an
//! entity id is the creation stamp that container handed out (`IndexedItem::IndexedItem`,
//! `libpandafile/file_items.cpp:193-197`). Those ranks only mean in our file what they mean in
//! the product if the writer sees the module at once.
//!
//! `aim::backend::abc::lower::ProgramLowering` holds that whole module and `write_program` writes
//! it in one pass. [`emit_package_with`] is what the build calls now: `ets_assemble::
//! assemble_packages` stages every file of a module (in memory, from D11-6c-2 on: the staged
//! path is the record key and the nodes come in the direct map), and the in-tree writer lowers
//! that staged file into AIM and writes the package's `modules.abc` itself. The external `es2abc`
//! merge is no longer spawned -- X3 retired it, and `pipeline.rs` no longer resolves the SDK
//! launcher.
//!
//! It emits once per **package**: the reference compiler builds one `abc` per package, so a
//! package's records are one `Program` and no program may span a package boundary. [`Scope`] is
//! the set of staged files one package's `abc` carries, selected by the rule
//! `abc_compile::write_files_info` applied to that package's filesInfo.
//!
//! The carriers the build knows and the AIM does not -- each record's `SourceLang`, its
//! `source_file` column and, in a debug build, its source text -- travel as
//! `SkeletonProgram::{source_langs, source_files, source_texts}`: the same columns the external
//! compiler used to read from filesInfo.

use core::fmt;
use std::path::{Path, PathBuf};

use crate::aim::backend::abc::header::Version;
use crate::aim::backend::abc::item_container::ItemContainer;
use crate::aim::backend::abc::lower::{LowerError, LowerReport, ProgramLowering};
use crate::aim::backend::abc::reader::AbcFile;
use crate::aim::backend::abc::writer::{write_program, SkeletonProgram, WriteError};
use crate::aim::node as aim;

/// The staged files one package's `abc` carries, and the name of that package.
///
/// A build writes **one `abc` per package** ([`crate::build::ets_assemble::AbcPackage`]), and a
/// package's `abc` carries only that package's module trees: `write_files_info` dropped a file
/// whose first path segment names a staged module the package does not own. A program that spans
/// two packages describes no file the device ever loads -- its item counts and its entity-id
/// table belong to no `abc` -- so the emission selects exactly the files that package's filesInfo
/// named.
pub(crate) struct Scope<'a> {
    /// The package this program belongs to: `AbcPackage::entry_module`, the value
    /// `abc_compile::record_name_from_ts` reads for this package's files.
    pub(crate) name: &'a str,
    /// How many packages the build writes. Printed with the reading so a multi-package build's
    /// per-package lines can be told apart.
    pub(crate) count: usize,
    /// Every staged module tree under `ts_root`: the merge's `staged_modules`.
    pub(crate) staged_modules: &'a [String],
    /// The module trees this package owns: `AbcPackage::modules`.
    pub(crate) modules: &'a [String],
    /// The third-party packages this build stages (`deps::npm::discover`). A staged package
    /// source's record name is the package's own prefix and version -- `write_files_info`'s
    /// package branch -- so the emission needs the package table, not just the staged tree.
    pub(crate) packages: &'a [crate::build::deps::npm::Package],
}

/// Whether `path` belongs in this package's `abc` -- `write_files_info`'s own selection.
///
/// A staged module tree the package does not own contributes no record; everything else (a
/// third-party package staged under `oh_modules/`, the generated sources) is in every package's
/// filesInfo, so it is in every package's program.
fn owns(scope: &Scope<'_>, ts_root: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(ts_root).unwrap_or(path).to_string_lossy();
    let first = rel.split(['/', '\\']).next().unwrap_or("");
    !(scope.staged_modules.iter().any(|module| module == first)
        && !scope.modules.iter().any(|module| module == first))
}

/// One staged source file: the record the device addresses it by, the text the writer lowers, and
/// the two carriers the build's filesInfo columns supply.
pub(crate) struct StagedFile {
    /// The record name the device addresses the file by, in the build's own spelling:
    /// `<module>/src/main/ets/<path>` for the package's own module, with `&<version>` after the
    /// path when the build's naming gives one (`abc_compile::record_version`, or a package's
    /// own version) -- the name `abc_compile::write_files_info` writes into filesInfo.
    pub(crate) record: String,
    /// The staged text: the transpiled `.ts` for a page, the `.ts`/`.js` the rewrite produced
    /// for any other file.
    pub(crate) text: String,
    /// The record's `SourceLang` (`filesInfo` language column): `3` TYPESCRIPT for a staged
    /// `.js` or a `generated/r/` source, `4` ARKTS for every other staged `.ts`
    /// (`abc_compile.rs:590-596`; `es2panda` maps "ts" -> TYPESCRIPT and "ets" -> ARKTS,
    /// `parser/program/program.h:248-258`).
    language: u8,
    /// The record's `source_file` carrier (`filesInfo` sourceFile column), in hvolt's own flat
    /// form: the staged path from the module root (PIPELINE §3.15 ruling 3 -- a debug/sourcemap
    /// carrier, not addressing).
    source_file: String,
    /// The AIM the staging already lowered for this file, when it came from the transpile
    /// route. The PR batch's production path hands the nodes over so the writer does not
    /// re-parse the text it just wrote; files staged as text only (package trees, the
    /// synthesized `Index.ts`/`ResourceTable.ts`, the profile module) carry `None` and are
    /// lowered by `aim_file`.
    aim: Option<aim::AimFile>,
    /// How the AIM's spans map onto this record's staged text, when the staging applied any
    /// text transform after the lowering (D11-6b). `None` means the spans are offsets of the
    /// staged text as they stand.
    span_map: Option<crate::aim::backend::abc::writer::SpanMap>,
}

impl StagedFile {
    /// A staged file whose carriers its staged path decides.
    fn staged(record: impl Into<String>, path: &str, text: impl Into<String>) -> StagedFile {
        let language = if path.ends_with(".js") || path.contains("generated/r/") {
            3
        } else {
            4
        };
        let source_file = path.split_once('/').map(|(_, rest)| rest).unwrap_or(path);
        StagedFile {
            record: record.into(),
            text: text.into(),
            language,
            source_file: String::from(source_file),
            aim: None,
            span_map: None,
        }
    }
}

/// One staged source the staging lowered itself, keyed by the staged path the writer addresses it
/// at: the writer takes the nodes directly instead of re-parsing text it wrote.
///
/// `text` is the record's **source-text column** (`SkeletonProgram::source_texts`), not a
/// compiler input: a debug build records it (the line-number program is built from it) and
/// nothing parses it again. The synthesized modules -- `Index.ts`, `ResourceTable.ts`, the
/// profile -- have no file on disk at all; their entry is the staged tree's source for that
/// path, and it carries the text a debug build needs (`None` when the build records none).
pub(crate) struct DirectFile {
    pub(crate) aim: aim::AimFile,
    pub(crate) text: Option<String>,
    /// How the AIM's spans map onto `text` (the staged text the record's debug information is
    /// spelled in), when the staging applied a text transform after the lowering (D11-6b).
    /// `None`: the spans are offsets of the staged text as they stand.
    pub(crate) span_map: Option<crate::aim::backend::abc::writer::SpanMap>,
}

/// What one whole-program emission produced.
pub(crate) struct Emission {
    pub(crate) bytes: Vec<u8>,
    /// Staged files that reached the program (parsed and lowered).
    pub(crate) records: usize,
    /// Items the container created, one creation stamp each -- the denominator of every id.
    pub(crate) items: usize,
    /// Entries in the written file's entity-id table: the items something references.
    pub(crate) referenced: usize,
    /// The module's lowering report (bodies, degrade reasons, skipped declarations).
    pub(crate) report: LowerReport,
    /// Staged files whose text did not parse; they are not in the program.
    pub(crate) skipped: usize,
}

impl Emission {
    /// Method bodies the module carries.
    pub(crate) fn bodies(&self) -> usize {
        self.report.bodies
    }
}

/// Why an emission did not happen. `emit_package` hands it back to the build as its error text.
#[derive(Debug)]
pub(crate) enum EmitError {
    Lower(LowerError),
    Write(WriteError),
}

impl fmt::Display for EmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EmitError::Lower(error) => write!(f, "lowering: {error}"),
            EmitError::Write(error) => write!(f, "writing: {error}"),
        }
    }
}

/// Parse one staged text and lower it into AIM; `None` when the text does not parse, which is the
/// same answer the build gives a file the compiler cannot read.
///
/// The text is read by the typed base ([`crate::build::lower::staged_text`]); a default build runs
/// no `oxc` parser on this path (X5's prerequisite).
fn aim_file(text: &str) -> Option<aim::AimFile> {
    crate::build::lower::staged_text::lower(text)
}

/// The items a program creates: the container's own count, the ranks everything else derives from.
fn item_count(program: &SkeletonProgram) -> usize {
    ItemContainer::build(program).items().len()
}

/// The entity-id table length of a written file: how many items something references.
fn referenced_count(bytes: &[u8]) -> usize {
    AbcFile::parse(bytes)
        .map(|file| file.method_region_index.len())
        .unwrap_or(0)
}

/// Every staged source under `ts_root`, sorted, with the record the build addresses it by.
///
/// `ts_root` is what `ets_assemble::assemble_packages` filled; `entry_module` is the module the
/// device addresses without a version, exactly what `abc_compile::record_name_from_ts` reads for
/// the same files. This reads the whole tree, which is what a build with one package wants; a
/// build that writes several packages reads each of them through [`staged_files_in`], so no
/// program spans a package boundary.
#[cfg(test)]
pub(crate) fn staged_files(ts_root: &Path, entry_module: &str) -> Vec<StagedFile> {
    staged_files_in(
        ts_root,
        entry_module,
        None,
        &std::collections::BTreeMap::new(),
    )
}

/// Lower one staged text into AIM without printing it: what `ets_assemble` hands
/// [`emit_package_with`] (PR batch: AIM direct to the writer).
pub(crate) fn lower_staged_text(text: &str) -> Option<aim::AimFile> {
    aim_file(text)
}

/// Every staged `.ts`/`.js` under `ts_root` that belongs to one package, sorted; `None` selects
/// the whole tree.
fn staged_paths_in(ts_root: &Path, scope: Option<&Scope<'_>>) -> Vec<PathBuf> {
    fn walk(dir: &Path, ts_root: &Path, scope: Option<&Scope<'_>>, out: &mut Vec<PathBuf>) {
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
                walk(&path, ts_root, scope, out);
            } else if is_staged_source(&path)
                && scope.is_none_or(|scope| owns(scope, ts_root, &path))
            {
                out.push(path);
            }
        }
    }

    let mut paths = Vec::new();
    walk(ts_root, ts_root, scope, &mut paths);
    paths.sort();
    paths
}

/// Whether a staged path names a source the writer lowers: a `.ts`, or the `.js` a package ships.
fn is_staged_source(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext == "ts" || ext == "js")
}

/// The same read, restricted to the files one package's `abc` carries ([`Scope`]); `None` reads
/// every staged file.
///
/// A staged path need not exist on disk: the synthesized modules are [`DirectFile`]s the staging
/// hands over without writing text, so the direct map is the tree's source for those paths. They
/// keep their place in the sorted read, because the emission order is the entity-id order.
fn staged_files_in(
    ts_root: &Path,
    entry_module: &str,
    scope: Option<&Scope<'_>>,
    direct: &std::collections::BTreeMap<std::path::PathBuf, DirectFile>,
) -> Vec<StagedFile> {
    let packages = scope.map_or(&[][..], |scope| scope.packages);
    let mut paths = staged_paths_in(ts_root, scope);
    // Paths only the direct map holds: the staging lowered them without writing text.
    for path in direct.keys() {
        if paths.contains(path) || !is_staged_source(path) {
            continue;
        }
        if scope.is_some_and(|scope| !owns(scope, ts_root, path)) {
            continue;
        }
        paths.push(path.clone());
    }
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let entry = direct.get(&path);
        let text = match entry.and_then(|entry| entry.text.clone()) {
            Some(text) => text,
            None => match std::fs::read_to_string(&path) {
                Ok(text) => text,
                // A direct-only path in a build that records no source text: the writer takes
                // the nodes and needs no text of its own.
                Err(_) if entry.is_some() => String::new(),
                Err(_) => continue,
            },
        };
        let rel = path
            .strip_prefix(ts_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let record = record_name(ts_root, &path, entry_module, packages);
        let mut staged_file = StagedFile::staged(record, &rel, text);
        staged_file.aim = entry.map(|entry| entry.aim.clone());
        staged_file.span_map = entry.and_then(|entry| entry.span_map.clone());
        out.push(staged_file);
    }
    out
}

/// The record name the build addresses a staged file by -- `abc_compile::write_files_info`'s
/// naming for the same staged path, which is what the device resolves against.
///
/// * A staged package source (a dependency's ohpm tree, recognized by the prefix
///   [`crate::build::deps::npm::Package::staging_dir`]) carries the package's record prefix and
///   its own version: `calledhsp/pages/Index&1.0.0`, the branch `write_files_info` applies
///   (`abc_compile.rs:511-547`).
/// * Every other staged file keeps `record_name_from_ts`'s path and carries
///   `record_version(module, entry_module)`: the module the device addresses without a version
///   is the package's own `entry_module` (empty segment, `entry/src/main/ets/pages/Index`),
///   every other staged module tree carries the module convention's `1.0.0`
///   (`calledHsp/src/main/pages/Index&1.0.0`).
fn record_name(
    ts_root: &Path,
    path: &Path,
    entry_module: &str,
    packages: &[crate::build::deps::npm::Package],
) -> String {
    let rel = path
        .strip_prefix(ts_root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    if let Some((package, rest)) = packages.iter().find_map(|package| {
        rel.strip_prefix(&format!("{}/", package.staging_dir()))
            .map(|rest| (package, rest))
    }) {
        let stem = rest.trim_end_matches(".ts").trim_end_matches(".js");
        let prefix = package.record_prefix_slash();
        let record = if stem.is_empty() {
            prefix
        } else {
            format!("{prefix}/{stem}")
        };
        return format!("{record}&{}", package.version);
    }
    let named =
        crate::build::compile::abc_compile::record_name_from_ts(ts_root, path, entry_module);
    let module = rel.split('/').next().unwrap_or("");
    let version = crate::build::compile::abc_compile::record_version(module, entry_module);
    if version.is_empty() {
        named
    } else {
        format!("{named}&{version}")
    }
}

/// Lower every staged file into **one** program and write it once.
///
/// This is the whole-program route: one `ItemContainer`, one entity-id table, one file.
/// `version` is the build's header generation and `debug` the build mode: a debug build also
/// carries each record's source text (the line-number program is built from it) and its
/// `source_file` string, exactly as the external compiler took those columns from filesInfo when
/// `--debug-info` was passed.
pub(crate) fn emit_sources(
    files: &[StagedFile],
    version: Version,
    debug: bool,
) -> Result<Emission, EmitError> {
    let module_sendable = files.iter().any(|file| {
        file.aim
            .as_ref()
            .map(|aim| crate::aim::backend::abc::record::file_has_sendable(aim))
            .unwrap_or(false)
    });
    let mut lowering = ProgramLowering::new(module_sendable);
    let mut skipped = 0usize;
    // The records that reached the program: only they carry a language and, in a debug build,
    // text, because a record the writer does not hold has no class or method to tag.
    let mut reached: Vec<&StagedFile> = Vec::new();
    for file in files {
        // A file the staging already lowered hands its AIM over: the writer does not re-parse
        // the text (PR batch -- AIM direct). Everything else is staged as text only.
        let lowered_now;
        let file_aim = match &file.aim {
            Some(aim) => aim,
            None => match aim_file(&file.text) {
                Some(aim) => {
                    lowered_now = aim;
                    &lowered_now
                }
                None => {
                    skipped += 1;
                    continue;
                }
            },
        };
        lowering
            .push(file_aim, &file.record)
            .map_err(EmitError::Lower)?;
        reached.push(file);
    }
    let lowered = lowering.finish();
    let mut program = lowered.program;
    // The writer prints the header from the program, and `SkeletonProgram::default()` still
    // names the pre-bc24 `Version::TARGET`; the caller supplies the build's generation.
    program.version = version;
    for file in reached {
        program
            .source_langs
            .insert(file.record.clone(), file.language);
        if debug {
            program
                .source_texts
                .insert(file.record.clone(), file.text.clone());
            program
                .source_files
                .insert(file.record.clone(), file.source_file.clone());
            if let Some(span_map) = &file.span_map {
                program
                    .span_maps
                    .insert(file.record.clone(), span_map.clone());
            }
        }
    }
    let bytes = write_program(&program).map_err(EmitError::Write)?;
    let referenced = referenced_count(&bytes);
    let items = item_count(&program);
    Ok(Emission {
        bytes,
        records: files.len() - skipped,
        items,
        referenced,
        report: lowered.report,
        skipped,
    })
}

/// Emit one package's whole `modules.abc` and write it at `out_abc`.
///
/// This is the product route: the staging's staged files (`assemble_packages` fills them; from
/// D11-6c-2 on the staged tree is in memory and comes in as the direct map) are read as
/// [`StagedFile`]s, lowered into one program, and written in one pass by the in-tree writer.
/// Nothing is compiled file by file and no external tool is spawned.
///
/// A staged text the front end cannot parse is an error, not a silently missing record: the abc
/// would lose a module another record's import names, and that failure would surface on the
/// device as an unresolvable module instead of here.
pub(crate) fn emit_package(
    ts_root: &Path,
    scope: &Scope<'_>,
    out_abc: &Path,
    version: Version,
    debug: bool,
) -> Result<Emission, String> {
    emit_package_with(
        ts_root,
        scope,
        out_abc,
        version,
        debug,
        &std::collections::BTreeMap::new(),
    )
}

/// [`emit_package`] with the AIM the staging already lowered, keyed by staged path.
///
/// The production path: `ets_assemble` lowers the text it is about to write and hands the nodes
/// over, so the writer takes AIM directly instead of re-parsing that text. The synthesized
/// modules (`Index.ts`/`ResourceTable.ts`/the profile) are `DirectFile`s with no text on disk, so
/// this map is also where the writer learns about them; `aim_file` remains only the path for a
/// package's staged text.
pub(crate) fn emit_package_with(
    ts_root: &Path,
    scope: &Scope<'_>,
    out_abc: &Path,
    version: Version,
    debug: bool,
    direct: &std::collections::BTreeMap<std::path::PathBuf, DirectFile>,
) -> Result<Emission, String> {
    let files = staged_files_in(ts_root, scope.name, Some(scope), direct);
    if files.is_empty() {
        return Err(format!(
            "no staged source under {} for package {}",
            ts_root.display(),
            scope.name
        ));
    }
    let emission =
        emit_sources(&files, version, debug).map_err(|error| format!("aim2abc: {error}"))?;
    if emission.skipped > 0 {
        let unreadable: Vec<&str> = files
            .iter()
            .filter(|file| file.aim.is_none() && aim_file(&file.text).is_none())
            .map(|file| file.record.as_str())
            .collect();
        return Err(format!(
            "aim2abc: {} staged source(s) of package {} do not parse: {}",
            emission.skipped,
            scope.name,
            unreadable.join(", ")
        ));
    }
    std::fs::write(out_abc, &emission.bytes)
        .map_err(|error| format!("write {}: {error}", out_abc.display()))?;
    Ok(emission)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The product's header generation at the supported floor (`26.0.0` compile pin ->
    /// `24.0.0.0`), the value `compiler_bc_version()` supplies.
    fn product_bc_version() -> Version {
        Version(crate::support::config::bc_version_for_api(26, "beta1"))
    }

    /// Two staged files of one module, in the shape `ets_assemble` leaves in `ts_root`.
    fn two_files() -> Vec<StagedFile> {
        vec![
            StagedFile::staged(
                "entry/src/main/ets/pages/Index",
                "entry/pages/Index.ts",
                "class Helper { value: number = 1; get(): number { return this.value; } }\n\
                 export function page(): number { return new Helper().get(); }\n",
            ),
            StagedFile::staged(
                "entry/src/main/ets/lib/helper",
                "entry/lib/helper.ts",
                "export function helper(): number { const one: number = 1; return one; }\n",
            ),
        ]
    }

    /// One program carries every staged record, and the file names them all.
    #[test]
    fn a_module_is_one_program_with_one_record_per_staged_file() {
        let files = two_files();
        let emission =
            emit_sources(&files, product_bc_version(), true).expect("the module writes once");
        assert_eq!(emission.records, 2);
        assert_eq!(emission.skipped, 0);
        assert!(emission.items > 0, "the container created items");
        let file = AbcFile::parse(&emission.bytes).expect("the writer's own bytes parse");
        let names: Vec<String> = file
            .class_items()
            .expect("class items parse")
            .iter()
            .map(|class| class.name_str())
            .collect();
        for record in [
            "L&entry/src/main/ets/pages/Index&;",
            "L&entry/src/main/ets/lib/helper&;",
        ] {
            assert!(
                names.iter().any(|name| name == record),
                "{record} is in the written program: {names:?}"
            );
        }
        // The entity table is the module's: its length is what an id is an index into.
        assert_eq!(
            emission.referenced,
            AbcFile::parse(&emission.bytes)
                .map(|file| file.method_region_index.len())
                .unwrap(),
        );
    }

    /// The whole-program route prints the product's bc generation (`24.0.0.0` at the API26
    /// floor), not the `13.0.1.0` `SkeletonProgram::default()` names, and the product route
    /// writes exactly those bytes at the package's `modules.abc`.
    #[test]
    fn the_whole_program_writes_the_products_bc_version() {
        let files = two_files();
        let emission =
            emit_sources(&files, product_bc_version(), true).expect("the module writes once");
        let file = AbcFile::parse(&emission.bytes).expect("the writer's own bytes parse");
        assert_eq!(file.header.version, Version::V24);
    }

    /// A module the writer refuses is an error the caller prints, not a panic in a build.
    #[test]
    fn a_module_whose_records_collide_is_an_error_not_a_panic() {
        let collided = StagedFile::staged(
            "entry/src/main/ets/pages/Index",
            "entry/pages/Index.ts",
            "export class Index {}\n",
        );
        let files = vec![
            collided,
            StagedFile::staged(
                "entry/src/main/ets/pages/Index",
                "entry/pages/Index.ts",
                "export class Again {}\n",
            ),
        ];
        assert!(
            emit_sources(&files, product_bc_version(), true).is_err(),
            "two records with one name cannot be written"
        );
    }

    /// A staged tree is read with the build's own record naming, a text that does not parse is
    /// counted rather than lowered, and one package's scope sees only its own module tree -- the
    /// selection `abc_compile::write_files_info` makes for that package's `abc`.
    #[test]
    fn staged_files_use_the_builds_record_names_and_count_unparsable_text() {
        let root = std::env::temp_dir().join(format!("hvolt-program-emit-{}", std::process::id()));
        // `ets_assemble` stages `<module>/src/main/ets/<path>` as `<ts_root>/<module>/<path>`.
        let page = root.join("entry/pages");
        std::fs::create_dir_all(&page).expect("create the staged tree");
        std::fs::write(page.join("Index.ts"), "export class Index {}\n").expect("stage the page");
        std::fs::write(page.join("Broken.ts"), "class {{{ \n").expect("stage a broken file");
        let shared_dir = root.join("shared");
        std::fs::create_dir_all(&shared_dir).expect("create the shared module tree");
        std::fs::write(shared_dir.join("Index.ts"), "export class Shared {}\n")
            .expect("stage the shared file");
        let files = staged_files(&root, "entry");
        assert_eq!(files.len(), 3, "every staged file is read");
        assert!(
            files
                .iter()
                .any(|file| file.record == "entry/src/main/ets/pages/Index"),
            "the record comes from the staged path: {:?}",
            files
                .iter()
                .map(|file| file.record.as_str())
                .collect::<Vec<_>>()
        );
        let emission = emit_sources(&files, product_bc_version(), true)
            .expect("the readable files still write");
        assert_eq!(emission.records, 2);
        assert_eq!(emission.skipped, 1);
        // Two packages over one staged tree: each program carries its own module tree only.
        let staged_modules = vec![String::from("entry"), String::from("shared")];
        let entry_scope = Scope {
            name: "entry",
            count: 2,
            staged_modules: &staged_modules,
            modules: &staged_modules[..1],
            packages: &[],
        };
        let shared_scope = Scope {
            name: "shared",
            count: 2,
            staged_modules: &staged_modules,
            modules: &staged_modules[1..],
            packages: &[],
        };
        let entry_files = staged_files_in(&root, "entry", Some(&entry_scope), &Default::default());
        let shared_files =
            staged_files_in(&root, "entry", Some(&shared_scope), &Default::default());
        assert_eq!(
            entry_files.len(),
            2,
            "the entry package owns two staged files"
        );
        assert!(
            entry_files
                .iter()
                .all(|file| !file.record.contains("shared")),
            "no shared record reaches the entry package: {:?}",
            entry_files
                .iter()
                .map(|file| file.record.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            shared_files.len(),
            1,
            "the shared package owns its one staged file"
        );
        let entry_program = emit_sources(&entry_files, product_bc_version(), true)
            .expect("the entry package writes");
        let shared_program = emit_sources(&shared_files, product_bc_version(), true)
            .expect("the shared package writes");
        assert_eq!(entry_program.records, 1);
        assert_eq!(entry_program.skipped, 1);
        assert_eq!(shared_program.records, 1);
        let names: Vec<String> = AbcFile::parse(&shared_program.bytes)
            .expect("the shared program parses")
            .class_items()
            .expect("class items parse")
            .iter()
            .map(|class| class.name_str())
            .collect();
        assert!(
            names.iter().any(|name| name.contains("shared")),
            "the shared record is in the shared package's program: {names:?}"
        );
        assert!(
            !names.iter().any(|name| name.contains("entry")),
            "the entry record is not: {names:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A staged path decides the two filesInfo columns the AIM does not carry: the language
    /// (`abc_compile.rs:590-596`) and hvolt's own flat `source_file` column.
    #[test]
    fn a_staged_path_decides_the_language_and_the_source_file_column() {
        let page = StagedFile::staged(
            "entry/src/main/ets/pages/Index",
            "entry/pages/Index.ts",
            "export class Index {}\n",
        );
        assert_eq!(page.language, 4, "a lowered .ts from .ets is ArkTS");
        assert_eq!(page.source_file, "pages/Index.ts");
        let script = StagedFile::staged("entry/lib/helper", "entry/lib/helper.js", "export {};\n");
        assert_eq!(
            script.language, 3,
            "a staged .js is the reference's TypeScript column"
        );
        let generated = StagedFile::staged(
            "entry/build/generated/r/ResourceTable",
            "entry/build/default/generated/r/default/ResourceTable.ts",
            "export {};\n",
        );
        assert_eq!(
            generated.language, 3,
            "a generated resource table is TypeScript"
        );
    }

    /// The product route writes the package's `.abc` at the path the build reads, with one
    /// record per staged source and the build's header generation.
    #[test]
    fn the_product_route_writes_one_abc_for_the_package() {
        let root =
            std::env::temp_dir().join(format!("hvolt-program-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pages = root.join("entry/pages");
        std::fs::create_dir_all(&pages).expect("create the staged tree");
        std::fs::write(pages.join("Index.ts"), "export class Index {}\n").expect("stage the page");
        std::fs::write(pages.join("Helper.ts"), "export class Helper {}\n")
            .expect("stage the helper");
        let out = root.join("entry/ets/modules.abc");
        std::fs::create_dir_all(out.parent().unwrap()).expect("create the output dir");
        let scope = Scope {
            name: "entry",
            count: 1,
            staged_modules: &[],
            modules: &[],
            packages: &[],
        };
        let emission = emit_package(&root, &scope, &out, product_bc_version(), true)
            .expect("the package writes");
        assert_eq!(emission.records, 2);
        assert_eq!(emission.skipped, 0);
        let bytes = std::fs::read(&out).expect("read the written abc");
        assert_eq!(bytes, emission.bytes);
        let file = AbcFile::parse(&bytes).expect("the written abc parses");
        assert_eq!(file.header.version, Version::V24);
        let names: Vec<String> = file
            .class_items()
            .expect("class items parse")
            .iter()
            .map(|class| class.name_str())
            .collect();
        assert!(
            names
                .iter()
                .any(|name| name == "L&entry/src/main/ets/pages/Index&;"),
            "the page record is written: {names:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A staged package source takes the package's record prefix and its own version -- the
    /// naming `abc_compile::write_files_info` gives the same file (`&calledhsp/pages/Index&1.0.0`)
    /// -- and the writer files the class item under that versioned descriptor.
    #[test]
    fn a_staged_package_source_carries_the_packages_record_prefix_and_version() {
        use crate::build::deps::npm::{Kind, Package};
        let root =
            std::env::temp_dir().join(format!("hvolt-program-package-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // A flat package: its sources sit at its own directory, so the record prefix is the
        // alias and the version comes from the declaration (`Package::staging_dir`).
        let dir = root.join("project/deps/calledhsp");
        let staged =
            root.join("staged/oh_modules/.ohpm/calledhsp@1.0.0/oh_modules/calledhsp/pages");
        std::fs::create_dir_all(&staged).expect("create the staged package tree");
        std::fs::write(staged.join("Index.ts"), "export class Index {}\n")
            .expect("stage the package page");
        let package = Package {
            name: "calledhsp".into(),
            alias: "calledhsp".into(),
            dir: dir.clone(),
            version: "1.0.0".into(),
            source_root: dir,
            entry: "Index".into(),
            declared: None,
            kind: Kind::Arkts,
        };
        let packages = vec![package];
        let staged_modules: Vec<String> = Vec::new();
        let scope = Scope {
            name: "entry",
            count: 2,
            staged_modules: &staged_modules,
            modules: &[],
            packages: &packages,
        };
        let files = staged_files_in(
            &root.join("staged"),
            "entry",
            Some(&scope),
            &Default::default(),
        );
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].record, "calledhsp/pages/Index&1.0.0");
        let emission =
            emit_sources(&files, product_bc_version(), false).expect("the package program writes");
        let names: Vec<String> = AbcFile::parse(&emission.bytes)
            .expect("the written abc parses")
            .class_items()
            .expect("class items parse")
            .iter()
            .map(|class| class.name_str())
            .collect();
        assert!(
            names
                .iter()
                .any(|name| name == "L&calledhsp/pages/Index&1.0.0;"),
            "the versioned record descriptor is written: {names:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// A staged path that exists only in the direct map (a synthesized module) is part of the
/// program: the writer lowers it from the nodes, never from a text file that does not exist.
#[cfg(test)]
mod direct_only_tests {
    use super::*;

    #[test]
    fn a_direct_only_staged_file_reaches_the_program() {
        let root = std::env::temp_dir().join(format!("hvolt-direct-only-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the staged root");
        // The generated module has no file on disk; only the nodes and the debug column exist.
        let path = root.join("entry/build/default/generated/r/default/ResourceTable.ts");
        let mut direct = std::collections::BTreeMap::new();
        direct.insert(
            path,
            DirectFile {
                aim: crate::build::lower::staged_text::lower("export {};\n")
                    .expect("the empty export lowers"),
                text: Some("export {};\n".to_string()),
                span_map: None,
            },
        );
        let out = root.join("entry/ets/modules.abc");
        std::fs::create_dir_all(out.parent().unwrap()).expect("create the output dir");
        let scope = Scope {
            name: "entry",
            count: 1,
            staged_modules: &[],
            modules: &[],
            packages: &[],
        };
        let version = Version(crate::support::config::bc_version_for_api(26, "beta1"));
        let emission = emit_package_with(&root, &scope, &out, version, true, &direct)
            .expect("the direct module writes");
        assert_eq!(emission.records, 1);
        assert_eq!(emission.skipped, 0);
        let file = AbcFile::parse(&emission.bytes).expect("the written abc parses");
        let names: Vec<String> = file
            .class_items()
            .expect("class items parse")
            .iter()
            .map(|class| class.name_str())
            .collect();
        assert!(
            names.iter().any(|name| name.contains("ResourceTable")),
            "the synthesized record is in the package's program: {names:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
