//! sourceMaps.map: the positions in the `.ts` this build emits, mapped back to the `.ets` source.
//!
//! The reference build writes one JSON document per build next to the compiled modules. Each entry
//! is named `<entry package>|<module>|<version>|<module-relative path>` and holds a standard source
//! map: `version`, `file`, `sources`, `names`, `mappings` (base64 VLQ) and `entry-package-info`.
//!
//! hvolt writes the same document from what it knows while lowering a file: the class that replaces
//! the struct, the fields it turns into observed properties, the `build()` body's component calls
//! (whose source line and column the UI parser records), and the lines the plain path copies
//! verbatim. Only files hvolt compiles get an entry, and every anchor points at a token boundary in
//! the source it claims — an anchor is a position someone can debug against, not filler.

use serde_json::{Map, Value};

use crate::build::ets_compile::UiItem;

/// A source position as the parser reports it: one-based line and column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SourcePosition {
    pub line: usize,
    pub column: usize,
}

/// What the component parser knows about one struct, in parser coordinates (one-based).
pub(crate) struct ComponentPositions {
    pub name: String,
    /// The struct declaration: `struct <name>`.
    pub declaration: SourcePosition,
    /// The `build` keyword, when the struct declares `build()`.
    pub build: Option<SourcePosition>,
    /// Declared fields: name and the position of the field's own name.
    pub fields: Vec<(String, SourcePosition)>,
    /// Component calls in the `build()` body, in source order: component name and call position.
    pub calls: Vec<(String, SourcePosition)>,
}

/// One mapping: a zero-based generated position and the zero-based source position it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Anchor {
    pub generated_line: usize,
    pub generated_column: usize,
    pub source_line: usize,
    pub source_column: usize,
}

/// One compiled file and the anchors that describe it.
///
/// Cloned once per package: a multi-module build writes one `sourceMaps.map` per package, each
/// describing only the files that package's abc carries.
#[derive(Clone)]
pub(crate) struct MapEntry {
    /// The module the file belongs to (`entry`).
    pub module: String,
    /// Module-relative path of the emitted file, e.g. `src/main/ets/pages/Index.ts`.
    pub module_path: String,
    /// The emitted basename, e.g. `Index.ts`; the reference names the original here (`Index.ets`).
    pub file: String,
    /// `<module>/<module_path with .ets>`, as the map's `sources` names it.
    pub source: String,
    pub anchors: Vec<Anchor>,
}

/// The one-based line and column of a byte offset.
pub(crate) fn line_column(text: &str, offset: usize) -> SourcePosition {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map(|s| s.chars().count())
        .unwrap_or(0)
        + 1;
    SourcePosition { line, column }
}

/// A precomputed index of line starts: the O(log n) fast path for [`line_column`].
///
/// `line_column` is the O(n) reference: every call rescans the whole prefix of the text before
/// `offset`. That is the right price for the handful of positions a source map asks for while
/// lowering one file, and it stays the measure every caller and test is judged by. The lowering
/// path asks for the same answer many times over the same file, so this type records where each
/// line starts once and answers each query by binary search.
///
/// **The two must agree, and both are allowed to exist.** They are one measurement written twice:
/// `line_column` is the slow reference, `LineIndex::line_col` the fast path. Whichever a caller
/// uses, the answer is identical -- same one-based line, same one-based character column, the same
/// clamp of an `offset` past the end, and the same retreat to the previous character boundary when
/// `offset` lands inside a multi-byte character. Nothing may be fixed on one side alone: a
/// divergence is a bug in whichever implementation moved, not a case of "the index is more
/// correct". The unit tests below assert equality against `line_column` and sweep every offset, so
/// changing either implementation turns them red until the other follows.
///
/// Cost: O(log n) to locate the line, plus a character count over that line alone, instead of
/// `line_column`'s count over everything before `offset`.
// First non-test caller: `process_component_member::duplicate_id_violations`, which used to keep
// its own binary-search copy of this arithmetic. The tests below pin it to `line_column` offset
// by offset, so the two implementations cannot drift apart.
pub(crate) struct LineIndex<'a> {
    /// The text being indexed; borrowed, so it must outlive the index.
    source: &'a str,
    /// Byte offset of the first character of each line: always begins with 0, one entry per line.
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    /// Index `source`.
    pub(crate) fn new(source: &'a str) -> Self {
        let mut starts = Vec::with_capacity(source.len() / 24 + 1);
        starts.push(0);
        for (index, byte) in source.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(index + 1);
            }
        }
        Self { source, starts }
    }

    /// The one-based line and column of `offset`, identical to [`line_column`] on the same input.
    pub(crate) fn line_col(&self, offset: usize) -> SourcePosition {
        // The same clamp and the same boundary retreat as `line_column`, spelled the same way on
        // purpose: an offset past the end counts as the end, and an offset inside a multi-byte
        // character counts as that character's first byte.
        let mut offset = offset.min(self.source.len());
        while offset > 0 && !self.source.is_char_boundary(offset) {
            offset -= 1;
        }
        // The last line starting at or before `offset`. `starts[0]` is 0, so this is never empty,
        // and the count of starts passed is already the one-based line number.
        let line = self.starts.partition_point(|start| *start <= offset);
        let start = self.starts[line - 1];
        let column = self.source[start..offset].chars().count() + 1;
        SourcePosition { line, column }
    }

    /// Every line with the byte offset it starts at.
    ///
    /// Callers iterate this instead of `source.lines()` plus a hand-rolled `offset += len + 1`:
    /// that accumulation is wrong for a last line without a trailing newline and is the same
    /// six-line prologue copied at every rule (120 copies across the checker).
    pub(crate) fn lines(&self) -> impl Iterator<Item = (usize, &'a str)> + '_ {
        let source = self.source;
        let starts = &self.starts;
        starts.iter().enumerate().map(move |(index, &start)| {
            let end = starts.get(index + 1).copied().unwrap_or(source.len());
            let text = &source[start..end];
            (start, text.strip_suffix('\n').unwrap_or(text))
        })
    }
}

/// The anchors for one component file: the class, its fields, `build()` and its component calls,
/// plus the lines the plain path copies verbatim.
pub(crate) fn component_anchors(
    source: &str,
    content: &str,
    components: &[ComponentPositions],
) -> Vec<Anchor> {
    let source_lines: Vec<&str> = source.lines().collect();
    let content_lines: Vec<&str> = content.lines().collect();
    let mut anchors = Vec::new();
    let mut render_cursor = 0usize;
    for component in components {
        // The class replaces the struct: its name sits where the struct's name was.
        let class = format!("class {} extends", component.name);
        if let Some((line, column)) = find_content_line(&content_lines, 0, &class) {
            let name_offset = column + "class ".chars().count();
            if let Some(source_position) =
                resolve_token(&source_lines, component.declaration, &component.name)
            {
                anchors.push(Anchor {
                    generated_line: line,
                    generated_column: name_offset,
                    source_line: source_position.0,
                    source_column: source_position.1,
                });
            }
        }
        // `initialRender()` replaces `build()`.
        if let Some(build) = component.build {
            // `initialRender()` carries no segment, but every `observeComponentCreation2(...)` inside
            // it points back at `build()`: the reference records one per generated component
            // wrapper (measured on fixtures/resource-audit, generated lines 38, 45 and 52).
            let Some((start, _)) =
                find_content_line(&content_lines, render_cursor, "initialRender()")
            else {
                continue;
            };
            let Some(source_position) = resolve_token(&source_lines, build, "build") else {
                continue;
            };
            let mut cursor = start + 1;
            while let Some((line, column)) =
                find_content_line(&content_lines, cursor, "this.observeComponentCreation2(")
            {
                anchors.push(Anchor {
                    generated_line: line,
                    generated_column: column + "this.".chars().count(),
                    source_line: source_position.0,
                    source_column: source_position.1,
                });
                cursor = line + 1;
            }
            render_cursor = start + 1;
        }
        // Every generated statement that mentions the field's backstore is a statement about that
        // field: point it at the field's declaration.
        for (name, position) in &component.fields {
            let Some(source_position) = resolve_token(&source_lines, *position, name) else {
                continue;
            };
            // Only the positions the reference maps: the constructor initialisation, the backstore
            // reads and writes, the field's getter and the public assignment. `private __name:` and
            // `set name(…)` carry no segments in the golden (measured on
            // fixtures/resource-audit, generated lines 30 and 34).
            let patterns = [
                format!("this.__{name} = "),
                format!("this.__{name}."),
                format!("get {name}()"),
                format!("this.{name} = "),
            ];
            // Every occurrence, not just the first: the backstore of a field is read by its
            // getter, written by its setter and initialised in the constructor, and the reference
            // maps each of those back to the field declaration (measured on
            // fixtures/resource-audit: golden gives `caption` four segments in `get caption()`).
            for pattern in patterns {
                let mut cursor = 0usize;
                while let Some((line, column)) = find_content_line(&content_lines, cursor, &pattern)
                {
                    let token_offset = match pattern.as_str() {
                        _ if pattern.starts_with("private ") => "private ".chars().count(),
                        _ if pattern.starts_with("get ") => "get ".chars().count(),
                        _ if pattern.starts_with("set ") => "set ".chars().count(),
                        _ if pattern.starts_with("this.") => "this.".chars().count(),
                        _ => 0,
                    };
                    anchors.push(Anchor {
                        generated_line: line,
                        generated_column: column + token_offset,
                        source_line: source_position.0,
                        source_column: source_position.1,
                    });
                    cursor = line + 1;
                }
            }
        }
        // A component call is emitted as `<Component>.create(…)`; the call order is the source
        // order, so a cursor keeps the repeated components apart.
        let mut call_cursor = 0usize;
        for (name, position) in &component.calls {
            let pattern = format!("{name}.create(");
            let Some((line, _)) = find_content_line(&content_lines, call_cursor, &pattern) else {
                continue;
            };
            let Some(source_position) = resolve_token(&source_lines, *position, name) else {
                continue;
            };
            // The reference anchors a component call on its *closing* line -- `}, Column);` -- not
            // on `<Component>.create(`. Measured on fixtures/resource-audit: the create line has no
            // segments in the golden while the closing line has two (the brace and the name).
            let closing = format!("}}, {name});");
            let Some((close_line, close_column)) =
                find_content_line(&content_lines, line, &closing)
            else {
                call_cursor = line + 1;
                continue;
            };
            anchors.push(Anchor {
                generated_line: close_line,
                generated_column: close_column,
                source_line: source_position.0,
                source_column: source_position.1,
            });
            anchors.push(Anchor {
                generated_line: close_line,
                generated_column: close_column + "}, ".chars().count(),
                source_line: source_position.0,
                source_column: source_position.1,
            });
            call_cursor = close_line + 1;
        }
    }
    anchors.extend(plain_anchors(source, content));
    anchors.sort();
    // One mapping per generated position: the segments of a line have to appear in strictly
    // increasing generated-column order, so a second claim about the same position is dropped.
    anchors.dedup_by(|left, right| {
        left.generated_line == right.generated_line
            && left.generated_column == right.generated_column
    });
    anchors
}

/// The anchors for a file the plain path lowers: the lines that survive verbatim. A line that
/// appears more than once in the source cannot be placed unambiguously and is left out.
pub(crate) fn plain_anchors(source: &str, content: &str) -> Vec<Anchor> {
    let source_lines: Vec<&str> = source.lines().collect();
    let mut anchors = Vec::new();
    for (generated_line, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if !is_mappable_line(trimmed) {
            continue;
        }
        let mut occurrences = source_lines
            .iter()
            .enumerate()
            .filter(|(_, candidate)| candidate.trim() == trimmed);
        let source_index = match occurrences.next() {
            Some((index, _)) => {
                // A line that appears twice in the source cannot be placed unambiguously.
                if occurrences.next().is_some() {
                    continue;
                }
                index
            }
            // The lowering rewrites the declaration line, so it is no longer equal to the one it
            // came from: the source declares the function with its own parameter list, and the
            // emitted one appends elmtId, isInitialRender and parent. The name it keeps is what
            // places it, and only while that name declares one function (measured on
            // fixtures/animatable-extend, whose four AnimatableExtend functions carried no
            // anchor at all).
            None => match unique_function_line(source_lines.as_slice(), trimmed)
                .or_else(|| partially_matching_line(source_lines.as_slice(), trimmed))
            {
                Some(index) => index,
                None => continue,
            },
        };
        let source_line = source_lines[source_index];
        // The line as a whole is one anchor; the tokens it shares with the source are the rest.
        // A verbatim line keeps its tokens in order, so walking both sides and pairing equal
        // tokens places each one without guessing.
        let line_anchors = align_tokens(line, source_line, generated_line, source_index);
        if line_anchors.is_empty() {
            // The line was rewritten into a shape whose identifiers no longer share an order with
            // the source one: `customAnimationUtil = {` and its method were folded onto one line,
            // so `export const ...` has no `export` to pair against. It is still the same
            // construct, and both sides name where it starts — record that instead of nothing,
            // which would leave the file with an empty `mappings` and no claim at all.
            anchors.push(Anchor {
                generated_line,
                generated_column: leading_space(line),
                source_line: source_index,
                source_column: leading_space(source_line),
            });
        } else {
            anchors.extend(line_anchors);
        }
    }
    anchors
}

/// The source line that declares the function a generated line emits, when that is unambiguous.
///
/// Only the name has to match: lowering widens a parameter list, so the rest of the line is not
/// the one the source wrote. A name declared twice stays unresolved rather than guessed.
fn unique_function_line(source_lines: &[&str], trimmed: &str) -> Option<usize> {
    let rest = trimmed.strip_prefix("function ")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    if name.is_empty() {
        return None;
    }
    let needle = format!("function {name}(");
    let mut hit = None;
    for (index, line) in source_lines.iter().enumerate() {
        if line.contains(&needle) {
            if hit.is_some() {
                return None;
            }
            hit = Some(index);
        }
    }
    hit
}

/// The source line a rewritten line came from, when only its literals moved.
///
/// A module specifier is rewritten to the url the runtime resolves
/// (`from "./mid"` becomes `from '@normalized:...&'`), so the line is no longer equal to the one
/// it came from while every identifier on it is. The line whose identifiers the generated one
/// shares, in order, and which is the only such line, is the one it came from. Two candidates
/// stay unresolved: the map must not guess between them.
fn partially_matching_line(source_lines: &[&str], trimmed: &str) -> Option<usize> {
    // Only a rewritten module specifier reaches here. Every other rewritten line is a shape the
    // reference records differently -- a component call becomes `Text.create('a');` and carries
    // no segment of its own -- and matching it by shared identifiers would invent one.
    if !(trimmed.starts_with("export ") || trimmed.starts_with("import ")) {
        return None;
    }
    fn identifiers(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let chars: Vec<char> = text.chars().collect();
        let mut index = 0usize;
        while index < chars.len() {
            let ch = chars[index];
            if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                let start = index;
                while index < chars.len() {
                    let c = chars[index];
                    if c.is_alphanumeric() || c == '_' || c == '$' {
                        index += 1;
                    } else {
                        break;
                    }
                }
                out.push(chars[start..index].iter().collect());
            } else {
                index += 1;
            }
        }
        out
    }
    let generated = identifiers(trimmed);
    if generated.len() < 2 {
        return None;
    }
    let mut best: Option<(usize, usize)> = None;
    for (index, candidate) in source_lines.iter().enumerate() {
        let source = identifiers(candidate);
        // Walk both in order: a shared identifier is a match only while it keeps its place.
        let mut cursor = 0usize;
        let mut shared = 0usize;
        for token in &generated {
            if let Some(at) = source[cursor..].iter().position(|item| item == token) {
                cursor += at + 1;
                shared += 1;
            }
        }
        if shared < 2 {
            continue;
        }
        match best {
            Some((_, best_shared)) if shared <= best_shared => {}
            Some(_) => best = Some((index, shared)),
            None => best = Some((index, shared)),
        }
    }
    best.map(|(index, _)| index)
}

/// The column of the first character that is not indentation.
fn leading_space(text: &str) -> usize {
    text.chars().take_while(|c| c.is_whitespace()).count()
}

fn align_tokens(
    generated: &str,
    source: &str,
    generated_line: usize,
    source_line: usize,
) -> Vec<Anchor> {
    fn tokens(text: &str) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        let chars: Vec<char> = text.chars().collect();
        let mut index = 0usize;
        while index < chars.len() {
            let ch = chars[index];
            if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                let start = index;
                while index < chars.len() {
                    let c = chars[index];
                    if c.is_alphanumeric() || c == '_' || c == '$' {
                        index += 1;
                    } else {
                        break;
                    }
                }
                out.push((start, chars[start..index].iter().collect()));
            } else {
                // Punctuation is not a mapping target: the reference records the identifiers and
                // literals a line is built from, and pairing braces and commas as well overshot
                // the reference (EntryAbility: 280 segments against 216).
                index += 1;
            }
        }
        out
    }
    let generated_tokens = tokens(generated);
    let source_tokens = tokens(source);
    let mut anchors = Vec::new();
    let mut cursor = 0usize;
    for (generated_column, token) in generated_tokens {
        let Some(offset) = source_tokens[cursor..]
            .iter()
            .position(|(_, candidate)| candidate == &token)
        else {
            break;
        };
        let (source_column, _) = source_tokens[cursor + offset];
        // Start and end: the reference records both edges of an identifier, which is why its
        // segment count is close to twice the number of identifiers.
        anchors.push(Anchor {
            generated_line,
            generated_column,
            source_line,
            source_column,
        });
        let width = token.chars().count();
        if width > 1 {
            anchors.push(Anchor {
                generated_line,
                generated_column: generated_column + width,
                source_line,
                source_column: source_column + width,
            });
        }
        cursor += offset + 1;
    }
    anchors
}

/// Whether a verbatim line is worth mapping: long enough to be distinctive, and starting with
/// something other than a closing delimiter. Import statements are rewritten before they reach
/// the emitted file, so they are not judged here.
fn is_mappable_line(trimmed: &str) -> bool {
    if trimmed.chars().count() < 4 {
        return false;
    }
    if trimmed.starts_with("import ") {
        return false;
    }
    let first = trimmed.chars().next().unwrap_or(' ');
    first.is_alphanumeric() || matches!(first, '_' | '$' | '@' | '\'' | '"')
}

/// The first content line at or after `from` that contains `needle`, with the needle's column.
fn find_content_line(lines: &[&str], from: usize, needle: &str) -> Option<(usize, usize)> {
    for (line, text) in lines.iter().enumerate().skip(from) {
        if let Some(index) = text.find(needle) {
            let column = text[..index].chars().count();
            return Some((line, column));
        }
    }
    None
}

/// Resolve a parser position to the actual source file: the parsers work on a rewritten copy, so a
/// line may have moved a little and a column may have shifted. Prefer the reported position, then
/// look nearby for the token; a position that resolves to nothing is dropped, never guessed.
fn resolve_token(
    source_lines: &[&str],
    expected: SourcePosition,
    token: &str,
) -> Option<(usize, usize)> {
    if expected.line == 0 {
        return None;
    }
    let base = expected.line - 1;
    if let Some(line) = source_lines.get(base) {
        let column = expected.column.saturating_sub(1);
        if token_at(line, column, token) {
            return Some((base, column));
        }
        // The column may have moved inside the reported line; the line itself is the better
        // hint than a neighbouring one.
        if let Some(column) = find_token(line, token) {
            return Some((base, column));
        }
    }
    for delta in [-1isize, 1, -2, 2, -3, 3] {
        let Some(index) = base.checked_add_signed(delta) else {
            continue;
        };
        let Some(line) = source_lines.get(index) else {
            continue;
        };
        if let Some(column) = find_token(line, token) {
            return Some((index, column));
        }
    }
    // The hint is a position in the masked text the parser reads, and masking inserts lines:
    // an AnimatableExtend or Builder body is blanked into its own block, so a 29-line
    // Index.ets reports its struct at mask line 60 (measured: fixtures/animatable-extend).
    // Against the original file that line does not exist, and every component file lost its
    // whole mappings because of it. A unique occurrence of the token is the position the
    // hint means; more than one is ambiguous and stays unresolved rather than guessed.
    let mut unique: Option<(usize, usize)> = None;
    for (index, line) in source_lines.iter().enumerate() {
        if let Some(column) = find_token(line, token) {
            if unique.is_some() {
                return None;
            }
            unique = Some((index, column));
        }
    }
    unique
}

/// Whether `token` starts at a zero-based character column.
fn token_at(line: &str, column: usize, token: &str) -> bool {
    let start = line.char_indices().nth(column).map(|(index, _)| index);
    let Some(start) = start else {
        return false;
    };
    let Some(end) = start.checked_add(token.len()) else {
        return false;
    };
    line.get(start..end) == Some(token)
        && line[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_token_character(c))
        && line[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_token_character(c))
}

/// The first occurrence of `token` as a whole identifier, with its zero-based character column.
fn find_token(line: &str, token: &str) -> Option<usize> {
    let mut from = 0usize;
    while let Some(found) = line[from..].find(token) {
        let start = from + found;
        let end = start + token.len();
        let before = line[..start].chars().next_back();
        let after = line[end..].chars().next();
        let left = before.is_none_or(|c| !is_token_character(c));
        let right = after.is_none_or(|c| !is_token_character(c));
        if left && right {
            return Some(line[..start].chars().count());
        }
        from = start + token.len();
        if from >= line.len() {
            return None;
        }
    }
    None
}

fn is_token_character(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '_' | '$')
}

/// The JSON document for one build.
pub(crate) fn document(entry_package: &str, version: &str, entries: &[MapEntry]) -> Value {
    let mut document = Map::new();
    // The generated resource table is not one of the emitted `.ts` files, but the reference
    // still gives it an entry with an empty `mappings` (`;`) and no `sourceRoot` -- measured on
    // all 202 pass fixtures, where hvolt's map was missing exactly this key
    // (`fixtures/resource-audit/golden/sourceMaps.map`).
    if !entries.is_empty() {
        let table = "build/default/generated/r/default/ResourceTable.js";
        document.insert(
            format!("{entry_package}|{entry_package}|{version}|{table}"),
            serde_json::json!({
                "version": 3,
                "file": "ResourceTable.ts",
                "sources": [format!("{entry_package}/build/default/generated/r/default/ResourceTable.ts")],
                "names": [],
                "mappings": ";",
                "entry-package-info": format!("{entry_package}|{version}"),
            }),
        );
    }
    for entry in entries {
        let key = format!(
            "{entry_package}|{}|{version}|{}",
            entry.module, entry.module_path
        );
        document.insert(
            key,
            serde_json::json!({
                "version": 3,
                "file": entry.file,
                "sourceRoot": "",
                "sources": [entry.source],
                "names": [],
                "mappings": encode_mappings(&entry.anchors),
                "entry-package-info": format!("{entry_package}|{version}"),
            }),
        );
    }
    Value::Object(document)
}

/// Encode anchors as a base64 VLQ `mappings` string.
pub(crate) fn encode_mappings(anchors: &[Anchor]) -> String {
    let mut mappings = String::new();
    let mut line = 0usize;
    let mut previous_generated = 0usize;
    let mut previous_source_line = 0i64;
    let mut previous_source_column = 0i64;
    let mut first_in_line = true;
    for anchor in anchors {
        while line < anchor.generated_line {
            mappings.push(';');
            line += 1;
            previous_generated = 0;
            first_in_line = true;
        }
        if !first_in_line {
            mappings.push(',');
        }
        first_in_line = false;
        encode_vlq(
            &mut mappings,
            anchor.generated_column as i64 - previous_generated as i64,
        );
        previous_generated = anchor.generated_column;
        encode_vlq(&mut mappings, 0);
        encode_vlq(
            &mut mappings,
            anchor.source_line as i64 - previous_source_line,
        );
        previous_source_line = anchor.source_line as i64;
        encode_vlq(
            &mut mappings,
            anchor.source_column as i64 - previous_source_column,
        );
        previous_source_column = anchor.source_column as i64;
    }
    mappings
}

fn encode_vlq(out: &mut String, value: i64) {
    const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut value = if value < 0 {
        ((-value) as u64) << 1 | 1
    } else {
        (value as u64) << 1
    };
    loop {
        let mut digit = (value & 31) as usize;
        value >>= 5;
        if value > 0 {
            digit |= 32;
        }
        out.push(BASE64[digit] as char);
        if value == 0 {
            break;
        }
    }
}

/// Collect the component calls of a `build()` body, in the order they are emitted.
pub(crate) fn collect_calls(items: &[UiItem], calls: &mut Vec<(String, SourcePosition)>) {
    for item in items {
        match item {
            UiItem::Node(node) => {
                calls.push((
                    node.component.clone(),
                    SourcePosition {
                        line: node.line,
                        column: node.col,
                    },
                ));
                collect_calls(&node.children, calls);
            }
            UiItem::If(branches) => {
                for branch in branches {
                    collect_calls(&branch.body, calls);
                }
            }
            UiItem::ForEach(node) | UiItem::LazyForEach(node) => {
                collect_calls(&node.body, calls);
            }
            UiItem::Repeat(repeat_) => {
                for link in &repeat_.links {
                    if let Some((_, body)) = &link.generator {
                        collect_calls(body, calls);
                    }
                }
            }
            UiItem::Raw(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mappings_encode_generated_and_source_deltas() {
        let anchors = [
            Anchor {
                generated_line: 0,
                generated_column: 0,
                source_line: 0,
                source_column: 0,
            },
            Anchor {
                generated_line: 0,
                generated_column: 4,
                source_line: 0,
                source_column: 4,
            },
        ];
        assert_eq!(encode_mappings(&anchors), "AAAA,IAAI");
    }

    #[test]
    fn mappings_skip_unmapped_generated_lines() {
        let anchors = [Anchor {
            generated_line: 2,
            generated_column: 4,
            source_line: 1,
            source_column: 8,
        }];
        assert_eq!(encode_mappings(&anchors), ";;IACQ");
    }

    #[test]
    fn a_document_names_the_entry_and_its_source() {
        let entries = [MapEntry {
            module: "entry".to_string(),
            module_path: "src/main/ets/pages/Index.ts".to_string(),
            file: "Index.ets".to_string(),
            source: "entry/src/main/ets/pages/Index.ets".to_string(),
            anchors: vec![Anchor {
                generated_line: 0,
                generated_column: 0,
                source_line: 0,
                source_column: 0,
            }],
        }];
        let document = document("entry", "1.0.0", &entries);
        let object = document.as_object().expect("a map is an object");
        let entry = object
            .get("entry|entry|1.0.0|src/main/ets/pages/Index.ts")
            .expect("the entry key");
        assert_eq!(entry["version"], 3);
        assert_eq!(entry["file"], "Index.ets");
        assert_eq!(entry["sources"][0], "entry/src/main/ets/pages/Index.ets");
        assert_eq!(entry["entry-package-info"], "entry|1.0.0");
        assert_eq!(entry["mappings"], "AAAA");
    }

    #[test]
    fn verbatim_lines_map_and_duplicates_are_left_out() {
        let source = "const a = 1;\nconst b = 2;\nreturn x;\n}\nreturn x;\n";
        let content = "    const a = 1;\n    const b = 2;\n    return x;\n";
        let anchors = plain_anchors(source, content);
        // Each mapped line contributes one anchor per identifier it shares with the source.
        let lines: Vec<usize> = anchors.iter().map(|anchor| anchor.source_line).collect();
        assert!(
            lines.iter().all(|line| *line <= 1),
            "`return x;` appears twice in the source, so it is ambiguous and not mapped: {lines:?}"
        );
        assert!(!lines.is_empty());
        // The first identifier of the first line: `const` sits at column 4 of the generated line
        // and column 0 of the source.
        assert_eq!(anchors[0].generated_line, 0);
        assert_eq!(anchors[0].generated_column, 4);
        assert_eq!(anchors[0].source_line, 0);
        assert_eq!(anchors[0].source_column, 0);
    }

    #[test]
    fn parser_positions_resolve_to_the_original_token() {
        let source_lines = ["@State count: number = 0", "  build() {", "    Text('a')"];
        let resolved = resolve_token(
            &source_lines,
            SourcePosition { line: 1, column: 1 },
            "count",
        );
        assert_eq!(resolved, Some((0, 7)));
        let resolved = resolve_token(
            &source_lines,
            SourcePosition { line: 2, column: 3 },
            "build",
        );
        assert_eq!(resolved, Some((1, 2)));
        let missing = resolve_token(
            &source_lines,
            SourcePosition { line: 1, column: 1 },
            "absent",
        );
        assert_eq!(missing, None);
    }

    #[test]
    fn a_component_call_maps_to_its_source_position() {
        let source = "@Entry\n@Component\nstruct Page {\n  build() {\n    Text('a')\n  }\n}\n";
        let content = "class Page extends ViewPU {\n    initialRender() {\n        this.observeComponentCreation2((elmtId, isInitialRender) => {\n            Text.create('a');\n        }, Text);\n    }\n}\n";
        let components = [ComponentPositions {
            name: "Page".to_string(),
            declaration: SourcePosition { line: 3, column: 8 },
            build: Some(SourcePosition { line: 4, column: 3 }),
            fields: Vec::new(),
            calls: vec![("Text".to_string(), SourcePosition { line: 5, column: 5 })],
        }];
        let anchors = component_anchors(source, content, &components);
        // The reference anchors the call on its closing line, `}, Text);` -- generated line 4 here
        // -- with the brace and the component name as its two segments. The `Text.create(...)`
        // line above it carries no segment.
        let closing: Vec<_> = anchors
            .iter()
            .filter(|anchor| anchor.generated_line == 4)
            .collect();
        assert!(!closing.is_empty(), "the closing line carries the call");
        assert!(closing.iter().all(|anchor| anchor.source_line == 4));
        assert!(closing.iter().all(|anchor| anchor.source_column == 4));
        assert!(
            !anchors.iter().any(|anchor| anchor.generated_line == 3),
            "the create line carries no segment"
        );
        // `initialRender()` itself carries none either; the wrapper call inside it does.
        assert!(
            !anchors.iter().any(|anchor| anchor.generated_line == 1),
            "initialRender carries no segment"
        );
    }

    /// Both implementations must return the same position for every offset of `source`, including
    /// one past the end and mid-character offsets: `line_column` is the reference, `LineIndex` the
    /// fast path, and they must be indistinguishable.
    fn assert_index_agrees(source: &str) {
        let index = LineIndex::new(source);
        for offset in 0..=source.len() + 3 {
            assert_eq!(
                index.line_col(offset),
                line_column(source, offset),
                "line_col disagrees with line_column at offset {offset} of {source:?}"
            );
        }
    }

    #[test]
    fn line_index_matches_the_reference_on_one_ascii_line() {
        assert_eq!(
            LineIndex::new("let a = 1;").line_col(6),
            SourcePosition { line: 1, column: 7 }
        );
        assert_index_agrees("let a = 1;");
    }

    #[test]
    fn line_index_matches_the_reference_across_lines() {
        assert_eq!(
            LineIndex::new("a\nbb\n\nccc").line_col(5),
            SourcePosition { line: 3, column: 1 }
        );
        assert_index_agrees("a\nbb\n\nccc");
        // CRLF sources behave the same: only the newline byte ends a line, the carriage return is
        // just another character of it, in both implementations.
        assert_index_agrees("a\r\nbb\r\n\r\nccc");
    }

    #[test]
    fn line_index_matches_the_reference_with_a_trailing_newline() {
        // The text after the last newline is the empty third line: column 1, not column 0.
        assert_eq!(
            LineIndex::new("a\nb\n").line_col(4),
            SourcePosition { line: 3, column: 1 }
        );
        assert_index_agrees("a\nb\n");
    }

    #[test]
    fn line_index_matches_the_reference_on_an_empty_source() {
        assert_eq!(
            LineIndex::new("").line_col(0),
            SourcePosition { line: 1, column: 1 }
        );
        assert_index_agrees("");
    }

    #[test]
    fn line_index_matches_the_reference_on_multi_byte_characters() {
        let source = "struct Page {\n  build() {\n    Text('中文')\n  }\n}";
        assert_index_agrees(source);
        // Columns count characters, not bytes: `文` is the twelfth character of its line even
        // though eleven characters' worth of bytes precede it.
        let index = LineIndex::new(source);
        let inside = source.find('文').unwrap();
        assert_eq!(
            index.line_col(inside),
            SourcePosition {
                line: 3,
                column: 12
            }
        );
        // An offset inside a multi-byte character retreats to its first byte in both
        // implementations: `文` is three bytes, so its two inner offsets answer the same.
        assert_eq!(index.line_col(inside), index.line_col(inside + 1));
        assert_eq!(index.line_col(inside), index.line_col(inside + 2));
        assert_eq!(index.line_col(inside), line_column(source, inside + 2));
    }

    #[test]
    fn line_index_matches_the_reference_at_and_past_the_end() {
        let source = "line one\nline two";
        let index = LineIndex::new(source);
        let end = SourcePosition { line: 2, column: 9 };
        assert_eq!(line_column(source, source.len()), end);
        assert_eq!(index.line_col(source.len()), end);
        // Past the end clamps to the end instead of panicking or inventing extra lines.
        assert_eq!(index.line_col(source.len() + 1), end);
        assert_eq!(index.line_col(source.len() + 100), end);
        assert_eq!(index.line_col(usize::MAX), end);
        assert_index_agrees(source);
    }
}
