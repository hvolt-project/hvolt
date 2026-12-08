// ets_resources: resolve `$r('app.<type>.<name>')` against restool's id table.
//
// The loader replaces each `$r` call with a plain object literal carrying the resource id,
// its type code, and the owning bundle and module; `es2abc` then folds that into a
// `createobjectwithbuffer` instruction. Measured on a real page:
//
//   $r('app.string.module_desc')  ->  { "id": 16777222, "type": 10003, params: [], "bundleName", "moduleName" }
//   $r('app.media.startIcon')     ->  { "id": 16777225, "type": 20000, params: [], "bundleName", "moduleName" }
//
// The ids come from `ResourceTable.txt`, which `restool` writes next to the compiled
// resources (`<type> <name> 0x<id>` per line).
//
// `moduleName` is the module the package is built for, not the module that owns the source
// file: `addBundleAndModuleParam` in the SDK's `ets-loader/lib/process_ui_syntax.js` writes
// `createBundleOrModuleNode(false, "moduleName")`, which is `projectConfig.moduleName`, and
// hvigor sets that once per CompileArkTS task (the module being assembled). Measured on
// clashbox: `xb_components` sources that use `entry` resources record `moduleName: "entry"`.
//
// `$rawfile(arg)` is the same literal with a file name instead of a table id. The loader
// resolves a literal name at build time (`id: 0`, the name in `params`) but has nothing to
// resolve for an expression, so it keeps the expression and writes `id: -1`:
//
//   $rawfile('xiaobai.jpg')    ->  { "id": 0, "type": 30000, params: ['xiaobai.jpg'], … }
//   $rawfile(this.startImage)  ->  { "id": -1, "type": 30000, params: [this.startImage], … }
//
// Left as a call, `$rawfile` becomes a read of an undefined global at run time.

use std::collections::HashMap;

/// One entry of `ResourceTable.txt`: a resource kind, a name, and its numeric id.
pub(crate) type ResourceTable = HashMap<(String, String), u32>;

/// The `type` codes `resource.d.ts` documents for `Resource.type`.
fn type_code(kind: &str) -> Option<u32> {
    Some(match kind {
        "color" => 10001,
        "float" => 10002,
        "string" => 10003,
        "plural" => 10004,
        "boolean" => 10005,
        "intarray" => 10006,
        "integer" => 10007,
        "pattern" => 10008,
        "strarray" => 10009,
        "media" => 20000,
        "rawfile" => 30000,
        "symbol" => 40000,
        _ => return None,
    })
}

/// Read `ResourceTable.txt`. Unknown lines are skipped: the file also carries a header.
pub(crate) fn parse_table(text: &str) -> ResourceTable {
    let mut table = ResourceTable::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(kind), Some(name), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Some(id) = id
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
        else {
            continue;
        };
        table.insert((kind.to_string(), name.to_string()), id);
    }
    table
}

/// The SDK's system resource ids, loaded once from `sysResource.js` next to the ets-loader.
fn sys_resource_id(kind: &str, name: &str) -> Option<u32> {
    static TABLE: std::sync::OnceLock<std::collections::HashMap<(String, String), u32>> =
        std::sync::OnceLock::new();
    let table = TABLE.get_or_init(load_sys_resources);
    table.get(&(kind.to_string(), name.to_string())).copied()
}

/// Parse `module.exports.sys = { kind: { name: id, … }, … }`.
fn load_sys_resources() -> std::collections::HashMap<(String, String), u32> {
    let mut table = std::collections::HashMap::new();
    let Some(path) = sys_resource_path() else {
        return table;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return table;
    };
    let mut kind = String::new();
    let mut depth = 0usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if depth <= 1 {
            if let Some((key, rest)) = trimmed.split_once('{') {
                if let Some(key) = key.trim().strip_suffix(':') {
                    let key = key.trim().trim_matches(|c| c == '"' || c == '\'');
                    if !key.is_empty() && !rest.contains(':') {
                        kind = key.to_string();
                        depth += 1;
                        continue;
                    }
                }
            }
        }
        if trimmed.contains('{') {
            depth += 1;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let name = name
                .trim()
                .trim_matches(|c| c == '"' || c == '\'' || c == ',');
            let value = value.trim().trim_end_matches(',');
            if let Ok(id) = value.parse::<u32>() {
                if !kind.is_empty() && !name.is_empty() {
                    table.insert((kind.clone(), name.to_string()), id);
                }
            }
        }
        if trimmed.starts_with('}') && depth > 0 {
            depth -= 1;
        }
    }
    table
}

/// Locate `sysResource.js`: `$HVOLT_SYS_RESOURCE`, else the first SDK under `~/.hvolt/sdk`.
fn sys_resource_path() -> Option<std::path::PathBuf> {
    if let Ok(path) = std::env::var("HVOLT_SYS_RESOURCE") {
        let path = std::path::PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let home = std::env::var("HOME").ok()?;
    let sdk_root = std::path::PathBuf::from(home).join(".hvolt/sdk");
    let mut versions: Vec<std::path::PathBuf> = std::fs::read_dir(&sdk_root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    for version in versions.into_iter().rev() {
        let candidate = version.join("openharmony/ets/build-tools/ets-loader/sysResource.js");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// One generated resource literal: the replacement text, and where each of its parts sits in
/// that text (byte offsets relative to the replacement's first byte).
///
/// D11-6c-1 builds the same literal as AIM nodes; the offsets are what put each node's span on
/// the position the staged text gives it, so the writer's debug columns are byte-identical to
/// D11-6b's plain reading without lowering that text again. The table and the text are written
/// from one place, so they cannot disagree.
#[derive(Clone, Debug, Default)]
pub(crate) struct ResourceLayout {
    /// The whole object literal.
    pub(crate) object: (usize, usize),
    /// The `"id"` member's value (`-1` is a unary expression: [`Self::negative`] is its operand).
    pub(crate) id: (usize, usize),
    /// The `"type"` member's value.
    pub(crate) type_member: (usize, usize),
    /// The `params` array literal.
    pub(crate) params: (usize, usize),
    /// Each `params` element, in order (a copied argument's text, or a raw file name).
    pub(crate) param_elements: Vec<(usize, usize)>,
    pub(crate) bundle: (usize, usize),
    pub(crate) module: (usize, usize),
    /// `id: -1`: the unary expression's operand (`1`) when the id is written negative.
    pub(crate) negative: Option<(usize, usize)>,
    /// `$rawfile('x')`: the single string element that carries the file name.
    pub(crate) raw_name: Option<(usize, usize)>,
}

/// `$r(…)` / `$rawfile(…)` one call site, decided.
#[derive(Clone, Debug)]
pub(crate) enum ResourcePlanKind {
    /// A resolved `app.` / `sys.` resource: the numeric id and type code.
    Named { id: u32, code: u32 },
    /// `$rawfile('x')`: `id: 0`, the name carried in `params`.
    RawFileName { name: String },
    /// `$rawfile(expr)`: `id: -1`, every argument carried in `params`.
    RawFileValue,
}

/// One `$r` / `$rawfile` call site and what the loader writes in its place.
///
/// A site the loader leaves as written (an unknown key, a missing table entry) has
/// `kind: None`: the AIM pass must step over it in order, not rewrite it.
#[derive(Clone, Debug)]
pub(crate) struct ResourcePlan {
    /// `$r` or `$rawfile` — the callee's name, so the tree walk can tell the call apart.
    pub(crate) callee: &'static str,
    /// The first argument when it is a string literal (`$r('app.string.x')`, `$rawfile('x')`);
    /// `None` for `$rawfile(<expression>)` and for a call with no first argument.
    pub(crate) first_string: Option<String>,
    /// The call's byte range in the text the rewrite ran on (the coordinates of `content`).
    pub(crate) start: usize,
    /// The call's end offset (exclusive) in the text the rewrite ran on.
    pub(crate) end: usize,
    /// Where the replacement's first byte sits in the *rewritten* text: an earlier replacement
    /// of a different length moves it, and the AIM pass anchors the generated nodes there.
    pub(crate) final_start: usize,
    /// The package and module the literal names.
    pub(crate) bundle: String,
    pub(crate) module: String,
    pub(crate) text: String,
    pub(crate) layout: ResourceLayout,
    pub(crate) kind: Option<ResourcePlanKind>,
}

/// A buffer that records the byte offset of every part while it writes the replacement.
struct Frag {
    text: String,
}

impl Frag {
    fn new() -> Frag {
        Frag {
            text: String::new(),
        }
    }
    fn at(&self) -> usize {
        self.text.len()
    }
    fn push(&mut self, piece: &str) {
        self.text.push_str(piece);
    }
}

/// The literal the runtime expects for one resolved raw file.
fn rawfile_literal_layout(name: &str, bundle: &str, module: &str) -> (String, ResourceLayout) {
    let mut frag = Frag::new();
    let mut layout = ResourceLayout::default();
    layout.object.0 = frag.at();
    frag.push("{ \"id\": ");
    layout.id.0 = frag.at();
    frag.push("0");
    layout.id.1 = frag.at();
    frag.push(", \"type\": ");
    layout.type_member.0 = frag.at();
    frag.push("30000");
    layout.type_member.1 = frag.at();
    frag.push(", params: ");
    layout.params.0 = frag.at();
    frag.push("[");
    let quote = frag.at();
    frag.push("'");
    let name_start = frag.at();
    frag.push(name);
    let name_end = frag.at();
    frag.push("'");
    layout.raw_name = Some((quote, frag.at()));
    // The string node's span covers the quotes, so its start is the quote's offset; the value
    // is the file name. `param_elements` carries the same range for the caller's bookkeeping.
    layout.param_elements.push((quote, frag.at()));
    let _ = name_start;
    let _ = name_end;
    frag.push("]");
    layout.params.1 = frag.at();
    frag.push(", \"bundleName\": '");
    layout.bundle.0 = frag.at();
    frag.push(bundle);
    layout.bundle.1 = frag.at();
    frag.push("', \"moduleName\": '");
    layout.module.0 = frag.at();
    frag.push(module);
    layout.module.1 = frag.at();
    frag.push("' }");
    layout.object.1 = frag.at();
    (frag.text, layout)
}

/// The literal the runtime expects for a raw file named by an expression.
///
/// The loader cannot resolve the name against the id table, so it writes `id: -1` and copies
/// every argument as written into `params` (`process_ui_syntax.js::createResourceParamWithVariable`,
/// reached from `processResourceData` for a non-literal `$rawfile`). Measured on clashbox:
///   `$rawfile(rawfileName)`     -> `{ "id": -1, "type": 30000, params: [rawfileName], … }`
///   `$rawfile(this.startImage)` -> `{ "id": -1, "type": 30000, params: [this.startImage], … }`
fn rawfile_value_layout(params: &[String], bundle: &str, module: &str) -> (String, ResourceLayout) {
    let mut frag = Frag::new();
    let mut layout = ResourceLayout::default();
    layout.object.0 = frag.at();
    frag.push("{ \"id\": ");
    layout.id.0 = frag.at();
    frag.push("-");
    let one = frag.at();
    frag.push("1");
    layout.negative = Some((one, frag.at()));
    layout.id.1 = frag.at();
    frag.push(", \"type\": ");
    layout.type_member.0 = frag.at();
    frag.push("30000");
    layout.type_member.1 = frag.at();
    frag.push(", params: [");
    layout.params.0 = frag.at();
    for (index, param) in params.iter().enumerate() {
        if index > 0 {
            frag.push(", ");
        }
        let start = frag.at();
        frag.push(param);
        layout.param_elements.push((start, frag.at()));
    }
    frag.push("]");
    layout.params.1 = frag.at();
    frag.push(", \"bundleName\": \"");
    layout.bundle.0 = frag.at();
    frag.push(bundle);
    layout.bundle.1 = frag.at();
    frag.push("\", \"moduleName\": \"");
    layout.module.0 = frag.at();
    frag.push(module);
    layout.module.1 = frag.at();
    frag.push("\" }");
    layout.object.1 = frag.at();
    (frag.text, layout)
}

/// The literal the runtime expects for one resolved resource.
///
/// `$r('app.string.x')` carries no argument and its `params` list stays empty; a call with
/// arguments — `$r('app.string.copy_to_blacklist', item.name)` — carries them into `params` as
/// written (measured on clashbox: `{ "id": 16777501, "type": 10003, params: [item.name], … }`).
fn literal_layout(
    id: u32,
    code: u32,
    params: &[String],
    bundle: &str,
    module: &str,
) -> (String, ResourceLayout) {
    let mut frag = Frag::new();
    let mut layout = ResourceLayout::default();
    layout.object.0 = frag.at();
    frag.push("{ \"id\": ");
    layout.id.0 = frag.at();
    frag.push(&id.to_string());
    layout.id.1 = frag.at();
    frag.push(", \"type\": ");
    layout.type_member.0 = frag.at();
    frag.push(&code.to_string());
    layout.type_member.1 = frag.at();
    frag.push(", params: ");
    layout.params.0 = frag.at();
    frag.push("[");
    for (index, param) in params.iter().enumerate() {
        if index > 0 {
            frag.push(", ");
        }
        let start = frag.at();
        frag.push(param);
        layout.param_elements.push((start, frag.at()));
    }
    frag.push("]");
    layout.params.1 = frag.at();
    frag.push(", \"bundleName\": '");
    layout.bundle.0 = frag.at();
    frag.push(bundle);
    layout.bundle.1 = frag.at();
    frag.push("', \"moduleName\": '");
    layout.module.0 = frag.at();
    frag.push(module);
    layout.module.1 = frag.at();
    frag.push("' }");
    layout.object.1 = frag.at();
    (frag.text, layout)
}

/// Replace every `$r('app.<kind>.<name>')` / `$rawfile(…)` with the object literal the runtime
/// expects.
///
/// A reference whose resource is missing from the table is left untouched, so the caller
/// can report it rather than silently emitting a bad id. A `$rawfile` call always expands: a
/// literal file name resolves at build time, an expression is carried to the runtime.
pub(crate) fn rewrite(
    source: &str,
    table: &ResourceTable,
    bundle: &str,
    module: &str,
) -> (String, Vec<String>) {
    let (edits, missing, _) = rewrite_edits(source, table, bundle, module);
    (
        crate::build::ets_assemble::apply_replacements(source, &edits),
        missing,
    )
}

/// [`rewrite`]'s replacements, in `source` coordinates, for the staging that carries the
/// rewrite into the AIM it hands the writer (D11-6b). `missing` is the same list `rewrite`
/// reports: keys the table (or the system table) does not resolve, left as written.
pub(crate) fn rewrite_edits(
    source: &str,
    table: &ResourceTable,
    bundle: &str,
    module: &str,
) -> (
    crate::build::ets_transform::TextEdits,
    Vec<String>,
    Vec<ResourcePlan>,
) {
    let Some((plans, missing)) = resource_plans(source, table, bundle, module) else {
        if crate::build::ets_transform::parse_diagnostics_enabled() {
            eprintln!("resource rewrite skipped: the module does not parse");
        }
        return (Vec::new(), Vec::new(), Vec::new());
    };
    // The text half is the plans' own text: a plan records the replacement it decided, so the
    // edits are read off the plans rather than decided a second time.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for plan in &plans {
        if plan.kind.is_some() {
            edits.push((plan.start, plan.end, plan.text.clone()));
        }
    }
    (edits, missing, plans)
}

/// The `$r` / `$rawfile` sites one file's text carries, decided -- the half D11-6c-2 splits out
/// of [`rewrite_edits`] (the D11-6c-1 note: the layout offsets are the span source the AIM pass
/// anchors on, and they must survive a staging whose text half is retired).
///
/// Every call site is one plan, in text order; a site the loader leaves as written has
/// `kind: None`, so the tree walk steps over it in order instead of consuming the next site's
/// plan. `None` when the module does not parse: the caller leaves the text as written.
pub(crate) fn resource_plans(
    source: &str,
    table: &ResourceTable,
    bundle: &str,
    module: &str,
) -> Option<(Vec<ResourcePlan>, Vec<String>)> {
    // `$r('app.…')` / `$r('sys.…')` is a resource reference the runtime resolves through the
    // table. The call sites come from the tree, so `$r` inside a string or a comment is data;
    // the text between replacements is copied byte for byte.
    let calls = crate::build::ets_transform::resource_calls(source)?;
    let mut missing = Vec::new();
    let mut plans: Vec<ResourcePlan> = Vec::new();
    // The running length change of the replacements already applied to the text.
    let mut delta: i64 = 0;
    for call in calls {
        let mut plan = ResourcePlan {
            callee: "$r",
            first_string: None,
            start: call.start,
            end: call.end,
            final_start: call.start,
            bundle: bundle.to_string(),
            module: module.to_string(),
            text: String::new(),
            layout: ResourceLayout::default(),
            kind: None,
        };
        // A literal that must be parenthesised because it is an arrow function's whole body.
        let wrap = |text: String, layout: &mut ResourceLayout| {
            if source
                .get(..call.start)
                .is_some_and(|before| before.trim_end().ends_with("=>"))
            {
                shift_layout(layout, 1);
                format!("({text})")
            } else {
                text
            }
        };
        match &call.kind {
            // A raw file is not in the id table: the loader writes `id: 0` with the file name in
            // `params`, and the type code 30000 (`rawfile`) tells the runtime to read it that way
            // (measured: `ContributorListOp.ts`, `icon: { "id": 0, "type": 30000, params:
            // ['xiaobai.jpg'], … }`).
            crate::build::ets_transform::ResourceKind::RawFileName { name } => {
                plan.callee = "$rawfile";
                plan.first_string = Some(name.clone());
                let (text, mut layout) = rawfile_literal_layout(name, bundle, module);
                plan.text = wrap(text, &mut layout);
                plan.layout = layout;
                plan.kind = Some(ResourcePlanKind::RawFileName { name: name.clone() });
            }
            // A raw file named by an expression has no id either: the loader cannot look it up
            // and keeps the expression for the runtime, with `id: -1`.
            crate::build::ets_transform::ResourceKind::RawFileValue { params } => {
                plan.callee = "$rawfile";
                let (text, mut layout) = rawfile_value_layout(params, bundle, module);
                plan.text = wrap(text, &mut layout);
                plan.layout = layout;
                plan.kind = Some(ResourcePlanKind::RawFileValue);
            }
            crate::build::ets_transform::ResourceKind::Named { key, params } => {
                plan.first_string = Some(key.clone());
                // System resources resolve through the SDK's own table (`sysResource.js`), which
                // is what the official loader reads; leaving `$r('sys.…')` in the output makes the
                // id come out as 0 at runtime.
                if let Some(rest) = key.strip_prefix("sys.") {
                    let resolved = rest.split_once('.').and_then(|(kind, name)| {
                        Some((sys_resource_id(kind, name)?, type_code(kind)?))
                    });
                    match resolved {
                        Some((id, code)) => {
                            let (text, mut layout) =
                                literal_layout(id, code, params, bundle, module);
                            plan.text = wrap(text, &mut layout);
                            plan.layout = layout;
                            plan.kind = Some(ResourcePlanKind::Named { id, code });
                        }
                        None => missing.push(key.to_string()),
                    }
                } else if let Some(rest) = key.strip_prefix("app.") {
                    if let Some((kind, name)) = rest.split_once('.') {
                        let resolved = table
                            .get(&(kind.to_string(), name.to_string()))
                            .copied()
                            .zip(type_code(kind));
                        match resolved {
                            Some((id, code)) => {
                                let (text, mut layout) =
                                    literal_layout(id, code, params, bundle, module);
                                plan.text = wrap(text, &mut layout);
                                plan.layout = layout;
                                plan.kind = Some(ResourcePlanKind::Named { id, code });
                            }
                            None => missing.push(key.to_string()),
                        }
                    }
                }
            }
        }
        // Every earlier replacement of a different length moves this call in the rewritten
        // text; the AIM pass needs where the literal really lands.
        plan.final_start = (call.start as i64 + delta) as usize;
        if plan.kind.is_some() {
            delta += plan.text.len() as i64 - (call.end - call.start) as i64;
        }
        plans.push(plan);
    }
    Some((plans, missing))
}
/// Move every recorded offset in `layout` by `by` bytes (the parenthesised form's one-byte
/// prefix).
fn shift_layout(layout: &mut ResourceLayout, by: usize) {
    let shift = |range: &mut (usize, usize)| {
        range.0 += by;
        range.1 += by;
    };
    shift(&mut layout.object);
    shift(&mut layout.id);
    shift(&mut layout.type_member);
    shift(&mut layout.params);
    for element in &mut layout.param_elements {
        shift(element);
    }
    shift(&mut layout.bundle);
    shift(&mut layout.module);
    if let Some(negative) = &mut layout.negative {
        shift(negative);
    }
    if let Some(raw) = &mut layout.raw_name {
        shift(raw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_resource_resolves_to_the_sdk_id() {
        // `sys.color.icon_emphasize` is 125830995 in the SDK's `sysResource.js`; leaving the
        // `$r(…)` call in place makes the runtime report "Invalid resource ID: 0".
        //
        // The id lives in the SDK, which a clean checkout and CI do not have: with no table the
        // lookup has nothing to resolve against and the reference is reported missing. Skip
        // there — set `HVOLT_SYS_RESOURCE` to the SDK's `sysResource.js` to run it.
        if sys_resource_id("color", "icon_emphasize").is_none() {
            eprintln!("skipped: no sysResource.js; set HVOLT_SYS_RESOURCE to run this test");
            return;
        }
        let table = parse_table(TABLE);
        let (out, missing) = rewrite(
            "ThemeControl.setDefaultTheme($r('sys.color.icon_emphasize'))",
            &table,
            "com.x",
            "entry",
        );
        assert!(missing.is_empty(), "{missing:?}");
        assert!(
            out.contains(r#"{ "id": 125830995, "type": 10001, params: []"#),
            "{out}"
        );
    }

    const TABLE: &str = "\
string module_desc 0x01000006
media startIcon 0x01000009
color start_window_background 0x01000007
";

    #[test]
    fn the_table_parses_hex_ids() {
        let table = parse_table(TABLE);
        assert_eq!(
            table.get(&("string".into(), "module_desc".into())).copied(),
            Some(16777222)
        );
        assert_eq!(
            table.get(&("media".into(), "startIcon".into())).copied(),
            Some(16777225)
        );
    }

    #[test]
    fn a_string_reference_becomes_an_id_and_type() {
        let table = parse_table(TABLE);
        let (out, missing) = rewrite(
            "Text($r('app.string.module_desc'))",
            &table,
            "com.x",
            "entry",
        );
        assert!(missing.is_empty(), "{missing:?}");
        assert!(
            out.contains(r#"{ "id": 16777222, "type": 10003, params: [], "bundleName": 'com.x', "moduleName": 'entry' }"#),
            "{out}"
        );
    }

    #[test]
    fn a_media_reference_uses_the_media_code() {
        let table = parse_table(TABLE);
        let (out, _) = rewrite("Image($r('app.media.startIcon'))", &table, "com.x", "entry");
        assert!(out.contains(r#""type": 20000"#), "{out}");
    }

    #[test]
    fn a_missing_resource_is_reported_and_left_alone() {
        let table = parse_table(TABLE);
        let (out, missing) = rewrite("Text($r('app.string.nope'))", &table, "com.x", "entry");
        assert_eq!(missing, vec!["app.string.nope".to_string()]);
        assert!(out.contains("$r('app.string.nope')"), "{out}");
    }

    #[test]
    fn double_quoted_references_also_resolve() {
        let table = parse_table(TABLE);
        let (out, _) = rewrite(
            "Text($r(\"app.color.start_window_background\"))",
            &table,
            "com.x",
            "entry",
        );
        assert!(out.contains(r#""type": 10001"#), "{out}");
    }

    /// `$rawfile(rawfileName)`: the loader cannot resolve a name it only learns at run time, so
    /// it writes `id: -1` and copies the argument into `params` (measured on clashbox
    /// `CodeEditor.ts`; the call would otherwise reach the runtime as an undefined global).
    #[test]
    fn a_raw_file_named_by_an_expression_keeps_the_expression() {
        let table = parse_table(TABLE);
        let (out, missing) = rewrite(
            "response.setResponseData($rawfile(rawfileName));",
            &table,
            "org.xbgroup.clashboxLTS",
            "entry",
        );
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(
            out,
            "response.setResponseData({ \"id\": -1, \"type\": 30000, params: [rawfileName], \"bundleName\": \"org.xbgroup.clashboxLTS\", \"moduleName\": \"entry\" });"
        );
    }

    /// `$rawfile(this.startImage)`: the argument is kept as written, member access included
    /// (measured on clashbox `Xb_GeneralListItem.ts`, which builds an `Image` from it).
    #[test]
    fn a_raw_file_member_expression_keeps_its_owner() {
        let table = parse_table(TABLE);
        let (out, missing) = rewrite(
            "Image($rawfile(this.startImage))",
            &table,
            "org.xbgroup.clashboxLTS",
            "entry",
        );
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(
            out,
            "Image({ \"id\": -1, \"type\": 30000, params: [this.startImage], \"bundleName\": \"org.xbgroup.clashboxLTS\", \"moduleName\": \"entry\" })"
        );
    }

    /// A literal file name is resolved at build time, so its literal keeps `id: 0` and the
    /// name as the one `params` entry (`ContributorListOp.ts`).
    #[test]
    fn a_literal_raw_file_name_still_uses_id_zero() {
        let table = parse_table(TABLE);
        let (out, _) = rewrite("Image($rawfile('xiaobai.jpg'))", &table, "com.x", "entry");
        assert_eq!(
            out,
            "Image({ \"id\": 0, \"type\": 30000, params: ['xiaobai.jpg'], \"bundleName\": 'com.x', \"moduleName\": 'entry' })"
        );
    }

    /// The pass is located on the tree: the same text inside a comment is data.
    #[test]
    fn a_raw_file_in_a_comment_is_left_alone() {
        let table = parse_table(TABLE);
        let (out, _) = rewrite(
            "// Image($rawfile(this.startImage))\nImage($rawfile(this.startImage))",
            &table,
            "com.x",
            "entry",
        );
        assert!(
            out.starts_with("// Image($rawfile(this.startImage))\nImage({"),
            "{out}"
        );
        assert_eq!(out.matches("$rawfile").count(), 1, "{out}");
    }
}
