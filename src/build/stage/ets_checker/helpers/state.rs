//! The module-global tables: what the SDK declares, which component accepts which
//! attribute, which system modules and kits exist, the dialog options and the resource
//! names.
//!
//! `program.rs` and friends publish into these through `ets_checker::set_*`; the rules read
//! them back through the query functions. The `static` cells themselves stay in the parent
//! module — this family only holds their readers and writers, which is why several of them
//! are `pub(crate)`.

use super::super::*;
use crate::build::stage::trace;

/// Publishes the names the SDK declares in the global scope.
pub(crate) fn set_global_declarations(names: std::collections::HashSet<String>) {
    GLOBAL_DECLARATIONS.with(|cell| *cell.borrow_mut() = Some(names));
}

/// `Some(true)` when the SDK declares the name globally, `None` when the set is unpublished.
/// 含 `import` 或 `export` 的文件是模块：模块顶层声明处在一个独立作用域里，不与 SDK 的
/// 全局声明冲突（`fixtures/type-redeclare` 无 import 要报 `Cannot redeclare`，
/// `fixtures/import-type-value` 有 import 就一条诊断都没有）。
pub(in crate::build::stage::ets_checker) fn is_module_source(source: &str) -> bool {
    source.lines().any(|line| {
        let text = line.trim_start();
        text.starts_with("import ") || text.starts_with("export ")
    })
}

pub(in crate::build::stage::ets_checker) fn sdk_declares(name: &str) -> Option<bool> {
    GLOBAL_DECLARATIONS.with(|cell| cell.borrow().as_ref().map(|set| set.contains(name)))
}

pub(crate) fn set_system_modules(modules: std::collections::HashSet<String>) {
    SYSTEM_MODULES.with(|cell| *cell.borrow_mut() = Some(modules));
}

pub(crate) fn set_extend_styles(names: std::collections::HashSet<String>) {
    *EXTEND_STYLES
        .get_or_init(|| std::sync::RwLock::new(std::collections::HashSet::new()))
        .write()
        .unwrap_or_else(|e| e.into_inner()) = names;
}

pub(in crate::build::stage::ets_checker) fn is_extend_style(name: &str) -> bool {
    EXTEND_STYLES
        .get()
        .and_then(|cell| cell.read().ok().map(|set| set.contains(name)))
        .unwrap_or(false)
}

pub(in crate::build::stage::ets_checker) fn resource_names_cell(
) -> &'static std::sync::RwLock<Option<ModuleResources>> {
    RESOURCE_NAMES.get_or_init(|| std::sync::RwLock::new(None))
}

/// 发布本模块的资源名表（见 `ets_assemble::publish_resource_names`）。
pub(crate) fn set_resource_names(
    table: std::collections::HashSet<(String, String)>,
    rawfiles: std::collections::HashSet<String>,
) {
    *resource_names_cell()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some((table, rawfiles));
}

/// Publishes the external component table; see `ets_assemble::read_external_components`.
pub(crate) fn set_external_components(table: ExternalMembers) {
    EXTERNAL_COMPONENTS.with(|cell| *cell.borrow_mut() = Some(table));
}

/// The members of one external component, when the SDK declared it.
pub(in crate::build::stage::ets_checker) fn external_component(
    name: &str,
) -> Option<Vec<(String, String)>> {
    EXTERNAL_COMPONENTS.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|table| table.get(name).cloned())
    })
}

/// Publishes the primitive member sets; see `ets_assemble::read_primitive_members`.
pub(crate) fn set_primitive_members(
    members: std::collections::HashMap<String, std::collections::HashSet<String>>,
) {
    PRIMITIVE_MEMBERS.with(|cell| *cell.borrow_mut() = Some(members));
}

/// `Some(true)` when the primitive has the member, `Some(false)` when it does not and the set is
/// known, `None` when the library was not read.
pub(in crate::build::stage::ets_checker) fn primitive_has_member(
    kind: &str,
    member: &str,
) -> Option<bool> {
    PRIMITIVE_MEMBERS.with(|cell| {
        let table = cell.borrow();
        let table = table.as_ref()?;
        let set = table.get(kind)?;
        // An empty set means the library declared the type but nothing was extracted from it.
        // That is missing information, not a type with no members, and reporting every member
        // read against it turns a gap in this table into a compile error on sound code.
        if set.is_empty() {
            return None;
        }
        Some(set.contains(member))
    })
}

/// Publishes the component tables; see `ets_assemble::read_component_attributes`.
pub(crate) fn set_component_attributes(tables: ComponentTables) {
    COMPONENT_ATTRIBUTES.with(|cell| *cell.borrow_mut() = Some(tables));
}

/// Publishes the JSON-side style tables; see `ets_assemble::read_component_attributes`.
///
/// Separate from [`set_component_attributes`] on purpose: `10505001` must keep judging by the
/// declarations, and one publish would let either side leak into the other's rule.
pub(crate) fn set_builtin_style_tables(tables: BuiltinStyleTables) {
    BUILTIN_STYLE_TABLES.with(|cell| *cell.borrow_mut() = Some(tables));
}

/// The children a component allows, when the SDK restricts them (`Text` accepts only `Span`,
/// `ImageSpan`, `ContainerSpan` and `SymbolSpan`).
pub(in crate::build::stage::ets_checker) fn component_children(
    component: &str,
) -> Option<Vec<String>> {
    COMPONENT_ATTRIBUTES.with(|cell| {
        let table = cell.borrow();
        table.as_ref()?.children.get(component).cloned()
    })
}

/// Every component name the SDK knows: what a `Name(` in a body may be.
pub(in crate::build::stage::ets_checker) fn known_components() -> std::collections::HashSet<String>
{
    // 整张表，不是判据内的一处：名字集合由模型回答（P1 接管）。`None`（SDK 未读）时给空集，
    // 与原先读 `COMPONENT_ATTRIBUTES` 的口径逐字相同。
    crate::build::stage::program::current(|model| {
        let Some(tables) = model.components() else {
            return std::collections::HashSet::new();
        };
        tables.attributes.keys().cloned().collect()
    })
}

/// `BUILDIN_STYLE_NAMES`: every name a `struct` may not take.
///
/// This is the **JSON** side (`component_map.js` fills it from `COMMON_ATTRS`, the three literal
/// tables and every component's `attrs`), not the declarations. Reading the declaration union
/// here instead — which is what T2 did — made the rule narrow in one direction and wide in the
/// other at the same time (P2 analysis §1.3 / §1.5):
///
/// * `paddingTop`, `marginLeft`, `windowBlur` … (16 names) live only in
///   `components/common_attrs.json`, so `struct paddingTop {}` was **not** reported;
/// * `singleLine`, `onInterceptRequest`, `stopBackPress` … (208 names) live only in the
///   declarations, so `struct singleLine {}` **was** reported while the reference accepts it.
///
/// Used by 10905228: a struct may not be named like a built-in attribute.
pub(in crate::build::stage::ets_checker) fn known_attributes() -> std::collections::HashSet<String>
{
    BUILTIN_STYLE_TABLES.with(|cell| {
        let table = cell.borrow();
        table
            .as_ref()
            .map(|tables| tables.buildin_style_names.clone())
            .unwrap_or_default()
    })
}

/// The attribute names the `systemApi: true` components lend: 10905228 exempts them.
///
/// The reference keeps a second set beside `BUILDIN_STYLE_NAMES` and asks
/// `!COMPONENT_SYSTEMAPI_NAMES.has(t)` before reporting a struct named after a built-in
/// attribute, so `struct duration {}` (an `Animator` attribute) is legal while
/// `struct renderWidth {}` (`Component3D`, `"systemApi": false`) is not.
///
/// It is read off the **JSON** side: `component_map.js` fills it from the same
/// `components/*.json` records as `BUILDIN_STYLE_NAMES`, and it used to sit in
/// [`ComponentTables`] only because that table was published first (P2 leftover 2).
pub(in crate::build::stage::ets_checker) fn systemapi_attributes(
) -> std::collections::HashSet<String> {
    BUILTIN_STYLE_TABLES.with(|cell| {
        let table = cell.borrow();
        table
            .as_ref()
            .map(|tables| tables.systemapi.clone())
            .unwrap_or_default()
    })
}

/// The parents a component may be nested in, when the SDK restricts them.
pub(in crate::build::stage::ets_checker) fn component_parents(
    component: &str,
) -> Option<Vec<String>> {
    COMPONENT_ATTRIBUTES.with(|cell| {
        let table = cell.borrow();
        table.as_ref()?.parents.get(component).cloned()
    })
}

/// `Some(true)` when the component accepts the attribute, `Some(false)` when it does not and the
/// component is known, `None` when the SDK was not read or the component is not built in.
pub(in crate::build::stage::ets_checker) fn component_accepts(
    component: &str,
    attribute: &str,
) -> Option<bool> {
    COMPONENT_ATTRIBUTES.with(|cell| {
        let table = cell.borrow();
        let tables = table.as_ref()?;
        let own = tables.attributes.get(component)?;
        Some(own.contains(attribute) || tables.common.contains(attribute))
    })
}

/// `validate_ui_syntax.js::checkComponentAttrs` — the `10905360` criterion, on the **JSON** side.
///
/// Three layers, in this order, because they disagree with the declaration side next door:
///
/// 1. the component has to be in `COMPONENT_MAP`; `None` when it is not (“no evidence”, which
///    the caller turns into `false` exactly as the reference does for an unknown component);
/// 2. it has to carry an `attrs` **key** (`has_attrs_key`): nine components have none, and the
///    reference then rejects every name — the shared tables included. A component with
///    `"attrs": []` is the other case: truthy in JS, so it keeps accepting the shared tables;
/// 3. the name is in that component's `attrs`, or in `COMMON_ATTRS`, or in one of the three
///    literal tables (`GESTURE_ATTRS` / `TRANSITION_COMMON_ATTRS` / `FOREACH_ATTRIBUTE`).
///
/// [`component_accepts`] above answers a different question — `10505001`, by the declarations —
/// and the two are 3487 / 2807 (component, name) pairs apart (P2 analysis §4). They are kept as
/// two functions on purpose: one table, one rule side (ADR §6.4).
pub(in crate::build::stage::ets_checker) fn style_accepts(
    component: &str,
    attribute: &str,
) -> Option<bool> {
    BUILTIN_STYLE_TABLES.with(|cell| {
        let table = cell.borrow();
        let tables = table.as_ref()?;
        let own = tables.attrs.get(component)?;
        if !tables.has_attrs_key.contains(component) {
            return Some(false);
        }
        Some(
            own.contains(attribute)
                || tables.common.contains(attribute)
                || tables.special.contains(attribute),
        )
    })
}

/// 发布系统模块的值名表（见 `ets_assemble::publish_system_module_symbols`）。
pub(crate) fn set_system_module_values(
    values: std::collections::HashMap<String, std::collections::HashSet<String>>,
) {
    SYSTEM_MODULE_VALUES.with(|cell| *cell.borrow_mut() = Some(values));
}

/// `Some(true)` when the module declares `symbol` in value position, `Some(false)` when it does
/// not, `None` when that module's values were not collected.
pub(in crate::build::stage::ets_checker) fn system_module_has_value(
    request: &str,
    symbol: &str,
) -> Option<bool> {
    SYSTEM_MODULE_VALUES.with(|cell| {
        let table = cell.borrow();
        let table = table.as_ref()?;
        table.get(request).map(|names| names.contains(symbol))
    })
}

/// Publishes the kit → (member → source module) map.
pub(crate) fn set_kit_members(
    map: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
) {
    KIT_MEMBERS.with(|cell| *cell.borrow_mut() = Some(map));
}

/// `@kit.ArkTS` + `util` → `@ohos.util`。
pub(crate) fn kit_member_module(kit: &str, member: &str) -> Option<String> {
    KIT_MEMBERS.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|map| map.get(kit))
            .and_then(|members| members.get(member))
            .cloned()
    })
}

/// Publishes the declared names of every system module, alongside their existence.
pub(crate) fn set_system_module_symbols(
    symbols: std::collections::HashMap<String, Option<std::collections::HashSet<String>>>,
) {
    SYSTEM_MODULE_SYMBOLS.with(|cell| *cell.borrow_mut() = Some(symbols));
}

/// `Some(true)` when the SDK's declaration of the module has the name, `Some(false)` when it does
/// not, `None` when that module's names were not collected.
pub(in crate::build::stage::ets_checker) fn system_module_has_symbol(
    request: &str,
    symbol: &str,
) -> Option<bool> {
    SYSTEM_MODULE_SYMBOLS.with(|cell| {
        let table = cell.borrow();
        let table = table.as_ref()?;
        match table.get(request)? {
            None => Some(true),
            Some(names) => Some(names.contains(symbol)),
        }
    })
}

/// `Some(true)` when the SDK declares the request, `Some(false)` when it does not, `None` when no
/// list was published.
pub(in crate::build::stage::ets_checker) fn system_module_declared(request: &str) -> Option<bool> {
    SYSTEM_MODULES.with(|cell| cell.borrow().as_ref().map(|set| set.contains(request)))
}

/// Off switch, same shape as the undefined-identifier pass (`HVOLT_SEMANTIC`).
pub(crate) fn enabled() -> bool {
    trace::enabled(trace::Switch::TypeCheck)
}

/// Names the SDK restricts to specific parents, whoever nests them.
///
/// 唯一的调用点（`nesting_violations_text` 的 `parent_restricted_names()` 链）随文本兜底一起
/// 拆除（2026-11-30）；树版 `helpers/misc/other.rs::nesting_violations` 走 `component_parents`。
/// 模型查询面按 `program.rs` 的约定先声明后接线，所以保留并标注，不留调用点。
#[allow(dead_code)]
pub(in crate::build::stage::ets_checker) fn parent_restricted_names() -> Vec<String> {
    // 同上：读的是整张 `parents` 表的键集合，由模型回答。
    crate::build::stage::program::current(|model| {
        let Some(tables) = model.components() else {
            return Vec::new();
        };
        tables.parents.keys().cloned().collect()
    })
}

/// 发布对话框选项的合法键（见 `ets_assemble::read_dialog_options`）。
pub(crate) fn set_dialog_options(names: std::collections::HashSet<String>) {
    DIALOG_OPTIONS.with(|cell| *cell.borrow_mut() = Some(names));
}

/// 上一次 [`check_with_declarations`] 是否命中过整文件级 linter 规则。
pub(crate) fn took_file_level_linter() -> bool {
    FILE_LEVEL_LINTER.with(|cell| cell.replace(false))
}
