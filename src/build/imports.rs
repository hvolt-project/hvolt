// imports: verify that every named import resolves to an export in its source module.
//
// The device build does not check this. A symbol moved between files keeps compiling and fails on
// the device with "the requested module ... does not provide an export name <name>", which is a
// startup crash with no build-time warning. The check runs before the compiler does, so the
// failure lands where it can be read.
//
// This is deliberately not the reference's `process_lazy_import`. That pass rewrites import
// declarations when the build option `autoLazyImport` is on — `transform.js` defaults it to
// false (`autoLazyImport ?? !1`) — by splitting one declaration into a value list and a type
// list and marking the value one `isLazy = !0`, so the runtime `require`s it on first use; it
// also rejects a lazy-imported name that the module re-exports
// (`ETS2BUNDLE_EXTERNAL_LAZY_IMPORT_RE_EXPORT_ERROR`, "'<name>' of lazy-import is re-export",
// ERROR under `strict` and WARN otherwise, with `reExportCheckMode` defaulting to `"noCheck"`),
// and `autoLazyFilter.include/exclude` narrow which specifiers qualify. hvolt has none of that
// option surface — `autoLazyImport`, `auto_lazy`, `isLazy`, `reExportCheckMode` and
// `autoLazyFilter` are 0 hits across `src/` — so there is nothing here to rewrite: this module
// only checks that a named import resolves. Adding the pass later means an `hvolt.toml` switch,
// the value/type split, the re-export diagnostic above, and one device-side check that a lazy
// `require` survives the ABC compile (which is the only reason `isLazy` exists).

use regex_lite::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const SOURCE_EXTS: [&str; 2] = ["ets", "ts"];

use crate::build::compile::abc_compile::MODULE_SOURCE_ROOT;
use crate::build::deps::npm;
use crate::build::layout::normalize;
// The `oxc` reading of a `.ets` source (the masking base). Only the `syntax`-off build and the
// parity gate compile it (X2 / task-247), so its parser imports follow it — see
// `value_bindings_oxc`.
#[cfg(any(not(feature = "syntax"), test))]
use oxc_allocator::Allocator;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_ast::ast::{ImportDeclarationSpecifier, Statement};
#[cfg(any(not(feature = "syntax"), test))]
use oxc_parser::Parser;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_semantic::SemanticBuilder;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_span::SourceType;

fn is_source(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SOURCE_EXTS.contains(&e))
        .unwrap_or(false)
}

/// Every source file under `root`, depth first.
fn collect(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if is_source(&path) {
            out.push(normalize(&path));
        }
    }
}

/// The names a module declares with `export`.
/// `export * from './x'` 的目标：转发导出的模块本身不写名字，要看目标文件有什么。
fn star_export_targets(text: &str) -> Vec<String> {
    let pattern =
        Regex::new(r#"(?m)^export\s+\*\s+from\s+['"]([^'"]+)['"]"#).expect("star export pattern");
    pattern
        .captures_iter(text)
        .map(|caps| caps[1].to_string())
        .collect()
}

fn exports_of(text: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    // export function/class/interface/const/let/var/enum/type/struct, with optional `async`/`type`.
    let decl = Regex::new(
        r"(?m)^export\s+(?:declare\s+)?(?:type\s+)?(?:async\s+)?(?:abstract\s+)?(?:function|class|struct|interface|const|let|var|enum|type)\s+([A-Za-z0-9_]+)",
    )
    .expect("export declaration pattern");
    // `export const enum X` matched the `const` alternative above and captured `enum` as the
    // name. Measured on `fixtures/const-enum-import`: the file imported `ImportedKind` and this
    // pass reported it as not exported.
    let const_enum =
        Regex::new(r"(?m)^export\s+const\s+enum\s+([A-Za-z0-9_]+)").expect("const enum pattern");
    for caps in const_enum.captures_iter(text) {
        names.insert(caps[1].to_string());
    }
    for caps in decl.captures_iter(text) {
        // A keyword captured where a name belongs is the shape of the `const enum` miss above,
        // not a declaration called `enum`.
        let name: &str = &caps[1];
        if KEYWORDS.contains(&name) {
            continue;
        }
        names.insert(caps[1].to_string());
    }
    // export { a, b as c }
    let list = Regex::new(r"(?m)^export\s*\{([^}]*)\}").expect("export list pattern");
    for caps in list.captures_iter(text) {
        for part in caps[1].split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let name = part.split(" as ").last().unwrap_or(part).trim();
            if !name.is_empty() {
                names.insert(name.to_string());
            }
        }
    }
    names
}

/// Words that can stand where a declared name does in the patterns above.
const KEYWORDS: &[&str] = &[
    "enum",
    "const",
    "let",
    "var",
    "function",
    "class",
    "interface",
    "type",
    "struct",
    "declare",
];

/// `(requested names, specifier, is this an `import type`)` for one
/// `import { ... } from "..."` statement.
fn imports_of(text: &str) -> Vec<(Vec<String>, String, bool)> {
    let pattern = Regex::new(r#"(?m)^import\s+(type\s+)?\{([^}]*)\}\s+from\s+['"]([^'"]+)['"]"#)
        .expect("import pattern");
    let mut out = Vec::new();
    for caps in pattern.captures_iter(text) {
        let type_only = caps.get(1).is_some();
        let mut names = Vec::new();
        for part in caps[2].split(',') {
            // A comment between the brace and the name is not part of the name. Measured on
            // `fixtures/import-comment`: without this the graph asked for
            // `\'// how much to scale by\n  OFFSET\'` and reported it as not exported.
            let part = crate::build::ets_compile::strip_comments(part.trim());
            let part = part.trim();
            // `import { type Shape } from '…'` 的 `type` 是修饰符，不是名字。
            let part = part.strip_prefix("type ").unwrap_or(part).trim();
            if part.is_empty() {
                continue;
            }
            names.push(part.split(" as ").next().unwrap_or(part).trim().to_string());
        }
        out.push((names, caps[3].to_string(), type_only));
    }
    // `import './x';`: a side-effect import names a module without naming anything in it. The
    // reference resolves it the same way and fails with its own bundler message
    // (`Could not resolve "./side" from "entry/src/main/ets/pages/Index.ets".`,
    // `fixtures/import-unresolved-rollup`), which carries no ArkTS diagnostic line.
    let bare = Regex::new(r#"(?m)^import\s+['"]([^'"]+)['"]\s*;"#).expect("bare import pattern");
    for caps in bare.captures_iter(text) {
        out.push((Vec::new(), caps[1].to_string(), false));
    }
    // `export * from './x'` and `export { a } from './x'` name a module too. They are not imports,
    // but they cross the same file boundary, and a TS file reaching an ArkTS one through them is
    // refused the same way (`fixtures/import-ts-to-ets`: the barrel is a `.ts`).
    let reexport = Regex::new(r#"(?m)^export\s+(?:\*|\{[^}]*\})\s+from\s+['"]([^'"]+)['"]"#)
        .expect("re-export pattern");
    for caps in reexport.captures_iter(text) {
        out.push((Vec::new(), caps[1].to_string(), false));
    }
    out
}

/// Resolves a relative specifier against the importing file, trying the source extensions.
/// `@bundle:<bundle>/<module>/<path>` minus its prefix: the file the url names, when it exists.
///
/// The path segment is relative to the module's `src/main`, so `entry/ets/lib/utils` and
/// `entry/src/main/ets/lib/utils` both name the same file. `source_root` is the staged
/// `<module>/src/main/ets` of the module being checked; the project root is three levels up.
fn resolve_ohm_url(source_root: &Path, rest: &str) -> Option<PathBuf> {
    let mut parts = rest.splitn(3, '/');
    let _bundle = parts.next()?;
    let module = parts.next()?;
    let tail = parts.next().unwrap_or("");
    if module.is_empty() || tail.is_empty() {
        return None;
    }
    let module_root = source_root.parent()?.parent()?.parent()?.join(module);
    // The path is relative to the module root first (`<module>/ets/lib/utils`), and to the
    // source root after that: the reference rejects the first form when nothing is there
    // (`fixtures/ohmurl-import`, where the file lives under `src/main/ets`).
    let mut candidates = vec![module_root.join(tail)];
    candidates.push(module_root.join("src/main/ets").join(tail));
    candidates.push(module_root.join("src/main").join(tail));
    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
        for ext in SOURCE_EXTS {
            let appended = PathBuf::from(format!("{}.{}", candidate.display(), ext));
            if appended.is_file() {
                return Some(appended);
            }
            let replaced = candidate.with_extension(ext);
            if replaced.is_file() {
                return Some(replaced);
            }
        }
    }
    None
}

pub(crate) fn resolve(from: &Path, specifier: &str) -> Option<PathBuf> {
    let normalised = normalize(&from.parent()?.join(specifier));
    if normalised.is_file() {
        return Some(normalised);
    }
    for ext in SOURCE_EXTS {
        // The extension is appended, not substituted: `./Registry.generated` names
        // `Registry.generated.ets`, while `with_extension` would look for `Registry.ets` and
        // report the import unresolved. `ets_assemble::resolve_source` already appends for this
        // reason; the two resolvers must agree or a file compiles into the closure yet fails
        // this check.
        let appended = PathBuf::from(format!("{}.{}", normalised.display(), ext));
        if appended.is_file() {
            return Some(appended);
        }
        let candidate = normalised.with_extension(ext);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let index_ets = normalised.join("index.ets");
    if index_ets.is_file() {
        return Some(index_ets);
    }
    let index_ts = normalised.join("index.ts");
    if index_ts.is_file() {
        return Some(index_ts);
    }
    // 只带声明的模块：参考侧把 `.d.ts` / `.d.ets` 当作可解析目标并做类型检查
    // （`fixtures/dts-return-type-mismatch`：布局里带上 `types.d.ts` 后，参考侧报
    // `Type 'string' is not assignable to type 'number'.`）。
    for ext in ["d.ts", "d.ets"] {
        let declared = PathBuf::from(format!("{}.{}", normalised.display(), ext));
        if declared.is_file() {
            return Some(declared);
        }
        let index_declared = normalised.join(format!("index.{ext}"));
        if index_declared.is_file() {
            return Some(index_declared);
        }
    }
    None
}

/// The 1-based line and column of `'<specifier>'` inside `text`, when it appears quoted.
fn locate_specifier(text: &str, specifier: &str) -> Option<(usize, usize)> {
    for quote in ['\'', '"'] {
        let needle = format!("{quote}{specifier}{quote}");
        if let Some(at) = text.find(&needle) {
            let before = &text[..at];
            let line = before.matches('\n').count() + 1;
            let column = before
                .rsplit('\n')
                .next()
                .map(|l| l.chars().count())
                .unwrap_or(0)
                + 1;
            return Some((line, column));
        }
    }
    None
}

/// The path of `path` under `root`, with `/` separators.
fn relative_to(root: &Path, path: &Path) -> String {
    let normalised = normalize(path);
    let base = normalize(root);
    normalised
        .strip_prefix(&base)
        .unwrap_or(&normalised)
        .to_string_lossy()
        .replace('\\', "/")
}

/// An installed package, as far as the import check is concerned.
///
/// A package compiled from source resolves an import to a file, and its named exports are read
/// from that file. A byte-code HAR is the exception: its product is `ets/modules.abc` and nothing
/// under the package is compiled, so the import is addressed by the record name that abc carries.
enum Installed {
    /// Compiled from source: the entry file its named exports are read from.
    Source(PathBuf),
    /// Byte-code HAR: resolve through the declaration files beside the precompiled abc.
    ByteCode(ByteCodeHar),
}

/// A byte-code HAR as the import check sees it.
struct ByteCodeHar {
    /// The package directory, which is where the declaration files sit.
    dir: PathBuf,
    /// The name imports are keyed by — the reference's `byteCodeHarInfo` key.
    key: String,
    /// Declaration entry name without its suffix (`Index`): the record's last segment when the
    /// import names the package itself.
    entry: Option<String>,
}

/// One `[[package]]` of `hvolt.lock`.
#[derive(serde::Deserialize)]
struct LockEntry {
    name: String,
    #[allow(dead_code)]
    version: String,
    vendor: String,
}

/// The `hvolt.lock` a project writes beside its manifest.
#[derive(serde::Deserialize)]
struct LockFile {
    package: Vec<LockEntry>,
}

/// The project root a module belongs to: the nearest ancestor that holds `hvolt.lock`.
///
/// The walk is the same shape as node's upward `oh_modules` lookup, so a member build finds the
/// project's lock without being told where the root is.
fn lock_root(module_dir: &Path) -> Option<PathBuf> {
    let mut dir = Some(module_dir);
    while let Some(current) = dir {
        if current.join("hvolt.lock").is_file() {
            return Some(current.to_path_buf());
        }
        dir = current.parent();
    }
    None
}

/// The vendored packages of the project `module_dir` belongs to, keyed by package name.
///
/// `hvolt dep sync` flattens a registry package into `vendor/<scope>/<name>@<version>/` and records
/// that location in `hvolt.lock`; the lock is the only place the version lives, so a package is
/// found through it rather than by scanning the directory for a matching name.
fn vendored_packages(module_dir: &Path) -> HashMap<String, Installed> {
    let mut found = HashMap::new();
    let Some(root) = lock_root(module_dir) else {
        return found;
    };
    let Ok(text) = fs::read_to_string(root.join("hvolt.lock")) else {
        return found;
    };
    let Ok(lock) = toml::from_str::<LockFile>(&text) else {
        return found;
    };
    for entry in lock.package {
        let dir = root.join(&entry.vendor);
        if !dir.is_dir() {
            continue;
        }
        let key = entry
            .name
            .rsplit('/')
            .next()
            .unwrap_or(&entry.name)
            .to_string();
        let installed = if npm::is_byte_code_har(&dir) {
            Installed::ByteCode(ByteCodeHar {
                dir: dir.clone(),
                key: entry.name.clone(),
                entry: npm::declaration_entry(&dir),
            })
        } else {
            let entry_file = ["Index.ets", "index.ets", "Index.ts", "index.ts"]
                .iter()
                .map(|file| dir.join(file))
                .find(|path| path.is_file())
                .unwrap_or_else(|| dir.join("Index.ets"));
            Installed::Source(entry_file)
        };
        found.insert(key, installed);
    }
    found
}

/// The packages installed under `root/oh_modules`: name -> what an import of it resolves to.
///
/// A bare specifier that names one of them is resolved here rather than by the compiler, so that a
/// named import the package does not export is caught at build time
/// (`Module '"mylib"' has no exported member 'nope'.`, 1:18 of `fixtures/import-package-symbol`).
fn packages_under(root: &Path) -> HashMap<String, Installed> {
    let mut found = HashMap::new();
    let Ok(entries) = fs::read_dir(root.join("oh_modules")) else {
        // No ohpm store: the project may still be vendored, and `hvolt.lock` records that.
        return vendored_packages(root);
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // 判据在 `deps::npm`：合并侧判 `Kind::ByteCode` 用的是同一个函数，两处不能各判一套。
        if npm::is_byte_code_har(&dir) {
            // 产品是预编译 abc：包目录里没有可编译的源码，入口只能取随包的声明文件。
            found.insert(
                name.trim_start_matches('@').to_string(),
                Installed::ByteCode(ByteCodeHar {
                    dir: dir.clone(),
                    key: name.to_string(),
                    entry: npm::declaration_entry(&dir),
                }),
            );
            continue;
        }
        let name = name.trim_start_matches('@').to_string();
        // `oh-package.json5` names the entry; without one the usual file names are tried.
        let mut entry_file = None;
        if let Ok(text) = fs::read_to_string(dir.join("oh-package.json5")) {
            if let Some(main) = manifest_value(&text, "main") {
                let candidate = dir.join(&main);
                if candidate.is_file() {
                    entry_file = Some(candidate);
                }
            }
        }
        if entry_file.is_none() {
            for candidate in ["index.ets", "Index.ets", "index.ts", "Index.ts"] {
                let path = dir.join(candidate);
                if path.is_file() {
                    entry_file = Some(path);
                    break;
                }
            }
        }
        if let Some(entry_file) = entry_file {
            found.insert(name, Installed::Source(entry_file));
        }
    }
    // A vendored package wins over an ohpm copy of the same name: the lock is what records it.
    for (name, installed) in vendored_packages(root) {
        found.insert(name, installed);
    }
    found
}

/// The record name a byte-code HAR answers an import of `request` with.
///
/// Reference: `ark_utils.js::getOhmUrlByByteCodeHar` — a module request is keyed against the
/// byte-code HAR table (`projectConfig.byteCodeHarInfo`, keyed by the package's import name) and
/// the answer is `getNormalizedOhmUrlByAliasName(key, …)`, i.e.
/// `@normalized:…&<key>/<path>&<version>`; that url is what
/// `module_source_file.js::ModuleSourceFile.getOhmUrl` writes into the emitted source, and
/// `<key>/<path>` is the record the prebuilt abc is merged under.
///
/// `getAliasNameFromPackageMap` accepts the key itself and the key followed by slashes only
/// (`/^\/*$|^\\*$/`); both name the package entry, whose record is `<key>/<entryPath>` with
/// the suffix stripped (`removeSuffix`), `<entryPath>` being `pkgContextInfo[key].entryPath`.
/// Every other request under the key keeps its own tail (`n = key + toUnixPath(o).replace(key,
/// "")`), so `pkg/util` and `pkg/util.ets` are two different records: the tail is spelled as the
/// source spelled it.
fn byte_code_har_record(har: &ByteCodeHar, request: &str) -> String {
    let tail = request.strip_prefix(har.key.as_str()).unwrap_or("");
    if tail.chars().all(|c| c == '/' || c == '\\') {
        // 只写包名（或包名后跟斜杠）：记录名 = 包名 + 声明入口。没有声明入口的包仍按
        // `deps::npm::layout` 给 `Kind::ByteCode` 停的那个入口名（`Index`）命名。
        let entry = har
            .entry
            .clone()
            .or_else(|| npm::declaration_entry(&har.dir))
            .unwrap_or_else(|| "Index".to_string());
        return format!("{}/{}", har.key, entry);
    }
    format!("{}/{}", har.key, tail.trim_start_matches(['/', '\\']))
}

/// The declaration file that backs the record tail `path` inside a byte-code HAR package.
///
/// A byte-code HAR ships declarations, not sources, so the declaration file is the only
/// source-side witness of the record: `util` → `util.d.ets` / `util.d.ts`, `util.ets` →
/// `util.d.ets`, a directory-style `util` → `util/index.d.ets`. `None` means the record exists
/// only inside the prebuilt abc, which this check cannot read.
fn declaration_under(dir: &Path, path: &str) -> Option<PathBuf> {
    let stem = path
        .strip_suffix(".d.ets")
        .or_else(|| path.strip_suffix(".d.ts"))
        .or_else(|| path.strip_suffix(".ets"))
        .or_else(|| path.strip_suffix(".ts"))
        .unwrap_or(path);
    let base = dir.join(stem);
    let mut candidates = vec![
        PathBuf::from(format!("{}.d.ets", base.display())),
        PathBuf::from(format!("{}.d.ts", base.display())),
        base.join("index.d.ets"),
        base.join("index.d.ts"),
    ];
    if path.ends_with(".d.ets") || path.ends_with(".d.ts") {
        candidates.push(dir.join(path));
    }
    candidates.into_iter().find(|candidate| candidate.is_file())
}

/// The string value of `"<key>": "<value>"` in a JSON-with-comments manifest.
fn manifest_value(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let at = text.find(&needle)?;
    let after = &text[at + needle.len()..];
    let colon = after.find(':')?;
    let rest = after[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// The 1-based line and column of a bare identifier inside an import list.
fn locate_name(text: &str, name: &str) -> Option<(usize, usize)> {
    let at = text.find(name)?;
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map(|l| l.chars().count())
        .unwrap_or(0)
        + 1;
    Some((line, column))
}

/// 只有声明、没有实现的模块：`.d.ts` / `.d.ets`，且旁边没有同名实现
/// （`lib/types.d.ts` 没有 `lib/types.ets` / `lib/types.ts`）。
///
/// `resolve` 先按 `SOURCE_EXTS` 找实现、最后才落到声明，所以它返回一个 `.d.ts` 本身
/// 就说明实现不在；这里再核对一次，是为了一个显式写了 `.d.ts` 的说明符与「实现其实
/// 存在」的树不被误判（`fixtures/dts-return-type-mismatch` 只有声明，走的是同一条路）。
fn declaration_only(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let stem = name
        .strip_suffix(".d.ts")
        .or_else(|| name.strip_suffix(".d.ets"));
    let Some(stem) = stem else {
        return false;
    };
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    !SOURCE_EXTS
        .iter()
        .any(|ext| dir.join(format!("{stem}.{ext}")).is_file())
}

/// 模块名：`<source_root>/hvolt.toml` 的 `[module] name`。
///
/// 与 `scripts/oracle/emit-layout.py::read_modules` 同源（参考侧布局里的模块目录就用这个
/// 名字），没有清单时按缺省 `entry`，与那份脚本的 `cfg.get("name", "entry")` 一致。
fn module_name(source_root: &Path) -> String {
    fs::read_to_string(source_root.join("hvolt.toml"))
        .ok()
        .and_then(|text| toml_section_value(&text, "module", "name"))
        .unwrap_or_else(|| "entry".to_string())
}

/// `[<section>]` 表里 `key = "value"` 的字符串值（只认 hvolt 自己写的那种形态）。
fn toml_section_value(text: &str, section: &str, key: &str) -> Option<String> {
    let header = format!("[{section}]");
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == header;
            continue;
        }
        if !inside {
            continue;
        }
        let Some((name, rest)) = line.split_once('=') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }
        let value = rest.trim().strip_prefix('"')?;
        return value.find('"').map(|end| value[..end].to_string());
    }
    None
}

/// 参考侧布局里一个模块文件的路径，布局根折成 `<LAYOUT>`：
/// `<LAYOUT>/layout/<module>/src/main/ets/<rel>`。
///
/// 折叠规则在 `scripts/oracle/diagnostics.py`（两侧同一规则），`<LAYOUT>` 之后那段是确定的：
/// 布局由 `emit-layout.py` 写成 `<module>/src/main/ets/<相对路径>`。
fn layout_file(module: &str, source_root: &Path, path: &Path) -> String {
    format!(
        "<LAYOUT>/layout/{module}/{MODULE_SOURCE_ROOT}/{}",
        relative_to(source_root, path)
    )
}

/// 参考侧给 `.d.ts` 模块起的代理名：`hvigor_ignore_` + 布局里的绝对路径把 `/` 换成 `_`
/// （`ark_utils.js` 的 `printError` 打的就是这个名字），布局根同样折成 `<LAYOUT>`。
///
/// 参考日志实测：`hvigor_ignore__<…>_layout_entry_src_main_ets_lib_types.d.ts`
/// （`fixtures/dts-only-module`）。
fn layout_ignore_file(module: &str, source_root: &Path, path: &Path) -> String {
    let tail = format!(
        "{module}/{MODULE_SOURCE_ROOT}/{}",
        relative_to(source_root, path)
    );
    format!("hvigor_ignore__<LAYOUT>_layout_{}", tail.replace('/', "_"))
}

/// 掩码臂：本文件里**以值使用**的导入绑定名，`None` 表示这份源文件解析不了。
///
/// 参考侧只在「这个请求要有运行时 OhmUrl」时才解析失败：`import type` 和只出现在类型位置
/// 的名字擦除后没有任何运行时依赖（`fixtures/import-missing-module` 的 `Holder`）。所以
/// 判据不是「有没有 `import type`」，而是**引用位置**——`oxc_semantic` 的引用标志里 `Type`
/// 是类型上下文、`Value`（`Read|Write`）是运行时读取/写入：`helper()` 是值引用，
/// `const holder: Holder = …` 只有类型引用。
///
/// `.ets` 进 TS 解析器之前要先「扮成 TypeScript」，否则这份判据永远拿不到答案：`struct` →
/// `class` 的等长替换，加上把每个组件调用的子块改写成尾随回调
/// （`Column() { … }` → `Column(() => { … })`）——只做前一步时子块被读成两条语句，解析器直接
/// 报错。这一串与 `component_index::prepare` 同源，所以能在这里解析的源文件就是索引侧能解析的。
///
/// 双基座（X2 / task-247，与 `ets2aim::lower_file` 同形）：`syntax` 开（默认构建）不编这一臂，
/// 生产读法只有 [`value_bindings_typed`]；`syntax` 关（`--no-default-features --features usb`）
/// 编这一臂，它就是 run-hvolt 的 `mask` 身份臂（`nm = 0`）与 X2 对拍基线；`test` 构建两臂都编，
/// 供 `typed_parity_gate` 逐文件对拍。R4 删原语之前不要删这段代码。
#[cfg(any(not(feature = "syntax"), test))]
fn value_bindings_oxc(text: &str) -> Option<HashSet<String>> {
    let (masked, mut builders, _extends, _styles, locals) =
        crate::build::ets_compile::mask_builder_decorators_with_locals(text);
    builders.extend(crate::build::ets_assemble::struct_names(text));
    let prepared = crate::build::ets_compile::rewrite_builders_with_locals(
        &crate::build::ets_compile::preprocess(&masked),
        &builders,
        &locals,
    );
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &prepared, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return None;
    }
    let semantic = SemanticBuilder::new().build(&parsed.program).semantic;
    let mut out = HashSet::new();
    for statement in &parsed.program.body {
        let Statement::ImportDeclaration(declaration) = statement else {
            continue;
        };
        let Some(specifiers) = &declaration.specifiers else {
            continue;
        };
        for specifier in specifiers {
            let local = match specifier {
                ImportDeclarationSpecifier::ImportSpecifier(specifier) => &specifier.local,
                ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => &specifier.local,
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => &specifier.local,
            };
            let Some(symbol) = local.symbol_id.get() else {
                continue;
            };
            let used_as_value = semantic
                .scoping()
                .get_resolved_references(symbol)
                .any(|reference| reference.flags().is_value());
            if used_as_value {
                out.insert(local.name.to_string());
            }
        }
    }
    Some(out)
}

/// `value_bindings_oxc` 的 typed 臂（R3b-1）：同一个 per-binding 问题，问 typed 立面。
///
/// 对应关系（`VUN-TYPED-DESIGN` §3.1 第 1–5 步）：解析 = `SyntaxTree::parse`，`Err` 或有
/// 恢复错误时 `None`（与掩码臂 `parsed.panicked || !parsed.errors.is_empty()` 同答，调用者
/// 因此保留 `None ⇒ mentions_outside_imports` 的字面回落）；绑定枚举 + 值位置引用 =
/// `names::import_bindings_as_values`——每个值位置 span 用 `Symbols::resolve` 问「谁答掉了
/// 这个引用」，答到 `DeclKind::Import` 才算，shadow 规则与 `:654-657`
/// `get_resolved_references(symbol).any(|r| r.flags().is_value())` 同口径；`import type`
/// 绑定按 `SymbolFlags::TypeImport` 同答（`names.rs:129-192`）。
#[cfg(feature = "syntax")]
fn value_bindings_typed(text: &str) -> Option<HashSet<String>> {
    let tree = crate::syntax::ast::SyntaxTree::parse(text).ok()?;
    if !tree.errors().is_empty() {
        return None;
    }
    Some(crate::syntax::query::names::import_bindings_as_values(
        &tree,
    ))
}

/// 回答「这个 import 绑定是值读」的那一臂。
///
/// 双基座（X2 / task-247，与 `ets2aim::lower_file` 同形）：生产路由由构建决定——`syntax` 开
/// （默认构建）只编 `Typed`（`names.rs` 的 per-binding 查询），掩码臂 `Oxc` 不编进默认二进制；
/// `syntax` 关只编 `Oxc`（掩码链 + `oxc_semantic` per-symbol `is_value`，run-hvolt 的 `mask`
/// 身份臂 / X2 对拍基线）。两臂在逐文件集合与 `10311002` 发射集合上的等价由 `typed_parity_gate`
/// 钉住，所以 `test` 构建两臂都编。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueArm {
    /// 掩码 + `oxc_semantic`（`syntax` 关的对照臂 / 测试对拍臂）。
    #[cfg(any(not(feature = "syntax"), test))]
    Oxc,
    /// `names::import_bindings_as_values`（`syntax` 臂）。
    #[cfg(feature = "syntax")]
    Typed,
}

impl ValueArm {
    /// 这个构建读哪一臂。
    fn of_build() -> ValueArm {
        #[cfg(feature = "syntax")]
        {
            ValueArm::Typed
        }
        #[cfg(not(feature = "syntax"))]
        {
            ValueArm::Oxc
        }
    }

    /// 用这一臂回答一份源文件里的值导入绑定集。
    fn bindings(self, text: &str) -> Option<HashSet<String>> {
        match self {
            #[cfg(any(not(feature = "syntax"), test))]
            ValueArm::Oxc => value_bindings_oxc(text),
            #[cfg(feature = "syntax")]
            ValueArm::Typed => value_bindings_typed(text),
        }
    }
}

/// 解析不了时退到字面判据：`name` 在导入/再导出语句之外还出现过吗。
///
/// 方向是「宁可漏判」：漏掉一条诊断与今天一样（hvolt 不报这条码），而给一个只做类型用的
/// 绑定发明运行时依赖会把参考侧成功的 fixture 判红。
fn mentions_outside_imports(text: &str, name: &str) -> bool {
    let without_imports: Vec<&str> = text
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            let is_import = line.starts_with("import ");
            let is_reexport = line.starts_with("export ") && line.contains(" from ");
            !(is_import || is_reexport)
        })
        .collect();
    contains_word(&without_imports.join("\n"), name)
}

/// `name` 以完整标识符的身份出现过（`Helper` 不算 `helper`）。
fn contains_word(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let word_char = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut from = 0;
    while let Some(at) = text[from..].find(name) {
        let start = from + at;
        let end = start + name.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if !before.is_some_and(word_char) && !after.is_some_and(word_char) {
            return true;
        }
        from = end;
    }
    false
}

/// 一条要等 ArkTS 类型检查跑完才允许发布的诊断。
pub(crate) struct Deferred {
    /// 参考侧 console 上的那一行，形状是 `scripts/oracle/diagnostics.py` 读的那种。
    line: String,
    /// 让构建失败的那条说明。
    problem: String,
}

/// `check_report` 的结果：检查过的模块数，加上攒着等发布的诊断。
pub(crate) struct ImportReport {
    checked: usize,
    deferred: Vec<Deferred>,
}

impl ImportReport {
    /// 把这些诊断发布出去：先按参考侧的模板打印，再让构建失败。
    ///
    /// 没有待发布诊断时是空操作，返回检查过的模块数。
    pub(crate) fn publish(self) -> Result<usize, String> {
        if self.deferred.is_empty() {
            return Ok(self.checked);
        }
        for diagnostic in &self.deferred {
            eprintln!("{}", diagnostic.line);
        }
        let mut problems: Vec<&str> = self.deferred.iter().map(|d| d.problem.as_str()).collect();
        problems.sort();
        Err(format!(
            "import graph: {} import error(s)\n  {}",
            problems.len(),
            problems.join("\n  ")
        ))
    }
}

/// Checks every relative named import under `source_root` and publishes what it finds at once.
/// Returns the number of modules checked or a message naming each import that cannot resolve.
///
/// `pipeline` uses `check_report` instead: the `10311002` a value import of a declaration-only
/// module earns must reach the console only after the ArkTS type check has run.
///
/// Resolve-only: it never rewrites a specifier. The reference's rewrite pass is
/// `import_path_expand.js::expandAllImportPaths`, which rebuilds an import declaration from the
/// file each binding actually resolves to (`createImportDeclarationFromInfo`, keeping `isLazy`;
/// skipping relative specifiers, `@<sdkPrefix>.*`, `lib*.so`, the `exclude` list, unknown
/// dependencies and namespace/`isTypeOnly` imports). It is gated on an option hvolt has no way to
/// receive: `expandAllImportPaths` returns the identity visitor unless
/// `projectConfig.expandImportPath.enable` is true, and that field is filled by hvigor from
/// `build-profile.json5` `buildOption.arkOptions.expandImportPath`
/// (`hvigor-ohos-plugin/src/tasks/abstract/abstract-compile-node.js:
/// expandImportPath(){ … targetService.getBuildOption().arkOptions?.expandImportPath }`).
/// Of `build-profile.json5`'s `buildOption`, hvolt's importer carries only
/// `externalNativeOptions` (`src/project/import.rs`: `/buildOption/externalNativeOptions`), and
/// `expandImportPath` occurs nowhere under `src/` (measured: zero hits). So nothing here can
/// enable the pass, it stays the identity, and a project that sets the option keeps the
/// specifiers it wrote — this is the one gap in the pair "rewritten or not", not a rewrite hvolt
/// performs differently.
pub(crate) fn check(source_root: &Path) -> Result<usize, String> {
    check_report(source_root)?.publish()
}

/// 判据本身，连同「要等 ArkTS 类型检查跑完才允许发布」的诊断。
///
/// 参考侧的两个阶段有先后：类型检查跑在 OhmUrl 解析之前。
///
/// * `fixtures/dts-return-type-mismatch` 有一条类型错误，参考侧就停在那里：日志里只有
///   `Type 'string' is not assignable to type 'number'.`，既没有 `10311002`，也没有产出页面；
/// * `fixtures/dts-only-module` 没有类型错误，同一份 `.d.ts` 的值导入就在 bundler 阶段
///   拿到 `10311002`。
///
/// 判据（`declaration_only` / `value_bindings`）属于 import 图，留在这个文件；发布时机属于
/// pipeline —— 类型检查在 `ets_assemble::assemble_packages` 里跑，所以这里只把诊断算出来，
/// 由 `native_build` 在那一步之后才交给 `ImportReport::publish`。
pub(crate) fn check_report(source_root: &Path) -> Result<ImportReport, String> {
    check_report_arm(source_root, ValueArm::of_build())
}

/// `check_report` 的两臂入口：`arm` 决定值导入判据由哪一臂回答。
///
/// 生产只从 `check_report` 进来（`arm = ValueArm::of_build()`，`syntax` 开时恒为 `Typed`，
/// 掩码臂不编进生产构建）；`typed_parity_gate` 在 `test` 构建里用同一份判据分别跑两臂，
/// 比较 `10311002` 的发射集合。
fn check_report_arm(source_root: &Path, arm: ValueArm) -> Result<ImportReport, String> {
    let mut files = Vec::new();
    collect(source_root, &mut files);
    if files.is_empty() {
        // A project with no sources is not this check's business; let the compiler speak.
        return Ok(ImportReport {
            checked: 0,
            deferred: Vec::new(),
        });
    }

    let mut declared: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    for path in &files {
        let text =
            fs::read_to_string(path).map_err(|e| format!("read {}: {}", path.display(), e))?;
        declared.insert(path.clone(), exports_of(&text));
    }

    let packages = packages_under(source_root);
    // `export * from './x'`：转发文件自己不写名字，把目标文件的导出并进来
    // （`fixtures/export-star-ets` 里 `barrel.ets` 只写 `export * from './utils'`）。
    let mut stars: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for (path, names) in &declared {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        let targets = star_export_targets(&text);
        if !targets.is_empty() {
            stars.insert(path.clone(), targets);
        }
        let _ = names;
    }
    for _ in 0..8 {
        let mut changed = false;
        for (path, targets) in &stars {
            let mut added: Vec<String> = Vec::new();
            for specifier in targets {
                let Some(target) = resolve(path, specifier) else {
                    continue;
                };
                if let Some(names) = declared.get(&target) {
                    added.extend(names.iter().cloned());
                }
            }
            if let Some(own) = declared.get_mut(path) {
                for name in added {
                    if own.insert(name) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // 参考侧的裁决是 `COMPILE RESULT:FAIL {ERROR:n}`：报过一条 ERROR 就不产出树
    // （`fixtures/import-package-symbol` 等 5 个 golden 只有 `diagnostics.txt`）。所以下面
    // 每打一条 ERROR 都必须记一笔——只打印不记，构建会带着错诊断成功，门禁也看不见，
    // 因为 `expect-build-failure` 跳过产物比对、没有 `golden.ts` 不判 AST。
    let mut problems: Vec<String> = Vec::new();
    // 只在这里算出来、由调用者在类型检查之后发布的那几条（见 `ImportReport`）。
    let mut deferred: Vec<Deferred> = Vec::new();
    for path in &files {
        let text =
            fs::read_to_string(path).map_err(|e| format!("read {}: {}", path.display(), e))?;
        // 默认导入 / 默认再导出指向没有 `export default` 的模块
        // （`fixtures/import-default-missing`）：`imports_of` 只收集具名成员，默认导入要单独扫。
        for (line_number, line_text) in text.lines().enumerate() {
            let trimmed = line_text.trim_start();
            let file = format!("ets/{}", relative_to(source_root, path));
            if let Some(rest) = trimmed.strip_prefix("import ") {
                if rest.contains('{') {
                    continue;
                }
                if rest.starts_with("* as ") {
                    // 通配导入在 `.ts` 里指向 `.ets` 是 `arkts-no-ts-import-ets`
                    // （`fixtures/ts-namespace-import` 的 1:25）。
                    if let Some(from_at) = rest.find(" from ") {
                        let raw = rest[from_at + " from ".len()..].trim();
                        let specifier = raw
                            .trim_matches(|c| c == '"' || c == '\'' || c == ';')
                            .to_string();
                        let into_ets = path.extension().and_then(|e| e.to_str()) == Some("ts")
                            && (specifier.ends_with(".ets")
                                || path
                                    .parent()
                                    .map(|dir| dir.join(format!("{specifier}.ets")).exists())
                                    .unwrap_or(false));
                        if into_ets {
                            if let Some(offset) = line_text.find(raw.trim_matches(';')) {
                                eprintln!(
                                    "ERROR 10605999 {file}:{}:{} Importing ArkTS files in JS and TS files is forbidden.",
                                    line_number + 1,
                                    offset + 1
                                );
                            }
                            problems.push(format!(
                                "{}: a .ts file imports the ArkTS module '{specifier}'",
                                path.display()
                            ));
                        }
                    }
                    continue;
                }
                let Some(from_at) = rest.find(" from ") else {
                    continue;
                };
                let binding = rest[..from_at].trim();
                if binding.is_empty() {
                    continue;
                }
                let specifier = rest[from_at + " from ".len()..]
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'' || c == ';')
                    .to_string();
                let Some(target) = resolve(path, &specifier) else {
                    continue;
                };
                let target_text = fs::read_to_string(&target).unwrap_or_default();
                if target_text.contains("export default") {
                    continue;
                }
                if let Some((line, column)) = locate_name(&text, binding) {
                    eprintln!(
                        "ERROR 10505001 {file}:{line}:{column} Module '\"{}\"' has no default export.",
                        target.display()
                    );
                }
                problems.push(format!(
                    "{}: '{}' has no default export",
                    path.display(),
                    specifier
                ));
            }
            if let Some(rest) = trimmed.strip_prefix("export {") {
                let Some(close) = rest.find('}') else {
                    continue;
                };
                let members = &rest[..close];
                if !members.split(',').any(|item| item.trim() == "default") {
                    continue;
                }
                let Some(from_at) = rest.find("from ") else {
                    continue;
                };
                let specifier = rest[from_at + "from ".len()..]
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'' || c == ';')
                    .to_string();
                let Some(target) = resolve(path, &specifier) else {
                    continue;
                };
                let target_text = fs::read_to_string(&target).unwrap_or_default();
                if target_text.contains("export default") {
                    continue;
                }
                if let Some((line, column)) = locate_name(&text, "default") {
                    eprintln!(
                        "ERROR 10505001 {file}:{line}:{column} Module '\"{specifier}\"' has no exported member 'default'."
                    );
                }
                problems.push(format!(
                    "{}: 'default' is not exported by '{specifier}'",
                    path.display()
                ));
            }
        }
        // `import { default as X } from "…"`：目标模块没有 default 导出时参考侧报
        // `Module '"…"' has no exported member 'default'.`，锚在 `default`
        // （`fixtures/import-default-as` 的 2:10）。
        for line_text in text.lines() {
            let Some(rest) = line_text.trim_start().strip_prefix("import {") else {
                continue;
            };
            let Some(close) = rest.find('}') else {
                continue;
            };
            if !rest[..close]
                .split(',')
                .any(|item| item.trim().starts_with("default as "))
            {
                continue;
            }
            let Some(from_at) = line_text.find("from ") else {
                continue;
            };
            let specifier = line_text[from_at + "from ".len()..]
                .trim()
                .trim_matches(|c| c == '"' || c == '\'' || c == ';')
                .to_string();
            let Some(target) = resolve(path, &specifier) else {
                continue;
            };
            let target_text = fs::read_to_string(&target).unwrap_or_default();
            if target_text.contains("export default") {
                continue;
            }
            if let Some((line, column)) = locate_name(&text, "default") {
                let file = format!("ets/{}", relative_to(source_root, path));
                eprintln!(
                    "ERROR 10505001 {file}:{line}:{column} Module '\"{specifier}\"' has no exported member 'default'."
                );
            }
            problems.push(format!(
                "{}: 'default' is not exported by '{specifier}'",
                path.display()
            ));
        }
        // 「哪些绑定是值导入」只在真碰上「只有声明的模块」时才需要：这里先留个坑，
        // 由下面那条分支按需填——每份源文件最多按语义解析一次。
        let mut value_bindings_of_file: Option<Option<HashSet<String>>> = None;
        for (names, specifier, type_only_statement) in imports_of(&text) {
            if let Some(rest) = specifier.strip_prefix("@bundle:") {
                // `@bundle:<bundle>/<module>/<path>`: an absolute ohm-url into this project.
                // The reference resolves it against the module's source root and reports
                // `Cannot find module '…' or its corresponding type declarations.` when nothing
                // is there (`fixtures/ohmurl-import`, 1:24).
                if resolve_ohm_url(source_root, rest).is_none() {
                    if let Some((line, column)) = locate_specifier(&text, &specifier) {
                        let file = format!("ets/{}", relative_to(source_root, path));
                        eprintln!(
                            "ERROR 10505001 {file}:{line}:{column} Cannot find module '{specifier}' or its corresponding type declarations."
                        );
                    }
                    problems.push(format!("{}: cannot resolve '{specifier}'", path.display()));
                }
                continue;
            }
            if !specifier.starts_with('.') {
                // A package installed under `oh_modules` is resolved here: its named exports are
                // known from the entry file.
                let package = specifier.split('/').next().unwrap_or(&specifier);
                let package = package.trim_start_matches('@');
                // A bare specifier that no installed package answers: the reference reports it the
                // same way it reports a missing relative module (`fixtures/import-file-dependency`:
                // `file:` in `oh-package.json5` installs nothing, so `Cannot find module 'lib'`).
                // `@`-scoped names are the SDK's own (kit/system/hms) and stay with the compiler.
                // A member of the same project (`shared/` next to the importing module's `src/`)
                // is reached through the module manifest, not through `oh_modules`
                // (`fixtures/hsp-member-import`).
                let sibling_member = source_root
                    .parent()
                    .map(|project| project.join(package).is_dir())
                    .unwrap_or(false);
                if !packages.contains_key(package) && !sibling_member && !specifier.starts_with('@')
                {
                    if let Some((line, column)) = locate_specifier(&text, &specifier) {
                        let file = format!("ets/{}", relative_to(source_root, path));
                        eprintln!(
                            "ERROR 10505001 {file}:{line}:{column} Cannot find module '{specifier}' or its corresponding type declarations."
                        );
                    }
                    continue;
                }
                if let Some(installed) = packages.get(package) {
                    // The package directory is not walked as part of the module's own sources, so
                    // its importable surface is read here when the collected set has no record of
                    // it. 源码包看入口文件；byte-code HAR 看预编译 abc 的记录名所指的声明文件
                    // ——它的包目录里没有源码路径可找。
                    let surface = match installed {
                        Installed::Source(entry) => Some(entry.clone()),
                        Installed::ByteCode(har) => {
                            let record = byte_code_har_record(har, &specifier);
                            let tail = record
                                .strip_prefix(har.key.as_str())
                                .unwrap_or(&record)
                                .trim_start_matches('/');
                            declaration_under(&har.dir, tail)
                        }
                    };
                    let Some(surface) = surface else {
                        // 记录只存在于随包发的预编译 abc 里：源码侧没有声明可读，这条 import
                        // 在这里判不了（合并时 es2abc 认记录，缺了它报 cannot find record）。
                        continue;
                    };
                    let exported = declared.get(&surface).cloned().unwrap_or_else(|| {
                        fs::read_to_string(&surface)
                            .map(|text| exports_of(&text))
                            .unwrap_or_default()
                    });
                    for name in &names {
                        if !exported.contains(name) {
                            if let Some((line, column)) = locate_name(&text, name) {
                                let file = format!("ets/{}", relative_to(source_root, path));
                                eprintln!(
                                    "ERROR 10505001 {file}:{line}:{column} Module '\"{specifier}\"' has no exported member '{name}'."
                                );
                            }
                            problems.push(format!(
                                "{}: '{}' is not exported by '{specifier}'",
                                path.display(),
                                name
                            ));
                        }
                    }
                }
                continue; // Kit and SDK packages are resolved by the compiler, not here.
            }
            if let Some(target) = resolve(path, &specifier) {
                // `arkts-no-ts-import-ets`：A `.ts` file may not pull in a `.ets` one: `Importing ArkTS files in JS and TS
                // files is forbidden.` (10605999, at the specifier — 1:15 of
                // `fixtures/import-ts-to-ets`).
                let into_ets = path.extension().and_then(|e| e.to_str()) == Some("ts")
                    && target.extension().and_then(|e| e.to_str()) == Some("ets");
                if into_ets {
                    if let Some((line, column)) = locate_specifier(&text, &specifier) {
                        let file = format!("ets/{}", relative_to(source_root, path));
                        eprintln!(
                            "ERROR 10605999 {file}:{line}:{column} Importing ArkTS files in JS and TS files is forbidden."
                        );
                    }
                    problems.push(format!(
                        "{}: a .ts file imports the ArkTS module '{specifier}'",
                        path.display()
                    ));
                }
                // 参考侧只给**有运行时依赖的导入**解析运行时 OhmUrl（`ark_utils.js::getPkgInfo`）：
                // 请求落到「只有声明、没有实现」的模块（`.d.ts` / `.d.ets`）时拿不到 OhmUrl，于是
                // 报 `10311002` 并停构建（`fixtures/dts-only-module`：参考侧
                // `COMPILE RESULT:FAIL {ERROR:2}`；hvolt 过去给它发了一个机器无关的 normalized url
                // 并成功打包，设备侧那时只会说 "Cannot execute ark file"）。`import type` 与只出现在
                // 类型位置的绑定擦除后没有运行时依赖，不受这条规则约束
                // （`fixtures/import-missing-module` 的 `Holder` 是 interface，必须仍然成功）。
                //
                // 消息正文照参考侧的模板（`ark_utils.js` 三处 `printError` 同一句），布局根折成
                // `<LAYOUT>`：参考侧把 `.d.ts` 包成 `hvigor_ignore__<布局绝对路径>` 的伪 ts 再回头
                // 解析，两个 token 都是绝对路径派生的，不折就跨机不可比。
                if declaration_only(&target) && !type_only_statement {
                    let semantic =
                        value_bindings_of_file.get_or_insert_with(|| arm.bindings(&text));
                    let values: Vec<&str> = names
                        .iter()
                        .map(String::as_str)
                        .filter(|name| match semantic {
                            Some(set) => set.contains(*name),
                            None => mentions_outside_imports(&text, name),
                        })
                        .collect();
                    if !values.is_empty() {
                        let module = module_name(source_root);
                        let importer = layout_file(&module, source_root, path);
                        let request = layout_ignore_file(&module, source_root, &target);
                        // 这里只攒不发布：类型检查跑在 OhmUrl 解析之前，一条类型错误会让
                        // 参考侧根本走不到这一步（见 `check_report` 的说明）。
                        deferred.push(Deferred {
                            line: format!(
                                "ERROR 10311002 -:-:- Failed to resolve OhmUrl. Failed to get a resolved OhmUrl for \"{request}\" imported by \"{importer}\"."
                            ),
                            problem: format!(
                                "{}: value import '{}' resolves to the declaration-only module '{}' imported by '{}'",
                                path.display(),
                                values.join(", "),
                                request,
                                importer
                            ),
                        });
                    }
                }
            }
            let Some(target) = resolve(path, &specifier) else {
                // The reference reports this as a type-level diagnostic against the specifier
                // (`Cannot find module '../utils/types' or its corresponding type declarations.`,
                // 1:24 of `fixtures/import-missing-module`), so the console line is printed here
                // too, in the shape `scripts/oracle/diagnostics.py` reads.
                //
                // A side-effect import (`import './x';`) gets no such line: the reference fails
                // the bundle with its own message and reports no ArkTS diagnostic
                // (`fixtures/import-unresolved-rollup`).
                if !names.is_empty() {
                    if let Some((line, column)) = locate_specifier(&text, &specifier) {
                        let file = format!("ets/{}", relative_to(source_root, path));
                        eprintln!(
                            "ERROR 10505001 {file}:{line}:{column} Cannot find module '{specifier}' or its corresponding type declarations."
                        );
                    }
                }
                problems.push(format!("{}: cannot resolve '{specifier}'", path.display()));
                continue;
            };
            let exported = declared.get(&target);
            for name in &names {
                let ok = exported.map(|set| set.contains(name)).unwrap_or(false);
                if !ok {
                    problems.push(format!(
                        "{}: '{name}' is not exported by '{}'",
                        path.display(),
                        target.display()
                    ));
                }
            }
        }
    }

    if problems.is_empty() {
        return Ok(ImportReport {
            checked: files.len(),
            deferred,
        });
    }
    // 有 import 图自己的错误时不等类型检查：参考侧在这类输入上打包前就失败、不产出任何
    // 产物（`fixtures/import-unresolved-rollup`），而攒着的 `10311002` 属于更晚的阶段，
    // 构建停在这里也就不会走到它。
    problems.sort();
    Err(format!(
        "import graph: {} import error(s)\n  {}",
        problems.len(),
        problems.join("\n  ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_declarations_and_lists() {
        let text = "export function a() {}\nexport const b = 1;\nexport type C = string;\n\
                    export interface D {}\nexport { e, f as g };\n";
        let names = exports_of(text);
        for want in ["a", "b", "C", "D", "e", "g"] {
            assert!(names.contains(want), "missing {want} in {names:?}");
        }
        assert!(
            !names.contains("f"),
            "an aliased name is exported under its alias"
        );
    }

    #[test]
    fn reads_named_imports() {
        let text = "import { a, b as c } from './x';\nimport type { D } from '../y.ts';\n";
        let found = imports_of(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(found[0].1, "./x");
        assert!(!found[0].2, "a value import is not `import type`");
        assert_eq!(found[1].0, vec!["D".to_string()]);
        assert_eq!(found[1].1, "../y.ts");
        assert!(found[1].2, "`import type` is marked");
    }
    /// A specifier whose last segment already contains a dot names the appended file:
    /// `./Registry.generated` is `Registry.generated.ets`. Substituting the extension instead
    /// looked for `Registry.ets` and reported an existing file as unresolved.
    #[test]
    fn resolves_a_specifier_with_a_dot_by_appending() {
        let root = std::env::temp_dir().join(format!("hvolt-imports-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create root");
        fs::write(
            root.join("Registry.generated.ets"),
            "export function registerAll(): void {}\n",
        )
        .expect("write generated");
        fs::write(
            root.join("Main.ets"),
            "import { registerAll } from './Registry.generated';\n",
        )
        .expect("write main");

        let checked = check(&root).expect("dotted specifier must resolve");
        assert_eq!(checked, 2);
        let _ = fs::remove_dir_all(&root);
    }

    /// 记录名对齐参考侧（`getOhmUrlByByteCodeHar` → `getAliasNameFromPackageMap` →
    /// `getNormalizedOhmUrlByAliasName`）：包名与包名加斜杠都落到声明入口，其余请求保留自己
    /// 那截、连后缀都不动。
    #[test]
    fn byte_code_har_records_follow_the_reference() {
        let har = ByteCodeHar {
            dir: PathBuf::from("/extract/prebuilt"),
            key: "prebuilt".into(),
            entry: Some("Index".into()),
        };
        assert_eq!(byte_code_har_record(&har, "prebuilt"), "prebuilt/Index");
        assert_eq!(byte_code_har_record(&har, "prebuilt/"), "prebuilt/Index");
        assert_eq!(byte_code_har_record(&har, "prebuilt///"), "prebuilt/Index");
        assert_eq!(byte_code_har_record(&har, "prebuilt/util"), "prebuilt/util");
        assert_eq!(
            byte_code_har_record(&har, "prebuilt/util.ets"),
            "prebuilt/util.ets"
        );
    }

    /// byte-code HAR 的包目录里没有 `Index.ets`，入口只能从随包的声明文件读：import 检查不能
    /// 按源码路径找，否则对这个包报 `Cannot find module 'prebuilt'`。
    #[test]
    fn a_byte_code_har_resolves_through_its_declarations() {
        let root = std::env::temp_dir().join(format!("hvolt-imports-bchar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let package = root.join("oh_modules").join("prebuilt");
        fs::create_dir_all(package.join("ets")).expect("create package");
        fs::write(package.join("ets").join("modules.abc"), b"abc").expect("write abc");
        fs::write(
            package.join("Index.d.ets"),
            "export declare function helper(): string;\nexport declare const VERSION: string;\n",
        )
        .expect("write declarations");
        fs::write(
            root.join("Main.ets"),
            "import { helper, VERSION } from 'prebuilt';\n",
        )
        .expect("write main");

        let checked = check(&root).expect("byte-code HAR 的 import 必须解析");
        // `Index.d.ets` 也是被收集的源文件（扩展名是 `ets`），所以两个。
        assert_eq!(checked, 2);
        let _ = fs::remove_dir_all(&root);
    }

    /// 没有声明文件的 byte-code HAR：记录只在 abc 里，源码侧无据可判，检查必须放行而不是报
    /// `Cannot find module`。
    #[test]
    fn a_byte_code_har_without_declarations_is_still_resolvable() {
        let root =
            std::env::temp_dir().join(format!("hvolt-imports-bchar-{}-0", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let package = root.join("oh_modules").join("opaque");
        fs::create_dir_all(package.join("ets")).expect("create package");
        fs::write(package.join("ets").join("modules.abc"), b"abc").expect("write abc");
        fs::write(
            root.join("Main.ets"),
            "import { anything } from 'opaque';\n",
        )
        .expect("write main");

        let checked = check(&root).expect("预编译 abc 里的记录不能判成未解析");
        assert_eq!(checked, 1);
        let _ = fs::remove_dir_all(&root);
    }

    /// 具名导入在包里找不到：参考侧报 `ERROR 10505001 … has no exported member 'nope'.` 并停
    /// 构建（`COMPILE RESULT:FAIL`，golden 只有 `diagnostics.txt`）。只打印不返回 Err，构建
    /// 就会带着错诊断成功、产出完整产物（`fixtures/import-package-symbol`）。
    #[test]
    fn a_package_member_the_package_does_not_export_fails_the_check() {
        let root =
            std::env::temp_dir().join(format!("hvolt-imports-symbol-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let package = root.join("oh_modules").join("mylib");
        fs::create_dir_all(&package).expect("create package");
        fs::write(
            package.join("index.ets"),
            "export function helper(): string { return \"\"; }\n",
        )
        .expect("write entry");
        fs::write(
            root.join("Main.ets"),
            "import { helper, nope } from 'mylib';\n",
        )
        .expect("write main");

        let problem = check(&root).expect_err("包里没有的导出必须让构建失败");
        assert!(
            problem.contains("'nope' is not exported by 'mylib'"),
            "{problem}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `.ts` 里 `import { … } from './x.ets'`：参考侧报 `10605999 Importing ArkTS files in JS
    /// and TS files is forbidden.` 并停构建（`fixtures/ts-import-ets`）。
    #[test]
    fn a_ts_file_importing_an_ets_module_fails_the_check() {
        let root = std::env::temp_dir().join(format!("hvolt-imports-tsets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create root");
        fs::write(
            root.join("helper.ets"),
            "export function helper(): string { return \"\"; }\n",
        )
        .expect("write helper");
        fs::write(
            root.join("wrapper.ts"),
            "import { helper } from './helper.ets';\n",
        )
        .expect("write wrapper");

        let problem = check(&root).expect_err(".ts 指向 .ets 必须让构建失败");
        assert!(
            problem.contains("a .ts file imports the ArkTS module './helper.ets'"),
            "{problem}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `export { default } from './x'` 而 `./x` 没有默认导出：参考侧报 `Module '"…"' has no
    /// exported member 'default'.` 并停构建（`fixtures/arkts-default-reexport-missing`）。
    #[test]
    fn a_default_reexport_without_a_default_fails_the_check() {
        let root =
            std::env::temp_dir().join(format!("hvolt-imports-reexport-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create root");
        fs::write(
            root.join("helper.ets"),
            "export function helper(): string { return \"\"; }\n",
        )
        .expect("write helper");
        fs::write(
            root.join("barrel.ets"),
            "export { default } from './helper';\n",
        )
        .expect("write barrel");

        let problem = check(&root).expect_err("没有 default 的再导出必须让构建失败");
        assert!(
            problem.contains("'default' is not exported by './helper'"),
            "{problem}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 值导入解析到只带声明的模块：参考侧报 `10311002` 并停构建
    /// （`fixtures/dts-only-module`，`COMPILE RESULT:FAIL {ERROR:2}`）。消息正文照参考侧模板，
    /// 布局根折成 `<LAYOUT>`（折叠规则见 `scripts/oracle/diagnostics.py`），`<LAYOUT>` 之后那段
    /// 是确定的：`<module>/src/main/ets/<相对路径>`。
    #[test]
    fn a_value_import_of_a_declaration_only_module_fails_the_check() {
        let root = std::env::temp_dir().join(format!("hvolt-imports-dts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("pages")).expect("create pages");
        fs::create_dir_all(root.join("lib")).expect("create lib");
        fs::write(root.join("hvolt.toml"), "[module]\nname = \"entry\"\n").expect("write manifest");
        fs::write(
            root.join("lib").join("types.d.ts"),
            "export declare function helper(): string;\n",
        )
        .expect("write declaration");
        fs::write(
            root.join("pages").join("Index.ets"),
            "import { helper } from '../lib/types';\n\n@Entry\n@Component\nstruct Probe {\n  build() {\n    Column() {\n      Text(helper())\n    }\n  }\n}\n",
        )
        .expect("write page");

        let report = check_report(&root).expect("判据本身不失败：诊断等类型检查之后才发布");
        assert_eq!(report.deferred.len(), 1, "值导入 .d.ts 模块要攒下一条诊断");
        let problem = report
            .publish()
            .expect_err("值导入 .d.ts 模块必须让构建失败");
        assert!(
            problem.contains("hvigor_ignore__<LAYOUT>_layout_entry_src_main_ets_lib_types.d.ts"),
            "{problem}"
        );
        assert!(
            problem.contains("<LAYOUT>/layout/entry/src/main/ets/pages/Index.ets"),
            "{problem}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 对照组：纯类型导入不受这条规则约束。`fixtures/import-missing-module` 的 `Holder` 是
    /// interface、只做类型用，擦除后没有运行时依赖，参考侧也不报 `10311002`。
    #[test]
    fn a_type_only_import_of_a_declaration_only_module_still_passes() {
        let root =
            std::env::temp_dir().join(format!("hvolt-imports-dtstype-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("pages")).expect("create pages");
        fs::create_dir_all(root.join("utils")).expect("create utils");
        fs::write(
            root.join("utils").join("types.d.ts"),
            "export interface Holder {\n  count: number;\n}\n",
        )
        .expect("write declaration");
        // 名字出现在类型位置：`holder` 的类型注解，不是值引用。
        fs::write(
            root.join("pages").join("Index.ets"),
            "import { Holder } from '../utils/types';\n\nconst holder: Holder | null = null;\n\n@Entry\n@Component\nstruct Probe {\n  build() {\n    Column() {\n      Text(`${holder === null}`)\n    }\n  }\n}\n",
        )
        .expect("write page");

        let report = check_report(&root).expect("只做类型用的导入不能判成运行时依赖");
        assert_eq!(report.checked, 2);
        assert!(report.deferred.is_empty(), "纯类型导入没有可发布的诊断");
        report.publish().expect("纯类型导入必须成功");
        let _ = fs::remove_dir_all(&root);
    }

    /// 声明旁边有实现时不是「只有声明的模块」：判据看的是模块，不是文件后缀。
    #[test]
    fn a_declaration_beside_its_implementation_is_not_declaration_only() {
        let root =
            std::env::temp_dir().join(format!("hvolt-imports-dtsimpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("pages")).expect("create pages");
        fs::create_dir_all(root.join("lib")).expect("create lib");
        fs::write(
            root.join("lib").join("types.d.ts"),
            "export declare function helper(): string;\n",
        )
        .expect("write declaration");
        fs::write(
            root.join("lib").join("types.ts"),
            "export function helper(): string {\n  return \"x\";\n}\n",
        )
        .expect("write implementation");
        fs::write(
            root.join("pages").join("Index.ets"),
            "import { helper } from '../lib/types';\n\n@Entry\n@Component\nstruct Probe {\n  build() {\n    Column() {\n      Text(helper())\n    }\n  }\n}\n",
        )
        .expect("write page");

        let report = check_report(&root).expect("有声明的实现照旧解析");
        assert_eq!(report.checked, 3);
        assert!(report.deferred.is_empty(), "有实现时不是只有声明的模块");
        report.publish().expect("有声明的实现照旧成功");
        let _ = fs::remove_dir_all(&root);
    }
}

/// R3b-1 的两臂对拍门禁（只在 `syntax` 构建编译）：掩码 + `oxc_semantic` 臂
/// （`ValueArm::Oxc`）与 typed 臂（`ValueArm::Typed`）问同一个问题。
///
/// 判据（`VUN-TYPED-DESIGN` §4.1 R3b-1）：
///
/// 1. **逐文件集合相同**：`fixtures/**/*.ets` 与 `fixtures/**/*.ts` 上
///    `value_bindings_oxc` 与 `value_bindings_typed` 的整集合逐文件相同；
/// 2. **`10311002` 发射集合相同**：每个 fixture 的 `project/src` 上分别跑
///    `check_report_arm(.., Oxc)` 与 `check_report_arm(.., Typed)`，比 `deferred` 行
///    （全部是 `10311002`）的集合；`Err` 情形也比错误正文（两臂的 import 图问题相同）。
///
/// `IMPORTS_ORACLE_DUMP=<path>` 写完整报告；`IMPORTS_ORACLE_ONLY=<substr>` 单文件跑。
#[cfg(all(test, feature = "syntax"))]
mod typed_parity_gate {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn fixtures_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
    }

    /// Every `.<extension>` file under `fixtures/`, walked exactly as
    /// `ets_component.rs:3844` / `names.rs:803` walk it: `symlink_metadata`, so a
    /// fixture's self-referential `project` link does not recurse.
    fn corpus(extension: &str) -> Vec<PathBuf> {
        fn walk(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.is_dir() {
                    walk(&path, extension, out);
                } else if metadata.is_file()
                    && path.extension().and_then(|found| found.to_str()) == Some(extension)
                {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk(&fixtures_root(), extension, &mut out);
        out.sort();
        out
    }

    /// The fixture source roots (`fixtures/<name>/project/src`), sorted.
    fn fixture_roots() -> Vec<PathBuf> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(fixtures_root()) else {
            return out;
        };
        for entry in entries.flatten() {
            let src = entry.path().join("project").join("src");
            if src.is_dir() {
                out.push(src);
            }
        }
        out.sort();
        out
    }

    #[test]
    fn the_typed_arm_answers_the_masked_arm() {
        let only = std::env::var("IMPORTS_ORACLE_ONLY").ok();
        let mut report = String::new();
        let mut failures: Vec<String> = Vec::new();

        // Group 1: the whole `value_bindings` set, file by file, on both corpora.
        for extension in ["ets", "ts"] {
            let mut files = 0usize;
            let mut unreadable = 0usize;
            let mut compared = 0usize;
            let mut differing = 0usize;
            let mut both_refused = 0usize;
            let mut typed_only_refusal = 0usize;
            let mut oxc_only_refusal = 0usize;
            for path in corpus(extension) {
                if let Some(only) = &only {
                    if !path.to_string_lossy().contains(only.as_str()) {
                        continue;
                    }
                }
                files += 1;
                let Ok(text) = fs::read_to_string(&path) else {
                    unreadable += 1;
                    continue;
                };
                match (value_bindings_oxc(&text), value_bindings_typed(&text)) {
                    (Some(oxc), Some(typed)) => {
                        compared += 1;
                        if oxc != typed {
                            differing += 1;
                            let mut typed_only: Vec<&String> =
                                typed.iter().filter(|name| !oxc.contains(*name)).collect();
                            let mut oxc_only: Vec<&String> =
                                oxc.iter().filter(|name| !typed.contains(*name)).collect();
                            typed_only.sort();
                            oxc_only.sort();
                            failures.push(format!(
                                "file-set {}: typed-only={typed_only:?} oxc-only={oxc_only:?}",
                                path.display()
                            ));
                        }
                    }
                    (None, None) => both_refused += 1,
                    (Some(_), None) => {
                        typed_only_refusal += 1;
                        failures.push(format!("typed-refusal {}", path.display()));
                    }
                    (None, Some(_)) => {
                        oxc_only_refusal += 1;
                        report.push_str(&format!("oxc-only-refusal {}\n", path.display()));
                    }
                }
            }
            report.push_str(&format!(
                "[{extension}] files={files} compared={compared} unreadable={unreadable} \
                 both-refused={both_refused} typed-only-refusal={typed_only_refusal} \
                 oxc-only-refusal={oxc_only_refusal} differing-files={differing}\n"
            ));
        }

        // Group 2: the `10311002` emission set, fixture by fixture.
        let mut fixtures = 0usize;
        let mut ok_compared = 0usize;
        let mut err_compared = 0usize;
        let mut deferred_lines = 0usize;
        let mut differing = 0usize;
        for root in fixture_roots() {
            if let Some(only) = &only {
                if !root.to_string_lossy().contains(only.as_str()) {
                    continue;
                }
            }
            fixtures += 1;
            let oxc = check_report_arm(&root, ValueArm::Oxc);
            let typed = check_report_arm(&root, ValueArm::Typed);
            match (oxc, typed) {
                (Ok(a), Ok(b)) => {
                    ok_compared += 1;
                    let mut left: Vec<&str> =
                        a.deferred.iter().map(|line| line.line.as_str()).collect();
                    let mut right: Vec<&str> =
                        b.deferred.iter().map(|line| line.line.as_str()).collect();
                    left.sort();
                    right.sort();
                    deferred_lines += left.len();
                    if left != right {
                        differing += 1;
                        failures.push(format!(
                            "10311002 {}: typed-only={:?} oxc-only={:?}",
                            root.display(),
                            right
                                .iter()
                                .filter(|line| !left.contains(line))
                                .collect::<Vec<_>>(),
                            left.iter()
                                .filter(|line| !right.contains(line))
                                .collect::<Vec<_>>()
                        ));
                    }
                }
                (Err(a), Err(b)) => {
                    err_compared += 1;
                    if a != b {
                        differing += 1;
                        failures.push(format!(
                            "import-graph {}: verdict body differs",
                            root.display()
                        ));
                    }
                }
                (a, b) => {
                    differing += 1;
                    failures.push(format!(
                        "verdict {}: oxc-ok={} typed-ok={}",
                        root.display(),
                        a.is_ok(),
                        b.is_ok()
                    ));
                }
            }
        }
        report.push_str(&format!(
            "[10311002] fixtures={fixtures} ok-compared={ok_compared} \
             err-compared={err_compared} deferred-lines={deferred_lines} \
             differing-fixtures={differing}\n"
        ));

        if let Ok(path) = std::env::var("IMPORTS_ORACLE_DUMP") {
            let _ = fs::write(path, &report);
        }
        eprintln!("{report}");
        assert!(
            failures.is_empty(),
            "arm differences:\n{}",
            failures.join("\n")
        );
    }
}
