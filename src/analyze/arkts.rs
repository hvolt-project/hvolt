//! `hvolt analyze <file-or-dir> --lint`: hvolt's ArkTS (codelinter) rules over source files.
//!
//! The rules are the ones hvolt's build stage already implements, reached through the same entry
//! the build uses: `crate::build::stage::arkts_linter::lint_with_imports_typed` — 113 table rows
//! (`rules_table.rs`), of which the rows whose `Criterion` is `Kind` or `Syntax` are decided here
//! and the `Semantic` rows report through the typed arm's own judge. The numeric code is
//! `Rule::code()` (`10605008` for cook-book ref 8), the same `formatNumber()` the reference
//! prints.
//!
//! **The console line is the reference's own shape.** `hvolt analyze --lint` prints, per
//! diagnostic, exactly the canonical form the tree's oracle compares (`scripts/oracle/
//! diagnostics.py`'s `CANONICAL`):
//!
//! ```text
//! <severity> <code> <file>:<line>:<col> <message>
//! ```
//!
//! `severity` is `ERROR` or `WARN`; a `WARN` prints `-` for `code` because the reference's warning
//! lines carry no code (`fixtures/func-expression/golden/diagnostics.txt`); `line`/`column` print
//! `-` when the diagnostic names no position. That makes the text a drop-in operand for the same
//! sorted-set comparison the build log goes through, so `--lint` can be diffed against a
//! fixture's `golden/diagnostics.txt` without a second canonicalisation.
//!
//! `--lint --json` answers with the official codelinter JSON shape instead (ESLint's
//! `formatters/json.js`, which the installed `~/.hvolt/tools/codelinter` ships): one object per
//! file with `filePath`, `messages[]` (`ruleId`, `severity` 1/2, `message`, `line`, `column`),
//! `errorCount` and `warningCount`. Two fields are extensions, named in the report: `code` (the
//! numeric hvigor code; absent from the ESLint shape because ArkTS prints it in its own line) and
//! the top-level `schema`.
//!
//! What is **not** claimed: the build arm lints the loader's *parser view* (`struct` rewritten to
//! `class`, `build()` bodies masked); a standalone linter reads the file as written, exactly as
//! `codelinter` does. Rules that need module resolution beyond relative imports are the
//! `Semantic` rows, whose judge gets the same two per-file tables the build hands it
//! (`ets_assemble::imported_bases` + `DeclarationIndex::build`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::{input_error, input_value, sha256_hex, Input};
use crate::build::ets_assemble::imported_bases;
use crate::build::stage::arkts_linter::{lint_with_imports_typed, Diagnostic, Level};
use crate::build::stage::declaration_index::DeclarationIndex;
use crate::support::result::Error;

/// The payload version the JSON form carries in `data.schema`.
pub(crate) const SCHEMA: &str = "hvolt.analyze.lint/v1";

/// The largest source file this linter reads.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// The largest number of files one invocation lints.
const MAX_FILES: usize = 4096;
/// Directories the official `code-linter.json5` ignores, plus the build's own outputs.
const IGNORED_DIRS: [&str; 8] = [
    "node_modules",
    "oh_modules",
    "ohosTest",
    ".preview",
    ".git",
    ".hvigor",
    "build",
    "target",
];

/// One lint invocation: the official-shape payload plus the console text.
#[derive(Debug)]
pub(crate) struct Lint {
    pub(crate) text: String,
    pub(crate) data: Value,
    pub(crate) warnings: Vec<String>,
}

/// One diagnostic, in the shape both the console line and the JSON report read.
struct Finding {
    severity: &'static str,
    code: String,
    rule: &'static str,
    message: String,
    line: usize,
    column: usize,
}

/// Lint `path`: one `.ets`/`.ts` file, or a directory walked for them.
pub(crate) fn lint(path: &Path) -> Result<Lint, Error> {
    if path.is_file() {
        if !is_lintable(path) {
            return Err(input_error(format!(
                "`{}` is not an ArkTS source file: expected a `.ets` or `.ts` file",
                path.display()
            )));
        }
        return lint_files(path, vec![path.to_path_buf()]);
    }
    if !path.is_dir() {
        return Err(input_error(format!("`{}` does not exist", path.display())));
    }
    let mut files = Vec::new();
    let mut seen = 0usize;
    collect(path, &mut files, &mut seen)?;
    files.sort();
    if files.is_empty() {
        return Err(input_error(format!(
            "`{}` holds no `.ets`/`.ts` file to lint",
            path.display()
        )));
    }
    lint_files(path, files)
}

fn is_lintable(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            let extension = extension.to_string_lossy().to_ascii_lowercase();
            extension == "ets" || extension == "ts"
        })
        .unwrap_or(false)
}

/// Collect the lintable files under `dir`, mirroring `code-linter.json5`'s ignore list.
fn collect(dir: &Path, out: &mut Vec<PathBuf>, seen: &mut usize) -> Result<(), Error> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", dir.display())))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();
    for entry in entries {
        if *seen >= MAX_FILES {
            return Ok(());
        }
        let name = entry
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if entry.is_dir() {
            if IGNORED_DIRS.iter().any(|ignored| *ignored == name) {
                continue;
            }
            collect(&entry, out, seen)?;
        } else if is_lintable(&entry) {
            *seen += 1;
            out.push(entry);
        }
    }
    Ok(())
}

fn lint_files(root: &Path, files: Vec<PathBuf>) -> Result<Lint, Error> {
    let mut warnings = Vec::new();
    let mut sources: Vec<(String, PathBuf, String)> = Vec::with_capacity(files.len());
    for path in files {
        let bytes = std::fs::read(&path)
            .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            warnings.push(format!(
                "`{}` is {} bytes, above the {MAX_FILE_BYTES}-byte cap and not linted",
                path.display(),
                bytes.len()
            ));
            continue;
        }
        let source = String::from_utf8(bytes)
            .map_err(|error| input_error(format!("`{}` is not UTF-8: {error}", path.display())))?;
        sources.push((display_path(root, &path), path, source));
    }
    sources.sort_by(|left, right| left.0.cmp(&right.0));
    let total_bytes: u64 = sources
        .iter()
        .map(|(_, _, source)| source.len() as u64)
        .sum();
    let mut joined = String::with_capacity(total_bytes as usize + sources.len() * 2);
    for (display, _, source) in &sources {
        joined.push_str(display);
        joined.push('\0');
        joined.push_str(source);
        joined.push('\0');
    }
    let input = Input {
        path: root.to_path_buf(),
        bytes: total_bytes,
        sha256: sha256_hex(joined.as_bytes()),
        format: "arkts-lint".to_string(),
    };

    let mut text = String::new();
    let mut files_json: Vec<Value> = Vec::with_capacity(sources.len());
    let mut error_count = 0usize;
    let mut warning_count = 0usize;
    for (display, path, source) in &sources {
        let findings = lint_source(path, source);
        let file_errors = findings
            .iter()
            .filter(|finding| finding.severity == "ERROR")
            .count();
        let file_warnings = findings.len() - file_errors;
        error_count += file_errors;
        warning_count += file_warnings;
        let messages: Vec<Value> = findings
            .iter()
            .map(|finding| {
                json!({
                    "ruleId": finding.rule,
                    "severity": if finding.severity == "ERROR" { 2 } else { 1 },
                    "message": finding.message,
                    "line": finding.line,
                    "column": finding.column,
                    "code": finding.code,
                })
            })
            .collect();
        files_json.push(json!({
            "filePath": display,
            "messages": messages,
            "errorCount": file_errors,
            "warningCount": file_warnings,
        }));
        for finding in &findings {
            let line = if finding.line == 0 {
                String::from("-")
            } else {
                finding.line.to_string()
            };
            let column = if finding.column == 0 {
                String::from("-")
            } else {
                finding.column.to_string()
            };
            let code = if finding.severity == "WARN" {
                String::from("-")
            } else {
                finding.code.clone()
            };
            let _ = writeln!(
                text,
                "{} {} {}:{}:{} {}",
                finding.severity, code, display, line, column, finding.message
            );
        }
    }
    let file_count = files_json.len();
    let data = json!({
        "schema": SCHEMA,
        "input": input_value(&input),
        "files": files_json,
        "fileCount": file_count,
        "errorCount": error_count,
        "warningCount": warning_count,
        "warnings": warnings,
    });
    Ok(Lint {
        text,
        data,
        warnings,
    })
}

/// The diagnostics one file's source produces, sorted by position then code.
fn lint_source(path: &Path, source: &str) -> Vec<Finding> {
    let dir = path.parent();
    let bases = imported_bases(source, dir);
    let declarations = match dir {
        Some(dir) => DeclarationIndex::build(dir, source),
        None => DeclarationIndex::default(),
    };
    let mut findings: Vec<Finding> = lint_with_imports_typed(source, &bases, &declarations)
        .into_iter()
        .map(finding_of)
        .collect();
    findings.extend(source_rule_findings(source));
    findings.sort_by(|left, right| {
        (left.line, left.column, &left.code, left.rule).cmp(&(
            right.line,
            right.column,
            &right.code,
            right.rule,
        ))
    });
    findings.dedup_by(|left, right| {
        left.line == right.line
            && left.column == right.column
            && left.code == right.code
            && left.message == right.message
    });
    findings
}

/// The three table rows whose reference production site is a plain source-text decision but which
/// the build linter does not wire, plus the property-access half of `arkts-no-symbol`.
///
/// `typescript.js` produces these in four handlers:
///
/// * `handleStdlibAPICall` (`10605002`, ref 2): a call whose callee symbol is the global `Symbol`
///   (`escapedName` `Symbol`/`SymbolConstructor`, no parent symbol) is reported at the call node.
///   The typed linter only reads the `symbol` *type keyword*, so the call site is decided here.
/// * `handlePropertyAccessExpression` (`10605002`, ref 2): the same row at a property access whose
///   property symbol's parent is `Symbol`/`SymbolConstructor`. Without a symbol table this pass
///   decides the one shape a single file carries: `const x = Symbol(…); x.prop`.
/// * `handleImportDeclaration` (`10605143`, ref 143): an import declaration carrying
///   `assert { … }`/`with { … }` is reported at the clause keyword. The typed linter only handles
///   the dynamic `import("m", { assert: … })` form.
/// * `handleModuleDeclaration` (`10605128`, ref 128): a module declaration with a `declare`
///   modifier and without the `Namespace` flag — i.e. `declare global { … }` and
///   `declare module "…" { … }`, not `declare namespace N`/`declare module N` — is reported at the
///   declaration's start.
///
/// Everything whose reference verdict needs a type or a cross-module symbol stays out: those rows
/// are `Criterion::Semantic` (or the checker-channel `10605999`) and this pass never synthesises
/// them from a guess.
fn source_rule_findings(source: &str) -> Vec<Finding> {
    let tokens = tokenize(source);
    let symbols = symbol_bindings(&tokens);
    let mut findings = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Ident {
            continue;
        }
        match token.text {
            "Symbol" if is_symbol_call(&tokens, index) => {
                findings.push(rule_finding(source, 2, 1, token.start));
            }
            "declare" => {
                if let Some(start) = ambient_declaration(&tokens, index) {
                    findings.push(rule_finding(source, 128, 61, start));
                }
            }
            "import" => {
                if let Some(start) = import_assertion(&tokens, index) {
                    findings.push(rule_finding(source, 143, 73, start));
                }
            }
            _ => {}
        }
    }
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == TokenKind::Ident
            && symbols.contains(token.text)
            && tokens
                .get(index + 1)
                .is_some_and(|next| next.kind == TokenKind::Punct && next.text == ".")
        {
            findings.push(rule_finding(source, 2, 1, token.start));
        }
    }
    findings
}

/// One row of the table as a [`Finding`]: the code is `formatNumber(cook_book_ref)` and the
/// message/severity are the row's own fields, never a copy kept in this module.
fn rule_finding(source: &str, cook_book_ref: u16, fault_id: u8, offset: usize) -> Finding {
    let rule = crate::build::stage::arkts_linter::RULES
        .iter()
        .find(|rule| rule.cook_book_ref == cook_book_ref && rule.fault_id == fault_id)
        .expect("the source-rule rows are table rows");
    let position = crate::build::compile::ets_source_map::line_column(source, offset);
    Finding {
        severity: match rule.level {
            Level::Error => "ERROR",
            Level::Warning => "WARN",
        },
        code: crate::build::stage::arkts_linter::code_of(cook_book_ref),
        rule: rule.rule_name,
        message: rule.message.to_string(),
        line: position.line,
        column: position.column,
    }
}

/// `const|let|var NAME = Symbol(…)` bindings in one file: the base of the property-access half of
/// `10605002`.
fn symbol_bindings<'a>(tokens: &[Token<'a>]) -> std::collections::HashSet<&'a str> {
    let mut names = std::collections::HashSet::new();
    for index in 0..tokens.len() {
        let keyword = &tokens[index];
        if keyword.kind != TokenKind::Ident || !matches!(keyword.text, "const" | "let" | "var") {
            continue;
        }
        let (Some(name), Some(assign), Some(value)) = (
            tokens.get(index + 1),
            tokens.get(index + 2),
            tokens.get(index + 3),
        ) else {
            continue;
        };
        if name.kind != TokenKind::Ident
            || assign.kind != TokenKind::Punct
            || assign.text != "="
            || value.kind != TokenKind::Ident
            || value.text != "Symbol"
        {
            continue;
        }
        if is_symbol_call(tokens, index + 3) {
            names.insert(name.text);
        }
    }
    names
}

/// A global-`Symbol` call: the identifier is not a property name and the next token opens the
/// argument list. A locally shadowed or imported `Symbol` is not distinguished (the row's reference
/// verdict asks the symbol table); the corpus has no such shadow and the boundary is named in the
/// report rather than guessed around.
fn is_symbol_call(tokens: &[Token<'_>], index: usize) -> bool {
    let Some(token) = tokens.get(index) else {
        return false;
    };
    if token.kind != TokenKind::Ident || token.text != "Symbol" {
        return false;
    }
    if let Some(previous) = index.checked_sub(1).and_then(|at| tokens.get(at)) {
        if previous.kind == TokenKind::Punct && previous.text == "." {
            return false;
        }
        if previous.kind == TokenKind::Ident
            && matches!(
                previous.text,
                "new" | "function" | "class" | "interface" | "type" | "import" | "export"
            )
        {
            return false;
        }
    }
    tokens
        .get(index + 1)
        .is_some_and(|next| next.kind == TokenKind::Punct && next.text == "(")
}

/// `declare global { … }` / `declare module "…" { … }` — the two module declarations the reference
/// reports under `10605128`; an identifier-named `module` keeps the `Namespace` flag and is silent.
fn ambient_declaration(tokens: &[Token<'_>], index: usize) -> Option<usize> {
    let declare = tokens.get(index)?;
    let first = tokens.get(index + 1)?;
    if first.kind != TokenKind::Ident {
        return None;
    }
    match first.text {
        "global" => Some(declare.start),
        "module"
            if tokens
                .get(index + 2)
                .is_some_and(|name| name.kind == TokenKind::Str) =>
        {
            Some(declare.start)
        }
        _ => None,
    }
}

/// A static import with an `assert { … }` / `with { … }` clause: the clause keyword is the anchor
/// the reference prints. Dynamic `import(…)` and `import.meta` are left to the typed linter.
fn import_assertion(tokens: &[Token<'_>], index: usize) -> Option<usize> {
    let next = tokens.get(index + 1)?;
    if next.kind == TokenKind::Punct && matches!(next.text, "(" | ".") {
        return None;
    }
    let mut cursor = index + 1;
    loop {
        let token = tokens.get(cursor)?;
        if token.kind == TokenKind::Str {
            break;
        }
        if token.kind == TokenKind::Punct && matches!(token.text, ";" | "=" | "(" | ")") {
            return None;
        }
        cursor += 1;
    }
    let keyword = tokens.get(cursor + 1)?;
    if keyword.kind != TokenKind::Ident || !matches!(keyword.text, "assert" | "with") {
        return None;
    }
    tokens
        .get(cursor + 2)
        .is_some_and(|brace| brace.kind == TokenKind::Punct && brace.text == "{")
        .then_some(keyword.start)
}

/// One lexed token: enough of the source grammar to tell identifiers from strings, comments and
/// punctuation. Template literals are one opaque token (their `${…}` bodies are not scanned); that
/// boundary is named in the report.
struct Token<'a> {
    kind: TokenKind,
    text: &'a str,
    start: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Ident,
    Str,
    Template,
    Number,
    Punct,
}

fn tokenize(source: &str) -> Vec<Token<'_>> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte.is_ascii_whitespace() {
            at += 1;
            continue;
        }
        if byte == b'/' && bytes.get(at + 1) == Some(&b'/') {
            at += 2;
            while at < bytes.len() && bytes[at] != b'\n' {
                at += 1;
            }
            continue;
        }
        if byte == b'/' && bytes.get(at + 1) == Some(&b'*') {
            at += 2;
            while at + 1 < bytes.len() && !(bytes[at] == b'*' && bytes[at + 1] == b'/') {
                at += 1;
            }
            at = (at + 2).min(bytes.len());
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            let start = at;
            at += 1;
            while at < bytes.len() {
                match bytes[at] {
                    b'\\' => at = (at + 2).min(bytes.len()),
                    b'\n' => break,
                    quote if quote == byte => {
                        at += 1;
                        break;
                    }
                    _ => at += 1,
                }
            }
            tokens.push(Token {
                kind: TokenKind::Str,
                text: &source[start..at],
                start,
            });
            continue;
        }
        if byte == b'`' {
            let start = at;
            at += 1;
            while at < bytes.len() {
                match bytes[at] {
                    b'\\' => at = (at + 2).min(bytes.len()),
                    b'`' => {
                        at += 1;
                        break;
                    }
                    _ => at += 1,
                }
            }
            tokens.push(Token {
                kind: TokenKind::Template,
                text: &source[start..at],
                start,
            });
            continue;
        }
        if byte.is_ascii_digit() {
            let start = at;
            while at < bytes.len()
                && (bytes[at].is_ascii_alphanumeric() || matches!(bytes[at], b'.' | b'_'))
            {
                at += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Number,
                text: &source[start..at],
                start,
            });
            continue;
        }
        if byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$') || byte >= 0x80 {
            let start = at;
            while at < bytes.len() {
                let current = bytes[at];
                if current >= 0x80 {
                    at += char_width(source, at);
                } else if current.is_ascii_alphanumeric() || matches!(current, b'_' | b'$') {
                    at += 1;
                } else {
                    break;
                }
            }
            tokens.push(Token {
                kind: TokenKind::Ident,
                text: &source[start..at],
                start,
            });
            continue;
        }
        tokens.push(Token {
            kind: TokenKind::Punct,
            text: &source[at..at + 1],
            start: at,
        });
        at += 1;
    }
    tokens
}

/// The byte length of the UTF-8 character starting at `at` (1 when the byte cannot start one).
fn char_width(source: &str, at: usize) -> usize {
    source[at..].chars().next().map_or(1, char::len_utf8)
}

fn finding_of(diagnostic: Diagnostic) -> Finding {
    Finding {
        severity: match diagnostic.level {
            Level::Error => "ERROR",
            Level::Warning => "WARN",
        },
        code: diagnostic.code,
        rule: diagnostic.rule_name,
        message: diagnostic.message.to_string(),
        line: diagnostic.line,
        column: diagnostic.column,
    }
}

/// The path a diagnostic names: relative to the directory the invocation named.
fn display_path(root: &Path, path: &Path) -> String {
    if root.is_dir() {
        path.strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string()
    } else {
        path.display().to_string()
    }
}
#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("target"));
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = base
                .join("analyze-tests")
                .join(format!("{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self { path }
        }

        fn file(&self, name: &str, body: &[u8]) -> PathBuf {
            let path = self.path.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("fixture directory");
            }
            std::fs::write(&path, body).expect("fixture");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// `var` is cook-book ref 5: `10605005`, `arkts-no-var`.
    const VAR_SOURCE: &str = "var count = 1;\n";

    fn is_number_or_dash(text: &str) -> bool {
        !text.is_empty()
            && text
                .chars()
                .all(|character| character.is_ascii_digit() || character == '-')
    }

    /// `<severity> <code> <file>:<line>:<col> <message>`: the oracle's own canonical form.
    fn canonical(line: &str) -> bool {
        let mut parts = line.splitn(3, ' ');
        let (Some(severity), Some(code)) = (parts.next(), parts.next()) else {
            return false;
        };
        let Some(rest) = parts.next() else {
            return false;
        };
        if severity != "ERROR" && severity != "WARN" {
            return false;
        }
        if code != "-" && !is_number_or_dash(code) {
            return false;
        }
        // The message may contain spaces, so the position is found by the `:<line>:<col> `
        // boundary rather than by splitting from the right.
        for (index, _) in rest.match_indices(':') {
            let file = &rest[..index];
            if file.is_empty() {
                continue;
            }
            let Some((row, tail)) = rest[index + 1..].split_once(':') else {
                continue;
            };
            let Some((column, message)) = tail.split_once(' ') else {
                continue;
            };
            if is_number_or_dash(row) && is_number_or_dash(column) && !message.is_empty() {
                return true;
            }
        }
        false
    }

    #[test]
    fn a_var_declaration_prints_the_reference_line() {
        let scratch = Scratch::new("lint-var");
        let path = scratch.file("Index.ets", VAR_SOURCE.as_bytes());
        let lint = lint(&path).expect("lint");
        assert!(lint.text.contains("arkts-no-var"), "{}", lint.text);
        assert!(lint.text.contains("10605005"), "{}", lint.text);
        for line in lint.text.lines() {
            assert!(canonical(line), "not a canonical line: {line}");
        }
        let files = lint.data["files"].as_array().expect("files");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["errorCount"], 1);
        assert_eq!(files[0]["warningCount"], 0);
        assert_eq!(lint.data["errorCount"], 1);
        assert_eq!(lint.data["schema"], SCHEMA);
    }

    #[test]
    fn a_clean_file_reports_nothing() {
        let scratch = Scratch::new("lint-clean");
        let path = scratch.file("Clean.ets", b"let count: number = 1;\n");
        let lint = lint(&path).expect("lint");
        assert_eq!(lint.text, "", "{}", lint.text);
        assert_eq!(lint.data["errorCount"], 0);
        assert_eq!(lint.data["warningCount"], 0);
    }

    #[test]
    fn the_json_form_is_the_codelinter_shape() {
        let scratch = Scratch::new("lint-json");
        let path = scratch.file("Index.ets", VAR_SOURCE.as_bytes());
        let lint = lint(&path).expect("lint");
        let file = &lint.data["files"][0];
        assert!(file["filePath"].as_str().is_some());
        let messages = file["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 1);
        let message = &messages[0];
        assert_eq!(message["ruleId"], "arkts-no-var");
        assert_eq!(message["severity"], 2);
        assert_eq!(message["line"], 1);
        assert_eq!(message["column"], 1);
        assert_eq!(message["code"], "10605005");
        assert!(message["message"]
            .as_str()
            .unwrap_or_default()
            .ends_with("(arkts-no-var)"));
        assert_eq!(file["errorCount"], 1);
        assert_eq!(file["warningCount"], 0);
    }

    #[test]
    fn a_directory_is_walked_and_ignored_directories_skipped() {
        let scratch = Scratch::new("lint-dir");
        let root = scratch.path.join("src");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("Index.ets"), VAR_SOURCE).expect("page");
        std::fs::write(root.join("Plain.ts"), VAR_SOURCE).expect("ts");
        std::fs::create_dir_all(root.join("node_modules")).expect("node_modules");
        std::fs::write(root.join("node_modules/Ignored.ets"), VAR_SOURCE).expect("ignored");
        std::fs::create_dir_all(root.join(".preview")).expect("preview");
        std::fs::write(root.join(".preview/Ignored.ets"), VAR_SOURCE).expect("preview file");
        let lint = lint(&root).expect("lint dir");
        assert_eq!(lint.data["fileCount"], 2);
        let files = lint.data["files"].as_array().expect("files");
        let named: Vec<&str> = files
            .iter()
            .filter_map(|file| file["filePath"].as_str())
            .collect();
        assert_eq!(named, vec!["Index.ets", "Plain.ts"]);
        assert_eq!(lint.data["errorCount"], 2);
        assert_eq!(lint.text.lines().count(), 2);
    }

    #[test]
    fn a_directory_without_sources_is_an_input_error() {
        let scratch = Scratch::new("lint-empty");
        let error = lint(&scratch.path).expect_err("no sources");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.INPUT");
        assert!(
            error.to_string().contains("no `.ets`/`.ts` file"),
            "{error}"
        );
    }

    #[test]
    fn a_non_ets_file_is_an_input_error() {
        let scratch = Scratch::new("lint-wrong-kind");
        let path = scratch.file("output.hap", b"PK\x03\x04");
        let error = lint(&path).expect_err("not a source file");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.INPUT");
    }
}

#[cfg(test)]
mod source_rule_tests {
    use super::*;

    fn found(source: &str) -> Vec<(String, usize, usize)> {
        source_rule_findings(source)
            .into_iter()
            .map(|finding| (finding.code, finding.line, finding.column))
            .collect()
    }

    #[test]
    fn a_global_symbol_call_and_its_local_property_access_are_reported() {
        let source = "function pick(): number {\n  const tag = Symbol(\"x\");\n  return tag.description.length;\n}\n";
        let found = found(source);
        assert!(
            found.contains(&("10605002".to_string(), 2, 15)),
            "{found:?}"
        );
        assert!(
            found.contains(&("10605002".to_string(), 3, 10)),
            "{found:?}"
        );
    }

    #[test]
    fn a_static_import_assertion_is_reported_at_the_clause_keyword() {
        let source = "import { run } from \"../lib/helper\" assert { type: \"json\" };\n";
        assert_eq!(found(source), vec![("10605143".to_string(), 1, 37)]);
        let with_clause = "import { run } from \"../lib/helper\" with { type: \"json\" };\n";
        assert_eq!(found(with_clause), vec![("10605143".to_string(), 1, 37)]);
    }

    #[test]
    fn dynamic_import_and_plain_imports_are_not_static_assertions() {
        assert!(found("import(\"m\", { assert: { type: \"json\" } });\n").is_empty());
        assert!(found("import { run } from \"../lib/helper\";\n").is_empty());
    }

    #[test]
    fn shorthand_ambient_declarations_are_reported_but_namespaces_are_not() {
        assert_eq!(
            found("\ndeclare global {\n  interface Window { extra: number; }\n}\n"),
            vec![("10605128".to_string(), 2, 1)]
        );
        assert_eq!(
            found("declare module \"m\" { }\n"),
            vec![("10605128".to_string(), 1, 1)]
        );
        assert!(found("declare namespace N { }\n").is_empty());
        assert!(found("declare module N { }\n").is_empty());
        assert!(found("declare class C { }\n").is_empty());
    }

    #[test]
    fn strings_comments_and_property_names_do_not_produce_the_rows() {
        let source = "const text = \"Symbol('x') assert\";\n// declare global {\n/* import x from \"y\" assert {} */\nconst object = { Symbol: 1 };\nobject.Symbol();\n";
        assert!(found(source).is_empty(), "{:?}", found(source));
    }
}
