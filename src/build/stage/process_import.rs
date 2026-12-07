// process stage: `process_import.js` — one import declaration becomes the statements the
// runtime links.
//
// `processImportModule(importNode, sourceFile, …)` (`process_import.js:256`) rewrites a
// module specifier: an `@ohos.*` / `@kit.*` request becomes the ohm-url the runtime resolves,
// a bare package request becomes its own record, and a type-only binding is dropped when the
// module reads the name only in type position. `split_bindings` below is the clause splitter
// the rewrite works on, and `emit_import` the emitter; `value_used_names` is what decides
// whether a binding that only appears in a type can go.
//
use crate::aim::node as aim;
use std::collections::BTreeMap;
use std::path::Path;

// The file's own driver (read a file, run the stages, write it) stays in
// `crate::build::lower::ets_transpile`, and the CLI addresses it there.

/// Parse the named-import list of one import line: `{ a, b as c }`.
pub(crate) fn split_bindings(spec: &str) -> Vec<SplitBinding> {
    // The list is split on top-level commas, and `as` is read from the token stream, so a
    // comma or the word `as` inside a nested expression cannot invent a binding.
    let inner = spec
        .trim()
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(spec)
        .trim();
    crate::build::lex::split_top_level_commas(inner)
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .map(|item| {
            // A comment between the comma and the name is not part of it: `{ /* c */ a }`
            // names `a`, and the reference's own binding list is built from the identifiers
            // of the AST (`process_kit_import.js`: `collectSpecifier` reads `e.name`), so a
            // comment can neither name a symbol nor select an alias.
            let item = crate::build::ets_compile::strip_comments(item.trim());
            let item = item.trim();
            let tokens = crate::build::lex::tokenize(item);
            let as_index = tokens
                .iter()
                .position(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "as");
            match as_index {
                Some(index) => {
                    let symbol = item[..tokens[index].start].trim().to_string();
                    let bind = item[tokens[index].end..].trim().to_string();
                    SplitBinding { symbol, bind }
                }
                None => SplitBinding {
                    symbol: item.to_string(),
                    bind: item.to_string(),
                },
            }
        })
        .collect()
}

/// `@ohos.app.ability.AbilityConstant.d.ts` → `@ohos:app.ability.AbilityConstant`.
pub(crate) fn ohos_request_from_source(source: &str) -> String {
    let stripped = source
        .trim()
        .strip_suffix(".d.ts")
        .or_else(|| source.trim().strip_suffix(".d.ets"))
        .unwrap_or(source.trim());
    // Native system modules take the `@native:` prefix (the loader's `NATIVE_MODULE`
    // rule); everything else is the ordinary `@ohos:` form. The loader's own rule
    // (`ark_utils.js`: `getNormalizedOhmUrlByModuleRequest`) folds `@system.` into the
    // `@ohos:` namespace as well — `@system.package` becomes `@ohos:package` — while the
    // native names keep their `@native:system.…` spelling.
    let request = crate::build::ets_assemble::system_module_request(stripped);
    match request.strip_prefix("@system:") {
        // The `@ohos:` namespace is the module identifier the loader resolves, not a statement
        // spelling: re-attaching the prefix is identifier assembly, so it stays a plain
        // concatenation and not a text-generation site.
        Some(rest) => ["@ohos:", rest].concat(),
        None => request,
    }
}

/// One kit symbol's resolution: the ohos request and the binding kind
/// ("default" or the symbol name for named imports).
pub type KitEntry = (String, String);

thread_local! {
    /// The tables of the most recent [`load_kit_configs`] call, for the passes that cannot
    /// receive the map: `ets_transform` settles re-exports after the lowering, and its call
    /// sites (`lower/…`) pass no kit configs. The build lowers one file at a time, and every
    /// lowering is preceded by a `load_kit_configs` call on the same thread.
    static KIT_TABLE: std::cell::RefCell<BTreeMap<String, BTreeMap<String, KitEntry>>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
    /// Every distinct module a kit's symbols come from, in the config file's own order
    /// (`ExportStarKitInfo` walks the `symbols` object in insertion order).
    static KIT_SOURCES: std::cell::RefCell<BTreeMap<String, Vec<String>>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
}

/// The symbol table of one kit, or `None` when the kit has no config.
pub(crate) fn kit_table(kit: &str) -> Option<BTreeMap<String, KitEntry>> {
    KIT_TABLE.with(|cells| cells.borrow().get(kit).cloned())
}

/// The distinct module requests of one kit, in config order.
pub(crate) fn kit_sources(kit: &str) -> Option<Vec<String>> {
    KIT_SOURCES.with(|cells| cells.borrow().get(kit).cloned())
}

/// Load every `@kit.*.json` in the kit_configs dir into
/// `kit -> (symbol -> (request, bindings))`. Missing dir = empty map.
pub fn load_kit_configs(
    dirs: &[std::path::PathBuf],
) -> Result<BTreeMap<String, BTreeMap<String, KitEntry>>, String> {
    let mut kits = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for dir in dirs {
        merge_kit_configs(dir, &mut kits);
        // `getKitDefs` (`process_kit_import.js`) reads the first config file it finds for a
        // kit; the star expansion needs that file's symbol order.
        record_kit_source_order(dir, &mut sources);
    }
    KIT_TABLE.with(|cells| *cells.borrow_mut() = kits.clone());
    KIT_SOURCES.with(|cells| *cells.borrow_mut() = sources);
    Ok(kits)
}

/// Record each kit's module requests in the config file's symbol order.
///
/// The first directory that has a kit config decides the order, matching `getKitDefs`; a later
/// directory only fills kits the first one does not have.
fn record_kit_source_order(dir: &Path, sources: &mut BTreeMap<String, Vec<String>>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        if !fname.starts_with("@kit.") || !fname.ends_with(".json") {
            continue;
        }
        let kit = fname.trim_end_matches(".json").to_string();
        if sources.contains_key(&kit) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut ordered: Vec<String> = Vec::new();
        for source in declared_source_values(&text) {
            if !ordered.contains(&source) {
                ordered.push(source);
            }
        }
        let requests = ordered
            .iter()
            .map(|source| ohos_request_from_source(source))
            .collect();
        sources.insert(kit, requests);
    }
}

/// The `"source"` values of a kit config, in file order.
///
/// The config is one `symbols` object whose entries each carry `source`; the object is read
/// with `serde_json`, whose map is ordered by key rather than by file, so the order comes from
/// the text. A value is a module path and carries no escaped quote.
fn declared_source_values(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(position) = rest.find("\"source\"") {
        rest = &rest[position + "\"source\"".len()..];
        let Some(after_colon) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let after_colon = after_colon.trim_start();
        let Some(quote) = after_colon
            .chars()
            .next()
            .filter(|c| *c == '"' || *c == '\'')
        else {
            continue;
        };
        let body = &after_colon[1..];
        let Some(end) = body.find(quote) else {
            break;
        };
        out.push(body[..end].to_string());
        rest = &body[end + 1..];
    }
    out
}

/// Add one directory's kit configs to `kits`. Later directories win per symbol, which is the
/// order `sdk_kit_configs` returns: OpenHarmony first, then HMS.
pub(crate) fn merge_kit_configs(
    dir: &Path,
    kits: &mut BTreeMap<String, BTreeMap<String, KitEntry>>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        if !fname.starts_with("@kit.") || !fname.ends_with(".json") {
            continue;
        }
        let kit = fname.trim_end_matches(".json").to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let doc: serde_json::Value = match serde_json::from_str(&text) {
            Ok(d) => d,
            Err(_) => continue, // one bad config must not sink the build
        };
        let kit_map = kits.entry(kit).or_default();
        if let Some(symbols) = doc.get("symbols").and_then(|s| s.as_object()) {
            for (sym, info) in symbols {
                let source = info.get("source").and_then(|s| s.as_str()).unwrap_or("");
                let bindings = info
                    .get("bindings")
                    .and_then(|b| b.as_str())
                    .unwrap_or("default")
                    .to_string();
                kit_map.insert(sym.clone(), (ohos_request_from_source(source), bindings));
            }
        }
    }
}

/// A parsed import line, kept until the type-position analysis is done.
pub(crate) struct ParsedImport {
    kind: ImportKind,
    /// `import type { A } from '…'`: every line the statement expands into keeps the
    /// `type` qualifier.
    type_only: bool,
}

pub(crate) enum ImportKind {
    Kit {
        kit: String,
        bindings: Vec<SplitBinding>,
    },
    So {
        request: String,
    },
    Plain(String),
}

pub(crate) fn classify_import(line: &str) -> Option<ParsedImport> {
    // A leading comment (`// Index`) is part of the node span, so the keyword itself is located
    // by the scanner and everything from it onward is analysed.
    let keyword = crate::build::lex::tokenize(line)
        .into_iter()
        .find(|t| t.kind != crate::build::lex::Kind::Comment)?;
    if keyword.kind != crate::build::lex::Kind::Ident || keyword.text != "import" {
        return None;
    }
    let trimmed = &line[keyword.start..];
    let (spec, request) = split_import(trimmed)?;
    // `import type { A } from '@kit.X'` qualifies the whole clause: the reference builds the
    // emitted clause from `o.importClause.isTypeOnly` (`process_kit_import.js`,
    // `ImportSpecifierKitInfo.transform`), so the keyword has to survive the expansion.
    let (type_only, spec) = match strip_leading_type(spec) {
        Some(rest) => (true, rest),
        None => (false, spec),
    };
    if request.starts_with("@kit.") {
        return Some(ParsedImport {
            type_only,
            kind: ImportKind::Kit {
                // The table is keyed by the request the source wrote (`@kit.<name>`); the
                // stripped remainder with its prefix re-attached is that same string.
                kit: request.to_string(),
                bindings: split_bindings(spec),
            },
        });
    }
    if request.ends_with(".so") {
        return Some(ParsedImport {
            type_only: false,
            kind: ImportKind::So {
                request: request.to_string(),
            },
        });
    }
    Some(ParsedImport {
        type_only,
        kind: ImportKind::Plain(trimmed.to_string()),
    })
}

/// `spec` without its leading `type` keyword, when it carries one.
pub(crate) fn strip_leading_type(spec: &str) -> Option<&str> {
    let tokens = crate::build::lex::tokenize(spec);
    let first = tokens
        .iter()
        .find(|t| t.kind != crate::build::lex::Kind::Comment)?;
    if first.kind != crate::build::lex::Kind::Ident || first.text != "type" {
        return None;
    }
    let rest = spec[first.end..].trim();
    // A default import of the symbol literally named `type` is not a type-only clause.
    (!rest.is_empty()).then_some(rest)
}

/// Split `import <spec> from '<request>'` into (spec, request).
pub(crate) fn split_import(line: &str) -> Option<(&str, &str)> {
    // A re-export carries the same binding list and specifier shape. The scanner locates the
    // `from` keyword and the module literal, so a `from` inside a comment, a string or a
    // nested brace cannot split the statement in the wrong place.
    let tokens = crate::build::lex::tokenize(line);
    let first = tokens.iter().position(|t| {
        t.kind == crate::build::lex::Kind::Ident && (t.text == "import" || t.text == "export")
    })?;
    let mut depth = 0i32;
    let mut from = None;
    for (index, token) in tokens.iter().enumerate().skip(first + 1) {
        if token.is_punct('{') {
            depth += 1;
            continue;
        }
        if token.is_punct('}') {
            depth -= 1;
            continue;
        }
        if depth == 0 && token.kind == crate::build::lex::Kind::Ident && token.text == "from" {
            from = Some(index);
            break;
        }
    }
    let from = from?;
    let module = tokens.get(from + 1)?;
    if module.kind != crate::build::lex::Kind::Str {
        return None;
    }
    let spec = line[tokens[first].end..tokens[from].start].trim();
    let request = module.text.trim_matches(|c| c == '\'' || c == '"');
    Some((spec, request))
}

// How many texts the typed arm refused since the last `take_typed_refusals`:
// `(parse failures, texts with recovery regions)`.
//
// A refusal is **not** "no difference": `value_used_names_typed` answers `None`, and the
// caller then decides its import from the source it still has. A gate that measured coverage
// has to count the refusals on their own and must not let `None` read as "no violation"
// (`FRONTEND-OXC-SURVEY` §4.1 common guardrail: parse failures and non-empty recovery regions
// are counted explicitly). The count is per thread, which is where a test runs.
#[cfg(feature = "syntax")]
thread_local! {
    static TYPED_REFUSALS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// The reading production uses: `names::value_used_names` (`syntax/query/names.rs:91`) on the
/// source's [`crate::syntax::ast::SyntaxTree`].
///
/// `None` when the grammar cannot read the text without recovery: nothing is invented for a
/// text it refuses, and [`take_typed_refusals`] records that no reading answered.
#[cfg(feature = "syntax")]
pub(crate) fn value_used_names_typed(source: &str) -> Option<std::collections::HashSet<String>> {
    let tree = match crate::syntax::ast::SyntaxTree::parse(source) {
        Ok(tree) => tree,
        Err(_) => {
            TYPED_REFUSALS.with(|cells| {
                let (failed, recovered) = cells.get();
                cells.set((failed + 1, recovered));
            });
            return None;
        }
    };
    if !tree.errors().is_empty() {
        TYPED_REFUSALS.with(|cells| {
            let (failed, recovered) = cells.get();
            cells.set((failed, recovered + 1));
        });
        return None;
    }
    Some(crate::syntax::query::names::value_used_names(&tree))
}

/// Which arm answers the value-position name set.
///
/// One arm remains: the typed tree. The foreign front end's `Visit` (`value_used_names`) is
/// gone with the removal, so production has no second reading to fall back to — a text the
/// grammar refuses answers no value-position name, and the caller decides its import from the
/// source it still has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueArm {
    /// `names::value_used_names` on the typed tree.
    Typed,
}

impl ValueArm {
    /// The arm this build reads.
    pub(crate) fn of_build() -> ValueArm {
        ValueArm::Typed
    }

    /// Every name `source` reads as a value, answered on the tree.
    ///
    /// A refused source answers no names — the refusal stays visible through
    /// [`take_typed_refusals`], so a caller measuring parity cannot count it as an agreement.
    ///
    /// The second argument a parse of that same source used to travel as is gone: the plain
    /// path lowers from the tree itself now (`ets_plain::rewrite_from_tree`), so nothing holds
    /// a separate parse to hand over.
    pub(crate) fn names(self, source: &str) -> std::collections::HashSet<String> {
        #[cfg(feature = "syntax")]
        {
            value_used_names_typed(source).unwrap_or_default()
        }
        #[cfg(not(feature = "syntax"))]
        {
            let _ = source;
            std::collections::HashSet::new()
        }
    }
}

pub fn emit_import(
    line: &str,
    value_used: &std::collections::HashSet<String>,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Vec<String> {
    // Which bindings survive, and which of those are types, is decided once for the whole
    // module by `ets_transform::rewrite_imports`: it needs the file after lowering, and a
    // statement here only knows its own line. The kit expansion therefore emits every symbol
    // the source named, and the module pass erases the unread ones and marks the type-only
    // ones — the reference does the same, from one `EmitResolver` over the module.
    let _ = value_used;
    // A re-export is not an import. The reference rewrites the two through separate visitors
    // — `processKitImport`'s visitor branches on `ts.isImportDeclaration(e)` /
    // `ts.isExportDeclaration(e)` and keeps a separate node list per kind
    // (`process_kit_import.js`: `ExportSpecifierKitInfo`) — so one statement is emitted once.
    // Here the component expander already emits every export from its own top-level statement
    // list, in source order and once each (`ets_component.rs`: `ordered_pieces` sorts the
    // statements, the helpers and the classes by source offset, and nothing is moved
    // afterwards); emitting it here as well produced the statement twice, and es2abc rejects
    // the second one as a duplicate export.
    let first = crate::build::lex::tokenize(line)
        .into_iter()
        .find(|t| t.kind != crate::build::lex::Kind::Comment);
    if first.is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "export") {
        return Vec::new();
    }
    let Some(parsed) = classify_import(line) else {
        return vec![line.to_string()];
    };
    match parsed.kind {
        ImportKind::So { request, .. } => {
            let spec = split_import(line)
                .map(|(s, _)| s.trim().to_string())
                .unwrap_or_default();
            vec![format!(
                "import {spec} from \"@normalized:Y&&&{request}&\";"
            )]
        }
        ImportKind::Kit { kit, bindings } => {
            // A Kit with no config keeps its statement: the reference reports
            // `ETS2BUNDLE_EXTERNAL_KIT_CONFIG_FILE_NOT_FOUND` and returns the node untouched,
            // rather than inventing a request the runtime cannot resolve.
            let Some(symbols) = kits.get(&kit) else {
                return vec![line.to_string()];
            };
            let mut out = Vec::new();
            for b in &bindings {
                // A name the Kit does not export is an error in the reference
                // (`ETS2BUNDLE_EXTERNAL_IMPORT_NAME_NOT_EXPORTED_FROM_KIT`) and contributes
                // no statement; a namespace import lands here too (`* as NS` is not a symbol
                // name), and the reference drops that statement with
                // `ETS2BUNDLE_EXTERNAL_KIT_NAMESPACE_IMPORT_EXPORT_NOT_SUPPORTED`.
                let Some((request, bkind)) = symbols.get(&b.symbol).cloned() else {
                    continue;
                };
                let request = crate::build::ets_assemble::system_module_request(&request);
                // A `type` written on the clause survives the expansion and qualifies every
                // line it becomes (`process_kit_import.js`:
                // `createImportClause(o.importClause.isTypeOnly, …)`). A symbol the file only
                // names in a type position keeps its line as `import type` as well: the
                // reference emits `import type AbilityConstant from
                // "@ohos:app.ability.AbilityConstant"`, and es2abc erases such a line instead
                // of adding it to the module's request array. Deciding it here — not in the
                // assembly pass — is what keeps the *written* `type` and the *inferred* one
                // apart: the assembly pass normalizes the paths of the statements it infers
                // and leaves the written ones alone (`fixtures/import-type-audit` vs
                // `fixtures/import-forms`).
                let kw = if parsed.type_only || !value_used.contains(&b.bind) {
                    "import type "
                } else {
                    "import "
                };
                if bkind == "default" {
                    // default binding: alias (fileIo as fs) becomes the local name
                    out.push(format!("{kw}{} from \"{request}\";", b.bind));
                } else {
                    // Named binding. The kit config's `bindings` field is the name the module
                    // really exports, which may differ from the kit's public name: `KeyAction`
                    // is exported as `Action` (`@kit.InputKit.json`). The reference builds the
                    // specifier from that field and marks it renamed whenever the local name
                    // differs (`process_kit_import.js`: `createImportSpecifier(…, isRenamed()
                    // ? getBindings() : undefined, getLocalName())`).
                    let named = if bkind == b.bind {
                        b.bind.clone()
                    } else {
                        format!("{} as {}", bkind, b.bind)
                    };
                    out.push(format!("{kw}{{ {named} }} from \"{request}\";"));
                }
            }
            out
        }
        ImportKind::Plain(s) => vec![s],
    }
}

/// One import binding after splitting a `@kit.*` import.
pub(crate) struct SplitBinding {
    /// Imported symbol name.
    pub(crate) symbol: String,
    /// Local binding (after `as`).
    pub(crate) bind: String,
}

// ---------------------------------------------------------------------------
// The direct construction (`ROWAN-R7C.md` §2-④: the six text points of this module)
// ---------------------------------------------------------------------------
//
// `emit_import` is the transitional text emitter (ruled A, `AGENTS.md` §5.1): it returns the
// statements as written. The construction below returns them as AIM nodes, so the switch
// (`R7C-4`) can hand the writer nodes instead of text. The request strings are the same payload
// either way — a module identifier the loader resolves (`ets_assemble::system_module_request`),
// not a statement spelling — and every statement shape is the one `emit_import` writes, field
// for field: `is_type_only` is the written `import type` qualifier, a binding's `value_used` is
// the source spelling (`aim::node::ImportSpecifier::value_used`), and `runtime_referenced` is
// the statement's own answer from them (`aim::pass::imports` settles the same fact on the
// final code).

/// The statements one import node becomes, built as AIM nodes instead of text.
///
/// `None` when the node needs no construction: a plain import is the source statement as
/// written, and a `@kit.*` request no config answered keeps its statement — the caller lowers
/// both from the same tree (`ROWAN-R7C.md` §2-④). `Some(Vec::new())` is the case that emits no
/// statement at all (a `@kit.*` namespace import, a symbol the kit does not export), and
/// `Some(statements)` is the kit expansion and the `.so` request rewrite.
///
/// The emitter's own order is preserved: one statement per binding, in the binding list's
/// order, which is what `emit_import` writes one line per.
pub(crate) fn import_statements_aim(
    line: &str,
    value_used: &std::collections::HashSet<String>,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Option<Vec<aim::Statement>> {
    let parsed = classify_import(line)?;
    match parsed.kind {
        ImportKind::So { request } => {
            // `split_import` reads the same clause the emitter reads: the specifier list is the
            // source's, kept verbatim on the rewritten request.
            let (spec, _) = split_import(line)?;
            let spec = spec.trim();
            // The `.so` arm of `classify_import` keeps the written `type` in the clause (only
            // the `@kit.*` arm strips it), so the qualifier is read here, exactly as the parse
            // of the emitted line reads it.
            let (type_only, spec) = match strip_leading_type(spec) {
                Some(rest) => (true, rest),
                None => (false, spec),
            };
            let specifiers = declared_specifiers(spec, type_only)?;
            Some(vec![import_statement(
                specifiers,
                so_module_request(&request),
                type_only,
            )])
        }
        ImportKind::Kit { kit, bindings } => {
            // A kit with no config keeps its statement: the reference reports
            // `ETS2BUNDLE_EXTERNAL_KIT_CONFIG_FILE_NOT_FOUND` and invents no request the
            // runtime cannot resolve.
            let symbols = kits.get(&kit)?;
            let mut out = Vec::new();
            for b in &bindings {
                // A name the kit does not export is an error in the reference
                // (`ETS2BUNDLE_EXTERNAL_IMPORT_NAME_NOT_EXPORTED_FROM_KIT`) and takes no
                // statement; a namespace import (`* as NS`) lands here too.
                let Some((request, bkind)) = symbols.get(&b.symbol) else {
                    continue;
                };
                // A `type` written on the clause qualifies every line it becomes, and a symbol
                // the file only names in a type position keeps its `import type` as well.
                let type_only = parsed.type_only || !value_used.contains(&b.bind);
                out.push(import_statement(
                    vec![kit_specifier(bkind, &b.bind, type_only)],
                    crate::build::ets_assemble::system_module_request(request),
                    type_only,
                ));
            }
            Some(out)
        }
        // A plain import is the source statement as written: the caller lowers it from the
        // source, so there is nothing to construct here.
        ImportKind::Plain(_) => None,
    }
}

/// One import statement from its binding list; every field the writer reads is set here.
fn import_statement(
    specifiers: Vec<aim::ImportSpecifier>,
    source: String,
    type_only: bool,
) -> aim::Statement {
    // A statement with no binding (`import './x'`) runs code elsewhere, so it stays runtime
    // referenced whatever it brings in — the reading the front end and `record.rs` share.
    let runtime_referenced =
        specifiers.is_empty() || specifiers.iter().any(aim::ImportSpecifier::value_used);
    aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::Import(aim::ImportDeclaration {
        specifiers,
        source,
        is_type_only: type_only,
        runtime_referenced,
        with_entries: Vec::new(),
        with_keyword: None,
        span: aim::AimSpan::new(0, 0),
    }))
}

/// One kit binding as its AIM specifier: the kit config's `bindings` field is the name the
/// module really exports (`KeyAction` is exported as `Action`), and `"default"` marks a default
/// import.
fn kit_specifier(bkind: &str, bind: &str, type_only: bool) -> aim::ImportSpecifier {
    if bkind == "default" {
        aim::ImportSpecifier::Default {
            local: bind.to_string(),
            value_used: !type_only,
        }
    } else {
        aim::ImportSpecifier::Named {
            imported: bkind.to_string(),
            local: bind.to_string(),
            value_used: !type_only,
        }
    }
}

/// The specifier list of a `.so` import's clause (`import <spec> from 'x.so'`), in the three
/// forms the clause can take.
///
/// `None` for a shape this slice does not build: the construction refuses rather than invents
/// one. `type_only` is the statement's written qualifier, which decides every binding's
/// `value_used` — the same ceiling the front end fills from the spelling.
fn declared_specifiers(spec: &str, type_only: bool) -> Option<Vec<aim::ImportSpecifier>> {
    let spec = spec.trim();
    let value_used = !type_only;
    if spec.starts_with('{') {
        let mut out = Vec::new();
        for b in split_bindings(spec) {
            // `{ type A }` is the specifier's own qualifier (`{ type a }` in the neutral
            // vocabulary); a shape that carries one is outside this slice.
            if !is_identifier(&b.symbol) || !is_identifier(&b.bind) {
                return None;
            }
            out.push(aim::ImportSpecifier::Named {
                imported: b.symbol,
                local: b.bind,
                value_used,
            });
        }
        return Some(out);
    }
    let tokens: Vec<_> = crate::build::lex::tokenize(spec)
        .into_iter()
        .filter(|t| t.kind != crate::build::lex::Kind::Comment)
        .collect();
    if tokens.first().is_some_and(|t| t.is_punct('*')) {
        // `* as NS` — three tokens, nothing else.
        return match tokens.as_slice() {
            [star, as_keyword, name]
                if star.is_punct('*')
                    && as_keyword.kind == crate::build::lex::Kind::Ident
                    && as_keyword.text == "as"
                    && name.kind == crate::build::lex::Kind::Ident =>
            {
                Some(vec![aim::ImportSpecifier::Namespace {
                    local: name.text.to_string(),
                    value_used,
                }])
            }
            _ => None,
        };
    }
    is_identifier(spec).then(|| {
        vec![aim::ImportSpecifier::Default {
            local: spec.to_string(),
            value_used,
        }]
    })
}

/// `getNormalizedOhmUrlByModuleRequest`'s form for a `.so` request: a module identifier (the
/// statement's `source` payload), not a statement spelling.
fn so_module_request(request: &str) -> String {
    ["@normalized:Y&&&", request, "&"].concat()
}

/// Whether `text` is exactly one identifier, comments aside.
fn is_identifier(text: &str) -> bool {
    let tokens: Vec<_> = crate::build::lex::tokenize(text)
        .into_iter()
        .filter(|t| t.kind != crate::build::lex::Kind::Comment)
        .collect();
    matches!(tokens.as_slice(), [token] if token.kind == crate::build::lex::Kind::Ident)
}

#[cfg(test)]
mod import_equivalence {
    //! In-situ gate (ruled A): every `@kit.*` expansion and `.so` rewrite the file expansion
    //! emits is rebuilt by [`super::import_statements_aim`] **in place** of the parsed
    //! statements, and both files go through the product writer (`ProgramLowering` +
    //! `write_program`, `debug = false`).
    //!
    //! Positional: the expander writes every import's statements as one block, in
    //! `ComponentFile::imports` order and one statement per binding
    //! (`ets_component.rs` `expand_component_file_with`: after the file headers, and first in a
    //! helper file), so the gate holds the construction to that same order instead of searching
    //! for a shape.
    //!
    //! The kit symbols are the SDK's own configs (`sdk_kit_configs`), the table the build reads:
    //! the corpus imports real kit symbols, so a stage that loaded an empty table would compare
    //! nothing. The tallies below assert each construction branch was reached.

    use super::*;
    use crate::aim::backend::abc::lower::ProgramLowering;
    use crate::aim::backend::abc::writer::write_program;

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    fn abc_of(file: &aim::AimFile) -> Vec<u8> {
        let mut lowering = ProgramLowering::new();
        lowering.push(file, RECORD).expect("the AIM must lower");
        write_program(&lowering.finish().program).expect("the program must write")
    }

    fn is_import(statement: &aim::Statement) -> bool {
        matches!(
            statement,
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::Import(_))
        )
    }

    /// What one directly built statement covers, for the branch tallies.
    #[derive(Default)]
    struct Built {
        statements: usize,
        default_bindings: usize,
        named_bindings: usize,
        renamed_bindings: usize,
        type_only: usize,
    }

    impl Built {
        fn of(statement: &aim::Statement) -> Built {
            let mut built = Built {
                statements: 1,
                ..Built::default()
            };
            let aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::Import(import)) =
                statement
            else {
                return built;
            };
            if import.is_type_only {
                built.type_only += 1;
            }
            for specifier in &import.specifiers {
                match specifier {
                    aim::ImportSpecifier::Default { .. } => built.default_bindings += 1,
                    aim::ImportSpecifier::Named {
                        imported, local, ..
                    } => {
                        if imported == local {
                            built.named_bindings += 1;
                        } else {
                            built.renamed_bindings += 1;
                        }
                    }
                    aim::ImportSpecifier::Namespace { .. } => {}
                }
            }
            built
        }
    }

    #[test]
    fn the_import_statements_match_the_emitter_in_situ() {
        let kit_dirs = crate::build::ets_assemble::sdk_kit_configs().expect("the SDK kit configs");
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &kit_dirs,
            project_builders: &[],
            route: None,
        };
        let kits = load_kit_configs(&kit_dirs).unwrap_or_default();
        let mut fixtures = 0usize;
        let mut files_compared = 0usize;
        let mut compared = 0usize;
        let mut passthrough = 0usize;
        let mut empty = 0usize;
        let mut skipped = 0usize;
        let mut tally = Built::default();
        let mut mismatched: Vec<String> = Vec::new();
        let mut structural: Vec<String> = Vec::new();
        let mut entries = std::fs::read_dir("fixtures")
            .expect("the fixtures directory")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        entries.sort();
        for dir in entries {
            let Ok(source) = std::fs::read_to_string(dir.join("input.ets")) else {
                continue;
            };
            let Ok(file) = crate::build::lower::ets_component::read_component_file(&source, &[])
            else {
                continue;
            };
            if file.imports.is_empty() {
                continue;
            }
            fixtures += 1;
            let Ok(text) =
                crate::build::lower::ets_component::expand_component_file(&source, &opts)
            else {
                skipped += 1;
                continue;
            };
            let Some(arm) = crate::build::lower::staged_text::lower(&text) else {
                skipped += 1;
                continue;
            };
            // The statements the emitter writes, in its own order: the gate replaces these
            // positions, so the count is the emitter's and the construction has to agree.
            let mut expected = 0usize;
            for line in &file.imports {
                expected += emit_import(line, &file.value_used, &kits).len();
            }
            let imports_total = arm.statements.iter().filter(|s| is_import(s)).count();
            if imports_total != expected {
                structural.push(format!(
                    "{}: {imports_total} import statements in the file, {expected} emitted",
                    dir.display()
                ));
                continue;
            }
            if expected == 0 {
                empty += 1;
                continue;
            }
            let Some(start) = arm.statements.iter().position(is_import) else {
                structural.push(format!(
                    "{}: {expected} statements emitted, none parsed",
                    dir.display()
                ));
                continue;
            };
            let mut rebuilt = arm.clone();
            let mut cursor = start;
            let mut file_ok = true;
            for line in &file.imports {
                let emitted = emit_import(line, &file.value_used, &kits);
                match import_statements_aim(line, &file.value_used, &kits) {
                    Some(built) => {
                        if built.len() != emitted.len() {
                            structural.push(format!(
                                "{}: {} statements built, {} emitted ({line:?})",
                                dir.display(),
                                built.len(),
                                emitted.len()
                            ));
                            file_ok = false;
                            break;
                        }
                        for statement in built {
                            if !rebuilt.statements.get(cursor).is_some_and(is_import) {
                                structural.push(format!(
                                    "{}: statement {cursor} is not an import ({line:?})",
                                    dir.display()
                                ));
                                file_ok = false;
                                break;
                            }
                            let covered = Built::of(&statement);
                            tally.statements += covered.statements;
                            tally.default_bindings += covered.default_bindings;
                            tally.named_bindings += covered.named_bindings;
                            tally.renamed_bindings += covered.renamed_bindings;
                            tally.type_only += covered.type_only;
                            rebuilt.statements[cursor] = statement;
                            cursor += 1;
                            compared += 1;
                        }
                        if !file_ok {
                            break;
                        }
                    }
                    // The statement is the source as written (a plain import or a kit with no
                    // config): it stays the parsed one, so it takes its slots without a
                    // reconstruction.
                    None => {
                        passthrough += 1;
                        cursor += emitted.len();
                    }
                }
            }
            if !file_ok {
                continue;
            }
            if cursor != start + expected {
                structural.push(format!(
                    "{}: consumed {} of the {expected} emitted statements",
                    dir.display(),
                    cursor - start
                ));
                continue;
            }
            files_compared += 1;
            if abc_of(&arm) != abc_of(&rebuilt) {
                mismatched.push(dir.display().to_string());
            }
        }
        println!(
            "AIM-IMPORT fixtures={fixtures} files={files_compared} compared={compared} \
passthrough={passthrough} empty={empty} default={} named={} renamed={} type-only={} \
skipped={skipped} structural={structural:?} mismatched={mismatched:?}",
            tally.default_bindings, tally.named_bindings, tally.renamed_bindings, tally.type_only
        );
        assert!(
            structural.is_empty(),
            "{} structural: {structural:?}",
            structural.len()
        );
        assert!(
            mismatched.is_empty(),
            "{} mismatched: {mismatched:?}",
            mismatched.len()
        );
        assert!(compared >= 30, "only {compared} import statements compared");
        assert!(
            tally.default_bindings > 0 && tally.named_bindings > 0 && tally.renamed_bindings > 0,
            "a construction branch was never reached: {tally:?}",
            tally = (
                tally.default_bindings,
                tally.named_bindings,
                tally.renamed_bindings
            )
        );
    }
}
