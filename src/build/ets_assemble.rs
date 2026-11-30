//! ets-assemble: compile an `.ets` source tree into a merged `modules.abc`.
//!
//! Pages (`@Component` files) go through the full transpile pass; every other
//! file (EntryAbility, workers, …) gets its kit imports rewritten to the
//! `@ohos:` form es2abc expects and is otherwise copied verbatim. The mirror
//! mirror tree lands under `<ts_root>/<module>/<rel>`, so a record name is
//! `<module>.<path>`.

use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_ast::ast::{TSEnumDeclaration, TSInterfaceDeclaration, TSTypeAliasDeclaration};
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::build::lower::ets_transpile::TranspileOptions;
use crate::build::stage::process_import::load_kit_configs;

/// Resolve the SDK's `es2abc` launcher.
///
/// The binary sits under a subdirectory named for the host the SDK was unpacked for:
/// `build-win` on Windows, `build-mac` on macOS, plain `build` on Linux. All three are
/// probed in that order rather than assuming one from `cfg!`, because a release build must
/// work on every platform the npm package targets — including both Linux targets.
pub fn sdk_es2abc() -> Result<PathBuf, String> {
    // The device ships no es2abc executable: the merge runs in-process against
    // libes2abc.so, so this is only the argv[0] stand-in there.
    #[cfg(feature = "ohos")]
    {
        Ok(PathBuf::from("es2abc"))
    }
    #[cfg(not(feature = "ohos"))]
    {
        let root =
            crate::sdk::manage::sdk_root().ok_or_else(|| "no SDK root resolved".to_string())?;
        let ark =
            crate::sdk::manage::component_root(&root, "ets").join("build-tools/ets-loader/bin/ark");
        es2abc_under(&ark).ok_or_else(|| {
            format!(
                "es2abc not found under {} (probed build-win, build-mac, build)",
                ark.display()
            )
        })
    }
}

/// Locate the launcher under any of the host-specific layouts, in probe order.
#[cfg(not(feature = "ohos"))]
fn es2abc_under(ark: &std::path::Path) -> Option<PathBuf> {
    for sub in ["build-win", "build-mac", "build"] {
        for name in crate::support::platform::exe_names("es2abc") {
            let candidate = ark.join(sub).join("bin").join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Names the installed SDK declares in the global scope, for the redeclaration rule.
///
/// The reference reports `Cannot redeclare block-scoped variable 'Counter'.` when a file declares a
/// class or interface the SDK already has (`fixtures/type-redeclare`). The names are read from the
/// `declare class` / `declare interface` heads of the SDK's `ets/api/*.d.ts` and
/// `ets/component/*.d.ts`; when no such files are found the set stays unpublished and the checker
/// claims nothing.
pub(crate) fn read_global_declarations(sdk: &Path) -> Option<std::collections::HashSet<String>> {
    use std::collections::HashSet;
    let mut names: HashSet<String> = HashSet::new();
    let Ok(entries) = std::fs::read_dir(sdk) else {
        return None;
    };
    for entry in entries.flatten() {
        let root = entry.path();
        for base in [root.join("ets"), root.join("openharmony/ets")] {
            // Both folders: a component declares its global name as `declare const Counter:
            // CounterInterface`, and a file that declares a class of that name is refused as a
            // redeclaration (`fixtures/type-redeclare`). An *interface* of a component's name is a
            // different case — `arkts-unique-names` answers it (`fixtures/arkts-unique-names`) —
            // so the rule that reads this set judges classes only.
            for folder in [base.join("api"), base.join("component")] {
                let Ok(files) = std::fs::read_dir(&folder) else {
                    continue;
                };
                for file in files.flatten() {
                    let path = file.path();
                    let Some(name) = path.file_name().and_then(|it| it.to_str()) else {
                        continue;
                    };
                    if !name.ends_with(".d.ts") {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    for line in text.lines() {
                        // Only the file's own top level: `class Holder` nested inside a
                        // `declare namespace contact { … }` is namespace-scoped and does not
                        // collide with a page's class of that name
                        // (`fixtures/type-class-member` measures a page declaring `Holder`).
                        if line.len() != line.trim_start().len() {
                            continue;
                        }
                        let line = line.trim_start();
                        let line = line.strip_prefix("export ").unwrap_or(line);
                        let line = line.strip_prefix("declare ").unwrap_or(line);
                        // Only a `class` declaration (and the `declare const X: XInterface`
                        // shape ArkUI components use) collides with a page's class: an SDK
                        // `interface Point` does not, and counting it made
                        // `fixtures/redeclare-sdk-builtin-name` report a redeclaration the
                        // reference does not.
                        let Some(rest) = line
                            .strip_prefix("class ")
                            .or_else(|| line.strip_prefix("const "))
                            .or_else(|| line.strip_prefix("function "))
                            .or_else(|| line.strip_prefix("enum "))
                        else {
                            continue;
                        };
                        let declared: String = rest
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                            .collect();
                        if !declared.is_empty() {
                            names.insert(declared);
                        }
                    }
                }
            }
        }
    }
    (!names.is_empty()).then_some(names)
}

/// Members of the primitive types, from the TypeScript standard library the loader ships.
///
/// `Property 'notARealMethod' does not exist on type 'string'.` is the type checker's answer for a
/// member the primitive does not have (measured 7:24 of `fixtures/type-primitive-member`), so the
/// set it accepts comes from the same files the compiler reads: every `interface String`,
/// `interface Number` and `interface Boolean` in `<ets>/build-tools/ets-loader/node_modules/
/// typescript/lib/lib.es*.d.ts`.
/// 发布本模块的资源名表：`$r('app.<kind>.<name>')` 与 `$rawfile('<name>')` 的缺失诊断要靠它
/// （参考侧 10903329 / 10904333）。
///
/// 名字来自模块的 `resources/<kind>/` 目录：JSON 资源取文件名，`rawfile` 取相对路径。
pub fn publish_resource_names(project_dir: &Path, member: &str) {
    use std::collections::HashSet;
    let root = project_dir.join(member).join("resources");
    let root = if root.is_dir() {
        root
    } else {
        project_dir.join("resources")
    };
    let mut names: HashSet<(String, String)> = HashSet::new();
    let mut rawfiles: HashSet<String> = HashSet::new();
    // 资源按 qualifier 分层：`resources/base/element/string.json`。只有文件名是资源名的地方
    // 才取 json 条目里的 `name`，所以整棵树都要走一遍。
    collect_resource_names(&root, &mut names, &mut rawfiles);
    // Member level: one table per module, so it goes to the model by member rather than through
    // the project-level install (`stage/program.rs`).
    crate::build::stage::program::publish_resources(
        project_dir,
        member,
        crate::build::stage::program::ResourceNames::from_parts(names, rawfiles),
    );
}

fn collect_resource_names(
    dir: &Path,
    names: &mut std::collections::HashSet<(String, String)>,
    rawfiles: &mut std::collections::HashSet<String>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            match file_name.as_str() {
                // `rawfile/` 下是原样拷进包的文件。
                "rawfile" => collect_rawfiles(&path, &path, rawfiles),
                // `media/` 下没有清单：文件名（去掉扩展名）就是资源名。
                "media" => {
                    if let Ok(files) = std::fs::read_dir(&path) {
                        for file in files.flatten() {
                            let name = file.file_name().to_string_lossy().to_string();
                            if let Some((stem, _)) = name.rsplit_once('.') {
                                names.insert(("media".to_string(), stem.to_string()));
                            }
                        }
                    }
                }
                _ => collect_resource_names(&path, names, rawfiles),
            }
            continue;
        }
        if !file_name.ends_with(".json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        for (kind, entries) in doc.as_object().into_iter().flatten() {
            for entry in entries.as_array().into_iter().flatten() {
                if let Some(found) = entry.get("name").and_then(|value| value.as_str()) {
                    names.insert((kind.clone(), found.to_string()));
                }
            }
        }
    }
}

/// `rawfile` 下的相对路径。
fn collect_rawfiles(root: &Path, dir: &Path, out: &mut std::collections::HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rawfiles(root, &path, out);
            continue;
        }
        if let Ok(rel) = path.strip_prefix(root) {
            out.insert(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// 发布 `CustomDialogControllerOptions` 的合法键：SDK 的 `component/custom_dialog_controller.d.ts`
/// 里那个接口的成员名。参考侧对未知名报
/// `Argument of type '{ … }' is not assignable to parameter of type 'CustomDialogControllerOptions'.`
/// 收集整棵树里 `@Extend(...)` 的函数名（跨文件可见）。
pub fn publish_extend_styles(root: &Path) {
    let mut names: std::collections::HashSet<String> = Default::default();
    collect_extend_styles(root, &mut names);
    crate::build::stage::program::publish_styles(names);
}

fn collect_extend_styles(dir: &Path, out: &mut std::collections::HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_extend_styles(&path, out);
            continue;
        }
        let is_source = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e == "ets" || e == "ts");
        if !is_source {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut pending = false;
        for line in text.lines() {
            let trimmed = line.trim_start();
            let mut rest = None;
            if let Some(after) = trimmed.strip_prefix("@Extend(") {
                let tail = after.find(')').map(|i| &after[i + 1..]).unwrap_or("");
                rest = Some(tail.to_string());
            } else if pending {
                rest = Some(trimmed.to_string());
            }
            let Some(rest) = rest else {
                pending = false;
                continue;
            };
            let tail = rest.trim_start();
            if let Some(after) = tail.strip_prefix("function ") {
                let name: String = after
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if !name.is_empty() {
                    out.insert(name);
                }
                pending = false;
            } else {
                // `@Extend(...)` 独占一行时，函数名在下一行。
                pending = tail.is_empty();
            }
        }
    }
}

pub(crate) fn read_dialog_options(sdk: &Path) -> Option<std::collections::HashSet<String>> {
    use std::collections::HashSet;
    let mut names: HashSet<String> = HashSet::new();
    let Ok(entries) = std::fs::read_dir(sdk) else {
        return None;
    };
    for entry in entries.flatten() {
        for base in [
            entry.path().join("openharmony/ets/component"),
            entry.path().join("ets/component"),
        ] {
            let Ok(text) = std::fs::read_to_string(base.join("custom_dialog_controller.d.ts"))
            else {
                continue;
            };
            let mut inside = false;
            for line in text.lines() {
                let trimmed = line.trim();
                // 声明行是 `declare interface CustomDialogControllerOptions {`。
                if trimmed.contains("interface CustomDialogControllerOptions") {
                    inside = true;
                    continue;
                }
                if inside {
                    if trimmed == "}" {
                        break;
                    }
                    if let Some(colon) = trimmed.find(':') {
                        let name = trimmed[..colon].trim().trim_end_matches('?').trim();
                        if !name.is_empty() && !name.starts_with('*') && !name.starts_with('/') {
                            names.insert(name.to_string());
                        }
                    }
                }
            }
        }
    }
    (!names.is_empty()).then_some(names)
}

/// Every `interface Name { … }` in one standard-library file, name paired with its body text.
///
/// The body is found by counting braces, so a member whose type is itself an object literal does
/// not end the interface early.
fn standard_library_interfaces(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(at) = text[from..].find("interface ") {
        let start = from + at + "interface ".len();
        from = start;
        let name: String = text[start..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if name.is_empty() {
            continue;
        }
        // Skip the type parameters and the heritage clause to the opening brace.
        let Some(open) = text[start..].find('{') else {
            continue;
        };
        let body_start = start + open + 1;
        let mut depth = 1usize;
        let mut end = body_start;
        for (offset, ch) in text[body_start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = body_start + offset;
                        break;
                    }
                }
                _ => {}
            }
        }
        if end <= body_start {
            continue;
        }
        out.push((name, text[body_start..end].to_string()));
        from = end;
    }
    out
}

/// Member names declared in an interface body: properties and methods alike.
fn standard_library_members(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim_start();
        let trimmed = trimmed
            .strip_prefix("readonly ")
            .or_else(|| trimmed.strip_prefix("static "))
            .unwrap_or(trimmed);
        let member: String = trimmed
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if member.is_empty() {
            continue;
        }
        let after = &trimmed[member.len()..];
        if after.starts_with('(') || after.starts_with(':') || after.starts_with('?') {
            out.push(member);
        }
    }
    out
}

pub(crate) fn read_primitive_members(
    sdk: &Path,
) -> Option<std::collections::HashMap<String, std::collections::HashSet<String>>> {
    use std::collections::{HashMap, HashSet};
    let mut members: HashMap<String, HashSet<String>> = HashMap::new();
    let Ok(entries) = std::fs::read_dir(sdk) else {
        return None;
    };
    for entry in entries.flatten() {
        let root = entry.path();
        for base in [root.join("ets"), root.join("openharmony/ets")] {
            let lib = base.join("build-tools/ets-loader/node_modules/typescript/lib");
            let Ok(files) = std::fs::read_dir(&lib) else {
                continue;
            };
            for file in files.flatten() {
                let name = file.file_name();
                let Some(name) = name.to_str() else { continue };
                if !name.starts_with("lib.es") || !name.ends_with(".d.ts") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(file.path()) else {
                    continue;
                };
                // Every interface in the standard library, not only the three primitive ones.
                // `Uint8Array`, `Map`, `Array` and friends are declared here too, and a member read
                // on one of them is only decidable against this table: leaving them out made every
                // `pixels.length` / `set.size` a missing property
                // (measured on a live project: `Uint8Array` was reported as having no `length`,
                // `slice`, `subarray`, `set`, `fill` — all of which it declares).
                for (name, body) in standard_library_interfaces(&text) {
                    let set = members.entry(name).or_default();
                    for member in standard_library_members(&body) {
                        set.insert(member);
                    }
                }
                // The primitive spellings the checker keys on are the lowercase forms; the
                // library declares `interface String`, so map both to the same set.
                for (interface_name, kind) in [
                    ("String", "string"),
                    ("Number", "number"),
                    ("Boolean", "boolean"),
                ] {
                    if let Some(set) = members.get(interface_name).cloned() {
                        members.insert(kind.to_string(), set);
                    }
                }
            }
        }
    }
    (!members.is_empty()).then_some(members)
}

/// Reads the ArkUI attribute names the reference accepts, for the component attribute check.
///
/// Two sources, both from the installed SDK: `components/*.json` gives each component's own
/// attributes (`Text` → `fontColor`, `fontSize`, …), and `component/common.d.ts` gives the ones
/// every component inherits (`CommonMethod`: `width`, `height`, `onClick`, …). Measured message:
/// `Property 'notARealAttribute' does not exist on type 'TextAttribute'.`
/// The components the SDK declares outside the ArkUI component metadata: `@Component struct`s under
/// `hms/ets/api/*.d.ets` (`external_component_map`). Each carries its non-method members with the
/// type text the reference prints, so a parameter literal can be judged against it.
pub(crate) fn read_external_components(
    sdk: &Path,
) -> Option<crate::build::stage::ets_checker::ExternalMembers> {
    use std::collections::HashMap;
    let mut table: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let Ok(entries) = std::fs::read_dir(sdk) else {
        return None;
    };
    for entry in entries.flatten() {
        for base in [
            entry.path().join("hms/ets/api"),
            entry.path().join("ets/api"),
        ] {
            let Ok(files) = std::fs::read_dir(&base) else {
                continue;
            };
            for file in files.flatten() {
                let name = file.file_name();
                let Some(name) = name.to_str() else { continue };
                if !(name.ends_with(".d.ets") || name.ends_with(".d.ts")) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(file.path()) else {
                    continue;
                };
                for (component, members) in external_structs(&text) {
                    table.entry(component).or_insert(members);
                }
            }
        }
    }
    (!table.is_empty()).then_some(table)
}

/// Every `@Component … struct Name { … }` in one declaration file, with its non-method members.
fn external_structs(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut found = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0usize;
    while index < lines.len() {
        let line = lines[index].trim();
        if line.starts_with("@Component") && index + 1 < lines.len() {
            let next = lines[index + 1].trim();
            if let Some(rest) = next.strip_prefix("export struct ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if !name.is_empty() {
                    let mut members: Vec<(String, String)> = Vec::new();
                    let mut depth = 0usize;
                    let mut cursor = index + 1;
                    while cursor < lines.len() {
                        let inner = lines[cursor].trim();
                        depth += inner.matches('{').count();
                        depth = depth.saturating_sub(inner.matches('}').count());
                        if cursor > index + 1 && depth == 0 {
                            break;
                        }
                        if depth == 1 {
                            if let Some((member, spelling)) = struct_member(inner) {
                                members.push((member, spelling));
                            }
                        }
                        cursor += 1;
                    }
                    found.push((name, members));
                    index = cursor;
                    continue;
                }
            }
        }
        index += 1;
    }
    found
}

/// One `name: Type;` member line, reduced to the reference's spelling: optional, namespace
/// prefixes dropped, `AsyncCallback<T>` widened to `AsyncCallback<T, void>`.
fn struct_member(line: &str) -> Option<(String, String)> {
    if line.starts_with('@')
        || line.starts_with("build")
        || line.starts_with('/')
        || line.starts_with('*')
        || line.is_empty()
    {
        return None;
    }
    let colon = line.find(':')?;
    let name = line[..colon].trim();
    if name.is_empty() || name.contains('(') {
        return None;
    }
    let mut spelling = line[colon + 1..]
        .trim()
        .trim_end_matches(';')
        .trim()
        .to_string();
    if spelling.contains('(') {
        return None;
    }
    if let Some(open) = spelling.find('<') {
        let head = spelling[..open].to_string();
        let inner = spelling[open + 1..].trim_end_matches('>').to_string();
        let inner = inner.rsplit('.').next().unwrap_or(&inner).to_string();
        spelling = if head == "AsyncCallback" && !inner.contains(',') {
            format!("{head}<{inner}, void>")
        } else {
            format!("{head}<{inner}>")
        };
    } else if let Some((_, tail)) = spelling.rsplit_once('.') {
        spelling = tail.to_string();
    }
    Some((name.to_string(), spelling))
}

/// 组件 json 里 `systemApi` 的**真值**，按 JS 的真值表判。
///
/// 参考实现写的是 `COMPONENT_MAP[e].systemApi && …`，不是「有没有这个键」：`component3d.json`
/// 明写 `"systemApi": false`，照键判会把 `environment` / `renderWidth` 这些普通属性名也豁免掉。
fn systemapi_component(value: &serde_json::Value) -> bool {
    match value.get("systemApi") {
        Some(serde_json::Value::Bool(found)) => *found,
        Some(serde_json::Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(serde_json::Value::String(text)) => !text.is_empty(),
        Some(serde_json::Value::Array(items)) => !items.is_empty(),
        Some(serde_json::Value::Object(map)) => !map.is_empty(),
        _ => false,
    }
}

/// `component/*.d.ts` 里一个 `declare class` 的解析结果：基类名、类体第一层声明的成员名。
type Declarations =
    std::collections::HashMap<String, (Option<String>, std::collections::HashSet<String>)>;

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// 一个类体（不含外层花括号）里**第一层**声明的成员名。
///
/// 认的是「名字后面跟着 `(`」，不按行切：签名可以跨行（`web.d.ts` 的 `onInterceptRequest`
/// 是一行，别处有把参数写进下一行的），按行切会把名字与括号分开、整条漏掉。只看第一层：
/// `someMethod(options: { nested(x: number): void })` 里的 `nested` 是参数类型的成员，不是
/// 组件属性，收进来会让判据凭空变宽。
fn class_members(body: &str) -> std::collections::HashSet<String> {
    const MODIFIERS: [&str; 9] = [
        "public",
        "private",
        "protected",
        "readonly",
        "static",
        "abstract",
        "declare",
        "get",
        "set",
    ];
    let bytes = body.as_bytes();
    let mut members = std::collections::HashSet::new();
    let mut depth = 0usize;
    let mut member_start = true;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'{' {
            depth += 1;
            member_start = false;
            index += 1;
            continue;
        }
        if byte == b'}' {
            depth = depth.saturating_sub(1);
            member_start = depth == 0;
            index += 1;
            continue;
        }
        if depth > 0 {
            index += 1;
            continue;
        }
        if byte == b';' {
            member_start = true;
            index += 1;
            continue;
        }
        if !member_start || !is_ident_start(byte) {
            if !byte.is_ascii_whitespace() {
                member_start = false;
            }
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && is_ident_continue(bytes[index]) {
            index += 1;
        }
        let name = &body[start..index];
        // 名字与 `(` 之间可以夹 `?`（可选成员）和类型参数列表（`foo<T>(…)`）。
        let mut probe = index;
        loop {
            while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
                probe += 1;
            }
            match bytes.get(probe) {
                Some(b'?') => probe += 1,
                Some(b'<') => {
                    let mut angle = 0i32;
                    while probe < bytes.len() {
                        match bytes[probe] {
                            b'<' => angle += 1,
                            b'>' if bytes.get(probe.saturating_sub(1)) != Some(&b'=') => {
                                angle -= 1;
                                if angle == 0 {
                                    probe += 1;
                                    break;
                                }
                            }
                            _ => {}
                        }
                        probe += 1;
                    }
                }
                _ => break,
            }
        }
        if bytes.get(probe) == Some(&b'(') {
            members.insert(name.to_string());
            member_start = false;
            index = probe;
            continue;
        }
        // 修饰符后面的真名另起一轮；其余形态（`id?: string;`、函数类型的字段）不是成员名。
        member_start = MODIFIERS.contains(&name);
    }
    members
}

/// `<dir>/*.d.ts` 里每个 `declare class <Name>[<泛型>] extends <Base>[<…>] { … }`，收成
/// 「类名 → (基类, 类体第一层成员)」。
///
/// 三种头部都要认：不带泛型（`declare class WebAttribute extends CommonMethod<WebAttribute>`）、
/// 带泛型（`declare class ProgressAttribute<Type extends keyof ProgressStyleMap = …> extends
/// CommonMethod<…>` —— 泛型夹在名字与 `extends` 之间，`<…>` 里的 `extends` 不是基类）、以及
/// `implements`。
fn collect_declarations(dir: &std::path::Path) -> Declarations {
    const DECLARE: &str = "declare class ";
    let mut declarations = Declarations::new();
    let Ok(files) = std::fs::read_dir(dir) else {
        return declarations;
    };
    for file in files.flatten() {
        let path = file.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if !name.ends_with(".d.ts") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // 注释先整段抹掉：JSDoc 里的花括号（`{@link …}`）会让「数花括号找类体」错位，注释里
        // 的散文也会被当成成员名。
        let text = crate::build::lex::without_comments(&text);
        let bytes = text.as_bytes();
        let mut search = 0usize;
        while let Some(at) = text[search..].find(DECLARE) {
            let head = search + at + DECLARE.len();
            let mut cursor = head;
            while cursor < bytes.len() && is_ident_continue(bytes[cursor]) {
                cursor += 1;
            }
            if cursor == head {
                search = head;
                continue;
            }
            let mut brace = cursor;
            let mut angle = 0i32;
            let mut base: Option<String> = None;
            while brace < bytes.len() {
                match bytes[brace] {
                    b'<' => angle += 1,
                    b'>' => {
                        if angle > 0 && bytes.get(brace.saturating_sub(1)) != Some(&b'=') {
                            angle -= 1;
                        }
                    }
                    b'{' if angle == 0 => break,
                    b'e' if angle == 0 && bytes[brace..].starts_with(b"extends ") => {
                        let mut from = brace + "extends ".len();
                        while from < bytes.len() && bytes[from].is_ascii_whitespace() {
                            from += 1;
                        }
                        let mut to = from;
                        while to < bytes.len() && is_ident_continue(bytes[to]) {
                            to += 1;
                        }
                        if to > from {
                            base = Some(text[from..to].to_string());
                            brace = to;
                            continue;
                        }
                    }
                    _ => {}
                }
                brace += 1;
            }
            let class = text[head..cursor].to_string();
            // 下一个声明从头找：类体判错（注释已抹掉，理论上不会）也不会吞掉后面的类。
            search = cursor;
            if brace >= bytes.len() {
                continue;
            }
            let body_start = brace + 1;
            let mut depth = 1usize;
            let mut body_end = body_start;
            while body_end < bytes.len() {
                match bytes[body_end] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                body_end += 1;
            }
            let members = class_members(&text[body_start..body_end.min(bytes.len())]);
            let entry = declarations
                .entry(class)
                .or_insert((base, std::collections::HashSet::new()));
            entry.1.extend(members);
        }
    }
    declarations
}

/// 一个组件的属性集合：`<Name>Attribute` 优先，其次 `<Name>`（`PageTransitionEnter` 这类不带
/// `Attribute` 后缀的声明），再把基类链上的成员并进来 —— `declare class ListAttribute extends
/// ScrollableCommonMethod<ListAttribute>`，`onWillScroll` / `flingSpeedLimit` 这些只在
/// `ScrollableCommonMethod` 上。
///
/// `None` 表示 SDK 里**没有**这个组件的声明类：`ArcList`、`HdsTabs`、`LocationButton`、
/// `PageTransitionEnter` 等 52 个（`components/*.json` 有、`component/*.d.ts` 里连名字都不
/// 出现），它们的属性名只有摘要 JSON 可依。
fn declared_attributes(
    name: &str,
    declarations: &Declarations,
) -> Option<std::collections::HashSet<String>> {
    let mut current = if declarations.contains_key(&format!("{name}Attribute")) {
        format!("{name}Attribute")
    } else if declarations.contains_key(name) {
        name.to_string()
    } else {
        return None;
    };
    let mut members = std::collections::HashSet::new();
    let mut seen = std::collections::HashSet::new();
    loop {
        if !seen.insert(current.clone()) {
            break;
        }
        let Some((base, own)) = declarations.get(&current) else {
            break;
        };
        members.extend(own.iter().cloned());
        let Some(base) = base else {
            break;
        };
        current = base.clone();
    }
    Some(members)
}

pub(crate) fn read_component_attributes(
    sdk: &Path,
) -> (
    Option<crate::build::stage::ets_checker::ComponentTables>,
    crate::build::stage::program::ComponentStyleNames,
) {
    use std::collections::{HashMap, HashSet};
    let mut attributes: HashMap<String, HashSet<String>> = HashMap::new();
    // `components/*.json` 的 `attrs`：每个组件一份**摘要**，与声明文件不全等（`web.json` 55 个
    // 名字，`WebAttribute` 164 个）。它仍然要留着，见下面属性表那段的第 3、4 条。
    let mut json_attrs: HashMap<String, HashSet<String>> = HashMap::new();
    // `component/*.d.ts` 的全部 `declare class`，属性表的真正来源。
    let mut declarations = Declarations::new();
    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    let mut common: HashSet<String> = HashSet::new();
    // `components/common_attrs.json` 的 `attrs`：参考侧 `COMMON_ATTRS`（210 个名字）。它与上面
    // `common.d.ts` 的 `CommonMethod`（214 个）**不是**一张表：16 个只有 JSON 有、20 个只有声明有。
    // 两套都留着 —— `10505001` 判据是声明，`10905228`/`10905360` 判据是这一套（见属性表那段第 5 条）。
    let mut common_json: HashSet<String> = HashSet::new();
    // 有 `attrs` 键的组件（`"attrs": []` 也算有）：`validate_ui_syntax.js::checkComponentAttrs`
    // 的第一层是 `!(!COMPONENT_MAP[e] || !COMPONENT_MAP[e].attrs)`，没有这个键的组件连公共属性
    // 都不认，所以「空集」和「没有这个键」必须分开记。
    let mut has_attrs_key: HashSet<String> = HashSet::new();
    // `COMPONENT_SYSTEMAPI_NAMES`（`component_map.js`）：`systemApi` 为真的那些组件的属性名
    // 并集。`validateStruct` 拿它做豁免 —— 内建属性同名检查是
    // `BUILDIN_STYLE_NAMES.has(t) && !COMPONENT_SYSTEMAPI_NAMES.has(t)` —— 所以只藏在系统
    // API 后面的组件，会把自己的属性名让给用户 struct。
    let mut systemapi: HashSet<String> = HashSet::new();
    // `WHITELISTNEW` (`external_component_map.js`): every component file is `require`d and
    // the one carrying `extWhiteList` assigns it — `Array.from(new Set(t.extWhiteList ||
    // []))`, so the last file with the key wins and duplicates are dropped.
    let mut ext_white_list: Vec<String> = Vec::new();
    let Ok(entries) = std::fs::read_dir(sdk) else {
        return (
            None,
            crate::build::stage::program::ComponentStyleNames::default(),
        );
    };
    for entry in entries.flatten() {
        let root = entry.path();
        // Three roots, not two: the HMS one is where the external (Hds) components live.
        // hvigor pushes `sdkInfo.getHmsArkDir()` into `process.env.externalApiPaths` for
        // every build, and the reference resolves each entry to
        // `<entry>/build-tools/ets-loader/components` — so on a DevEco SDK the external
        // component map and `EXT_WHITE_LIST` come from `hms`, never from
        // `openharmony`. An SDK without `hms/ets/build-tools` (the one hvolt installs)
        // resolves nothing here and the tables keep the 146 OpenHarmony components.
        for base in [
            root.join("ets"),
            root.join("openharmony/ets"),
            root.join("hms/ets"),
        ] {
            for (class, (parent, members)) in collect_declarations(&base.join("component")) {
                let entry = declarations
                    .entry(class)
                    .or_insert((parent, HashSet::new()));
                entry.1.extend(members);
            }
            let components = base.join("build-tools/ets-loader/components");
            if let Ok(files) = std::fs::read_dir(&components) {
                for file in files.flatten() {
                    let Ok(text) = std::fs::read_to_string(file.path()) else {
                        continue;
                    };
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    if let Some(list) = value.get("extWhiteList").and_then(|list| list.as_array()) {
                        ext_white_list.clear();
                        for declared in list.iter().filter_map(|entry| entry.as_str()) {
                            if !ext_white_list.iter().any(|seen| seen == declared) {
                                ext_white_list.push(declared.to_string());
                            }
                        }
                    }
                    let attrs: Vec<&str> = value
                        .get("attrs")
                        .and_then(|attrs| attrs.as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|attribute| attribute.as_str())
                        .collect();
                    // `components/common_attrs.json` 是唯一没有 `name` 的那个文件：它的 `attrs`
                    // 就是参考侧的 `COMMON_ATTRS`。别的没有 `name` 的文件照旧跳过。
                    let Some(name) = value.get("name").and_then(|name| name.as_str()) else {
                        for attribute in attrs {
                            common_json.insert(attribute.to_string());
                        }
                        continue;
                    };
                    if let Some(list) = value.get("children").and_then(|list| list.as_array()) {
                        let allowed: Vec<String> = list
                            .iter()
                            .filter_map(|child| child.as_str())
                            .map(|child| child.to_string())
                            .collect();
                        if !allowed.is_empty() {
                            children.insert(name.to_string(), allowed);
                        }
                    }
                    if let Some(list) = value.get("parents").and_then(|list| list.as_array()) {
                        let allowed: Vec<String> = list
                            .iter()
                            .filter_map(|parent| parent.as_str())
                            .map(|parent| parent.to_string())
                            .collect();
                        if !allowed.is_empty() {
                            // A name both roots declare keeps both lists: the reference
                            // merges them (`addExternalComponents` unions `parents`), and
                            // `TabContent` is exactly that case — `Tabs` from the
                            // OpenHarmony root, `HdsTabs` from the HMS one.
                            let merged = parents.entry(name.to_string()).or_default();
                            for parent in allowed {
                                if !merged.contains(&parent) {
                                    merged.push(parent);
                                }
                            }
                        }
                    }
                    // `COMPONENT_MAP[e].attrs && COMPONENT_MAP[e].attrs.length && …`：属性表为空的
                    // 组件（`Screen`、`RootScene`、`WindowScene`）一个名字都不让，哪怕它
                    // `systemApi` 为真。
                    if !attrs.is_empty() && systemapi_component(&value) {
                        for attribute in &attrs {
                            systemapi.insert((*attribute).to_string());
                        }
                    }
                    if value.get("attrs").is_some_and(serde_json::Value::is_array) {
                        has_attrs_key.insert(name.to_string());
                    }
                    let set = json_attrs.entry(name.to_string()).or_default();
                    for attribute in attrs {
                        set.insert(attribute.to_string());
                    }
                }
            }
            if let Ok(text) = std::fs::read_to_string(base.join("component/common.d.ts")) {
                if let Some(start) = text.find("declare class CommonMethod") {
                    let body = &text[start..];
                    let end = body.find("\n}").unwrap_or(body.len());
                    for line in body[..end].lines() {
                        let trimmed = line.trim_start();
                        let name: String = trimmed
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                            .collect();
                        if name.is_empty() || !trimmed[name.len()..].starts_with('(') {
                            continue;
                        }
                        common.insert(name);
                    }
                }
            }
        }
    }
    // ---- 属性表 ---------------------------------------------------------------------------
    //
    // `10505001 Property 'x' does not exist on type '<C>Attribute'.` 的判据是**声明文件**，
    // 不是 `components/*.json` 的 `attrs` 摘要：
    //
    // 1. 消息本身就是 TypeScript 的 2339（`ets-loader/node_modules/typescript/lib/typescript.js`
    //    里 `Property_0_does_not_exist_on_type_1_2339` 的原文），SDK 的 `ets_checker.js` 把 TS
    //    诊断原样打印（`printErrorCode` 的 TSC 分支）。
    // 2. 用 SDK 自带的那份 typescript（4.9.5）对 `component/index-full.d.ts`（138 条
    //    `/// <reference>`）做类型检查，取到的诊断是：`onInterceptRequest` 无诊断（`web.json`
    //    的 55 个名字里没有它，`web.d.ts:6612` 有它）；而 `webDebuggingAccess`、
    //    `DatePicker.useMilitaryTime`、`Counter.onStateChange`、`Gauge.labelConfig`、
    //    `Navigation.menuCount`、`List.onScrollBegin`、`Scroll.onScrollBegin` 全部 2339 ——
    //    这些名字在 `components/*.json` 的 `attrs` 里**有**、声明里没有。所以「attrs ∪ 声明」
    //    会继续放过这 56 个名字（18 个组件），与参考侧不符：属性集合以声明为准。
    // 3. JSON 的 `attrs` 在参考侧另有用途，所以字段照旧读：`component_map.js` 把它并进
    //    `BUILDIN_STYLE_NAMES`（`10905228` 的判据）与 `COMPONENT_SYSTEMAPI_NAMES`，
    //    `validate_ui_syntax.js::checkComponentAttrs`（`10905360` 的判据）读的也是这个集合。
    //    P2 起这**两套判据分开发出**：声明侧只服务 `10505001`（`set_component_attributes`），
    //    JSON 侧服务 `10905228`/`10905360`（`set_builtin_style_tables`）。拆开之前它们混用
    //    同一张声明侧表，偏差是**双向**的，不是「只会少报」：`10905228` 的全局集合窄 56 个
    //    名字、宽 208 个；`10905360` 的逐组件判据宽 3487 对、窄 2807 对
    //    （`P2-SPLIT-ANALYSIS.md` §1.3 / §1.5 / §4）。
    // 4. 声明里没有这个组件（`ArcList`、`HdsTabs`、`LocationButton` 等 52 个）时保留 JSON 的
    //    `attrs`：`component_accepts` 对「表里有这个组件、集合为空」返回 `Some(false)`，空集
    //    会把它们的**每一个**属性名都判成缺失。
    // 5. 两套 `common` 不要混：这里的 `common` 来自 `common.d.ts` 的 `CommonMethod`（214 个），
    //    参考侧的 `COMMON_ATTRS` 来自 `components/common_attrs.json`（210 个，16 缺 / 20 多），
    //    上面读进 `common_json` 的那份才是 `10905360` 的判据；并把 `has_attrs_key` 一起交出去
    //    —— JSON 里没有 `attrs` 键的 9 个组件，参考侧连公共表都不认。合起来会让 `10505001`
    //    立刻变宽（16 个不存在的名字被放过），所以两边分开存、分开查。
    for (name, attrs) in &json_attrs {
        let set = attributes.entry(name.clone()).or_default();
        match declared_attributes(name, &declarations) {
            Some(members) => set.extend(members),
            None => set.extend(attrs.iter().cloned()),
        }
    }
    // `EXT_WHITE_LIST` is what decides whether the Hds nav components take the
    // `processTabAndNav` treatment; an SDK with no HMS components directory publishes an
    // empty list, and every consumer falls back to the two built-ins (`pre_define.rs`).
    // ADR §6.3: it belongs to the JSON side, so it travels with `json_attrs` and is published
    // by `ProgramModel::install` whether or not the declaration table came out non-empty.
    // The JSON side as a whole (this list included) now travels that way: `json_attrs`,
    // `has_attrs_key` and `common_json` go into `ComponentStyleNames`, which `install` hands to
    // the checker as its own table — never merged into the declarations above.
    let tables = if attributes.is_empty() || common.is_empty() {
        None
    } else {
        Some(
            crate::build::stage::ets_checker::ComponentTables::from_parts(
                attributes, common, parents, children,
            ),
        )
    };
    (
        tables,
        crate::build::stage::program::ComponentStyleNames::from_json(
            json_attrs,
            has_attrs_key,
            common_json,
            systemapi,
            ext_white_list,
        ),
    )
}

/// Top-level names a declaration file introduces, or `None` when it re-exports everything
/// (`export *`), in which case nothing can be called missing.
/// The names a declaration file carries in *value* position: what `typeof <module>` has.
///
/// `declared_names` also counts `interface`/`type`, which live in the type space only; a member
/// read on the imported namespace finds just these.
pub(crate) fn declared_value_names(text: &str) -> Option<std::collections::HashSet<String>> {
    // `export *` 的模块仍要收本文件自己声明的名字：`@ohos.file.fs` 既有 `export *` 又有
    // `function openSync(…)`、`enum OpenMode`，整份放弃会把它们全判成不存在
    // （`fixtures/configuration-page` 的 1209:21、1210:10）。re-export 来的名字收不到。
    let _re_exports_everything = text.contains("export *");
    let mut names = std::collections::HashSet::new();
    // 聚合模块（`@kit.CoreFileKit`）只重导出：`export { openSync, OpenMode } from '@ohos.file.fs'`。
    // 这类模块的 d.ts 里没有自己的声明，只查本文件会把 `fs.openSync` 判成不存在
    // （`fixtures/configuration-page` 的 1209:21：`fs` 来自 `@kit.CoreFileKit`）。
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("export {") else {
            continue;
        };
        let Some(close) = rest.find('}') else {
            continue;
        };
        for part in rest[..close].split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let exported = match part.rsplit_once(" as ") {
                Some((_, alias)) => alias.trim(),
                None => part,
            };
            if !exported.is_empty() {
                names.insert(exported.to_string());
            }
        }
    }
    // 多行 `declare namespace fs { … }` 体里的成员也要收：`fs.copy` 在 `@ohos.file.fs` 里
    // 就是这种多行形式，只取单行体会漏（`fixtures/configuration-page` 的 1290:10）。
    for keyword in ["function ", "const ", "let ", "var ", "class ", "enum "] {
        let mut rest = text;
        while let Some(at) = rest.find(keyword) {
            rest = &rest[at + keyword.len()..];
            let member: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !member.is_empty() {
                names.insert(member);
            }
        }
    }
    // `declare namespace fs { function copy(…) … }`：模块的导出面是 `fs` 这个命名空间，
    // `fs.copy` 的成员写在命名空间体内，只收顶层名会把它们全判成不存在
    // （`fixtures/configuration-page` 的 1290:10）。
    for line in text.lines() {
        let trimmed = line.trim_start();
        let body = trimmed
            .strip_prefix("export declare namespace ")
            .or_else(|| trimmed.strip_prefix("declare namespace "))
            .or_else(|| trimmed.strip_prefix("export namespace "))
            .or_else(|| trimmed.strip_prefix("namespace "));
        let Some(body) = body else {
            continue;
        };
        let name: String = body
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        let Some(open) = body.find('{') else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        // 只在单行体（`namespace fs { function copy(): void }`）上取；多行体的成员在同文件
        // 里已有顶层 `declare` 形式。
        let inner = &body[open + 1..];
        let inner = inner.split('}').next().unwrap_or("");
        for keyword in ["function ", "const ", "let ", "var ", "class ", "enum "] {
            let mut rest = inner;
            while let Some(at) = rest.find(keyword) {
                rest = &rest[at + keyword.len()..];
                let member: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if !member.is_empty() {
                    names.insert(member);
                }
            }
        }
    }
    for line in text.lines() {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let line = line.strip_prefix("declare ").unwrap_or(line);
        let line = line.strip_prefix("default ").unwrap_or(line);
        let line = line.strip_prefix("abstract ").unwrap_or(line);
        for keyword in [
            "class ",
            "function ",
            "const ",
            "let ",
            "var ",
            "enum ",
            "namespace ",
            "module ",
            "struct ",
        ] {
            let Some(rest) = line.strip_prefix(keyword) else {
                continue;
            };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() {
                names.insert(name);
            }
            break;
        }
    }
    Some(names)
}

/// `export declare function f(...): T;` 的返回类型表：`f` → `T`（原文，去首尾空白）。
///
/// 只读声明文件：带实现的函数由 `ets_checker` 自己的签名表覆盖。
fn declared_returns(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let line = line.strip_prefix("declare ").unwrap_or(line);
        let Some(rest) = line.strip_prefix("function ") else {
            continue;
        };
        let Some(open) = rest.find('(') else {
            continue;
        };
        let name = rest[..open].trim().to_string();
        let Some(close) = rest.rfind("):") else {
            continue;
        };
        let ty = rest[close + 2..]
            .trim()
            .trim_end_matches(';')
            .trim()
            .to_string();
        if !name.is_empty() && !ty.is_empty() {
            out.push((name, ty));
        }
    }
    out
}

pub(crate) fn declared_names(text: &str) -> Option<std::collections::HashSet<String>> {
    if text.contains("export *") {
        return None;
    }
    let mut names = std::collections::HashSet::new();
    for line in text.lines() {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let line = line.strip_prefix("declare ").unwrap_or(line);
        let line = line.strip_prefix("default ").unwrap_or(line);
        let line = line.strip_prefix("abstract ").unwrap_or(line);
        for keyword in [
            "class ",
            "interface ",
            "function ",
            "const ",
            "let ",
            "var ",
            "type ",
            "enum ",
            "namespace ",
            "module ",
            // `@Component export struct MapComponent { … }` is how an ArkUI-shaped module
            // declares a component (`fixtures/hms-component-params`).
            "struct ",
        ] {
            let Some(rest) = line.strip_prefix(keyword) else {
                continue;
            };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() {
                names.insert(name);
            }
            break;
        }
        // `export { A, B as C };`
        if let Some(rest) = line.strip_prefix('{') {
            for part in rest.split('}').next().unwrap_or_default().split(',') {
                let part = part.trim();
                let name = part.rsplit(" as ").next().unwrap_or(part).trim();
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                {
                    names.insert(name.to_string());
                }
            }
        }
    }
    Some(names)
}

/// Resolve the SDK's `kit_configs` directory (the ets-loader kit table es2abc
/// imports by `@ohos:`). DevEco-style roots carry `ets/...` directly; hvolt
/// downloads land under `openharmony/ets/...`.
/// Every `kit_configs` directory in the SDK, not just the first one found.
///
/// An SDK ships two: the OpenHarmony one and the HMS one. Some kits exist in only one of
/// them (`@kit.DeskTopExtensionKit` is HMS-only), so picking a single directory silently
/// drops those kits and leaves their imports unresolvable on the device.
pub fn sdk_kit_configs() -> Result<Vec<PathBuf>, String> {
    let sdk = crate::sdk::manage::sdk_root().ok_or_else(|| "no SDK root resolved".to_string())?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&sdk)
        .map_err(|e| format!("read sdk root {}: {e}", sdk.display()))?
        .flatten()
    {
        let root = entry.path();
        for candidate in [
            root.join("ets/build-tools/ets-loader/kit_configs"),
            root.join("openharmony/ets/build-tools/ets-loader/kit_configs"),
            root.join("hms/ets/build-tools/ets-loader/kit_configs"),
        ] {
            if candidate.is_dir() && !dirs.contains(&candidate) {
                dirs.push(candidate);
            }
        }
    }
    if dirs.is_empty() {
        return Err("kit_configs not found under SDK root".to_string());
    }
    dirs.sort();
    Ok(dirs)
}

/// Run the two-stage pass: transpile/rewrite into `ts_root`, then merge via
/// es2abc. Returns the path of the produced abc.
/// One module staged into the merged abc: the ETS tree that supplies it and the entry
/// declaration the device resolves against.
pub struct StageModule<'a> {
    pub name: &'a str,
    pub dir: &'a Path,
    /// The module-relative source the device addresses the module by (`EntryAbility.ets`).
    /// It is one of `entries`; the merged abc's loadable entry record is named after it.
    pub entry_file: &'a str,
    /// Module-relative compile roots: the module's pages, its abilities and its own entry.
    /// The merged abc carries these sources and everything they import. The reference builds
    /// the same set from `loader.json`'s `compileEntry` (pages, router-map targets) plus
    /// module.json's ability `srcEntry`, and hands it to rollup as the input graph.
    ///
    /// Empty = compile every source under `dir`. That is the rule for an HSP/HAR module: the
    /// reference puts its whole `ets/` tree into `compileEntry`
    /// (`generate-loader-json.js`: `allowToCollectEtsFolder`).
    pub entries: &'a [String],
    /// The module is a HAR (`hvolt.toml` `[module] type = "har"`).
    ///
    /// Reaches the lowering as `projectConfig.compileHar`, which decides one generated value:
    /// a `NavDestination`'s page path is `""` while a HAR compiles
    /// (`process_component_build.js::navigationOrNavDestinationCreateContent`).
    pub compile_har: bool,
    /// The `main` the module's `hvolt.toml` declares (`Index.ets` → `Index`).
    ///
    /// It is the name other modules address this one by. `None` falls back to the module's
    /// own manifest on disk, which is how a project that has not migrated still resolves.
    pub main: Option<&'a str>,
}

/// Everything a merge needs besides the staged sources themselves.
pub struct AssembleOptions<'a> {
    pub bundle: &'a str,
    pub version: &'a str,
    /// The app's `versionCode` (`AppFields::version_code`, derived from `version` when the
    /// project does not pin one): the `VERSION_CODE` the generated profile exports.
    pub version_code: u32,
    /// app.json5 `bundleType`: `"app"` or `"atomicService"` (`BUNDLE_TYPE`).
    pub bundle_type: &'a str,
    /// The product being built (`build-profile.json5` `products[].name`); also the directory
    /// the generated profile sits under (`<module>/build/<product>/generated/…`).
    pub product: &'a str,
    /// The module target the profile is generated for (`products[].targets[].name`, `default`).
    pub target: &'a str,
    /// hvigor's `getBuildModeName()`: `"debug"` or `"release"` (`BUILD_MODE_NAME`).
    pub build_mode: &'a str,
    /// app.json5 `buildVersion`; `None` when the app does not declare one — hvigor then leaves
    /// `BUILD_VERSION` out of the generated profile entirely.
    pub build_version: Option<&'a str>,
    pub kit_configs_dir: &'a [std::path::PathBuf],
    pub es2abc: &'a Path,
    pub compile_context_info: Option<&'a Path>,
    pub packages: &'a [crate::build::deps::npm::Package],
    pub target_api_version: u32,
    /// Debug build: the compiler records named lexical environments and debug info.
    pub debug: bool,
}

/// One package's abc: which staged modules go into it, and where it is written.
///
/// A multi-module project produces one package per module type — an entry/feature module's
/// `.hap` and a shared module's `.hsp` — and each carries its own `ets/modules.abc`
/// (`.scratch/multi-module/truth/`: the entry package's abc has zero `&shared.` records, the
/// shared package's has its own two). `entry_module` is the module the package is built for:
/// the records it names carry no version (`&shared.src.main.Index&`), which is what the device
/// addresses the package's own entry by.
pub struct AbcPackage<'a> {
    pub entry_module: &'a str,
    /// The staged module trees whose files belong in this abc.
    pub modules: &'a [String],
    pub out_abc: &'a Path,
    pub compile_context_info: Option<&'a Path>,
}

/// The card (widget) pages of the module being built — the reference's `projectConfig.cardObj`.
///
/// The reference fills that map while it loads the project (`main.js::readCardForm`, reached
/// from `loadEntryObj -> setCardPages -> readCardResource`): a `module.json5`
/// `extensionAbilities[].metadata[].resource` names a `$profile:<name>`, that `<name>.json`
/// carries the widget definitions, and every definition with `type === "eTS"` or
/// `uiSyntax === "arkts"` whose source exists contributes
/// `cardObj[path.resolve(projectPath, "..", form.src + ".ets")] =
/// sourcePath.replace(/^\.\//, "")` — that is the widget source without its `.ets` and
/// without its `./` — with `projectPath` the module's `ets` source root. The value is
/// what the entry function emits as its card string literal
/// (`addCardStringliteral`: `<bundle>/<module>/<value>`).
///
/// hvolt carries the same table as `[[module.forms]]` (`support/config.rs::FormDef`, filled by
/// `project::import::form_defs` out of `form_config.json`) and names a file the same way
/// (`ets/<page>.ets`, relative to `src/main`, which is what `check_types` hands the checker), so
/// [`publish_card_pages`] keys the table by the form's `src` with `./` and the separator
/// normalised and the `.ets` kept (that is the page the checker names), and stores the
/// reference's value for that same form.
///
/// The table is replaced per module, not accumulated: the keys are module-relative, so two
/// modules that both carry `ets/pages/Index.ets` would otherwise collide, and the checker walks
/// one module's files at a time.
///
/// Nothing reads it yet: the codes it gates (`10905215`, `10905216`, `10906218`) are read by
/// `process_ui_syntax::diagnostics::ProjectSwitches::card`, whose per-file resolver is that
/// module's `for_file` — wiring it is a change in `src/build/stage/ets_checker.rs`, which
/// another agent owns. Publishing changes no artifact.
static CARD_PAGES: std::sync::OnceLock<
    std::sync::RwLock<std::collections::BTreeMap<String, String>>,
> = std::sync::OnceLock::new();

fn card_pages() -> &'static std::sync::RwLock<std::collections::BTreeMap<String, String>> {
    CARD_PAGES.get_or_init(|| std::sync::RwLock::new(std::collections::BTreeMap::new()))
}

/// The key both sides use: `src/main`-relative, `/`-separated, no `./`.
fn card_page_key(page: &str) -> String {
    page.replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

/// Publish one module's card pages from its `[[module.forms]]`.
///
/// `module_dir` is the module's `ets` source root — the same directory the loop below stages
/// its files from — so a form's `src` resolves against its parent the way the reference's
/// `path.resolve(projectPath, "..", form.src + ".ets")` does; the existence check below names
/// the second root a hvolt tree may use.
pub(crate) fn publish_card_pages(module_dir: &Path, forms: &[crate::support::config::FormDef]) {
    let Ok(mut table) = card_pages().write() else {
        return;
    };
    table.clear();
    for form in forms {
        // `type === "eTS" || uiSyntax === "arkts"`; hvolt's `FormDef` has no `type` (the import
        // defaults `uiSyntax` to `arkts`), so the second half is the whole filter.
        if form.ui_syntax != "arkts" {
            continue;
        }
        let mut source = form.src.trim_start_matches("./").to_string();
        if !source.ends_with(".ets") {
            source.push_str(".ets");
        }
        // `readCardForm` keeps a card only when the `.ets` it resolves exists
        // (`fs.existsSync(cardPath)`). The reference resolves it against the parent of its
        // `ets` root (`<module>/src/main/ets` -> `<module>/src/main/<src>`); a hvolt tree keeps
        // the ETS root at the module directory itself, where the same `src` names
        // `<module>/<src>`. Both candidates are tried so a card is not dropped over the layout.
        let reference_path = module_dir.join("..").join(&source);
        let module_path = module_dir.join(source.strip_prefix("ets/").unwrap_or(&source));
        if !reference_path.is_file() && !module_path.is_file() {
            continue;
        }
        // The reference stores `sourcePath.replace(/^\.\//, "")`: the page without its
        // extension, which is the tail of the card string literal.
        let card = source.strip_suffix(".ets").unwrap_or(&source).to_string();
        table.insert(card_page_key(&source), card);
    }
}

/// `projectConfig.cardObj[file]` for one file: the value the reference stores (the widget
/// source without its `.ets` and its `./`).
///
/// The caller is `process_ui_syntax::diagnostics::ProjectSwitches::for_file`, whose per-file
/// hook is the build's console path; until that is wired this stays unread, hence the
/// `allow(dead_code)` and its counterpart on the diagnostics module.
#[allow(dead_code)]
pub(crate) fn card_page(file: &str) -> Option<String> {
    let table = card_pages().read().ok()?;
    table.get(&card_page_key(file)).cloned()
}

pub fn assemble(
    modules: &[StageModule<'_>],
    ts_root: &Path,
    out_abc: &Path,
    opts: &AssembleOptions<'_>,
) -> Result<std::path::PathBuf, String> {
    // `compile-ets` / `assemble-ets` enter here instead of `deps::pipeline`, so the project's
    // bundle name is published from the one place every entry reaches; the transpiler appends
    // it to `XComponent.create` as `<bundle>/<module>` (process_component_build.rs, measured on
    // fixtures/probe-xcomp-*).
    crate::build::stage::process_component_build::set_project_bundle(opts.bundle);
    let names: Vec<String> = modules.iter().map(|m| m.name.to_string()).collect();
    let entry_module = modules.first().map(|m| m.name).unwrap_or("");
    let packages = [AbcPackage {
        entry_module,
        modules: &names,
        out_abc,
        compile_context_info: opts.compile_context_info,
    }];
    assemble_packages(modules, ts_root, &packages, opts)?;
    Ok(out_abc.to_path_buf())
}

/// Transpile every staged module once, then merge one abc per package.
///
/// The transpile is a project-wide pass (component table, builder names, const enums), so it
/// runs once; only the es2abc merge is per package, and it is fed the files of that package.
pub fn assemble_packages(
    modules: &[StageModule<'_>],
    ts_root: &Path,
    packages_out: &[AbcPackage<'_>],
    opts: &AssembleOptions<'_>,
) -> Result<Vec<std::path::PathBuf>, String> {
    let AssembleOptions {
        bundle,
        version,
        version_code,
        bundle_type,
        product,
        target,
        build_mode,
        build_version,
        kit_configs_dir,
        es2abc,
        compile_context_info: _,
        packages,
        target_api_version,
        debug,
    } = *opts;
    let kits = load_kit_configs(kit_configs_dir).unwrap_or_default();
    // Every table the installed SDK decides, read once and handed to the checker from one
    // place (`stage/program.rs`, ADR `ProgramModel`). These six publishes used to run here,
    // each filling one `thread_local` on its own.
    crate::build::stage::program::ProgramModel::build().install();
    // `$r('app.<kind>.<name>')` has to become the object literal the runtime expects: left
    // as a call it resolves against the system table only, and an app resource comes back as
    // an invalid id (`getStringSync` → 401).
    // Each package has its own compiled resource table (`<out>/res/ResourceTable.txt`), so a
    // file's `$r(…)` resolves to the ids of the package it is packed into.
    let mut resource_tables: std::collections::BTreeMap<
        String,
        crate::build::compile::ets_resources::ResourceTable,
    > = std::collections::BTreeMap::new();
    let mut module_package: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for package in packages_out {
        let table = package
            .out_abc
            .parent()
            .and_then(|ets| ets.parent())
            .map(|out| out.join("res/ResourceTable.txt"))
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| crate::build::compile::ets_resources::parse_table(&text))
            .unwrap_or_default();
        for module in package.modules {
            resource_tables.insert(module.clone(), table.clone());
            module_package.insert(module.clone(), package.entry_module.to_string());
        }
    }
    let resource_table = resource_tables
        .get(modules.first().map(|m| m.name).unwrap_or(""))
        .cloned()
        .unwrap_or_default();
    // The module the device addresses without a version: the entry module.
    let entry_module = modules.first().map(|m| m.name).unwrap_or("");
    // The same module is what every route registration this task writes names
    // (`process_ui_syntax.js::routerBundleOrModule` reads `projectConfig.moduleName`), whatever
    // module a source file belongs to.
    crate::build::compile::abc_compile::set_assemble_module(entry_module);
    // Sibling modules an import may name directly (`from 'proxy_core'`).
    let members: Vec<String> = modules.iter().map(|m| m.name.to_string()).collect();
    let mut staged: Vec<(&StageModule<'_>, Vec<std::path::PathBuf>, StagingPaths)> = Vec::new();
    for m in modules {
        let (mut files, staged_at) = if m.entries.is_empty() {
            let mut all = Vec::new();
            collect_ets(m.dir, &mut all)?;
            (all, StagingPaths::new())
        } else {
            source_closure(m.dir, m.entries)?
        };
        files.sort();
        files.dedup();
        if files.is_empty() {
            return Err(format!("{}: no .ets files found", m.dir.display()));
        }
        if std::env::var("HVOLT_TRACE_WRITE").is_ok() {
            eprintln!(
                "[stage] name={} dir={} files={}",
                m.name,
                m.dir.display(),
                files.len()
            );
        }
        staged.push((m, files, staged_at));
    }
    let all_files: Vec<std::path::PathBuf> = staged
        .iter()
        .flat_map(|(_, files, _)| files.iter().cloned())
        .collect();
    // The generated build profile. hvigor's `CreateBuildProfile` task writes one per module
    // target (`<module>/build/<product>/generated/profile/<target>/BuildProfile.ets`), but the
    // ArkTS compiler only pulls in what the module's import graph reaches: the reference
    // package carries a single record, the entry module's. Every staged file here is compiled,
    // so the file is written only for a module whose lowered sources import it — decided while
    // the lowered text is at hand, in the staging loop below.
    let profile_record = build_profile_record(product, target);
    let mut profile_needed = vec![false; modules.len()];

    // A dependency module is imported through its package root (`from 'proxy_core'`), which
    // resolves to `Index`: aggregate every source file of that module into it, entry
    // module excepted (its entry is an ability, not a barrel).
    // The barrel is written after the source pass, because its own imports need the same
    // url rewriting the sources get: `export * from './Profile'` is a module request, and a
    // bare `./Profile` in the abc names nothing.
    let mut barrels: Vec<(&str, String)> = Vec::new();
    for (m, files, _) in &staged {
        if std::ptr::eq(*m, &modules[0]) {
            continue;
        }
        // A module that ships its own package index keeps it: the index may alias exports
        // (`export { CrashUtils as Xb_CrashUtils }`), which a generated barrel cannot.
        if files
            .iter()
            .any(|f| f.file_stem().is_some_and(|stem| stem == "Index"))
        {
            continue;
        }
        let mut body = String::new();
        for f in files {
            let Ok(rel) = f.strip_prefix(m.dir) else {
                continue;
            };
            let rel = rel.with_extension("").to_string_lossy().replace('\\', "/");
            if rel == "Index" {
                continue;
            }
            body.push_str(&format!("export * from './{rel}';\n"));
        }
        if !body.is_empty() {
            barrels.push((m.name, body));
        }
    }

    // Builder names are file-local declarations, but a builder defined in one file is
    // called from another; collect the whole project's names first.
    let mut project_builders = project_names(&all_files);
    for name in sdk_component_names(kit_configs_dir) {
        if !project_builders.contains(&name) {
            project_builders.push(name);
        }
    }
    // The entry name the module declares in its own `hvolt.toml` (`Index` for a component
    // library, the fallback when it declares none). A member module is addressed through it,
    // and its package entry is the staged file at `<module>/<entry>`. No hvigor manifest is
    // consulted: `[module].main` is the declaration.
    let module_entries: std::collections::BTreeMap<String, String> = modules
        .iter()
        .map(|m| {
            (
                m.name.to_string(),
                m.main
                    .map(|main| {
                        let name = main.rsplit('/').next().unwrap_or(main);
                        name.trim_end_matches(".ets").to_string()
                    })
                    .unwrap_or_else(|| {
                        crate::build::compile::abc_compile::DEFAULT_MODULE_ENTRY.to_string()
                    }),
            )
        })
        .collect();
    crate::build::compile::abc_compile::set_module_entries(module_entries);
    // Every source is read before any is emitted: a call site has to know whether the name
    // it calls is a user component, and under which protocol.
    let mut component_index: crate::build::compile::component_index::ComponentMap =
        std::collections::BTreeMap::new();
    let mut builder_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    // A component library declares its components in its own sources, and those declarations
    // belong to the same table: a package file calls its siblings, and a project file calls the
    // package's components, so both need the names before either is emitted. The set of files
    // is the one the package source root contains — the same walk `stage_package` uses — and
    // the criterion for an entry is only that the file declares `@Component`: nothing here
    // names a package or a component.
    for package in packages
        .iter()
        .filter(|package| package.kind == crate::build::deps::npm::Kind::Arkts)
    {
        let mut sources: Vec<std::path::PathBuf> = Vec::new();
        collect_package_sources(&package.source_root, &mut sources)?;
        for source in sources {
            let Ok(text) = std::fs::read_to_string(&source) else {
                continue;
            };
            let key = source_key(source.strip_prefix(&package.source_root).unwrap_or(&source));
            let declarations = crate::build::compile::component_index::scan_declarations(
                &package.alias,
                &key,
                &text,
            );
            crate::build::compile::component_index::record(
                &mut component_index,
                &package.alias,
                &key,
                declarations,
            );
        }
    }
    // The project's own declarations are read second so that a project component wins a name
    // a dependency package happens to reuse.
    for (staged_module, files, _) in &staged {
        for f in files {
            let Ok(text) = std::fs::read_to_string(f) else {
                continue;
            };
            let key = source_key(f.strip_prefix(staged_module.dir).unwrap_or(f));
            let declarations = crate::build::compile::component_index::scan_declarations(
                staged_module.name,
                &key,
                &text,
            );
            crate::build::compile::component_index::record(
                &mut component_index,
                staged_module.name,
                &key,
                declarations,
            );
            for name in crate::build::compile::component_index::scan_builder_functions(&text) {
                builder_names.insert(name);
            }
        }
    }
    // A declaration file is still a declaration: a module that ships only `.d.ets` names its
    // components there, and nothing compiles it, so neither scan above can see them. The
    // reference reads the imported file's `@Component` / `@CustomDialog` declarations before it
    // decides a call site (`process_import.js` feeds them into
    // `componentCollection.customComponents`), which is why `SegmentButton` — `@kit.ArkUI`
    // reaching `@ohos.arkui.advanced.SegmentButton.d.ets` — and `CustomColorPickerDialog` — a
    // byte-code HAR's `.d.ets`, re-exported by its `Index.d.ets` — construct as children. A name
    // that never reaches the table resolves to `None`, and the call site lowers as a built-in
    // (`X.create(…)` / `X.pop()`) instead of the child frame the reference writes.
    //
    // Only what the sources import is read, and the owner is the request they wrote
    // (`@kit.ArkUI`, `@linke/ui-color-picker`): `component_index::resolve` follows the import
    // table, whose first candidate owner is that request itself. The declared text goes through
    // the same `preprocess` + oxc pass the index runs on a source, so a `.d.ets` needs no reader
    // of its own.
    let api_dirs = sdk_api_dirs(kit_configs_dir);
    let mut declarations: std::collections::BTreeSet<(String, std::path::PathBuf)> =
        std::collections::BTreeSet::new();
    let owners = staged
        .iter()
        .map(|(module, _, _)| module.name.to_string())
        .chain(
            packages
                .iter()
                .filter(|package| package.kind == crate::build::deps::npm::Kind::Arkts)
                .map(|package| package.alias.clone()),
        );
    for owner in owners {
        for (local, request) in crate::build::compile::component_index::imports_of(&owner) {
            for path in declaration_files_for_import(&request, &local, &api_dirs, packages) {
                declarations.insert((request.clone(), path));
            }
        }
    }
    for (owner, path) in declarations {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let declarations =
            crate::build::compile::component_index::scan_declarations(&owner, "", &text);
        crate::build::compile::component_index::record(
            &mut component_index,
            &owner,
            "",
            declarations,
        );
    }
    if std::env::var_os("HVOLT_DEBUG_INDEX").is_some() {
        eprintln!(
            "[index] {} components, Xb_CircleButton={:?}",
            component_index.len(),
            component_index
                .get(&(
                    "entry".to_string(),
                    String::new(),
                    "Xb_CircleButton".to_string(),
                ))
                .map(|m| m.state_vars.clone())
        );
    }
    crate::build::compile::component_index::set(component_index);
    crate::build::compile::component_index::set_builders(builder_names);

    // `const enum` members are erased at their use sites, and the use can sit in a file that
    // does not declare the enum. Read the whole project's tables before any file is lowered,
    // so a page sees an enum a sibling module declares (`fixtures/const-enum-import`: the
    // declaration lives in `common/Shared.ets`, the use in the page). Same shape as the
    // builder-name pass above, and the same reason: a file cannot answer it alone.
    let const_enum_sources: Vec<String> = all_files
        .iter()
        .filter_map(|file| std::fs::read_to_string(file).ok())
        .collect();
    crate::build::lower::enum_init::set_const_enums(
        &crate::build::lower::enum_init::collect_const_enums(&const_enum_sources),
    );
    // Whether a state field's declared type is a value or an object decides the backstore class,
    // and the type name may be declared in a module the field's file does not contain
    // (`fixtures/observed-property-kind-import`). Read the project's exported type names in the
    // same pass, into their own table: this one answers "what kind of type is `X`", the one
    // above answers "what value does `A.B` render as".
    // The SDK declares its own enums in `*.d.ts` (`FontWeight`, `TextAlign`, …), and a field may
    // name one of them. They are appended after the project's own declarations, so a project type
    // of the same name still wins.
    let mut project_types = crate::build::stage::process_component_class::collect_type_declarations(
        &const_enum_sources,
    );
    // The packages the modules import keep their declarations next to the staged sources
    // (`<dir>/oh_modules/<pkg>`), and a field's type may name one (`ColorPickerType` from
    // `@linke/ui-color-picker` in `Xb_SettingItem.ets`). They are appended after the project's
    // own declarations and before the SDK's: the project installed this version of the package,
    // so it is nearer to the code than anything the SDK carries.
    for (name, decl) in crate::build::stage::process_component_class::collect_type_declarations(
        &package_declaration_sources(modules, &const_enum_sources),
    ) {
        if !project_types.iter().any(|(known, _)| *known == name) {
            project_types.push((name, decl));
        }
    }
    for (name, decl) in crate::build::stage::process_component_class::collect_sdk_enums(
        &sdk_declaration_sources(kit_configs_dir),
    ) {
        if !project_types.iter().any(|(known, _)| *known == name) {
            project_types.push((name, decl));
        }
    }
    crate::build::stage::process_component_class::set_project_types(&project_types);

    // Staged files whose source declares the shared-module directive. The flag is a column of
    // the filesInfo table the compiler reads, so it is collected from the sources while the
    // source path and the staged path are both at hand.
    let mut shared: std::collections::BTreeSet<std::path::PathBuf> =
        std::collections::BTreeSet::new();
    let mut any_page = false;
    // The source map is written after every file is staged: the map describes positions in the
    // final text, after the import/resource rewrites moved lines around.
    let mut map_entries: Vec<crate::build::compile::ets_source_map::MapEntry> = Vec::new();
    for (module_index, (m, files, staged_at)) in staged.iter().enumerate() {
        let module = m.name;
        let ets_dir = m.dir;
        // `projectConfig.cardObj`. The reference collects the module's card pages while it loads
        // the project (`main.js::readCardForm`), and the card codes `process_ui_syntax` raises
        // gate on that map per file. hvolt carries the same table as `[[module.forms]]`, read
        // back here with the same reader the pipeline stages the module with — widening
        // `StageModule` for it would touch its two constructors instead.
        match crate::build::deps::routes::module_config(m.dir) {
            Ok(config) => publish_card_pages(m.dir, &config.module.forms),
            Err(_) => publish_card_pages(m.dir, &[]),
        }
        let _ = (bundle, m.entry_file);
        for f in files {
            let source_rel = f
                .strip_prefix(ets_dir)
                .map_err(|_| format!("strip prefix {}", f.display()))?;
            // A root that only resolved by file name is staged at the path its declaration
            // names (`srcEntry`), which is the path the device loads the record by.
            let rel = staged_at
                .get(f)
                .map(|path| path.as_path())
                .unwrap_or(source_rel);
            // The staged tree keeps the module root followed by the source path; the addressable
            // record name adds the module source root in one place (`abc_compile::module_path`).
            // Two reference rewrites of this staged text have no input on either side of this
            // build, so the write below is always the reference's debug form.
            //
            // Release obfuscation — `process_module_files.js` `writeFileSyncByNode`
            // (`ets-loader/lib/process_module_files.js:1:760`): the staged file is written
            // plainly when `isDebug(mergeConfig)` (`…:1:1637`), i.e. when
            // `mergeConfig.buildMode === "debug"` (`fast_build/ark_compiler/utils.js:1:2649`
            // against `common/ark_define.js:1:5262`), and through
            // `ark_utils.writeObfuscatedSourceCode` (`ark_utils.js:1:14227`) otherwise: that
            // writes arkguard's text back over the same path (moving it when
            // `enableFileNameObfuscation` is on), writes the text as is under
            // `compileTool === "rollup"` with no obfuscator (`ark_utils.js:1:22523`), and
            // falls to terser's `writeMinimizedSourceCode` (`ark_utils.js:1:18584`) outside
            // rollup. hvigor only resolves an obfuscator for a build that is not
            // `debuggable`: `tasks/abstract-ark-compile.js:1:25189` returns early with
            // "Obfuscation is only enabled in release mode.", and otherwise reads
            // `buildOption.arkOptions.obfuscation` → `ruleOptions.enable` plus the
            // `ruleOptions.files` / `consumerFiles` the module's build-profile.json5 names (a
            // missing file is OBFUSCATION_FILE_LOST). A non-debug build is the `release`
            // build option — `release:{debuggable:!1}` in `build-option-util.js:1:657`, picked
            // by `build-mode-manager.js:1:9868`. So the one gate that would have to flip is
            // `mergeConfig.buildMode`, fed from `getBuildMode()`
            // (`tasks/abstract/abstract-compile-node.js:1:17868`); hvolt builds only debug —
            // both `AssembleOptions` are constructed with `build_mode: "debug"`
            // (`deps/pipeline.rs`, `cli/build.rs`), so is `artifacts/assemble_hap.rs`'s local,
            // and `hvolt.toml` has no key for another mode (`support/config.rs`; the only
            // `--build-mode` flag is `render-module-json`'s, which renders JSON and builds
            // nothing) — and no fixture enables `module.obfuscation`, which only
            // `project::import` reads, to copy `obfuscation-rules.txt`. This write is
            // therefore always `writeFileSyncCaseAware`.
            //
            // `globalThis.exports.default` — `result_process.js:1:1087` runs only when
            // `projectConfig.compileMode === JSBUNDLE` and the file is an ability entry
            // (`abilityEntryFile` ∪ `projectAbilityPath` ∪ `testRunnerFile`), replacing the
            // first `exports.default`. The loader reads `compileMode` from the build info
            // hvigor hands it (`main.js:1055`-`1058`: `buildJsonInfo.compileMode`; only
            // `main.js:95`'s fallback defaults to `jsbundle`), i.e. `loader.json`'s
            // `compileMode` (`tasks/generate-loader-json.js:1:20682`) — and `module.json`
            // carries the same derived value (`tasks/process-profile.js:1:8464`). That value
            // is `jsbundle` only for the FA project model or compile API < 9, `esmodule`
            // otherwise (`model/module/core-module-model-impl.js:1:7448`, through
            // `tasks/task/ohos-hap-task.js:1:253`). hvolt models only the stage form and emits
            // `module.json` `compileMode = "esmodule"` (`artifacts/module_json.rs`), so this
            // branch has no input on either side.
            // The reference names the file by the half of `getShouldEmitJs` that wrote it, and
            // that name is what es2abc stores. Which half registers the module decides the writer
            // and with it the extension:
            //
            // - false — the transform prints the tree back (`printSourceFile`) and `processKitImport`,
            //   which runs in both halves, registers the **transformed AST**:
            //   `ModuleSourceFile.newSourceFile(l, s, f, …)` with
            //   `s = ts.visitEachChild(getTypeExportImportAndConstEnumTransformer(a)(e), p, a)`.
            //   `ModuleSourceFile.writeSourceFile` keys on that (`this.isSourceNode && …`) and
            //   calls `process_module_files.writeFileSyncByNode`, which writes the text at the
            //   path `genTemporaryPath` took from the source, translating only the extension
            //   (`p.endsWith(EXTNAME_ETS) && (p = p.replace(/\.ets$/, EXTNAME_TS))`).
            // - true — `processKitImport` returns before that registration
            //   (`if (ts.hasTsNoCheckOrTsIgnoreFlag(e) && !o) { …; return n }`), so the file is
            //   registered by `transformForModule` with the **emitted text**
            //   (`ModuleSourceFile.newSourceFile(r, e, a, …)`, `e` a string from `program.emit`),
            //   `writeSourceFile` then routes it to `writeFileContentToTempDir`, and
            //   `ark_compiler/utils.writeFileContent` overrides the extension:
            //   `isSpecifiedExt(id, EXTNAME_JS) || (target = changeFileExtension(target, EXTNAME_JS))`
            //   — `.js` whatever the source was. That text is TypeScript's JavaScript emit: types
            //   gone, imports elided, a non-const `enum` downlevelled.
            //
            // So the two halves differ in name **and** text, and the name is what es2abc reads: it
            // picks TypeScript for a `.ts` input and JavaScript for a `.js` one whatever the
            // filesInfo column claims (`…;ts`) and whatever `--extension` says — measured on the
            // `@ts-nocheck` probe: the same staged text merges at `pages/helper.ts` and fails at
            // `pages/helper.js` with `SyntaxError: Unexpected token. [helper.js:1:13]` (`import
            // type` on line 1). Both halves are reproduced now — the text by
            // `lower::ets_js_emit::js_half`, the name below — so the record name is the
            // reference's `…/helper.js`, and 12 of the 16 B that separated this build's two probes
            // from the reference's come back with it: 232 B before, 244 B after, against the
            // reference's 248 B. What is left is the shape difference both probes share
            // (`.language`, the source-map key strings the reference stores in the abc, its
            // `use strict`).
            // The reference names the file it is lowering once, before it picks a route
            // (`process_ui_syntax.resourceFileName`), and every `{ page, line, col }` object it
            // writes reads that name back. The staging loop is the same boundary here: without
            // it, a component file that is not a page keeps the coordinate of whichever file
            // this thread lowered last.
            crate::build::ets_compile::set_source_page(&source_coordinate(
                &format!("{module}/src/main/ets"),
                rel,
            ));
            // A call site resolves against the module this file belongs to. The index keeps
            // `(module, name)` keys, so every lookup the lowering makes — the child-component
            // check, the dialog builder rewrite, the class-side protocol — has to run inside
            // this scope; the file's own path does not carry the module.
            let previous_source = crate::build::compile::component_index::current_source();
            crate::build::compile::component_index::set_current_source(
                module,
                &source_key(source_rel),
            );
            let source =
                std::fs::read_to_string(f).map_err(|e| format!("read {}: {e}", f.display()))?;
            // A `.visual` beside this page replaces the entry component's `build()` body.
            // Runs here, before anything reads the source, because the reference splices the
            // codegen'd ETS into the page text and both the checker and the lowering then read
            // the spliced form (`stage::process_visual`).
            let src = visual_pass(f, ets_dir, &source);
            // The reference names the file by the half of `getShouldEmitJs` that wrote it, and that
            // name is what es2abc stores: `program.emit` hands its text to
            // `ark_compiler/utils.writeFileContent`, which renames the file with
            // `isSpecifiedExt(id, EXTNAME_JS) || (target = changeFileExtension(target, EXTNAME_JS))`,
            // while every other file is written by `writeFileSyncByNode`, which only translates
            // `.ets` to `.ts`. `ets_transform::emits_js` is that answer, and it is the same one the
            // lowering used to pick the text: a `.js` name over TypeScript text merges nowhere, and
            // a `.ts` name over the JavaScript emit loses the record name.
            let emits_js = crate::build::ets_transform::emits_js(&src);
            let dest =
                ts_root
                    .join(module)
                    .join(rel)
                    .with_extension(if emits_js { "js" } else { "ts" });
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
            }
            // Judged on the source the project wrote, not on the lowered text: the diagnostic
            // carries a line and a column the reader resolves against their own file, and
            // lowering moves both (`fixtures/type-error` pins the positions).
            check_types(rel, &src, f.parent());
            if is_shared_module(&src) {
                shared.insert(dest.clone());
            }
            // `@CustomDialog` structs are components too: leaving them on the plain path emits
            // their decorators (`@State`, `@Prop`) and never generates the view class.
            let is_component = crate::build::lex::has_decorator(
                &src,
                &["Component", "ComponentV2", "Entry", "CustomDialog"],
            );
            let content = if is_component {
                any_page = true;
                let page = rel.with_extension("").to_string_lossy().replace('\\', "/");
                let opts = TranspileOptions {
                    kit_config_dirs: kit_configs_dir,
                    project_builders: &project_builders,
                    route: if bundle.is_empty() || module.is_empty() {
                        None
                    } else {
                        Some(crate::build::lower::ets_transpile::RouteInfo {
                            bundle,
                            module,
                            page: &page,
                            compile_har: m.compile_har,
                        })
                    },
                };
                {
                    let lowered = crate::build::lower::ets_transpile::transpile(&src, &opts)
                        .map_err(|e| format!("{}: {e}", f.display()))?;
                    check_lowered(rel, &src, &lowered);
                    lowered
                }
            } else {
                // Every plain module goes through the AST. The printed text is layout-equivalent
                // and keeps each import/export as a node, so a later pass cannot drop one; the
                // line-based rewriter stays only as the fallback for a source the parser
                // rejects after preprocessing.
                {
                    let lowered = crate::build::lower::ets_plain::lower(&src, &kits)
                        .map_err(|e| format!("{}: {e}", f.display()))?;
                    check_lowered(rel, &src, &lowered);
                    lowered
                }
            };
            // A `declare enum` used to be folded into its member literal here, and the import
            // deleted with it. `declares_as_type` classifies an enum as a value now, so the
            // binding is read, the import stays and the reference keeps the member access —
            // which is what the reference build emits (103 `KeyCode.*` references on clashbox,
            // measured 2026-11-06). The pass that did the folding is gone with that premise.
            // The module's import set and its requests are settled together: which bindings the
            // file reads decides the erasure and the `import type` split, and a statement that
            // keeps a value binding is the one whose request resolves onto a record url. The
            // pass also keeps the two `type` provenances apart — see
            // `ets_transform::settle_system_imports` for the system half the lowering already
            // decided.
            let content = {
                let base = ets_dir;
                // The type-only names each sibling module declares, computed once per file.
                let member_declarations: Vec<(String, String)> = modules
                    .iter()
                    .map(|m| {
                        (
                            m.name.to_string(),
                            crate::build::deps::npm::type_declarations_in(m.dir),
                        )
                    })
                    .collect();
                let file_dir = rel.parent().unwrap_or_else(|| std::path::Path::new(""));
                let resolve = |spec: &str| -> Option<String> {
                    // A package import resolves to the declarations the package ships: a
                    // byte-code HAR has no record for its types.
                    // A normalized url names its package in its first segment(s).
                    let url_path = spec
                        .strip_prefix("@normalized:N&&&")
                        .and_then(|rest| rest.split('&').next());
                    if let Some(path) = url_path {
                        if let Some((_, declarations)) = member_declarations
                            .iter()
                            .find(|(name, _)| path == name || path.starts_with(&format!("{name}/")))
                        {
                            return Some(declarations.clone());
                        }
                        if let Some(package) = packages
                            .iter()
                            .find(|p| path == p.alias || path.starts_with(&format!("{}/", p.alias)))
                        {
                            return Some(crate::build::deps::npm::type_declarations(package));
                        }
                    }
                    if let Some(package) = packages
                        .iter()
                        .find(|p| spec == p.alias || spec.starts_with(&format!("{}/", p.alias)))
                    {
                        return Some(crate::build::deps::npm::type_declarations(package));
                    }
                    // A sibling module's package index re-exports types as well; the same
                    // rule decides whether the name has a runtime export behind it.
                    if let Some((_, declarations)) = member_declarations
                        .iter()
                        .find(|(name, _)| spec == name || spec.starts_with(&format!("{name}/")))
                    {
                        return Some(declarations.clone());
                    }
                    let mut target = base.join(file_dir);
                    for seg in spec.split('/') {
                        match seg {
                            "." | "" => {}
                            ".." => {
                                target.pop();
                            }
                            other => target.push(other),
                        }
                    }
                    let stem = target.with_extension("");
                    let resolved = ["ets", "ts"]
                        .iter()
                        .find_map(|ext| std::fs::read_to_string(stem.with_extension(ext)).ok());
                    if resolved.is_some() {
                        return resolved;
                    }
                    // A sibling-module import written against the source layout climbs out of
                    // the module and lands on that module's package index; its names are the
                    // union of everything the module declares.
                    if spec == "./Index" || spec.ends_with("/Index") {
                        return member_declarations
                            .iter()
                            .find(|(name, _)| name == module)
                            .map(|(_, declarations)| declarations.clone());
                    }
                    None
                };
                let rewritten = crate::build::ets_transform::rewrite_imports(
                    &content,
                    Some(&src),
                    &|request| {
                        // The package's own version rule, not the app version: the module the
                        // package is built for carries no version (`abc_compile::record_version`).
                        // A shared package is its own package, so its files are rewritten with
                        // *its* rule even though the whole project is transpiled in one pass.
                        let package_module = module_package
                            .get(module)
                            .map(String::as_str)
                            .unwrap_or(entry_module);
                        let module_version = crate::build::compile::abc_compile::record_version(
                            module,
                            package_module,
                        );
                        // 目录导入：`from '../utils'` 落在 `utils/index.ets` 上时，url 的路径带
                        // `index`，与参考侧的模块记录一致（`fixtures/import-directory-index`）。
                        let expanded;
                        let request = if !request.starts_with('@')
                            && !request.ends_with(".so")
                            && request != "BuildProfile"
                            && !["ets", "ts", "js"]
                                .iter()
                                .any(|ext| request.ends_with(&format!(".{ext}")))
                        {
                            let candidate = format!("{request}/index");
                            // `resolve` answers the declarations a request names, not its path, so the
                            // expanded request asks the disk for the file's own name instead.
                            let mut target = base.join(file_dir);
                            for seg in candidate.split('/') {
                                match seg {
                                    "." | "" => {}
                                    ".." => {
                                        target.pop();
                                    }
                                    other => target.push(other),
                                }
                            }
                            let file = ["ets", "ts", "js"].iter().find_map(|ext| {
                                let path = target.with_extension(ext);
                                path.is_file().then(|| {
                                    path.file_name()
                                        .map(|name| name.to_string_lossy().to_string())
                                })?
                            });
                            match file {
                                Some(file) => {
                                    let stem = [".ets", ".ts", ".js"]
                                        .iter()
                                        .find_map(|ext| file.strip_suffix(ext))
                                        .map(str::to_string)
                                        .unwrap_or(file);
                                    expanded = format!("{request}/{stem}");
                                    expanded.as_str()
                                }
                                None => request,
                            }
                        } else {
                            request
                        };
                        rewrite_spec(
                            request,
                            file_dir,
                            module,
                            module_version,
                            packages,
                            &members,
                            package_module,
                            &profile_record,
                        )
                    },
                    &|request, name| {
                        resolve(request).is_some_and(|target| declares_as_type(&target, name))
                    },
                );
                match rewritten {
                    Some(rewritten) => rewritten,
                    None => {
                        if crate::build::ets_transform::parse_diagnostics_enabled() {
                            eprintln!("import rewrite skipped: {module} does not parse");
                        }
                        content
                    }
                }
            };
            // The flat layout stages a module's files at the module root, where the reference
            // roots them at `src/main/ets`; only the package entry sits at the module root on
            // both sides. A relative request the import pass left as written is type-only by
            // then, so the compiler erases it and the text can take the shape the reference's
            // source has: `xb_components/Index.ts` writes
            // `./src/main/ets/controllers/ControllerEventHandler`, because its `Index.ets`
            // lives at the module root while the target lives under the source root.
            let content = if module != entry_module
                && crate::build::compile::abc_compile::module_root(ets_dir) == ets_dir
                && rel.file_stem().and_then(|stem| stem.to_str())
                    == Some(crate::build::compile::abc_compile::module_entry(module))
            {
                crate::build::ets_transform::reroot_entry_requests(&content).unwrap_or(content)
            } else {
                content
            };
            // A file whose every import was type-only is still a program: an empty file is
            // skipped by the compiler while filesInfo still lists it, and the merge then
            // reports a program count mismatch.
            let content = if content.trim().is_empty() {
                "export {};\n".to_string()
            } else {
                content
            };
            // Relative requests resolve against the file's real location, which is also where
            // its targets are staged; only this file's own record moves. The module loop above
            // already did that for this file, so the call is gone from here: the barrel loop
            // below is the remaining caller.
            let content = rewrite_dynamic_package_imports(&content, packages);
            // `$r('app.<kind>.<name>')` becomes the literal the runtime expects; a call left
            // in place only resolves against the system table, so an app resource comes back
            // as an invalid id (`getStringSync` → 401 at startup).

            let content = rewrite_dialog_builders(&content, &src);
            // The literal records the module the package is built for, not the module that
            // owns the source file: the loader gets one `moduleName` for the whole CompileArkTS
            // task (`projectConfig.moduleName`, read by `addBundleAndModuleParam` in
            // `lib/process_ui_syntax.js`), so a resource used by `xb_components` and packed
            // into `entry` still records `entry`. In a multi-package build that module is the
            // package's own, and so is the table the ids come from.
            let package_module = module_package
                .get(module)
                .map(String::as_str)
                .unwrap_or(entry_module);
            let table = resource_tables.get(module).unwrap_or(&resource_table);
            let (content, missing) = crate::build::compile::ets_resources::rewrite(
                &content,
                table,
                bundle,
                package_module,
            );
            if !missing.is_empty() && std::env::var_os("HVOLT_DEBUG_RES").is_some() {
                eprintln!("[res] {}: 未解析 {}", dest.display(), missing.len());
            }
            if crate::build::ets_transform::has_runtime_code(&content) == Some(true) {
                // The reference erases a module that declares nothing but types: it has no
                // record in the abc and no source map (`fixtures/import-type-audit`).
                continue;
            }
            // A module whose compiled text imports the build-profile record needs that file to
            // exist; one that does not must not get it, because everything staged is compiled.
            if !profile_needed[module_index] && imports_build_profile(&content, &profile_record) {
                profile_needed[module_index] = true;
            }
            // The map names the file the project wrote, so its positions have to resolve in
            // that file: `source` is the unspliced text, `src` the one the visual pass spliced.
            map_entries.push(source_map_entry(
                SourceMapFile {
                    module,
                    entry_file: m.entry_file,
                    rel,
                    source: &source,
                    content: &content,
                },
                is_component,
                emits_js,
                &project_builders,
            ));
            if std::env::var("HVOLT_TRACE_WRITE").is_ok()
                && dest.to_string_lossy().contains("breakpoint/BreakPoint.ts")
            {
                eprintln!("[src] {} bytes={}", f.display(), src.len());
                let head: String = content.lines().take(3).collect::<Vec<_>>().join(" | ");
                eprintln!(
                    "[write] {} kind={} head={}",
                    dest.display(),
                    if is_component { "component" } else { "plain" },
                    head
                );
            }
            std::fs::write(&dest, content).map_err(|e| format!("write {}: {e}", dest.display()))?;
            crate::build::compile::component_index::restore_source(previous_source);
        }
    }
    // Every package's abc carries the generated resource-table module. The reference compiles
    // `<module>/build/<mode>/generated/r/<mode>/ResourceTable.ts` and its abc names the record
    // `&<module>.build.generated.r.ResourceTable&` (`.scratch/multi-module/truth/{entry,shared}/
    // modules.disasm`), which is also the first entry of the reference's compile context
    // (`reference-answers.md` §1.3). hvolt resolves `$r(…)` inline and has no source for it, so
    // the module is staged here: one per module of each package, at the path whose record name
    // is the reference's (`abc_compile::record_name_from_ts` drops the build-mode segment).
    for package in packages_out {
        for module in package.modules {
            let dir = ts_root
                .join(module)
                .join("build/default/generated/r/default");
            std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
            // An empty module: the merge emits a record for it, and nothing imports it (the
            // resource ids are inlined by the lowering). No export may be declared — the
            // reference's record carries no `ModuleTag: LOCAL_EXPORT` at all, and an exported
            // name is exactly that literal (`fixtures/*/golden/modules.abc` disassembled:
            // the module's body is `"use strict"` and nothing else).
            std::fs::write(dir.join("ResourceTable.ts"), "export {};\n")
                .map_err(|e| format!("write ResourceTable for {module}: {e}"))?;
        }
    }
    // The profile module itself, at the path `rewrite_spec` sends `import … from 'BuildProfile'`
    // to. It is written after the source pass because only the compiled text says whether a
    // module reaches it; the compiler picks it up like any other staged record.
    for (m, needed) in modules.iter().zip(&profile_needed) {
        if !*needed {
            continue;
        }
        let path = ts_root
            .join(m.name)
            .join(&profile_record)
            .with_extension("ts");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        let body = render_build_profile(&build_profile_fields(
            bundle,
            bundle_type,
            version_code,
            version,
            target,
            product,
            build_mode,
            debug,
            build_version,
        ));
        std::fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    for (module, body) in &barrels {
        let content = rewrite_relative_imports(
            body,
            module,
            entry_module,
            std::path::Path::new("Index.ts"),
            packages,
            &members,
            &[],
            &profile_record,
        );
        let path = ts_root.join(module).join("Index.ts");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        std::fs::write(&path, content).map_err(|e| format!("write Index: {e}"))?;
    }
    if !any_page {
        // 没有组件页时构建在这里就收口，走不到 `fail_on_types` 的 FAQ 行；参考侧对这条
        // 整文件规则仍打出它（`fixtures/type-implicit-any`）。
        if crate::build::stage::ets_checker::took_file_level_linter() {
            eprintln!("WARN - -:-:- For details about ArkTS syntax errors, see FAQs");
        }
        return Err(format!(
            "{}: no @Component page found",
            modules[0].dir.display()
        ));
    }
    // Third-party packages are compiled into the same abc: the device resolves
    // `import { parse } from 'yaml'` through the package's own records. A byte-code HAR
    // has no source to stage; its abc is merged instead.
    // Only the packages the sources actually import are compiled: a declared but unused
    // dependency would otherwise pull its whole tree into the abc for nothing.
    let used = used_packages(ts_root, packages)?;
    let mut abc_inputs: Vec<std::path::PathBuf> = Vec::new();
    for package in packages.iter().filter(|p| used.contains(&p.name)) {
        if package.kind == crate::build::deps::npm::Kind::ByteCode {
            abc_inputs.push(crate::build::deps::npm::abc_path(package));
            continue;
        }
        let wanted = imported_package_paths(ts_root, packages, package)?;
        if std::env::var("HVOLT_TRACE_PKG").is_ok() {
            eprintln!(
                "[pkg] {} wanted={} {:?}",
                package.name,
                wanted.len(),
                wanted.iter().take(4).collect::<Vec<_>>()
            );
        }
        stage_package(
            package,
            ts_root,
            kit_configs_dir,
            &project_builders,
            &kits,
            &wanted,
        )?;
    }
    // A pruned module leaves no source-map entry either: the map describes what the abc
    // carries, and the reference emits nothing for a module it never loads.
    let removed: std::collections::BTreeSet<String> = prune_unreached(ts_root, modules)?
        .into_iter()
        .map(|path| {
            path.strip_prefix(ts_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    map_entries.retain(|entry| {
        let tail = entry.module_path.trim_start_matches("src/main/ets/");
        !removed.contains(&format!("{}/{}", entry.module, tail))
    });

    // One merge per package. A package's table only names its own module trees, and its
    // records carry that package's version rule: the package's own module is the one the
    // device addresses without a version.
    let staged_module_names: Vec<String> = modules.iter().map(|m| m.name.to_string()).collect();
    let mut written: Vec<std::path::PathBuf> = Vec::new();
    for package in packages_out {
        let entry_record = modules
            .iter()
            .find(|m| m.name == package.entry_module)
            .map(|m| {
                let entry = m
                    .entry_file
                    .trim_start_matches("./")
                    .trim_end_matches(".ets");
                crate::build::compile::abc_compile::module_path(m.name, entry)
            })
            .unwrap_or_default();
        let entries: Vec<crate::build::compile::ets_source_map::MapEntry> = map_entries
            .iter()
            .filter(|entry| package.modules.iter().any(|module| module == &entry.module))
            .cloned()
            .collect();
        write_source_maps(package.out_abc, package.entry_module, version, &entries)?;
        crate::build::compile::abc_compile::merge(
            &crate::build::compile::abc_compile::MergeInput {
                ts_root,
                es2abc,
                out_abc: package.out_abc,
                // `gen_merged_abc.js`: `os.cpus().length < 16 ? os.cpus().length : 16`.
                file_threads: crate::build::compile::abc_compile::default_file_threads(),
                target_api_version,
                debug,
                version,
                entry_module: package.entry_module,
                entry_record: Some(entry_record.as_str()),
                compile_context_info: package.compile_context_info,
                npm: packages,
                abc_inputs: &abc_inputs,
                shared: &shared,
                staged_modules: &staged_module_names,
                package_modules: Some(package.modules),
            },
        )?;
        written.push(package.out_abc.to_path_buf());
    }
    Ok(written)
}

/// Whether a source file declares the shared-module directive.
///
/// The rule is the reference's `collectSharedModule` (`check_shared_module.js`): the first
/// statement that is not an import must be the string literal `"use shared"`. In the reference
/// the result reaches `sharedModuleSet`, which `module_mode.js` writes into filesInfo and which
/// also switches that module's compile type; the emitted code keeps the statement as a leading
/// directive.
pub(crate) fn is_shared_module(source: &str) -> bool {
    const DIRECTIVE: &str = "use shared";
    let tokens = crate::build::lex::tokenize(source);
    let mut index = 0usize;
    while index < tokens.len() {
        let token = &tokens[index];
        match token.kind {
            crate::build::lex::Kind::Comment => index += 1,
            // An empty statement carries no value: `import 'x';;` still opens the file.
            crate::build::lex::Kind::Punct if token.is_punct(';') => index += 1,
            // An import is skipped whole: it ends at its module specifier, the first string
            // literal of the statement (`import 'x'`, `import { a } from 'x'`,
            // `import type { a } from 'x'`).
            crate::build::lex::Kind::Ident if token.text == "import" => {
                index += 1;
                while index < tokens.len() && tokens[index].kind != crate::build::lex::Kind::Str {
                    index += 1;
                }
                index += 1;
            }
            crate::build::lex::Kind::Str => {
                return token.text.trim_matches(|c| c == '"' || c == '\'') == DIRECTIVE;
            }
            _ => return false,
        }
    }
    false
}

/// Rewrite relative import specifiers to the record names the merged abc addresses them
/// by: `./ClashViewModel` from `<module>/EntryAbility.ts` becomes the normalized url
/// `@normalized:N&&&<module>/ClashViewModel&`.
// The import-rewrite parameters are all distinct pieces of module context; grouping them
// into a struct would only move the list.
#[allow(clippy::too_many_arguments)]
fn rewrite_relative_imports(
    content: &str,
    module: &str,
    entry_module: &str,
    rel: &std::path::Path,
    packages: &[crate::build::deps::npm::Package],
    members: &[String],
    inferred_types: &[String],
    profile_record: &str,
) -> String {
    // A module's own imports resolve to its own records, so they carry that module's version
    // rule: none for the entry module, its version for every other module.
    let version = crate::build::compile::abc_compile::record_version(module, entry_module);
    let dir = rel.parent().unwrap_or_else(|| std::path::Path::new(""));
    // The specifiers come from the shared scanner, so `transform` is not read as `from`, a
    // string or comment is never mistaken for an import, and the multi-line binding list is
    // covered as well as the one-line form.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let Some(specifiers) = crate::build::ets_transform::module_specifiers(content) else {
        // The lowering emits valid TypeScript, so a file that does not parse here is a defect
        // in this pipeline rather than an input to guess at: report it and leave the text as
        // it stands.
        if crate::build::ets_transform::parse_diagnostics_enabled() {
            eprintln!("relative-import rewrite skipped: {module} does not parse");
        }
        return content.to_string();
    };
    for specifier in specifiers {
        // A type-only statement the type pass inferred keeps the path as written; one the
        // source wrote explicitly is normalized like any other request.
        if specifier.type_only && inferred_types.iter().any(|r| r == &specifier.request) {
            continue;
        }
        let Some(replacement) = rewrite_spec(
            &specifier.request,
            dir,
            module,
            version,
            packages,
            members,
            entry_module,
            profile_record,
        ) else {
            continue;
        };
        let quote = &content[specifier.start..specifier.start + 1];
        edits.push((
            specifier.start,
            specifier.end,
            format!("{quote}{replacement}{quote}"),
        ));
    }
    apply_replacements(content, &edits)
}

/// `src` with each `(start, end, replacement)` edit applied in order; overlapping edits are
/// dropped rather than applied twice.
pub(crate) fn apply_replacements(src: &str, edits: &[(usize, usize, String)]) -> String {
    apply_replacements_tracked(src, edits).0
}

/// As [`apply_replacements`], reporting where the text grew.
///
/// Each entry is `(offset in the result, characters added)`: an offset measured on the result
/// is that many columns too far right once the entry that precedes it on the same line has been
/// passed. The child-block rewrite is the one caller that needs it — the parser reads the
/// rewritten text, and the positions it reports have to be the source's.
pub(crate) fn apply_replacements_tracked(
    src: &str,
    edits: &[(usize, usize, String)],
) -> (String, Vec<(usize, usize)>) {
    let mut sorted: Vec<&(usize, usize, String)> = edits.iter().collect();
    sorted.sort_by_key(|edit| edit.0);
    let mut out = String::with_capacity(src.len());
    let mut grown = Vec::new();
    let mut cursor = 0usize;
    for (start, end, text) in sorted {
        if *start < cursor {
            continue;
        }
        out.push_str(&src[cursor..*start]);
        if text.len() > end.saturating_sub(*start) {
            grown.push((out.len(), text.len() - (end - start)));
        }
        out.push_str(text);
        cursor = *end;
    }
    out.push_str(&src[cursor..]);
    (out, grown)
}

/// The index key of one source: its path inside its owner, extension dropped, `/`-separated.
///
/// It is the path the declaration scan and the lowering both compute, so a call site resolves
/// the file its own import names (`'./Tooltip'` from `pageView/Charts` is `pageView/Tooltip`).
fn source_key(path: &std::path::Path) -> String {
    path.with_extension("").to_string_lossy().replace('\\', "/")
}

/// The coordinate a file names itself by inside a `{ page, line, col }` object.
///
/// `process_component_member.js::componentParamRowAndColumn` writes
/// `path.relative(process.cwd(), process_ui_syntax.resourceFileName)` — the file being lowered,
/// as a project-relative path with its source extension. `root` is the directory the file is
/// named from: a module's staged tree is flat, so its source root is put back, while a package
/// is staged where the reference compiles it and keeps the path as it lies.
fn source_coordinate(root: &str, rel: &std::path::Path) -> String {
    format!("{root}/{}.ets", source_key(rel))
}

/// `builder: Foo({ … })` is a component construction, and a `@CustomDialog` target is a dialog.
///
/// A user component is a class, so the call has to become a construction; left as a plain call
/// the runtime throws "class constructor cannot called without 'new'". A `@CustomDialog`
/// target is built inside the closure the runtime drives the dialog through: the closure
/// creates the instance, hands it the controller, registers it, and re-reads its params
/// (measured 2026-11-06: `fixtures/link-call-site` golden). Either form builds its params the
/// way a `build()` call site does, so a `@Link` member is handed the parent's observed
/// property rather than its value.
fn rewrite_dialog_builders(content: &str, source: &str) -> String {
    // `builder: SomeComponent({…})` builds a component, so it becomes a construction. The site
    // is read from the tree: an `ObjectProperty` whose key is `builder` and whose value calls a
    // registered component, so a `builder:` inside a string or a comment is not a candidate.
    let Some(sites) = crate::build::ets_transform::builder_sites(content) else {
        if crate::build::ets_transform::parse_diagnostics_enabled() {
            eprintln!("dialog builder rewrite skipped: the module does not parse");
        }
        return content.to_string();
    };
    let controllers = dialog_controllers(content);
    let page = crate::build::ets_compile::source_page().unwrap_or_default();
    // Where each written call sits in the source, and how many constructions of that shape the
    // emission has asked for so far. One source site backs every construction written from it:
    // the reference reads each construction's own node, so `ControlButton`'s two dialog fields —
    // emitted once in the constructor and once in `initialRender` — carry the same line twice.
    // The n-th construction of a shape therefore takes the n-th source occurrence and wraps
    // round when the source writes the shape fewer times.
    let mut source_calls: std::collections::HashMap<String, (Vec<(usize, usize)>, usize)> =
        std::collections::HashMap::new();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut owner_written: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    for site in sites {
        let Some(meta) = crate::build::compile::component_index::meta_of(&site.component) else {
            continue;
        };
        let mut params = crate::build::stage::process_custom_component::construct_params(
            &site.arguments,
            &meta.link_fields,
        );
        // `Foo()` passes no parameter object, and the reference still writes one: an empty `{}`.
        // `params` is spliced into the construction *and* into the `paramsLambda` body below, so
        // an empty string produced `new Foo(this, , undefined, …)` and `return ;` — a missing
        // slot is a syntax error, not an empty argument (measured:
        // `fixtures/customdialog-no-params`, whose golden line reads
        // `new ProbeDialog(this, {}, undefined, -1, …)`).
        if params.trim().is_empty() {
            params = "{}".to_string();
        }
        let controller = controllers
            .iter()
            .filter(|controller| controller.start < site.start && site.end < controller.close)
            .max_by_key(|controller| controller.start);
        let Some(controller) = controller else {
            // A builder argument outside a dialog controller still names a view the runtime
            // constructs; the shape there stays the inline construction.
            edits.push((
                site.start,
                site.end,
                format!(
                    "new {}(this, {params}, undefined, -1, () => {{}}, {{}})",
                    site.component
                ),
            ));
            continue;
        };
        // The controller carries its owner as the second argument. A controller already given
        // an owner is left alone.
        if !controller.has_owner {
            edits.push((controller.close, controller.close, ", this".to_string()));
            owner_written.insert(controller.close);
        }
        if !meta.is_dialog {
            edits.push((
                site.start,
                site.end,
                format!("{}({params})", site.component),
            ));
            continue;
        }
        // The dialog's own controller field is the one `setController` assigns.
        let Some(field) = &controller.field else {
            continue;
        };
        let entry = source_calls
            .entry(format!("{}({})", site.component, site.arguments))
            .or_insert_with(|| {
                (
                    source_call_positions(source, &site.component, &site.arguments),
                    0,
                )
            });
        let (line, column) = match entry.0.len() {
            0 => (0, 0),
            occurrences => {
                let position = entry.0[entry.1 % occurrences];
                entry.1 += 1;
                position
            }
        };
        edits.push((
            site.start,
            site.end,
            crate::build::stage::process_ui_syntax::custom_dialog_builder(
                &site.component,
                &params,
                crate::build::stage::process_ui_syntax::ControllerOwner {
                    name: field,
                    comments: &plain_member_comment_block(content, field),
                },
                &page,
                line,
                column,
                // The dialog arrow's statements land at column 16 in the reference
                // whatever indent the source wrote (five fixtures agree: sources at
                // 2 and 4 both print 16). `custom_dialog_builder` lays its statements at
                // `indent + 4` and closes the arrow at `indent`, so 12 is the value that
                // reproduces that depth — not the source line's indent.
                "            ",
            ),
        ));
    }
    // The owner argument is not a property of the builder: the reference appends it to every
    // `new CustomDialogController({ … })` written with its single object literal
    // (`createCustomDialogController`), whether or not the builder inside it is a component this
    // pass rewrites. `builder: this.SomeMethod` names a method of the component and takes the
    // owner all the same (`Xb_SettingItem`: `builder: this.ColorPickerDialog` has one).
    let owners =
        crate::build::ets_transform::dialog_controller_owner_sites(content).unwrap_or_default();
    for controller in &controllers {
        if controller.has_owner
            || owner_written.contains(&controller.close)
            || !owners.contains(&controller.start)
        {
            continue;
        }
        edits.push((controller.close, controller.close, ", this".to_string()));
    }
    apply_replacements(content, &edits)
}

/// One `new CustomDialogController(…)` construction in a module.
#[derive(Debug)]
struct DialogController {
    /// Offset of the `new` keyword.
    start: usize,
    /// Offset of the `)` closing its argument list.
    close: usize,
    /// The field the controller is stored in, when the construction is assigned to one.
    field: Option<String>,
    /// Whether the owner argument is already written.
    has_owner: bool,
}

/// Every `new CustomDialogController(…)` construction, in source order.
fn dialog_controllers(content: &str) -> Vec<DialogController> {
    let tokens: Vec<crate::build::lex::Token> = crate::build::lex::tokenize(content)
        .into_iter()
        .filter(|token| token.kind != crate::build::lex::Kind::Comment)
        .collect();
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        let is_new =
            tokens[index].kind == crate::build::lex::Kind::Ident && tokens[index].text == "new";
        let names_controller = tokens.get(index + 1).is_some_and(|token| {
            token.kind == crate::build::lex::Kind::Ident && token.text == "CustomDialogController"
        });
        if !is_new || !names_controller {
            index += 1;
            continue;
        }
        let Some(open) = tokens.get(index + 2).filter(|token| token.is_punct('(')) else {
            index += 1;
            continue;
        };
        let Some(close) = crate::build::lex::matching_delimiter(content, open.start) else {
            index += 1;
            continue;
        };
        let arguments = crate::build::lex::split_top_level_commas(&content[open.end..close]);
        out.push(DialogController {
            start: tokens[index].start,
            close,
            field: assigned_field(&tokens, index),
            has_owner: arguments.len() > 1,
        });
        index += 1;
    }
    out
}

/// The `this.<field>` an assignment stores the construction in, read from the tokens before it.
fn assigned_field(tokens: &[crate::build::lex::Token], at: usize) -> Option<String> {
    let assign = at.checked_sub(1)?;
    if tokens[assign].text != "=" {
        return None;
    }
    let field = assign.checked_sub(1)?;
    let dot = field.checked_sub(1)?;
    let owner = dot.checked_sub(1)?;
    let is_field = tokens[field].kind == crate::build::lex::Kind::Ident;
    let is_dot = tokens[dot].text == ".";
    let is_this =
        tokens[owner].kind == crate::build::lex::Kind::Ident && tokens[owner].text == "this";
    if !is_field || !is_dot || !is_this {
        return None;
    }
    Some(tokens[field].text.to_string())
}

/// The comment block above a plain member's declaration of `name`, read out of the text this
/// pass rewrites.
///
/// The reference prints a field's leading trivia where the controller's owner argument is
/// appended, but only for a member written without a decorator, without an accessibility
/// keyword and without `readonly` (measured: `fixtures/comment-leading`, where `private dlg`
/// carries nothing and `dlg2` carries `/* MEMBER_PLAIN */`).
fn plain_member_comment_block(content: &str, name: &str) -> Vec<String> {
    let lines: Vec<&str> = content.lines().collect();
    let Some(index) = lines
        .iter()
        .position(|line| is_member_declaration(line, name))
    else {
        return Vec::new();
    };
    let mut block: Vec<String> = Vec::new();
    let mut cursor = index;
    while cursor > 0 {
        let trimmed = lines[cursor - 1].trim();
        let is_comment = trimmed.starts_with("//")
            || trimmed.starts_with("/*")
            || trimmed.starts_with('*')
            || trimmed.ends_with("*/");
        if trimmed.is_empty() || !is_comment {
            break;
        }
        block.push(trimmed.to_string());
        cursor -= 1;
    }
    block.reverse();
    // A `*`-style block keeps one space before each continuation `*`: the reference prints
    // `/**` at the indent and every following line one column deeper
    // (`fixtures/…`, measured on `Network.ts`/`Overwrite.ts`/`Resources.ts`, whose block reads
    // `[0,17,17]`). The caller prefixes every line with the same indent, so the extra column is
    // carried by the line itself.
    for line in block.iter_mut().skip(1) {
        if line.starts_with('*') {
            line.insert(0, ' ');
        }
    }
    block
}

/// Whether `line` declares the member `name` — as opposed to the constructor assignment
/// `this.<name> = …`, which also carries the name.
fn is_member_declaration(line: &str, name: &str) -> bool {
    let mut rest = line.trim_start();
    for modifier in ["private", "public", "protected", "readonly", "static"] {
        if let Some(after) = rest.strip_prefix(modifier) {
            if after.starts_with(char::is_whitespace) {
                rest = after.trim_start();
            }
        }
    }
    let Some(after) = rest.strip_prefix(name) else {
        return false;
    };
    let after = after.strip_prefix('?').unwrap_or(after);
    after.starts_with(':')
}

/// The leading whitespace of the line `offset` sits on.
///
/// Only the dialog-arrow depth used to be read from it; the arrow's statements now sit at the
/// reference's fixed column, so the reading is kept for the test that pins its behaviour.
#[cfg(test)]
fn line_indent(text: &str, offset: usize) -> &str {
    let start = text[..offset.min(text.len())]
        .rfind('\n')
        .map_or(0, |at| at + 1);
    let rest = &text[start..];
    &rest[..rest.len() - rest.trim_start().len()]
}

/// Every place the source writes `component(args)`, in source order.
///
/// The text this pass reads is the lowered one, whose offsets do not hold the source's
/// coordinates, and the coordinate the reference writes is the source node's own (measured
/// 2026-11-06: `fixtures/link-call-site` golden carries line 8 for the call written on line 8).
/// The call is located by its token sequence, which the printer does not leave alone: it writes
/// the statement separators the source left to automatic semicolon insertion (`Xb_SettingItem`'s
/// `Xb_CustomDialog({…})` arguments carry four `;` that the source does not), and a separator is
/// not part of the call's shape. Both sides therefore skip it.
fn source_call_positions(source: &str, component: &str, args: &str) -> Vec<(usize, usize)> {
    let wanted: Vec<&str> = crate::build::lex::tokenize(args)
        .iter()
        .map(|token| token.text)
        .filter(|text| *text != ";")
        .collect();
    let tokens = crate::build::lex::tokenize(source);
    let mut positions = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != crate::build::lex::Kind::Ident || token.text != component {
            continue;
        }
        if !tokens.get(index + 1).is_some_and(|next| next.is_punct('(')) {
            continue;
        }
        let mut at = index + 2;
        let mut same_arguments = true;
        for want in &wanted {
            at = next_without_separators(&tokens, at);
            if tokens.get(at).map(|token| token.text) != Some(*want) {
                same_arguments = false;
                break;
            }
            at += 1;
        }
        if !same_arguments {
            continue;
        }
        let close = next_without_separators(&tokens, at);
        if !tokens.get(close).is_some_and(|token| token.is_punct(')')) {
            continue;
        }
        let position = crate::build::compile::ets_source_map::line_column(source, token.start);
        positions.push((position.line, position.column));
    }
    positions
}

/// The first token at or after `from` that is not a statement separator.
fn next_without_separators(tokens: &[crate::build::lex::Token<'_>], from: usize) -> usize {
    let mut at = from;
    while tokens.get(at).is_some_and(|token| token.text == ";") {
        at += 1;
    }
    at
}
/// The packages the staged sources import, by `[dependencies]` key.
fn used_packages(
    ts_root: &Path,
    packages: &[crate::build::deps::npm::Package],
) -> Result<std::collections::BTreeSet<String>, String> {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    collect_staged(ts_root, &mut files)?;
    let mut used = std::collections::BTreeSet::new();
    for file in &files {
        mark_imported(file, packages, &mut used);
    }
    // A package may import another (`@tencentcloud/cos` imports `@tencentcloud/foundation`
    // without naming it in its own `oh-package.json5`). The project's sources never mention that
    // inner import, so a scan of the project alone leaves the inner package unused — staged
    // nowhere, compiled nowhere — and the device fails with
    // `cannot find record '&@tencentcloud/foundation/Index&1.0.0'`. Walk the packages already
    // found until the set stops growing.
    let mut visited: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    loop {
        let pending: Vec<String> = used
            .iter()
            .filter(|name| !visited.contains(*name))
            .cloned()
            .collect();
        if pending.is_empty() {
            break;
        }
        let mut grew = false;
        for name in pending {
            visited.insert(name.clone());
            let Some(package) = packages.iter().find(|p| p.name == name) else {
                continue;
            };
            let mut inner: Vec<std::path::PathBuf> = Vec::new();
            collect_staged(&package.dir, &mut inner)?;
            for file in inner {
                grew |= mark_imported(&file, packages, &mut used);
            }
        }
        if !grew {
            break;
        }
    }
    Ok(used)
}

/// Records every package `file` imports; answers whether the set grew.
fn mark_imported(
    file: &std::path::Path,
    packages: &[crate::build::deps::npm::Package],
    used: &mut std::collections::BTreeSet<String>,
) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else {
        return false;
    };
    let mut grew = false;
    for package in packages {
        let marker = format!("N&&&{}/", package.alias);
        let bare = format!("from '{}'", package.alias);
        let bare_double = format!("from \"{}\"", package.alias);
        if text.contains(&marker) || text.contains(&bare) || text.contains(&bare_double) {
            grew |= used.insert(package.name.clone());
        }
    }
    grew
}

fn collect_staged(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_staged(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// Whether a module's source declares `name` as a type (`interface` or `type`).
///
/// The declaration nodes decide it, `export`/`declare` modifiers included: those are flags on
/// the node, so a type specifier that only re-exports a name (`export { type X }`) is not read
/// as a declaration of it, which the old `type X` token pair could not tell apart.
///
/// A target the TypeScript parser rejects — a bare declaration list, or an `.ets` source with
/// ArkTS `struct`s — falls back to the token scan and says so on stderr.
fn declares_as_type(source: &str, name: &str) -> bool {
    match declared_type_names(source) {
        // A `const enum` is erased at its use sites, so the importing file has no runtime
        // binding to read: the reference writes that import as `import type`.
        Some(names) => {
            (names.iter().any(|declared| declared == name) && !declares_runtime_enum(source, name))
                || crate::build::lower::enum_init::declares_const_enum(source, name)
        }
        None => {
            if crate::build::ets_transform::parse_diagnostics_enabled() {
                eprintln!(
                    "type-only pass: the target module does not parse; reading `{name}` from its tokens"
                );
            }
            declares_as_type_by_tokens(source, name)
        }
    }
}

/// Every `interface` / `type` declaration name in a program, or `None` when it does not parse.
fn declared_type_names(source: &str) -> Option<Vec<String>> {
    use oxc_ast_visit::{walk, Visit};

    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::ts()).parse();
    if ret.panicked || !ret.errors.is_empty() {
        return None;
    }

    struct Collector {
        names: Vec<String>,
    }

    impl<'a> Visit<'a> for Collector {
        fn visit_ts_interface_declaration(&mut self, declaration: &TSInterfaceDeclaration<'a>) {
            self.names.push(declaration.id.name.to_string());
            walk::walk_ts_interface_declaration(self, declaration);
        }

        fn visit_ts_type_alias_declaration(&mut self, declaration: &TSTypeAliasDeclaration<'a>) {
            self.names.push(declaration.id.name.to_string());
            walk::walk_ts_type_alias_declaration(self, declaration);
        }
    }

    let mut collector = Collector { names: Vec::new() };
    collector.visit_program(&ret.program);
    Some(collector.names)
}

/// Whether `name` is an `enum` that carries runtime constants.
///
/// An enum is a value: its members are evaluated when the module loads, so a module that
/// imports it needs the binding at run time, not only in type positions. `declare` says the
/// module has no *declaration file side* — the SDK's `export declare enum KeyCode { … }` is
/// exactly that — but the emitted code still reads `KeyCode.KEYCODE_ESCAPE`, so a target that
/// declares it this way must not be classified type-only. The members are the evidence: an
/// initializer whose value is a number or a string is a constant the runtime carries.
///
/// The rule is read from the declaration's shape, never from the enum's or the module's name.
fn declares_runtime_enum(source: &str, name: &str) -> bool {
    use oxc_ast_visit::{walk, Visit};

    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::ts()).parse();
    if ret.panicked || !ret.errors.is_empty() {
        return false;
    }

    struct Collector<'a> {
        name: &'a str,
        found: bool,
    }

    impl<'a> Visit<'a> for Collector<'_> {
        fn visit_ts_enum_declaration(&mut self, declaration: &TSEnumDeclaration<'a>) {
            if declaration.id.name.as_str() == self.name {
                self.found |= declaration.body.members.iter().any(|member| {
                    member
                        .initializer
                        .as_ref()
                        .is_some_and(|value| value.is_literal())
                });
            }
            walk::walk_ts_enum_declaration(self, declaration);
        }
    }

    let mut collector = Collector { name, found: false };
    collector.visit_program(&ret.program);
    collector.found
}

/// The token-level reading of [`declares_as_type`], for a target the parser rejects.
fn declares_as_type_by_tokens(source: &str, name: &str) -> bool {
    let tokens = crate::build::lex::tokenize(source);
    tokens.windows(2).any(|pair| {
        pair[0].kind == crate::build::lex::Kind::Ident
            && (pair[0].text == "interface" || pair[0].text == "type")
            && pair[1].kind == crate::build::lex::Kind::Ident
            && pair[1].text == name
    })
}

/// Modules the runtime loads as native libraries rather than as JavaScript.
///
/// From the reference loader (`pre_define.js`): the system-api rewriter emits
/// `@native:<module>` for these and `@ohos:<module>` for everything else.  Getting this wrong
/// makes the runtime look for a JavaScript module that does not exist
/// (`export objects of native so is undefined`).
fn is_native_module(qualified: &str) -> bool {
    matches!(
        qualified,
        "system.app"
            | "ohos.app"
            | "system.router"
            | "system.curves"
            | "ohos.curves"
            | "system.matrix4"
            | "ohos.matrix4"
    )
}

/// Normalize a source module request the way the reference's system-api pass does:
/// `@ohos.curves` (native) → `@native:ohos.curves`, everything else → `@ohos:…`.
pub(crate) fn system_module_request(request: &str) -> String {
    // Kit configs name the declaration file (`@ohos.curves.d.ts`); the module is the stem.
    let request = request
        .strip_suffix(".d.ts")
        .or_else(|| request.strip_suffix(".d.ets"))
        .or_else(|| request.strip_suffix(".ts"))
        .unwrap_or(request);
    for prefix in ["@ohos.", "@hms.", "@system.", "@arkts."] {
        if let Some(rest) = request.strip_prefix(prefix) {
            let ns = prefix.trim_start_matches('@').trim_end_matches('.');
            if is_native_module(&format!("{ns}.{rest}")) {
                return format!("@native:{ns}.{rest}");
            }
            return format!("@{ns}:{rest}");
        }
    }
    request.to_string()
}

// One specifier plus the module context it resolves against; see `rewrite_relative_imports`.
#[allow(clippy::too_many_arguments)]
fn rewrite_spec(
    spec: &str,
    dir: &std::path::Path,
    module: &str,
    version: &str,
    packages: &[crate::build::deps::npm::Package],
    members: &[String],
    entry_module: &str,
    profile_record: &str,
) -> Option<String> {
    // A system module is addressed in its normalized form: the prefix is joined to the
    // module name with `:`, not `.` (`@ohos.file.fs` → `@ohos:file.fs`).  Without that the
    // runtime treats the specifier as an unresolvable package and the load fails.
    for prefix in ["@ohos.", "@hms.", "@system.", "@arkts."] {
        if let Some(rest) = spec.strip_prefix(prefix) {
            let ns = prefix.trim_start_matches('@').trim_end_matches('.');
            if is_native_module(&format!("{ns}.{rest}")) {
                return Some(format!("@native:{ns}.{rest}"));
            }
            return Some(format!("@{ns}:{rest}"));
        }
    }
    // A native library is addressed with the `Y` prefix (no package record behind it).
    if spec.ends_with(".so") {
        return Some(format!("@normalized:Y&&&{spec}&"));
    }
    // A shared package the project also builds is an *external* package to this one: it is
    // compiled into its own abc, and a request for it names its package entry through the
    // normalized url the reference emits — `N&<moduleName>&<bundleName>&<packageName>/<entryPath>&<version>`
    // (`hvigor-ohos-plugin/src/utils/ohmurl-utils.js`). The package's own `pkgContextInfo`
    // entry has `moduleName: "shared"`, `bundleName: ""`, `version: ""` and
    // `entryPath: "src/main/Index.ets"`, which composes exactly the url measured in
    // `.scratch/multi-module/truth/entry/modules.disasm`: `@normalized:N&shared&&shared/src/main/Index&`.
    let shared_member = members
        .iter()
        .find(|m| spec == m.as_str() || spec.starts_with(&format!("{m}/")))
        .filter(|m| crate::build::compile::abc_compile::shared_entry_path(m).is_some());
    if let Some(member) = shared_member {
        let rest = spec[member.len()..].trim_start_matches('/');
        let path = if rest.is_empty() {
            crate::build::compile::abc_compile::shared_entry_path(member)
                .unwrap_or_default()
                .trim_start_matches("./")
                .trim_end_matches(".ets")
                .to_string()
        } else {
            // A subpath names a file of the shared package's source root (`src/main/`).
            format!(
                "{}/{}",
                crate::build::compile::abc_compile::MODULE_SOURCE_ROOT_SHARED,
                rest
            )
        };
        return Some(format!("@normalized:N&{member}&&{member}/{path}&"));
    }
    // A bare specifier that names a sibling module: its package entry is `<module>/Index`,
    // and a specifier that already carries the source root keeps that path verbatim.
    if let Some(member) = members
        .iter()
        .find(|m| spec == m.as_str() || spec.starts_with(&format!("{m}/")))
    {
        let rest = spec[member.len()..].trim_start_matches('/');
        let member_version =
            crate::build::compile::abc_compile::record_version(member, entry_module);
        if rest.is_empty() {
            // A bare request names the member module's package entry, and the url path is that
            // entry, not the module source root: `getNormalizedOhmUrlByAliasName`
            // (`ark_utils.js:186`) composes `removeSuffix(alias + "/" + entryPath)`, which is
            // `proxy_core/Index` for `from 'proxy_core'`. The record carries the same name
            // (`abc_compile::module_entry_path`), and that agreement is what the device
            // resolves against. The entry module has no package entry, so a request that names
            // it keeps the source-root form.
            if *member != entry_module {
                return Some(format!(
                    "@normalized:N&&&{}&{member_version}",
                    crate::build::compile::abc_compile::module_entry_path(member)
                ));
            }
            return Some(format!(
                "@normalized:N&&&{}/{}/Index&{member_version}",
                member,
                crate::build::compile::abc_compile::MODULE_SOURCE_ROOT
            ));
        }
        return Some(format!("@normalized:N&&&{member}/{rest}&{member_version}"));
    }
    // `import BuildProfile from 'BuildProfile'` names a build-generated module: rewrite it to
    // the record the module actually carries.
    if spec == "BuildProfile" {
        return Some(format!(
            "@normalized:N&&&{}&{}",
            crate::build::compile::abc_compile::module_path(module, profile_record),
            version
        ));
    }
    if !spec.starts_with('.') {
        return package_url(spec, packages);
    }
    let mut parts: Vec<String> = dir
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    if let Some(last) = parts.last_mut() {
        for suffix in [".ets", ".ts", ".js"] {
            if let Some(stripped) = last.strip_suffix(suffix) {
                *last = stripped.to_string();
                break;
            }
        }
    }
    // A relative import that resolves onto the module's own package entry names that entry, so
    // it takes the same url as a bare request: `xb_components/entity/…` importing
    // `../../../../Index` emits `@normalized:N&&&xb_components/Index&1.0.0`, which is the name
    // the entry's record carries (`filesInfo.txt`: `&xb_components/Index&1.0.0`). Every other
    // relative import keeps the source-root form.
    let rel = parts.join("/");
    let path = if rel == crate::build::compile::abc_compile::module_entry(module)
        && module != entry_module
    {
        crate::build::compile::abc_compile::module_entry_path(module)
    } else {
        // The runtime resolves an import through the normalized url form and only then maps it
        // onto the record, so the specifier has to be the url, not the dotted name.
        crate::build::compile::abc_compile::module_path(module, &rel)
    };
    Some(format!("@normalized:N&&&{path}&{version}"))
}

/// Every name the project declares as a builder or a component struct. A call to one of
/// these takes a child block, and a struct may be spelled in lower case.
pub(crate) fn project_names(files: &[std::path::PathBuf]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for f in files {
        let Ok(src) = std::fs::read_to_string(f) else {
            continue;
        };
        let (_masked, file_names, _e, _s) =
            crate::build::ets_compile::mask_builder_decorators(&src);
        for n in file_names {
            if !names.contains(&n) {
                names.push(n);
            }
        }
        for n in struct_names(&src) {
            if !names.contains(&n) {
                names.push(n);
            }
        }
    }
    names
}

/// Built-in ArkUI component names, read from the SDK's component definitions
/// (`ets-loader/components/*.json`, one `{"name": …}` per component).
/// The package specifiers the module sources import, relative ones excluded.
///
/// Only these packages are read for their declarations. An `oh_modules` tree of a real app
/// holds every installed package and the store's duplicates; the packages a build actually
/// imports are the ones whose names can appear in a field's type.
fn package_specifiers(source: &str) -> Vec<String> {
    let tokens = crate::build::lex::tokenize(source);
    let mut out: Vec<String> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != crate::build::lex::Kind::Ident {
            continue;
        }
        if !matches!(token.text, "from" | "import") {
            continue;
        }
        let Some(next) = tokens.get(index + 1) else {
            continue;
        };
        if next.kind != crate::build::lex::Kind::Str {
            continue;
        }
        let specifier = next.text.trim_matches(|c| c == '\'' || c == '"');
        if specifier.is_empty() || specifier.starts_with('.') {
            continue;
        }
        let specifier = specifier.to_string();
        if !out.contains(&specifier) {
            out.push(specifier);
        }
    }
    out
}

/// Every `*.d.ets` / `*.d.ts` under a package directory, bounded by `depth`.
fn package_declarations(dir: &std::path::Path, depth: usize, out: &mut Vec<std::path::PathBuf>) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            package_declarations(&path, depth + 1, out);
            continue;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.ends_with(".d.ets") || name.ends_with(".d.ts") {
            out.push(path);
        }
    }
}

/// The declarations of the third-party packages the staged modules import.
///
/// The staging tree keeps a module's packages next to its sources (`<dir>/oh_modules`), so the
/// package root is a sibling of the directory the module was staged into, and no project-root
/// parameter has to travel through the pipeline.
fn package_declaration_sources(modules: &[StageModule<'_>], sources: &[String]) -> Vec<String> {
    let mut wanted: Vec<String> = Vec::new();
    for source in sources {
        for specifier in package_specifiers(source) {
            if !wanted.contains(&specifier) {
                wanted.push(specifier);
            }
        }
    }
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    for module in modules {
        // `oh_modules` lives either next to the module's sources (a multi-module project:
        // `xb_components/oh_modules`) or one level up (a single-module project, where the
        // module directory is `<project>/src`).
        let mut roots = vec![module.dir.join("oh_modules")];
        if let Some(parent) = module.dir.parent() {
            roots.push(parent.join("oh_modules"));
        }
        for root in roots {
            for specifier in &wanted {
                let dir = root.join(specifier);
                if dir.is_dir() {
                    package_declarations(&dir, 0, &mut paths);
                }
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect()
}

/// The SDK's ambient declaration files, read from `<sdk>/ets/component/*.d.ts`.
///
/// The kit-config directory sits inside the SDK (`…/ets/build-tools/ets-loader/…`), so the SDK
/// root is one of its ancestors; the first ancestor that holds an `ets/component` directory is
/// the one. A project that pins no kit config reads no SDK files, and every SDK name then stays
/// unknown — the same answer the table gives before this hook exists.
fn sdk_declaration_sources(kit_config_dirs: &[std::path::PathBuf]) -> Vec<String> {
    let mut sources = Vec::new();
    for kit_config_dir in kit_config_dirs {
        let mut probe = kit_config_dir.as_path();
        for _ in 0..6 {
            let component_dir = probe.join("ets").join("component");
            if component_dir.is_dir() {
                let Ok(rd) = std::fs::read_dir(&component_dir) else {
                    break;
                };
                let mut paths: Vec<std::path::PathBuf> = rd
                    .flatten()
                    .map(|entry| entry.path())
                    // `Path::extension` answers `ts` for `enums.d.ts`, so the whole file name
                    // is what the check has to look at.
                    .filter(|path| {
                        path.file_name()
                            .map(|name| name.to_string_lossy().ends_with(".d.ts"))
                            .unwrap_or(false)
                    })
                    .collect();
                paths.sort();
                for path in paths {
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        sources.push(text);
                    }
                }
                break;
            }
            match probe.parent() {
                Some(parent) => probe = parent,
                None => break,
            }
        }
    }
    sources
}

pub(crate) fn sdk_component_names(kit_config_dirs: &[std::path::PathBuf]) -> Vec<String> {
    let mut names = Vec::new();
    for kit_config_dir in kit_config_dirs {
        let dir = kit_config_dir
            .parent()
            .map(|p| p.join("components"))
            .unwrap_or_default();
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().map(|x| x != "json").unwrap_or(true) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            if let Some(name) = value.get("name").and_then(|n| n.as_str()) {
                if !names.contains(&name.to_string()) {
                    names.push(name.to_string());
                }
            }
        }
    }
    names
}

/// `struct X` declarations in one file.
pub(crate) fn struct_names(src: &str) -> Vec<String> {
    // `struct` is a keyword, so it arrives as its own token; the name is the next one.
    let tokens = crate::build::lex::tokenize(src);
    let mut out = Vec::new();
    for pair in tokens.windows(2) {
        if pair[0].kind == crate::build::lex::Kind::Ident
            && pair[0].text == "struct"
            && pair[1].kind == crate::build::lex::Kind::Ident
        {
            out.push(pair[1].text.to_string());
        }
    }
    out
}

fn collect_ets(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_ets(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "ets" || e == "ts") {
            // Declaration files describe types and ship no runtime code.
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.ends_with(".d.ets") || name.ends_with(".d.ts") {
                continue;
            }
            // Plain `.ts` sources are compiled exactly like `.ets`: an imported module is a
            // record whichever extension it carries, and dropping the `.ts` ones leaves the
            // import graph half-populated.
            out.push(path);
        }
    }
    Ok(())
}

/// Every source reachable from `entries` through relative imports, `entries` included.
///
/// A root is module-relative (`pages/Index.ets`); an import may omit the extension or name a
/// directory, so candidates are tried in the resolver's order. A bare specifier names a system
/// module, a package or a sibling module — none of them a file of this tree — and is skipped.
fn source_closure(
    root: &Path,
    entries: &[String],
) -> Result<(Vec<std::path::PathBuf>, StagingPaths), String> {
    let mut queued: std::collections::BTreeSet<std::path::PathBuf> =
        std::collections::BTreeSet::new();
    let mut pending: Vec<std::path::PathBuf> = Vec::new();
    let mut staged_at: StagingPaths = StagingPaths::new();
    for entry in entries {
        // An ability declaration carries a `dir` that may not match where the file actually
        // sits (a project can move the source without editing the descriptor). The reference
        // resolves entries through its own dependency graph and never trips on this, so a
        // declared path that does not exist falls back to the file name inside the module.
        let path = match resolve_entry(root, entry) {
            Some(path) => path,
            None => match resolve_by_name(root, entry)? {
                Some(path) => {
                    // The declared path still names the record: the device loads the ability
                    // through module.json's `srcEntry` (`…/entrybackupability/EntryBackupAbility`),
                    // while the flat tree keeps the file at another path. Staging it where the
                    // file happens to sit produced a record no `srcEntry` points to.
                    let declared = entry.trim_start_matches("./");
                    let declared = declared.strip_prefix("ets/").unwrap_or(declared);
                    staged_at.insert(path.clone(), std::path::PathBuf::from(declared));
                    path
                }
                // Nothing by that name exists anywhere in the module: the file is genuinely
                // missing, and silently dropping it would hide a broken build.
                None => return Err(format!("{}: entry {entry} not found", root.display())),
            },
        };
        if queued.insert(path.clone()) {
            pending.push(path);
        }
    }
    let mut files = Vec::new();
    while let Some(path) = pending.pop() {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let from = path
            .parent()
            .and_then(|dir| dir.strip_prefix(root).ok())
            .unwrap_or_else(|| Path::new(""));
        for request in crate::build::ets_transform::value_requests(&text) {
            let Some(next) = resolve_source(root, from, &request) else {
                if std::env::var("HVOLT_TRACE_MISS").is_ok() {
                    eprintln!("[closure-miss] from={:?} req={:?}", from, request);
                }
                continue;
            };
            if queued.insert(next.clone()) {
                pending.push(next);
            }
        }
        files.push(path);
    }
    Ok((files, staged_at))
}

/// Staging paths that differ from a source's own path, keyed by source.
type StagingPaths = std::collections::BTreeMap<std::path::PathBuf, std::path::PathBuf>;

/// The file an entry names when the declared directory is wrong: the same base name somewhere
/// inside the module. Only an unambiguous hit counts.
fn resolve_by_name(root: &Path, entry: &str) -> Result<Option<std::path::PathBuf>, String> {
    let name = std::path::Path::new(entry)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(entry);
    let mut found: Vec<std::path::PathBuf> = Vec::new();
    collect_named(root, name, &mut found)?;
    Ok((found.len() == 1).then(|| found.remove(0)))
}

/// Depth-first search for a source file with this exact file name.
fn collect_named(
    dir: &Path,
    name: &str,
    found: &mut Vec<std::path::PathBuf>,
) -> Result<(), String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for item in entries.flatten() {
        let path = item.path();
        if path.is_dir() {
            collect_named(&path, name, found)?;
        } else if path.file_name().and_then(|value| value.to_str()) == Some(name)
            && is_source_file(&path)
        {
            found.push(path);
        }
    }
    Ok(())
}

/// The file a compile root names. `module.json`'s `srcEntry` is spelled against the `ets/` root
/// the module directory stands for, so that prefix is dropped here.
fn resolve_entry(root: &Path, entry: &str) -> Option<std::path::PathBuf> {
    let entry = entry.trim_start_matches("./");
    let entry = entry.strip_prefix("ets/").unwrap_or(entry);
    let base = root.join(entry);
    if is_source_file(&base) {
        return Some(base);
    }
    ["ets", "ts"]
        .iter()
        .flat_map(|ext| {
            [
                std::path::PathBuf::from(format!("{}.{ext}", base.display())),
                base.with_extension(ext),
            ]
        })
        .find(|path| is_source_file(path))
}

/// The file a relative specifier names, resolved the way the reference's TypeScript resolver
/// does: the extension may be omitted and a directory names its `index` file.
fn resolve_source(root: &Path, from: &Path, spec: &str) -> Option<std::path::PathBuf> {
    if !spec.starts_with('.') {
        return None;
    }
    let mut parts: Vec<String> = from
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    let base = root.join(parts.join("/"));
    let mut candidates = Vec::new();
    if base
        .extension()
        .is_some_and(|ext| ext == "ets" || ext == "ts")
    {
        candidates.push(base.clone());
    }
    for ext in ["ets", "ts"] {
        // The extension is appended, not substituted: `./charts.class` names
        // `charts.class.ts`, and `with_extension` would look for `charts.ts` instead
        // (`@mcui/mccharts` ships that shape, and the file then never reached the package
        // closure, so its record was missing at run time).
        candidates.push(std::path::PathBuf::from(format!(
            "{}.{ext}",
            base.display()
        )));
        candidates.push(base.with_extension(ext));
        candidates.push(base.join(format!("index.{ext}")));
    }
    candidates.into_iter().find(|path| is_source_file(path))
}

/// A `.ets`/`.ts` file that ships code: a declaration file describes types and is never a
/// record of the merged abc.
fn is_source_file(path: &Path) -> bool {
    if !path.is_file()
        || !path
            .extension()
            .is_some_and(|ext| ext == "ets" || ext == "ts")
    {
        return false;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    !name.ends_with(".d.ets") && !name.ends_with(".d.ts")
}

/// The url a bare import specifier resolves to when it names a declared package.
///
/// `yaml` addresses the package entry, `@cxy/sandboxfinder/src/main/ets/utils/X` addresses a
/// module inside it.  A specifier naming no declared package resolves to nothing and is left
/// for the compiler (system modules such as `@ohos:file.fs` take that path).
fn package_url(spec: &str, packages: &[crate::build::deps::npm::Package]) -> Option<String> {
    for package in packages {
        if spec == package.name {
            return Some(package_entry_url(package));
        }
        if let Some(rest) = spec.strip_prefix(&format!("{}/", package.name)) {
            let rest = rest
                .trim_end_matches(".js")
                .trim_end_matches(".ts")
                .trim_end_matches(".ets");
            return Some(package.url(rest));
        }
    }
    None
}

/// The url a bare import of a third-party package resolves to.
///
/// A bare request names the package's **entry**, and the entry is the file the package's own
/// manifest declares. The reference records it as `pkgContextInfo.<pkg>.entryPath` — `yaml`
/// resolves to `browser/index.js`, `@mcui/mccharts` to `index.ets` — and
/// `getNormalizedOhmUrlByAliasName` (`ark_utils.js:186`) composes the request as
/// `removeSuffix(alias + "/" + entryPath)`: the extension is dropped and the path is taken as
/// the manifest writes it, relative to the package directory.
///
/// The declared target undergoes the manifest's `browser` substitution: a package that ships
/// a browser bundle is compiled from that bundle alone (`Package::source_root`), and the
/// substituted entry sits at the bundle's root under the declared file's name
/// (`./dist/index.js` → `./browser/index.js`, so `browser/index`). When the declared file
/// exists at its own path and the bundle carries no file of that name, the declared path is
/// the entry as written.
fn package_entry_url(package: &crate::build::deps::npm::Package) -> String {
    let path = package_entry_path(package).unwrap_or_else(|| package.entry.clone());
    // The record prefix carries the package's source root (`yaml/browser`), while the entry is
    // spelled relative to that root (`dist/index`); joining them gives the path the device
    // resolves. Using the bare alias here loses the root and the request misses the record.
    format!(
        "@normalized:N&&&{}/{}&{}",
        package.record_prefix_slash(),
        path,
        package.version
    )
}

/// The package-directory-relative entry path of one package, without its extension.
fn package_entry_path(package: &crate::build::deps::npm::Package) -> Option<String> {
    let declared = package.declared.clone()?;
    let file = declared.rsplit('/').next().unwrap_or(&declared).to_string();
    let stem = |name: &str| {
        let mut name = name.to_string();
        for suffix in [".d.ets", ".d.ts", ".ets", ".ts", ".js", ".mjs", ".cjs"] {
            if let Some(stripped) = name.strip_suffix(suffix) {
                name = stripped.to_string();
                break;
            }
        }
        name
    };
    // The bundle's own copy of the declared entry wins: `browser/index.js` for `dist/index.js`.
    let bundle = package
        .source_root
        .strip_prefix(&package.dir)
        .ok()
        .map(|rest| rest.to_string_lossy().replace('\\', "/"))
        .filter(|rest| !rest.is_empty());
    if let Some(bundle) = &bundle {
        if package.source_root.join(&file).is_file() {
            return Some(format!("{bundle}/{}", stem(&file)));
        }
    }
    Some(stem(declared.trim_start_matches("./")))
}

/// Copy one package's sources into the staging tree, rewriting each file's imports the way
/// the device resolves them.
/// The package-internal files the module imports, spelled as paths relative to the package's
/// source root without an extension (`settings/SettingsCommonOp`). A bare package import names
/// the entry and is recorded as the empty string.
fn imported_package_paths(
    ts_root: &Path,
    packages: &[crate::build::deps::npm::Package],
    package: &crate::build::deps::npm::Package,
) -> Result<std::collections::BTreeSet<String>, String> {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    collect_staged(ts_root, &mut files)?;
    let mut out = std::collections::BTreeSet::new();
    for file in &files {
        // Package sources are staged under `<root>/<package alias>/…`; their own imports are
        // collected by the closure walk, not here.
        if file.starts_with(ts_root.join(package.staging_dir())) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for request in crate::build::ets_transform::module_requests(&text)
            .into_iter()
            .chain(
                crate::build::deps::npm::dynamic_requests(&text)
                    .into_iter()
                    .map(|request| request.request),
            )
        {
            // A staged module already carries the normalized form
            // (`@normalized:N&&&<alias>/<path>&<version>`), so the alias is read out of that
            // shape; a source that still writes the bare name is handled the same way.
            let normalized = request.strip_prefix("@normalized:").unwrap_or(&request);
            let normalized = normalized.strip_prefix("N&&&").unwrap_or(normalized);
            let path_part = normalized.split('&').next().unwrap_or(normalized);
            let Some(rest) = path_part.strip_prefix(&package.alias) else {
                continue;
            };
            if !rest.is_empty() && !rest.starts_with('/') {
                continue;
            }
            out.insert(rest.trim_start_matches('/').to_string());
        }
    }
    let _ = packages;
    Ok(out)
}

/// Every package file reachable from the given entry paths, following relative imports inside
/// the package.
fn package_closure(
    source_root: &Path,
    entries: &std::collections::BTreeSet<String>,
) -> Result<std::collections::BTreeSet<std::path::PathBuf>, String> {
    let mut seen: std::collections::BTreeSet<std::path::PathBuf> =
        std::collections::BTreeSet::new();
    let mut pending: Vec<std::path::PathBuf> = Vec::new();
    for entry in entries {
        let base = if entry.is_empty() {
            source_root.to_path_buf()
        } else {
            source_root.join(entry)
        };
        if let Some(path) = resolve_source(
            source_root,
            Path::new(""),
            &format!(
                "./{}",
                base.strip_prefix(source_root).unwrap_or(&base).display()
            ),
        ) {
            pending.push(path);
        } else if let Some(path) = resolve_entry(source_root, &base.display().to_string()) {
            pending.push(path);
        }
    }
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let from = path
            .parent()
            .and_then(|dir| dir.strip_prefix(source_root).ok())
            .unwrap_or_else(|| Path::new(""));
        for request in crate::build::ets_transform::module_requests(&text) {
            if let Some(next) = resolve_source(source_root, from, &request) {
                pending.push(next);
            }
        }
    }
    Ok(seen)
}

fn stage_package(
    package: &crate::build::deps::npm::Package,
    ts_root: &Path,
    kit_configs_dir: &[std::path::PathBuf],
    project_builders: &[String],
    kits: &std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, crate::build::stage::process_import::KitEntry>,
    >,
    wanted: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    collect_package_sources(&package.source_root, &mut files)?;
    // The reference compiles only the part of a package the module reaches. Staging the whole
    // tree pulls in files nothing imports, and their records make the merge disagree with the
    // reference (measured on clashbox: 78 package files staged against 59 compiled).
    //
    // Known difference, not a pending bug: this walk follows the **source** import graph, while
    // the reference follows the graph its transform leaves behind. Where the two disagree the
    // extra file stays staged: `@mcui/mccharts`'s `utils/defaultOption` is imported by
    // `pageView/Charts.ets` in the source, but the transform erases that statement as unread
    // (the five names only ever occur there as the struct's own field names), so the reference
    // never compiles the file and hvolt stages and records it unreferenced. It resolves — the
    // record exists — so the package still loads; the cost is one unused entry in the staged tree.
    // Switching this to the post-transform graph means transforming before the file set is
    // known; the erasure rules live in the lowering and still move, which is how the 60-vs-59
    // staged/compiled mismatch came back the first time. A post-staging reachability pass would
    // be the shape that does not depend on them, and nothing needs it today.
    if !wanted.is_empty() {
        let mut reachable = package_closure(&package.source_root, wanted)?;
        // A closure that resolves nothing means the specifiers are shaped differently from what
        // this walk understands; keeping the whole tree is the safe side, and the staged count
        // then shows up in the merge as before.
        if !reachable.is_empty() {
            // The package entry itself is requested as `from '@scope/name'` — an empty path in
            // `wanted`. The closure walk resolves specifiers inside the package and cannot name
            // the entry from `""`, so without this the entry file is dropped and the device has
            // no `&@scope.name/Index&` to resolve even though every internal record exists.
            if wanted.contains("") {
                if let Some(entry) = crate::build::deps::npm::entry_file_name(package) {
                    for file in &files {
                        if file.file_name().and_then(|name| name.to_str()) == Some(entry.as_str()) {
                            reachable.insert(file.clone());
                        }
                    }
                }
            }
            files.retain(|file| reachable.contains(file));
        }
    }
    // Several files can map to the same staged name; the package's declared entry is the
    // implementation, so it is written last and wins.
    if let Some(entry_file) = crate::build::deps::npm::entry_file_name(package) {
        files.sort_by_key(|f| {
            let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == entry_file {
                1
            } else {
                0
            }
        });
    }
    if files.is_empty() {
        return Err(format!(
            "{}: package has no sources under {}",
            package.name,
            package.source_root.display()
        ));
    }
    let target_root = ts_root.join(package.staging_dir());
    for file in files {
        let Ok(rel) = file.strip_prefix(&package.source_root) else {
            continue;
        };
        // The compiler only recognises `.ts`/`.js` inputs; an `.ets` source is TypeScript
        // once its component syntax is expanded, so it is staged under that extension.
        let dest = target_root.join(rel).with_extension("ts");
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        // A package source is not a page of this project and has no route to name it, so the
        // staging loop is the only place its coordinate can be set: the reference reads the
        // file's own path there too (`path.relative(cwd, resourceFileName)`), which is the
        // staged path under `oh_modules/.ohpm` with its `.ets` extension.
        crate::build::ets_compile::set_source_page(&source_coordinate(&package.staging_dir(), rel));
        // A package's sources resolve against the package, the same owner the index recorded
        // their declarations under: a component call inside the package names a sibling, and
        // an import names the package (or another one).
        let previous_source = crate::build::compile::component_index::current_source();
        let key = source_key(rel);
        crate::build::compile::component_index::set_current_source(&package.alias, &key);
        let src =
            std::fs::read_to_string(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
        // A component library is ArkTS, not plain TypeScript: its `struct`/`@Component`
        // spelling has to go through the same transform the project's own pages do.
        let content = if is_arkts(&src) {
            let opts = TranspileOptions {
                kit_config_dirs: kit_configs_dir,
                project_builders,
                route: None,
            };
            // A component library may park a whole earlier version of a file in leading
            // comments; the transform would otherwise read that copy as the live component.
            let live = drop_live_comment_lines(&src);
            crate::build::lower::ets_transpile::transpile(&live, &opts)
                .map_err(|e| format!("{}: {e}", file.display()))?
        } else {
            // No component: a plain module that may still declare `@Builder` functions,
            // which carry component child blocks and need the same masking.
            crate::build::lower::ets_plain::lower(&src, kits)
                .map_err(|e| format!("{}: {e}", file.display()))?
        };
        // A package source is erased the same way a module source is: an import that only
        // carries types becomes `import type` (the compiler then drops it), and a mixed
        // import is split so the runtime names stay values. `rel` is the package-relative
        // location, so a relative request resolves inside the package's own tree.
        let content = split_package_type_imports(&content, package, rel);
        // The package's own files get the same emission the module sources get: unread
        // bindings erased, a mixed statement split, the type half written `import type`. The
        // pass's request closure is the identity here because the package's urls are resolved
        // by `rewrite_package_imports` below, which decides per request from the emitted text.
        // The type decision needs the target's declarations as well: a name the target
        // declares as an `interface`/`type` has no runtime export, so treating it as a value
        // makes the device fail module instantiation
        // (`… does not provide an export name 'IClashManager'`, measured on clashbox).
        let package_dir = rel.parent().unwrap_or_else(|| std::path::Path::new(""));
        let content = crate::build::ets_transform::rewrite_imports(
            &content,
            Some(&src),
            &|_| None,
            &|request, name| {
                resolve_source(&package.source_root, package_dir, request)
                    .and_then(|target| std::fs::read_to_string(target).ok())
                    .is_some_and(|text| declares_as_type(&text, name))
            },
        )
        .unwrap_or(content);
        let content = rewrite_package_imports(&content, package, rel);
        std::fs::write(&dest, content).map_err(|e| format!("write {}: {e}", dest.display()))?;
        crate::build::compile::component_index::restore_source(previous_source);
    }
    Ok(())
}

/// Every `.js`/`.ts`/`.ets` file of a package, test and typings excluded.
fn collect_package_sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read {}: {e}", dir.display()))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if matches!(name.as_str(), "node_modules" | "test" | "tests" | ".git") {
                continue;
            }
            collect_package_sources(&path, out)?;
            continue;
        }
        let is_source = path
            .extension()
            .is_some_and(|e| matches!(e.to_str(), Some("js" | "ts" | "ets")));
        if is_source && !name.ends_with(".d.ts") {
            out.push(path);
        }
    }
    Ok(())
}

/// The `api` directory of each SDK level, next to the kit configs the build resolves.
///
/// The layout is `<ets>/build-tools/ets-loader/kit_configs` and the declarations sit in
/// `<ets>/api`, so the directory is three levels up from a kit config.
fn sdk_api_dirs(kit_config_dirs: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for config in kit_config_dirs {
        let Some(api) = config.ancestors().nth(3).map(|ets| ets.join("api")) else {
            continue;
        };
        if api.is_dir() && !dirs.contains(&api) {
            dirs.push(api);
        }
    }
    dirs
}

/// The declaration file a system module request names, when the SDK ships one.
///
/// A kit's table states the module the way the output spells it (`@ohos:arkui.advanced.SegmentButton`)
/// while a source may also import the module itself (`@ohos.arkui.advanced.SegmentButton`); both
/// name `@ohos.arkui.advanced.SegmentButton.d.ets`. Only the ArkTS declaration extension is
/// tried: a component is a `struct`, which is ArkTS syntax, so a `.d.ts` never declares one.
fn sdk_declaration_file(
    api_dirs: &[std::path::PathBuf],
    request: &str,
) -> Option<std::path::PathBuf> {
    let module = match request.split_once(':') {
        Some((namespace, rest)) if namespace.starts_with('@') => format!("{namespace}.{rest}"),
        _ => request.to_string(),
    };
    api_dirs
        .iter()
        .map(|dir| dir.join(format!("{module}.d.ets")))
        .find(|path| path.is_file())
}

/// The declaration files one import reaches, when the import names a module with no compiled
/// source.
fn declaration_files_for_import(
    request: &str,
    local: &str,
    api_dirs: &[std::path::PathBuf],
    packages: &[crate::build::deps::npm::Package],
) -> Vec<std::path::PathBuf> {
    // `import { SegmentButton } from "@kit.ArkUI"`: the kit's own table maps the exported name
    // to the module that declares it.
    if request.starts_with("@kit.") {
        let Some(table) = crate::build::stage::process_import::kit_table(request) else {
            return Vec::new();
        };
        let Some((module, _)) = table.get(local) else {
            return Vec::new();
        };
        return sdk_declaration_file(api_dirs, module).into_iter().collect();
    }
    // A system module imported by its own name names the declaration file itself.
    if request.starts_with('@') && !request.starts_with("@normalized:") {
        if let Some(path) = sdk_declaration_file(api_dirs, request) {
            return vec![path];
        }
    }
    // A package: its entry is the file the import reaches, and the components it declares are
    // the ones its entry re-exports. A package whose sources the index already scanned
    // (`Kind::Arkts`) needs nothing here.
    let Some(package) = packages
        .iter()
        .find(|package| package.alias == request || package.name == request)
    else {
        return Vec::new();
    };
    if package.kind == crate::build::deps::npm::Kind::Arkts {
        return Vec::new();
    }
    package_declaration_files(package)
}

/// The declaration files a package's entry re-exports.
///
/// A package that ships only declarations (`Kind::ByteCode`) keeps its components behind its
/// entry (`Index.d.ets`), which re-exports one file per component; the walk follows exactly
/// those `export … from "./…"` statements, so a declaration the package does not export is never
/// read. The bound is a guard on package data, not on project data.
fn package_declaration_files(
    package: &crate::build::deps::npm::Package,
) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut seen: std::collections::BTreeSet<std::path::PathBuf> =
        std::collections::BTreeSet::new();
    let mut pending: Vec<std::path::PathBuf> = Vec::new();
    for candidate in [
        package.source_root.join("Index.d.ets"),
        package.dir.join(format!("{}.d.ets", package.entry)),
    ] {
        if candidate.is_file() && seen.insert(candidate.clone()) {
            pending.push(candidate);
        }
    }
    while let Some(path) = pending.pop() {
        if seen.len() > 256 {
            break;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        out.push(path.clone());
        let Some(statements) = crate::build::ets_transform::import_statements(&text) else {
            continue;
        };
        for statement in statements.iter().filter(|statement| statement.is_export) {
            if !statement.request.starts_with('.') {
                continue;
            }
            let Some(next) = relative_declaration_file(&path, &statement.request) else {
                continue;
            };
            if seen.insert(next.clone()) {
                pending.push(next);
            }
        }
    }
    out.retain(|path| path.to_string_lossy().ends_with(".d.ets"));
    out
}

/// The file a relative request in a declaration file names.
///
/// A re-export drops the extension (`from "./Dialog"`) and the declaration of a module is
/// `Dialog.d.ets`; the compiled source is a candidate too, so a package that re-exports one is
/// left out of the declaration scan rather than mistaken for one.
fn relative_declaration_file(from: &std::path::Path, request: &str) -> Option<std::path::PathBuf> {
    let base = from.parent()?.join(request);
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if base.extension().is_some() {
        candidates.push(base.clone());
    }
    for suffix in [".d.ets", ".ets", ".ts", ".d.ts"] {
        let mut name = base.clone().into_os_string();
        name.push(suffix);
        candidates.push(std::path::PathBuf::from(name));
    }
    candidates.push(base.join("Index.d.ets"));
    candidates.into_iter().find(|path| path.is_file())
}

/// Rewrite a package-internal file's imports to the package's own urls.
fn rewrite_package_imports(
    content: &str,
    package: &crate::build::deps::npm::Package,
    rel: &std::path::Path,
) -> String {
    let dir = rel.parent().unwrap_or_else(|| std::path::Path::new(""));
    // The specifiers come from the tree, so a `from` inside a comment or a string cannot
    // split a statement, and a binding list spread over several lines is one node.
    let Some(specifiers) = crate::build::ets_transform::module_specifiers(content) else {
        if crate::build::ets_transform::parse_diagnostics_enabled() {
            eprintln!(
                "package import rewrite skipped: {} does not parse",
                rel.display()
            );
        }
        return content.to_string();
    };
    // The urls are resolved per request: a request some statement in this file loads at
    // runtime is addressed by the package url on every statement that names it, the
    // type-only copies included (`proxy_core/Index.ets` normalizes `export type
    // { UpdateConfigParams }` because a value statement names the same `models/ClashConfig`).
    // The set is read from the emitted text, after `rewrite_imports` has split the
    // statements: what it keeps as a value statement is what the file runs, and what it
    // writes as `import type` the compiler erases.
    let loaded = crate::build::ets_transform::loaded_requests(&specifiers);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for specifier in &specifiers {
        let quote = &content[specifier.start..specifier.start + 1];
        let spec = specifier.request.as_str();
        // A system module keeps its normalized form inside packages too: a dotted specifier is
        // treated as a package name and fails to resolve from a package record. The
        // system-api rewrite is not a usage decision, so a type-only statement takes it too.
        let mut system = None;
        for prefix in ["@ohos.", "@hms.", "@system.", "@arkts."] {
            if let Some(tail) = spec.strip_prefix(prefix) {
                let ns = prefix.trim_start_matches('@').trim_end_matches('.');
                system = Some(if is_native_module(&format!("{ns}.{tail}")) {
                    format!("@native:{ns}.{tail}")
                } else {
                    format!("@{ns}:{tail}")
                });
                break;
            }
        }
        if let Some(normalized) = system {
            edits.push((
                specifier.start,
                specifier.end,
                format!("{quote}{normalized}{quote}"),
            ));
            continue;
        }
        // A statement that only carries types is erased by the compiler, so the reference
        // leaves its request as written when nothing in the file loads it: `@mcui/mccharts`'s
        // `import type { InterfaceObj } from '../utils/chartInterface'` (measured on clashbox,
        // 2026-11-06) and `ApiHandler.ts`'s `import type { FileManager } from
        // '../manager/FileManager'` — the target is a class, so the declaration pass cannot
        // call it a type; only the importing file's usage can, and the request stays relative
        // either way. A statement that still carries a value binding is normalized onto the
        // record url.
        if specifier.type_only && !loaded.contains(spec) {
            continue;
        }
        let target = if let Some(stripped) = spec.strip_prefix("./") {
            join_relative(dir, stripped)
        } else if let Some(stripped) = spec.strip_prefix("../") {
            join_relative(dir, &format!("../{stripped}"))
        } else if let Some(target) = bare_in_package(spec, package) {
            target
        } else {
            continue;
        };
        // A directory specifier resolves to its `index` file; the record name carries that
        // segment, so leaving it off names a record that does not exist.
        let target = if package_entry_missing(package, &target) {
            format!("{target}/index")
        } else {
            target
        };
        edits.push((
            specifier.start,
            specifier.end,
            format!("{quote}{}{quote}", package.url(&target)),
        ));
    }
    apply_replacements(content, &edits)
}

/// Split a package's import statements into their value and type parts.
///
/// The reference's type pass does the same (measured on clashbox's `@mcui/mccharts`,
/// 2026-11-06): `import { Chart, Options } from './Charts'` becomes
/// `import { Chart } from "@normalized:…"` plus `import type { Options } from
/// "@normalized:…"`, while a statement whose every binding is a type becomes one
/// `import type` that keeps the path as written. A binding is a type when the target module
/// declares it as `interface`/`type`; an unused value binding is not guessed at, because a
/// re-export (`import { x } …; export { x }`) uses the name outside the import statement.
fn split_package_type_imports(
    content: &str,
    package: &crate::build::deps::npm::Package,
    rel: &std::path::Path,
) -> String {
    let Some(statements) = crate::build::ets_transform::import_statements(content) else {
        return content.to_string();
    };
    let dir = rel.parent().unwrap_or_else(|| std::path::Path::new(""));
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for statement in statements {
        if statement.is_export || statement.type_only || statement.default_binding.is_some() {
            continue;
        }
        if statement.bindings.is_empty() {
            continue;
        }
        let Some(target) = resolve_source(&package.source_root, dir, &statement.request) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(target) else {
            continue;
        };
        let (types, values): (Vec<_>, Vec<_>) = statement
            .bindings
            .iter()
            .partition(|(symbol, _)| declares_as_type(&text, symbol));
        if types.is_empty() {
            continue;
        }
        let render = |(symbol, bind): &(String, String)| {
            if symbol == bind {
                symbol.clone()
            } else {
                format!("{symbol} as {bind}")
            }
        };
        let original = &content[statement.start..statement.end];
        let indent = &content[..statement.start]
            .rsplit_once('\n')
            .map(|(_, tail)| tail)
            .unwrap_or("");
        let indent = indent.trim_end_matches(|c: char| !c.is_whitespace());
        let quote = if original.contains("from \"") {
            '"'
        } else {
            '\''
        };
        let request = &statement.request;
        let named = |items: Vec<String>| items.join(", ");
        let type_items = named(types.iter().map(|binding| render(binding)).collect());
        let value_items = named(values.iter().map(|binding| render(binding)).collect());
        let rendered = if values.is_empty() {
            format!("{indent}import type {{ {type_items} }} from {quote}{request}{quote};")
        } else {
            format!(
                "{indent}import {{ {value_items} }} from {quote}{request}{quote};\n\
                 {indent}import type {{ {type_items} }} from {quote}{request}{quote};"
            )
        };
        edits.push((statement.start, statement.end, rendered));
    }
    apply_replacements(content, &edits)
}

/// Rewrite a dynamic `import('<spec>')` of a declared package onto the package's record url.
///
/// The reference does the same (`import("@normalized:N&&&@cxy/sandboxfinder/Index&1.0.5")`,
/// measured on clashbox, 2026-11-06). A bare package name in the abc names no record, so a
/// dynamic load would fail even though the package was compiled into the same abc.
fn rewrite_dynamic_package_imports(
    content: &str,
    packages: &[crate::build::deps::npm::Package],
) -> String {
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for request in crate::build::deps::npm::dynamic_requests(content) {
        let Some(url) = package_url(&request.request, packages) else {
            continue;
        };
        let quote = &content[request.start..request.start + 1];
        edits.push((request.start, request.end, format!("{quote}{url}{quote}")));
    }
    apply_replacements(content, &edits)
}

/// Whether `target` names a directory whose `index` file is the real module.
fn package_entry_missing(package: &crate::build::deps::npm::Package, target: &str) -> bool {
    let base = package.source_root.join(target);
    for ext in ["ets", "ts", "js"] {
        if base.with_extension(ext).is_file() {
            return false;
        }
    }
    base.join("index.ets").is_file() || base.join("index.ts").is_file()
}

/// Join a package-relative import against the importing file's directory.
fn join_relative(dir: &std::path::Path, spec: &str) -> String {
    let mut parts: Vec<String> = dir
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    let joined = parts.join("/");
    for suffix in [".js", ".ts", ".ets"] {
        if let Some(stripped) = joined.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    joined
}

/// A specifier inside a package that names the package itself or one of its modules.
fn bare_in_package(spec: &str, package: &crate::build::deps::npm::Package) -> Option<String> {
    if spec == package.name {
        return Some(String::new());
    }
    let rest = spec.strip_prefix(&format!("{}/", package.name))?;
    Some(
        rest.trim_end_matches(".js")
            .trim_end_matches(".ts")
            .trim_end_matches(".ets")
            .to_string(),
    )
}

/// Whether a package file uses ArkTS component syntax rather than plain TypeScript.
fn is_arkts(src: &str) -> bool {
    // A component library may carry whole files commented out; only live code decides how a
    // file has to be compiled.
    let live: String = src
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    [
        "@Component",
        "@Entry",
        "@ComponentV2",
        "@Extend",
        "@Styles",
        "@CustomDialog",
    ]
    .iter()
    .any(|marker| live.contains(marker))
}

/// Drop lines that are entirely a `//` comment, keeping the live code verbatim.
fn drop_live_comment_lines(src: &str) -> String {
    // Only the parked copy is dropped. A library that keeps an earlier revision of itself in
    // the header would otherwise have that revision read as the live component, and the copy
    // is always a leading run of comment lines — never a comment inside the live code.
    // Stripping every `//` line instead erased the library's own comments
    // (`fixtures/…` aside, measured on `@mcui/mccharts`: `Charts.ets` writes 45 comment lines
    // inside its methods and they all disappeared, while its header carries none).
    let lines: Vec<&str> = src.lines().collect();
    let mut leading = 0usize;
    while leading < lines.len() {
        let trimmed = lines[leading].trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            leading += 1;
        } else {
            break;
        }
    }
    // A plain explanatory header (a licence, a note) is not a parked copy and stays. The copy
    // is recognised by what its lines spell: declarations and decorators.
    let looks_parked = lines[..leading].iter().any(|line| {
        let body = line.trim().trim_start_matches('/').trim();
        [
            "import ",
            "export ",
            "struct ",
            "class ",
            "interface ",
            "const ",
            "let ",
            "function ",
        ]
        .iter()
        .any(|keyword| body.starts_with(keyword))
            || body.starts_with('@')
    });
    let mut out = String::with_capacity(src.len());
    for (index, line) in lines.iter().enumerate() {
        if looks_parked && index < leading && line.trim_start().starts_with("//") {
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The build-profile record, relative to the module root.
///
/// hvigor writes it to `<module>/build/<product>/generated/profile/<target>/BuildProfile.ets`
/// (`build-profile-task.js` and `ModulePathInfoIml.getGenerateBuildProfilePath`, whose
/// `BuildArtifactConst.BUILD_PROFILE_FILE` is `BuildProfile.ets`); the staged tree carries the
/// `.ts` the compiler reads instead.
fn build_profile_record(product: &str, target: &str) -> String {
    format!("build/{product}/generated/profile/{target}/BuildProfile")
}

/// One exported value of the generated profile; hvigor rejects anything else
/// (`BUILDPROFILEFIELDS_ONLY_SUPPORT_NUMBER_STRING_BOOLEAN`).
enum ProfileValue<'a> {
    Text(&'a str),
    Number(u32),
    Boolean(bool),
}

/// The fields the profile exports, in hvigor's insertion order (`initDefaultData`).
#[allow(clippy::too_many_arguments)]
fn build_profile_fields<'a>(
    bundle: &'a str,
    bundle_type: &'a str,
    version_code: u32,
    version: &'a str,
    target: &'a str,
    product: &'a str,
    build_mode: &'a str,
    debug: bool,
    build_version: Option<&'a str>,
) -> Vec<(&'a str, ProfileValue<'a>)> {
    let mut fields = vec![
        ("BUNDLE_NAME", ProfileValue::Text(bundle)),
        ("BUNDLE_TYPE", ProfileValue::Text(bundle_type)),
        ("VERSION_CODE", ProfileValue::Number(version_code)),
        ("VERSION_NAME", ProfileValue::Text(version)),
        ("TARGET_NAME", ProfileValue::Text(target)),
        ("PRODUCT_NAME", ProfileValue::Text(product)),
        ("BUILD_MODE_NAME", ProfileValue::Text(build_mode)),
        ("DEBUG", ProfileValue::Boolean(debug)),
    ];
    // hvigor appends `BUILD_VERSION` only when the app declares one; an absent key drops the
    // export line instead of writing an empty string.
    if let Some(build_version) = build_version {
        fields.push(("BUILD_VERSION", ProfileValue::Text(build_version)));
    }
    fields
}

/// The generated profile module, byte for byte as hvigor's `normalizedFileData` prints it.
///
/// `build-profile-utils.js` joins a const block and a compatibility class with one newline:
/// the header comment, one `export const` per field (a string in single quotes, a number or a
/// boolean bare), a blank line, then `export default class BuildProfile { ` — the trailing
/// space is the template's — with one `\t`-indented `static readonly K = K;` per field and a
/// final `}` that carries no trailing newline.
///
/// The reference cache's copy is the same program after the ets-loader's printer (four spaces,
/// double quotes, the blank line collapsed); measured on clashbox, both forms compile to the
/// same abc (`lines 153/153`, `mnemonic_blocks 0`, `symbols 2/2`), so the raw hvigor form is
/// what this emits.
fn render_build_profile(fields: &[(&str, ProfileValue<'_>)]) -> String {
    let mut out = String::from(
        "/**\n * Use these variables when you tailor your ArkTS code. They must be of the const type.\n */\n",
    );
    for (name, value) in fields {
        match value {
            ProfileValue::Text(value) => {
                out.push_str(&format!("export const {name} = '{value}';\n"));
            }
            ProfileValue::Number(value) => {
                out.push_str(&format!("export const {name} = {value};\n"))
            }
            ProfileValue::Boolean(value) => {
                out.push_str(&format!("export const {name} = {value};\n"));
            }
        }
    }
    out.push('\n');
    out.push_str(
        "/**\n * BuildProfile Class is used only for compatibility purposes.\n */\nexport default class BuildProfile { \n",
    );
    for (name, _) in fields {
        out.push_str(&format!("\tstatic readonly {name} = {name};\n"));
    }
    out.push('}');
    out
}

/// Whether a compiled module imports the build-profile record.
///
/// `rewrite_spec` sends `import BuildProfile from 'BuildProfile'` to
/// `@normalized:N&&&<module>/<record>&<version>`; only a statement that keeps a value binding
/// is resolved that way, which is exactly the statement that makes the compiler pull the
/// record in (a type-only clause keeps the bare request and es2abc erases it). The question is
/// read off the module specifiers, never off the text: a string or a comment that spells the
/// path must not create a record.
fn imports_build_profile(content: &str, profile_record: &str) -> bool {
    crate::build::ets_transform::module_specifiers(content).is_some_and(|specifiers| {
        specifiers
            .iter()
            .any(|specifier| specifier.request.contains(profile_record))
    })
}

#[cfg(test)]
mod tests {
    use super::rewrite_relative_imports;

    /// The launcher's directory name depends on the host the SDK was unpacked for. A macOS
    /// SDK carries `build-mac`, a Linux one carries plain `build`; a resolver that assumes
    /// `build-mac` makes every Linux release build fail at `es2abc not found`.
    #[test]
    #[cfg(not(feature = "ohos"))]
    fn es2abc_resolves_under_each_host_layout() {
        for sub in ["build-win", "build-mac", "build"] {
            let dir =
                std::env::temp_dir().join(format!("hvolt-es2abc-{sub}-{}", std::process::id()));
            let bin = dir.join(sub).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let name = crate::support::platform::exe_names("es2abc")[0].clone();
            let exe = bin.join(&name);
            std::fs::write(&exe, b"stub").unwrap();

            let found = super::es2abc_under(&dir).expect("layout resolves");
            assert_eq!(found, exe, "layout {sub}");

            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// An SDK with no launcher reports the path it searched instead of a bare "not found".
    #[test]
    #[cfg(not(feature = "ohos"))]
    fn es2abc_absent_reports_the_probed_root() {
        let dir = std::env::temp_dir().join(format!("hvolt-es2abc-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(super::es2abc_under(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The record the reference package carries for clashbox's entry product.
    const TEST_PROFILE_RECORD: &str = "build/default/generated/profile/default/BuildProfile";

    /// hvigor's raw `BuildProfile.ets` for clashbox (`entry/build/default/generated/profile/
    /// default/BuildProfile.ets`, 2026-11-07), read back field by field: tabs, the class head's
    /// trailing space, and a final `}` with no newline after it.
    #[test]
    fn the_profile_matches_hvigor_byte_for_byte() {
        let fields = super::build_profile_fields(
            "org.xbgroup.clashboxLTS",
            "app",
            1007048,
            "1.7.4-lts-stable.1",
            "default",
            "default",
            "debug",
            true,
            None,
        );
        let expected = concat!(
            "/**\n * Use these variables when you tailor your ArkTS code. They must be of the const type.\n */\n",
            "export const BUNDLE_NAME = 'org.xbgroup.clashboxLTS';\n",
            "export const BUNDLE_TYPE = 'app';\n",
            "export const VERSION_CODE = 1007048;\n",
            "export const VERSION_NAME = '1.7.4-lts-stable.1';\n",
            "export const TARGET_NAME = 'default';\n",
            "export const PRODUCT_NAME = 'default';\n",
            "export const BUILD_MODE_NAME = 'debug';\n",
            "export const DEBUG = true;\n",
            "\n",
            "/**\n * BuildProfile Class is used only for compatibility purposes.\n */\n",
            "export default class BuildProfile { \n",
            "\tstatic readonly BUNDLE_NAME = BUNDLE_NAME;\n",
            "\tstatic readonly BUNDLE_TYPE = BUNDLE_TYPE;\n",
            "\tstatic readonly VERSION_CODE = VERSION_CODE;\n",
            "\tstatic readonly VERSION_NAME = VERSION_NAME;\n",
            "\tstatic readonly TARGET_NAME = TARGET_NAME;\n",
            "\tstatic readonly PRODUCT_NAME = PRODUCT_NAME;\n",
            "\tstatic readonly BUILD_MODE_NAME = BUILD_MODE_NAME;\n",
            "\tstatic readonly DEBUG = DEBUG;\n",
            "}"
        );
        assert_eq!(super::render_build_profile(&fields), expected);
    }

    /// `BUILD_VERSION` comes last and disappears entirely when the app declares no
    /// `buildVersion` (clashbox's case: `app.json5` has none).
    #[test]
    fn build_version_is_optional() {
        let with = super::build_profile_fields(
            "b",
            "app",
            1,
            "1.0",
            "default",
            "default",
            "debug",
            true,
            Some("2"),
        );
        let text = super::render_build_profile(&with);
        assert!(
            text.contains("export const DEBUG = true;\nexport const BUILD_VERSION = '2';\n"),
            "{text}"
        );
        assert!(
            text.contains("\tstatic readonly BUILD_VERSION = BUILD_VERSION;\n}"),
            "{text}"
        );
        let without = super::build_profile_fields(
            "b", "app", 1, "1.0", "default", "default", "debug", true, None,
        );
        assert!(!super::render_build_profile(&without).contains("BUILD_VERSION"));
    }

    /// Only an import of the resolved record needs the profile: a type-only clause keeps the
    /// bare request, and a string or comment that spells the path is not a module request.
    #[test]
    fn only_an_import_of_the_record_needs_the_profile() {
        let content = "import BuildProfile from '@normalized:N&&&entry/build/default/generated/profile/default/BuildProfile&';\n\
                       if (BuildProfile.DEBUG) { console.log(1); }\n";
        assert!(super::imports_build_profile(content, TEST_PROFILE_RECORD));
        for unrelated in [
            "import type BuildProfile from 'BuildProfile';\nconst x = 1;\n",
            "const path = 'build/default/generated/profile/default/BuildProfile';\n",
            "// import BuildProfile from 'BuildProfile'\nconst x = 1;\n",
            "import other from '@normalized:N&&&entry/src/main/ets/entryability/Other&';\n",
        ] {
            assert!(
                !super::imports_build_profile(unrelated, TEST_PROFILE_RECORD),
                "{unrelated}"
            );
        }
    }

    /// A module tree under the system temp dir. Names are distinct per test: the test runner
    /// shares one process, so a fixed name would let two tests overwrite each other's sources.
    fn tree(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("hvolt-closure-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, body) in files {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
            std::fs::write(&file, body).expect("write");
        }
        root
    }

    fn relative(root: &std::path::Path, files: &[std::path::PathBuf]) -> Vec<String> {
        let mut names: Vec<String> = files
            .iter()
            .map(|file| {
                file.strip_prefix(root)
                    .expect("relative")
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        names.sort();
        names
    }

    /// The closure is the import graph from the entries: an import reaches a sibling with or
    /// without its extension and may climb with `..`; a bare specifier names no file of the
    /// tree and a source nothing imports carries no record.
    #[test]
    fn source_closure_walks_the_import_graph_from_the_entries() {
        let root = tree(
            "graph",
            &[
                ("EntryAbility.ets", "export default class EntryAbility {}\n"),
                (
                    "pages/Index.ets",
                    "import { helper } from './Helper';\nimport { deep } from './nested/Deep';\nimport { curves } from '@kit.ArkUI';\n",
                ),
                ("pages/Helper.ets", "export const helper = 1;\n"),
                (
                    "pages/nested/Deep.ets",
                    "import { unused } from '../../Unused';\nexport const deep = unused;\n",
                ),
                ("Unused.ets", "export const unused = 2;\n"),
                ("pages/Absent.ets", "export const absent = 3;\n"),
            ],
        );
        let entries = vec![
            "EntryAbility.ets".to_string(),
            "pages/Index.ets".to_string(),
        ];
        let (files, _) = super::source_closure(&root, &entries).expect("closure");
        assert_eq!(
            relative(&root, &files),
            vec![
                "EntryAbility.ets",
                "Unused.ets",
                "pages/Helper.ets",
                "pages/Index.ets",
                "pages/nested/Deep.ets",
            ],
            "{files:?}"
        );
    }

    /// A directory import names its `index` file, and an entry may be spelled with the `ets/`
    /// root `module.json` uses.
    #[test]
    fn source_closure_resolves_directory_imports_and_entry_prefixes() {
        let root = tree(
            "directory",
            &[
                ("Index.ets", "import { w } from './widgets';\n"),
                ("widgets/index.ets", "export const w = 1;\n"),
            ],
        );
        let entries = vec!["ets/Index.ets".to_string()];
        let (files, _) = super::source_closure(&root, &entries).expect("closure");
        assert_eq!(
            relative(&root, &files),
            vec!["Index.ets", "widgets/index.ets"]
        );
    }

    /// A root that names no file is reported with its path: compiling nothing would otherwise
    /// look like a successful build with no records.
    #[test]
    fn a_misplaced_entry_is_found_by_its_file_name() {
        // The ability descriptor may name a directory the file does not live in; the file name
        // still identifies it.
        let root = tree(
            "misplaced",
            &[("pages/Index.ets", ""), ("RootAbility.ets", "")],
        );
        let (files, staged_at) =
            super::source_closure(&root, &["backupability/RootAbility.ets".to_string()])
                .expect("misplaced entry resolves by name");
        assert!(
            files.iter().any(|file| file.ends_with("RootAbility.ets")),
            "{files:?}"
        );
        // The record name comes from the declared path, not from where the file happens to
        // sit: the device loads the ability through module.json's `srcEntry`.
        assert_eq!(
            staged_at
                .get(&root.join("RootAbility.ets"))
                .map(|path| path.to_string_lossy().replace('\\', "/")),
            Some("backupability/RootAbility.ets".to_string()),
            "{staged_at:?}"
        );
    }

    #[test]
    fn source_closure_reports_an_entry_that_names_no_file() {
        let root = tree("missing", &[("pages/Index.ets", "")]);
        let err = super::source_closure(&root, &["pages/Gone.ets".to_string()])
            .expect_err("missing entry");
        assert!(err.contains("pages/Gone.ets"), "{err}");
    }
    use std::path::Path;

    /// A specifier reaches the abc as a normalized url: a bare `./X` names no record.
    #[test]
    fn multiline_and_quoted_imports_are_rewritten() {
        let src = "import {\n  a,\n  b,\n} from \"./About\"\nimport x from './Sub/Y'\n";
        let out = rewrite_relative_imports(
            src,
            "entry",
            "entry",
            Path::new("components/Settings/Settings.ts"),
            &[],
            &[],
            &[],
            TEST_PROFILE_RECORD,
        );
        assert!(
            out.contains("@normalized:N&&&entry/src/main/ets/components/Settings/About&"),
            "{out}"
        );
        assert!(
            out.contains("@normalized:N&&&entry/src/main/ets/components/Settings/Sub/Y&"),
            "{out}"
        );
        assert!(!out.contains("\"./About\""), "{out}");
        assert!(!out.contains("'./Sub/Y'"), "{out}");
    }

    /// The exact urls the reference emits for the same sources (`fixtures/import-relative`
    /// golden): the module root, the source path and the entry module's empty version.
    #[test]
    fn relative_import_url_matches_the_reference() {
        let src = "import { helper } from './Helper';\nimport { deep } from './nested/Deep';\n";
        let out = rewrite_relative_imports(
            src,
            "entry",
            "entry",
            Path::new("pages/Index.ts"),
            &[],
            &[],
            &[],
            TEST_PROFILE_RECORD,
        );
        assert_eq!(
            out,
            "import { helper } from '@normalized:N&&&entry/src/main/ets/pages/Helper&';\n\
             import { deep } from '@normalized:N&&&entry/src/main/ets/pages/nested/Deep&';\n"
        );
    }

    /// A package file's requests resolve per request, exactly like a module's: a statement
    /// that keeps a value binding loads the request, and every statement that names it takes
    /// the package url, the type-only copy included (`proxy_core/Index.ets`). A request
    /// nothing loads keeps the path as written (`@cxy/sandboxfinder`'s
    /// `import type { FileManager } from '../manager/FileManager'`).
    #[test]
    fn a_package_request_is_resolved_where_any_statement_loads_it() {
        let package = crate::build::deps::npm::Package {
            name: "@test/pkg".to_string(),
            alias: "@test/pkg".to_string(),
            dir: std::path::PathBuf::from("/p"),
            version: "1.0.0".to_string(),
            source_root: std::path::PathBuf::from("/p"),
            entry: "Index".to_string(),
            declared: None,
            kind: crate::build::deps::npm::Kind::Arkts,
        };
        let content = "import { Helper } from '../utils/Helper';\n\
                       import type { Shape } from '../utils/Helper';\n\
                       import type { Local } from './Local';\n";
        let out = super::rewrite_package_imports(content, &package, Path::new("server/Api.ts"));
        assert_eq!(
            out,
            "import { Helper } from '@normalized:N&&&@test/pkg/utils/Helper&1.0.0';\n\
             import type { Shape } from '@normalized:N&&&@test/pkg/utils/Helper&1.0.0';\n\
             import type { Local } from './Local';\n"
        );
    }

    /// A sibling module's files carry its own version; the entry module carries none
    /// (`abc_compile::record_version`).
    #[test]
    fn sibling_module_urls_carry_the_module_version() {
        let members = ["entry".to_string(), "proxy_core".to_string()];
        let out = rewrite_relative_imports(
            "import x from 'proxy_core';\nimport y from 'proxy_core/Utils';\n",
            "entry",
            "entry",
            Path::new("pages/Index.ts"),
            &[],
            &members,
            &[],
            TEST_PROFILE_RECORD,
        );
        // The bare request names the member module's package entry, whose record is
        // `&proxy_core/Index&1.0.0` in the reference's own filesInfo.txt.
        assert!(
            out.contains("'@normalized:N&&&proxy_core/Index&1.0.0'"),
            "{out}"
        );
        assert!(
            out.contains("'@normalized:N&&&proxy_core/Utils&1.0.0'"),
            "{out}"
        );
    }

    /// A package that ships only declarations keeps its components behind its entry: the walk
    /// follows the entry's re-exports and nothing else, so a declaration the package does not
    /// export is never read. (`@linke/ui-color-picker` is exactly this shape: `ets/modules.abc`
    /// plus `.d.ets`, with `Index.d.ets` re-exporting one file per component.)
    #[test]
    fn a_declaration_only_package_is_read_through_its_entry() {
        let root = tree(
            "dets",
            &[
                ("Index.d.ets", "export { Dialog } from './src/Dialog';\n"),
                (
                    "src/Dialog.d.ets",
                    "@CustomDialog\n@Component\nexport declare struct Dialog {\n    @Link\n    title: string;\n}\n",
                ),
                (
                    "src/Unused.d.ets",
                    "@Component\nexport declare struct Unused {}\n",
                ),
            ],
        );
        let package = crate::build::deps::npm::Package {
            name: "probe".to_string(),
            alias: "probe".to_string(),
            dir: root.clone(),
            version: "1.0.0".to_string(),
            source_root: root.clone(),
            entry: "Index".to_string(),
            declared: None,
            kind: crate::build::deps::npm::Kind::ByteCode,
        };
        assert_eq!(
            relative(&root, &super::package_declaration_files(&package)),
            vec!["Index.d.ets", "src/Dialog.d.ets"]
        );
    }

    /// A kit's table states a module the way the output spells it (`@ohos:…`), while a source
    /// may import the module itself (`@ohos.…`); both name the same declaration file, and a
    /// module the SDK ships no ArkTS declaration for names none.
    #[test]
    fn a_system_module_request_names_its_declaration_file() {
        let root = tree(
            "sdk-api",
            &[(
                "api/@ohos.arkui.advanced.SegmentButton.d.ets",
                "@Component\ndeclare struct SegmentButton {\n    @ObjectLink\n    options: number;\n}\n",
            )],
        );
        let api = vec![root.join("api")];
        let expected = Some(root.join("api/@ohos.arkui.advanced.SegmentButton.d.ets"));
        for request in [
            "@ohos:arkui.advanced.SegmentButton",
            "@ohos.arkui.advanced.SegmentButton",
        ] {
            assert_eq!(
                super::sdk_declaration_file(&api, request),
                expected,
                "{request}"
            );
        }
        assert_eq!(
            super::sdk_declaration_file(&api, "@ohos:nothing.Here"),
            None
        );
        assert_eq!(super::sdk_declaration_file(&api, "yaml"), None);
    }

    /// A file's coordinate is its staged path with the source extension: a module's tree is flat,
    /// so the source root is put back, while a package is staged under `oh_modules/.ohpm` where
    /// the reference compiles it (`process_component_member.js::componentParamRowAndColumn`
    /// writes `path.relative(cwd, resourceFileName)`).
    #[test]
    fn a_source_coordinate_names_the_staged_path_with_its_source_extension() {
        assert_eq!(
            super::source_coordinate(
                "xb_components/src/main/ets",
                Path::new("view/Xb_Studio.ets")
            ),
            "xb_components/src/main/ets/view/Xb_Studio.ets"
        );
        assert_eq!(
            super::source_coordinate(
                "oh_modules/.ohpm/@mcui+mccharts@2.8.9/oh_modules/@mcui/mccharts",
                Path::new("src/main/ets/components/mainpage/McLineChart.ets"),
            ),
            "oh_modules/.ohpm/@mcui+mccharts@2.8.9/oh_modules/@mcui/mccharts/src/main/ets/components/mainpage/McLineChart.ets"
        );
    }

    /// A dependency source is not a page and has no route to name it, so the staging loop names
    /// it: without that, the file carries the page the thread lowered before it, which is what
    /// `@mcui/mccharts`' five charts did (measured on clashbox, 2026-11-07).
    #[test]
    fn a_package_source_is_named_by_its_own_staged_path() {
        let root = tree(
            "package-page",
            &[(
                "src/main/ets/Nav.ets",
                "@Component\nstruct Nav {\n  build() {\n    Navigation() {\n      NavDestination() {\n        Text('x')\n      }\n    }\n  }\n}\n",
            )],
        );
        let package = crate::build::deps::npm::Package {
            name: "@mcui/mccharts".to_string(),
            alias: "@mcui/mccharts".to_string(),
            dir: root.clone(),
            version: "2.8.9".to_string(),
            source_root: root.join("src/main/ets"),
            entry: "Nav".to_string(),
            declared: None,
            kind: crate::build::deps::npm::Kind::Arkts,
        };
        let out = std::env::temp_dir().join(format!("hvolt-package-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).expect("create the staging tree");
        // The coordinate the page before this file left behind.
        crate::build::ets_compile::set_source_page("xb_components/src/main/ets/view/Xb_Studio.ets");
        super::stage_package(
            &package,
            &out,
            &[],
            &[],
            &Default::default(),
            &Default::default(),
        )
        .expect("stage the package");
        let coordinate =
            "oh_modules/.ohpm/@mcui+mccharts@2.8.9/oh_modules/@mcui/mccharts/src/main/ets/Nav.ets";
        assert_eq!(
            crate::build::ets_compile::source_page().as_deref(),
            Some(coordinate)
        );
        // The route object the file emits reads the same coordinate back.
        let staged = std::fs::read_to_string(out.join(package.staging_dir()).join("Nav.ts"))
            .expect("the staged source");
        assert!(staged.contains("pagePath:"), "{staged}");
        assert!(
            staged.contains(
                "oh_modules/.ohpm/@mcui+mccharts@2.8.9/oh_modules/@mcui/mccharts/src/main/ets/Nav"
            ),
            "{staged}"
        );
        assert!(!staged.contains("Xb_Studio"), "{staged}");
    }

    /// The owner argument belongs to the construction, not to the builder: a controller whose
    /// `builder` names a method carries `this` in the reference too
    /// (`Xb_SettingItem`: `builder: this.ColorPickerDialog` → `}, this);`), and the pass that
    /// rewrites component builders never sees that site.
    #[test]
    fn a_method_builder_controller_still_takes_its_owner() {
        let content = "class P extends PUV2ViewBase {\n    aboutToAppear() {\n        this.controller = new CustomDialogController({\n            builder: this.PickerDialog,\n            autoCancel: false\n        });\n    }\n}\n";
        let out = super::rewrite_dialog_builders(content, content);
        assert!(
            out.contains("autoCancel: false\n        }, this);"),
            "{out}"
        );
        assert_eq!(out.matches(", this)").count(), 1, "{out}");
    }
    /// A module's widget definitions become its card pages, keyed the way the checker names a
    /// file, and only when the `.ets` exists and the form is ArkTS.
    ///
    /// The three drops are the reference's three (`main.js::readCardForm`): a form whose
    /// `uiSyntax` is not `arkts` (hvolt has no `type` field, so that half of the conjunct is the
    /// import's default), a form whose source file is missing (`fs.existsSync`), and a page the
    /// module does not declare as a widget at all.
    #[test]
    fn a_widget_definition_becomes_a_card_page() {
        use super::{card_page, publish_card_pages};
        use crate::support::config::FormDef;
        let root = std::env::temp_dir().join(format!("hvolt-card-pages-{}", std::process::id()));
        let ets = root.join("src/main/ets");
        std::fs::create_dir_all(ets.join("widget/pages")).expect("mkdir");
        std::fs::write(ets.join("widget/pages/WidgetCard.ets"), "struct Card {}\n").expect("write");

        let form = |name: &str, src: &str, ui_syntax: &str| FormDef {
            name: name.to_string(),
            display_name: String::new(),
            description: String::new(),
            src: src.to_string(),
            ui_syntax: ui_syntax.to_string(),
            window: None,
            color_mode: "auto".to_string(),
            is_dynamic: false,
            is_default: false,
            update_enabled: false,
            scheduled_update_time: None,
            update_duration: None,
            default_dimension: String::new(),
            support_dimensions: Vec::new(),
        };
        publish_card_pages(
            &ets,
            &[
                form("card", "./ets/widget/pages/WidgetCard.ets", "arkts"),
                form("gone", "ets/widget/pages/Gone.ets", "arkts"),
                form("hml", "ets/widget/pages/WidgetCard.ets", "hml"),
            ],
        );

        assert_eq!(
            card_page("ets/widget/pages/WidgetCard.ets").as_deref(),
            Some("ets/widget/pages/WidgetCard"),
            "keyed by the page the checker names, valued with the reference's own string"
        );
        assert_eq!(
            card_page("./ets/widget/pages/WidgetCard.ets").as_deref(),
            Some("ets/widget/pages/WidgetCard"),
            "the `./` a form_config.json writes is normalised away"
        );
        assert!(
            card_page("ets/pages/Index.ets").is_none(),
            "a page the module does not declare as a widget is not a card page"
        );

        // The table is replaced per module, so an empty module leaves no card behind.
        publish_card_pages(&ets, &[]);
        assert!(card_page("ets/widget/pages/WidgetCard.ets").is_none());
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    /// A tree whose ETS root *is* the module directory finds the same widget: the check tries
    /// the module-relative path with the checker's `ets/` prefix dropped as well as the
    /// reference's parent-of-root one.
    #[test]
    fn a_flat_tree_finds_its_widget_source() {
        use super::{card_page, publish_card_pages};
        use crate::support::config::FormDef;
        let root =
            std::env::temp_dir().join(format!("hvolt-card-pages-flat-{}", std::process::id()));
        let ets = root.join("src");
        std::fs::create_dir_all(ets.join("widget/pages")).expect("mkdir");
        std::fs::write(ets.join("widget/pages/FlatCard.ets"), "struct Card {}\n").expect("write");
        publish_card_pages(
            &ets,
            &[FormDef {
                name: "card".to_string(),
                display_name: String::new(),
                description: String::new(),
                src: "./ets/widget/pages/FlatCard.ets".to_string(),
                ui_syntax: "arkts".to_string(),
                window: None,
                color_mode: "auto".to_string(),
                is_dynamic: false,
                is_default: false,
                update_enabled: false,
                scheduled_update_time: None,
                update_duration: None,
                default_dimension: String::new(),
                support_dimensions: Vec::new(),
            }],
        );
        assert_eq!(
            card_page("ets/widget/pages/FlatCard.ets").as_deref(),
            Some("ets/widget/pages/FlatCard")
        );
        publish_card_pages(&ets, &[]);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}

#[cfg(test)]
mod type_import_tests {
    use super::declares_as_type;

    /// An enum is a value even when the module only declares it: the emitted code reads its
    /// members, so the binding has to survive the type-only pass (`@ohos:multimodalInput.keyCode`
    /// declares `KeyCode` this way, and clashbox reads `KeyCode.KEYCODE_ESCAPE`).
    #[test]
    fn a_declared_enum_with_runtime_constants_is_a_value() {
        let src =
            "export declare enum KeyCode {\n  KEYCODE_ESCAPE = 2070,\n  KEYCODE_F1 = 2032,\n}\n";
        assert!(!declares_as_type(src, "KeyCode"));
        let strings = "declare enum Mode {\n  Off = 'off',\n}\n";
        assert!(!declares_as_type(strings, "Mode"));
        // A plain interface is still a type.
        assert!(declares_as_type(
            "export declare interface Legacy {\n}\n",
            "Legacy"
        ));
    }

    #[test]
    fn interface_names_are_recognised() {
        let src = "export interface ProxyGroup{\n}\nexport class Keep {}\n";
        assert!(declares_as_type(src, "ProxyGroup"));
        assert!(!declares_as_type(src, "Keep"));
    }

    /// The declaration is read from its node: `export`, `declare` and the alias form all
    /// count, while an `export { type X }` specifier only re-exports and declares nothing.
    #[test]
    fn declared_type_forms_are_read_from_the_tree() {
        assert!(declares_as_type("export type Id = string;\n", "Id"));
        assert!(declares_as_type(
            "export declare interface Legacy {\n}\n",
            "Legacy"
        ));
        assert!(!declares_as_type(
            "export { type Remote } from './m';\n",
            "Remote"
        ));
    }

    /// A declaration list with no bodies is how a sibling module's types are summarised; the
    /// parser rejects it, and the token scan still reads the names.
    #[test]
    fn a_target_that_does_not_parse_falls_back_to_its_tokens() {
        assert!(declares_as_type("interface Group\ntype Mode\n", "Group"));
        assert!(declares_as_type("interface Group\ntype Mode\n", "Mode"));
    }
}

#[cfg(test)]
mod package_specifier_tests {
    use super::package_specifiers;

    /// 只收非相对包名：相对导入由项目表回答，SDK 名字由 SDK 那一路回答。
    #[test]
    fn only_bare_package_names_are_collected() {
        let source = "import { a } from './a';\nimport type { B } from '../b';\nimport { c } from '@demo/kinds';\nimport 'side-effect-pkg';\nexport const x = a;\n";
        assert_eq!(
            package_specifiers(source),
            vec!["@demo/kinds".to_string(), "side-effect-pkg".to_string()]
        );
    }

    /// 同一个包被多次导入只出现一次。
    #[test]
    fn a_package_is_named_once() {
        let source = "import { a } from '@demo/kinds';\nimport { b } from '@demo/kinds';\n";
        assert_eq!(package_specifiers(source), vec!["@demo/kinds".to_string()]);
    }
}

#[cfg(test)]
mod shared_module_tests {
    use super::*;

    #[test]
    fn a_leading_directive_marks_the_file() {
        assert!(is_shared_module(
            "\"use shared\"\n\nexport function f(): void {}\n"
        ));
    }

    #[test]
    fn imports_may_precede_the_directive() {
        let source = "import { a } from './a';\nimport type { B } from './b';\n\"use shared\"\nexport const x = a;\n";
        assert!(is_shared_module(source));
    }

    #[test]
    fn a_single_quoted_directive_counts_too() {
        assert!(is_shared_module("'use shared'\nexport {};\n"));
    }

    /// The reference stops at the first non-import statement: a directive written after one is
    /// an ordinary expression statement, not a module marker.
    #[test]
    fn a_directive_after_another_statement_does_not_count() {
        assert!(!is_shared_module(
            "export const first = 1;\n\"use shared\"\n"
        ));
    }

    #[test]
    fn a_file_without_the_directive_is_not_shared() {
        assert!(!is_shared_module("@Entry\n@Component\nstruct A {}\n"));
        assert!(!is_shared_module(""));
    }
}

/// The per-file half of a source-map entry: the module the file belongs to, the name the project
/// wrote for it, and the two texts the anchors are resolved between.
///
/// They are one value because they always travel together, and because `source_map_entry` takes the
/// two decisions (a component file, a JavaScript emit) beside them: eight loose arguments is what
/// this crate's lint stops at, and it is right to.
struct SourceMapFile<'a> {
    module: &'a str,
    entry_file: &'a str,
    rel: &'a std::path::Path,
    source: &'a str,
    content: &'a str,
}

/// The source-map entry for one staged file.
///
/// The path in the key is the module-relative path of the file `es2abc` compiles: hvolt's own
/// staging is flat, but the map speaks the module layout every tool reads
/// (`<module>/src/main/ets/...`), and the entry ability lives under `entryability/` there. A file
/// the reference emits as JavaScript is compiled from `…/helper.js`, so the key says `.js` while
/// `file` and `sources` still name the file the project wrote (`helper.ts`) — the reference's own
/// `sourceMaps.map` for `fixtures/probe-tsnocheck-ts` reads
/// `entry|entry|1.0.0|src/main/ets/pages/helper.js` for the key and `helper.ts` for `file`. Only
/// files hvolt actually compiles are recorded — a map entry is a claim that the file exists in the
/// build.
fn source_map_entry(
    file: SourceMapFile<'_>,
    is_component: bool,
    emits_js: bool,
    project_builders: &[String],
) -> crate::build::compile::ets_source_map::MapEntry {
    let SourceMapFile {
        module,
        entry_file,
        rel,
        source,
        content,
    } = file;
    let stem = rel
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default();
    let ability = entry_file.trim_start_matches("./");
    // The module-relative path without an extension: the key adds the one `es2abc` compiles, `file`
    // and `sources` the one the project wrote.
    let module_stem = if rel == std::path::Path::new(ability) {
        format!("src/main/ets/entryability/{stem}")
    } else {
        format!(
            "src/main/ets/{}",
            rel.with_extension("").to_string_lossy().replace('\\', "/")
        )
    };
    let module_path = format!("{module_stem}.{}", if emits_js { "js" } else { "ts" });
    let anchors = if is_component {
        match crate::build::lower::ets_component::parse_components(source, project_builders) {
            Ok(components) => {
                let positions: Vec<_> = components
                    .iter()
                    .map(|component| component.source_positions())
                    .collect();
                crate::build::compile::ets_source_map::component_anchors(
                    source, content, &positions,
                )
            }
            Err(_) => crate::build::compile::ets_source_map::plain_anchors(source, content),
        }
    } else {
        crate::build::compile::ets_source_map::plain_anchors(source, content)
    };
    // The map names the file with the extension the project wrote: `fixtures/create-new-config`
    // pins `.ets` (`BreakPoint.ets`, `Common.ets`) and `fixtures/favorite-configuration` pins
    // `.ts` (`EventHub.ts`, `BreakPoint.ts`) for the same kind of file. Only the source has it.
    let source_extension = rel
        .extension()
        .map(|ext| ext.to_string_lossy().to_string())
        .unwrap_or_else(|| "ets".to_string());
    let extension = source_extension.as_str();
    crate::build::compile::ets_source_map::MapEntry {
        module: module.to_string(),
        module_path,
        file: format!("{stem}.{extension}"),
        source: format!("{module}/{module_stem}.{extension}"),
        anchors,
    }
}

/// Remove staged modules that nothing in the emitted program loads.
///
/// The staging walk follows imports textually, so a module named only where TypeScript erases
/// the reference is pulled in anyway: `fixtures/create-new-config` imports `BreakpointState`
/// only in an annotation, `fixtures/const-enum-import` imports a `const enum` whose members are
/// inlined. The reference emits no record and no source-map entry for either, because the
/// emitted program never loads them.
///
/// The staged tree answers the question exactly: every import has already been rewritten to the
/// ohm-url the runtime resolves (`@normalized:N&&&<module>/src/main/ets/<path>&`), and a binding
/// the lowering erased is gone from the file. So the roots are the module's compile roots, its
/// pages and the generated modules hvolt stages itself; the edges are the staged requests; and a
/// module tree file no walk reaches is deleted before the merge names it.
fn prune_unreached(
    ts_root: &std::path::Path,
    modules: &[StageModule<'_>],
) -> Result<Vec<std::path::PathBuf>, String> {
    let mut staged_files: Vec<std::path::PathBuf> = Vec::new();
    for module in modules {
        let dir = ts_root.join(module.name);
        if dir.is_dir() {
            collect_staged_ts(&dir, &mut staged_files)?;
        }
    }
    if staged_files.is_empty() {
        return Ok(Vec::new());
    }
    let is_root = |path: &std::path::Path| -> bool {
        let rel = path
            .strip_prefix(ts_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel.contains("/pages/") || rel.ends_with("/ResourceTable.ts") {
            return true;
        }
        modules.iter().any(|module| {
            let entry = module
                .entry_file
                .trim_start_matches("./")
                .trim_end_matches(".ets");
            let stem = std::path::Path::new(entry)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(entry);
            let declared = staged_stem_is(&rel, stem);
            let listed = module.entries.iter().any(|root| {
                let root = root.trim_start_matches("./").trim_end_matches(".ets");
                staged_stem_is(&rel, root)
            });
            declared || listed
        })
    };
    let mut reached: std::collections::BTreeSet<std::path::PathBuf> = staged_files
        .iter()
        .filter(|path| is_root(path))
        .cloned()
        .collect();
    let mut pending: Vec<std::path::PathBuf> = reached.iter().cloned().collect();
    while let Some(path) = pending.pop() {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        for request in crate::build::ets_transform::value_requests(&text) {
            let Some(next) = staged_target(ts_root, &staged_files, &path, &request) else {
                continue;
            };
            if reached.insert(next.clone()) {
                pending.push(next);
            }
        }
    }
    let mut removed: Vec<std::path::PathBuf> = Vec::new();
    for path in &staged_files {
        if !reached.contains(path) {
            std::fs::remove_file(path).map_err(|e| format!("remove {}: {e}", path.display()))?;
            removed.push(path.clone());
        }
    }
    Ok(removed)
}

/// The staged file a request names: a relative path, or the ohm-url the lowering rewrote it to.
/// Collapses  and  components so a relative request () matches the
/// staged file list, which stores plain paths.
fn normalize_staged_path(path: std::path::PathBuf) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn staged_target(
    ts_root: &std::path::Path,
    staged_files: &[std::path::PathBuf],
    from: &std::path::Path,
    request: &str,
) -> Option<std::path::PathBuf> {
    let resolve = |base: &std::path::Path, relative: &str| -> Option<std::path::PathBuf> {
        let candidate = normalize_staged_path(base.join(relative));
        [
            candidate.clone(),
            candidate.with_extension("ts"),
            candidate.with_extension("js"),
        ]
        .into_iter()
        .find(|attempt| staged_files.contains(attempt))
    };
    if request.starts_with('.') {
        return resolve(from.parent().unwrap_or(ts_root), request);
    }
    let rest = request
        .strip_prefix("@normalized:")
        .and_then(|tail| tail.split("&&&").nth(1))
        .map(|path| path.trim_end_matches('&'))?;
    // `<module>/src/main/ets/<path>` → `<ts_root>/<module>/<path>`
    let (module, after) = rest.split_once('/')?;
    let relative = after.strip_prefix("src/main/ets/")?;
    resolve(&ts_root.join(module), relative)
}

/// Every compiled source under `dir`: a `.ts`, or a `.js` for the files the reference emits as
/// JavaScript (`ets_transform::emits_js`). A walk that skipped the `.js` ones would treat a module
/// reachable only through one as unloaded and prune it.
fn collect_staged_ts(
    dir: &std::path::Path,
    out: &mut Vec<std::path::PathBuf>,
) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("read_dir entry {}: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_staged_ts(&path, out)?;
        } else if path
            .extension()
            .is_some_and(|ext| ext == "ts" || ext == "js")
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Whether a staged path names `stem`, with either extension a staged file can carry.
fn staged_stem_is(rel: &str, stem: &str) -> bool {
    rel.ends_with(&format!("/{stem}.ts")) || rel.ends_with(&format!("/{stem}.js"))
}

/// Write `sourceMaps.map` where the reference keeps it: once in the module build directory
/// (the debug copy next to `modules.abc`) and once in the packaged output.
fn write_source_maps(
    out_abc: &std::path::Path,
    entry_package: &str,
    version: &str,
    entries: &[crate::build::compile::ets_source_map::MapEntry],
) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    let document = crate::build::compile::ets_source_map::document(entry_package, version, entries);
    let text =
        serde_json::to_string_pretty(&document).map_err(|e| format!("sourceMaps.map: {e}"))?;
    let ets_dir = out_abc
        .parent()
        .ok_or_else(|| "sourceMaps.map: no module build directory".to_string())?;
    std::fs::write(ets_dir.join("sourceMaps.map"), &text)
        .map_err(|e| format!("write sourceMaps.map: {e}"))?;
    let packaged = ets_dir.join("../outputs/default/mapping");
    std::fs::create_dir_all(&packaged).map_err(|e| format!("mkdir {}: {e}", packaged.display()))?;
    std::fs::write(packaged.join("sourceMaps.map"), &text)
        .map_err(|e| format!("write packaged sourceMaps.map: {e}"))?;
    fail_on_undefined();
    fail_on_types();
    Ok(())
}

#[cfg(test)]
mod dialog_builder_tests {
    use super::{dialog_controllers, line_indent, source_call_positions};

    /// The controller is found by its construction, and the field it is stored in comes from
    /// the assignment around it.
    #[test]
    fn a_controller_is_read_with_the_field_it_is_assigned_to() {
        let content = "class P extends ViewPU {\n    constructor() {\n        this.dialog = new CustomDialogController({ builder: () => { } });\n    }\n}\n";
        let found = dialog_controllers(content);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].field.as_deref(), Some("dialog"));
        assert!(!found[0].has_owner);
    }

    /// A construction that already names an owner keeps its argument list.
    #[test]
    fn an_owner_already_written_is_not_repeated() {
        let content = "this.dialog = new CustomDialogController({ builder: () => { } }, this);\n";
        let found = dialog_controllers(content);
        assert_eq!(found.len(), 1);
        assert!(found[0].has_owner);
    }

    /// The coordinate names the call in the source file, not in the lowered text.
    #[test]
    fn a_call_is_located_by_its_token_sequence() {
        let source = "@Component\nstruct P {\n  build() {\n    Column() {\n      Child({ x: 1 })\n    }\n  }\n}\n";
        assert_eq!(
            source_call_positions(source, "Child", "{ x: 1 }"),
            vec![(5, 7)]
        );
    }

    /// Two identical calls keep their own coordinates, in source order: the caller hands the
    /// n-th construction the n-th occurrence.
    #[test]
    fn an_identical_call_keeps_its_own_position() {
        let source = "A({ x: 1 })\nA({ x: 1 })\n";
        assert_eq!(
            source_call_positions(source, "A", "{ x: 1 }"),
            vec![(1, 1), (2, 1)]
        );
    }

    /// A call the source does not repeat has no coordinate rather than a wrong one.
    #[test]
    fn an_absent_call_has_no_position() {
        assert!(source_call_positions("const a = 1;\n", "Child", "{ }").is_empty());
    }

    /// The printer writes the statement separators the source left to automatic semicolon
    /// insertion, so a `;` in the lowered arguments is not part of the call's shape.
    #[test]
    fn a_statement_separator_does_not_hide_the_call() {
        let source = "struct P {\n  build() {\n    Child({ center: () => {\n      this.x = 1\n    } })\n  }\n}\n";
        assert_eq!(
            source_call_positions(
                source,
                "Child",
                "{ center: () => {\n      this.x = 1;\n    } }"
            ),
            vec![(3, 5)]
        );
    }

    #[test]
    fn the_line_indent_is_the_leading_whitespace_of_the_line() {
        let text = "a\n\t\tthis.x = 1;\n";
        assert_eq!(line_indent(text, 4), "\t\t");
        assert_eq!(line_indent("plain", 0), "");
    }
}

/// Rejects a lowered file whose references do not resolve.
///
/// The source the project wrote is ArkTS; the lowered text is what `es2abc` accepts, and it is
/// also the first form a TypeScript parser can read in full. Checking here therefore looks at the
/// same names the compiler will see, without a separate ArkTS parser.
fn check_lowered(rel: &std::path::Path, source: &str, text: &str) {
    if !crate::build::stage::semantic_check::enabled() {
        return;
    }
    let name = rel.to_string_lossy().to_string();
    let file = format!("ets/{}", name);
    for diagnostic in crate::build::stage::semantic_check::check_file(&name, text) {
        // The check runs on the lowered text, and the reference reports the *source* position
        // (`fixtures/undefined-identifier`: 6:12 there, 26:16 in the lowered file). The name is
        // the one thing both forms share, so it is located in the source; the occurrence chosen
        // is the unique one, or the one nearest the lowered line when the name repeats.
        // Only the undefined-name shape is translated here. The pass also reports member
        // collisions, and those already reach the console through the type checker's own channel
        // (`fixtures/member-collision`); translating them again invented
        // `Cannot find name 'Duplicate'.`
        let Some(bare) = diagnostic.message.strip_suffix(" is not defined") else {
            continue;
        };
        // `as const` and the other spellings a type can have are not names to resolve: the lowered
        // text keeps them, and reporting `Cannot find name 'const'` next to the real diagnostic for
        // the assertion would be wrong (`fixtures/arkts-as-const`).
        if matches!(
            bare,
            "const"
                | "any"
                | "unknown"
                | "string"
                | "number"
                | "boolean"
                | "void"
                | "never"
                | "null"
                | "undefined"
                | "this"
                | "true"
                | "false"
                // 内置名：参考侧对 `arguments` 不报未定义
                // （`fixtures/type-spread-argument` 只报 spread 实参那条）。
                | "arguments"
        ) {
            continue;
        };
        // `import x = require("…")` 绑定的名字在 lowering 后不再声明，tsc 会报
        // `x is not defined`；参考侧对 import assignment 有自己的两条诊断，不再补这一条
        // （`fixtures/arkts-import-equals`）。
        if source.contains(&format!("import {bare} = require(")) {
            continue;
        }
        let bare = bare.to_string();
        let (line, column) = match source_position(source, &bare, diagnostic.line) {
            Some(position) => position,
            None => (diagnostic.line, diagnostic.column),
        };
        eprintln!("ERROR 10505001 {file}:{line}:{column} Cannot find name '{bare}'.");
        undefined_identifiers::bump();
    }
}

/// Where `name` is written in `source`: the unique occurrence, else the one nearest `near_line`.
fn source_position(source: &str, name: &str, near_line: usize) -> Option<(usize, usize)> {
    use crate::build::lex::{tokenize, Kind};
    let tokens = tokenize(source);
    let mut hits: Vec<(usize, usize)> = Vec::new();
    let mut line = 1usize;
    let mut line_start = 0usize;
    let mut next_token = 0usize;
    for (offset, byte) in source.bytes().enumerate() {
        while next_token < tokens.len() && tokens[next_token].start == offset {
            if tokens[next_token].kind == Kind::Ident
                && source.get(tokens[next_token].start..tokens[next_token].end) == Some(name)
            {
                hits.push((line, offset - line_start + 1));
            }
            next_token += 1;
        }
        if byte == b'\n' {
            line += 1;
            line_start = offset + 1;
        }
    }
    if hits.is_empty() {
        return None;
    }
    if hits.len() == 1 {
        return hits.first().copied();
    }
    hits.into_iter()
        .min_by_key(|(at, _)| at.abs_diff(near_line))
}

mod undefined_identifiers {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNT: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn bump() {
        COUNT.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn total() -> usize {
        COUNT.load(Ordering::SeqCst)
    }
}

/// Fails the build if any file reported an undefined identifier.
fn fail_on_undefined() {
    let total = undefined_identifiers::total();
    if total > 0 {
        eprintln!("✗ {total} undefined identifier(s)");
        crate::support::cli_exit(1);
    }
}

/// Reports the diagnostics the type pass proves, in the reference's console shape.
///
/// The file is named the way the reference names it — `ets/…` is the path under the module's
/// `src/main` — because that string is what a reader matches against their own tree and what the
/// oracle's golden set stores.
/// The supervisual pass for one staged source: the text every later stage reads.
///
/// The reference resolves the visual root per module (`aceSuperVisualPath`) and per file
/// (`findVisualFile`), so both are derived here from the module's source root rather than
/// carried through the stage. A page with no `.visual` sibling is returned unchanged — which is
/// every file in a project that has no `supervisual/` tree at all.
fn visual_pass(page: &std::path::Path, ets_root: &std::path::Path, source: &str) -> String {
    let Some(root) = crate::build::stage::process_visual::supervisual_root(ets_root) else {
        return source.to_string();
    };
    let Some(visual) = crate::build::stage::process_visual::find_visual_file(page, ets_root, &root)
    else {
        return source.to_string();
    };
    let file = format!(
        "ets/{}",
        page.strip_prefix(ets_root)
            .unwrap_or(page)
            .to_string_lossy()
            .replace('\\', "/")
    );
    let (spliced, diagnostics) = crate::build::stage::process_visual::apply(&file, source, &visual);
    for line in &diagnostics {
        eprintln!("{line}");
    }
    if !diagnostics.is_empty() {
        // Both messages stop the reference's compile before it emits a tree, so they stop this
        // one at the same place: `fail_on_types` reports and exits.
        for _ in &diagnostics {
            type_errors::bump();
        }
    }
    spliced
}

/// `class X extends B` pairs written in `text`, in source order.
///
/// Text rather than a parse: this is the heritage of a file the current parse does not own, and
/// all the walker needs from it is the pair of names. `extends` has to follow the name closely,
/// so a stray `extends` far below a `class` keyword cannot be attributed to it.
fn class_extends(text: &str) -> Vec<(String, String)> {
    fn ident(chars: &str) -> String {
        chars
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect()
    }
    let mut out: Vec<(String, String)> = Vec::new();
    let mut from = 0usize;
    while let Some(offset) = text[from..].find("class ") {
        let start = from + offset + "class ".len();
        let rest = &text[start..];
        let name = ident(rest);
        if name.is_empty() {
            from = start;
            continue;
        }
        if let Some(at) = rest.find("extends ") {
            if at < 200 {
                let base = ident(&rest[at + "extends ".len()..]);
                if !base.is_empty() {
                    out.push((name, base));
                }
            }
        }
        from = start;
    }
    out
}

/// The relative specifiers `source` imports from, without duplicates.
///
/// A named import may be written over several lines — the closing `} from "./x"` then starts
/// with a brace rather than the keyword, and reading only `import`-led lines misses it. Both
/// shapes end in `from` followed by the specifier, so that is what is matched.
fn relative_imports(source: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in source.lines() {
        let line = line.trim_start();
        let head =
            line.starts_with("import ") || line.starts_with("export ") || line.starts_with('}');
        if !head {
            continue;
        }
        let Some(at) = line.rfind("from ") else {
            continue;
        };
        let rest = line[at + "from ".len()..].trim();
        let specifier = rest
            .trim_end_matches(';')
            .trim()
            .trim_matches(|c| c == '\'' || c == '"');
        if !specifier.starts_with('.') {
            continue;
        }
        if !out.iter().any(|seen| seen == specifier) {
            out.push(specifier.to_string());
        }
    }
    out
}

/// Heritage of the classes `source` imports: name → the names its `extends` clause lists.
///
/// The reference answers this from one whole-program type graph; a per-file checker has to walk
/// the importing edges itself. Depth is bounded because a cycle of files re-exporting each other
/// must not turn into an infinite walk, and a name already recorded is never re-resolved (the
/// first definition wins, matching the binder's own preference).
pub(crate) fn imported_bases(
    source: &str,
    dir: Option<&std::path::Path>,
) -> std::collections::HashMap<String, Vec<String>> {
    fn walk(
        text: &str,
        dir: &std::path::Path,
        out: &mut std::collections::HashMap<String, Vec<String>>,
        depth: usize,
    ) {
        if depth > 4 {
            return;
        }
        for specifier in relative_imports(text) {
            for suffix in [".ets", ".ts"] {
                let path = dir.join(format!("{specifier}{suffix}"));
                let Ok(imported) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for (name, base) in class_extends(&imported) {
                    out.entry(name).or_insert_with(|| vec![base]);
                }
                let next = path.parent().unwrap_or(dir);
                walk(&imported, next, out, depth + 1);
                break;
            }
        }
    }

    let mut out: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    if let Some(dir) = dir {
        walk(source, dir, &mut out, 0);
    }
    out
}

/// 被 import 的声明文件里的函数返回类型（`declared → 返回类型原文`）。
///
/// 参考侧把它们纳入类型检查（`fixtures/dts-return-type-mismatch`：
/// `Type 'string' is not assignable to type 'number'.`）。读在这里 —— `ets_assemble` 才是
/// 「一个 import 说明符 → 一个文件」的解码处；形状归 `program::FileModel`。
pub(crate) fn imported_returns(
    source: &str,
    dir: Option<&std::path::Path>,
) -> Vec<(String, String)> {
    let mut returns: Vec<(String, String)> = Vec::new();
    let Some(dir) = dir else {
        return returns;
    };
    for line in source.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("import ") else {
            continue;
        };
        let Some(from) = rest.split(" from ").nth(1) else {
            continue;
        };
        let specifier = from
            .trim()
            .trim_end_matches(';')
            .trim()
            .trim_matches(|c| c == '\'' || c == '"');
        if !specifier.starts_with('.') {
            continue;
        }
        for candidate in [format!("{specifier}.d.ts"), format!("{specifier}.d.ets")] {
            let path = dir.join(&candidate);
            if let Ok(text) = std::fs::read_to_string(&path) {
                returns.extend(declared_returns(&text));
                break;
            }
        }
    }
    returns
}

fn check_types(rel: &std::path::Path, source: &str, dir: Option<&std::path::Path>) {
    if !crate::build::stage::ets_checker::enabled() {
        return;
    }
    let file = format!("ets/{}", rel.to_string_lossy().replace('\\', "/"));
    // 逐文件的三张表（T3 索引、被 import 的返回类型、被 import 的 `extends` 子句）加工程级模型
    // 合成一个 `FileModel`：入口只剩三个参数（ADR §2.1.2 的 `check_with_imports(file, source,
    // &model)`）。原来在这里分三步取表，现在三步都进了 `FileModel::for_source`，读法一行没改。
    let diagnostics = crate::build::stage::program::current(|program| {
        let model = crate::build::stage::program::FileModel::for_source(program, dir, source);
        crate::build::stage::ets_checker::check_with_imports(&file, source, &model)
    });
    for diagnostic in diagnostics {
        eprintln!("{}", diagnostic.line());
        if diagnostic.severity == "ERROR" {
            type_errors::bump();
        }
        // The reference's FAQ line is printed by the ArkTS linter, not by every failing build:
        // `fixtures/type-error` (one `arkts-*` rule) has it, `fixtures/kit-import-errors` (two
        // type-level errors, no rule) does not — `COMPILE RESULT:FAIL {ERROR:3}` with no WARN.
        // 有些 linter 规则的消息里没有 `(arkts-` 后缀（`10605999` 的「没有初始化器」），
        // 参考侧仍打出 FAQ 行（`fixtures/ui-state-no-init`）。
        if diagnostic.message.contains("(arkts-") || diagnostic.code == "10605999" {
            type_errors::bump_linter();
        }
    }
}

mod type_errors {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNT: AtomicUsize = AtomicUsize::new(0);
    static LINTER: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn bump() {
        COUNT.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn bump_linter() {
        LINTER.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn total() -> usize {
        COUNT.load(Ordering::SeqCst)
    }

    pub(super) fn linter_total() -> usize {
        LINTER.load(Ordering::SeqCst)
    }
}

/// Fails the build if any file carried a diagnostic, and prints the reference's own summary
/// warning once — it prints it whenever the linter reported anything.
fn fail_on_types() {
    let total = type_errors::total();
    if total > 0 {
        if type_errors::linter_total() > 0 {
            eprintln!("WARN - -:-:- For details about ArkTS syntax errors, see FAQs");
        }
        eprintln!("✗ {total} type error(s)");
        crate::support::cli_exit(1);
    }
}
