//! Reconciling the writer against the real `.abc` corpus.
//!
//! The spec's baseline is "116/116": every sample's stored checksum equals the
//! recomputation and the four §4.6 identities hold. This module reproduces that baseline
//! and widens it: for every sample it also replays the whole header region through
//! *this* writer and demands the bytes come back identical, and it re-encodes every
//! field/method name string and demands the bytes come back identical.
//!
//! The corpus is not in the repository (it is build output), so the test is driven by
//! `ABC_SAMPLES`, a colon-separated list of directories to scan for `*.abc`. Without it
//! the test reports that it skipped, so `cargo test --lib` stays self-contained.
//!
//! ```sh
//! ABC_SAMPLES="$PWD/fixtures:$PWD/examples" cargo test --lib aim::backend::abc -- --nocapture
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::reader::AbcFile;

/// Directories named by `ABC_SAMPLES`, or empty when the variable is unset.
pub(crate) fn corpus_roots() -> Vec<PathBuf> {
    std::env::var("ABC_SAMPLES")
        .ok()
        .map(|value| {
            value
                .split(':')
                .filter(|part| !part.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Collect every `*.abc` under `dir` without following symbolic links.
///
/// Some fixture trees contain a symlink pointing back at an ancestor
/// (`fixtures/<case>/project/project -> .`); following it would both duplicate samples and
/// never terminate, so the entry's own file type is what decides.
fn collect_abc(dir: &Path, out: &mut Vec<PathBuf>) {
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
            collect_abc(&path, out);
        } else if path.extension().is_some_and(|e| e == "abc") {
            out.push(path);
        }
    }
}

/// One reconcilation run.
#[derive(Default, Debug)]
pub(crate) struct CorpusReport {
    pub(crate) total: usize,
    pub(crate) matched: usize,
    pub(crate) unreadable: Vec<(PathBuf, String)>,
    pub(crate) mismatched: Vec<(PathBuf, Vec<String>)>,
    pub(crate) versions: BTreeMap<String, usize>,
    /// How many samples each check accepted.
    pub(crate) check_passes: BTreeMap<&'static str, usize>,
    /// How many samples each check rejected.
    pub(crate) check_failures: BTreeMap<&'static str, usize>,
    /// Per-file detail, only when `ABC_DUMP` is set.
    pub(crate) dump: bool,
    pub(crate) classes: usize,
    pub(crate) strings: usize,
    pub(crate) fields: usize,
    pub(crate) methods: usize,
    /// Stage-2 readings: method bodies and what is inside them.
    pub(crate) code_items: usize,
    pub(crate) instructions: usize,
    pub(crate) try_blocks: usize,
    pub(crate) jumps: usize,
    pub(crate) jumps_on_boundary: usize,
    pub(crate) opcodes: [u64; 6],
}

impl CorpusReport {
    /// Fold one file into the report.
    pub(crate) fn add(&mut self, path: PathBuf) {
        self.total += 1;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.unreadable.push((path, e.to_string()));
                return;
            }
        };
        let file = match AbcFile::parse(&bytes) {
            Ok(file) => file,
            Err(e) => {
                self.unreadable.push((path, e.to_string()));
                return;
            }
        };
        let version = format!(
            "{}.{}.{}.{}",
            file.header.version.0[0],
            file.header.version.0[1],
            file.header.version.0[2],
            file.header.version.0[3]
        );
        *self.versions.entry(version).or_default() += 1;
        let inv = file.verify();
        for (name, ok) in inv.checks() {
            let bucket = if ok {
                &mut self.check_passes
            } else {
                &mut self.check_failures
            };
            *bucket.entry(name).or_default() += 1;
        }
        if self.dump {
            let stored = file.header.checksum;
            let recalculated = super::checksum::file_checksum(&bytes);
            println!(
                "DUMP {} size={} ver={}.{}.{}.{} stored=0x{:08X} calc=0x{:08X} start=0x{:X} \
                 classes={} checks={}/{}",
                path.display(),
                bytes.len(),
                file.header.version.0[0],
                file.header.version.0[1],
                file.header.version.0[2],
                file.header.version.0[3],
                stored,
                recalculated,
                file.region.start_off,
                inv.classes,
                inv.pass_count(),
                inv.total_checks(),
            );
        }
        self.code_items += inv.code_items;
        self.instructions += inv.instructions;
        self.try_blocks += inv.try_blocks;
        self.jumps += inv.jumps;
        self.jumps_on_boundary += inv.jumps_on_boundary;
        for (word, bits) in self.opcodes.iter_mut().zip(inv.opcodes) {
            *word |= bits;
        }
        if inv.ok() {
            self.matched += 1;
            self.classes += inv.classes;
            self.strings += inv.strings;
            self.fields += inv.num_fields;
            self.methods += inv.num_methods;
        } else {
            self.mismatched.push((path, inv.failures()));
        }
    }

    /// Human-readable summary, printed by the test.
    pub(crate) fn summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "corpus: {} files, {} MATCH, {} MISMATCH, {} unreadable\n",
            self.total,
            self.matched,
            self.mismatched.len(),
            self.unreadable.len()
        ));
        out.push_str(&format!(
            "  matched content: classes={} strings={} fields={} methods={}\n",
            self.classes, self.strings, self.fields, self.methods
        ));
        out.push_str(&format!(
            "  code: items={} instructions={} try_blocks={} jumps={} on_boundary={} opcodes_used={}/332\n",
            self.code_items,
            self.instructions,
            self.try_blocks,
            self.jumps,
            self.jumps_on_boundary,
            self.opcodes.iter().map(|word| word.count_ones() as usize).sum::<usize>(),
        ));
        out.push_str("  versions: ");
        for (version, count) in &self.versions {
            out.push_str(&format!("{version}×{count} "));
        }
        out.push('\n');
        out.push_str(&format!("  checks (passed/{total}): ", total = self.total));
        for (name, count) in &self.check_passes {
            out.push_str(&format!("{name}={count} "));
        }
        out.push('\n');
        if !self.check_failures.is_empty() {
            out.push_str("  failed checks: ");
            for (name, count) in &self.check_failures {
                out.push_str(&format!("{name}={count} "));
            }
            out.push('\n');
        }
        for (path, failures) in self.mismatched.iter().take(20) {
            out.push_str(&format!("  MISMATCH {}: {failures:?}\n", path.display()));
        }
        for (path, why) in self.unreadable.iter().take(20) {
            out.push_str(&format!("  UNREADABLE {}: {why}\n", path.display()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_corpus_reconciles() {
        let roots = corpus_roots();
        if roots.is_empty() {
            eprintln!("ABC_SAMPLES is not set — writing a corpus report would measure nothing");
            return;
        }
        let mut paths = Vec::new();
        for root in &roots {
            collect_abc(root, &mut paths);
        }
        paths.sort();
        assert!(
            !paths.is_empty(),
            "ABC_SAMPLES pointed at no .abc files: {roots:?}"
        );

        let mut report = CorpusReport {
            dump: std::env::var("ABC_DUMP").is_ok(),
            ..CorpusReport::default()
        };
        for path in paths {
            report.add(path);
        }
        print!("{}", report.summary());
        assert!(
            report.unreadable.is_empty(),
            "unreadable samples: {:?}",
            report.unreadable
        );
        assert!(
            report.mismatched.is_empty(),
            "{} of {} samples did not reconcile",
            report.mismatched.len(),
            report.total
        );
        assert_eq!(report.matched, report.total);
    }

    #[test]
    fn a_written_skeleton_reconciles_under_the_same_checks() {
        use super::super::writer::{
            write_program, SkeletonClass, SkeletonField, SkeletonMethod, SkeletonProgram,
        };

        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        class.push_field(SkeletonField::new("message", 0x0E, 0));
        class.push_field(SkeletonField::new("count", 0x07, 0));
        class.push_method(SkeletonMethod::new("build", 1));
        let mut ability = SkeletonClass::new("L&entry/src/main/ets/EntryAbility&;");
        ability.push_method(SkeletonMethod::new("onCreate", 1));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        program.push_class(ability);

        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
        assert_eq!(inv.pass_count(), inv.total_checks());
        assert_eq!(inv.classes, 2);
        assert_eq!(inv.num_fields, 2);
        assert_eq!(inv.num_methods, 2);
        assert_eq!(inv.strings, 4);
        // The writer is expected to satisfy its own replay check at the byte level.
        assert_eq!(file.rewrite_header(), bytes);
    }

    #[test]
    fn a_written_program_with_method_bodies_reconciles_too() {
        use super::super::writer::{
            write_program, SkeletonClass, SkeletonCode, SkeletonMethod, SkeletonProgram,
        };

        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        class.push_method(
            SkeletonMethod::new("constructor", 1).with_code(SkeletonCode::new(
                6,
                4,
                vec![0x44, 0x60, 0x44, 0x71, 0x60, 0x00, 0x61, 0x05, 0x64],
            )),
        );
        class.push_method(SkeletonMethod::new("build", 1).with_code(SkeletonCode::new(
            2,
            1,
            vec![0x60, 0x00, 0x64],
        )));
        class.push_method(SkeletonMethod::new("abstract", 1));
        let mut ability = SkeletonClass::new("L&entry/src/main/ets/EntryAbility&;");
        ability.push_method(
            SkeletonMethod::new("onCreate", 1).with_code(SkeletonCode::new(1, 1, vec![0x65])),
        );
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        program.push_class(ability);

        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
        assert_eq!(inv.pass_count(), inv.total_checks());
        assert_eq!(inv.code_items, 3);
        assert_eq!(inv.instructions, 5 + 2 + 1);
        // mov, lda, sta, return, returnundefined.
        assert_eq!(inv.opcodes_used, 5);
        assert_eq!(file.code_items().unwrap().len(), 3);
        // Every body is reachable through a CODE tag on a real method item.
        let with_code = file
            .method_items()
            .unwrap()
            .into_iter()
            .filter(|method| method.has_code())
            .count();
        assert_eq!(with_code, 3);
        assert_eq!(file.rewrite_header(), bytes);
    }
}
