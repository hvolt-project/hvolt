// process stage: `gen_abc_plugin.js` — the es2abc merge input.
//
// The reference records one `ModuleInfo` per source file and feeds `filesInfo.txt` /
// `npmEntries.txt` to the es2abc merge. hvolt builds the same table here and
// `crate::build::compile::abc_compile` renders it with [`render_files_info`].
//
// The row shape is the live fast-build **module mode** one
// (`lib/fast_build/ark_compiler/module/module_mode.js::generateCompileFilesInfo`):
//
// ```text
// <cacheFilePath>;<recordName>;<commonjs|esm>;<sourceFile>;<packageName>;<shared>;<originSourceLang>
// ```
//
// Seven columns; column 4 is a *single* path (`ModuleInfo.sourceFile`: the file with
// `projectRootPath + path.sep` stripped). `lib/gen_abc_plugin.js`'s
// `<path>;null_recordName;script;<source>;<abc>` is the *bundle* mode row of the webpack chain
// and is not what a per-module merge writes.
#![allow(dead_code)] // `AbcEnv` and `EntryInfo` carry the reference's shapes; the merge reads them

/// Column 3 of a `filesInfo.txt` row: how es2abc links the module
/// (`e.isCommonJs ? _ark_define.COMMONJS : _ark_define.ESM`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ModuleKind {
    /// `esm`: an ArkTS/ESM source — every staged `.ets`/`.ts` hvolt produces.
    Esm,
    /// `commonjs`: a source the pre-pass left as CommonJS (a `.cjs`-style package file).
    CommonJs,
}

impl ModuleKind {
    /// The spelling the reference writes.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ModuleKind::Esm => "esm",
            ModuleKind::CommonJs => "commonjs",
        }
    }
}

/// One row of `filesInfo.txt`.
pub(crate) struct ModuleInfo {
    /// Column 1 (`cacheFilePath`): the compiled file the merge reads.
    pub(crate) cache_file_path: std::path::PathBuf,
    /// Column 2 (`recordName`): the record name inside `modules.abc`.
    pub(crate) record_name: String,
    /// Column 3 (`commonjs` | `esm`).
    pub(crate) kind: ModuleKind,
    /// Column 4 (`sourceFile`): the *one* source path the record names — the file with
    /// `projectRootPath + path.sep` stripped, i.e. package-relative. A single path, not a
    /// composite: the reference has no column that carries a carrier/package/version triple.
    pub(crate) source_file: String,
    /// Column 5 (`packageName`): the package the file belongs to.
    pub(crate) package_name: String,
    /// Column 6 (`shared`): `sharedModuleSet.has(filePath)` — the source declared
    /// `"use shared"`.
    pub(crate) shared: bool,
    /// Column 7 (`originSourceLang`): the language the source was written in.
    pub(crate) origin_source_lang: String,
}

/// One `--npm-module-entry-list` entry: a virtual module name and the native stub it maps to.
pub(crate) struct EntryInfo {
    pub(crate) module_name: String,
    pub(crate) entry_name: String,
}

/// `initAbcEnv(...)`: the input root, the output `modules.abc`, and the es2abc binary.
pub(crate) struct AbcEnv<'a> {
    pub(crate) ts_root: &'a std::path::Path,
    pub(crate) output: &'a std::path::Path,
    pub(crate) es2abc: &'a std::path::Path,
}

/// `initAbcEnv`: the environment one merge runs in.
pub(crate) fn init_abc_env<'a>(
    ts_root: &'a std::path::Path,
    output: &'a std::path::Path,
    es2abc: &'a std::path::Path,
) -> AbcEnv<'a> {
    AbcEnv {
        ts_root,
        output,
        es2abc,
    }
}

/// The `filesInfo.txt` text for one merge: one row per record, in the order given.
///
/// Seven `;`-separated columns per row, every row ending in a newline
/// (`module_mode.js::generateCompileFilesInfo`); `fixtures/*/golden/modules.abc` are the merged
/// outputs this table produces.
pub(crate) fn render_files_info(records: &[ModuleInfo]) -> String {
    let mut text = String::new();
    for record in records {
        text.push_str(&format!(
            "{};{};{};{};{};{};{}\n",
            record.cache_file_path.display(),
            record.record_name,
            record.kind.as_str(),
            record.source_file,
            record.package_name,
            record.shared,
            record.origin_source_lang
        ));
    }
    text
}

/// A prebuilt-abc row: a byte-code HAR (or a customized HAR's base package) merged as an input.
///
/// The reference writes the abc path, three empty columns, the package it answers for, and one
/// trailing empty column — `s += t + \`;;;;${e};\n\`` in `generateCompileFilesInfo`, with `t`
/// the `toUnixPath`'d `abcPath` and `e` the package name. That is five separators and six
/// columns, so the line reads `<abc>;;;;<package>;` and ends in a newline.
pub(crate) fn render_abc_input_line(abc_path: &std::path::Path, package: &str) -> String {
    format!("{};;;;{};\n", abc_path.display(), package)
}
