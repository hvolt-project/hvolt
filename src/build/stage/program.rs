//! program: everything the build knows about the program, in one place.
//!
//! P0 of `ADR-program-model.md`: the tables `ets_assemble` used to publish one by one — each
//! calling `ets_checker::set_*` itself — are collected into [`ProgramModel`], and the checker
//! receives them through [`ProgramModel::install`]. The storage on the checker side does not
//! move in P0 (`COMPONENT_ATTRIBUTES`, `DIALOG_OPTIONS`, … keep their `thread_local`s), and no
//! rule function changes: this module only decides *who reads what* and *who hands it over*.
//!
//! Two levels, measured in ADR §6.1:
//!
//! * **project** — the tables one SDK decides once for the whole build: components, the
//!   JSON-side style names, SDK globals, `@ohos.*`/`@kit.*` modules, primitives, dialog options,
//!   external components, `@Extend` names, the declaration index and the project's
//!   `compatibleSdkVersion` (ADR §6.3 needs the last one for `pre_define`'s gate);
//! * **member** — the tables that differ per module: the resource names ([`MemberModel`]).
//!
//! `publish_resource_names` is called once per member (`deps/pipeline.rs:435`, `:875`,
//! `artifacts/assemble_hap.rs:40`), so resources live in [`ProgramModel::resources_by_member`];
//! everything else is published once, from `ets_assemble::assemble_packages`.
//!
//! The reading stays in `ets_assemble` (`read_*`): that file is where the SDK's layout is
//! decoded. This module owns the *shape* — one field per table, one `install` that hands them
//! over, and the query surface the rules will use from P1 on.
//!
//! Every field is private. A rule never names a table; it asks the model. P1 wired in the
//! callers that ask for a **whole table** (`components`, through `ets_checker::known_components`
//! and `parent_restricted_names`); the accessors still without a caller keep their
//! `#[allow(dead_code)]` and carry the reason on the method, so the surface stays declared
//! where the storage will land instead of being invented twice.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::build::deps::sdk_facts;
use crate::build::stage::declaration_index::DeclarationIndex;
use crate::build::stage::ets_checker::{
    self, BuiltinStyleTables, ComponentTables, ExternalMembers,
};
use crate::build::stage::pre_define;
use crate::build::stage::trace;

// ---------------------------------------------------------------------------------------------
// member level
// ---------------------------------------------------------------------------------------------

/// The resource names one member declares: `$r('app.<kind>.<name>')` and `$rawfile('<path>')`.
///
/// Filled by `ets_assemble::publish_resource_names` (reference codes 10903329 / 10904333);
/// `ets_checker` keeps the table it is handed, one member at a time.
#[derive(Default, Clone)]
pub(crate) struct ResourceNames {
    /// `(kind, name)` for every JSON resource: `("string", "module_desc")`, `("media", "icon")`.
    named: HashSet<(String, String)>,
    /// Paths under `rawfile/`, relative to it.
    rawfiles: HashSet<String>,
}

impl ResourceNames {
    pub(crate) fn from_parts(named: HashSet<(String, String)>, rawfiles: HashSet<String>) -> Self {
        Self { named, rawfiles }
    }

    #[allow(dead_code)] // P2: `RESOURCE_NAMES` is process-wide, `MODEL` is thread_local.
    pub(crate) fn has_named(&self, kind: &str, name: &str) -> bool {
        self.named.contains(&(kind.to_string(), name.to_string()))
    }

    #[allow(dead_code)] // P2: same process-wide `RESOURCE_NAMES`.
    pub(crate) fn has_rawfile(&self, path: &str) -> bool {
        self.rawfiles.contains(path)
    }
}

/// What one member contributes to the program.
///
/// Resources today; the member's own `rawfile` table and module-level facts join here in P2/P3
/// instead of growing a second per-member publish.
pub(crate) struct MemberModel {
    resources: ResourceNames,
}

#[allow(dead_code)] // P2 reads a member through the model; the resources are process-wide.
impl MemberModel {
    pub(crate) fn resources(&self) -> &ResourceNames {
        &self.resources
    }
}

// ---------------------------------------------------------------------------------------------
// project level: the JSON side of the ArkUI metadata
// ---------------------------------------------------------------------------------------------

/// The **JSON** side of the ArkUI component metadata (`build-tools/ets-loader/components/*.json`).
///
/// ADR §6.4: this side is *not* the declaration side and must not be merged with it. Three
/// rules judge against it (`10905228` `BUILDIN_STYLE_NAMES`, `10905360`
/// `validate_ui_syntax.js::checkComponentAttrs`, and `EXT_WHITE_LIST` from ADR §6.3), while
/// `10505001` judges against the declarations. T2 merged them into one table and those rules
/// came out 56 names narrower than the reference; P2 splits them again.
///
/// P2 publishes the two sides separately all the way down: the declaration side through
/// `ets_checker::set_component_attributes` (`10505001`) and this side through
/// `ets_checker::set_builtin_style_tables` (`10905228` / `10905360`), each on its own
/// `thread_local`. `ext_white_list` keeps going to `pre_define::set_ext_white_list`, which
/// ADR §6.3 also puts on this side.
#[derive(Default)]
pub(crate) struct ComponentStyleNames {
    /// The whole JSON side: `BUILDIN_STYLE_NAMES`, the per-component `attrs`, `COMMON_ATTRS`,
    /// the three literal tables and "the JSON has an `attrs` key". Filled here, published to the
    /// checker by [`ProgramModel::install`] so no rule reads across the model boundary.
    tables: BuiltinStyleTables,
    /// `WHITELISTNEW` (`external_component_map.js`) — the `extWhiteList` of the one JSON file
    /// carrying it; last file wins, duplicates dropped.
    ext_white_list: Vec<String>,
}

#[allow(dead_code)] // `ext_white_list` has no caller: `install` reads the field itself.
impl ComponentStyleNames {
    /// The JSON side as one value.
    ///
    /// `BUILDIN_STYLE_NAMES` is derived by [`BuiltinStyleTables::from_parts`], not here: the
    /// reference fills that one set in one place, and two rules ask it.
    pub(crate) fn from_json(
        attrs: HashMap<String, HashSet<String>>,
        has_attrs_key: HashSet<String>,
        common: HashSet<String>,
        systemapi: HashSet<String>,
        ext_white_list: Vec<String>,
    ) -> Self {
        Self {
            tables: BuiltinStyleTables::from_parts(attrs, has_attrs_key, common, systemapi),
            ext_white_list,
        }
    }

    /// 这里**没有** `attrs_of`（P2 遗留项 3 的答案）：`10905360` 的判据是
    /// `validate_ui_syntax.js::checkComponentAttrs`，三层依次收窄 —— 组件不在 `COMPONENT_MAP`
    /// 里一个名字都不认；JSON 里没有 `attrs` 键的九个组件连 `COMMON_ATTRS` 都不认；其余才查
    /// 「自己的 attrs ∪ `COMMON_ATTRS` ∪ 三张字面量表」。只给「一个组件的 attrs 集合」答不出
    /// 这三层里的任何一层边界，判据本体是 `ets_checker::style_accepts`，它读的是整张 JSON 侧
    /// 的表。留一个够不到判据的访问器，只会让人以为存在一条走模型的判定路径；真要把 `10905360`
    /// 接到模型上，得把整张表一起搬（ADR §3 的逐判据查询，P3）。
    pub(crate) fn ext_white_list(&self) -> &[String] {
        &self.ext_white_list
    }
}

#[cfg(test)]
impl ComponentStyleNames {
    /// `(BUILDIN_STYLE_NAMES, COMMON_ATTRS)` sizes — the two numbers the split must read whole.
    pub(crate) fn sizes(&self) -> (usize, usize) {
        self.tables.sizes()
    }
}

// ---------------------------------------------------------------------------------------------
// project level: the SDK's system modules
// ---------------------------------------------------------------------------------------------

/// The names the installed SDK declares for `@ohos.*` / `@system.*` / `@kit.*`.
///
/// Extracted verbatim from `ets_assemble::publish_system_modules` (`ets_assemble.rs:140–313`,
/// ADR §6.2). It is the same three passes over the same directories in the same order; what
/// changed is only that the tables are a value here instead of four `set_*` calls in the middle
/// of the scan.
///
/// The `Option`s are load-bearing: the checker distinguishes "published and empty" from
/// "never published" (`SYSTEM_MODULES` is an `Option`, and `None` means "no evidence, so claim
/// nothing"). A table that the scan found empty is therefore not published at all — which is
/// exactly what the four `if !…is_empty()` guards used to say.
#[derive(Default)]
pub(crate) struct SystemModules {
    /// Every module name the SDK declares (`@ohos.app.ability.UIAbility`, `@kit.ArkTS`, …).
    modules: HashSet<String>,
    /// The names each module declares, `None` for a module whose file re-exports everything.
    symbols: Option<HashMap<String, Option<HashSet<String>>>>,
    /// The names each module carries in value position — what `typeof <module>` has.
    values: Option<HashMap<String, HashSet<String>>>,
    /// For a `@kit.*` aggregate: each member it re-exports, and the module it comes from.
    kit_members: Option<HashMap<String, HashMap<String, String>>>,
}

impl SystemModules {
    /// The SDK's module table, as one construction step: input the SDK root, output the tables.
    pub(crate) fn from_sdk(sdk: &Path) -> Self {
        Self::from_modules(sdk, declared_modules(sdk))
    }

    /// The same step once the module list is known: `sdk_root` plus `modules` in, one
    /// [`SystemModules`] out.
    fn from_modules(sdk: &Path, modules: HashSet<String>) -> Self {
        // An SDK laid out differently must not turn every system import into an error
        // (`publish_system_modules`): no module name means nothing is published at all.
        if modules.is_empty() {
            return Self::default();
        }
        // The names each of those modules declares, read from its declaration file: a named
        // import the file does not have is what `process_system_module.js` reports
        // (`fixtures/ohos-missing-symbol`). `None` marks a module whose file re-exports
        // everything.
        let mut symbols: HashMap<String, Option<HashSet<String>>> = HashMap::new();
        let Ok(entries) = std::fs::read_dir(sdk) else {
            return Self::default();
        };
        for entry in entries.flatten() {
            let root = entry.path();
            for candidate in module_dirs(&root) {
                let Ok(files) = std::fs::read_dir(&candidate) else {
                    continue;
                };
                for file in files.flatten() {
                    let name = file.file_name();
                    let Some(name) = name.to_str() else { continue };
                    let Some(module) = module_name(name) else {
                        continue;
                    };
                    if !modules.contains(module) || symbols.contains_key(module) {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(file.path()) else {
                        continue;
                    };
                    let declared = crate::build::ets_assemble::declared_names(&text);
                    symbols.insert(module.to_string(), declared);
                }
            }
        }
        // `typeof <module>` only carries the module's *values*: an `interface` sits in the type
        // space and a member read on the module answers `Property 'X' does not exist on type
        // 'typeof m'.` (`fixtures/system-module-member`, where `util.AutoFinalizer` is an
        // interface).
        let mut values: HashMap<String, HashSet<String>> = HashMap::new();
        let mut links: Vec<(String, String)> = Vec::new();
        for entry in std::fs::read_dir(sdk).into_iter().flatten().flatten() {
            let root = entry.path();
            for candidate in module_dirs(&root) {
                let Ok(files) = std::fs::read_dir(&candidate) else {
                    continue;
                };
                for file in files.flatten() {
                    let name = file.file_name();
                    let Some(name) = name.to_str() else { continue };
                    let Some(module) = module_name(name) else {
                        continue;
                    };
                    if !modules.contains(module) || values.contains_key(module) {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(file.path()) else {
                        continue;
                    };
                    if let Some(names) = crate::build::ets_assemble::declared_value_names(&text) {
                        values.insert(module.to_string(), names);
                    }
                    // 聚合模块（`@kit.CoreFileKit`）只是重导出：`export { default as fs } from
                    // '@ohos.file.fs'`。记下它指向的模块，稍后把对方的声明名并进来，否则
                    // `fs.openSync` 会被判成不存在（`fixtures/configuration-page` 的 1209:21）。
                    for line in text.lines() {
                        let Some(at) = line.find("from '") else {
                            continue;
                        };
                        let rest = &line[at + "from '".len()..];
                        let Some(end) = rest.find('\'') else {
                            continue;
                        };
                        let target = &rest[..end];
                        if target.starts_with('@') {
                            links.push((module.to_string(), target.to_string()));
                        }
                    }
                }
            }
        }
        // 把聚合模块指向的声明名并进它自己的集合（两遍：先收直连的，再收一层传递的）。
        for _ in 0..2 {
            let snapshot = values.clone();
            for (kit, target) in &links {
                if let Some(names) = snapshot.get(target) {
                    values
                        .entry(kit.clone())
                        .or_default()
                        .extend(names.iter().cloned());
                }
            }
        }
        if trace::Switch::DebugValues.on() {
            eprintln!(
                "DEBUG values: modules={} values={} util={:?} has_fs={:?} fs_opensync={:?} has_autofinalizer={:?}",
                modules.len(),
                values.len(),
                values.contains_key("@ohos.util"),
                values.get("@ohos.file.fs").map(|set| set.len()),
                values
                    .get("@ohos.file.fs")
                    .map(|set| set.contains("openSync")),
                values
                    .get("@ohos.util")
                    .map(|names| names.contains("AutoFinalizer"))
            );
        }
        // `@kit.*` 的每个成员实际来自哪个模块：kit 文件是 `import util from '@ohos.util'` 的
        // 聚合，成员判定要按源模块的名字来。
        let mut kit_members: HashMap<String, HashMap<String, String>> = HashMap::new();
        for entry in std::fs::read_dir(sdk).into_iter().flatten().flatten() {
            let root = entry.path();
            for candidate in kit_dirs(&root) {
                let Ok(files) = std::fs::read_dir(&candidate) else {
                    continue;
                };
                for file in files.flatten() {
                    let name = file.file_name();
                    let Some(name) = name.to_str() else { continue };
                    let Some(kit) = name.strip_suffix(".d.ts") else {
                        continue;
                    };
                    if !kit.starts_with('@') {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(file.path()) else {
                        continue;
                    };
                    let mut members: HashMap<String, String> = HashMap::new();
                    for line in text.lines() {
                        let trimmed = line.trim_start();
                        let Some(rest) = trimmed.strip_prefix("import ") else {
                            continue;
                        };
                        let Some(from_at) = rest.find(" from ") else {
                            continue;
                        };
                        let local = rest[..from_at].trim();
                        if local.is_empty() || local.contains('{') || local.contains('*') {
                            continue;
                        }
                        let specifier = rest[from_at + " from ".len()..]
                            .trim()
                            .trim_matches(|c| c == '"' || c == '\'' || c == ';')
                            .to_string();
                        if specifier.starts_with('@') {
                            members.insert(local.to_string(), specifier);
                        }
                    }
                    if !members.is_empty() {
                        kit_members.insert(kit.to_string(), members);
                    }
                }
            }
        }
        Self {
            symbols: (!symbols.is_empty()).then_some(symbols),
            values: (!values.is_empty()).then_some(values),
            kit_members: (!kit_members.is_empty()).then_some(kit_members),
            modules,
        }
    }

    /// Hands the four tables to the checker, with the same four guards the publish used:
    /// the module list unconditionally, the other three only when non-empty.
    fn install(&self) {
        if self.modules.is_empty() {
            return;
        }
        if let Some(symbols) = &self.symbols {
            ets_checker::set_system_module_symbols(symbols.clone());
        }
        if let Some(values) = &self.values {
            ets_checker::set_system_module_values(values.clone());
        }
        ets_checker::set_system_modules(self.modules.clone());
        if let Some(members) = &self.kit_members {
            ets_checker::set_kit_members(members.clone());
        }
    }

    #[allow(dead_code)] // no caller reads the whole module set; every rule asks per name.
    pub(crate) fn module_names(&self) -> &HashSet<String> {
        &self.modules
    }

    #[allow(dead_code)] // per-criterion lookup (`system_module_declared`) — P2/P3.
    pub(crate) fn declares(&self, module: &str) -> Option<bool> {
        if self.modules.is_empty() {
            return None;
        }
        Some(self.modules.contains(module))
    }

    #[allow(dead_code)] // per-criterion lookup (`system_module_symbol`) — P2/P3.
    pub(crate) fn symbols_of(&self, module: &str) -> Option<&HashSet<String>> {
        self.symbols.as_ref()?.get(module)?.as_ref()
    }

    #[allow(dead_code)] // per-criterion lookup (`system_module_has_value`) — P2/P3.
    pub(crate) fn values_of(&self, module: &str) -> Option<&HashSet<String>> {
        self.values.as_ref()?.get(module)
    }

    #[allow(dead_code)] // per-criterion lookup (`kit_member_module`) — P2/P3.
    pub(crate) fn kit_member(&self, kit: &str, local: &str) -> Option<&str> {
        self.kit_members
            .as_ref()?
            .get(kit)?
            .get(local)
            .map(String::as_str)
    }
}

/// Where an SDK keeps module declarations: `api` (one file per module) and `kits` (the `@kit.*`
/// aggregates). Three roots, because a DevEco-style SDK has `ets/`, the one hvolt downloads has
/// `openharmony/ets/`, and the HMS modules live under `hms/ets/`.
fn module_dirs(root: &Path) -> [PathBuf; 6] {
    [
        root.join("ets/api"),
        root.join("openharmony/ets/api"),
        root.join("hms/ets/api"),
        // `@kit.*` 聚合模块的声明在 `ets/kits/` 下（`@kit.ArkTS.d.ts`）；不扫这一层，
        // 具名导入的成员就没法按模块声明的名字判定（`fixtures/system-module-named-import`）。
        root.join("ets/kits"),
        root.join("openharmony/ets/kits"),
        root.join("hms/ets/kits"),
    ]
}

/// The `@kit.*` half only: the aggregate module declarations.
fn kit_dirs(root: &Path) -> [PathBuf; 3] {
    [
        root.join("ets/kits"),
        root.join("openharmony/ets/kits"),
        root.join("hms/ets/kits"),
    ]
}

/// `@ohos.file.fs.d.ts` / `@hms.core.map.MapComponent.d.ets` → the module name it declares.
fn module_name(file_name: &str) -> Option<&str> {
    // `@hms.core.map.MapComponent` is declared as `.d.ets`, the ArkUI-shaped declaration file;
    // both suffixes name a module.
    file_name
        .strip_suffix(".d.ts")
        .or_else(|| file_name.strip_suffix(".d.ets"))
}

/// Every module name the SDK declares, from the file names under [`module_dirs`].
fn declared_modules(sdk: &Path) -> HashSet<String> {
    let mut modules: HashSet<String> = HashSet::new();
    let Ok(entries) = std::fs::read_dir(sdk) else {
        return modules;
    };
    for entry in entries.flatten() {
        let root = entry.path();
        for candidate in module_dirs(&root) {
            let Ok(files) = std::fs::read_dir(&candidate) else {
                continue;
            };
            for file in files.flatten() {
                let name = file.file_name();
                let Some(name) = name.to_str() else { continue };
                let Some(module) = module_name(name) else {
                    continue;
                };
                if module.starts_with('@') {
                    modules.insert(module.to_string());
                }
            }
        }
    }
    modules
}

// ---------------------------------------------------------------------------------------------
// the model
// ---------------------------------------------------------------------------------------------

/// The program the build is compiling: project-level tables plus one entry per member.
///
/// Constructed once per build by [`ProgramModel::build`] (`ets_assemble::assemble_packages`),
/// handed to the checker by [`ProgramModel::install`]. The checker's storage is untouched in
/// P0 — `install` is the only place that calls the eleven `set_*`.
#[derive(Default)]
pub(crate) struct ProgramModel {
    /// Component attributes by declaration (`component/*.d.ts`), the judge for `10505001`.
    /// `None` = the SDK scan found nothing, which the checker reads as "no evidence".
    components: Option<ComponentTables>,
    /// The JSON side (`components/*.json`), published beside [`Self::components`] and never
    /// merged with it (ADR §6.4).
    style_names: ComponentStyleNames,
    /// T3's cross-file declaration index. Per file today
    /// (`DeclarationIndex::build(dir, source)`); P1 moves it into a per-file view, which is why
    /// the slot is reserved here.
    declarations: DeclarationIndex,
    /// The names the SDK declares globally — what `Cannot redeclare` is judged against.
    globals: Option<HashSet<String>>,
    /// Per member, keyed by the module's declared name.
    resources_by_member: BTreeMap<String, MemberModel>,
    /// `@Extend(Text) function loud()` names, visible across files.
    styles: HashSet<String>,
    /// `CustomDialogControllerOptions` keys. ADR §2 calls this field `dialogs`; the P0 brief
    /// wrote `dialects`, and no publish produces anything named a dialect, so the field carries
    /// the name its one source (`publish_dialog_options`) gives it.
    dialogs: Option<HashSet<String>>,
    /// The TypeScript standard library's interfaces and their members, by type name.
    primitives: Option<HashMap<String, HashSet<String>>>,
    /// The `@Component struct`s the SDK declares outside the ArkUI metadata (`hms/ets/api`).
    external_components: Option<ExternalMembers>,
    /// `@ohos.*` / `@kit.*` (tables in [`SystemModules`]).
    modules: SystemModules,
    /// The project's `compatibleSdkVersion` as an API level (ADR §6.3: `pre_define`'s
    /// `isCompatibleVersionOver20` gate has no other source).
    compatible_sdk_version: Option<u32>,
    /// The project root the publishes were given; the config is read from it.
    project_root: Option<PathBuf>,
}

thread_local! {
    /// What the current build has published so far, on this thread.
    ///
    /// Same scope as the storage it mirrors: nine of the eleven checker tables are
    /// `thread_local`, so a model shared across threads would claim more than the checker can
    /// see. `RESOURCE_NAMES` is process-wide (published on the main thread, read by compile
    /// workers), and the resource entry is still filled on the publishing thread; P1 decides
    /// whether the model needs to follow it.
    static MODEL: std::cell::RefCell<ProgramModel> =
        std::cell::RefCell::new(ProgramModel::default());
}

/// The running build's model, borrowed for the length of `f`.
///
/// P1 moved the reads that ask for a **whole table** onto the model (`ets_checker`'s
/// `known_components` / `parent_restricted_names`); the per-criterion lookups stay on the
/// checker's own table, which is P2/P3 work (ADR §3). Those whole-table reads sit in helpers
/// with no [`FileModel`] in hand, so this is how they ask. The closure keeps the `RefCell`
/// borrow inside: a `&ProgramModel` cannot escape a `thread_local`.
pub(crate) fn current<R>(f: impl FnOnce(&ProgramModel) -> R) -> R {
    MODEL.with(|cell| f(&cell.borrow()))
}

impl ProgramModel {
    /// The project-level construction entry: one call per build.
    ///
    /// It starts from what the running build already published — the member-level tables are
    /// published before any file is compiled (`deps/pipeline.rs:435`) — then reads every
    /// project-level table from the installed SDK, in the order the six publishes used to fill
    /// them. The reading itself stays in `ets_assemble` (`read_*`): this is the shape, that is
    /// the SDK layout.
    pub(crate) fn build() -> Self {
        let mut model = MODEL.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
        let Some(sdk) = crate::sdk::manage::sdk_root() else {
            return model;
        };
        model.modules = SystemModules::from_sdk(&sdk);
        let (components, style_names) = crate::build::ets_assemble::read_component_attributes(&sdk);
        model.components = components;
        model.style_names = style_names;
        model.external_components = crate::build::ets_assemble::read_external_components(&sdk);
        model.primitives = crate::build::ets_assemble::read_primitive_members(&sdk);
        model.dialogs = crate::build::ets_assemble::read_dialog_options(&sdk);
        model.globals = crate::build::ets_assemble::read_global_declarations(&sdk);
        model
    }

    /// Hands every table to the checker — the twelve `set_*`, in the order the six publishes
    /// called them — and becomes the model the queries read.
    ///
    /// The pushes copy; the checker owns its tables exactly as before, so a rule that reads a
    /// `thread_local` sees the same value it saw before this module existed.
    pub(crate) fn install(self) {
        self.modules.install();
        // ADR §6.3: `extWhiteList` is the JSON side, and it is published whether or not the
        // declaration side came out non-empty — the publish set it before its own early return.
        pre_define::set_ext_white_list(self.style_names.ext_white_list.clone());
        // ADR §6.4: the JSON side is handed over whole and on its own, never folded into the
        // declaration table — `10505001` reads the declarations, the other two rules read this.
        ets_checker::set_builtin_style_tables(self.style_names.tables.clone());
        if let Some(components) = self.components.clone() {
            ets_checker::set_component_attributes(components);
        }
        if let Some(table) = self.external_components.clone() {
            ets_checker::set_external_components(table);
        }
        if let Some(members) = self.primitives.clone() {
            ets_checker::set_primitive_members(members);
        }
        if let Some(names) = self.dialogs.clone() {
            ets_checker::set_dialog_options(names);
        }
        if let Some(names) = self.globals.clone() {
            ets_checker::set_global_declarations(names);
        }
        MODEL.with(|cell| *cell.borrow_mut() = self);
    }

    /// T3's index for one file: the declarations behind the names it imports.
    ///
    /// This is the per-file half of the model (ADR §2.1.4, `FileModel`): the index is built from
    /// the file's own import edges, so it cannot live on the program. `ets_assemble::check_types`
    /// is the caller.
    pub(crate) fn declarations_for(dir: Option<&Path>, source: &str) -> DeclarationIndex {
        match dir {
            Some(dir) => DeclarationIndex::build(dir, source),
            None => DeclarationIndex::default(),
        }
    }

    // -- queries ----------------------------------------------------------------------------
    //
    // P1 wired the ones whose caller asks for a **whole table**: `components`, through
    // `ets_checker::known_components` and `parent_restricted_names`. Every remaining
    // `#[allow(dead_code)]` below carries its own reason — each is either a per-criterion
    // lookup (those move in P2/P3, ADR §3) or a table whose process-wide storage the model has
    // not followed (`styles`, the resources). None of them is kept for tidiness.

    pub(crate) fn components(&self) -> Option<&ComponentTables> {
        self.components.as_ref()
    }

    #[allow(dead_code)] // P2: the JSON side is split back out (ADR §6.4).
    pub(crate) fn style_names(&self) -> &ComponentStyleNames {
        &self.style_names
    }

    #[allow(dead_code)] // the project-level index slot is reserved; the per-file one is `FileModel`.
    pub(crate) fn declarations(&self) -> &DeclarationIndex {
        &self.declarations
    }

    #[allow(dead_code)] // per-criterion lookup (`sdk_declares`) — P2/P3.
    pub(crate) fn globals(&self) -> Option<&HashSet<String>> {
        self.globals.as_ref()
    }

    #[allow(dead_code)] // P2: `RESOURCE_NAMES` is process-wide, `MODEL` is thread_local.
    pub(crate) fn resources_by_member(&self) -> &BTreeMap<String, MemberModel> {
        &self.resources_by_member
    }

    #[allow(dead_code)] // P2: same process-wide `RESOURCE_NAMES`.
    pub(crate) fn member(&self, name: &str) -> Option<&MemberModel> {
        self.resources_by_member.get(name)
    }

    #[allow(dead_code)] // `EXTEND_STYLES` is process-wide, `MODEL` is thread_local.
    pub(crate) fn styles(&self) -> &HashSet<String> {
        &self.styles
    }

    #[allow(dead_code)] // same process-wide `EXTEND_STYLES`.
    pub(crate) fn is_extend_style(&self, name: &str) -> bool {
        self.styles.contains(name)
    }

    #[allow(dead_code)] // the only reader is `dialog_option_violations`, a criterion function — P2/P3.
    pub(crate) fn dialogs(&self) -> Option<&HashSet<String>> {
        self.dialogs.as_ref()
    }

    #[allow(dead_code)] // per-criterion lookup (`primitive_has_member`) — P2/P3.
    pub(crate) fn primitives(&self) -> Option<&HashMap<String, HashSet<String>>> {
        self.primitives.as_ref()
    }

    #[allow(dead_code)] // per-criterion lookup (`external_component`) — P2/P3.
    pub(crate) fn external_components(&self) -> Option<&ExternalMembers> {
        self.external_components.as_ref()
    }

    #[allow(dead_code)] // reached only through the `SystemModules` queries above.
    pub(crate) fn modules(&self) -> &SystemModules {
        &self.modules
    }

    /// The project's `compatibleSdkVersion` as an API level (`5.0.5(17)` → 17, `6.0.0` → 6).
    ///
    /// `None` until a publish has been handed a project root, and when the config declares no
    /// version: a gate with no value keeps the behaviour it had before the gate existed.
    pub(crate) fn compatible_sdk_version(&self) -> Option<u32> {
        self.compatible_sdk_version
    }

    /// `isCompatibleVersionOver20` (`process_component_build.js`) — ADR §6.3's gate, answered
    /// from the field above.
    ///
    /// The reference compares a **number**: `projectConfig.compatibleSdkVersion` is the project's
    /// API level (its own sibling check is `10 <= projectConfig.compatibleSdkVersion`,
    /// `ets_checker.js::isStandardMode`), so the gate is "level >= 20" and never a second parse of
    /// the version string.
    ///
    /// **Not a second source.** The string behind this field is the one `deps/pipeline.rs:536`
    /// publishes — same `hvolt.toml` (`native_build` reads `<project_dir>/hvolt.toml`, and
    /// `product` overrides touch bundle/name/version/versionCode/vendor/icon only), and the
    /// decode is the project's canonical one (`sdk_facts::compatible_api` is `AppConfig::api_level`
    /// character for character). Measured on the three version shapes this tree contains, against
    /// the value the old reader (`api_available::uses_recycle_pop`) produced:
    /// `5.0.5(17)` → `Some(17)`/`false`, `5.0.0(12)` → `Some(12)`/`false`,
    /// `26.0.0` → `Some(26)`/`true`.
    ///
    /// The one place the two readings can part: a bare `6.x`–`19.x`. There `has_recycle_pop`
    /// falls back to "major >= 6" (the old-scheme point version), while this asks for an API level
    /// of 20 — which is what the reference's numeric field means. No project in the tree writes
    /// that shape, and the recycle frame keeps reading its own predicate.
    ///
    /// **When the model has no answer, the published slot answers.** `None` means no publish has
    /// handed this thread a project root (a unit test with a snippet; or a build where the config
    /// could not be read), and there the pipeline's own publish
    /// (`api_available::set_compatible_version`) is the only evidence there is: it happens before
    /// any lowering, on the thread doing it. The two cannot disagree while both speak — the
    /// measurement above is that they speak the same value — so this is a floor under the model,
    /// not a second source beside it.
    pub(crate) fn compatible_over_20(&self) -> bool {
        match self.compatible_sdk_version() {
            Some(level) => level >= 20,
            None => crate::build::ets::api_available::uses_recycle_pop(),
        }
    }

    #[allow(dead_code)] // no reader yet; P2's config gate is the first one.
    pub(crate) fn project_root(&self) -> Option<&Path> {
        self.project_root.as_deref()
    }
}

// ---------------------------------------------------------------------------------------------
// the per-file view
// ---------------------------------------------------------------------------------------------

/// One file, as the checker reads it (ADR §2.1.4).
///
/// The three tables that change per file — the return types this file's declaration imports
/// carry, the `extends` clauses of the classes it imports, and T3's [`DeclarationIndex`] — used
/// to be three separate arguments of `check_with_imports`. They are one value now, so a fourth
/// per-file table does not grow the entry signature again: the entry is
/// `check_with_imports(file, source, &FileModel)`.
///
/// **Why the program is a borrow and not a copy.** A copy would be both wrong and wasteful:
/// nine of the program's tables are `thread_local` on the checker's side, so a per-file copy
/// would be a second value no rule reads, and every compiled file would duplicate nine tables.
/// `&'a ProgramModel` keeps exactly one value and puts the dependency in the type, which is what
/// the ADR asks for. The [`MODEL`] `thread_local` is entered by [`current`], never from here, so
/// building a `FileModel` never borrows it and can never observe a half-installed model.
pub(crate) struct FileModel<'a> {
    /// The directory the file sits in — the input of all three per-file tables.
    dir: Option<&'a Path>,
    /// T3: what the names this file imports actually declare.
    declarations: DeclarationIndex,
    /// `declared → 返回类型原文` for the `.d.ts` / `.d.ets` files this file imports.
    returns: Vec<(String, String)>,
    /// `class → its extends clause`, for the classes this file imports (depth-bounded walk).
    bases: HashMap<String, Vec<String>>,
    /// The module's `main_pages.json`, read from the module around `dir`. `None` when no module
    /// config was found at all (a unit test with a snippet), which is a different answer from a
    /// module that declares no pages ([`crate::build::stage::page_set`]'s third row).
    pages: Option<crate::build::stage::page_set::PageSet>,
    /// The program the file is compiled against.
    program: &'a ProgramModel,
}

impl<'a> FileModel<'a> {
    /// The per-file half of the model: the project half plus this file's text.
    ///
    /// The reading stays in `ets_assemble` (`imported_returns` / `imported_bases`): that file is
    /// where an import edge is decoded off the text. This is the shape.
    pub(crate) fn for_source(
        program: &'a ProgramModel,
        dir: Option<&'a Path>,
        source: &str,
    ) -> Self {
        Self {
            dir,
            declarations: ProgramModel::declarations_for(dir, source),
            returns: crate::build::ets_assemble::imported_returns(source, dir),
            bases: crate::build::ets_assemble::imported_bases(source, dir),
            pages: dir.and_then(crate::build::stage::page_set::pages_of_file_dir),
            program,
        }
    }

    /// The directory the file was read from; `None` when the caller had only text (a test
    /// snippet), which is also when all three per-file tables come out empty.
    #[allow(dead_code)] // P2: the rules that need the path take it from here.
    pub(crate) fn dir(&self) -> Option<&Path> {
        self.dir
    }

    /// T3's index for this file.
    pub(crate) fn declarations(&self) -> &DeclarationIndex {
        &self.declarations
    }

    /// The return types of the declaration files this file imports.
    pub(crate) fn returns(&self) -> &[(String, String)] {
        &self.returns
    }

    /// The `extends` clauses of the classes this file imports.
    pub(crate) fn bases(&self) -> &HashMap<String, Vec<String>> {
        &self.bases
    }

    /// Whether the module's `main_pages.json` names this file's page.
    ///
    /// `file` is the name a diagnostic carries (`ets/pages/Index.ets`); the reduction to the page
    /// name is [`crate::build::stage::page_set::page_of_file`]'s, not a second spelling of it.
    ///
    /// **When the model has no answer, the old criterion answers.** `None` means the directory
    /// walk found no module config at all (a unit test handing in source text, or a tree the walk
    /// did not reach), and there "a file under `pages/` is a page" is what the criterion said
    /// before the configuration was read. A module that *does* answer, even with an empty set, is
    /// obeyed: a page diagnostic on a file nobody configured is a false positive, and refusing it
    /// is what the empty set buys.
    pub(crate) fn is_page(&self, file: &str) -> bool {
        match &self.pages {
            Some(pages) => pages.contains_file(file),
            None => file.contains("/pages/"),
        }
    }

    /// The page set this file was resolved against, for a caller that wants the whole table.
    #[allow(dead_code)] // no caller reads it whole; `is_page` is the question.
    pub(crate) fn pages(&self) -> Option<&crate::build::stage::page_set::PageSet> {
        self.pages.as_ref()
    }

    /// The program the file is compiled against: every project-level query starts here.
    #[allow(dead_code)] // P2/P3: the per-file rules ask the program through this.
    pub(crate) fn program(&self) -> &'a ProgramModel {
        self.program
    }
}

// ---------------------------------------------------------------------------------------------
// incremental publishes (member level, and the tables published outside `assemble_packages`)
// ---------------------------------------------------------------------------------------------

/// Publishes one member's resource table (`ets_assemble::publish_resource_names`).
///
/// The checker keeps one member's table at a time, as it always has; the model keeps them all,
/// which is what makes a per-member answer possible from P1 on.
pub(crate) fn publish_resources(project_dir: &Path, member: &str, resources: ResourceNames) {
    MODEL.with(|cell| {
        let mut model = cell.borrow_mut();
        model.remember_project_root(project_dir);
        let named = resources.named.clone();
        let rawfiles = resources.rawfiles.clone();
        model
            .resources_by_member
            .insert(member.to_string(), MemberModel { resources });
        ets_checker::set_resource_names(named, rawfiles);
    });
}

/// Publishes the `@Extend` names found in the whole tree (`ets_assemble::publish_extend_styles`).
pub(crate) fn publish_styles(names: HashSet<String>) {
    MODEL.with(|cell| {
        let mut model = cell.borrow_mut();
        ets_checker::set_extend_styles(names.clone());
        model.styles = names;
    });
}

impl ProgramModel {
    /// Records the project root and, from it, the one project fact no publish carries: ADR §6.3's
    /// `compatibleSdkVersion`.
    ///
    /// The project root reaches the model through the publish that already receives it —
    /// `publish_resource_names(project_dir, member)`, called by `deps/pipeline.rs:435`/`:875` and
    /// `artifacts/assemble_hap.rs:40` before anything is compiled. First root wins: one build
    /// compiles one project.
    fn remember_project_root(&mut self, project_root: &Path) {
        if self.project_root.is_some() {
            return;
        }
        self.project_root = Some(project_root.to_path_buf());
        self.compatible_sdk_version = compatible_sdk_version(project_root);
    }
}

/// The project's `compatibleSdkVersion` as an API level.
///
/// **No new parser** (ADR §6.3, P0 brief item 4): the string comes from the config reader the
/// import path already produces (`crate::support::config::AppConfig::from_file`,
/// `src/support/config.rs:1143`, field `AppFields::compatible_sdk_version`
/// `src/support/config.rs:236`) and the level is decoded by the existing
/// `crate::build::deps::sdk_facts::compatible_api` (`src/build/deps/sdk_facts.rs:85`) — the same
/// pair `artifacts/assemble_hap.rs:69` and `deps/pipeline.rs:536` already use.
fn compatible_sdk_version(project_root: &Path) -> Option<u32> {
    let config =
        crate::support::config::AppConfig::from_file(&project_root.join("hvolt.toml")).ok()?;
    sdk_facts::compatible_api(&config.app.compatible_sdk_version)
}

/// Test-only: publish a component table the way [`ProgramModel::install`] does.
///
/// A build writes both storages in one call, so a test that publishes must write both:
/// `ets_checker::known_components` asks the model now, while `component_accepts` /
/// `known_attributes` / `systemapi_attributes` still read the checker's `thread_local`. Two
/// answers off one table would be a divergence no fixture could explain.
#[cfg(test)]
pub(crate) fn install_components_for_test(tables: ComponentTables) {
    ets_checker::set_component_attributes(tables.clone());
    MODEL.with(|cell| cell.borrow_mut().components = Some(tables));
}

/// Test-only: publish the JSON side the way [`ProgramModel::install`] does.
///
/// The two sides are separate tables, so a test that exercises `10905228` / `10905360` must
/// publish this one too. Same rule as above: the checker's `thread_local` and the model get the
/// same value, because a build writes both in one call.
#[cfg(test)]
pub(crate) fn install_builtin_style_tables_for_test(tables: BuiltinStyleTables) {
    ets_checker::set_builtin_style_tables(tables.clone());
    MODEL.with(|cell| cell.borrow_mut().style_names.tables = tables);
}

/// Test-only: record the project's `compatibleSdkVersion` the way a build does.
///
/// The production path is [`ProgramModel::remember_project_root`] → [`compatible_sdk_version`],
/// which reads `hvolt.toml`; a unit test has no project root, so it hands over the same string and
/// takes the same decode — the point is that the gate keeps reading *the model's* field instead of
/// a table of its own.
#[cfg(test)]
pub(crate) fn set_compatible_sdk_version_for_test(version: &str) {
    let level = sdk_facts::compatible_api(version);
    MODEL.with(|cell| cell.borrow_mut().compatible_sdk_version = level);
}

#[cfg(test)]
mod tests {
    /// The JSON side has to be read **whole**: `BUILDIN_STYLE_NAMES` is 902 names and
    /// `COMMON_ATTRS` 210 on this SDK (P2 analysis §1.3, recomputed by its appendix A).
    ///
    /// Both numbers are properties of the *installed* SDK, so this also states what the split
    /// promises: swap the SDK and the counts move, and this test says so instead of a fixture
    /// silently losing a `10905228`. It reads the same SDK the build reads (`sdk_root`), because
    /// there is no second copy of `components/*.json` in the tree.
    #[test]
    fn the_json_side_reads_the_reference_tables_whole() {
        let Some(sdk) = crate::sdk::manage::sdk_root() else {
            // 没有装 SDK 的机器上这两个数字无从核对。`scripts/verify.sh` 的 oracle 段同样要 SDK，
            // 所以跑门禁的机器上这条一定会真跑；这里不假装判过。
            eprintln!("no SDK installed: skipping the 902 / 210 assertion");
            return;
        };
        let (_, style_names) = crate::build::ets_assemble::read_component_attributes(&sdk);
        assert_eq!(
            style_names.sizes(),
            (902, 210),
            "BUILDIN_STYLE_NAMES / COMMON_ATTRS, see P2 analysis §1.3"
        );
    }
}
