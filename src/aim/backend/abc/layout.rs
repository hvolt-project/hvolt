//! Target physical layout shared by the writer and the item container.
//!
//! This is the `ReferenceLayout` adapter from `ABC-EVENTFLOW.md`: producer input order is
//! kept in `SkeletonProgram::units`, class children are inline, and methods use
//! `ClassItem::MethodCompByName` (UTF-16 length, then name). The string order is still
//! unresolved, so `StringEvent` is not an order input. Literal items **are** reordered: their
//! relative order is the frontend `litId` lexicographic order (see [`literal_id_order`]).

use std::collections::{BTreeMap, BTreeSet};

use super::string_table::encode_mutf8;
use super::writer::{SkeletonMethod, SkeletonProgram};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LayoutItem {
    Class(usize),
    String(String),
    Literal(usize),
    Code { class: usize, method: usize },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReferenceLayout {
    /// Physical class order as producer input ordinals, not the class-id name order.
    pub(crate) classes: Vec<usize>,
    /// Inline method order for each class in the flat compatibility vector.
    pub(crate) methods: Vec<Vec<usize>>,
    /// Physical items in target order. A class already includes its fields and methods.
    pub(crate) items: Vec<LayoutItem>,
}

impl ReferenceLayout {
    pub(crate) fn from_items(
        program: &SkeletonProgram,
        mut items: Vec<LayoutItem>,
    ) -> ReferenceLayout {
        let classes = producer_class_order(program);
        let methods = program
            .classes
            .iter()
            .map(|class| {
                let mut order: Vec<usize> = (0..class.methods.len()).collect();
                order.sort_by(|&a, &b| method_compare(&class.methods[a], &class.methods[b]));
                order
            })
            .collect();

        // Literal relative order (`MakeLiteralItems`, `assembler/assembly-emitter.cpp:600-606`).
        literal_id_order(program, &mut items);

        // Some writer names (notably a full mangled method name rather than its short name)
        // have no container item yet. Append only missing identities so their offsets resolve.
        // No StringEvent is consumed and no string order is inferred from this completion pass.
        let mut seen: BTreeSet<String> = items
            .iter()
            .filter_map(|item| match item {
                LayoutItem::String(text) => Some(text.clone()),
                _ => None,
            })
            .collect();
        for text in required_writer_strings(program) {
            if seen.insert(text.clone()) {
                items.push(LayoutItem::String(text));
            }
        }

        ReferenceLayout {
            classes,
            methods,
            items,
        }
    }
}

/// Reorder the literal items of each producer program by the frontend `litId`:
/// `RecordName + "_" + bufferIndex`, compared as a string. `MakeLiteralItems` walks
/// `Program::literalarray_table`, a `std::map<std::string, LiteralArray>`
/// (`assembler/assembly-program.h:37`), so the creation order it produces is that key's
/// lexicographic order; `bufferIndex` is the per-record `NewLiteralIndex()` sequence the
/// producer records in [`super::writer::LiteralEvent`].
///
/// The scope is **one program**, because the table belongs to a program:
/// `MakeItemsForSingleProgram` (`assembler/assembly-emitter.cpp:1351-1368`) runs once per
/// program and `AsmEmitter::EmitPrograms` (`:1371-1397`) loops over the merge list, so the
/// relative order of two different programs is the merge input order, not a sort over their
/// record names. One program is one source file, i.e. one record.
///
/// Only the **relative** order of literal items changes: every literal keeps the slot it was
/// created in, so no class, string, method or code item moves and the string order is
/// untouched. A literal with no producer event (an array no record claims) has no key and
/// keeps its creation position after every keyed literal.
fn literal_id_order(program: &SkeletonProgram, items: &mut [LayoutItem]) {
    let keys = literal_keys(program);
    let slots: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| matches!(item, LayoutItem::Literal(_)))
        .map(|(slot, _)| slot)
        .collect();
    let mut ordered: Vec<usize> = slots
        .iter()
        .map(|&slot| match items[slot] {
            LayoutItem::Literal(index) => index,
            _ => unreachable!("slot was selected as a literal"),
        })
        .collect();
    ordered.sort_by(|a, b| match (keys.get(a), keys.get(b)) {
        (Some(left), Some(right)) => left.cmp(right),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    for (slot, index) in slots.into_iter().zip(ordered) {
        items[slot] = LayoutItem::Literal(index);
    }
}

/// `(program, litId)` per literal index, from the producer's allocation events. The program
/// position is `SkeletonProgram::units` order, which is the producer input / merge-list order.
fn literal_keys(program: &SkeletonProgram) -> BTreeMap<usize, (usize, String)> {
    let mut keys = BTreeMap::new();
    for (position, unit) in program.units.iter().enumerate() {
        for event in &unit.literal_events {
            if let Some(key) = &event.literal_key {
                keys.entry(event.literal_index)
                    .or_insert_with(|| (position, key.clone()));
            }
        }
    }
    keys
}

/// Producer input / merge-list order. No page-first or path-sort replacement is applied.
pub(crate) fn producer_class_order(program: &SkeletonProgram) -> Vec<usize> {
    let mut classes: Vec<usize> = program
        .units
        .iter()
        .flat_map(|unit| unit.classes.iter().copied())
        .collect();
    // Compatibility for a manually assembled flat program. Normal construction goes through
    // `push_class`, which always creates a unit in producer input order.
    let mut seen_classes: BTreeSet<usize> = classes.iter().copied().collect();
    for index in 0..program.classes.len() {
        if seen_classes.insert(index) {
            classes.push(index);
        }
    }
    classes
}

/// `ClassItem::MethodCompByName`, `file_items.h:1167-1182`: UTF-16 length first, then name.
/// The sort is stable, so same-name overloads retain their input relative order (multiset).
pub(crate) fn method_compare(a: &SkeletonMethod, b: &SkeletonMethod) -> std::cmp::Ordering {
    a.name
        .encode_utf16()
        .count()
        .cmp(&b.name.encode_utf16().count())
        .then_with(|| a.name.cmp(&b.name))
}

/// Strings the existing writer must be able to address. This preserves its old intern
/// sequence for any identities absent from the container; it is not a reference-order model.
fn required_writer_strings(program: &SkeletonProgram) -> Vec<String> {
    let mut class_order: Vec<usize> = (0..program.classes.len()).collect();
    class_order.sort_by(|&a, &b| {
        encode_mutf8(&program.classes[a].name).cmp(&encode_mutf8(&program.classes[b].name))
    });
    let mut out = Vec::new();
    for index in class_order {
        let class = &program.classes[index];
        out.extend(class.fields.iter().map(|field| field.name.clone()));
        out.extend(class.methods.iter().map(|method| method.name.clone()));
    }
    for literal in &program.literals {
        out.extend(literal.names());
    }
    out.extend(
        program
            .foreign_classes
            .iter()
            .map(|class| class.name.clone()),
    );
    out.extend(
        program
            .foreign_methods
            .iter()
            .map(|method| method.name.clone()),
    );
    for class in &program.classes {
        for method in &class.methods {
            if let Some(code) = &method.code {
                for patch in &code.id_patches {
                    if let super::id_table::IdRef::Text(text) = &patch.reference {
                        out.push(text.clone());
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::literal::{LiteralArray, SkeletonLiteral};
    use super::super::writer::{SkeletonClass, SkeletonMethod};
    use super::*;

    #[test]
    fn method_layout_uses_utf16_length_then_name() {
        let mut class = SkeletonClass::new("L&test&;");
        class.push_method(SkeletonMethod::new("éé", 0));
        class.push_method(SkeletonMethod::new("中", 0));
        class.push_method(SkeletonMethod::new("b", 0));
        class.push_method(SkeletonMethod::new("a", 0));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        let layout = ReferenceLayout::from_items(&program, Vec::new());
        let names: Vec<&str> = layout.methods[0]
            .iter()
            .map(|&index| program.classes[0].methods[index].name.as_str())
            .collect();
        assert_eq!(names, vec!["a", "b", "中", "éé"]);
    }

    #[test]
    fn literal_items_follow_the_frontend_literal_id_order() {
        // One program carries 11 buffers, so the string order puts `_10` between `_1` and `_2`;
        // a second program keeps its own (later) program position whatever its record name is.
        let mut program = SkeletonProgram::new();
        let mut first = SkeletonClass::new("L&a-record&;");
        for index in 0..11u8 {
            let name = format!("buffer-{index}");
            first
                .literals
                .push(
                    program.push_literal(SkeletonLiteral::Tagged(LiteralArray::of_names(&[
                        name.as_str()
                    ]))),
                );
        }
        program.push_class(first);
        let later = program.push_literal(SkeletonLiteral::Tagged(LiteralArray::of_names(&[
            "later-program",
        ])));
        let mut second = SkeletonClass::new("L&b-record&;");
        second.literals.push(later);
        program.push_class(second);

        let items: Vec<LayoutItem> = (0..program.literals.len())
            .map(LayoutItem::Literal)
            .collect();
        let layout = ReferenceLayout::from_items(&program, items);
        let literal_order: Vec<usize> = layout
            .items
            .iter()
            .filter_map(|item| match item {
                LayoutItem::Literal(index) => Some(*index),
                _ => None,
            })
            .collect();
        let mut expected: Vec<usize> = vec![0, 1, 10, 2, 3, 4, 5, 6, 7, 8, 9];
        expected.push(later);
        assert_eq!(literal_order, expected);
        assert_eq!(
            program.units[0].literal_events[10].literal_key.as_deref(),
            Some("a-record_10")
        );
    }

    #[test]
    fn producer_unit_order_is_not_replaced_by_class_name_order() {
        let mut program = SkeletonProgram::new();
        program.push_class(SkeletonClass::new("L&z-first-input&;"));
        program.push_class(SkeletonClass::new("L&a-second-input&;"));
        let layout = ReferenceLayout::from_items(&program, Vec::new());
        assert_eq!(layout.classes, vec![0, 1]);
        assert_eq!(program.units[0].program_ordinal, 0);
        assert_eq!(program.units[1].program_ordinal, 1);
    }
}
