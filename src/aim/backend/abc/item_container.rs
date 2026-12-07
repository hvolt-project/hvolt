//! Stock item creation plus the target `ReferenceLayout` used for shared ids.
//!
//! The creation half retains the 13.0.1.0 `MakeXxxItems` phases and lazy dedup maps. Every
//! `IndexedItem` still receives a global stamp, which is useful for identity and for comparing
//! the stock algorithm with the target. It is **not** the target id order.
//!
//! The target half follows `ABC-EVENTFLOW.md`:
//!
//! * `SkeletonProgram::units` preserves producer input / merge-list order;
//! * a class owns field and method children, and `UpdateOrderIndexes` visits those children
//!   immediately after the class (`file_item_container.cpp:531-556`);
//! * methods use `ClassItem::MethodCompByName`: UTF-16 name length, then name
//!   (`file_items.h:1167-1182`);
//! * `RebuildIndexSection` ranks referenced items by their layout `order_index`, so writer id
//!   order and physical item-offset order agree (203/203 reference files, 18,557 entries).
//!
//! `layout.rs` owns the shared `ReferenceLayout` value. This module constructs it from the
//! creation events, then both this container and `writer::write_program` consume it. Literal
//! provenance **is** an order input (the `litId` key, `layout.rs::literal_id_order`); string
//! provenance is recorded in `SkeletonUnit` but not substituted here, because no
//! text/declaration/first-reference formula reproduces the reference order.
//!
//! The creation half runs the phases of `MakeItemsForSingleProgram`
//! (`assembler/assembly-emitter.cpp:1351-1368`) once per program, and a program is one
//! `SkeletonUnit` (one source file, one record): `EmitMergedAbcJob` hands `EmitPrograms` one
//! `pandasm::Program` per source file (`es2panda/aot/emitFiles.cpp:105-118`,
//! `es2panda/compiler/core/compileQueue.cpp:222`). Two phase-level deviations are measured
//! and deliberately **not** taken, because both move the reference agreement backwards
//! (`ABC-LITPHASE.md` §5): moving `MakeStringItems`' `program.strings` pass to the front of each
//! program gives `order S/M/L = 151/4/0` (from 967/429/294), and making the literal phase
//! module-wide instead of per program gives `470/422/7`.

use std::collections::BTreeMap;

use super::id_table::IdKind;
use super::layout::{producer_class_order, LayoutItem, ReferenceLayout};
use super::writer::SkeletonProgram;

/// `IndexType` (`libpandafile/file_items.h:154-167`). Only the first four are 16-bit tables;
/// `LineNumberProg` is the separate 32-bit index. `None` items never enter any index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IndexType {
    Class,
    MethodStringLiteral,
    Field,
    Proto,
    LineNumberProg,
    None,
}

/// The item kinds the container creates. Each maps to a `panda_file` item class; the
/// `IndexType` it reports is what decides which table (if any) it can enter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemKind {
    PrimitiveType,
    Class,
    ForeignClass,
    String,
    Field,
    ForeignField,
    Method,
    ForeignMethod,
    Proto,
    LiteralArray,
    Code,
    DebugInfo,
    LineNumberProgram,
}

impl ItemKind {
    /// `GetIndexType()` of the corresponding item class.
    fn index_type(self) -> IndexType {
        match self {
            ItemKind::PrimitiveType | ItemKind::Class | ItemKind::ForeignClass => IndexType::Class,
            ItemKind::String
            | ItemKind::Method
            | ItemKind::ForeignMethod
            | ItemKind::LiteralArray => IndexType::MethodStringLiteral,
            ItemKind::Field | ItemKind::ForeignField => IndexType::Field,
            ItemKind::Proto => IndexType::Proto,
            ItemKind::LineNumberProgram => IndexType::LineNumberProg,
            // CodeItem and DebugInfoItem derive from BaseItem, not IndexedItem
            // (`file_items.h:699`, `:1335`): they take no global stamp and no index.
            ItemKind::Code | ItemKind::DebugInfo => IndexType::None,
        }
    }

    /// `IsForeign()` — foreign items live in `foreign_items_`, laid out before every regular
    /// item (`file_item_container.cpp:465-472`).
    fn is_foreign(self) -> bool {
        matches!(
            self,
            ItemKind::ForeignClass | ItemKind::ForeignField | ItemKind::ForeignMethod
        )
    }

    /// `ItemRank` for `ReLayout` (`file_items.h:87-91`): class `0x2`, string `0x1`, else `0x0`.
    fn relayout_rank(self) -> u8 {
        match self {
            ItemKind::Class | ItemKind::ForeignClass => 0x2,
            ItemKind::String => 0x1,
            _ => 0x0,
        }
    }
}

/// One created item: its global creation stamp and the facts the layout/index steps read.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    /// `item_global_index_` (`file_items.cpp:190-196`): stock construction identity. The
    /// target shared table reads `order_index`, not this stamp.
    pub(crate) global_index: u32,
    pub(crate) kind: ItemKind,
    /// `NeedsEmit()` — primitives and (API 12+) proto/field indexes emit nothing.
    pub(crate) needs_emit: bool,
    /// `OrderIndex`, assigned by `UpdateOrderIndexes` (`file_item_container.cpp:531-556`).
    pub(crate) order_index: u32,
    /// Absolute offset, assigned by `ComputeLayout`.
    pub(crate) offset: u32,
    /// Identity used by the dedup maps and the stamp lookups (text / name / literal index).
    pub(crate) key: String,
    /// Inline owner for fields and methods (`ClassItem::AddField` / `AddMethod`).
    pub(crate) parent: Option<u32>,
    /// Class children visited immediately after the class by `UpdateOrderIndexes`.
    pub(crate) children: Vec<u32>,
}

/// The `ItemContainer`: items in creation order, the dedup maps, and the layout/index results.
#[derive(Clone, Debug, Default)]
pub(crate) struct ItemContainer {
    /// `items_` + `foreign_items_` merged in creation order (the global stamp is the index).
    items: Vec<Item>,
    string_map: BTreeMap<String, u32>,
    class_map: BTreeMap<String, u32>,
    literalarray_map: BTreeMap<usize, u32>,
    method_map: BTreeMap<(String, String), u32>,
    method_name_map: BTreeMap<String, u32>,
    method_item_map: BTreeMap<(usize, usize), u32>,
    code_map: BTreeMap<(usize, usize), u32>,
    code_locations: BTreeMap<u32, (usize, usize)>,
    proto_map: BTreeMap<String, u32>,
    primitive_type_map: BTreeMap<u8, u32>,
    /// The shared `METHOD_STRING_LITERAL` table after `RebuildIndexSection`: item stamps in
    /// target layout order, the position being the id.
    index: Vec<u32>,
    /// Target physical layout, shared verbatim with `writer::write_program`.
    reference_layout: ReferenceLayout,
    /// Item stamps in target physical order, including class children inline.
    layout_items: Vec<u32>,
}

/// The 13 primitive `TypeId`s `CreatePrimitiveTypes` inserts, in source order
/// (`assembly-emitter.cpp:58-70`). `TAGGED` is `0x0E` (`any`).
const PRIMITIVE_TYPES: [u8; 13] = [
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0E,
];

/// `TypeId::REFERENCE` (`types.yaml`): a reference type resolves to a class item, not a
/// primitive.
const TYPE_REFERENCE: u8 = 0x0D;

impl ItemContainer {
    /// Take the next global stamp and record an item (`IndexedItem::IndexedItem` +
    /// `CreateItem`/`GetOrInsert`, `file_item_container.cpp:142-162`).
    fn create(&mut self, kind: ItemKind, needs_emit: bool, key: String) -> u32 {
        let global_index = self.items.len() as u32;
        self.items.push(Item {
            global_index,
            kind,
            needs_emit,
            order_index: 0,
            offset: 0,
            key,
            parent: None,
            children: Vec::new(),
        });
        global_index
    }

    /// Create an inline class child (`ClassItem::AddField` / `AddMethod`).
    fn create_child(&mut self, parent: u32, kind: ItemKind, key: String) -> u32 {
        let stamp = self.create(kind, true, key);
        self.items[stamp as usize].parent = Some(parent);
        self.items[parent as usize].children.push(stamp);
        stamp
    }

    /// `GetOrCreateStringItem` (`file_item_container.cpp:186-194`): a class of the same name
    /// returns its inline name item; otherwise dedupe through `string_map_`.
    pub(crate) fn get_or_create_string(&mut self, text: &str) -> u32 {
        if let Some(&stamp) = self.class_map.get(text) {
            // The class's name StringItem was created right after the class item.
            return stamp + 1;
        }
        if let Some(&stamp) = self.string_map.get(text) {
            return stamp;
        }
        let stamp = self.create(ItemKind::String, true, text.to_string());
        self.string_map.insert(text.to_string(), stamp);
        stamp
    }

    /// `GetOrCreateClassItem` (`file_item_container.cpp:176-179`). `BaseClassItem`'s ctor
    /// (`file_items.h:1024-1027`) constructs the `TypeItem` base first (one stamp) then the
    /// inline `name_` `StringItem` (the next stamp).
    pub(crate) fn get_or_create_class(&mut self, descriptor: &str) -> u32 {
        if let Some(&stamp) = self.class_map.get(descriptor) {
            return stamp;
        }
        let stamp = self.create(ItemKind::Class, true, descriptor.to_string());
        self.class_map.insert(descriptor.to_string(), stamp);
        // The inline name string takes the next stamp. It is a real `StringItem` (so a body
        // naming the descriptor resolves to it, `GetOrCreateStringItem` :188-191), but it is
        // written inside the class item, not as a separate `items_` entry.
        let name_stamp = self.create(ItemKind::String, true, descriptor.to_string());
        self.string_map.insert(descriptor.to_string(), name_stamp);
        stamp
    }

    /// `GetOrCreateForeignClassItem` (`file_item_container.cpp:181-184`).
    pub(crate) fn get_or_create_foreign_class(&mut self, descriptor: &str) -> u32 {
        if let Some(&stamp) = self.class_map.get(descriptor) {
            return stamp;
        }
        let stamp = self.create(ItemKind::ForeignClass, true, descriptor.to_string());
        self.class_map.insert(descriptor.to_string(), stamp);
        let name_stamp = self.create(ItemKind::String, true, descriptor.to_string());
        self.string_map.insert(descriptor.to_string(), name_stamp);
        stamp
    }

    /// `GetOrCreateLiteralArrayItem` (`file_item_container.cpp:196-199`), keyed by the literal's
    /// index in [`SkeletonProgram::literals`].
    pub(crate) fn get_or_create_literal_array(&mut self, index: usize) -> u32 {
        if let Some(&stamp) = self.literalarray_map.get(&index) {
            return stamp;
        }
        let stamp = self.create(ItemKind::LiteralArray, true, index.to_string());
        self.literalarray_map.insert(index, stamp);
        stamp
    }

    /// `GetOrCreatePrimitiveTypeItem` (`file_item_container.cpp:237-240`); `NeedsEmit=false`
    /// (`PrimitiveTypeItem` ctor, `file_items.h:423-431`).
    fn get_or_create_primitive_type(&mut self, code: u8) -> u32 {
        if let Some(&stamp) = self.primitive_type_map.get(&code) {
            return stamp;
        }
        let stamp = self.create(ItemKind::PrimitiveType, false, code.to_string());
        self.primitive_type_map.insert(code, stamp);
        stamp
    }

    /// `GetTypeItem` (`assembly-emitter.cpp:1504-1529`): a primitive resolves to the existing
    /// `PrimitiveTypeItem`; an array type to a `ForeignClassItem`; a reference to a class item.
    fn get_type_item(&mut self, code: u8, name: Option<&str>) -> u32 {
        if code != TYPE_REFERENCE {
            return self.get_or_create_primitive_type(code);
        }
        let descriptor = name.unwrap_or("L_GLOBAL;");
        if descriptor.starts_with('[') {
            self.get_or_create_foreign_class(descriptor)
        } else if self.class_map.contains_key(descriptor) {
            self.get_or_create_class(descriptor)
        } else {
            self.get_or_create_foreign_class(descriptor)
        }
    }

    /// `GetOrCreateProtoItem` (`file_item_container.cpp:226-230`), deduped by `ProtoKey`
    /// (shorty + reference types, `:1059-1083`). API 12+ sets `NeedsEmit=false`
    /// (`ProtoItem` ctor, `file_items.cpp:501-518`).
    fn get_or_create_proto(
        &mut self,
        ret: (u8, Option<&str>),
        params: &[(u8, Option<&str>)],
    ) -> u32 {
        let mut key = format!("{}:{}", ret.0, ret.1.unwrap_or(""));
        for (code, name) in params {
            key.push_str(&format!(",{code}:{}", name.unwrap_or("")));
        }
        if let Some(&stamp) = self.proto_map.get(&key) {
            return stamp;
        }
        // The reference types are resolved (and so created) before the proto item, exactly as
        // `ProtoKey`'s ctor walks them (`file_item_container.cpp:1059-1074`).
        self.get_type_item(ret.0, ret.1);
        for (code, name) in params {
            self.get_type_item(*code, *name);
        }
        let stamp = self.create(ItemKind::Proto, false, key.clone());
        self.proto_map.insert(key, stamp);
        stamp
    }

    /// `CreatePrimitiveTypes` (`assembly-emitter.cpp:55-72`): the 13 primitives, first items.
    fn create_primitive_types(&mut self) {
        for code in PRIMITIVE_TYPES {
            self.get_or_create_primitive_type(code);
        }
    }

    /// Build the container from a whole module.
    ///
    /// `MakeItemsForSingleProgram` (`runtime_core/assembler/assembly-emitter.cpp:1353-1370`)
    /// runs its **five** phases once per `Program`; `EmitPrograms` (`:1394-1450`) loops the
    /// merge list into **one** `ItemContainer`, so the phases repeat per program while the
    /// creation counter is shared by the module. A program is one `SkeletonUnit` here: one
    /// source file, one record.
    ///
    /// Phases per program, in the source's order (upstream70, the version the reference was
    /// built with): `MakeArrayTypeItems` → `MakeRecordItems` → `MakeFunctionItems` →
    /// `MakeLiteralItems` → `MakeRecordAnnotations`, then
    /// `MakeFunctionDebugInfoAndAnnotations` (Code/DebugInfo, and the body strings it creates
    /// while walking each `func.ins`) after **every** program (`:1418-1425`).
    ///
    /// `MakeStringItems` is **not** one of them: it is called only by the single-program
    /// `Emit` (`:1462`), and `EmitPrograms` clears `prog->strings` (`:1411`). The six-phase
    /// list that put it first is the 13.0.1.0 sequence, and taking it would put every body
    /// string in front of the record items (`A-BUCKET-SOURCE.md` §2).
    ///
    /// The literal phase is phase 5 and it walks the program's whole `literalarray_table`
    /// (`std::map<std::string, LiteralArray>`, `assembly-program.h:37`), so the array items and
    /// their content strings are created in frontend `litId` order — not in the record's
    /// allocation order. See [`literal_table_order`].
    pub(crate) fn build(program: &SkeletonProgram) -> ItemContainer {
        let mut container = ItemContainer::default();

        // `CreatePrimitiveTypes` (:55-72), before the phases.
        container.create_primitive_types();

        // Phase 2, `MakeArrayTypeItems` (:743-750): the foreign array-type classes, before records.
        for class in &program.foreign_classes {
            container.get_or_create_foreign_class(&class.name);
        }

        let mut assigned: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        // `MakeItemsForSingleProgram` (`assembler/assembly-emitter.cpp:1353-1370`) runs its
        // phases once per **program**: `MakeRecordItems` creates every record of the program's
        // `record_table` before `MakeFunctionItems` creates any of its functions, and
        // `MakeLiteralItems` walks the program's whole `literalarray_table` after them. A
        // program is one `SkeletonUnit`; the merge-level annotation records join the first file
        // unit (`with_module_records`), so their class items are created in that unit's record
        // phase — before its function/literal phases — exactly as the producer creates them.
        for unit_classes in unit_class_groups(program) {
            // Phase 3, `MakeRecordItems` / `HandleRecord` (:852-881): the class item + its name,
            // source_file, super class, then per field a name string + type item + `FieldItem`.
            for &class_index in &unit_classes {
                let class = &program.classes[class_index];
                container.get_or_create_class(&class.name);
                if let Some(source_file) = &class.source_file {
                    container.get_or_create_string(source_file);
                }
                if let Some(super_name) = &class.super_name {
                    if container.class_map.contains_key(super_name) {
                        container.get_or_create_class(super_name);
                    } else {
                        container.get_or_create_foreign_class(super_name);
                    }
                }
                let class_stamp = container.class_map[&class.name];
                for field in &class.fields {
                    container.get_or_create_string(&field.name);
                    container.get_type_item(field.type_code, field.type_name.as_deref());
                    container.create_child(class_stamp, ItemKind::Field, field.name.clone());
                }
            }

            // Phase 4, `MakeFunctionItems` (:1038-1088): `function_table` is a `std::map`, so
            // methods are created in mangled-name order. Foreign methods share that table (:1029).
            for &class_index in &unit_classes {
                let class = &program.classes[class_index];
                let class_stamp = container.class_map[&class.name];
                let mut methods: Vec<(usize, &super::writer::SkeletonMethod)> =
                    class.methods.iter().enumerate().collect();
                methods.sort_by(|(_, a), (_, b)| a.name.cmp(&b.name));
                for (method_index, method) in methods {
                    // `GetMethodName` (`assembler/assembly-emitter.cpp:905-916`) creates the name
                    // string before the proto and the method item; `GetItemName` (`:1909-1919`)
                    // only shortens a name that carries a `PARSE_AREA_MARKER = '.'`.
                    container.get_or_create_string(&method_short_name(&method.name));
                    let params: Vec<(u8, Option<&str>)> = method
                        .params
                        .iter()
                        .map(|p| (p.code, p.name.as_deref()))
                        .collect();
                    // `HandleFunctionParams` (`assembler/assembly-emitter.cpp:959-977`) resolves
                    // every declared parameter's type item **before** the local-variable pass runs;
                    // `GetOrCreateProtoItem` resolves the same items again inside
                    // `CreateMethodItem`, and they are deduped, so spending them here only fixes
                    // their position in the creation order.
                    for (code, name) in &params {
                        container.get_type_item(*code, *name);
                    }
                    // `HandleFunctionLocalVariables` (`:979-1001`): one `StringItem` per
                    // `func.local_variable_debug` entry, and one `"any"` for the entry's signature
                    // type. `func.IsParameter(reg)` is `reg >= regs_num`, and `regs_num` is
                    // `TotalRegsNum()` -- every register the function allocated -- so no entry is
                    // a parameter and every entry creates both strings. Later calls are dedup
                    // hits; the **first** creation is what fixes the item's position.
                    for name in &method.local_variable_debug {
                        container.get_or_create_string(name);
                        container.get_or_create_string("any");
                    }
                    container.get_or_create_proto(
                        (method.return_type.code, method.return_type.name.as_deref()),
                        &params,
                    );
                    let owner = method
                        .owner_record
                        .clone()
                        .unwrap_or_else(|| class.name.clone());
                    let stamp =
                        container.create_child(class_stamp, ItemKind::Method, method.name.clone());
                    container
                        .method_map
                        .insert((owner, method.name.clone()), stamp);
                    container
                        .method_name_map
                        .entry(method.name.clone())
                        .or_insert(stamp);
                    container
                        .method_item_map
                        .insert((class_index, method_index), stamp);
                    if let Some(source_file) = &method.source_file {
                        container.get_or_create_string(source_file);
                    }
                    if let Some(source_code) = &method.source_code {
                        container.get_or_create_string(source_code);
                    }
                }
            }

            // Phase 5, `MakeLiteralItems` (:604-746): loop 1 creates every literal array item of
            // the program's `literalarray_table`, loop 2 fills the contents (where each string
            // value's content string is created, `CreateLiteralItem` → `:186`). The table is a
            // `std::map`, so both loops walk it in `litId` order. One table per program: any
            // class of the unit resolves the same unit's events.
            if let Some(&class_index) = unit_classes.first() {
                let table_order = literal_table_order(program, class_index);
                for &index in &table_order {
                    container.get_or_create_literal_array(index);
                    assigned.insert(index);
                }
                for &index in &table_order {
                    if let Some(literal) = program.literals.get(index) {
                        for name in literal.names() {
                            container.get_or_create_string(&name);
                        }
                    }
                }
            }

            // Phase 6, `MakeRecordAnnotations` (:1133-1219): our records carry no annotations.
        }

        // A literal no record claims is still in `literalarray_table`; it is created after the
        // programs' literal phases, in index order.
        for index in 0..program.literals.len() {
            if !assigned.contains(&index) {
                container.get_or_create_literal_array(index);
            }
        }
        for index in 0..program.literals.len() {
            if !assigned.contains(&index) {
                if let Some(literal) = program.literals.get(index) {
                    for name in literal.names() {
                        container.get_or_create_string(&name);
                    }
                }
            }
        }

        // Foreign methods not bound to a local record (the declaration view's foreign calls).
        let mut foreign_methods: Vec<&super::writer::SkeletonForeignMethod> =
            program.foreign_methods.iter().collect();
        foreign_methods.sort_by(|a, b| a.name.cmp(&b.name));
        for method in foreign_methods {
            if container.method_name_map.contains_key(&method.name) {
                continue;
            }
            container.get_or_create_string(&method_short_name(&method.name));
            let stamp = container.create(ItemKind::ForeignMethod, true, method.name.clone());
            container
                .method_map
                .insert((method.class.clone(), method.name.clone()), stamp);
            container
                .method_name_map
                .entry(method.name.clone())
                .or_insert(stamp);
        }

        // Body-referenced strings are created where `AddBytecodeIndexDependencies` creates them:
        // by walking `func.ins` (`assembler/assembly-emitter.cpp:540-592`), where every
        // `STRING_ID` instruction calls `GetOrCreateStringItem(insn->GetId(0))` at its own
        // position. A body's string items are therefore created in **instruction order**, and
        // the enclosing walk is `program.function_table` (`std::map` over the mangled name,
        // `assembler/assembly-program.h:35`, `assembly-emitter.cpp:1038-1043`), reproduced by
        // the sort below.
        //
        // Nothing else creates them. The merged path never runs `MakeStringItems`:
        // `EmitPrograms` clears `prog->strings` (`:1411`), so that table never reaches an item,
        // and the reference has no module tail of unreferenced string items either. A name a
        // body does not name with an operand is a name the producer does not create at that
        // point.
        //
        // A generated body carries its own sequence: the encoder appends one `IdPatch` per id
        // operand while it emits the instruction (`body/encode.rs`), so the `IdRef::Text`
        // patches sorted by `at` are the producer's creation order. A body with no generated
        // stream (degraded, or no body at all) names nothing here, exactly as an empty
        // `func.ins` would. The operands it is missing are counted by
        // `LowerReport::string_gap_bodies`; they are never placed by a fallback order, because
        // the AIM walk order is not the producer's instruction order.
        //
        // The *position* of this block is unchanged on purpose: the reference file's string items
        // sit after every class, method and literal item, and `ABC-LITPHASE.md` §4.1 measured that
        // moving this pass to the front of each program drops `order S/M/L` to 151/4/0.
        for class_index in producer_class_order(program) {
            let class = &program.classes[class_index];
            let mut methods: Vec<&super::writer::SkeletonMethod> = class.methods.iter().collect();
            methods.sort_by(|a, b| a.name.cmp(&b.name));
            for method in methods {
                let Some(code) = &method.code else {
                    continue;
                };
                let mut patches: Vec<&super::id_table::IdPatch> = code
                    .id_patches
                    .iter()
                    .filter(|patch| matches!(&patch.reference, super::id_table::IdRef::Text(_)))
                    .collect();
                patches.sort_by_key(|patch| patch.at);
                for patch in patches {
                    if let super::id_table::IdRef::Text(text) = &patch.reference {
                        container.get_or_create_string(text);
                    }
                }
            }
        }

        // `MakeFunctionDebugInfoAndAnnotations` (:1220-1243), after every program: a CodeItem per
        // body (and DebugInfo). CodeItem/DebugInfoItem are BaseItem, not IndexedItem: no global
        // stamp, no index. They are modelled as needs_emit items carrying no stamp so
        // ReLayout/ComputeLayout see them.
        for class_index in producer_class_order(program) {
            let class = &program.classes[class_index];
            for (method_index, method) in class.methods.iter().enumerate() {
                if method.code.is_some() {
                    let stamp = container.create(ItemKind::Code, true, method.name.clone());
                    container
                        .code_map
                        .insert((class_index, method_index), stamp);
                    container
                        .code_locations
                        .insert(stamp, (class_index, method_index));
                }
            }
        }

        container.build_reference_layout(program);
        container.update_order_indexes();
        container
    }

    /// Creation stamp of a method item, by its filed (mangled) name.
    pub(crate) fn stamp_of_method(&self, name: &str) -> Option<u32> {
        self.method_name_map.get(name).copied()
    }

    /// Creation stamp by full `(owner record, mangled name)` identity.
    pub(crate) fn stamp_of_method_in_class(&self, owner: &str, name: &str) -> Option<u32> {
        self.method_map
            .get(&(owner.to_string(), name.to_string()))
            .copied()
    }

    /// Creation stamp of a string item, by its text.
    pub(crate) fn stamp_of_text(&self, text: &str) -> Option<u32> {
        self.string_map.get(text).copied()
    }

    /// Creation stamp of a literal array item, by its index.
    pub(crate) fn stamp_of_literal(&self, index: usize) -> Option<u32> {
        self.literalarray_map.get(&index).copied()
    }

    /// Build the target layout once. Writer and container both consume this value.
    fn build_reference_layout(&mut self, program: &SkeletonProgram) {
        let inline_names: std::collections::BTreeSet<u32> =
            self.class_map.values().map(|stamp| stamp + 1).collect();
        let mut events = Vec::new();
        for item in &self.items {
            if item.kind.is_foreign() || !item.needs_emit {
                continue;
            }
            match item.kind {
                ItemKind::Class => {
                    if let Some(index) = program
                        .classes
                        .iter()
                        .position(|class| class.name == item.key)
                    {
                        events.push(LayoutItem::Class(index));
                    }
                }
                ItemKind::String => {
                    if !inline_names.contains(&item.global_index) {
                        events.push(LayoutItem::String(item.key.clone()));
                    }
                }
                ItemKind::LiteralArray => {
                    if let Ok(index) = item.key.parse::<usize>() {
                        events.push(LayoutItem::Literal(index));
                    }
                }
                ItemKind::Code => {
                    if let Some(&(class, method)) = self.code_locations.get(&item.global_index) {
                        events.push(LayoutItem::Code { class, method });
                    }
                }
                _ => {}
            }
        }
        self.reference_layout = ReferenceLayout::from_items(program, events);

        let mut layout_items = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let push = |stamp: u32,
                    layout_items: &mut Vec<u32>,
                    seen: &mut std::collections::BTreeSet<u32>| {
            if seen.insert(stamp) {
                layout_items.push(stamp);
            }
        };
        for event in &self.reference_layout.items {
            match event {
                LayoutItem::Class(class_index) => {
                    let class = &program.classes[*class_index];
                    let Some(&class_stamp) = self.class_map.get(&class.name) else {
                        continue;
                    };
                    push(class_stamp, &mut layout_items, &mut seen);
                    for &child in &self.items[class_stamp as usize].children {
                        if self.items[child as usize].kind == ItemKind::Field {
                            push(child, &mut layout_items, &mut seen);
                        }
                    }
                    for &method_index in &self.reference_layout.methods[*class_index] {
                        if let Some(stamp) = self.method_item_map.get(&(*class_index, method_index))
                        {
                            push(*stamp, &mut layout_items, &mut seen);
                        }
                    }
                }
                LayoutItem::String(text) => {
                    if let Some(stamp) = self.stamp_of_text(text) {
                        if !inline_names.contains(&stamp) {
                            push(stamp, &mut layout_items, &mut seen);
                        }
                    }
                }
                LayoutItem::Literal(index) => {
                    if let Some(stamp) = self.stamp_of_literal(*index) {
                        push(stamp, &mut layout_items, &mut seen);
                    }
                }
                LayoutItem::Code { class, method } => {
                    if let Some(stamp) = self.code_map.get(&(*class, *method)) {
                        push(*stamp, &mut layout_items, &mut seen);
                    }
                }
            }
        }
        // Foreign items take their index after every regular item: the reference's
        // `RebuildIndexSection` ranks the foreign module classes (`@ohos.*`, `@system.*`) last,
        // after the records and their methods, not before them.
        for item in &self.items {
            if item.kind.is_foreign() && !inline_names.contains(&item.global_index) {
                push(item.global_index, &mut layout_items, &mut seen);
            }
        }
        self.layout_items = layout_items;
    }

    /// `UpdateOrderIndexes` (`file_item_container.cpp:531-556`) over the target layout.
    /// A class takes an index and its fields/methods are visited immediately afterwards.
    pub(crate) fn update_order_indexes(&mut self) {
        for (index, stamp) in self.layout_items.clone().into_iter().enumerate() {
            self.items[stamp as usize].order_index = index as u32;
        }
    }

    pub(crate) fn reference_layout(&self) -> &ReferenceLayout {
        &self.reference_layout
    }

    pub(crate) fn order_of_stamp(&self, stamp: u32) -> Option<u32> {
        self.items.get(stamp as usize).map(|item| item.order_index)
    }

    pub(crate) fn order_of_text(&self, text: &str) -> Option<u32> {
        self.stamp_of_text(text)
            .and_then(|stamp| self.order_of_stamp(stamp))
    }

    pub(crate) fn order_of_method(&self, owner: &str, name: &str) -> Option<u32> {
        self.stamp_of_method_in_class(owner, name)
            .and_then(|stamp| self.order_of_stamp(stamp))
    }

    pub(crate) fn order_of_literal(&self, index: usize) -> Option<u32> {
        self.stamp_of_literal(index)
            .and_then(|stamp| self.order_of_stamp(stamp))
    }

    /// `ReLayout` (`file_item_container.cpp:411-438`): stably sort by descending `ItemRank`.
    /// Returns the layout order (indices into `items`), foreign items excluded (they are laid
    /// out separately, before everything).
    pub(crate) fn relayout(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.items.len())
            .filter(|&i| !self.items[i].kind.is_foreign() && self.items[i].needs_emit)
            .collect();
        // std::list::sort is stable; sort_by is stable too. Descending rank.
        order.sort_by(|&a, &b| {
            self.items[b]
                .kind
                .relayout_rank()
                .cmp(&self.items[a].kind.relayout_rank())
        });
        order
    }

    /// Assign offsets in the shared target layout: index section, foreign items, then the
    /// `ReferenceLayout` sequence with class children inline, then the line-number index.
    ///
    /// `index_section_off` / `index_section_size` are the index section's placement (the writer
    /// sizes it from the region counts); `size_of` gives each item's encoded size. This models
    /// the source's placement *order* — foreign before every regular item, class items before
    /// string items before the rest — which is what decides every offset. The production bytes
    /// are written by [`super::writer::write_program`]; this method is the container's own
    /// layout pass, exercised by the order-invariant test below. Items are 4-byte rounded here
    /// (`RoundUp`, `:482`); the writer packs strings/literals without alignment, so the two
    /// agree on order, not on every byte.
    pub(crate) fn compute_layout(
        &mut self,
        index_section_off: u32,
        index_section_size: u32,
        size_of: impl Fn(&Item) -> u32,
    ) -> u32 {
        let align4 = |v: u32| v.wrapping_add(3) & !3;
        let mut cur = index_section_off + index_section_size;
        // Foreign items first, in creation order (`:465-472`).
        let foreign: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.items[i].kind.is_foreign())
            .collect();
        for i in foreign {
            cur = align4(cur);
            self.items[i].offset = cur;
            cur += size_of(&self.items[i]);
        }
        // Target regular items, with class children inline. Foreign entries in layout_items
        // were already placed above and are skipped here.
        for stamp in self.layout_items.clone() {
            let i = stamp as usize;
            if self.items[i].kind.is_foreign() {
                continue;
            }
            cur = align4(cur);
            self.items[i].offset = cur;
            cur += size_of(&self.items[i]);
        }
        // Line-number program index last (`:489-495`); empty in this model.
        align4(cur)
    }

    /// Target `RebuildIndexSection` for the shared `METHOD_STRING_LITERAL` table: collect the
    /// referenced items and rank them by layout `order_index`; the position is the id.
    /// `referenced` is the set of items a body names (`AddBytecodeIndexDependencies`).
    pub(crate) fn rebuild_index_section(&mut self, referenced: &[IdRefKey]) {
        let mut stamps: Vec<u32> = Vec::new();
        for key in referenced {
            let stamp = match key {
                IdRefKey::Text(text) => self.stamp_of_text(text),
                IdRefKey::Method(name) => self.stamp_of_method(name),
                IdRefKey::Literal(index) => self.stamp_of_literal(*index),
            };
            if let Some(stamp) = stamp {
                stamps.push(stamp);
            }
        }
        stamps.sort_unstable_by_key(|&stamp| self.order_of_stamp(stamp).unwrap_or(u32::MAX));
        stamps.dedup();
        self.index = stamps;
    }

    /// The id of a referenced item: its rank in the rebuilt shared table.
    pub(crate) fn id_of_stamp(&self, stamp: u32) -> Option<u16> {
        self.index
            .iter()
            .position(|&s| s == stamp)
            .map(|p| p as u16)
    }

    /// The shared table's item stamps, in target layout/id order.
    pub(crate) fn index(&self) -> &[u32] {
        &self.index
    }

    pub(crate) fn items(&self) -> &[Item] {
        &self.items
    }

    pub(crate) fn layout_items(&self) -> &[u32] {
        &self.layout_items
    }
}

/// A symbolic reference to a referenced item, mirroring [`super::id_table::IdRef`] but owned by
/// the container so the index rebuild does not depend on the writer's patch types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IdRefKey {
    Text(String),
    Method(String),
    Literal(usize),
}

impl IdRefKey {
    /// The kind of item this reference names (for the table's `IdKind`).
    pub(crate) fn kind(&self) -> IdKind {
        match self {
            IdRefKey::Text(_) => IdKind::String,
            IdRefKey::Method(_) => IdKind::Method,
            IdRefKey::Literal(_) => IdKind::LiteralArray,
        }
    }
}

/// The class list of each program (unit), in merge-list order; a class no unit claims (a
/// manually assembled flat program) is its own program. Flattened, this is exactly
/// [`producer_class_order`].
fn unit_class_groups(program: &SkeletonProgram) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = program
        .units
        .iter()
        .map(|unit| unit.classes.clone())
        .collect();
    let seen: std::collections::BTreeSet<usize> = groups.iter().flatten().copied().collect();
    for index in 0..program.classes.len() {
        if !seen.contains(&index) {
            groups.push(vec![index]);
        }
    }
    groups
}

/// The order `MakeLiteralItems` walks one program's `literalarray_table`
/// (`assembler/assembly-emitter.cpp:600-606`): the table is a
/// `std::map<std::string, LiteralArray>` (`assembler/assembly-program.h:37`) keyed by the
/// frontend `litId = RecordName + "_" + bufferIndex` (`es2panda/compiler/core/emitter/emitter.cpp:741-745`),
/// so the walk is that key's lexicographic order — `_10` before `_2`, because the suffix is
/// compared as a string.
///
/// The producer records the key on every literal event, so the order comes from
/// [`super::writer::SkeletonUnit::literal_events`] rather than being re-derived. A class with no
/// producer event (a manually assembled program) keeps its allocation order.
fn literal_table_order(program: &SkeletonProgram, class_index: usize) -> Vec<usize> {
    let mut keyed: Vec<(Option<&str>, usize, usize)> = Vec::new();
    for unit in &program.units {
        if !unit.classes.contains(&class_index) {
            continue;
        }
        for event in &unit.literal_events {
            keyed.push((
                event.literal_key.as_deref(),
                event.buffer_index.unwrap_or(usize::MAX),
                event.literal_index,
            ));
        }
    }
    if keyed.is_empty() {
        return program.classes[class_index].literals.clone();
    }
    keyed.sort_by(|left, right| match (left.0, right.0) {
        (Some(a), Some(b)) => a.cmp(b).then(left.1.cmp(&right.1)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => left.1.cmp(&right.1),
    });
    keyed.into_iter().map(|(_, _, index)| index).collect()
}

/// `GetMethodName` (`assembler/assembly-emitter.cpp:905-916`) -> `GetItemName`
/// (`:1909-1919`): `MakeFunctionItems` demangles the filed name first (`:1044`), and
/// `GetItemName` demangles again with `DeMangleName` (a signature starts at the first `:`,
/// `assembler/mangling.h:33-40`) and keeps the part after the **last** `PARSE_AREA_MARKER`,
/// `'.'` (`assembler/define.h:23`). A name with no marker comes back whole, so an internal
/// method name such as `#~@1>#setInitiallyProvidedValue` stays whole and this call re-uses
/// the method item's own name string; only a record-qualified `<record>.<method>` shortens.
fn method_short_name(mangled: &str) -> String {
    let name = match mangled.find(':') {
        Some(pos) => &mangled[..pos],
        None => mangled,
    };
    match name.rfind('.') {
        Some(pos) => name[pos + 1..].to_string(),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::backend::abc::id_table::{IdPatch, IdRef};
    use crate::aim::backend::abc::literal::{LiteralArray, SkeletonLiteral};
    use crate::aim::backend::abc::writer::{
        SkeletonClass, SkeletonCode, SkeletonField, SkeletonMethod, SkeletonProgram, SkeletonType,
    };

    fn method(name: &str) -> SkeletonMethod {
        SkeletonMethod::new(name, 0x0008)
    }

    fn program() -> SkeletonProgram {
        let mut program = SkeletonProgram::new();
        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        class.push_method(method("#*#helper"));
        class.push_method(method("#~@0>#run"));
        class.push_field(SkeletonField::new("count", 0x0E, 0));
        let lit = program.push_literal(SkeletonLiteral::Tagged(LiteralArray::of_names(&[
            "scope-one",
        ])));
        class.literals.push(lit);
        program.push_class(class);
        program
    }

    #[test]
    fn literal_items_are_created_in_the_programs_literal_phase() {
        // 12 buffers, so the `litId` string order puts `_10` between `_1` and `_2`
        // (`std::map<std::string, LiteralArray>`, `assembler/assembly-program.h:37`).
        let mut program = SkeletonProgram::new();
        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        class.push_method(method("#*#helper"));
        class.push_method(method("#~@0>#run"));
        class.push_field(SkeletonField::new("count", 0x0E, 0));
        let mut buffers = Vec::new();
        for index in 0..12u8 {
            let name = format!("buffer-{index}");
            buffers.push(
                program.push_literal(SkeletonLiteral::Tagged(LiteralArray::of_names(&[
                    name.as_str()
                ]))),
            );
        }
        class.literals = buffers.clone();
        program.push_class(class);

        let container = ItemContainer::build(&program);
        let helper = container.stamp_of_method("#*#helper").unwrap();
        let run = container.stamp_of_method("#~@0>#run").unwrap();
        let field_name = container.stamp_of_text("count").unwrap();
        let stamps: Vec<u32> = buffers
            .iter()
            .map(|&index| container.stamp_of_literal(index).unwrap())
            .collect();

        // Phase 3 (record) and phase 4 (functions) precede phase 5 (literals) for the program.
        assert!(field_name < helper);
        assert!(helper < run);
        assert!(
            run < *stamps.iter().min().unwrap(),
            "MakeLiteralItems is the program's fifth phase, after its functions"
        );
        // Loop 1 creates the array items in the table's key order, then loop 2 the contents.
        assert!(stamps[10] < stamps[2], "_10 sorts before _2 as a string");
        assert!(stamps[1] < stamps[10]);
        let content = container.stamp_of_text("buffer-11").unwrap();
        assert!(stamps[11] < content);
    }

    #[test]
    fn the_function_phase_creates_the_local_variable_names_before_the_method_item() {
        let mut program = SkeletonProgram::new();
        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        let mut one = method("#~@0=#Box");
        one.local_variable_debug = vec![String::from("alpha"), String::from("beta")];
        one.source_code = Some(String::from("not supported"));
        class.push_method(one);
        program.push_class(class);

        let container = ItemContainer::build(&program);
        let alpha = container
            .stamp_of_text("alpha")
            .expect("the variable's name string");
        let any = container
            .stamp_of_text("any")
            .expect("the signature type string");
        let beta = container
            .stamp_of_text("beta")
            .expect("the second variable's name string");
        let method_item = container
            .stamp_of_method("#~@0=#Box")
            .expect("the method item");
        let source_code = container
            .stamp_of_text("not supported")
            .expect("`func.source_code`");

        // `HandleFunctionLocalVariables` runs between `HandleFunctionParams` and
        // `CreateMethodItem` (`assembler/assembly-emitter.cpp:1067-1072`), so the names and
        // their `"any"` land before the method item; `func.source_code` comes after it
        // (`:1027-1032`).
        assert!(alpha < any, "the entry's name comes before its `any`");
        assert!(
            any < beta,
            "the entries keep `local_variable_debug`'s order"
        );
        assert!(
            beta < method_item,
            "the function phase runs before `CreateMethodItem`"
        );
        assert!(
            method_item < source_code,
            "`func.source_code` is the trailing string"
        );
    }

    #[test]
    fn primitives_are_the_first_thirteen_items() {
        let container = ItemContainer::build(&program());
        for (i, code) in PRIMITIVE_TYPES.iter().enumerate() {
            assert_eq!(container.stamp_of_text(&code.to_string()), None);
            assert_eq!(container.items()[i].kind, ItemKind::PrimitiveType);
            assert!(!container.items()[i].needs_emit);
        }
    }

    #[test]
    fn a_record_class_creates_its_name_string_right_after_it() {
        let container = ItemContainer::build(&program());
        let class_stamp = container.class_map["L&entry/src/main/ets/pages/Index&;"];
        // BaseClassItem ctor: TypeItem base then inline name_ StringItem.
        assert_eq!(
            container.items()[class_stamp as usize + 1].kind,
            ItemKind::String
        );
        assert_eq!(
            container.stamp_of_text("L&entry/src/main/ets/pages/Index&;"),
            Some(class_stamp + 1)
        );
    }

    #[test]
    fn the_method_name_string_is_get_item_name() {
        // `GetMethodName` (`assembler/assembly-emitter.cpp:905-916`) creates the method's name
        // string through `GetItemName` (`:1909-1919`): `DeMangleName` drops the signature that
        // starts at the first `:` (`assembler/mangling.h:33-40`), then the part after the
        // **last** `PARSE_AREA_MARKER = '.'` (`assembler/define.h:23`). A name with no marker
        // comes back whole, so an internal method name adds no separate short-name string.
        assert_eq!(method_short_name("#~@0>#run"), "#~@0>#run");
        assert_eq!(
            method_short_name("#~@1>#setInitiallyProvidedValue"),
            "#~@1>#setInitiallyProvidedValue"
        );
        assert_eq!(method_short_name("func_main_0"), "func_main_0");
        assert_eq!(
            method_short_name("L&entry/src/main/ets/pages/Index&;.helper"),
            "helper"
        );
        assert_eq!(
            method_short_name("L&entry/src/main/ets/pages/Index&;.helper:void;"),
            "helper"
        );

        // The container therefore stores the internal name and no short name for it.
        let container = ItemContainer::build(&program());
        assert!(container.stamp_of_text("#~@0>#run").is_some());
        assert_eq!(container.stamp_of_text("run"), None);
        assert!(container.stamp_of_text("#*#helper").is_some());
    }

    #[test]
    fn methods_are_created_in_mangled_name_order() {
        let container = ItemContainer::build(&program());
        // "#*#helper" < "#~@0>#run" bytewise ('*' 0x2A < '~' 0x7E).
        let helper = container.stamp_of_method("#*#helper").unwrap();
        let run = container.stamp_of_method("#~@0>#run").unwrap();
        assert!(helper < run, "function_table is a std::map (name order)");
    }

    #[test]
    fn a_literal_item_precedes_its_content_strings() {
        let container = ItemContainer::build(&program());
        let lit = container.stamp_of_literal(0).unwrap();
        let content = container.stamp_of_text("scope-one").unwrap();
        assert!(
            lit < content,
            "MakeLiteralItems creates items then fills contents"
        );
    }

    #[test]
    fn an_item_named_twice_keeps_its_first_stamp() {
        let mut program = program();
        // "count" is both a field name and a body operand: one StringItem, first stamp kept.
        let run = program.classes[0]
            .methods
            .iter_mut()
            .find(|method| method.name == "#~@0>#run")
            .unwrap();
        run.code = Some(
            SkeletonCode::new(4, 3, vec![0x00, 0x00, 0x00, 0x00])
                .with_id_patches(vec![IdPatch::new(0, IdRef::Text(String::from("count")))]),
        );
        let container = ItemContainer::build(&program);
        let field_stamp = container.stamp_of_text("count").unwrap();
        let occurrences = container
            .items()
            .iter()
            .filter(|item| item.kind == ItemKind::String && item.key == "count")
            .count();
        assert_eq!(occurrences, 1, "one text is one StringItem");
        assert_eq!(container.stamp_of_text("count"), Some(field_stamp));
    }

    #[test]
    fn a_body_without_an_instruction_stream_names_nothing() {
        // `AddBytecodeIndexDependencies` walks `func.ins` (`assembler/assembly-emitter.cpp:540-592`)
        // and the merged path clears `program.strings` (`:1411`), so a body with no generated
        // stream contributes no string item at all. `string_refs` is the AIM walk's record of
        // what the *source* names; it is provenance, never an order, so it creates nothing.
        let mut program = SkeletonProgram::new();
        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        // Declared in the opposite order to the walk: "#~@0>#run" sorts after "#*#helper".
        let mut run = method("#~@0>#run");
        run.string_refs = vec![String::from("zulu"), String::from("alpha")];
        let mut helper = method("#*#helper");
        helper.string_refs = vec![String::from("mike")];
        class.push_method(run);
        class.push_method(helper);
        program.push_class(class);
        let container = ItemContainer::build(&program);
        assert!(container.stamp_of_text("mike").is_none());
        assert!(container.stamp_of_text("zulu").is_none());
        assert!(container.stamp_of_text("alpha").is_none());
    }

    #[test]
    fn a_generated_body_creates_its_strings_in_instruction_order() {
        // `AddBytecodeIndexDependencies` walks `func.ins` and calls
        // `GetOrCreateStringItem(insn->GetId(0))` at each `STRING_ID` instruction
        // (`assembler/assembly-emitter.cpp:540-592`), so a generated body's StringItems follow
        // its id operands by `at` -- not the AIM walk order kept in `string_refs`, and not the
        // order the patches happen to be pushed in.
        let mut program = SkeletonProgram::new();
        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        let mut run = method("#~@0>#run");
        // The AIM walk saw alpha first; the instruction stream is the authority.
        run.string_refs = vec![String::from("alpha"), String::from("zulu")];
        run.code = Some(
            SkeletonCode::new(4, 3, vec![0x00, 0x00, 0x00, 0x00]).with_id_patches(vec![
                IdPatch::new(2, IdRef::Text(String::from("zulu"))),
                IdPatch::new(0, IdRef::Text(String::from("alpha"))),
            ]),
        );
        class.push_method(run);
        program.push_class(class);
        let container = ItemContainer::build(&program);
        let alpha = container.stamp_of_text("alpha").unwrap();
        let zulu = container.stamp_of_text("zulu").unwrap();
        assert!(
            alpha < zulu,
            "`at` order decides, not the patch vector order"
        );
    }

    #[test]
    fn an_incomplete_instruction_stream_creates_only_its_operands() {
        // The generated stream can miss a `STRING_ID` the AIM walk recorded; that is a
        // body-generation gap, not an ordering rule. Only the operands the stream carries
        // create items: the walk's sequence never fills the gap and no module tail closes it.
        let mut program = SkeletonProgram::new();
        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        let mut run = method("#~@0>#run");
        run.string_refs = vec![String::from("zulu"), String::from("alpha")];
        run.code = Some(
            SkeletonCode::new(4, 3, vec![0x00, 0x00, 0x00, 0x00])
                .with_id_patches(vec![IdPatch::new(0, IdRef::Text(String::from("alpha")))]),
        );
        class.push_method(run);
        program.push_class(class);
        let container = ItemContainer::build(&program);
        assert!(container.stamp_of_text("alpha").is_some());
        assert!(
            container.stamp_of_text("zulu").is_none(),
            "a name the instruction stream does not carry is not placed by a fallback order"
        );
    }

    #[test]
    fn the_body_strings_close_the_creation_order() {
        // A body's operand strings are the last creation phase of a program: after its record
        // (class + fields) and function (short name + method item) phases.
        let mut program = program();
        let run = program.classes[0]
            .methods
            .iter_mut()
            .find(|method| method.name == "#~@0>#run")
            .unwrap();
        run.code = Some(
            SkeletonCode::new(4, 3, vec![0x00, 0x00, 0x00, 0x00]).with_id_patches(vec![
                IdPatch::new(0, IdRef::Text(String::from("ability-name"))),
            ]),
        );
        let container = ItemContainer::build(&program);
        let body = container.stamp_of_text("ability-name").unwrap();
        let run = container.stamp_of_method("#~@0>#run").unwrap();
        assert!(
            body > run,
            "body strings are created after the per-record phases"
        );
    }

    #[test]
    fn an_empty_program_creates_only_primitives() {
        let container = ItemContainer::build(&SkeletonProgram::new());
        assert_eq!(container.items().len(), PRIMITIVE_TYPES.len());
        assert!(container.stamp_of_method("absent").is_none());
    }

    #[test]
    fn the_index_ranks_referenced_items_by_creation_stamp() {
        let container_program = program();
        let mut container = ItemContainer::build(&container_program);
        // Reference the run method, the scope-one string and the literal: ids follow creation.
        container.rebuild_index_section(&[
            IdRefKey::Text(String::from("scope-one")),
            IdRefKey::Method(String::from("#~@0>#run")),
            IdRefKey::Literal(0),
            IdRefKey::Method(String::from("#*#helper")),
        ]);
        let helper = container.stamp_of_method("#*#helper").unwrap();
        let run = container.stamp_of_method("#~@0>#run").unwrap();
        let lit = container.stamp_of_literal(0).unwrap();
        let scope = container.stamp_of_text("scope-one").unwrap();
        // helper < run < lit < scope-one in creation order.
        assert_eq!(container.id_of_stamp(helper), Some(0));
        assert_eq!(container.id_of_stamp(run), Some(1));
        assert_eq!(container.id_of_stamp(lit), Some(2));
        assert_eq!(container.id_of_stamp(scope), Some(3));
        assert_eq!(container.index().len(), 4);
    }

    #[test]
    fn an_unreferenced_item_does_not_shift_ids() {
        let mut container = ItemContainer::build(&program());
        container.rebuild_index_section(&[
            IdRefKey::Method(String::from("#*#helper")),
            IdRefKey::Method(String::from("#~@0>#run")),
        ]);
        // The field name "count" and the record name are created but unreferenced: they take
        // stamps between/around the methods yet the two methods keep ids 0 and 1.
        assert_eq!(container.index().len(), 2);
        assert_eq!(
            container.id_of_stamp(container.stamp_of_method("#*#helper").unwrap()),
            Some(0)
        );
        assert_eq!(
            container.id_of_stamp(container.stamp_of_method("#~@0>#run").unwrap()),
            Some(1)
        );
    }

    #[test]
    fn relayout_puts_classes_before_strings_before_other_items() {
        let container = ItemContainer::build(&program());
        let order = container.relayout();
        let ranks: Vec<u8> = order
            .iter()
            .map(|&i| container.items()[i].kind.relayout_rank())
            .collect();
        // Descending, stable: all 0x2 then all 0x1 then all 0x0.
        let mut sorted = ranks.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(ranks, sorted);
    }

    #[test]
    fn class_children_retain_same_name_methods() {
        let mut class = super::super::writer::SkeletonClass::new("L&overloads&;");
        class.push_method(super::super::writer::SkeletonMethod::new("same", 0));
        class.push_method(super::super::writer::SkeletonMethod::new("same", 1));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        let container = ItemContainer::build(&program);
        let class_stamp = container.class_map["L&overloads&;"];
        let children = &container.items()[class_stamp as usize].children;
        let method_children: Vec<u32> = children
            .iter()
            .copied()
            .filter(|&stamp| container.items()[stamp as usize].kind == ItemKind::Method)
            .collect();
        assert_eq!(method_children.len(), 2);
        assert_ne!(method_children[0], method_children[1]);
        assert_eq!(
            container.method_item_map[&(0, 0)],
            method_children[0],
            "the multiset retains the first same-name method"
        );
        assert_eq!(container.method_item_map[&(0, 1)], method_children[1]);
    }

    #[test]
    fn compute_layout_places_foreign_first_and_preserves_reference_layout() {
        let mut program = program();
        program.push_foreign_class(super::super::writer::SkeletonForeignClass::new(
            "L@ohos.hilog;",
        ));
        let mut container = ItemContainer::build(&program);
        // A uniform size keeps the assertion about *order*, not byte-exact offsets.
        let file_size = container.compute_layout(60, 40, |_| 8);
        assert!(file_size > 100);
        let placed: Vec<&Item> = container
            .layout_items()
            .iter()
            .map(|&stamp| &container.items()[stamp as usize])
            .collect();
        assert!(placed
            .windows(2)
            .all(|pair| pair[0].offset < pair[1].offset));
        let foreign_max = placed
            .iter()
            .filter(|item| item.kind.is_foreign())
            .map(|item| item.offset)
            .max()
            .unwrap();
        let regular_min = placed
            .iter()
            .filter(|item| !item.kind.is_foreign())
            .map(|item| item.offset)
            .min()
            .unwrap();
        assert!(foreign_max < regular_min);
    }

    #[test]
    fn update_order_indexes_walks_foreign_then_regular() {
        let mut program = program();
        program.push_foreign_class(super::super::writer::SkeletonForeignClass::new(
            "L@ohos.hilog;",
        ));
        let mut container = ItemContainer::build(&program);
        container.update_order_indexes();
        let foreign = container
            .items()
            .iter()
            .find(|item| item.kind == ItemKind::ForeignClass)
            .unwrap();
        // Foreign items take the first OrderIndex values.
        assert_eq!(foreign.order_index, 0);
    }

    #[test]
    fn a_proto_is_deduped_by_signature() {
        let mut program = SkeletonProgram::new();
        let mut class = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        let mut a = method("#*#a");
        a.params = vec![SkeletonType::primitive(0x0E)];
        let mut b = method("#*#b");
        b.params = vec![SkeletonType::primitive(0x0E)];
        class.push_method(a);
        class.push_method(b);
        program.push_class(class);
        let container = ItemContainer::build(&program);
        let protos = container
            .items()
            .iter()
            .filter(|item| item.kind == ItemKind::Proto)
            .count();
        assert_eq!(protos, 1, "same shorty + ref types is one ProtoItem");
    }
}
