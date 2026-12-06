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
    /// The `oxc` base: the helpers `new_checker` used before this module existed, called in the
    /// same order.
    #[cfg(any(test, not(feature = "typed-checker")))]
    pub(crate) fn from_program(program: &Program<'_>, source: &str) -> DerivedTables {
        let (private_members, protected_members) = private_member_tables(program);
        DerivedTables {
            unannotated_fns: unannotated_functions(program),
            instances: instance_bindings(program),
            extended_classes: extended_classes(program),
            fn_returns: function_return_types(program),
            generic_arity: generic_function_arity(program),
            class_member_types: class_member_types(program),
            class_names: class_names(program),
            arity: declared_arity(program),
            member_types: interface_member_types(program),
            optional_members: optional_members(program),
            argument_types: {
                let known = interface_member_types(program);
                function_parameter_named_types(program, &known)
            },
            parameter_types: function_parameter_types(program),
            array_elements: array_element_types(program),
            enums: enum_names(program),
            any_locals: any_typed_locals(program),
            merged_types: declaration_merges(program)
                .into_iter()
                .map(|(name, _)| name)
                .collect(),
            method_parameter_types: method_parameter_types(program),
            members: class_members(program),
            statics: static_members(program),
            entries: entry_classes(program),
            structs: struct_names(program, source),
            v2_classes: v2_classes(program),
            observed_v2_classes: observed_v2_classes(program),
            module_functions: module_scope_function_declarations(program),
            shapes: declared_shapes(program),
            private_members,
            protected_members,
        }
    }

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

    /// The tables the **syntax arm reads**: the typed answer for every declaration / member
    /// table, with `DeclaredShapes` (`shapes.types` / `shapes.values` / `shapes.fields`, C10's
    /// type-reading table) still taken from the `oxc` base.
    ///
    /// `members` / `member_types` carry interface `extends` inheritance, and that half is the
    /// typed base's since the facade learned `Item::extends_type_clause` (`typed.rs` runs the
    /// same eight-round closure as the two `oxc` helpers). `DeclaredShapes` stays on `oxc`
    /// because it is a type table (annotations / initialisers / class fields), not a
    /// declaration / member table — C10's territory.
    #[cfg(feature = "syntax")]
    #[cfg(any(test, not(feature = "typed-checker")))]
    pub(crate) fn from_tree_with_oxc_shapes(
        program: &Program<'_>,
        source: &str,
        view: &str,
    ) -> DerivedTables {
        match typed::tables_from_tree(source, view) {
            // Every table is the typed base's answer now: C10 closed the last one,
            // `DeclaredShapes`. The `oxc` base is the fallback for an unavailable tree.
            Some(tables) => tables,
            None => DerivedTables::from_program(program, source),
        }
    }
}

/// Classes of this file, with their `private` / `protected` member names.
///
/// Moved verbatim from `rules/heritage.rs` (`PrivateMemberAccess` / `ProtectedMemberAccess` used
/// to call it per rule); the two rules now read these tables through `CheckCtx`.
#[cfg(any(test, not(feature = "typed-checker")))]
fn private_member_tables(
    program: &Program<'_>,
) -> (
    std::collections::HashMap<String, std::collections::HashSet<String>>,
    std::collections::HashMap<String, std::collections::HashSet<String>>,
) {
    struct Collect(
        std::collections::HashMap<String, std::collections::HashSet<String>>,
        std::collections::HashMap<String, std::collections::HashSet<String>>,
    );
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let set = self.0.entry(id.name.to_string()).or_default();
                for element in &it.body.body {
                    let (key, accessibility) = match element {
                        ClassElement::PropertyDefinition(property) => {
                            (&property.key, property.accessibility)
                        }
                        ClassElement::MethodDefinition(method) => {
                            (&method.key, method.accessibility)
                        }
                        _ => continue,
                    };
                    if accessibility == Some(oxc_ast::ast::TSAccessibility::Protected) {
                        if let Some(name) = key.static_name() {
                            self.1
                                .entry(id.name.to_string())
                                .or_default()
                                .insert(name.to_string());
                        }
                        continue;
                    }
                    if accessibility != Some(oxc_ast::ast::TSAccessibility::Private) {
                        continue;
                    }
                    if let Some(name) = key.static_name() {
                        set.insert(name.to_string());
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(Default::default(), Default::default());
    collect.visit_program(program);
    (collect.0, collect.1)
}

#[cfg(all(test, feature = "syntax"))]
mod tests;
#[cfg(feature = "syntax")]
pub(in crate::build::stage::ets_checker) mod typed;
