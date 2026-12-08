// process_visual: a `.visual` file beside a page replaces the entry component's `build()`.
//
// Mirror of ets-loader `lib/process_visual.js` and `codegen/codegen_ets.js::genETS`.
//
// The reference derives the visual root itself — `aceSuperVisualPath` is
// `path.resolve(moduleModel.getSourceRootByTargetName(target), "supervisual")`
// (`hvigor-ohos-plugin/src/tasks/abstract/abstract-compile-node.js`), computed for every
// module, never read from `module.json5` — so the pass is not gated by an option and the only
// trigger is a `.visual` file existing. `findVisualFile` then maps a page under
// `<module>/src/main/ets` onto the same relative path under `<module>/src/main/supervisual`.
// A hvolt member keeps its sources at the ets root, so the member's own `supervisual/` is that
// root's sibling: `<member>/supervisual` when the member has one, else the project's.
//
// Then, per file, the reference reads the `.visual`, turns it into ETS through `genETS`, and
// splices the result into the page **source text** before anything else reads it — both the
// type checker (`parseVisual`) and the transform (`visualTransform`) see the spliced text. The
// splice happens at four fixed points plus one replacement:
//
//   · `etsImport`     after the import block, before the first statement;
//   · `etsVariable`/`etsFunction`  just before the component struct;
//   · `build`         after the `{` of the empty `build()` body;
//   · `aboutToAppear` after an existing `aboutToAppear`, else inserted before the struct's end.
//
// The `build()` body must be empty for a page that has a visual file; otherwise the reference
// reports "when the corresponding visual file exists, the build function of the entry component
// must be empty." and leaves the source alone.
//
// What is ported, and what is not
// ------------------------------
// The codegen here produces the `build` snippet only. `etsImport` / `etsVariable` /
// `etsFunction` / `aboutToAppear` stay empty, which is what `genETS` produces for a model made
// of built-in tags — the other four slots are filled for custom components and media queries,
// and no measurement covers them yet. The four splice points are therefore not implemented;
// `build` is the only slot this port can fill, and the models below are the ones it fills it for.
//
// Measured against `genETS` itself (26.0.0 SDK, one node process per case, because the reference
// keeps its instance in module state and a later file inherits an earlier one):
//
//   `{}`                                            → `    Div()`
//   `{"version":"1.0.0","type":"ets","children":[]}` → `    Div()`   (the keys are not read)
//   column{ text("…") }                             → `    Column() {\n      Text("…")\n    }`
//   row{ text, text } inside column                 → nested, two levels of 2-space indent
//   text without `content`                          → `    Text()`
//   property `width: "100%"`                        → `.width("100%")` on its own line
//   ETS text in the `.visual`                       → "Visual file is damaged"
//   a `visualModel` that is not the serializer's `{"dataType":"VisualModel"…}` encoding
//                                                   → "Visual model in visual file is damaged"
//
// The reference's `VisualVersion` check accepts `^[1-9][0-9]*$` up to 12; an absent document
// keeps its default (`"12"`), which is why `{}` passes. A version-1 file keeps its model in
// `content`; that conversion is not ported and a version-1 file yields the default model.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The diagnostics, verbatim from `codegen_ets.js::errorMap` and `process_visual.js`.
pub(crate) const DAMAGED: &str = "Visual file is damaged";
pub(crate) const VERSION_MISMATCH: &str = "Version number of visual file does not match";
pub(crate) const MODEL_DAMAGED: &str = "Visual model in visual file is damaged";
pub(crate) const BUILD_NOT_EMPTY: &str =
    "when the corresponding visual file exists, the build function of the entry component must be empty.";

/// The highest `VisualVersion` the reference's codegen knows (`codegen_ets.js::visualVersion`).
const VISUAL_VERSION: u32 = 12;

/// The default document's version, kept when a file names no document (`{}`).
const DEFAULT_VERSION: &str = "12";

/// What `genETS` returns: the snippets to splice, and the diagnostic when the file is unusable.
pub(crate) struct Generated {
    /// The `build()` body the model makes, indented for insertion inside `build() {`.
    /// Empty when the file carries a diagnostic — the reference resets the whole result then.
    pub(crate) build: String,
    pub(crate) error: Option<&'static str>,
}

/// One node of the visual model, as far as the codegen needs it.
struct Model {
    /// The `type` the model names: `column`, `list-item`, `text`.
    tag: String,
    /// The `property` map, in the file's order.
    properties: Vec<(String, String)>,
    children: Vec<Model>,
}

impl Model {
    /// The default instance's model: a `div` wrapper with nothing in it.
    fn wrapper() -> Self {
        Self {
            tag: "div".to_string(),
            properties: Vec::new(),
            children: Vec::new(),
        }
    }

    /// `Tag` as the reference spells it: each `-`-separated segment capitalised
    /// (`list-item` → `ListItem`, `my-comp` → `MyComp`).
    fn ets_tag(&self) -> String {
        self.tag.split('-').map(capitalize).collect()
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// `background-color` → `backgroundColor`: the attribute name the reference emits for a
/// `property` key.
fn attribute_name(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for (index, segment) in key.split('-').enumerate() {
        if index == 0 {
            out.push_str(segment);
        } else {
            out.push_str(&capitalize(segment));
        }
    }
    out
}

/// A string literal in the shape `StringWriter` prints: double quotes, `"` and `\` escaped.
fn string_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The reference's `findVisualFile`: the visual root keeps the page's path below the ets root,
/// with the extension swapped. Empty/ext `None` when the page is not an `.ets` file.
pub(crate) fn find_visual_file(
    page: &Path,
    ets_root: &Path,
    supervisual_root: &Path,
) -> Option<PathBuf> {
    let rel = page.strip_prefix(ets_root).ok()?;
    // The reference requires `.ets`: a `.ts` sibling has no visual (`/^\.ets$/`).
    if rel.extension().and_then(|ext| ext.to_str()) != Some("ets") {
        return None;
    }
    let candidate = supervisual_root.join(rel).with_extension("visual");
    candidate.is_file().then_some(candidate)
}

/// The module's visual root: `<member>/supervisual`, else the project's own — the same fallback
/// `emit-layout.py::module_resources` uses for `resources/`, because `<member>` mirrors
/// `<module>/src/main/ets` and the project root mirrors `<module>/src/main`.
pub(crate) fn supervisual_root(ets_root: &Path) -> Option<PathBuf> {
    let own = ets_root.join("supervisual");
    if own.is_dir() {
        return Some(own);
    }
    let sibling = ets_root.parent()?.join("supervisual");
    sibling.is_dir().then_some(sibling)
}

/// `genETS`: the model in `text` becomes the snippet `build()` gets.
pub(crate) fn gen_ets(text: &str) -> Generated {
    let damaged = Generated {
        build: String::new(),
        error: Some(DAMAGED),
    };
    // `deserialize`: `JSON.parse` throws on anything that is not JSON, including ETS text.
    let Ok(document) = serde_json::from_str::<Value>(text) else {
        return damaged;
    };
    if !document.is_object() {
        // `JSON.parse("null")` is not an error, but `JSON.parse(e).VisualVersion` throws on it,
        // which the reference catches as a damaged file.
        return damaged;
    }
    // A version-1 file keeps its tree in `content`; the conversion is not ported (see the
    // header), so the model falls back to the default wrapper.
    let version_1 = document.get("VisualVersion").and_then(Value::as_str) == Some("1");
    let version = document
        .get("document")
        .and_then(|document| document.get("VisualVersion"))
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_VERSION);
    if !valid_version(version) {
        return Generated {
            build: String::new(),
            error: Some(VERSION_MISMATCH),
        };
    }
    let model = match document.get("visualModel") {
        None => Model::wrapper(),
        Some(value) if version_1 => match read_model(value) {
            Some(model) => model,
            None => Model::wrapper(),
        },
        Some(value) => match read_model(value) {
            Some(model) => model,
            None => {
                return Generated {
                    build: String::new(),
                    error: Some(MODEL_DAMAGED),
                }
            }
        },
    };
    let mut build = String::new();
    gen_tag(&model, 2, &mut build);
    Generated { build, error: None }
}

/// `^[1-9][0-9]*$`, and no newer than the codegen knows. Absent = the default document.
fn valid_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    if bytes.first() != Some(&b'1') && !bytes.first().is_some_and(|b| (b'2'..=b'9').contains(b)) {
        return false;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return false;
    }
    version
        .parse::<u32>()
        .is_ok_and(|number| number <= VISUAL_VERSION)
}

/// One `VisualModel`, in the serializer's own encoding: `{"dataType":"VisualModel","value":{…}}`.
///
/// A model that is not encoded that way is a plain object by the time the reference's codegen
/// reaches it, so `.accept()` is not a function and the whole file is "damaged". The same holds
/// for `property` (a `{"dataType":"Map"…}`) and for every child, which is why each of the three
/// reads below returns `None` rather than a default.
fn read_model(value: &Value) -> Option<Model> {
    if value.get("dataType").and_then(Value::as_str) != Some("VisualModel") {
        return None;
    }
    let inner = value.get("value")?;
    let tag = inner.get("type")?.as_str()?.to_string();
    let properties = match inner.get("property") {
        None => Vec::new(),
        Some(properties) => read_map(properties)?,
    };
    let children = match inner.get("children") {
        None => Vec::new(),
        Some(children) => {
            let mut out = Vec::new();
            for child in children.as_array()? {
                out.push(read_model(child)?);
            }
            out
        }
    };
    Some(Model {
        tag,
        properties,
        children,
    })
}

/// A `{"dataType":"Map","value":{…}}` whose values are strings. The reference's values are
/// typed per property (numbers, dimensions, enums); this port keeps the file's text, which is
/// what the quoted-literal shape below prints.
fn read_map(value: &Value) -> Option<Vec<(String, String)>> {
    if value.get("dataType").and_then(Value::as_str) != Some("Map") {
        return None;
    }
    let entries = value.get("value")?.as_object()?;
    let mut out = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let text = match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        out.push((key.clone(), text));
    }
    Some(out)
}

/// Properties the layout consumes instead of emitting: the reference reads `flex-direction`
/// and drops it, so a model carrying it produces no `.flexDirection(…)` (measured on `div`,
/// `column` and `row`).
const CONTAINER_PROPERTIES: &[&str] = &["flex-direction"];

/// The argument a tag is called with: `text` takes `content`, `image` takes `src` or `content`.
/// Everything else is called bare.
fn argument_property(tag: &str) -> Option<&'static str> {
    match tag {
        "Text" => Some("content"),
        "Image" => Some("src"),
        _ => None,
    }
}

/// `depth` is the indent level: the writer starts at 2 (four spaces) because the snippet lands
/// inside `build() {`, and every nesting level adds one.
///
/// Order is the reference's: the call, then a children block if the node has children, then one
/// `.attribute("value")` per remaining property at `depth + 1`. Measured: `Column()` followed by
/// the block and then `.width("100%")`, and `Column()` followed straight by `.width("100%")`
/// when there is no block.
fn gen_tag(model: &Model, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    let tag = model.ets_tag();
    let argument = argument_property(&tag).and_then(|key| {
        model
            .properties
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| string_literal(value))
    });
    out.push_str(&indent);
    out.push_str(&tag);
    out.push('(');
    if let Some(argument) = argument {
        out.push_str(&argument);
    }
    out.push(')');
    if !model.children.is_empty() {
        out.push_str(" {\n");
        for child in &model.children {
            gen_tag(child, depth + 1, out);
            out.push('\n');
        }
        out.push_str(&indent);
        out.push('}');
    }
    let consumed = argument_property(&tag);
    for (key, value) in &model.properties {
        if CONTAINER_PROPERTIES.contains(&key.as_str()) {
            continue;
        }
        if consumed.is_some_and(|name| name == key) {
            continue;
        }
        out.push('\n');
        out.push_str(&"  ".repeat(depth + 1));
        out.push('.');
        out.push_str(&attribute_name(key));
        out.push('(');
        out.push_str(&string_literal(value));
        out.push(')');
    }
}

/// One splice the source takes.
struct Splice {
    /// Byte offset to insert at.
    at: usize,
    text: String,
}

/// `process_visual.js::visualTransform`: the text every later stage reads, and the canonical
/// diagnostics the file produced.
///
/// `file` is the name the diagnostics carry (`ets/pages/Index.ets`); `visual` is the `.visual`
/// the page resolves to. The reference reports these two diagnostics against a position it never
/// prints (`1 ERROR: ArkTS:ERROR File: <path>` and the message on the next line), which the
/// oracle's canonical form cannot carry, so they are file-level here (`-:-`).
/// One canonical visual finding. [`Display`] renders the reference's exact line; the fields
/// stay available to the build's structured record, which never re-parses that line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VisualDiagnostic {
    pub(crate) file: String,
    pub(crate) message: &'static str,
}

impl std::fmt::Display for VisualDiagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "ERROR - {}:-:- {}", self.file, self.message)
    }
}

pub(crate) fn apply(file: &str, source: &str, visual: &Path) -> (String, Vec<VisualDiagnostic>) {
    let Ok(text) = std::fs::read_to_string(visual) else {
        return (source.to_string(), Vec::new());
    };
    let generated = gen_ets(&text);
    let mut diagnostics = Vec::new();
    if let Some(error) = generated.error {
        diagnostics.push(VisualDiagnostic {
            file: file.to_string(),
            message: error,
        });
    }
    // Even a damaged file runs the scan: the reference's `getVisualContent` hands back the
    // reset (empty) snippet rather than `null`, so the empty-`build()` contract is still
    // checked — measured: ETS text in a `.visual` beside a non-empty `build()` reports both
    // messages (`COMPILE RESULT:FAIL {ERROR:3}`).
    let mut splices = Vec::new();
    for build in build_methods(source) {
        if !build.empty_body {
            diagnostics.push(VisualDiagnostic {
                file: file.to_string(),
                message: BUILD_NOT_EMPTY,
            });
            continue;
        }
        if generated.build.is_empty() {
            continue;
        }
        splices.push(Splice {
            at: build.body_open + 1,
            text: format!("\n{}\n", generated.build),
        });
    }
    if splices.is_empty() {
        return (source.to_string(), diagnostics);
    }
    // Ascending offsets stay valid if every insertion is shifted by the ones before it.
    splices.sort_by_key(|splice| splice.at);
    let mut out =
        String::with_capacity(source.len() + splices.iter().map(|s| s.text.len()).sum::<usize>());
    let mut cursor = 0usize;
    for splice in splices {
        if splice.at < cursor {
            continue;
        }
        out.push_str(&source[cursor..splice.at]);
        out.push_str(&splice.text);
        cursor = splice.at;
    }
    out.push_str(&source[cursor..]);
    (out, diagnostics)
}

/// One `build()` method of one component `struct`, and how empty its body is.
struct BuildMethod {
    /// Offset of the `{` that opens the body: the snippet goes right after it.
    body_open: usize,
    /// The reference's own emptiness test: the method's text with ASCII spaces, `\r` and `\n`
    /// removed has to read `build(){}` — a tab therefore makes the body non-empty, which is the
    /// reference's behaviour and not a choice of this port.
    empty_body: bool,
}

/// Every `build` method of every `struct` in the source.
///
/// The reference walks the parsed statements of the file (`StructDeclaration` → members →
/// `MethodDeclaration` named `build`); the token stream gives the same set without an ETS
/// parser, which this tree does not have.
fn build_methods(source: &str) -> Vec<BuildMethod> {
    let tokens = crate::build::lex::tokenize(source);
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens[index];
        if token.kind == crate::build::lex::Kind::Ident && token.text == "struct" {
            // `struct Name { … }`: the next `{` opens the body.
            let mut open = index + 1;
            while open < tokens.len() && !tokens[open].is_punct('{') {
                open += 1;
            }
            if open >= tokens.len() {
                break;
            }
            let Some(close) = crate::build::lex::matching_delimiter(source, tokens[open].start)
            else {
                break;
            };
            collect_builds(source, &tokens, open + 1, close, &mut out);
            index = open + 1;
            continue;
        }
        index += 1;
    }
    out
}

/// The `build` methods directly inside the struct body that starts at token `from` and ends at
/// byte `close`. Nested blocks are skipped: a `build` inside a method of the same name is not a
/// component's.
fn collect_builds(
    source: &str,
    tokens: &[crate::build::lex::Token<'_>],
    from: usize,
    close: usize,
    out: &mut Vec<BuildMethod>,
) {
    let mut index = from;
    while index < tokens.len() {
        let token = tokens[index];
        if token.start >= close {
            return;
        }
        if token.kind == crate::build::lex::Kind::Ident && token.text == "build" {
            // `build()` — the name is followed by its parameter list and then the body.
            let mut cursor = index + 1;
            if cursor < tokens.len() && tokens[cursor].is_punct('(') {
                if let Some(params_end) =
                    crate::build::lex::matching_delimiter(source, tokens[cursor].start)
                {
                    cursor += 1;
                    while cursor < tokens.len() && tokens[cursor].start <= params_end {
                        cursor += 1;
                    }
                    if cursor < tokens.len() && tokens[cursor].is_punct('{') {
                        let body_open = tokens[cursor].start;
                        if let Some(body_close) =
                            crate::build::lex::matching_delimiter(source, body_open)
                        {
                            let text = &source[token.start..=body_close];
                            let squeezed: String = text
                                .chars()
                                .filter(|ch| !matches!(ch, ' ' | '\r' | '\n'))
                                .collect();
                            out.push(BuildMethod {
                                body_open,
                                empty_body: squeezed == "build(){}",
                            });
                        }
                        index = cursor + 1;
                        continue;
                    }
                }
            }
        }
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch directory that deletes itself when the test finishes.
    ///
    /// The name carries the pid because `/tmp` outlives a run: a fixed name made the second
    /// `cargo test` see the files the first one wrote, and "no visual file yet" then asserted
    /// against a file that was already there.
    ///
    /// `name` must also be unique **per test**: tests run concurrently in one process, so two
    /// tests sharing a name share a directory and overwrite each other's `Index.visual`. Three
    /// splice tests did exactly that, and one of them failed intermittently.
    ///
    /// The `Drop` matters as much as the name: these directories used to be left behind, and
    /// `/tmp` had accumulated 1810 of them (3.7 GB) across runs.
    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl std::ops::Deref for Scratch {
        type Target = std::path::Path;
        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl AsRef<std::path::Path> for Scratch {
        fn as_ref(&self) -> &std::path::Path {
            &self.0
        }
    }

    fn scratch(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("hvolt-visual-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// The reference's own output, measured from `codegen_ets.js::genETS` in a fresh node
    /// process per case (the module keeps its instance in state, so a shared process leaks).
    fn build_of(text: &str) -> String {
        gen_ets(text).build
    }

    fn error_of(text: &str) -> Option<&'static str> {
        gen_ets(text).error
    }

    const VISUAL_PAGE: &str = r###"{
  "document": {"VisualVersion": "12", "type": "ETS", "path": "", "custom": false},
  "visualModel": {
    "dataType": "VisualModel",
    "value": {
      "id": "wrapper",
      "type": "column",
      "property": {"dataType": "Map", "value": {"flex-direction": "column"}},
      "children": [
        {
          "dataType": "VisualModel",
          "value": {
            "id": "t1",
            "type": "text",
            "property": {"dataType": "Map", "value": {"content": "from visual"}},
            "children": []
          }
        }
      ]
    }
  },
  "formData": {}
}"###;

    /// `{}` leaves the default document and the default `div` wrapper: the snippet is `Div()`.
    #[test]
    fn an_empty_object_is_the_default_wrapper() {
        assert_eq!(build_of("{}"), "    Div()");
        assert_eq!(error_of("{}"), None);
    }

    /// `{"version":"1.0.0","type":"ets","children":[]}` reads none of its keys — `deserialize`
    /// only copies the six the instance models — so it is the same default wrapper.
    #[test]
    fn a_model_file_with_no_document_is_the_default_wrapper() {
        let text = r###"{"version":"1.0.0","type":"ets","children":[]}"###;
        assert_eq!(build_of(text), "    Div()");
        assert_eq!(error_of(text), None);
    }

    /// A container with a `text` child, which is what a real `.visual` compiles to.
    #[test]
    fn a_container_and_a_text_child() {
        assert_eq!(
            build_of(VISUAL_PAGE),
            "    Column() {\n      Text(\"from visual\")\n    }"
        );
    }

    /// Two nesting levels: each level adds one indent.
    #[test]
    fn nesting_adds_one_indent_per_level() {
        let text = r###"{"document":{"VisualVersion":"12"},
          "visualModel":{"dataType":"VisualModel","value":{"type":"column",
            "property":{"dataType":"Map","value":{}},
            "children":[{"dataType":"VisualModel","value":{"type":"row",
              "property":{"dataType":"Map","value":{}},
              "children":[
                {"dataType":"VisualModel","value":{"type":"text","property":{"dataType":"Map","value":{"content":"x"}},"children":[]}},
                {"dataType":"VisualModel","value":{"type":"text","property":{"dataType":"Map","value":{"content":"y"}},"children":[]}}]}}]}}}"###;
        assert_eq!(
            build_of(text),
            "    Column() {\n      Row() {\n        Text(\"x\")\n        Text(\"y\")\n      }\n    }"
        );
    }

    /// `text` without `content` is called with no argument at all.
    #[test]
    fn a_text_without_content_takes_no_argument() {
        let text = r###"{"document":{"VisualVersion":"12"},"visualModel":{"dataType":"VisualModel","value":{"type":"column","property":{"dataType":"Map","value":{}},"children":[{"dataType":"VisualModel","value":{"type":"text","property":{"dataType":"Map","value":{}},"children":[]}}]}}}"###;
        assert_eq!(build_of(text), "    Column() {\n      Text()\n    }");
    }

    /// A property becomes `.attribute("value")` one line down, its name camel-cased.
    #[test]
    fn attributes_are_camel_cased_and_quoted() {
        let text = r###"{"document":{"VisualVersion":"12"},"visualModel":{"dataType":"VisualModel","value":{"type":"column","property":{"dataType":"Map","value":{"width":"100%","background-color":"#ff0000"}},"children":[]}}}"###;
        assert_eq!(
            build_of(text),
            "    Column()\n      .width(\"100%\")\n      .backgroundColor(\"#ff0000\")"
        );
    }

    /// `list-item` is `ListItem`: every `-`-separated segment is capitalised.
    #[test]
    fn a_hyphenated_tag_is_capitalised_per_segment() {
        let text = r###"{"document":{"VisualVersion":"12"},"visualModel":{"dataType":"VisualModel","value":{"type":"list-item","property":{"dataType":"Map","value":{}},"children":[]}}}"###;
        assert_eq!(build_of(text), "    ListItem()");
    }

    /// `flex-direction` is a container property the layout consumes: the reference drops it, so
    /// `div` with `flex-direction: column` stays `Div()` and gains no `.flexDirection(…)`.
    #[test]
    fn flex_direction_is_consumed_by_the_layout() {
        let text = r###"{"document":{"VisualVersion":"12"},"visualModel":{"dataType":"VisualModel","value":{"type":"div","property":{"dataType":"Map","value":{"flex-direction":"row"}},"children":[]}}}"###;
        assert_eq!(build_of(text), "    Div()");
    }

    /// ETS text is not JSON: the file is damaged, and nothing is spliced.
    #[test]
    fn ets_text_in_the_visual_file_is_damaged() {
        let text = "@Entry\n@Component\nstruct V {\n  build() {}\n}\n";
        assert_eq!(error_of(text), Some(DAMAGED));
        assert_eq!(build_of(text), "");
    }

    /// A `visualModel` that is not the serializer's encoding is "damaged" — the reference's
    /// codegen calls `.accept()` on a plain object.
    #[test]
    fn a_plain_object_model_is_damaged() {
        let text = r###"{"document":{"VisualVersion":"12"},"visualModel":{"id":"w","type":"column","property":[],"children":[]}}"###;
        assert_eq!(error_of(text), Some(MODEL_DAMAGED));
    }

    /// `property` has to be the `Map` encoding as well.
    #[test]
    fn a_plain_object_property_is_damaged() {
        let text = r###"{"document":{"VisualVersion":"12"},"visualModel":{"dataType":"VisualModel","value":{"type":"column","property":{"width":"100%"},"children":[]}}}"###;
        assert_eq!(error_of(text), Some(MODEL_DAMAGED));
    }

    /// A version the codegen does not know, and a version that is not a number at all.
    #[test]
    fn an_unknown_version_is_reported() {
        for text in [
            r###"{"document":{"VisualVersion":"13"}}"###,
            r###"{"document":{"VisualVersion":"1.0.0"}}"###,
            r###"{"document":{"VisualVersion":"0"}}"###,
        ] {
            assert_eq!(error_of(text), Some(VERSION_MISMATCH), "{text}");
        }
        for text in [
            r###"{"document":{"VisualVersion":"12"}}"###,
            r###"{"document":{}}"###,
        ] {
            assert_eq!(error_of(text), None, "{text}");
        }
    }

    /// The splice: the snippet lands inside the empty `build()` body, one line down.
    #[test]
    fn an_empty_build_body_takes_the_snippet() {
        let dir = scratch("splice-empty");
        std::fs::create_dir_all(&dir).unwrap();
        let visual = dir.join("Index.visual");
        std::fs::write(&visual, VISUAL_PAGE).unwrap();
        let source = "@Entry\n@Component\nstruct P {\n  build() {}\n}\n";
        let (out, diagnostics) = apply("ets/pages/Index.ets", source, &visual);
        assert!(diagnostics.is_empty());
        assert_eq!(
            out,
            // The insertion is the reference's: the snippet plus a newline goes right after
            // the body's `{`, so the original closing brace keeps its own indentation. The
            // printer re-indents the whole program afterwards, which is why the emitted
            // `.ts` reads as if it had been laid out.
            "@Entry\n@Component\nstruct P {\n  build() {\n    Column() {\n      Text(\"from visual\")\n    }\n}\n}\n"
        );
    }

    /// A non-empty `build()` is the reference's hard error, and the source is left alone.
    #[test]
    fn a_non_empty_build_is_reported_and_the_source_is_kept() {
        let dir = scratch("splice-nonempty");
        std::fs::create_dir_all(&dir).unwrap();
        let visual = dir.join("Index.visual");
        std::fs::write(&visual, VISUAL_PAGE).unwrap();
        let source = "@Entry\n@Component\nstruct P {\n  build() {\n    Column() {}\n  }\n}\n";
        let (out, diagnostics) = apply("ets/pages/Index.ets", source, &visual);
        assert_eq!(out, source);
        let rendered: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
        assert_eq!(
            rendered,
            vec![format!("ERROR - ets/pages/Index.ets:-:- {BUILD_NOT_EMPTY}")]
        );
    }

    /// A damaged file still checks the empty-`build()` contract: the reference hands the reset
    /// snippet back rather than nothing, so both messages appear.
    #[test]
    fn a_damaged_file_still_reports_a_non_empty_build() {
        let dir = scratch("splice-damaged");
        std::fs::create_dir_all(&dir).unwrap();
        let visual = dir.join("Damaged.visual");
        std::fs::write(&visual, "@Entry\n@Component\nstruct V {\n  build() {}\n}\n").unwrap();
        let source = "@Entry\n@Component\nstruct P {\n  build() {\n    Column() {}\n  }\n}\n";
        let (out, diagnostics) = apply("ets/pages/Index.ets", source, &visual);
        assert_eq!(out, source);
        let rendered: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
        assert_eq!(
            rendered,
            vec![
                format!("ERROR - ets/pages/Index.ets:-:- {DAMAGED}"),
                format!("ERROR - ets/pages/Index.ets:-:- {BUILD_NOT_EMPTY}"),
            ]
        );
    }

    /// The visual root and the lookup: a page under the ets root finds the `.visual` at the same
    /// relative path under `<member>/supervisual`.
    #[test]
    fn the_visual_file_mirrors_the_page_path() {
        let dir = scratch("lookup");
        let ets = dir.join("src");
        let pages = ets.join("pages");
        std::fs::create_dir_all(&pages).unwrap();
        let page = pages.join("Index.ets");
        std::fs::write(&page, "").unwrap();
        assert_eq!(
            find_visual_file(&page, &ets, &ets.join("supervisual")),
            None
        );
        let visual = ets.join("supervisual/pages/Index.visual");
        std::fs::create_dir_all(visual.parent().unwrap()).unwrap();
        std::fs::write(&visual, "{}").unwrap();
        assert_eq!(supervisual_root(&ets), Some(ets.join("supervisual")));
        assert_eq!(
            find_visual_file(&page, &ets, &ets.join("supervisual")),
            Some(visual)
        );
        // A `.ts` page has no visual sibling: the reference's `findVisualFile` requires `.ets`.
        let ts = pages.join("Helper.ts");
        std::fs::write(&ts, "").unwrap();
        assert_eq!(find_visual_file(&ts, &ets, &ets.join("supervisual")), None);
    }
}
