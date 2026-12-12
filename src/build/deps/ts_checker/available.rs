//! available: the reference's `@Available` decorator rule (code `11706012`).
//!
//! Upstream (forward reading): `api_check_utils.js::checkAvailableDecorator` runs when the
//! checker visits a reference to a declaration that carries `@Available({ minApiVersion: … })`.
//! It compares the decorator's version with the project's compatible SDK version and, when the
//! project is older, reports `AVAILABLE_DECORATOR_WARNING` (`api_check_define.js`:
//! `"The '{0}' API is available since SDK version $SINCE1. However, the current compatible SDK
//! version is $SINCE2.\n It is recommended to use apiAvailable to safeguard API compatibility."`)
//! unless `AvailableWarningSuppressor` handles the site.
//!
//! hvolt has no checker on this path, so the rule is evaluated over text: project declarations
//! decorated with `@Available` are indexed with their version, and a reference to that name —
//! in the same file, or in a file that imports it from a relative module — is reported. The
//! suppressor chain is `suppress.rs`.
//!
//! Boundary: a name reached only through a type alias, re-export chain or a member declaration
//! is not indexed (same boundary `usage.rs` states for member-level `@since`). The rule never
//! reports a site the reference would not visit for a syntax-visible reason, and the ignored
//! shapes are listed here rather than guessed at.

use std::path::{Path, PathBuf};

use super::suppress::{self, Site};
use super::{Finding, Rule};

/// `api_check_define.js::ERROR_CODE_INFO.get(AVAILABLE_DECORATOR_WARNING).code`.
pub(crate) const AVAILABLE_CODE: &str = "11706012";

/// One project declaration decorated with `@Available`.
struct Decorated {
    source: PathBuf,
    name: String,
    min_api: String,
    /// Byte range of the decorator + declaration, skipped when looking for references.
    declaration: (usize, usize),
}

/// Every `@Available` finding for the project's sources.
pub(crate) fn findings(
    project_dir: &Path,
    sources: &[PathBuf],
    compatible_sdk_version: &str,
) -> Vec<Finding> {
    let mut decorated: Vec<Decorated> = Vec::new();
    let mut texts: Vec<(PathBuf, String)> = Vec::new();
    for source in sources {
        let Ok(text) = std::fs::read_to_string(source) else {
            continue;
        };
        decorated.extend(decorations(source, &text));
        texts.push((source.clone(), text));
    }
    if decorated.is_empty() {
        return Vec::new();
    }
    let mut findings = Vec::new();
    for (source, text) in &texts {
        let imports = relative_imports(text);
        for declaration in &decorated {
            if suppress::compare_versions(&declaration.min_api, compatible_sdk_version)
                != std::cmp::Ordering::Greater
            {
                continue;
            }
            if source != &declaration.source && !imports.contains(&declaration.name) {
                continue;
            }
            for offset in word_offsets(text, &declaration.name) {
                if source == &declaration.source
                    && offset >= declaration.declaration.0
                    && offset < declaration.declaration.1
                {
                    continue;
                }
                if text[..offset].trim_end().ends_with('.')
                    || text[..offset].trim_end().ends_with('@')
                    || in_import_statement(text, offset)
                {
                    continue;
                }
                let (line, column) = line_column(text, offset);
                let declaration_file = declaration
                    .source
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                let site = Site {
                    text,
                    offset,
                    api: &declaration.name,
                    rule: Rule::Available,
                    required: Some(&declaration.min_api),
                    declaration_file: &declaration_file,
                };
                if suppress::suppresses(&site) {
                    continue;
                }
                findings.push(Finding {
                    source: display_source(project_dir, source),
                    line,
                    column,
                    rule: Rule::Available,
                    api: declaration.name.clone(),
                    message: available_message(
                        &declaration.name,
                        &declaration.min_api,
                        compatible_sdk_version,
                    ),
                });
            }
        }
    }
    findings.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then(left.line.cmp(&right.line))
            .then(left.column.cmp(&right.column))
            .then(left.api.cmp(&right.api))
    });
    findings
}

/// The reference's sentence for `AVAILABLE_DECORATOR_WARNING`, with the template's `{0}`/`$SINCE`
/// slots filled and its newline folded to a space (the console prints one line).
pub(crate) fn available_message(api: &str, min_api: &str, compatible_sdk_version: &str) -> String {
    format!(
        "The '{api}' API is available since SDK version {min_api}. However, the current \
         compatible SDK version is {compatible_sdk_version}. It is recommended to use \
         apiAvailable to safeguard API compatibility."
    )
}

fn decorations(source: &Path, text: &str) -> Vec<Decorated> {
    let mut out = Vec::new();
    let mut from = 0_usize;
    while let Some(relative) = text[from..].find("@Available") {
        let position = from + relative;
        from = position + "@Available".len();
        let argument = decorator_arguments(text, position);
        let Some(min_api) = argument.as_deref().and_then(min_api_version) else {
            continue;
        };
        let Some((name, _)) = declared_name(text, decorator_end(text, position)) else {
            continue;
        };
        let body_end = declaration_end(text, decorator_end(text, position)).unwrap_or(position);
        out.push(Decorated {
            source: source.to_path_buf(),
            name,
            min_api,
            declaration: (position, body_end),
        });
    }
    out
}

/// The argument text of the decorator that starts at `position`.
fn decorator_arguments(text: &str, position: usize) -> Option<String> {
    let bytes = text.as_bytes();
    let open = text[position..].find('(')? + position;
    let mut depth = 0_i32;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(text[open + 1..index].to_string());
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// The byte just past the decorator's closing parenthesis (or past the name).
fn decorator_end(text: &str, position: usize) -> usize {
    let bytes = text.as_bytes();
    let Some(open) = text[position..].find('(').map(|offset| offset + position) else {
        return position + "@Available".len();
    };
    let mut depth = 0_i32;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return index + 1;
                }
            }
            _ => {}
        }
        index += 1;
    }
    bytes.len()
}

/// `minApiVersion: '18'` from an `@Available` argument.
fn min_api_version(argument: &str) -> Option<String> {
    let position = argument.find("minApiVersion")?;
    let rest = argument[position + "minApiVersion".len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let quote = rest
        .chars()
        .next()
        .filter(|character| *character == '\'' || *character == '"')?;
    let body = &rest[quote.len_utf8()..];
    let end = body.find(quote)?;
    Some(body[..end].trim().to_string())
}

/// The name a decorated declaration declares, and its byte offset.
fn declared_name(text: &str, from: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut index = from;
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        if bytes[index] == b'@' {
            index = decorator_end_text(text, index);
            continue;
        }
        if !is_identifier_start(bytes[index] as char) {
            return None;
        }
        let start = index;
        while index < bytes.len() && is_identifier_continue(bytes[index] as char) {
            index += 1;
        }
        let word = &text[start..index];
        match word {
            "export" | "default" | "declare" | "public" | "private" | "protected" | "static"
            | "async" | "abstract" | "readonly" | "override" | "get" | "set" | "class"
            | "function" | "interface" | "enum" | "struct" | "namespace" | "module" | "type"
            | "const" | "let" | "var" => continue,
            _ => return Some((word.to_string(), start)),
        }
    }
}

fn decorator_end_text(text: &str, position: usize) -> usize {
    let bytes = text.as_bytes();
    let mut index = position + 1;
    while index < bytes.len() && is_identifier_continue(bytes[index] as char) {
        index += 1;
    }
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    if index < bytes.len() && bytes[index] == b'(' {
        let Some(open) = Some(index) else {
            return index;
        };
        let mut depth = 0_i32;
        let mut cursor = open;
        while cursor < bytes.len() {
            match bytes[cursor] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return cursor + 1;
                    }
                }
                _ => {}
            }
            cursor += 1;
        }
        return bytes.len();
    }
    index
}

/// The byte just past the decorated declaration's body (its closing `}`).
fn declaration_end(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let open = text[from..].find('{').map(|offset| offset + from)?;
    let semicolon = text[from..].find(';').map(|offset| offset + from);
    if let Some(semicolon) = semicolon {
        if semicolon < open {
            return Some(semicolon + 1);
        }
    }
    let mut depth = 0_i32;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
        index += 1;
    }
    Some(bytes.len())
}

/// Names imported from a relative module (`./x`, `../y`), the only cross-file reach this scan
/// has for a project-local declaration.
fn relative_imports(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("import ") {
            continue;
        }
        let Some(specifier) = trimmed.split("from").nth(1) else {
            continue;
        };
        let specifier = specifier
            .trim()
            .trim_matches(|character| character == '\'' || character == '"' || character == ';');
        if !specifier.starts_with('.') {
            continue;
        }
        let Some(open) = trimmed.find('{') else {
            continue;
        };
        let Some(close) = trimmed[open..].find('}').map(|offset| offset + open) else {
            continue;
        };
        for name in trimmed[open + 1..close].split(',') {
            let name = name.trim().split(" as ").next().unwrap_or("").trim();
            if !name.is_empty() {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// Whether the offset sits on a line that is part of an `import …` statement.
fn in_import_statement(text: &str, offset: usize) -> bool {
    let line_start = text[..offset].rfind('\n').map_or(0, |newline| newline + 1);
    let line_end = text[offset..]
        .find('\n')
        .map_or(text.len(), |newline| offset + newline);
    let line = text[line_start..line_end].trim_start();
    line.starts_with("import ")
}

fn word_offsets(text: &str, word: &str) -> Vec<usize> {
    let mut offsets = Vec::new();
    let mut from = 0_usize;
    while let Some(relative) = text[from..].find(word) {
        let offset = from + relative;
        from = offset + word.len();
        let before_ok = text[..offset]
            .chars()
            .next_back()
            .is_none_or(|character| !is_identifier_continue(character));
        let after_ok = text[offset + word.len()..]
            .chars()
            .next()
            .is_none_or(|character| !is_identifier_continue(character));
        if before_ok && after_ok {
            offsets.push(offset);
        }
    }
    offsets
}

fn is_identifier_start(character: char) -> bool {
    character.is_ascii_alphabetic() || character == '_' || character == '$'
}

fn is_identifier_continue(character: char) -> bool {
    is_identifier_start(character) || character.is_ascii_digit()
}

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

fn display_source(project_dir: &Path, source: &Path) -> String {
    source
        .strip_prefix(project_dir)
        .unwrap_or(source)
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hvolt-available-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn run(dir: &Path, files: &[(&str, &str)], compatible: &str) -> Vec<Finding> {
        let mut sources = Vec::new();
        for (name, text) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("parent");
            }
            std::fs::write(&path, text).expect("write fixture");
            sources.push(path);
        }
        findings(dir, &sources, compatible)
    }

    #[test]
    fn a_reference_below_the_decorated_version_is_reported() {
        let dir = project("below");
        let files = [(
            "Index.ets",
            "@Available({ minApiVersion: '18' })\nexport function guarded(): void {}\nfunction use(): void {\n  guarded();\n}\n",
        )];
        let found = run(&dir, &files, "17");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].rule, Rule::Available);
        assert_eq!(found[0].api, "guarded");
        assert!(found[0].message.contains("available since SDK version 18"));
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    #[test]
    fn a_project_at_or_above_the_decorated_version_is_silent() {
        let dir = project("above");
        let files = [(
            "Index.ets",
            "@Available({ minApiVersion: '18' })\nexport function guarded(): void {}\nguarded();\n",
        )];
        assert!(run(&dir, &files, "18").is_empty());
        assert!(run(&dir, &files, "20").is_empty());
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    #[test]
    fn the_declaration_itself_is_not_a_reference() {
        let dir = project("declaration");
        let files = [(
            "Index.ets",
            "@Available({ minApiVersion: '18' })\nexport function guarded(): void {\n  return;\n}\n",
        )];
        assert!(run(&dir, &files, "17").is_empty());
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    #[test]
    fn a_cross_file_reference_needs_a_relative_import() {
        let dir = project("cross-file");
        let declared = (
            "lib.ts",
            "@Available({ minApiVersion: '18' })\nexport function guarded(): void {}\n",
        );
        let importing = (
            "Index.ets",
            "import { guarded } from './lib';\nguarded();\n",
        );
        let found = run(&dir, &[declared, importing], "17");
        assert_eq!(found.len(), 1);
        let unrelated = ("Other.ets", "guarded();\n");
        let dir2 = project("cross-file-unrelated");
        assert!(run(&dir2, &[declared, unrelated], "17").is_empty());
        std::fs::remove_dir_all(&dir).expect("clean");
        std::fs::remove_dir_all(&dir2).expect("clean");
    }

    #[test]
    fn a_suppressed_reference_is_silent() {
        let dir = project("suppressed");
        let files = [(
            "Index.ets",
            "@Available({ minApiVersion: '18' })\nexport function guarded(): void {}\nfunction use(): void {\n  // @SuppressWarnings compatibility\n  guarded();\n}\n",
        )];
        assert!(run(&dir, &files, "17").is_empty());
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    #[test]
    fn the_message_matches_the_upstream_template() {
        let message = available_message("x", "18", "17");
        assert!(message.contains("The 'x' API is available since SDK version 18."));
        assert!(message.contains("current compatible SDK version is 17."));
        assert!(!message.contains('\n'));
    }
}
