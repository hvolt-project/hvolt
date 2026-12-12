//! What a project uses: the SDK declarations its sources reach.
//!
//! The reference's rules run inside a TypeScript program: the linter walks the nodes of a source
//! file, resolves each reference to its declaration, and asks the hook about *that* declaration.
//! hvolt has no type checker on this path, so the same question is answered from the text both
//! sides already carry:
//!
//! * a source file names the SDK modules it imports (`from '@ohos.deviceInfo'`,
//!   `from '@kit.BasicServicesKit'`);
//! * a module resolves to one declaration file in the SDK (`ets/api/@ohos.….d.ts`,
//!   `ets/kits/@kit.….d.ts`; a kit file re-exports the real modules);
//! * the imported names, or the members reached through a namespace import, are looked up in
//!   that file's declarations, together with the `@since` tag and the declaration text the two
//!   hooks need.
//!
//! The scan is deliberately a *text* scan: a declaration is a line that starts with one of the
//! declaration keywords (after `export`/`declare`), and its API text is the declaration's source
//! text up to its first `{` — the same slice `node.getText().match(/^[^{]*/)[0]` takes. Class
//! and interface *members* are not indexed, so a member-level `@since` is not reported: that is
//! the one shape this scan does not reach, and it is named here rather than implied.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One declaration in an SDK declaration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Declaration {
    /// The declaration file it lives in.
    pub(crate) file: PathBuf,
    /// The declared name (`getDeviceInfo`, `deviceInfo`, `Text`).
    pub(crate) name: String,
    /// The `@since` tag on the declaration, exactly as the SDK wrote it.
    pub(crate) since: Option<String>,
    /// The declaration's text up to its first `{` (or through its `;`), whitespace intact.
    pub(crate) text: String,
}

/// One reference from a project source to an SDK declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Usage {
    /// The project source file the reference sits in.
    pub(crate) source: PathBuf,
    /// 1-based position of the reference.
    pub(crate) line: u32,
    pub(crate) column: u32,
    /// The declaration the reference reaches.
    pub(crate) declaration: Declaration,
}

/// Where an SDK keeps its declarations: the OpenHarmony platform tree and the HMS tree, in the
/// order a module resolves.
#[derive(Debug, Clone, Default)]
pub(crate) struct ApiTrees {
    pub(crate) roots: Vec<PathBuf>,
}

impl ApiTrees {
    /// The declaration file a module specifier names.
    ///
    /// `@ohos.*` and `@hms.*` live under `ets/api`, `@kit.*` under `ets/kits`; both ship as
    /// `.d.ts` or `.d.ets` depending on the SDK generation, so both spellings are tried.
    pub(crate) fn resolve(&self, specifier: &str) -> Option<PathBuf> {
        for root in &self.roots {
            for directory in ["ets/api", "ets/kits"] {
                for suffix in [".d.ts", ".d.ets"] {
                    let candidate = root.join(directory).join(format!("{specifier}{suffix}"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }
}

/// One `import … from '…'` clause.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ImportClause {
    /// Offset of the `import` keyword.
    start: usize,
    /// Offset just past the import statement.
    end: usize,
    clause: String,
    specifier: String,
}

/// What an import clause binds.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Binding {
    /// `import { a, b as c }` — the names as the module declares them.
    Named(Vec<String>),
    /// `import ns from '…'` / `import * as ns from '…'` — the local namespace name.
    Namespace(String),
    /// `import '…'` — nothing reachable.
    SideEffect,
}

/// Collect every reference the given project sources make to an SDK declaration.
pub(crate) fn collect(sources: &[PathBuf], trees: &ApiTrees) -> Vec<Usage> {
    let mut collector = Collector {
        trees,
        files: BTreeMap::new(),
        kit_exports: BTreeMap::new(),
        usages: Vec::new(),
        seen: BTreeSet::new(),
    };
    for source in sources {
        collector.scan_source(source);
    }
    collector.usages
}

struct Collector<'a> {
    trees: &'a ApiTrees,
    /// Declaration index per declaration file, built on first use.
    files: BTreeMap<PathBuf, BTreeMap<String, Declaration>>,
    /// A kit file's re-export table: exported name → module specifier.
    kit_exports: BTreeMap<PathBuf, BTreeMap<String, String>>,
    usages: Vec<Usage>,
    /// `(source, line, column, declaration file, name)` already emitted.
    seen: BTreeSet<(PathBuf, u32, u32, PathBuf, String)>,
}

impl Collector<'_> {
    fn scan_source(&mut self, source: &Path) {
        let Ok(text) = std::fs::read_to_string(source) else {
            return;
        };
        for import in import_clauses(&text) {
            let Some(file) = self.trees.resolve(&import.specifier) else {
                continue;
            };
            match parse_clause(&import.clause) {
                Binding::Named(names) => {
                    for name in names {
                        self.reach_named(source, &text, &import, &file, &name);
                    }
                }
                Binding::Namespace(namespace) => {
                    self.reach_members(source, &text, &import, &file, &namespace);
                }
                Binding::SideEffect => {}
            }
        }
    }

    /// A named import: the declaration lives in the module, or — through a kit — in the module
    /// the kit re-exports that name from.
    fn reach_named(
        &mut self,
        source: &Path,
        text: &str,
        import: &ImportClause,
        file: &Path,
        name: &str,
    ) {
        let declaration = self
            .declaration(file, name)
            .or_else(|| self.through_kit(file, name));
        let Some(declaration) = declaration else {
            return;
        };
        // `import { deviceInfo } from '@kit.BasicServicesKit'` binds a namespace: the APIs used
        // are its members, and a member's declaration is what the hooks judge.
        if is_namespace_declaration(&declaration.text) {
            let file = declaration.file.clone();
            self.reach_members(source, text, import, &file, name);
            return;
        }
        let (line, column) = reference_position(text, name, import.end);
        self.push(Usage {
            source: source.to_path_buf(),
            line,
            column,
            declaration,
        });
    }

    /// A namespace import: each `ns.member` in the file is one reference.
    fn reach_members(
        &mut self,
        source: &Path,
        text: &str,
        import: &ImportClause,
        file: &Path,
        namespace: &str,
    ) {
        for (offset, member) in member_references(text, namespace, import.end) {
            let Some(declaration) = self.declaration(file, &member) else {
                continue;
            };
            let (line, column) = line_column(text, offset);
            self.push(Usage {
                source: source.to_path_buf(),
                line,
                column,
                declaration,
            });
        }
    }

    /// The declaration a kit re-exports `name` from.
    fn through_kit(&mut self, kit_file: &Path, name: &str) -> Option<Declaration> {
        let exports = self.kit_exports(kit_file);
        let specifier = exports.get(name)?;
        let module = self.trees.resolve(specifier)?;
        self.declaration(&module, name)
    }

    fn declaration(&mut self, file: &Path, name: &str) -> Option<Declaration> {
        if !self.files.contains_key(file) {
            let text = std::fs::read_to_string(file).ok()?;
            self.files
                .insert(file.to_path_buf(), declarations(&text, file));
        }
        self.files.get(file)?.get(name).cloned()
    }

    fn kit_exports(&mut self, file: &Path) -> BTreeMap<String, String> {
        if !self.kit_exports.contains_key(file) {
            let exports = std::fs::read_to_string(file)
                .map(|text| kit_reexports(&text))
                .unwrap_or_default();
            self.kit_exports.insert(file.to_path_buf(), exports);
        }
        self.kit_exports.get(file).cloned().unwrap_or_default()
    }

    fn push(&mut self, usage: Usage) {
        let key = (
            usage.source.clone(),
            usage.line,
            usage.column,
            usage.declaration.file.clone(),
            usage.declaration.name.clone(),
        );
        if self.seen.insert(key) {
            self.usages.push(usage);
        }
    }
}

// ─── source text scanning ───────────────────────────────────────

fn is_identifier_start(character: char) -> bool {
    character.is_ascii_alphabetic() || character == '_' || character == '$'
}

fn is_identifier_continue(character: char) -> bool {
    is_identifier_start(character) || character.is_ascii_digit()
}

/// Whether `word` sits at `offset` as a whole word.
fn word_at(text: &str, offset: usize, word: &str) -> bool {
    if !text[offset..].starts_with(word) {
        return false;
    }
    let before_ok = text[..offset]
        .chars()
        .next_back()
        .is_none_or(|c| !is_identifier_continue(c));
    let after_ok = text[offset + word.len()..]
        .chars()
        .next()
        .is_none_or(|c| !is_identifier_continue(c));
    before_ok && after_ok
}

fn skip_space(text: &str, mut offset: usize) -> usize {
    while let Some(character) = text[offset..].chars().next() {
        if !character.is_whitespace() {
            break;
        }
        offset += character.len_utf8();
    }
    offset
}

/// Offset past the string literal starting at `offset` (which must be a quote).
fn skip_string(text: &str, offset: usize) -> usize {
    let quote = text[offset..].chars().next().unwrap_or('"');
    let mut cursor = offset + quote.len_utf8();
    while let Some(character) = text[cursor..].chars().next() {
        cursor += character.len_utf8();
        if character == '\\' {
            if let Some(escaped) = text[cursor..].chars().next() {
                cursor += escaped.len_utf8();
            }
            continue;
        }
        if character == quote {
            break;
        }
    }
    cursor
}

/// The string literal starting at `offset`, and the offset just past it.
fn read_string(text: &str, offset: usize) -> Option<(String, usize)> {
    let quote = text[offset..].chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let end = skip_string(text, offset);
    if end <= offset + 1 {
        return None;
    }
    let raw = &text[offset + 1..end - 1];
    Some((raw.to_string(), end))
}

/// Every `import … from '…'` in a source file, with the offsets a position search needs.
fn import_clauses(text: &str) -> Vec<ImportClause> {
    let mut clauses = Vec::new();
    let mut search = 0;
    while let Some(start) = next_word(text, "import", search) {
        let mut cursor = skip_space(text, start + "import".len());
        match text[cursor..].chars().next() {
            Some('(') | Some('.') => {
                search = cursor + 1;
                continue;
            }
            None => break,
            _ => {}
        }
        if matches!(text[cursor..].chars().next(), Some('"') | Some('\'')) {
            if let Some((specifier, next)) = read_string(text, cursor) {
                clauses.push(ImportClause {
                    start,
                    end: next,
                    clause: String::new(),
                    specifier,
                });
                search = next.max(start + 1);
                continue;
            }
        }
        let clause_start = cursor;
        let mut depth = 0_i32;
        let mut from: Option<usize> = None;
        let mut scanned = cursor;
        while cursor < text.len() {
            let character = text[cursor..].chars().next().expect("cursor is in range");
            match character {
                '{' => depth += 1,
                '}' => depth -= 1,
                ';' if depth == 0 => break,
                '\'' | '"' if depth == 0 => {
                    cursor = skip_string(text, cursor);
                    scanned = cursor;
                    continue;
                }
                _ => {}
            }
            if depth == 0 && word_at(text, cursor, "from") {
                from = Some(cursor);
                break;
            }
            cursor += character.len_utf8();
            scanned = cursor;
        }
        let Some(from) = from else {
            search = scanned.max(start + 1);
            continue;
        };
        let clause = text[clause_start..from].trim().to_string();
        let mut after = skip_space(text, from + "from".len());
        let Some((specifier, next)) = read_string(text, after) else {
            search = after.max(start + 1);
            continue;
        };
        after = skip_space(text, next);
        clauses.push(ImportClause {
            start,
            end: after,
            clause,
            specifier,
        });
        search = after.max(start + 1);
    }
    clauses
}

fn next_word(text: &str, word: &str, from: usize) -> Option<usize> {
    let mut cursor = from;
    while cursor < text.len() {
        let offset = text[cursor..].find(word)? + cursor;
        if word_at(text, offset, word) {
            return Some(offset);
        }
        cursor = offset + word.len();
    }
    None
}

/// What an import clause binds.
fn parse_clause(clause: &str) -> Binding {
    let mut clause = clause.trim();
    if let Some(rest) = clause.strip_prefix("type ") {
        clause = rest.trim();
    }
    if clause.is_empty() {
        return Binding::SideEffect;
    }
    if clause.starts_with('{') {
        let names = clause
            .trim_start_matches('{')
            .trim_end_matches('}')
            .split(',')
            .filter_map(|item| {
                let item = item.trim();
                if item.is_empty() {
                    return None;
                }
                // `a as b` imports `a`; the alias is how the file spells it.
                Some(item.split_whitespace().next().unwrap_or(item).to_string())
            })
            .collect();
        return Binding::Named(names);
    }
    if let Some(position) = clause.find("* as ") {
        let namespace = clause[position + "* as ".len()..]
            .split_whitespace()
            .next()
            .unwrap_or_default();
        return Binding::Namespace(namespace.to_string());
    }
    if let Some(namespace) = clause.split_whitespace().next() {
        if namespace.chars().next().is_some_and(is_identifier_start) {
            return Binding::Namespace(namespace.to_string());
        }
    }
    Binding::SideEffect
}

/// The name a file first mentions at or after `from`, as a 1-based line and column.
fn reference_position(text: &str, name: &str, from: usize) -> (u32, u32) {
    let mut cursor = from;
    while cursor < text.len() {
        let Some(offset) = next_word(text, name, cursor) else {
            break;
        };
        let preceded_by_dot = text[..offset].trim_end().ends_with('.');
        if !preceded_by_dot {
            return line_column(text, offset);
        }
        cursor = offset + name.len();
    }
    line_column(text, from.min(text.len()))
}

/// Every `namespace.member` in the file, as an offset and the member's name.
fn member_references(text: &str, namespace: &str, from: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cursor = from;
    while cursor < text.len() {
        let Some(offset) = next_word(text, namespace, cursor) else {
            break;
        };
        cursor = offset + namespace.len();
        let after = skip_space(text, offset + namespace.len());
        if !text[after..].starts_with('.') {
            continue;
        }
        let member_start = skip_space(text, after + 1);
        let mut member_end = member_start;
        while let Some(character) = text[member_end..].chars().next() {
            if !is_identifier_continue(character) {
                break;
            }
            member_end += character.len_utf8();
        }
        if member_end > member_start {
            out.push((offset, text[member_start..member_end].to_string()));
        }
        cursor = member_end.max(cursor);
    }
    out
}

/// 1-based line and column of a byte offset.
fn line_column(text: &str, offset: usize) -> (u32, u32) {
    let offset = offset.min(text.len());
    let mut line = 1_u32;
    let mut column = 1_u32;
    for character in text[..offset].chars() {
        if character == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

// ─── declaration text scanning ──────────────────────────────────

/// The keywords that start a declaration this scan indexes.
const DECLARATION_KEYWORDS: [&str; 10] = [
    "function",
    "class",
    "interface",
    "enum",
    "namespace",
    "module",
    "type",
    "const",
    "let",
    "var",
];

/// Strip the modifiers a declaration may carry before its keyword.
fn strip_modifiers(line: &str) -> &str {
    let mut rest = line;
    loop {
        let mut stripped = None;
        for modifier in [
            "export ",
            "declare ",
            "default ",
            "async ",
            "abstract ",
            "readonly ",
        ] {
            if let Some(after) = rest.strip_prefix(modifier) {
                stripped = Some(after.trim_start());
                break;
            }
        }
        match stripped {
            Some(after) if !after.is_empty() => rest = after,
            _ => return rest,
        }
    }
}

/// Whether a declaration's text declares a namespace (a kit re-exports these by name).
fn is_namespace_declaration(text: &str) -> bool {
    strip_modifiers(text.trim_start()).starts_with("namespace ")
}

/// The declarations of a declaration file, keyed by name.
fn declarations(text: &str, file: &Path) -> BTreeMap<String, Declaration> {
    let mut out = BTreeMap::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut jsdoc: Vec<String> = Vec::new();
    let mut in_jsdoc = false;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim();
        if in_jsdoc {
            if let Some(position) = trimmed.find("*/") {
                jsdoc.push(trimmed[..position].to_string());
                in_jsdoc = false;
            } else {
                jsdoc.push(trimmed.to_string());
            }
            index += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("/**") {
            jsdoc.clear();
            if let Some(position) = rest.find("*/") {
                jsdoc.push(rest[..position].to_string());
            } else {
                jsdoc.push(rest.to_string());
                in_jsdoc = true;
            }
            index += 1;
            continue;
        }
        if trimmed.starts_with("/*") {
            let mut cursor = index;
            while cursor < lines.len() && !lines[cursor].contains("*/") {
                cursor += 1;
            }
            index = cursor + 1;
            jsdoc.clear();
            continue;
        }
        if trimmed.starts_with("//") {
            index += 1;
            continue;
        }
        if trimmed.is_empty() {
            jsdoc.clear();
            index += 1;
            continue;
        }
        if let Some((name, declaration_text, consumed)) = declaration_at(&lines, index) {
            let since = since_from_jsdoc(&jsdoc.join("\n"));
            out.entry(name.clone()).or_insert(Declaration {
                file: file.to_path_buf(),
                name,
                since,
                text: declaration_text,
            });
            jsdoc.clear();
            index += consumed;
            continue;
        }
        jsdoc.clear();
        index += 1;
    }
    out
}

/// One declaration starting at `lines[index]`: its name, its text up to the first `{` (or through
/// its `;`), and how many lines it took.
fn declaration_at(lines: &[&str], index: usize) -> Option<(String, String, usize)> {
    let line = lines[index].trim_start();
    let rest = strip_modifiers(line);
    let mut keyword_len = 0;
    for keyword in DECLARATION_KEYWORDS {
        if rest.starts_with(keyword) && rest[keyword.len()..].starts_with(' ') {
            keyword_len = keyword.len();
            break;
        }
    }
    if keyword_len == 0 {
        return None;
    }
    let after_keyword = rest[keyword_len..].trim_start();
    let mut name_end = 0;
    for (position, character) in after_keyword.char_indices() {
        if position == 0 {
            if !is_identifier_start(character) {
                return None;
            }
        } else if !is_identifier_continue(character) {
            break;
        }
        name_end = position + character.len_utf8();
    }
    if name_end == 0 {
        return None;
    }
    let name = after_keyword[..name_end].to_string();

    // The text runs to the first `{` (exclusive) or through the statement's `;`.
    let mut collected = String::new();
    let mut consumed = 0;
    for (offset, candidate) in lines[index..].iter().enumerate() {
        let candidate = candidate.trim_start();
        if !collected.is_empty() {
            collected.push(' ');
        }
        if let Some(position) = candidate.find('{') {
            collected.push_str(&candidate[..position]);
            consumed = offset + 1;
            return Some((name, collected.trim().to_string(), consumed));
        }
        if let Some(position) = candidate.find(';') {
            collected.push_str(&candidate[..position]);
            consumed = offset + 1;
            return Some((name, collected.trim().to_string(), consumed));
        }
        collected.push_str(candidate);
        consumed = offset + 1;
        if offset > 8 {
            break;
        }
    }
    Some((name, collected.trim().to_string(), consumed))
}

/// The first `@since` value in a JSDoc block.
fn since_from_jsdoc(jsdoc: &str) -> Option<String> {
    let position = jsdoc.find("@since")?;
    let rest = jsdoc[position + "@since".len()..].trim_start();
    let token = rest
        .split(|character: char| character.is_whitespace())
        .next()?
        .trim_end_matches(['*', '/']);
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

/// A kit file's re-exports: exported name → the module it comes from.
///
/// A kit is a re-export list, written in two shapes and sometimes both at once:
///
/// ```text
/// import launcherBundleManager from '@ohos.bundle.launcherBundleManager';
/// export { ..., launcherBundleManager, ... };            // no `from`: re-exports the import
/// export { deviceInfo } from '@ohos.deviceInfo';         // direct re-export
/// ```
///
/// Both are read here, in that order of precedence: a direct `from` re-export wins, and a bare
/// re-export takes the module the file imported the name from. `export * from '…'` cannot name
/// its exports without resolving the module, so it is not indexed — a name reached only through
/// a star re-export stays unresolved rather than guessed.
fn kit_reexports(text: &str) -> BTreeMap<String, String> {
    let mut imported: BTreeMap<String, String> = BTreeMap::new();
    for clause in import_clauses(text) {
        match parse_clause(&clause.clause) {
            Binding::Named(names) => {
                for name in names {
                    imported.insert(name, clause.specifier.clone());
                }
            }
            Binding::Namespace(name) => {
                imported.insert(name, clause.specifier.clone());
            }
            Binding::SideEffect => {}
        }
    }
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut bare: Vec<String> = Vec::new();
    for (names, specifier) in export_clauses(text) {
        match specifier {
            Some(specifier) => {
                for name in names {
                    out.insert(name, specifier.clone());
                }
            }
            None => bare.extend(names),
        }
    }
    for name in bare {
        if out.contains_key(&name) {
            continue;
        }
        if let Some(module) = imported.get(&name) {
            out.insert(name, module.clone());
        }
    }
    out
}

/// `export { a, b }` and `export { a, b } from '…'`, as (names, specifier).
fn export_clauses(text: &str) -> Vec<(Vec<String>, Option<String>)> {
    let mut out = Vec::new();
    let mut search = 0;
    while let Some(start) = next_word(text, "export", search) {
        let cursor = skip_space(text, start + "export".len());
        if !text[cursor..].starts_with('{') {
            let next = text[cursor..]
                .chars()
                .next()
                .map(|character| cursor + character.len_utf8())
                .unwrap_or(text.len());
            search = next;
            continue;
        }
        let Some(close) = text[cursor..].find('}').map(|position| cursor + position) else {
            break;
        };
        let names: Vec<String> = text[cursor + 1..close]
            .split(',')
            .filter_map(|item| {
                let item = item.trim();
                if item.is_empty() {
                    None
                } else {
                    // `a as b` re-exports `a` under the name `b`; the module declares `a`.
                    Some(item.split_whitespace().next().unwrap_or(item).to_string())
                }
            })
            .collect();
        let mut after = skip_space(text, close + 1);
        let mut specifier = None;
        if word_at(text, after, "from") {
            let from = skip_space(text, after + "from".len());
            if let Some((read, next)) = read_string(text, from) {
                specifier = Some(read);
                after = next;
            }
        }
        out.push((names, specifier));
        search = after.max(close + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declaration_file(root: &Path, relative: &str, body: &str) -> PathBuf {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("has a parent")).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hvolt-usage-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_named_import_reaches_the_declaration_and_its_since_tag() {
        let root = scratch("named");
        let api = root.join("sdk/openharmony");
        declaration_file(
            &api,
            "ets/api/@ohos.deviceInfo.d.ts",
            "/**\n * @since 6\n */\ndeclare namespace deviceInfo {\n    /**\n     * @since 20\n     */\n    enum DeviceTypes {\n        TYPE_DEFAULT = 'default',\n    }\n}\n",
        );
        let source = root.join("Index.ets");
        std::fs::write(
            &source,
            "import { DeviceTypes } from '@ohos.deviceInfo';\n\nlet t = DeviceTypes.TYPE_DEFAULT;\n",
        )
        .unwrap();
        let trees = ApiTrees { roots: vec![api] };
        let usages = collect(&[source], &trees);
        assert_eq!(usages.len(), 1);
        assert_eq!(usages[0].declaration.name, "DeviceTypes");
        assert_eq!(usages[0].declaration.since.as_deref(), Some("20"));
        assert_eq!(usages[0].line, 3);
        assert_eq!(usages[0].column, 9);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_namespace_import_reaches_each_member_used() {
        let root = scratch("namespace");
        let api = root.join("sdk/openharmony");
        declaration_file(
            &api,
            "ets/api/@ohos.deviceInfo.d.ts",
            "declare namespace deviceInfo {\n    /**\n     * @since 6\n     */\n    const deviceType: string;\n    /**\n     * @since 20\n     */\n    function getDeviceInfo(): DeviceInfo;\n}\n",
        );
        let source = root.join("Index.ets");
        std::fs::write(
            &source,
            "import deviceInfo from '@ohos.deviceInfo';\n\nlet a = deviceInfo.deviceType;\nlet b = deviceInfo.getDeviceInfo();\n",
        )
        .unwrap();
        let trees = ApiTrees { roots: vec![api] };
        let usages = collect(&[source], &trees);
        let names: Vec<&str> = usages
            .iter()
            .map(|usage| usage.declaration.name.as_str())
            .collect();
        assert_eq!(names, vec!["deviceType", "getDeviceInfo"]);
        assert_eq!(usages[0].declaration.since.as_deref(), Some("6"));
        assert_eq!(usages[1].declaration.since.as_deref(), Some("20"));
        assert_eq!(usages[0].line, 3);
        assert_eq!(usages[1].line, 4);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_kit_reexport_is_followed_to_the_module_it_names() {
        let root = scratch("kit");
        let api = root.join("sdk/openharmony");
        declaration_file(
            &api,
            "ets/api/@ohos.deviceInfo.d.ts",
            "declare namespace deviceInfo {\n    /**\n     * @since 6\n     */\n    const deviceType: string;\n}\n",
        );
        declaration_file(
            &api,
            "ets/kits/@kit.BasicServicesKit.d.ts",
            "export { deviceInfo } from '@ohos.deviceInfo';\n",
        );
        let source = root.join("Index.ets");
        std::fs::write(
            &source,
            "import { deviceInfo } from '@kit.BasicServicesKit';\n\nconsole.log(deviceInfo.deviceType);\n",
        )
        .unwrap();
        let trees = ApiTrees { roots: vec![api] };
        let usages = collect(&[source], &trees);
        assert_eq!(usages.len(), 1);
        assert_eq!(usages[0].declaration.since.as_deref(), Some("6"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_declaration_text_stops_at_the_first_brace() {
        let lines = [
            "export declare function getDefaultNet(callback: AsyncCallback<NetHandle>): void;",
            "export declare class NetHandle {",
            "    netId: number;",
            "}",
        ];
        assert_eq!(
            declaration_at(&lines, 0),
            Some((
                "getDefaultNet".to_string(),
                "export declare function getDefaultNet(callback: AsyncCallback<NetHandle>): void"
                    .to_string(),
                1
            ))
        );
        assert_eq!(
            declaration_at(&lines, 1),
            Some((
                "NetHandle".to_string(),
                "export declare class NetHandle".to_string(),
                1
            ))
        );
    }

    #[test]
    fn a_multi_line_declaration_is_collected_whole() {
        let lines = [
            "export declare function longSaga(",
            "    id: number",
            "): Promise<void>;",
        ];
        let (name, text, consumed) = declaration_at(&lines, 0).expect("declaration");
        assert_eq!(name, "longSaga");
        assert_eq!(
            text,
            "export declare function longSaga( id: number ): Promise<void>"
        );
        assert_eq!(consumed, 3);
    }

    #[test]
    fn import_clauses_are_read_in_the_shapes_sources_use() {
        let text = "import { a, b as c } from '@ohos.one';\nimport ns from \"@ohos.two\";\nimport * as star from '@ohos.three';\nimport '@ohos.side';\nimport type { T } from '@ohos.four';\nconst dynamic = import('@ohos.five');\n";
        let clauses = import_clauses(text);
        let specs: Vec<&str> = clauses.iter().map(|c| c.specifier.as_str()).collect();
        assert_eq!(
            specs,
            vec![
                "@ohos.one",
                "@ohos.two",
                "@ohos.three",
                "@ohos.side",
                "@ohos.four"
            ]
        );
        assert_eq!(
            parse_clause(&clauses[0].clause),
            Binding::Named(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(
            parse_clause(&clauses[1].clause),
            Binding::Namespace("ns".to_string())
        );
        assert_eq!(
            parse_clause(&clauses[2].clause),
            Binding::Namespace("star".to_string())
        );
        assert_eq!(parse_clause(&clauses[3].clause), Binding::SideEffect);
        assert_eq!(
            parse_clause(&clauses[4].clause),
            Binding::Named(vec!["T".to_string()])
        );
    }

    #[test]
    fn a_side_effect_import_binds_nothing() {
        let text = "import '@ohos.side';\n";
        let clauses = import_clauses(text);
        assert_eq!(clauses.len(), 1);
        assert_eq!(parse_clause(&clauses[0].clause), Binding::SideEffect);
    }

    #[test]
    fn positions_are_one_based_and_skip_the_import_clause() {
        let text =
            "import { getDeviceInfo } from '@ohos.deviceInfo';\n\nlet x = getDeviceInfo('a');\n";
        assert_eq!(reference_position(text, "getDeviceInfo", 47), (3, 9));
        // A member access is not the reference a named import means.
        assert_eq!(
            reference_position(
                "let y = a.getDeviceInfo;\nlet z = getDeviceInfo;\n",
                "getDeviceInfo",
                0
            ),
            (2, 9)
        );
    }

    #[test]
    fn member_references_are_found_without_their_callee_prefix() {
        let text = "let a = deviceInfo.deviceType;\nlet b = deviceInfo . getDeviceInfo();\n";
        let members = member_references(text, "deviceInfo", 0);
        assert_eq!(
            members
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>(),
            vec!["deviceType", "getDeviceInfo"]
        );
    }

    #[test]
    fn since_values_are_read_from_the_doc_block() {
        assert_eq!(
            since_from_jsdoc(" * Enumerates device types.\n * @since 20"),
            Some("20".to_string())
        );
        assert_eq!(
            since_from_jsdoc(" * @since 5.0.0(12)"),
            Some("5.0.0(12)".to_string())
        );
        assert_eq!(since_from_jsdoc(" * no tag here"), None);
    }

    #[test]
    fn a_kit_with_only_star_reexports_indexes_nothing() {
        assert!(kit_reexports("export * from '@ohos.deviceInfo';\n").is_empty());
    }

    #[test]
    fn a_kit_re_export_is_read_in_both_its_shapes() {
        let exports = kit_reexports(
            "import launcherBundleManager from '@ohos.bundle.launcherBundleManager';\nexport { deviceInfo, DeviceInfo } from '@ohos.deviceInfo';\nexport { launcherBundleManager, DeviceInfo };\n",
        );
        assert_eq!(
            exports.get("deviceInfo").map(String::as_str),
            Some("@ohos.deviceInfo")
        );
        assert_eq!(
            exports.get("launcherBundleManager").map(String::as_str),
            Some("@ohos.bundle.launcherBundleManager")
        );
        // A direct `from` re-export wins over the import the file also carries.
        assert_eq!(
            exports.get("DeviceInfo").map(String::as_str),
            Some("@ohos.deviceInfo")
        );
    }

    #[test]
    fn an_unresolvable_module_contributes_nothing() {
        let root = scratch("unresolved");
        let source = root.join("Index.ets");
        std::fs::write(&source, "import { x } from '@ohos.missing';\n").unwrap();
        let trees = ApiTrees {
            roots: vec![root.join("sdk")],
        };
        assert!(collect(&[source], &trees).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
