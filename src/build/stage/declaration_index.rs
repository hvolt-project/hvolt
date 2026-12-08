//! `declaration_index`: what the names **this file imports** are declared as.
//!
//! The ArkTS linter's `Partial<T>` judgement asks the reference's whole-program checker whether
//! the argument type is a class or an interface (`handleTypeReference`, `typescript.js:164567`:
//! `argType.isClassOrInterface()`). A parse that sees one file binds an imported name to its
//! import specifier, so `SemanticTypes::class_or_interface_node` has no declaration to read and
//! `Partial<SignalConfig>` was reported although hvigor accepts it (`FistDetect`
//! `HandDetectService.ets:116`, `10605138`).
//!
//! This module answers that one question from the text of the files this file imports. Three
//! answers, not two, so that "nothing read says" never turns into "it is not a declaration":
//!
//! | answer | meaning |
//! |---|---|
//! | [`ImportedDeclaration::Class`] / [`ImportedDeclaration::Interface`] | the file the name comes from declares it as this |
//! | [`ImportedDeclaration::Other`] | the file declares it as something else — a type alias, an enum, a namespace, a function, a `const`, … |
//! | no entry ([`DeclarationIndex::lookup`] answers `None`) | nothing read says: a name this file does not import, a specifier that names no file, a name the target does not export, or an SDK/package module |
//!
//! The name is keyed by the **local** spelling the importing file uses, so `import { A as B }`
//! answers for `B`, and a name the file never imports can never be answered from the index.
//!
//! Scope. Only the files this file imports directly; a re-export (`export { X } from './y'`,
//! `export * from './y'`) is followed because a barrel module is how most projects address a
//! declaration. The walk is depth-bounded and cycle-safe, and a name already recorded keeps its
//! first answer — the same preference `ets_assemble::imported_bases` documents for the edge it
//! makes over imports ("the first definition wins, matching the binder's own preference").
//!
//! Not covered, deliberately: SDK and package specifiers (`@ohos.*`, `@kit.*`, a bare package
//! name). Their declarations live in the SDK's `ets-loader/declarations`; answering nothing for
//! them keeps today's verdict instead of guessing one. A namespace import (`import * as ns`) is
//! left out for the same reason: `ns.X` is a member read, which the type text reports as the bare
//! `X` — the index cannot tell `ns.X` from a name this file declares.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The name a default import and a default export are addressed by.
const DEFAULT: &str = "default";

/// How deep a re-export chain is followed. `ets_assemble::imported_bases` bounds the walk it makes
/// over the same import edges at four, and the two readings of one edge should not disagree about
/// how far a barrel is read.
const MAX_DEPTH: usize = 4;

/// What an imported name is, as far as its declaration says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ImportedDeclaration {
    /// `class C`. A `struct` is this too: the loader rewrites the keyword to `class`
    /// (`ets_checker::parser_view`), so the reference's linter sees a class.
    Class,
    /// `interface I`.
    Interface,
    /// Anything else a name can be declared as: a type alias, an enum, a namespace, a function, a
    /// `const`, …
    Other,
}

/// The names this file imports, and what the file each one comes from declares it as.
///
/// Built once per checked file (`ets_assemble::check_types`) and read by the linter's
/// `declaration_of_type` when the parse leaves an imported name with no declaration of its own.
#[derive(Default)]
pub(crate) struct DeclarationIndex {
    entries: HashMap<String, ImportedDeclaration>,
}

impl DeclarationIndex {
    /// Collects the declarations behind the names `source` imports from relative specifiers.
    ///
    /// `source_dir` is the directory `source` was read from: every specifier is relative to it. A
    /// specifier that names no file, a name the target file does not export, and a non-relative
    /// specifier (an SDK or package module) each leave no entry — no entry is "no answer", which is
    /// what keeps the caller on the verdict it took before this index existed.
    pub(crate) fn build(source_dir: &Path, source: &str) -> Self {
        let mut entries: HashMap<String, ImportedDeclaration> = HashMap::new();
        let mut seen: Vec<PathBuf> = Vec::new();
        add_imports(
            &import_statements(source),
            source_dir,
            0,
            &mut seen,
            &mut entries,
        );
        Self { entries }
    }

    /// What the name denotes, when this file imports it and the file it comes from says.
    pub(crate) fn lookup(&self, name: &str) -> Option<ImportedDeclaration> {
        self.entries.get(name).copied()
    }
}

impl ImportedDeclaration {
    /// Whether `Partial<T>` accepts the declaration: `isClassOrInterface`
    /// (`typescript.js:124934`) tests the object flags for `ClassOrInterface`, and both a class and
    /// an interface carry it.
    pub(crate) fn is_class_or_interface(self) -> bool {
        matches!(
            self,
            ImportedDeclaration::Class | ImportedDeclaration::Interface
        )
    }
}

// ── the import edge ─────────────────────────────────────────────────────────────────────────

/// One `import … from '<specifier>'`, reduced to the names it binds.
struct ImportClause {
    /// The module specifier, without its quotes.
    specifier: String,
    /// `import X from './x'` — the local name the default export is bound to.
    default: Option<String>,
    /// `import { A, B as C } from './x'` — (name in the imported module, name in this file).
    named: Vec<(String, String)>,
}

/// Records, for every name `imports` binds, what the file behind its specifier declares it as.
///
/// `dir` is the directory of the importing file. The target's exports are read through
/// [`exports_of`], which follows its own re-export edges.
fn add_imports(
    imports: &[ImportClause],
    dir: &Path,
    depth: usize,
    seen: &mut Vec<PathBuf>,
    out: &mut HashMap<String, ImportedDeclaration>,
) {
    for clause in imports {
        let Some(path) = resolve_edge(dir, &clause.specifier) else {
            continue;
        };
        let exports = exports_of(&path, depth + 1, seen);
        for (imported, local) in &clause.named {
            if let Some(declaration) = exports.get(imported.as_str()) {
                // A name already recorded keeps its first answer — see the module comment.
                out.entry(local.clone()).or_insert(*declaration);
            }
        }
        if let Some(local) = &clause.default {
            if let Some(declaration) = exports.get(DEFAULT) {
                out.entry(local.clone()).or_insert(*declaration);
            }
        }
    }
}

/// The file a specifier names, when it names one.
///
/// `imports::resolve` is reused rather than re-spelled: it is the resolver the import check already
/// uses, so `./x` means the same file on both sides — the extension is appended rather than
/// substituted, `x/index.ets` is tried, and a module that ships only declarations
/// (`x.d.ts` / `x.d.ets`) is a candidate. It reads the importer only through `from.parent()`, so
/// any file name inside `dir` stands in for the importing file itself.
fn resolve_edge(dir: &Path, specifier: &str) -> Option<PathBuf> {
    if !specifier.starts_with('.') {
        return None;
    }
    crate::build::imports::resolve(&dir.join("<module>.ets"), specifier)
}

// ── the exporting side ──────────────────────────────────────────────────────────────────────

/// What one module exports: name → what it is declared as, keyed by the name an importer writes
/// (`A` for `export { A as B }` is `B`), plus the [`DEFAULT`] entry a default import reads.
///
/// `depth` counts the import edges already crossed; `seen` holds the files already read on this
/// walk, so a cycle of re-exports terminates instead of recursing. Reading a file once means a
/// diamond (`A` re-exports both `B` and `C`, and both re-export `D`) keeps the first path's answer
/// and gives the second nothing — a name that is then not explained stays reported, which is the
/// direction this index must err in.
fn exports_of(
    path: &Path,
    depth: usize,
    seen: &mut Vec<PathBuf>,
) -> HashMap<String, ImportedDeclaration> {
    let mut out: HashMap<String, ImportedDeclaration> = HashMap::new();
    if depth > MAX_DEPTH || seen.iter().any(|visited| visited == path) {
        return out;
    }
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    seen.push(path.to_path_buf());
    let text = without_comments(&raw);
    let declarations = declared_kinds(&text);
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    // `export { A }` without a `from` may name a name this file imports, so the import edges are
    // read on the first such statement rather than on every file.
    let mut imported: HashMap<String, ImportedDeclaration> = HashMap::new();
    let mut imported_read = false;
    for statement in export_statements(&text) {
        match statement {
            ExportStatement::Declaration { name, declaration } => {
                out.entry(name).or_insert(declaration);
            }
            ExportStatement::Default { name } => {
                let declaration = name
                    .as_deref()
                    .and_then(|name| declarations.get(name).copied())
                    .unwrap_or(ImportedDeclaration::Other);
                out.entry(DEFAULT.to_string()).or_insert(declaration);
            }
            ExportStatement::List {
                pairs,
                from: Some(specifier),
            } => {
                let Some(target) = resolve_edge(dir, &specifier) else {
                    continue;
                };
                let exported = exports_of(&target, depth + 1, seen);
                for (source, target_name) in pairs {
                    if let Some(declaration) = exported.get(source.as_str()) {
                        out.entry(target_name).or_insert(*declaration);
                    }
                }
            }
            ExportStatement::List { pairs, from: None } => {
                for (source, target_name) in pairs {
                    let mut declaration = declarations.get(&source).copied();
                    if declaration.is_none() {
                        if !imported_read {
                            imported = {
                                let mut kinds: HashMap<String, ImportedDeclaration> =
                                    HashMap::new();
                                add_imports(
                                    &import_statements(&text),
                                    dir,
                                    depth + 1,
                                    seen,
                                    &mut kinds,
                                );
                                kinds
                            };
                            imported_read = true;
                        }
                        declaration = imported.get(&source).copied();
                    }
                    if let Some(declaration) = declaration {
                        out.entry(target_name).or_insert(declaration);
                    }
                }
            }
            ExportStatement::Star { from } => {
                let Some(target) = resolve_edge(dir, &from) else {
                    continue;
                };
                // `export *` does not re-export the default binding.
                for (name, declaration) in exports_of(&target, depth + 1, seen) {
                    if name != DEFAULT {
                        out.entry(name).or_insert(declaration);
                    }
                }
            }
        }
    }
    out
}

/// One module-level declaration or export statement, reduced to what this index reads from it.
enum ExportStatement {
    /// `export class A` / `export interface A` / `export type A` / … — the name and what it is.
    Declaration {
        name: String,
        declaration: ImportedDeclaration,
    },
    /// `export { A, B as C }`, with the module it re-exports from when the list carries a `from`.
    List {
        /// (name in the source module, name this module exports).
        pairs: Vec<(String, String)>,
        from: Option<String>,
    },
    /// `export * from './x'`.
    Star { from: String },
    /// `export default …`: the name the default export is written as, when the text names one
    /// (`export default class A`), and `None` for an expression (`export default new A()`).
    Default { name: Option<String> },
}

/// The `export` statements of one module text, in source order.
fn export_statements(text: &str) -> Vec<ExportStatement> {
    let mut out: Vec<ExportStatement> = Vec::new();
    for statement in statements(text) {
        // Decorators in front of a declaration are not part of it: `@Sendable export type X = …`
        // is an export of `X`.
        let rest = without_decorators(&statement);
        let Some(tail) = rest.strip_prefix("export") else {
            continue;
        };
        if tail.starts_with(is_identifier_start) {
            continue; // `exportedThing …`
        }
        let mut tail = tail.trim_start();
        // `export type { A } from './y'` / `export type * from './y'`: the modifier does not change
        // what the names denote, and `export type A = …` is left alone so the alias is still read.
        if let Some(after) = tail.strip_prefix("type") {
            let after = after.trim_start();
            if after.starts_with('{') || after.starts_with('*') {
                tail = after;
            }
        }
        if let Some(after) = tail.strip_prefix('*') {
            if let Some(specifier) = module_specifier(after) {
                out.push(ExportStatement::Star { from: specifier });
            }
            continue;
        }
        if tail.starts_with('{') {
            out.push(ExportStatement::List {
                pairs: alias_pairs(tail),
                from: module_specifier(tail),
            });
            continue;
        }
        if let Some(after) = tail.strip_prefix("default") {
            if after.starts_with(is_identifier_start) {
                continue; // `defaulted …`
            }
            // `export default class A { … }` names A; `export default someName` names the name its
            // declaration (or import) is where the kind comes from; an expression
            // (`export default new A()`, `export default 42`) names nothing, and nothing is "not a
            // class or interface".
            let name = declaration(after).map(|(name, _)| name).or_else(|| {
                let rest = after.trim_start();
                let bare = identifier(rest);
                let tail = rest[bare.len()..].trim();
                // A binding needs a name, and the statement must end right after it: `default new
                // Shape()` reads `new` as the word, not as a name.
                let starts_a_name = bare.starts_with(|character: char| {
                    character.is_alphabetic() || matches!(character, '_' | '$')
                });
                (starts_a_name && (tail.is_empty() || tail == ";")).then_some(bare)
            });
            out.push(ExportStatement::Default { name });
            continue;
        }
        if let Some((name, declaration)) = declaration(&statement) {
            out.push(ExportStatement::Declaration { name, declaration });
        }
    }
    out
}

/// Every module-level declaration the text spells, exported or not: what `export { A }` names.
fn declared_kinds(text: &str) -> HashMap<String, ImportedDeclaration> {
    let mut out: HashMap<String, ImportedDeclaration> = HashMap::new();
    for statement in statements(text) {
        if let Some((name, declaration)) = declaration(&statement) {
            out.entry(name).or_insert(declaration);
        }
    }
    out
}

/// The name a declaration statement introduces, and what it is declared as.
///
/// Modifiers in front are read through: `export`, `default`, `declare`, `abstract`, `async`, and
/// the `const` of a `const enum` (which belongs to the keyword, not to a declaration of `const`).
fn declaration(statement: &str) -> Option<(String, ImportedDeclaration)> {
    let mut rest = without_decorators(statement);
    loop {
        let mut stripped = false;
        for modifier in ["export ", "default ", "declare ", "abstract ", "async "] {
            if let Some(tail) = rest.strip_prefix(modifier) {
                rest = tail.trim_start();
                stripped = true;
            }
        }
        if !stripped {
            break;
        }
    }
    // `export const enum E` — read the second keyword, not a `const` named `enum`.
    if let Some(tail) = rest.strip_prefix("const enum ") {
        let name = identifier(tail);
        if !name.is_empty() {
            return Some((name, ImportedDeclaration::Other));
        }
    }
    for (keyword, declaration) in [
        ("class", ImportedDeclaration::Class),
        // A `struct` is a component: the loader rewrites the keyword to `class`
        // (`ets_checker::parser_view`), and the reference's linter sees that class.
        ("struct", ImportedDeclaration::Class),
        ("interface", ImportedDeclaration::Interface),
        ("type", ImportedDeclaration::Other),
        ("enum", ImportedDeclaration::Other),
        ("namespace", ImportedDeclaration::Other),
        ("module", ImportedDeclaration::Other),
        ("function", ImportedDeclaration::Other),
        ("const", ImportedDeclaration::Other),
        ("let", ImportedDeclaration::Other),
        ("var", ImportedDeclaration::Other),
    ] {
        let Some(tail) = rest.strip_prefix(keyword) else {
            continue;
        };
        if tail.starts_with(is_identifier_start) {
            continue; // `classy`, `typeof`, `constraint` — a longer word, not this keyword
        }
        let name = identifier(tail.trim_start());
        if !name.is_empty() {
            return Some((name, declaration));
        }
    }
    None
}

// ── reading one module's text ──────────────────────────────────────────────────────────────

/// The text's module-level statements, with one spread over several lines joined back into one.
///
/// Only a line starting in column 0 opens a statement: an indented line either continues the open
/// statement or belongs to a body, and a member is not a module-level declaration. A statement ends
/// where its brackets close and it does not leave a trailing comma — which is how
/// `import {\n  A,\n} from './x'` and an `export { … }` list become one statement.
fn statements(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut open: Option<String> = None;
    for line in text.lines() {
        if let Some(buffer) = open.as_mut() {
            buffer.push(' ');
            buffer.push_str(line.trim());
            if complete(buffer) {
                let statement = open.take().expect("a statement is open");
                out.push(statement);
            }
            continue;
        }
        if line.trim().is_empty() || line.starts_with([' ', '\t']) {
            continue;
        }
        let line = line.trim_end();
        if complete(line) {
            out.push(line.to_string());
        } else {
            open = Some(line.to_string());
        }
    }
    if let Some(buffer) = open {
        out.push(buffer);
    }
    out
}

/// Whether the accumulated text ends a statement: no bracket left open, no trailing comma.
fn complete(text: &str) -> bool {
    let mut depth = 0i32;
    for character in text.chars() {
        match character {
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => depth -= 1,
            _ => {}
        }
    }
    depth <= 0 && !text.trim_end().ends_with(',')
}

/// The text with every comment removed, its newlines kept.
///
/// A commented-out import must not become a live one: the index would then answer for a name the
/// file does not import, which is exactly the kind of relaxation this module exists to avoid.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(character) = characters.next() {
        if let Some(open) = quote {
            out.push(character);
            if character == '\\' {
                if let Some(escaped) = characters.next() {
                    out.push(escaped);
                }
            } else if character == open {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' | '`' => {
                quote = Some(character);
                out.push(character);
            }
            '/' if characters.peek() == Some(&'/') => {
                while characters.peek().is_some_and(|next| *next != '\n') {
                    characters.next();
                }
            }
            '/' if characters.peek() == Some(&'*') => {
                characters.next();
                let mut previous = '\0';
                for next in characters.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                    }
                    if previous == '*' && next == '/' {
                        break;
                    }
                    previous = next;
                }
            }
            _ => out.push(character),
        }
    }
    out
}

/// The statement with the decorators in front of it dropped: only what follows them is a
/// declaration (`@Sendable export type X = …`, `@Component export struct S`).
fn without_decorators(mut rest: &str) -> &str {
    rest = rest.trim_start();
    while rest.starts_with('@') {
        let name_end = rest
            .find(|character: char| character.is_whitespace() || character == '(')
            .unwrap_or(rest.len());
        rest = rest[name_end..].trim_start();
        if let Some(after) = paren_rest(rest) {
            rest = after.trim_start();
        }
    }
    rest
}

/// The text after a balanced `( … )` when the text starts with one.
fn paren_rest(text: &str) -> Option<&str> {
    if !text.starts_with('(') {
        return None;
    }
    let mut depth = 0usize;
    for (index, character) in text.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[index + 1..]);
                }
            }
            _ => {}
        }
    }
    None
}

/// One `import … from '<specifier>'` statement per import clause of the text.
fn import_statements(text: &str) -> Vec<ImportClause> {
    let mut out: Vec<ImportClause> = Vec::new();
    for statement in statements(text) {
        let rest = without_decorators(&statement);
        let Some(tail) = rest.strip_prefix("import") else {
            continue;
        };
        // `import(` is a dynamic import and `import.meta` is not a statement at all.
        if !tail.starts_with([' ', '\t', '{', '*', '\'', '"']) {
            continue;
        }
        let Some(specifier) = module_specifier(tail) else {
            continue;
        };
        out.push(import_clause(tail, specifier));
    }
    out
}

/// One import clause: the names it binds on this side, and the module it reads them from.
fn import_clause(tail: &str, specifier: String) -> ImportClause {
    let head = match module_from(tail) {
        Some(at) => &tail[..at],
        None => "",
    };
    let mut head = head.trim();
    // `import type { X }` — a type-only import binds the same declaration, and what the name
    // denotes does not change (`import type { SignalConfig }` still denotes the interface).
    head = head.strip_prefix("type ").unwrap_or(head).trim_start();
    let mut clause = ImportClause {
        specifier,
        default: None,
        named: Vec::new(),
    };
    if head.starts_with('*') {
        // `import * as ns from './x'`: `ns.X` is a member read. See the module comment.
        return clause;
    }
    let default_part = match head.find('{') {
        Some(at) => head[..at].trim_end_matches(',').trim(),
        None => head,
    };
    if !default_part.is_empty() {
        let name = identifier(default_part);
        if !name.is_empty() {
            clause.default = Some(name);
        }
    }
    if head.contains('{') {
        clause.named = alias_pairs(head);
    }
    clause
}

/// The byte offset of the `from` that introduces a module specifier, when the text has one.
///
/// The last `from` whose remainder starts with a quote wins: a specifier may carry no spaces
/// (`import{X}from'./x'`) and a binding may be spelled with the word in its name.
fn module_from(text: &str) -> Option<usize> {
    let mut found: Option<usize> = None;
    let mut offset = 0usize;
    while let Some(at) = text[offset..].find("from") {
        let absolute = offset + at;
        if text[absolute + "from".len()..]
            .trim_start()
            .starts_with(['\'', '"'])
        {
            found = Some(absolute);
        }
        offset = absolute + "from".len();
    }
    found
}

/// The quoted module specifier a statement names: the string after `from`, or the statement's own
/// string when it has none (`import './x'`).
fn module_specifier(text: &str) -> Option<String> {
    let tail = match module_from(text) {
        Some(at) => &text[at + "from".len()..],
        None => text,
    };
    quoted(tail)
}

/// The first quoted string in the text.
fn quoted(text: &str) -> Option<String> {
    let (at, quote) = text
        .char_indices()
        .find(|(_, character)| *character == '\'' || *character == '"')?;
    let rest = &text[at + 1..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_string())
}

/// `{ A, B as C }` → `[("A", "A"), ("B", "C")]`, the first being the name in the source module and
/// the second the name on this side. An inline `type` modifier is not part of the name.
fn alias_pairs(text: &str) -> Vec<(String, String)> {
    let Some(open) = text.find('{') else {
        return Vec::new();
    };
    let body = text[open + 1..].split('}').next().unwrap_or_default();
    let mut out: Vec<(String, String)> = Vec::new();
    for part in body.split(',') {
        let part = part.trim();
        let part = part.strip_prefix("type ").unwrap_or(part).trim();
        if part.is_empty() {
            continue;
        }
        let (source, target) = match part.split_once(" as ") {
            Some((source, target)) => (source.trim(), target.trim()),
            None => (part, part),
        };
        let source = identifier(source);
        let target = identifier(target);
        if !source.is_empty() && !target.is_empty() {
            out.push((source, target));
        }
    }
    out
}

/// The identifier the text starts with, without its leading whitespace.
fn identifier(text: &str) -> String {
    text.trim_start()
        .chars()
        .take_while(|character| is_identifier_start(*character) || character.is_ascii_digit())
        .collect()
}

/// Whether a character can start an identifier.
fn is_identifier_start(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == '$'
}

#[cfg(test)]
mod tests {
    use super::*;

    type ImportEntry = (String, Option<String>, Vec<(String, String)>);

    fn imports(text: &str) -> Vec<ImportEntry> {
        import_statements(text)
            .into_iter()
            .map(|clause| (clause.specifier, clause.default, clause.named))
            .collect()
    }

    /// The kind a module text declares `name` as, at module level — exported by name or not.
    fn declared(text: &str, name: &str) -> Option<ImportedDeclaration> {
        declared_kinds(text).get(name).copied()
    }

    /// The name an `export default` statement binds, when the text names one.
    fn default_export(text: &str) -> Option<Option<String>> {
        export_statements(text)
            .into_iter()
            .find_map(|statement| match statement {
                ExportStatement::Default { name } => Some(name),
                _ => None,
            })
    }

    #[test]
    fn a_named_import_binds_the_local_name() {
        assert_eq!(
            imports("import { SignalProcessor, SignalConfig } from './processing/SignalProcessor'"),
            vec![(
                "./processing/SignalProcessor".to_string(),
                None,
                vec![
                    ("SignalProcessor".to_string(), "SignalProcessor".to_string()),
                    ("SignalConfig".to_string(), "SignalConfig".to_string()),
                ]
            )]
        );
    }

    /// `import { A as B }` binds `B`: the index must answer for the name this file writes, and an
    /// alias is not the imported name.
    #[test]
    fn an_alias_binds_the_alias() {
        assert_eq!(
            imports("import { SignalConfig as Config } from './rel'"),
            vec![(
                "./rel".to_string(),
                None,
                vec![("SignalConfig".to_string(), "Config".to_string())]
            )]
        );
    }

    #[test]
    fn a_default_import_binds_the_default() {
        assert_eq!(
            imports("import Config from './rel'"),
            vec![("./rel".to_string(), Some("Config".to_string()), Vec::new())]
        );
        assert_eq!(
            imports("import Config, { Other } from './rel'"),
            vec![(
                "./rel".to_string(),
                Some("Config".to_string()),
                vec![("Other".to_string(), "Other".to_string())]
            )]
        );
    }

    /// A type-only import binds the same declaration name; what the name denotes is unchanged.
    #[test]
    fn a_type_only_import_is_read_like_a_value_import() {
        assert_eq!(
            imports("import type { SignalConfig } from './rel'"),
            vec![(
                "./rel".to_string(),
                None,
                vec![("SignalConfig".to_string(), "SignalConfig".to_string())]
            )]
        );
        // The inline spelling binds the name the same way.
        assert_eq!(
            imports("import { type SignalConfig, helper } from './rel'"),
            vec![(
                "./rel".to_string(),
                None,
                vec![
                    ("SignalConfig".to_string(), "SignalConfig".to_string()),
                    ("helper".to_string(), "helper".to_string()),
                ]
            )]
        );
    }

    #[test]
    fn a_named_import_spread_over_lines_is_one_clause() {
        assert_eq!(
            imports("import {\n  SignalProcessor,\n  SignalConfig,\n} from './rel';"),
            vec![(
                "./rel".to_string(),
                None,
                vec![
                    ("SignalProcessor".to_string(), "SignalProcessor".to_string()),
                    ("SignalConfig".to_string(), "SignalConfig".to_string()),
                ]
            )]
        );
    }

    /// A commented-out import is not an import: answering for it would relax a judgement on a name
    /// the file does not have.
    #[test]
    fn a_commented_out_import_is_not_read() {
        assert!(imports("// import { SignalConfig } from './rel'\n").is_empty());
        assert!(imports("/* import { SignalConfig } from './rel' */\n").is_empty());
        // A live import next to a commented one keeps only itself.
        assert_eq!(
            imports("// import { Gone } from './gone'\nimport { Kept } from './rel'\n"),
            vec![(
                "./rel".to_string(),
                None,
                vec![("Kept".to_string(), "Kept".to_string())]
            )]
        );
    }

    #[test]
    fn a_side_effect_import_binds_nothing_and_a_namespace_import_is_left_out() {
        assert_eq!(
            imports("import './rel'\n"),
            vec![("./rel".to_string(), None, Vec::new())]
        );
        assert_eq!(
            imports("import * as ns from './rel'\n"),
            vec![("./rel".to_string(), None, Vec::new())]
        );
        assert!(imports("const value = import('./rel')\n").is_empty());
    }

    #[test]
    fn an_interface_and_a_class_are_read_as_such() {
        assert_eq!(
            declared(
                "export interface SignalConfig {\n  alpha: number\n}\n",
                "SignalConfig"
            ),
            Some(ImportedDeclaration::Interface)
        );
        assert_eq!(
            declared("export class Processor {\n}\n", "Processor"),
            Some(ImportedDeclaration::Class)
        );
        // A struct is what the loader turns into a class.
        assert_eq!(
            declared("@Component\nexport struct Probe {\n}\n", "Probe"),
            Some(ImportedDeclaration::Class)
        );
        assert_eq!(
            declared("export declare abstract class Base {\n}\n", "Base"),
            Some(ImportedDeclaration::Class)
        );
    }

    /// A type alias, an enum, a namespace, a function, a `const`: declarations that are not a class
    /// or an interface, which is what keeps `Partial<T>` reported for them.
    #[test]
    fn every_other_declaration_is_other() {
        for (text, name) in [
            ("export type Shape = { a: number };\n", "Shape"),
            ("export enum Mode {\n  Fast = 1,\n}\n", "Mode"),
            ("export const enum Flag {\n  On = 1,\n}\n", "Flag"),
            (
                "export namespace Space {\n  export interface Inner {}\n}\n",
                "Space",
            ),
            ("export default function run() {}\n", "run"),
            ("export async function later() {}\n", "later"),
            ("export const Area: number = 42;\n", "Area"),
            (
                "@Sendable export type Sendable = { a: number };\n",
                "Sendable",
            ),
        ] {
            assert_eq!(
                declared(text, name),
                Some(ImportedDeclaration::Other),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_default_export_names_what_the_import_binds() {
        // `export default class Shape` names the class, which is how a default import of a class
        // gets its answer; a bare name reads its own declaration.
        assert_eq!(
            default_export("export default class Shape {\n}\n"),
            Some(Some("Shape".to_string()))
        );
        assert_eq!(
            default_export("interface Shape {\n}\nexport default Shape;\n"),
            Some(Some("Shape".to_string()))
        );
        // An expression names nothing.
        assert_eq!(default_export("export default new Shape();\n"), Some(None));
        assert_eq!(default_export("export default 42;\n"), Some(None));
    }

    #[test]
    fn an_export_list_maps_the_source_name_to_the_exported_one() {
        let statements =
            export_statements("export { SignalConfig, Processor as SignalProcessor };\n");
        assert!(matches!(
            statements.as_slice(),
            [ExportStatement::List { pairs, from: None }]
                if pairs == &vec![
                    ("SignalConfig".to_string(), "SignalConfig".to_string()),
                    ("Processor".to_string(), "SignalProcessor".to_string()),
                ]
        ));
    }

    #[test]
    fn a_reexport_carries_its_specifier() {
        assert!(matches!(
            export_statements("export { Shape } from './Model';\n").as_slice(),
            [ExportStatement::List { from: Some(from), .. }] if from == "./Model"
        ));
        assert!(matches!(
            export_statements("export * from './Model';\n").as_slice(),
            [ExportStatement::Star { from }] if from == "./Model"
        ));
        // `export type { … } from` is the same edge.
        assert!(matches!(
            export_statements("export type { Shape } from './Model';\n").as_slice(),
            [ExportStatement::List { from: Some(from), .. }] if from == "./Model"
        ));
    }

    /// A member of a body is not a module-level declaration: `namespace N { export interface X }`
    /// must not make `X` an export of the module.
    #[test]
    fn a_nested_export_is_not_a_module_export() {
        let text = "namespace Space {\n  export interface Inner {\n    a: number\n  }\n}\n";
        assert!(declared(text, "Space").is_some());
        assert_eq!(declared(text, "Inner"), None);
    }

    /// The file-system half: a real pair from `fixtures/import-type-value` (`Model.ets` exports an
    /// interface and an enum, `Index.ets` imports both). Read-only, and the fixture is the corpus'
    /// own spelling of the edge this module follows.
    #[test]
    fn an_imported_interface_is_read_from_the_file_it_comes_from() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/import-type-value/project/src/pages");
        let index = DeclarationIndex::build(&dir, "import { Mode, Shape } from './Model';\n");
        assert_eq!(index.lookup("Shape"), Some(ImportedDeclaration::Interface));
        assert_eq!(index.lookup("Mode"), Some(ImportedDeclaration::Other));
        // A name the file does not import has no answer, and neither does one no file declares.
        assert_eq!(index.lookup("Missing"), None);
    }

    /// A default import reads the default export; a named one reads what the name is.
    #[test]
    fn a_default_import_reads_the_default_export() {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/import-forms/project/src/pages");
        // `Forms.ets` declares `export default class Shape`, `export interface Segment` and
        // `export const Area`.
        let index = DeclarationIndex::build(&dir, "import Shape from './Forms';\n");
        assert_eq!(index.lookup("Shape"), Some(ImportedDeclaration::Class));
        let index = DeclarationIndex::build(&dir, "import { Segment } from './Forms';\n");
        assert_eq!(
            index.lookup("Segment"),
            Some(ImportedDeclaration::Interface)
        );
        let index = DeclarationIndex::build(&dir, "import { Area } from './Forms';\n");
        assert_eq!(index.lookup("Area"), Some(ImportedDeclaration::Other));
    }

    /// A specifier no file answers leaves no entry: the caller keeps today's verdict rather than
    /// gaining a relaxed one.
    #[test]
    fn an_unresolved_specifier_leaves_no_entry() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/import-type-value/project/src/pages");
        for source in [
            "import { Shape } from './Nowhere';\n",
            "import { Shape } from '@ohos.app.ability.UIAbility';\n",
            "import { NotExported } from './Model';\n",
        ] {
            let index = DeclarationIndex::build(&dir, source);
            assert_eq!(index.lookup("Shape"), None, "{source:?}");
            assert_eq!(index.lookup("NotExported"), None, "{source:?}");
        }
    }
}
