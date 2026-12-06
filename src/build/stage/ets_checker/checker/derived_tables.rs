//! C9 — the `Checker`'s declaration/member derived tables, in one place, with two bases.
//!
//! Every field of [`Checker`] that `new_checker` computes from the parsed program is a pure
//! function of it; this module collects those functions behind one struct so the two bases can
//! be swapped and compared field by field:
//!
//! * [`DerivedTables::from_program`] (this file) calls the existing `oxc` helpers unchanged —
//!   the default build keeps exactly the tables it had, computed by exactly the same functions;
//! * [`DerivedTables::from_tree`] (`--features syntax`, `typed.rs`) answers the same tables from
//!   the typed tree (`crate::syntax`), the second base. It reads declarations, members and
//!   signatures through the facade (`Item` / `Member` / `Parameter` / `Ty`) and the C0 walker,
//!   never through source text.
//!
//! The two were held equal by `derived_tables_gate.rs` before the syntax arm started reading the
//! typed answer (the same order C6 used: build both, compare, then switch).
//!
//! ## What moved here, and what did not
//!
//! Only the program-derived tables moved. `declarations` (from `FileModel`), `index_signatures`
//! and `shadowed_imports` are source-only reads and stay where they were; so do `data_fields`,
//! `every_data_field`, `style_names`, `default_system_imports` and the walk-time accumulators,
//! which are not functions of the parsed program.
//!
//! `private_members` / `protected_members` are new to this struct: `rules/heritage.rs` used to
//! compute them privately from `ctx.program` at each of its two read sites. They are plain
//! class-member tables, so they belong with the other member tables — that is the "symbol table
//! needs instance bindings" half of the C9 施工单.

use super::super::*;
use super::inference::DeclaredShapes;

/// Every table `new_checker` derives from the parsed program.
///
/// Field types are the `Checker` field types verbatim, so moving a table here changes no
/// consumer. The constructor order is the `new_checker` construction order (which was the
/// pre-split inline order), and [`from_program`](DerivedTables::from_program) calls the same
/// functions in the same order, so the default build is byte-identical.
pub(crate) struct DerivedTables {
    pub(crate) unannotated_fns: std::collections::BTreeSet<String>,
    pub(crate) instances: std::collections::HashMap<String, String>,
    pub(crate) extended_classes: std::collections::HashSet<String>,
    pub(crate) fn_returns: std::collections::HashMap<String, String>,
    pub(crate) generic_arity: std::collections::HashMap<String, usize>,
    pub(crate) class_member_types:
        std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    pub(crate) class_names: std::collections::BTreeSet<String>,
    pub(crate) arity: std::collections::HashMap<String, (usize, usize)>,
    pub(crate) member_types:
        std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    pub(crate) optional_members:
        std::collections::HashMap<String, std::collections::HashSet<String>>,
    pub(crate) argument_types: std::collections::HashMap<String, Vec<String>>,
    pub(crate) parameter_types: std::collections::HashMap<String, Vec<String>>,
    pub(crate) array_elements: std::collections::HashMap<String, String>,
    pub(crate) enums: std::collections::HashSet<String>,
    pub(crate) any_locals: std::collections::HashSet<String>,
    pub(crate) merged_types: std::collections::HashSet<String>,
    pub(crate) method_parameter_types: std::collections::HashMap<String, Vec<String>>,
    pub(crate) members: std::collections::HashMap<String, std::collections::HashSet<String>>,
    pub(crate) statics: std::collections::HashMap<String, std::collections::HashSet<String>>,
    pub(crate) entries: std::collections::HashSet<String>,
    pub(crate) structs: std::collections::HashSet<String>,
    pub(crate) v2_classes: std::collections::HashSet<String>,
    pub(crate) observed_v2_classes: std::collections::HashSet<String>,
    // Read only by the gated `oxc` reference-arm rule (`declaration_rules.rs`) and by the C9
    // typed-vs-oxc table gate; the typed production path fills it but never reads it, so the
    // typed build needs the allowance until X5 deletes the reference arm.
    #[allow(dead_code)]
    pub(crate) module_functions: std::collections::HashSet<usize>,
    pub(crate) shapes: DeclaredShapes,
    /// Class -> the members it declares `private`.
    pub(crate) private_members:
        std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// Class -> the members it declares `protected`.
    pub(crate) protected_members:
        std::collections::HashMap<String, std::collections::HashSet<String>>,
}

impl DerivedTables {
    /// The typed base (`--features syntax`). `None` = this source has no usable typed tree
    /// (parse failure or recovery regions non-empty); the caller then keeps the `oxc` answer —
    /// "the tree did not answer" is never read as "the table is empty".
    /// The gate's raw typed arm (`tests.rs` is its only caller).
    #[cfg(feature = "syntax")]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn from_tree(source: &str) -> Option<DerivedTables> {
        // The typed arm parses the **original** source and skips what the checker's view blanked
        // (see `typed.rs`); it needs the view to know which bytes those are.
        let view = parser_view(source);
        Self::from_tree_with_view(source, &view)
    }

    /// The tables the syntax arm reads, for **the view that arm actually parsed**.
    ///
    /// The entry tries two views (`parser_view`, then `parser_view_without_bodies`); when the
    /// first does not parse, the `oxc` arm's tables come from the second, and the typed arm must
    /// be masked by the same one — otherwise the two bases answer about different texts
    /// (C14's gate measured exactly that on the five files whose first view fails).
    #[cfg(feature = "syntax")]
    pub(crate) fn from_tree_with_view(source: &str, view: &str) -> Option<DerivedTables> {
        typed::tables_from_tree(source, view)
    }
}

#[cfg(all(test, feature = "syntax"))]
mod tests;
#[cfg(feature = "syntax")]
pub(in crate::build::stage::ets_checker) mod typed;
