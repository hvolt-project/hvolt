//! abc_merge: the multi-input merge `merge_abc` performs, in process.
//!
//! Upstream basis (`arkcompiler/ets_frontend/merge_abc`, the tool the SDK ships beside
//! `es2abc`; source read at `~/work/arkcompiler-ets-frontend/merge_abc/src`):
//!
//! * `options.cpp` -- five options: `--help`, `--input` (a path, or a text file of paths when it
//!   starts with `@`), `--suffix` (default `protoBin`), `--output` (default `modules.abc`) and
//!   `--outputFilePath` (default: the executable's directory). No `--input` is a usage error.
//! * `mergeProgram.cpp::CollectProtoFiles` -- the input list: an `@`-prefixed input is a text
//!   file whose lines are paths (each line's leading whitespace and trailing `\r` removed,
//!   empty lines skipped); a regular file joins only when its suffix matches; a directory is
//!   walked recursively and every matching entry joins; anything else is
//!   `The input path: <p> must be either a regular file or directory.`, and a path that does
//!   not resolve is `Failed to open: <p>`.
//! * `main.cpp` -- one `pandasm::Program` per input, then
//!   `AsmEmitter::EmitPrograms(outputPath, programs, true)`: **one** item container for every
//!   program. The merge is the container's own multi-program creation pass, not a
//!   post-processing pass over a written file.
//!
//! hvolt's writer already models that container (`aim::backend::abc::writer::write_program`
//! takes the whole program at once, and `ItemContainer::build` hands out the entity ids in
//! creation order), and the whole-module lowering builds one program per package. This module
//! is the half that was missing before it: the units stay **separate** until the merge, so
//!
//! * a record two inputs both claim is a finding instead of a silent last-writer-wins,
//! * the merge order is the collected input order, which here means **sorted and de-duplicated**
//!   -- `readdir` order is not a contract, and the same input set must produce the same bytes,
//! * the merged artifact is read back and checked before it reaches a caller ([`verify`]):
//!   header/index/alignment invariants, the checksum, and the record set the merge intended.
//!
//! Inputs that a unit's own carrier tables disagree on (`source_lang`, `source_file`, source
//! text, span map) are findings too: one record is one entity in the merged file, so two inputs
//! cannot describe it two ways.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::aim::backend::abc::header::Version;
use crate::aim::backend::abc::reader::AbcFile;
use crate::aim::backend::abc::writer::{write_program, FieldValue, SkeletonProgram};

// 产品链未接：`merge_abc` 的命令行面（`--input` 的 @list/目录收集，以及这两个默认值，源
// `options.cpp`）尚无产品调用者——产品的 in-process 路线由 `cli/build.rs::staged_units` 直接
// 构造 `MergeUnit`，既不走 `protoBin` 后缀筛选也不用 `modules.abc` 默认名。这组入口只为
// `merge_abc` 的命令行面保留，当前由本模块用例覆盖；接上调用者后删掉这些 allow。
/// The suffix `merge_abc` looks for by default (`options.h`: `protoBinSuffix_ {"protoBin"}`).
#[allow(dead_code)] // 见上：merge_abc 命令行默认值未接产品链
pub(crate) const DEFAULT_SUFFIX: &str = "protoBin";
/// The output name `merge_abc` uses by default (`options.h`: `outputFileName_ {"modules.abc"}`).
#[allow(dead_code)] // 见上：merge_abc 命令行默认值未接产品链
pub(crate) const DEFAULT_OUTPUT: &str = "modules.abc";

/// One input of the merge: a program a compile unit produced, and where it came from.
pub(crate) struct MergeUnit {
    /// The path the unit was compiled from or staged at, for a finding to name.
    pub(crate) source: String,
    /// The unit's own program, before the merge.
    pub(crate) program: SkeletonProgram,
}

/// Why a merge refused its inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MergeIssueKind {
    /// No input at all: `AsmEmitter::EmitPrograms` with an empty list writes nothing.
    NoUnits,
    /// A unit that carries no class: nothing of it would reach the file.
    EmptyUnit,
    /// Two units claim one record descriptor.
    DuplicateRecord,
    /// Two units give one record different carrier values.
    CarrierConflict,
    /// Two units were compiled at different bytecode generations.
    VersionMismatch,
}

impl MergeIssueKind {
    /// The short name a diagnostic line uses.
    pub(crate) fn text(self) -> &'static str {
        match self {
            MergeIssueKind::NoUnits => "no inputs",
            MergeIssueKind::EmptyUnit => "empty input",
            MergeIssueKind::DuplicateRecord => "duplicate record",
            MergeIssueKind::CarrierConflict => "carrier conflict",
            MergeIssueKind::VersionMismatch => "version mismatch",
        }
    }
}

/// One reason the merge refused its inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MergeIssue {
    pub(crate) kind: MergeIssueKind,
    /// The record the finding is about, when it is about one.
    pub(crate) record: Option<String>,
    /// The inputs the finding names, in the order they were merged.
    pub(crate) sources: Vec<String>,
    /// One sentence a reader can act on.
    pub(crate) detail: String,
}

/// What one successful merge produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergeReport {
    /// Class items the merged file carries (the merge-level records included).
    pub(crate) records: usize,
    /// Inputs that contributed to it.
    pub(crate) units: usize,
    /// The merged file's size.
    pub(crate) bytes: usize,
    /// The bytecode generation the header carries.
    pub(crate) version: Version,
    /// Where the file was written.
    pub(crate) path: PathBuf,
}

/// The inputs one `--input` argument names, in the order the merge will take them.
///
/// `input` is `merge_abc`'s own argument: a path, or a text file of paths when it starts with
/// `@`. The answer is sorted and de-duplicated, which is the one place this collector differs
/// from the reference: `CollectProtoFiles` appends in `readdir`/list order, which no filesystem
/// guarantees, and the merge order decides the item-creation order -- so an implementation that
/// kept that order could not promise the same input set writes the same file. The *set* is the
/// reference's.
#[allow(dead_code)] // 见文件头：merge_abc 的 --input 收集未接产品链，仅本模块用例覆盖
pub(crate) fn collect_inputs(input: &str, suffix: &str) -> Result<Vec<PathBuf>, String> {
    if input.is_empty() {
        return Err("merge_abc: `--input` names no path".to_string());
    }
    let (target, is_list) = match input.strip_prefix('@') {
        Some(rest) => (rest, true),
        None => (input, false),
    };
    if target.is_empty() {
        return Err(format!("merge_abc: input `{input}` names no path"));
    }
    let mut files = Vec::new();
    if is_list {
        for line in read_list(Path::new(target))? {
            append_path(&PathBuf::from(line), suffix, &mut files)?;
        }
    } else {
        append_path(Path::new(target), suffix, &mut files)?;
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// One line-declared path list (`@list`) with the reference's line handling.
#[allow(dead_code)] // 见上：collect_inputs 的私有步骤，同样未接产品链
fn read_list(path: &Path) -> Result<Vec<String>, String> {
    let absolute = absolute(path)?;
    let text = std::fs::read_to_string(&absolute)
        .map_err(|error| format!("Failed to open: {}: {error}", absolute.display()))?;
    Ok(text
        .lines()
        .map(|line| line.trim_start().trim_end_matches('\r'))
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// Add one `--input` path: a regular file with the suffix, or a directory walked recursively.
#[allow(dead_code)] // 见上：collect_inputs 的私有步骤，同样未接产品链
fn append_path(path: &Path, suffix: &str, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let absolute = absolute(path)?;
    let metadata = std::fs::metadata(&absolute)
        .map_err(|error| format!("Failed to open: {}: {error}", absolute.display()))?;
    if metadata.is_file() {
        if has_suffix(&absolute, suffix) {
            out.push(absolute);
        }
        return Ok(());
    }
    if metadata.is_dir() {
        return enumerate(&absolute, suffix, out);
    }
    Err(format!(
        "The input path: {} must be either a regular file or directory.",
        absolute.display()
    ))
}

/// Walk one directory: subdirectories first in name order, then their matches.
#[allow(dead_code)] // 见上：collect_inputs 的私有步骤，同样未接产品链
fn enumerate(dir: &Path, suffix: &str, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("Failed to open: {}: {error}", dir.display()))?;
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    // `readdir` order is the filesystem's, not a contract: sorting here is what makes a
    // directory input deterministic before the final sort of the whole list.
    children.sort();
    for child in children {
        let Ok(metadata) = std::fs::metadata(&child) else {
            continue;
        };
        if metadata.is_dir() {
            enumerate(&child, suffix, out)?;
        } else if metadata.is_file() && has_suffix(&child, suffix) {
            out.push(child);
        }
    }
    Ok(())
}

/// The reference's suffix test: everything after the file name's **last** `.`, compared whole.
///
/// A name with no `.` is its own "suffix" (`fileName.substr(fileName.find_last_of(".") + 1)`
/// is the whole name when `find_last_of` fails), so a file literally named `protoBin` matches
/// the default suffix the same way it does upstream.
#[allow(dead_code)] // 见上：collect_inputs 的私有步骤，同样未接产品链
fn has_suffix(path: &Path, suffix: &str) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let after = name.rfind('.').map_or(name, |at| &name[at + 1..]);
    after == suffix
}

/// `GetAbsolutePath`: the path resolved against the working directory, failing when it does not
/// resolve. `canonicalize` also resolves symlinks, which only keeps a directory walk from
/// visiting one real file twice.
#[allow(dead_code)] // 见上：collect_inputs 的私有步骤，同样未接产品链
fn absolute(path: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(path).map_err(|_| format!("Failed to open: {}", path.display()))
}

/// Merge the units into the one program the writer emits.
///
/// The units are taken in the order given: that order is the item-creation order, which is what
/// decides every entity id in the file, so a caller that wants determinism sorts its inputs
/// ([`collect_inputs`] does).
pub(crate) fn merge(units: Vec<MergeUnit>) -> Result<SkeletonProgram, Vec<MergeIssue>> {
    let mut issues = Vec::new();
    let mut merged = SkeletonProgram::new();
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    let mut version: Option<Version> = None;
    let mut contributing = 0usize;
    for unit in units {
        let source = unit.source.clone();
        if unit.program.classes.is_empty() {
            issues.push(MergeIssue {
                kind: MergeIssueKind::EmptyUnit,
                record: None,
                sources: vec![source],
                detail: "the input carries no class, so nothing of it would reach the file"
                    .to_string(),
            });
            continue;
        }
        match version {
            None => version = Some(unit.program.version),
            Some(expected) if expected != unit.program.version => issues.push(MergeIssue {
                kind: MergeIssueKind::VersionMismatch,
                record: None,
                sources: vec![source.clone()],
                detail: format!(
                    "compiled at {expected:?} while this input is {:?}",
                    unit.program.version
                ),
            }),
            Some(_) => {}
        }
        for class in &unit.program.classes {
            if let Some(previous) = owners.insert(class.name.clone(), source.clone()) {
                issues.push(MergeIssue {
                    kind: MergeIssueKind::DuplicateRecord,
                    record: Some(class.name.clone()),
                    sources: vec![previous, source.clone()],
                    detail: "two inputs declare this record; one merged file cannot hold both"
                        .to_string(),
                });
            }
        }
        absorb_unit(&mut merged, unit.program, &source, &mut issues);
        contributing += 1;
    }
    if contributing == 0 && issues.is_empty() {
        issues.push(MergeIssue {
            kind: MergeIssueKind::NoUnits,
            record: None,
            sources: Vec::new(),
            detail: "an empty merge writes no file".to_string(),
        });
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    if let Some(version) = version {
        merged.version = version;
    }
    Ok(merged)
}

/// Append one unit's program to `merged`, re-basing everything that indexes into it.
fn absorb_unit(
    merged: &mut SkeletonProgram,
    mut unit: SkeletonProgram,
    source: &str,
    issues: &mut Vec<MergeIssue>,
) {
    let class_base = merged.classes.len();
    let literal_base = merged.literals.len();
    let ordinal_base = merged
        .units
        .iter()
        .map(|unit| unit.program_ordinal + 1)
        .max()
        .unwrap_or(0);

    // A class and each of its fields address the literal arrays they own by index into the
    // program's `literals`, so appending the unit's literals is not enough: every index has to
    // move with them, or the record would read another record's `scopeNames` / module record.
    for class in &mut unit.classes {
        for index in &mut class.literals {
            *index += literal_base;
        }
        for field in &mut class.fields {
            if let Some(FieldValue::LiteralArray(index)) = &mut field.value {
                *index += literal_base;
            }
        }
    }
    merged.classes.append(&mut unit.classes);
    merged.literals.append(&mut unit.literals);
    for buffer in unit.class_buffers.drain(..) {
        merged.class_buffers.push(buffer + literal_base);
    }
    for mut unit in unit.units.drain(..) {
        for index in &mut unit.classes {
            *index += class_base;
        }
        for index in &mut unit.literals {
            *index += literal_base;
        }
        unit.program_ordinal += ordinal_base;
        for event in &mut unit.string_events {
            event.program += ordinal_base;
        }
        for event in &mut unit.literal_events {
            event.program_ordinal += ordinal_base;
        }
        merged.units.push(unit);
    }
    merged.foreign_classes.append(&mut unit.foreign_classes);
    merged.foreign_methods.append(&mut unit.foreign_methods);
    merged
        .referenced_methods
        .append(&mut unit.referenced_methods);
    merged.emit_module_records |= unit.emit_module_records;

    // One record is one entity in the merged file, so two inputs may not describe it two ways.
    for (record, lang) in std::mem::take(&mut unit.source_langs) {
        if let Some(previous) = merged.source_langs.insert(record.clone(), lang) {
            if previous != lang {
                issues.push(carrier_conflict(
                    source,
                    &record,
                    "source_lang",
                    &format!("{previous}/{lang}"),
                ));
            }
        }
    }
    for (record, file) in std::mem::take(&mut unit.source_files) {
        if let Some(previous) = merged.source_files.insert(record.clone(), file.clone()) {
            if previous != file {
                issues.push(carrier_conflict(
                    source,
                    &record,
                    "source_file",
                    &format!("{previous:?}/{file:?}"),
                ));
            }
        }
    }
    for (record, text) in std::mem::take(&mut unit.source_texts) {
        if let Some(previous) = merged.source_texts.insert(record.clone(), text.clone()) {
            if previous != text {
                issues.push(carrier_conflict(
                    source,
                    &record,
                    "source_text",
                    "(differing text)",
                ));
            }
        }
    }
    for (record, map) in std::mem::take(&mut unit.span_maps) {
        if let Some(previous) = merged.span_maps.insert(record.clone(), map.clone()) {
            if previous != map {
                issues.push(carrier_conflict(
                    source,
                    &record,
                    "span_map",
                    "(differing spans)",
                ));
            }
        }
    }
}

/// One carrier disagreement between two units that name the same record.
fn carrier_conflict(source: &str, record: &str, carrier: &str, values: &str) -> MergeIssue {
    MergeIssue {
        kind: MergeIssueKind::CarrierConflict,
        record: Some(record.to_string()),
        sources: vec![source.to_string()],
        detail: format!("the `{carrier}` of this record disagrees with an earlier input: {values}"),
    }
}

/// Merge, write, and check the written file before answering it.
///
/// `version` overrides the generation the units carry (the build's bc version); `None` keeps the
/// units' own. The flags the writer applies for a product abc are set here: the merge-level
/// records (`emit_module_records`) belong to the whole file, not to one input.
pub(crate) fn write(
    units: Vec<MergeUnit>,
    version: Option<Version>,
    out: &Path,
) -> Result<MergeReport, String> {
    let mut program = merge(units).map_err(|issues| render(&issues))?;
    if let Some(version) = version {
        program.version = version;
    }
    program.emit_module_records = true;
    let bytes = write_program(&program).map_err(|error| format!("aim2abc merge: {error}"))?;
    verify(&bytes, &program).map_err(|problems| render_problems(&problems))?;
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("create {}: {error}", parent.display()))?;
        }
    }
    std::fs::write(out, &bytes).map_err(|error| format!("write {}: {error}", out.display()))?;
    Ok(MergeReport {
        records: program.classes.len(),
        units: program.units.len(),
        bytes: bytes.len(),
        version: program.version,
        path: out.to_path_buf(),
    })
}

/// Read the merged artifact back and check it: the file's own invariants, its checksum, and the
/// record set the merge intended.
///
/// This is the "合并后校验" half of the capability: the writer's bytes are not trusted because
/// the writer produced them, they are trusted because the file parses, every structural
/// invariant holds, and the records a caller asked for are the records the file carries.
pub(crate) fn verify(bytes: &[u8], program: &SkeletonProgram) -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    let file = match AbcFile::parse(bytes) {
        Ok(file) => file,
        Err(error) => return Err(vec![format!("the merged file does not parse: {error}")]),
    };
    if !file.checksum_matches() {
        problems.push("the adler32 checksum does not match the file body".to_string());
    }
    if !file.index_section_off_ok() {
        problems.push("the index section offset does not match the file's layout".to_string());
    }
    if !file.alignment_ok() {
        problems
            .push("an item in the merged file is not aligned as the format requires".to_string());
    }
    if !file.class_index_sorted_by_name() {
        problems.push("the class index is not sorted by record name".to_string());
    }
    let invariants = file.verify();
    for failure in invariants.failures() {
        problems.push(failure);
    }
    match file.class_items() {
        Ok(items) => {
            let written: Vec<String> = items.iter().map(|item| item.name_str()).collect();
            let mut seen: BTreeSet<&str> = BTreeSet::new();
            for name in &written {
                if !seen.insert(name.as_str()) {
                    problems.push(format!("the merged file lists `{name}` twice"));
                }
            }
            for class in &program.classes {
                if !written.iter().any(|name| name == &class.name) {
                    problems.push(format!(
                        "the merged file does not carry the record `{}`",
                        class.name
                    ));
                }
            }
        }
        Err(error) => problems.push(format!(
            "the merged file's class table does not parse: {error}"
        )),
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// The console block for a refused merge.
pub(crate) fn render(issues: &[MergeIssue]) -> String {
    let mut out = format!("merge_abc: {} input problem(s):", issues.len());
    for issue in issues {
        out.push_str("\n  ");
        out.push_str(issue.kind.text());
        if let Some(record) = &issue.record {
            out.push_str(&format!(" `{record}`"));
        }
        for source in &issue.sources {
            out.push_str(&format!(" [{source}]"));
        }
        out.push_str(&format!(": {}", issue.detail));
    }
    out
}

/// The console block for a merged artifact that does not check out.
pub(crate) fn render_problems(problems: &[String]) -> String {
    let mut out = format!(
        "merge_abc: the merged file failed verification ({} finding(s)):",
        problems.len()
    );
    for problem in problems {
        out.push_str("\n  ");
        out.push_str(problem);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        collect_inputs, merge, render, verify, write, MergeIssueKind, MergeUnit, DEFAULT_SUFFIX,
    };
    use crate::aim::backend::abc::header::Version;
    use crate::aim::backend::abc::lower::ProgramLowering;
    use crate::aim::backend::abc::reader::AbcFile;
    use crate::aim::backend::abc::writer::{write_program, SOURCE_LANG_ARKTS};
    use crate::build::lower::program_emit::lower_staged_text;
    use std::path::{Path, PathBuf};

    /// The record descriptor of the two staged files every test uses.
    const INDEX: (&str, &str) = (
        "entry/src/main/ets/pages/Index",
        "export function page(): number { const one: number = 1; return one; }\n",
    );
    const HELPER: (&str, &str) = (
        "entry/src/main/ets/lib/helper",
        "export function helper(): number { const two: number = 2; return two; }\n",
    );

    /// One compile unit, lowered exactly the way the build lowers a staged file: its own
    /// `ProgramLowering`, so the unit's program is what one compile unit produces.
    fn unit(record: &str, text: &str) -> MergeUnit {
        let aim = lower_staged_text(text).unwrap_or_else(|| panic!("`{text}` lowers"));
        let mut lowering = ProgramLowering::new();
        lowering
            .push(&aim, record)
            .unwrap_or_else(|error| panic!("{record} lowers: {error}"));
        MergeUnit {
            source: format!("{record}.ts"),
            program: lowering.finish().program,
        }
    }

    /// The carriers the build'"'"'s `filesInfo` columns supply, on one unit'"'"'s records.
    fn with_carriers(mut unit: MergeUnit, text: &str) -> MergeUnit {
        for class in &unit.program.classes {
            unit.program
                .source_langs
                .insert(class.name.clone(), SOURCE_LANG_ARKTS);
            unit.program
                .source_files
                .insert(class.name.clone(), INDEX.0.to_string());
            unit.program
                .source_texts
                .insert(class.name.clone(), text.to_string());
        }
        unit
    }

    /// A scratch directory under the test binary'"'"'s own temp area.
    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hvolt-merge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// Write a file, creating its parent.
    fn touch(root: &Path, relative: &str, text: &str) -> PathBuf {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    /// The product'"'"'s generation (`24.0.0.0` at the API 26 floor).
    fn product_version() -> Version {
        Version(
            crate::support::config::bc_version_for_api(26, "beta1")
                .expect("the installed SDK answers the bytecode version"),
        )
    }

    /// Two compile units merge into one file that carries both records, and the merge is
    /// checked by reading the bytes back rather than by trusting the writer.
    #[test]
    fn two_units_merge_into_one_file_with_both_records() {
        let root = scratch("both");
        let units = vec![unit(INDEX.0, INDEX.1), unit(HELPER.0, HELPER.1)];
        let out = root.join("modules.abc");
        let report = write(units, Some(product_version()), &out).expect("two units merge");
        assert_eq!(report.version, product_version());
        assert!(report.bytes > 0, "{report:?}");
        assert_eq!(report.path, out);
        let bytes = std::fs::read(&out).expect("the merged file is written");
        assert_eq!(bytes.len(), report.bytes);
        let file = AbcFile::parse(&bytes).expect("the merged file parses");
        assert_eq!(file.header.version, product_version());
        let names: Vec<String> = file
            .class_items()
            .expect("class items parse")
            .iter()
            .map(|item| item.name_str())
            .collect();
        for record in [
            "L&entry/src/main/ets/pages/Index&;",
            "L&entry/src/main/ets/lib/helper&;",
        ] {
            assert!(
                names.iter().any(|name| name == record),
                "{record} in {names:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The merge of N units writes the bytes one program holding the same N files writes: the
    /// units are a decomposition of the same emission, not a second compiler route.
    #[test]
    fn the_merge_writes_what_one_program_writes() {
        let files = [INDEX, HELPER];
        let mut single = ProgramLowering::new();
        for (record, text) in files {
            let aim = lower_staged_text(text).expect("lowers");
            single.push(&aim, record).expect("one file lowers");
        }
        let mut one = single.finish().program;
        one.version = product_version();
        one.emit_module_records = true;
        for class in &one.classes {
            one.source_langs
                .insert(class.name.clone(), SOURCE_LANG_ARKTS);
            one.source_files
                .insert(class.name.clone(), INDEX.0.to_string());
            one.source_texts
                .insert(class.name.clone(), "text".to_string());
        }
        let whole = write_program(&one).expect("the whole program writes");
        let units = files
            .iter()
            .map(|(record, text)| with_carriers(unit(record, text), "text"))
            .collect();
        let mut merged = merge(units).expect("the units merge");
        merged.version = product_version();
        merged.emit_module_records = true;
        let merged_bytes = write_program(&merged).expect("the merged program writes");
        assert_eq!(whole.len(), merged_bytes.len(), "sizes agree");
        assert_eq!(
            whole, merged_bytes,
            "the merge reproduces the one-program bytes"
        );
    }

    /// The same units in the same order write the same bytes: the merge is deterministic, and
    /// the second write is byte-identical rather than merely equivalent.
    #[test]
    fn the_merge_is_deterministic() {
        let root = scratch("deterministic");
        let build = || vec![unit(INDEX.0, INDEX.1), unit(HELPER.0, HELPER.1)];
        let first = merge(build()).expect("first merge");
        let second = merge(build()).expect("second merge");
        assert_eq!(first, second, "the same units merge to the same program");
        let one = root.join("one.abc");
        let two = root.join("two.abc");
        write(build(), Some(product_version()), &one).expect("first write");
        write(build(), Some(product_version()), &two).expect("second write");
        let (one, two) = (std::fs::read(&one).unwrap(), std::fs::read(&two).unwrap());
        assert_eq!(one, two, "the same inputs write the same bytes");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Two inputs claiming one record is a finding that names both, not a merged file.
    #[test]
    fn a_duplicate_record_across_units_is_a_finding() {
        let units = vec![
            unit(INDEX.0, "export function a(): number { return 1; }\n"),
            unit(INDEX.0, "export function b(): number { return 2; }\n"),
        ];
        let issues = merge(units).expect_err("a duplicate record must fail the merge");
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].kind, MergeIssueKind::DuplicateRecord);
        assert_eq!(
            issues[0].record.as_deref(),
            Some("L&entry/src/main/ets/pages/Index&;")
        );
        assert_eq!(
            issues[0].sources,
            vec![
                "entry/src/main/ets/pages/Index.ts".to_string(),
                "entry/src/main/ets/pages/Index.ts".to_string()
            ]
        );
        let text = render(&issues);
        assert!(text.contains("duplicate record"), "{text}");
        assert!(text.contains("Index"), "{text}");
    }

    /// An input that carries no class is a finding: nothing of it would reach the file.
    ///
    /// A staged source always lowers to its record class, so this is the unit a caller hands
    /// over when an input produced nothing -- the state `AsmEmitter::EmitPrograms` would accept
    /// silently and a merged file would never mention.
    #[test]
    fn an_empty_unit_is_a_finding() {
        let issues = merge(vec![MergeUnit {
            source: "empty.protoBin".to_string(),
            program: crate::aim::backend::abc::writer::SkeletonProgram::new(),
        }])
        .expect_err("an empty unit must fail the merge");
        assert_eq!(issues[0].kind, MergeIssueKind::EmptyUnit);
        assert!(
            render(&issues).contains("empty input"),
            "{}",
            render(&issues)
        );
    }

    /// One record two inputs describe differently is reported twice: the record is a duplicate,
    /// and its carrier disagreement is why a merged file could not describe it faithfully.
    #[test]
    fn a_duplicate_record_reports_the_carrier_disagreement_too() {
        let first = with_carriers(unit(INDEX.0, INDEX.1), "one");
        let mut second = with_carriers(unit(INDEX.0, INDEX.1), "two");
        for class in &second.program.classes {
            second
                .program
                .source_files
                .insert(class.name.clone(), "src/main/ets/Other.ts".to_string());
        }
        let issues = merge(vec![first, second]).expect_err("one record, two descriptions");
        assert!(
            issues
                .iter()
                .any(|issue| issue.kind == MergeIssueKind::DuplicateRecord),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.kind == MergeIssueKind::CarrierConflict),
            "{issues:?}"
        );
    }

    /// The post-merge check reads the artifact: a corrupted byte fails it, and so does a record
    /// the merge intended but the file does not carry.
    #[test]
    fn verification_reads_the_merged_file_back() {
        let mut program = merge(vec![unit(INDEX.0, INDEX.1)]).expect("one unit merges");
        program.emit_module_records = true;
        let bytes = write_program(&program).expect("writes");
        verify(&bytes, &program).expect("a fresh merge verifies");
        // Flip a byte inside the item region: the checksum and the structural invariants notice.
        let mut corrupted = bytes.clone();
        let at = corrupted.len() / 2;
        corrupted[at] ^= 0xff;
        let problems = verify(&corrupted, &program).expect_err("a corrupted file must not verify");
        assert!(!problems.is_empty(), "a corrupted file reports why");
        // A record the file does not carry is reported by name.
        let mut missing = program.clone();
        let mut class = crate::aim::backend::abc::writer::SkeletonClass::new("LNotThere;");
        class.source_lang = Some(SOURCE_LANG_ARKTS);
        missing.push_class(class);
        let problems = verify(&bytes, &missing).expect_err("a missing record must be reported");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("LNotThere;")),
            "{problems:?}"
        );
    }

    /// The input collector is the reference'"'"'s: a directory walk by suffix, a list file, and the
    /// reference'"'"'s two error strings.
    #[test]
    fn the_input_collector_is_the_references() {
        let root = scratch("collect");
        touch(&root, "a.protoBin", "a");
        touch(&root, "b.protoBin", "b");
        touch(&root, "notes.txt", "not an input");
        touch(&root, "nested/c.protoBin", "c");
        touch(&root, "nested/deeper/d.protoBin", "d");
        let found = collect_inputs(&root.display().to_string(), DEFAULT_SUFFIX).expect("collects");
        let names: Vec<String> = found
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            ["a.protoBin", "b.protoBin", "c.protoBin", "d.protoBin"]
        );
        // Sorted and de-duplicated: an input naming the same file twice contributes it once.
        let list = touch(
            &root,
            "list.txt",
            &format!(
                "  {}\r\n\n{}\n{}\n",
                root.join("a.protoBin").display(),
                root.join("nested").display(),
                root.join("a.protoBin").display()
            ),
        );
        let found = collect_inputs(&format!("@{}", list.display()), DEFAULT_SUFFIX).expect("list");
        // Three distinct inputs: `a.protoBin` (named twice in the list), `nested/c.protoBin`
        // and `nested/deeper/d.protoBin`.
        assert_eq!(found.len(), 3, "{found:?}");
        // A list over a plain file that does not carry the suffix contributes nothing.
        let list = touch(
            &root,
            "wrong.txt",
            &format!("{}\n", root.join("notes.txt").display()),
        );
        assert!(
            collect_inputs(&format!("@{}", list.display()), DEFAULT_SUFFIX)
                .expect("list")
                .is_empty()
        );
        // The reference'"'"'s two errors.
        let missing = format!("{}", root.join("absent").display());
        assert_eq!(
            collect_inputs(&missing, DEFAULT_SUFFIX).unwrap_err(),
            format!("Failed to open: {missing}")
        );
        assert_eq!(
            collect_inputs("", DEFAULT_SUFFIX).unwrap_err(),
            "merge_abc: `--input` names no path"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file named exactly like the suffix is an input, as it is upstream
    /// (`find_last_of(".")` failing leaves the whole name to compare).
    #[test]
    fn a_file_named_like_the_suffix_is_an_input() {
        let root = scratch("suffix");
        touch(&root, "protoBin", "x");
        let found = collect_inputs(&root.display().to_string(), DEFAULT_SUFFIX).expect("collects");
        assert_eq!(found.len(), 1, "{found:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
