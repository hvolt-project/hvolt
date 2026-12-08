//! The skeleton writer: model in, `.abc` bytes out.
//!
//! Physical order (from `ItemContainer::Write`, `file_item_container.cpp:727-780`):
//!
//! ```text
//! 0x00  Header                        60 B
//! 0x3C  ClassIndex                    num_classes × 4, sorted by class name
//!       LiteralArrayIndex             0 entries: an API 12+ header has the sentinel pair and
//!                                     no index block (literal arrays are addressed by
//!                                     absolute offset, see `literal`)
//!       RegionHeader                   40 B, one region
//!       ClassRegionIndex              (primitives + classes) × 4
//!       MethodRegionIndex             num_methods × 4
//! start Class items                   name inline, fields and methods inline
//!       String items                  field and method names, literal array names
//!       Literal arrays                the record's scopeNames / module record, no alignment
//!       Code items                    one per method that has a body, no alignment
//!       (pad to 4)
//! lnp   LineNumberProgramIndex        0 entries
//! end   = file_size
//! ```
//!
//! Everything before `start` is the *index section* and is fully determined by the counts;
//! everything from `start` is items. A class item starts with its own name as an inline
//! `StringItem`, then `super_class` as an absolute offset — that is what every one of the
//! 8686 class items in the sample corpus looks like.
//!
//! A method carries `proto_idx = 0xFFFF` because API 12 and later do not emit the Proto
//! region at all. When it has a body the method item also gets a `CODE` tag whose payload is
//! the absolute offset of its `CodeItem`; the item itself is written after the string region,
//! in method order, with no alignment (the format requires none). Bodies are not deduplicated
//! yet: real `es2abc` output is grouped by the item container, not by method order, so
//! byte-for-byte file parity is a later stage (see `AIM2ABC-STAGE2.md` §7).

use super::checksum;
use super::code::{
    CodeItem, TryBlock, METHOD_TAG_ANNOTATION, METHOD_TAG_CODE, METHOD_TAG_DEBUG_INFO,
    METHOD_TAG_NOTHING, METHOD_TAG_SOURCE_LANG,
};
use super::header::{Header, Version, OFF_CHECKSUM};
use super::id_table::{EntityIdTable, IdKind, IdPatch, IdRef, IdTarget};
use super::leb128::{sleb128_len, uleb128_len, write_sleb128, write_uleb128};
use super::literal::SkeletonLiteral;
use super::reader::ParseError;
use super::regions::{class_region_index, encode_index, layout_index_section, RegionHeader};
use super::string_table::{encode_mutf8, StringItem, StringRef, StringTable};
use super::{HEADER_SIZE, ID_SIZE, INVALID16, MAX_INDEX_16};
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

/// `SourceLang::ECMASCRIPT`.
pub(crate) const SOURCE_LANG_ECMASCRIPT: u8 = 0;
/// `SourceLang::PANDA_ASSEMBLY` — the only value the class-data tag is omitted for.
pub(crate) const SOURCE_LANG_PANDA_ASSEMBLY: u8 = 1;
/// `SourceLang::TYPESCRIPT`.
pub(crate) const SOURCE_LANG_TYPESCRIPT: u8 = 3;
/// `SourceLang::ARKTS`.
pub(crate) const SOURCE_LANG_ARKTS: u8 = 4;

/// `ClassTag::SOURCE_LANG`.
const CLASS_TAG_SOURCE_LANG: u8 = 0x02;
/// `ClassTag::SOURCE_FILE` (`libpandafile/file_items.h:47`): the record's source-file string
/// offset, written by `ClassItem::WriteTaggedData` (`file_items.cpp:373-377`).
const CLASS_TAG_SOURCE_FILE: u8 = 0x07;
/// `Type::TypeId::U1` (`libpandafile/types.yaml`: `u1` code `0x02`). A primitive's class-region
/// entry is its **field encoding**, `GetEncoding() - U1` (`templates/type.h.erb:202-204`), which
/// `PrimitiveTypeItem`'s constructor stores as the item's offset (`file_items.h:428`).
const TYPE_U1: u8 = 0x02;
/// `FieldTag::INT_VALUE`: a sleb128 initial value.
const FIELD_TAG_INT_VALUE: u8 = 0x01;
/// The tag a record's `scopeNames` / `moduleRecordIdx` field value carries. It is the
/// `FieldTag::STRING_VALUE` slot, reused by the producer for a **literal array offset**:
/// every one of the 806 record classes in the corpus stores it this way.
const FIELD_TAG_LITERAL_ARRAY: u8 = 0x02;
/// `ClassTag::NOTHING` / `FieldTag::NOTHING` / `MethodTag::NOTHING`.
const TAG_NOTHING: u8 = 0x00;
/// Highest `TypeId::GetEncoding()`.
const PRIMITIVE_TYPE_MAX: u8 = 0x0E;
/// `TypeId::REFERENCE`: a field of this type needs a class index, which the stage-1
/// skeleton does not build.
const TYPE_REFERENCE: u8 = 0x0D;
/// `TypeId::INVALID`.
const TYPE_INVALID: u8 = 0x00;

/// The field types the skeleton writer accepts: the real primitives plus `any`/`tagged`.
/// `invalid` and `reference` are refused — the latter because a reference-typed field
/// stores a class-region-index entry, which is stage 2's job.
fn is_supported_field_type(code: u8) -> bool {
    code != TYPE_INVALID && code != TYPE_REFERENCE && code <= PRIMITIVE_TYPE_MAX
}

/// The initial value a field item carries.
///
/// A record's six fields are the only place stage 1 needs one: four `Int(0)` flags and two
/// offsets into the literal array region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FieldValue {
    /// `FieldTag::INT_VALUE`: a signed LEB128 integer.
    Int(i64),
    /// An absolute file offset written in the `FieldTag::STRING_VALUE` slot, resolved from
    /// the index of the literal array once the region has been placed.
    LiteralArray(usize),
}

/// A type identity the `ItemContainer` needs to run `GetTypeItem`
/// (`assembler/assembly-emitter.cpp:1504-1529`): a `TypeId` encoding plus, for a reference type
/// (`0x0D`), the descriptor that decides whether a `ClassItem` / `ArrayTypeItem` is created.
/// The skeleton writer itself still only emits primitive field types; the name is carried so
/// the creation-order model can resolve references the way the producer does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonType {
    /// `types.yaml` encoding (`u1 = 0x02`, …, `reference = 0x0D`, `any = 0x0E`).
    pub(crate) code: u8,
    /// The reference descriptor when `code == 0x0D`; `None` for a primitive.
    pub(crate) name: Option<String>,
}

impl SkeletonType {
    /// A primitive type (no reference descriptor).
    pub(crate) fn primitive(code: u8) -> SkeletonType {
        SkeletonType { code, name: None }
    }

    /// A reference type named by its descriptor.
    pub(crate) fn reference(name: impl Into<String>) -> SkeletonType {
        SkeletonType {
            code: 0x0D,
            name: Some(name.into()),
        }
    }
}

impl Default for SkeletonType {
    /// `any` (`0x0E`): the widest primitive, the skeleton's fallback for an absent annotation.
    fn default() -> SkeletonType {
        SkeletonType::primitive(0x0E)
    }
}

/// A field of a skeleton class: a primitive type and an optional initial value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonField {
    pub(crate) name: String,
    /// `types.yaml` encoding (`u1 = 0x02`, `i32 = 0x07`, …), not the stale doc table.
    pub(crate) type_code: u8,
    /// The reference type's descriptor when `type_code == 0x0D`, for `GetTypeItem`. `None`
    /// for the primitive types the skeleton writer emits.
    pub(crate) type_name: Option<String>,
    pub(crate) access_flags: u32,
    pub(crate) value: Option<FieldValue>,
}

impl SkeletonField {
    pub(crate) fn new(name: impl Into<String>, type_code: u8, access_flags: u32) -> SkeletonField {
        SkeletonField {
            name: name.into(),
            type_code,
            type_name: None,
            access_flags,
            value: None,
        }
    }

    /// Give the field item an initial value.
    pub(crate) fn with_value(mut self, value: FieldValue) -> SkeletonField {
        self.value = Some(value);
        self
    }
}

/// One instruction's source span, carried additively alongside the body bytes.
///
/// `pc` is the instruction's byte offset in the **finished method** (prelude included);
/// `start`/`end` are byte offsets into the record's source text (`aim::AimSpan`). The writer
/// turns them into the absolute line/column `FunctionEmitter::GenInstructionDebugInfo`
/// records (`compiler/core/emitter/emitter.cpp:171-243`): line = the source line of `start`,
/// column = `GetLocation(start).col - 1`. Carrying byte offsets rather than line/column keeps
/// the span carrier independent of any line index; the writer builds the index from
/// [`SkeletonProgram::source_texts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InsnDebug {
    pub(crate) pc: u32,
    pub(crate) start: u32,
    pub(crate) end: u32,
}

/// The debug payload of one body: per-instruction spans (method-relative pc), the fallback
/// span for instructions the walker did not cover (the front-allocated prelude), and the
/// inline-cache slot count `Function::GetSlotsNum` reports (`emitter.cpp:101`
/// `SetSlotsNum(pg_->GetCurrentSlot())`), which the `SlotNumber` annotation carries.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct BodyDebug {
    pub(crate) insns: Vec<InsnDebug>,
    pub(crate) function_start: u32,
    pub(crate) function_end: u32,
    pub(crate) slots_num: u32,
    /// The local-variable debug entries `FunctionEmitter::GenScopeVariableInfo`
    /// (`compiler/core/emitter/emitter.cpp:532-567`) appends to `func.local_variable_debug`:
    /// `(name, reg, start, length)`. `start`/`end` here are the instruction ordinals of the
    /// scope start and the instruction just past the scope end (`end = start + length`), the
    /// indices `Function::CollectLocalVariable` / `EmitLocalVariable`
    /// (`assembler/assembly-emitter.cpp:1648-1745`) turn into `StartLocalExtended`/`EndLocal`.
    /// Additive: it never changes the body bytes.
    pub(crate) locals: Vec<LocalVar>,
}

/// One `func.local_variable_debug` entry carried to the line-number program: the binding name,
/// its register (`variable->Vreg() + GetSpillRegsCount()`, `emitter.cpp:556-558`), and the
/// instruction ordinals where its scope starts and ends. `start` is where `StartLocalExtended`
/// fires, `end` where `EndLocal` fires (`assembly-emitter.cpp:1655-1672`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalVar {
    pub(crate) name: String,
    pub(crate) reg: u32,
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl BodyDebug {
    /// Shift every instruction pc past the front-allocated prelude (`body_start`), the same
    /// shift `finish_body` applies to the id patches. Additive: the spans themselves do not
    /// move, only their byte offsets into the finished method.
    pub(crate) fn shifted(mut self, by: u32) -> BodyDebug {
        for insn in &mut self.insns {
            insn.pc = insn.pc.saturating_add(by);
        }
        self
    }
}

/// A method body the writer can emit: the four `CodeItem` ulebs plus the bytecode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonCode {
    pub(crate) num_vregs: u32,
    pub(crate) num_args: u32,
    pub(crate) instructions: Vec<u8>,
    pub(crate) tries: Vec<TryBlock>,
    /// `u16` id operands the file-level entity-id table has to fill in. Empty until a body
    /// names a string, a method or a literal array; see [`super::id_table`].
    pub(crate) id_patches: Vec<IdPatch>,
    /// Per-instruction source spans for the line-number program. `None` for a body lifted
    /// back from a parsed item (`from_item`) or assembled without a span carrier; the writer
    /// then emits no debug region for it. Additive: it never changes `instructions`.
    pub(crate) debug: Option<BodyDebug>,
}

impl SkeletonCode {
    pub(crate) fn new(num_vregs: u32, num_args: u32, instructions: Vec<u8>) -> SkeletonCode {
        SkeletonCode {
            num_vregs,
            num_args,
            instructions,
            tries: Vec::new(),
            id_patches: Vec::new(),
            debug: None,
        }
    }

    pub(crate) fn with_tries(mut self, tries: Vec<TryBlock>) -> SkeletonCode {
        self.tries = tries;
        self
    }

    /// Declare the id operands inside `instructions`; the writer fills them in once the
    /// item layout (and therefore the entity-id table) is known.
    pub(crate) fn with_id_patches(mut self, patches: Vec<IdPatch>) -> SkeletonCode {
        self.id_patches = patches;
        self
    }

    /// Attach the per-instruction source spans (additive; body bytes unchanged). The writer
    /// emits the line-number program / debug info from them when the record's source text is
    /// available (`SkeletonProgram::source_texts`).
    pub(crate) fn with_debug(mut self, debug: BodyDebug) -> SkeletonCode {
        self.debug = Some(debug);
        self
    }

    /// Lift a parsed body back into the writer's model: the reconciliation path.
    pub(crate) fn from_item(item: &CodeItem) -> SkeletonCode {
        SkeletonCode {
            num_vregs: item.num_vregs,
            num_args: item.num_args,
            instructions: item.instructions.clone(),
            tries: item.tries.clone(),
            id_patches: Vec::new(),
            debug: None,
        }
    }

    pub(crate) fn item(&self) -> CodeItem {
        CodeItem {
            num_vregs: self.num_vregs,
            num_args: self.num_args,
            instructions: self.instructions.clone(),
            tries: self.tries.clone(),
        }
    }
}

/// Whether a filed method name is a class or enum **constructor**.
///
/// A filed name is `<record>#<parent scope chain><tag>#<self name>[^<dup>]`
/// (`abc/mangle.rs`, tags from `es2panda/util/helpers.h`): the self scope's tag sits right
/// before the last `#`, and a constructor's is `CTOR_TAG` `=` or `ENUM_TAG` `%`. Those are the
/// method items a `defineclasswithbuffer` operand names; every other filed name in the set is
/// a declaration the producer never names with a `METHOD_ID` (`:540-592`).
fn names_a_constructor(filed: &str) -> bool {
    let Some(last) = filed.rfind('#') else {
        return false;
    };
    matches!(filed[..last].chars().next_back(), Some('=') | Some('%'))
}

/// A method of a skeleton class: name, flags and an optional body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonMethod {
    pub(crate) name: String,
    /// Owning record descriptor. Method identity is `(owner_record, name)`, not the mangled
    /// name alone: separate records routinely contain the same `#*#` / constructor names.
    pub(crate) owner_record: Option<String>,
    pub(crate) access_flags: u32,
    pub(crate) code: Option<SkeletonCode>,
    /// The parameter types `GetOrCreateProtoItem` needs (`assembly-emitter.cpp:1009`), in
    /// declaration order. Empty until the lowering fills them from `MethodDefinition.params`.
    pub(crate) params: Vec<SkeletonType>,
    /// The return type `GetTypeItem` resolves (`assembly-emitter.cpp:1076`).
    pub(crate) return_type: SkeletonType,
    /// `func.source_file` / `func.source_code`: the two `StringItem`s `CreateMethodItem` creates
    /// **after** the method item (`assembly-emitter.cpp:1027-1032`), the trailing-string source.
    pub(crate) source_file: Option<String>,
    pub(crate) source_code: Option<String>,
    /// The string-id names the body's **source** names, in AIM visit order. Provenance only.
    ///
    /// This is **not** an ordering input. The producer creates a body's strings while it walks
    /// `func.ins` (`assembler/assembly-emitter.cpp:540-592`), i.e. in instruction order, which a
    /// generated body carries in its `SkeletonCode::id_patches`. The walk order here is recorded
    /// so the body-generation gap stays measurable (`LowerReport::string_gap_bodies`): a name
    /// present here and absent from the stream is a `STRING_ID` this batch did not generate.
    pub(crate) string_refs: Vec<String>,
    /// `func.local_variable_debug` (`runtime_core/assembler/assembly-emitter.cpp:979-1001`):
    /// the names the producer's variable-debug pass recorded for this function, in the order
    /// `AsmEmitter::HandleFunctionLocalVariables` creates their string items.
    ///
    /// The order is the producer's, not a set: `FunctionEmitter::GenVariablesDebugInfo`
    /// (`compiler/core/emitter/emitter.cpp:569-582`) walks the scopes in construction order and
    /// `GenScopeVariableInfo` (`:532-567`) appends each included scope's `Bindings()` in name
    /// order. Which entries survive (`IsLocalVariable()` and not `LexicalBound()`) is decided
    /// by the lowering; this field only carries the result.
    ///
    /// Every entry also creates the `"any"` string: `func.IsParameter(reg)` is
    /// `reg >= regs_num` and `regs_num` is `TotalRegsNum()`, which covers every register the
    /// function allocated, so no entry is a parameter register (measured: every reference
    /// `DebugInfoItem` has `num_parameters = 0`).
    pub(crate) local_variable_debug: Vec<String>,
    /// The shape label the body was generated (or degraded) under, set by the same call that
    /// produced the bytes.
    ///
    /// The readings report bodies by this label, so it travels with the body instead of being
    /// re-derived: a label computed by a second walk can disagree with the bytes, and a reading
    /// that disagrees with the file it is reading is worse than no reading.
    pub(crate) outcome: Option<&'static str>,
    /// `func.GetExpectedPropertyCount()` (`compiler/core/pandagen.cpp:117-138`): a constructor
    /// carries its class's `ClassDefinition::ExpectedPropertyCount()`
    /// (`ir/base/classDefinition.cpp:720-741` — the distinct non-static property keys plus the
    /// constructor body's top-level `this.<key> = …` assignments), another non-method function
    /// its own `ScriptFunction::ExpectedPropertyCount()`
    /// (`ir/base/scriptFunction.cpp:145-164`), a class method zero. The record model computes it
    /// from the AIM class; `FunctionEmitter::GenExpectedPropertyCountAnnotation`
    /// (`compiler/core/emitter/emitter.cpp:600-619`) turns a non-zero count into the
    /// `_ESExpectedPropertyCountAnnotation` method annotation. Zero by default.
    pub(crate) expected_property_count: u32,
}

impl SkeletonMethod {
    pub(crate) fn new(name: impl Into<String>, access_flags: u32) -> SkeletonMethod {
        SkeletonMethod {
            name: name.into(),
            owner_record: None,
            access_flags,
            code: None,
            params: Vec::new(),
            return_type: SkeletonType::default(),
            source_file: None,
            source_code: None,
            string_refs: Vec::new(),
            local_variable_debug: Vec::new(),
            outcome: None,
            expected_property_count: 0,
        }
    }

    /// Record the shape label the body was generated (or degraded) under.
    pub(crate) fn with_outcome(mut self, outcome: &'static str) -> SkeletonMethod {
        self.outcome = Some(outcome);
        self
    }

    /// Attach a body; the method item gains `MethodTag::CODE`.
    pub(crate) fn with_code(mut self, code: SkeletonCode) -> SkeletonMethod {
        self.code = Some(code);
        self
    }
}

/// A `ForeignClass` item: a class declared in another file.
///
/// `file_format.md:443-455` gives it exactly one field, the descriptor `String`. The producer
/// creates these before any other class item: `MakeArrayTypeItems`
/// (`assembler/assembly-emitter.cpp:747-754`) turns every array type into one, and
/// `MakeRecordItems` does the same for records marked foreign (`:888-904`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonForeignClass {
    /// Full descriptor, e.g. `L@ohos.hilog.hilog;`.
    pub(crate) name: String,
}

impl SkeletonForeignClass {
    pub(crate) fn new(name: impl Into<String>) -> SkeletonForeignClass {
        SkeletonForeignClass { name: name.into() }
    }
}

/// A `ForeignMethod` item: a method declared in another file.
///
/// `file_format.md:392-405`: `class_idx` (index into the class region index, which must resolve
/// to a `Class` or a `ForeignClass`), `proto_idx`, `name_off`, `access_flags`. The producer
/// emits one when `CreateMethodItem` sees `foreign_area != nullptr` or `IsForeign()`
/// (`assembler/assembly-emitter.cpp:1017`/`:1027`) and files it in the same `method_items` map
/// as a local method (`:1029`) -- which is why a `call` operand may point at one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonForeignMethod {
    /// The declaring foreign class's descriptor; it must be in
    /// [`SkeletonProgram::foreign_classes`].
    pub(crate) class: String,
    /// The already-mangled name the method is filed under.
    pub(crate) name: String,
    pub(crate) access_flags: u32,
}

impl SkeletonForeignMethod {
    pub(crate) fn new(
        class: impl Into<String>,
        name: impl Into<String>,
        access_flags: u32,
    ) -> SkeletonForeignMethod {
        SkeletonForeignMethod {
            class: class.into(),
            name: name.into(),
            access_flags,
        }
    }
}

/// A class of a skeleton program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonClass {
    /// Full descriptor, e.g. `Lentry/src/main/ets/pages/Index&;`. Written as-is: the `&`
    /// convention belongs to the producer, not to the file format.
    pub(crate) name: String,
    /// `None` writes `super_class_off = 0` (a root class).
    pub(crate) super_name: Option<String>,
    pub(crate) access_flags: u32,
    pub(crate) source_lang: Option<u8>,
    pub(crate) fields: Vec<SkeletonField>,
    pub(crate) methods: Vec<SkeletonMethod>,
    /// `rec.source_file`: the `StringItem` `HandleRecord` creates after the class item
    /// (`assembler/assembly-emitter.cpp:863-866`).
    pub(crate) source_file: Option<String>,
    /// The literal arrays this record owns, as indices into [`SkeletonProgram::literals`].
    /// `MakeLiteralItems` runs per program, so a record's literals are created in its own
    /// literal phase, not after every record's methods (the flat ledger's `L` gap).
    pub(crate) literals: Vec<usize>,
}

impl SkeletonClass {
    pub(crate) fn new(name: impl Into<String>) -> SkeletonClass {
        SkeletonClass {
            name: name.into(),
            super_name: None,
            access_flags: 0,
            source_lang: Some(SOURCE_LANG_ARKTS),
            fields: Vec::new(),
            methods: Vec::new(),
            source_file: None,
            literals: Vec::new(),
        }
    }

    pub(crate) fn with_super(mut self, super_name: impl Into<String>) -> SkeletonClass {
        self.super_name = Some(super_name.into());
        self
    }

    pub(crate) fn with_access_flags(mut self, access_flags: u32) -> SkeletonClass {
        self.access_flags = access_flags;
        self
    }

    pub(crate) fn with_source_lang(mut self, source_lang: u8) -> SkeletonClass {
        self.source_lang = Some(source_lang);
        self
    }

    pub(crate) fn push_field(&mut self, field: SkeletonField) {
        self.fields.push(field);
    }

    pub(crate) fn push_method(&mut self, method: SkeletonMethod) {
        self.methods.push(method);
    }
}

/// The frontend phase that observed a string. This is provenance, not an ordering rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StringPhase {
    Record,
    Method,
    LiteralContent,
    Body,
}

/// One observed string creation event. `program` is the producer input ordinal. The exact
/// reference string order is unresolved; consumers must not sort or rank these events by text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StringEvent {
    pub(crate) program: usize,
    pub(crate) phase: StringPhase,
    pub(crate) text: String,
}

/// Literal shape known to the skeleton. It does not pretend to be the frontend buffer key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiteralEventKind {
    TaggedArray,
    ModuleRecord,
}

/// Provenance for one literal allocation. `buffer_index` is the per-record allocation sequence
/// (`CompilerContext::NewLiteralIndex`, `es2panda/compiler/core/compilerContext.h:70`) and
/// `literal_key` is the frontend `litId`, `RecordName + "_" + bufferIndex`
/// (`es2panda/compiler/core/emitter/emitter.cpp:741-745`); [`literal_key`] documents where the
/// producer supplies both. `literal_index` links to the existing flat storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiteralEvent {
    pub(crate) program_ordinal: usize,
    pub(crate) buffer_index: Option<usize>,
    pub(crate) literal_key: Option<String>,
    pub(crate) kind: LiteralEventKind,
    pub(crate) owner: String,
    pub(crate) literal_index: usize,
}

/// One producer input program (or one merge-list element). The flat `classes` / `literals`
/// vectors remain compatibility storage; these indices are the order authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonUnit {
    pub(crate) program_ordinal: usize,
    pub(crate) record: String,
    pub(crate) classes: Vec<usize>,
    pub(crate) literals: Vec<usize>,
    pub(crate) string_events: Vec<StringEvent>,
    pub(crate) literal_events: Vec<LiteralEvent>,
}

/// The whole model the writer consumes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonProgram {
    pub(crate) version: Version,
    pub(crate) classes: Vec<SkeletonClass>,
    pub(crate) units: Vec<SkeletonUnit>,
    /// The literal array region, in emission order. A field value refers to an entry by its
    /// index here; the writer turns that into the item's absolute offset.
    pub(crate) literals: Vec<SkeletonLiteral>,
    /// Foreign classes, in creation order. They are laid out in the file's foreign region,
    /// which comes **before** every regular item (`ItemContainer::ComputeLayout`,
    /// `libpandafile/file_item_container.cpp:476-483`).
    pub(crate) foreign_classes: Vec<SkeletonForeignClass>,
    /// Foreign methods, in creation order. They share the method region index with local
    /// methods (`IndexType::METHOD_STRING_LITERAL`, `libpandafile/file_items.h:154-157`).
    pub(crate) foreign_methods: Vec<SkeletonForeignMethod>,
    /// The literal-array indices of every class buffer this module carries, in allocation
    /// order. Each one is the `LITERALARRAY_ID` operand of the `defineclasswithbuffer` that
    /// `ClassDefinition::Compile` emits in its record's module body
    /// (`ir/base/classDefinition.cpp:401-402`) — a dependency even when this batch generated
    /// no body for that record.
    pub(crate) class_buffers: Vec<usize>,
    /// `(record, filed name)` pairs this module's bodies name with a **`METHOD_ID` operand**,
    /// collected by the record model ([`super::record`]) for every body including the ones
    /// this batch degrades: `defineclasswithbuffer` names each class's constructor
    /// (`ir/base/classDefinition.cpp:401-402`) and `definefunc` names every function
    /// expression in its enclosing body (`compiler/core/pandagen.cpp:1516`). A class buffer's
    /// members are `METHOD` literal *values* -- array content, not operands
    /// (`ir/base/classDefinition.cpp:194`) -- so they stay out.
    ///
    /// The record is part of the identity because two records may file the same short name
    /// (`assembler/assembly-emitter.cpp:1039` keys `function_table` by `<record>.<name>`).
    pub(crate) referenced_methods: std::collections::BTreeSet<(String, String)>,
    /// Set by the whole-module lowering (`ProgramLowering::finish`): `write_program` then
    /// adds the merge-level npm-entry and internal-annotation records (`with_module_records`).
    /// A directly assembled program leaves it false and writes exactly its own classes.
    pub(crate) emit_module_records: bool,
    /// Record descriptor -> the record's source text, supplied by the driver that has it
    /// (the retire-verify entry; the product path once it is switched). The writer builds a
    /// line index from each text to turn the carried byte-offset spans into the absolute
    /// line/column the line-number program needs (`emitter.cpp:192-196`). Empty by default:
    /// a record with no source text gets no debug region, so a driver that does not supply
    /// text (the sealed codegen reading) writes exactly the bytes it wrote before.
    pub(crate) source_texts: BTreeMap<String, String>,
    /// Record descriptor -> how a span the AIM carries maps onto an offset of that record's
    /// `source_texts` entry. AIM's spans are offsets into the text the file was lowered from;
    /// the staged text the debug information describes is that text after the pipeline's edits
    /// (P2/P3/P4/P5's text release, the directive prologue, the assembly pass's rewrites). The
    /// line-number program resolves positions against the staged text, so it has to translate
    /// first (D11-6b). Empty by default: a record with no map has its spans read as offsets of
    /// `source_texts` directly, which is the case when no edit was applied.
    pub(crate) span_maps: BTreeMap<String, SpanMap>,
    /// Record descriptor -> the record's `SourceLang` (`source_lang_enum.h.erb:33-37`:
    /// TYPESCRIPT 3 / ARKTS 4), supplied by the driver that knows the build's language column
    /// (the retire-verify entry; the product path once it is switched). `es2panda` maps the
    /// filesInfo language string to the enum (`parser/program/program.h:248-258`: "ets" -> ARKTS,
    /// "ts" -> TYPESCRIPT) and every record class and method carries it
    /// (`assembler/assembly-emitter.cpp:863` `record->SetSourceLang(rec.language)`, `:1240`
    /// `method->SetSourceLang(func.language)`). Empty by default: a record with no language
    /// carrier keeps the class's own `source_lang` and emits no method `SOURCE_LANG` tag, so a
    /// driver that does not supply it (the sealed codegen reading) writes exactly the bytes it
    /// wrote before.
    pub(crate) source_langs: BTreeMap<String, u8>,
    /// Record descriptor -> the record's `source_file` carrier, supplied by the driver that
    /// knows the build's filesInfo sourceFile column (the retire-verify entry; the product path
    /// once it is switched). `CompilerImpl::Compile` sets `rec.source_file` to that column when
    /// the target API enables it (`compiler/core/compilerImpl.cpp:51-56`,
    /// `util/helpers.h:244` `SET_SOURCE_FILE_MIN_SUPPORTED_API_VERSION = 26`), `HandleRecord`
    /// creates the string (`assembler/assembly-emitter.cpp:863-867`) and `ClassItem::WriteTaggedData`
    /// writes the `SOURCE_FILE` tag (`libpandafile/file_items.cpp:373-377`). Empty by default:
    /// a record with no carrier emits no `SOURCE_FILE` tag, so a driver that does not supply it
    /// (the sealed codegen reading) writes exactly the bytes it wrote before.
    pub(crate) source_files: BTreeMap<String, String>,
}

impl Default for SkeletonProgram {
    fn default() -> Self {
        SkeletonProgram {
            version: Version::TARGET,
            classes: Vec::new(),
            units: Vec::new(),
            literals: Vec::new(),
            foreign_classes: Vec::new(),
            foreign_methods: Vec::new(),
            class_buffers: Vec::new(),
            referenced_methods: std::collections::BTreeSet::new(),
            emit_module_records: false,
            source_texts: BTreeMap::new(),
            span_maps: BTreeMap::new(),
            source_langs: BTreeMap::new(),
            source_files: BTreeMap::new(),
        }
    }
}

impl SkeletonProgram {
    pub(crate) fn new() -> SkeletonProgram {
        SkeletonProgram::default()
    }

    pub(crate) fn push_class(&mut self, mut class: SkeletonClass) {
        let class_index = self.classes.len();
        let program_ordinal = self.units.len();
        let record = class.name.clone();
        for method in &mut class.methods {
            if method.owner_record.is_none() {
                method.owner_record = Some(record.clone());
            }
        }

        let mut string_events = Vec::new();
        let mut record_string = |phase: StringPhase, text: &str| {
            string_events.push(StringEvent {
                program: program_ordinal,
                phase,
                text: text.to_string(),
            });
        };
        record_string(StringPhase::Record, &class.name);
        if let Some(source_file) = &class.source_file {
            record_string(StringPhase::Record, source_file);
        }
        for field in &class.fields {
            record_string(StringPhase::Record, &field.name);
        }
        for method in &class.methods {
            record_string(StringPhase::Method, &method.name);
            if let Some(source_file) = &method.source_file {
                record_string(StringPhase::Method, source_file);
            }
            if let Some(source_code) = &method.source_code {
                record_string(StringPhase::Method, source_code);
            }
            if let Some(code) = &method.code {
                for patch in &code.id_patches {
                    if let IdRef::Text(text) = &patch.reference {
                        record_string(StringPhase::Body, text);
                    }
                }
            }
        }

        let mut literal_events = Vec::new();
        for (buffer_index, &literal_index) in class.literals.iter().enumerate() {
            if let Some(literal) = self.literals.get(literal_index) {
                for name in literal.names() {
                    record_string(StringPhase::LiteralContent, &name);
                }
                literal_events.push(LiteralEvent {
                    program_ordinal,
                    buffer_index: Some(buffer_index),
                    literal_key: Some(Self::literal_key(&record, buffer_index)),
                    kind: match literal {
                        super::literal::SkeletonLiteral::Tagged(_) => LiteralEventKind::TaggedArray,
                        super::literal::SkeletonLiteral::Module(_) => {
                            LiteralEventKind::ModuleRecord
                        }
                    },
                    owner: record.clone(),
                    literal_index,
                });
            }
        }
        let literals = class.literals.clone();
        self.classes.push(class);
        self.units.push(SkeletonUnit {
            program_ordinal,
            record,
            classes: vec![class_index],
            literals,
            string_events,
            literal_events,
        });
    }

    /// The `litId` the frontend gives a literal buffer: `RecordName + "_" + bufferIndex`
    /// (`es2panda/compiler/core/emitter/emitter.cpp:741-745`, also `:786`). `buffer_index` is
    /// the **per-record** `CompilerContext::NewLiteralIndex()` sequence
    /// (`es2panda/compiler/core/compilerContext.h:70`), which the producer reproduces by
    /// allocation order in `record.rs`: `scopeNames` first (`:106`), the module record second
    /// (`:109`), then one index per class buffer in declaration order (`:179`). Filling the
    /// event from the position in `SkeletonClass::literals` is therefore the producer's own
    /// allocation number, not a re-derived guess.
    ///
    /// Only the lexicographic value is used downstream: `Program::literalarray_table` is a
    /// `std::map<std::string, LiteralArray>` (`assembler/assembly-program.h:37`) and
    /// `MakeLiteralItems` walks it in key order (`assembler/assembly-emitter.cpp:600-606`).
    /// The descriptor wrapper is stripped so the key reads as the merge-mode record name; the
    /// separator spelling cannot change the relative order because every record of a module
    /// comes from the same `entry/src/main/ets/...` tree.
    fn literal_key(record: &str, buffer_index: usize) -> String {
        let name = record_key(record).unwrap_or(record);
        format!("{name}_{buffer_index}")
    }

    /// Append a literal array and return the index a [`FieldValue::LiteralArray`] uses.
    pub(crate) fn push_literal(&mut self, literal: SkeletonLiteral) -> usize {
        self.literals.push(literal);
        self.literals.len() - 1
    }

    /// Declare a foreign class. Its name is filed like any other class item, so a
    /// `SkeletonClass::super_name` may point at it.
    pub(crate) fn push_foreign_class(&mut self, class: SkeletonForeignClass) {
        self.foreign_classes.push(class);
    }

    /// Declare a foreign method. It becomes a legal target for an [`IdRef::Method`] operand,
    /// which is what a `call*` instruction needs.
    pub(crate) fn push_foreign_method(&mut self, method: SkeletonForeignMethod) {
        self.foreign_methods.push(method);
    }
}

/// Why a program could not be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WriteError {
    /// One region index cannot exceed `MAX_INDEX_16` entries.
    TooManyIndexedItems(&'static str),
    DuplicateClass(String),
    UnresolvedSuperClass(String),
    /// `type_code` is above `any` (0x0E); reference-typed fields need the class index
    /// machinery of stage 2.
    NonPrimitiveTypeCode(u8),
    /// A file without classes is structurally legal but pointless; treat it as a bug.
    NoClasses,
    /// A method body that would not survive a round trip: bad bytecode, or a try/catch
    /// block whose range or handler is not an instruction boundary. Carries the method name
    /// so the diagnostic points at the code that has to change.
    InvalidCode(String),
    /// A literal array larger than the file can address.
    LiteralRegionOverflow,
    /// A literal array names a method that is not in the program, so its `METHOD` value has
    /// no offset to store.
    UnresolvedLiteralMethod(String),
    /// An id operand names an item the program does not emit, so its slot in the entity-id
    /// table has no offset. Guessing an id would produce a file that resolves to another
    /// item, which is worse than refusing.
    UnresolvedIdReference(String),
    /// The entity-id table itself is inconsistent (see [`TableError`]).
    IdTable(String),
    /// A foreign method names a foreign class the program does not declare, so its
    /// `class_idx` has no index to hold.
    UnresolvedForeignClass(String),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::TooManyIndexedItems(what) => {
                write!(f, "{what} exceeds MAX_INDEX_16 (65534), split the region")
            }
            WriteError::DuplicateClass(name) => write!(f, "duplicate class {name}"),
            WriteError::UnresolvedSuperClass(name) => {
                write!(f, "super class {name} is not in the program")
            }
            WriteError::NonPrimitiveTypeCode(code) => {
                write!(f, "field type code {code:#04x} is not a primitive")
            }
            WriteError::NoClasses => write!(f, "a program needs at least one class"),
            WriteError::InvalidCode(what) => write!(f, "invalid method body: {what}"),
            WriteError::LiteralRegionOverflow => {
                f.write_str("the literal array region does not fit in the file")
            }
            WriteError::UnresolvedLiteralMethod(name) => {
                write!(
                    f,
                    "literal array names method {name}, which is not in the program"
                )
            }
            WriteError::UnresolvedIdReference(what) => {
                write!(
                    f,
                    "id operand names {what}, which has no item in this program"
                )
            }
            WriteError::IdTable(what) => write!(f, "entity-id table: {what}"),
            WriteError::UnresolvedForeignClass(name) => {
                write!(f, "foreign class {name} is not in the program")
            }
        }
    }
}

impl From<WriteError> for ParseError {
    fn from(e: WriteError) -> ParseError {
        ParseError::Malformed(match e {
            WriteError::TooManyIndexedItems(_) => "too many indexed items",
            WriteError::DuplicateClass(_) => "duplicate class",
            WriteError::UnresolvedSuperClass(_) => "unresolved super class",
            WriteError::NonPrimitiveTypeCode(_) => "non-primitive field type",
            WriteError::NoClasses => "no classes",
            WriteError::InvalidCode(_) => "invalid method body",
            WriteError::LiteralRegionOverflow => "literal array region overflow",
            WriteError::UnresolvedLiteralMethod(_) => "unresolved literal array method",
            WriteError::UnresolvedIdReference(_) => "unresolved id reference",
            WriteError::IdTable(_) => "entity-id table",
            WriteError::UnresolvedForeignClass(_) => "unresolved foreign class",
        })
    }
}

/// Encoded size of a field item's value tags, which sit after `access_flags`.
fn field_value_size(field: &SkeletonField) -> usize {
    match &field.value {
        None => 0,
        Some(FieldValue::Int(v)) => 1 + sleb128_len(*v as i32),
        Some(FieldValue::LiteralArray(_)) => 1 + 4,
    }
}

/// Encoded size of one field item.
fn field_item_size(field: &SkeletonField) -> usize {
    2 + 2 + 4 + uleb128_len(field.access_flags) + field_value_size(field) + 1
}

/// Encoded size of one method item: fixed header, `CODE` tag when there is a body, and
/// `NOTHING`. `proto_idx` is a fixed two-byte placeholder in API 12+.
fn method_item_size(method: &SkeletonMethod, program: &SkeletonProgram) -> usize {
    let code_tag = if method.code.is_some() { 1 + 4 } else { 0 };
    let lang_tag = match method_source_lang(method, program) {
        Some(lang) if lang != SOURCE_LANG_PANDA_ASSEMBLY => 1 + 1,
        _ => 0,
    };
    // One `ANNOTATION` tag (1+4) per emitted method annotation: the SlotNumber annotation and,
    // when the function carries a non-zero expected property count, the
    // `_ESExpectedPropertyCountAnnotation` (`MethodItem::CalculateSize`,
    // `libpandafile/file_items.cpp:606`).
    let expected_tag = if method_expected_annotation(method, program) {
        1 + 4
    } else {
        0
    };
    // The concurrent-function annotation adds one more `ANNOTATION` tag (1+4)
    // (`emitter.cpp:641-668`).
    let concurrent_tag = if method_concurrent_annotation(method, program) {
        1 + 4
    } else {
        0
    };
    2 + 2
        + 4
        + uleb128_len(method.access_flags)
        + code_tag
        + lang_tag
        + expected_tag
        + concurrent_tag
        + method_debug_tags(method, program)
        + 1
}

/// Encoded size of the class-data tag list.
fn class_data_size(class: &SkeletonClass, program: &SkeletonProgram) -> usize {
    let source_lang = match class_source_lang(class, program) {
        Some(lang) if lang != SOURCE_LANG_PANDA_ASSEMBLY => 1 + 1,
        _ => 0,
    };
    // `SOURCE_FILE` tag: 1 tag byte + the 4-byte string offset
    // (`ClassItem::CalculateSizeWithoutFieldsAndMethods`, `file_items.cpp:280-282`).
    let source_file = if class_source_file(class, program).is_some() {
        1 + 4
    } else {
        0
    };
    source_lang + source_file + 1 // + NOTHING
}

/// Encoded size of one class item, everything inline included.
fn class_item_size(class: &SkeletonClass, program: &SkeletonProgram) -> usize {
    let name = StringItem::from_str(&class.name);
    name.size()
        + 4 // super_class_off
        + uleb128_len(class.access_flags)
        + uleb128_len(class.fields.len() as u32)
        + uleb128_len(class.methods.len() as u32)
        + class_data_size(class, program)
        + class.fields.iter().map(field_item_size).sum::<usize>()
        + class.methods.iter().map(|m| method_item_size(m, program)).sum::<usize>()
}

/// Encoded size of one `ForeignMethod` item (`file_format.md:392-405`): `class_idx`,
/// `proto_idx`, `name_off`, `access_flags`, and no tag list -- a foreign method never carries
/// `CODE` (`libpandafile/file_items.cpp:568-572` is the whole of `BaseMethodItem::CalculateSize`).
fn foreign_method_item_size(method: &SkeletonForeignMethod) -> usize {
    2 + 2 + 4 + uleb128_len(method.access_flags)
}

// ---------------------------------------------------------------------------
// Debug region: line-number program, debug info, slot-number annotation
// ---------------------------------------------------------------------------

/// The record name a class or method descriptor belongs to: `L&<path>&;` (no version) and
/// `L&<path>&<version>;` name `<path>` and `<path>&<version>`, the same string the build files
/// that record's carriers under (`program_emit` threads the record name lowering receives).
/// `None` for the npm / internal-annotation classes (`L@ohos…;` / `L_ES…;`), which carry no
/// per-record carrier.
fn record_key(descriptor: &str) -> Option<&str> {
    let body = descriptor.strip_prefix("L&")?.strip_suffix(';')?;
    Some(body.strip_suffix('&').unwrap_or(body))
}

/// The record a method belongs to, from its owner descriptor ([`record_key`]). `None` for the
/// npm / internal-annotation classes, which carry no source text and therefore no debug region.
fn record_of_method(method: &SkeletonMethod) -> Option<&str> {
    record_key(method.owner_record.as_deref()?)
}

/// The record a class names, from its descriptor ([`record_key`]). `None` for the npm /
/// internal-annotation classes, whose language is fixed at `ECMASCRIPT` by
/// `with_module_records` and is not carried per record.
fn record_of_class(class: &SkeletonClass) -> Option<&str> {
    record_key(&class.name)
}

/// The `SourceLang` a class item carries: the driver-supplied language carrier
/// (`SkeletonProgram::source_langs`) when present, else the class's own `source_lang`
/// (`HandleRecord`, `assembler/assembly-emitter.cpp:863`). With no carrier (the sealed codegen
/// reading) this is exactly the value the class already had, so the bytes are unchanged.
fn class_source_lang(class: &SkeletonClass, program: &SkeletonProgram) -> Option<u8> {
    record_of_class(class)
        .and_then(|record| program.source_langs.get(record).copied())
        .or(class.source_lang)
}

/// The `SourceLang` a method item carries: the record's language carrier, the same value the
/// record class carries (`func.language` is `pg->SourceLang()`, `compiler/core/emitter/emitter.cpp:51`,
/// and `method->SetSourceLang(func.language)`, `assembler/assembly-emitter.cpp:1240`). `None`
/// when the record has no carrier (the sealed codegen reading), so no method `SOURCE_LANG` tag
/// is written and the bytes are unchanged.
fn method_source_lang(method: &SkeletonMethod, program: &SkeletonProgram) -> Option<u8> {
    record_of_method(method).and_then(|record| program.source_langs.get(record).copied())
}

/// The `source_file` string a record class carries: the driver-supplied carrier
/// (`SkeletonProgram::source_files`) only. With no carrier (the sealed codegen reading) this is
/// `None`, no `SOURCE_FILE` tag is written, and the bytes are unchanged.
fn class_source_file<'a>(class: &SkeletonClass, program: &'a SkeletonProgram) -> Option<&'a str> {
    record_of_class(class).and_then(|record| program.source_files.get(record).map(String::as_str))
}

/// Whether this method emits the `_ESExpectedPropertyCountAnnotation`: a non-zero carried
/// expected property count on a method whose debug region is emitted
/// (`FunctionEmitter::GenExpectedPropertyCountAnnotation`, `compiler/core/emitter/emitter.cpp:600-619`,
/// gated by `IsEnableExpectedPropertyCountApiVersion`, `util/helpers.cpp:1033-1036`, threshold 18;
/// the debug carrier marks the API-26 product build).
fn method_expected_annotation(method: &SkeletonMethod, program: &SkeletonProgram) -> bool {
    method.expected_property_count > 0 && method_debug_enabled(method, program)
}

/// `GenConcurrentModuleRequestsAnnotation` (`compiler/core/emitter/emitter.cpp:641-668`) emits
/// `_ESConcurrentModuleRequestsAnnotation` on every `CONCURRENT_FUNCTION` method, with one
/// `ConcurrentModuleRequest` element per concurrent module request and **empty** (count 0) when
/// the function carries none. The kind is packed into `access_flags` bits 8-15
/// (`BaseMethodItem::SetFunctionKind`, `libpandafile/file_items.h:763-766`); `CONCURRENT_FUNCTION`
/// is `0x7` (`file_items.h:81`). Like the other method annotations the writer carries it in the
/// debug partition, so it rides the same `method_debug_enabled` gate.
fn method_concurrent_annotation(method: &SkeletonMethod, program: &SkeletonProgram) -> bool {
    (method.access_flags >> 8) & 0xFF == 0x7 && method_debug_enabled(method, program)
}

/// A method gets the debug region when it has a body with a carried span payload and its
/// record's source text was supplied (`SkeletonProgram::source_texts`). The sealed codegen
/// reading supplies no text, so it writes exactly the bytes it wrote before.
fn method_debug_enabled(method: &SkeletonMethod, program: &SkeletonProgram) -> bool {
    method
        .code
        .as_ref()
        .is_some_and(|code| code.debug.is_some())
        && record_of_method(method).is_some_and(|record| program.source_texts.contains_key(record))
}

/// Extra method-item tag bytes when the debug region is emitted: `DEBUG_INFO` (1+4) and
/// `ANNOTATION` (1+4), written between `CODE` and `NOTHING`
/// (`MethodItem::WriteTaggedData`, `libpandafile/file_items.cpp`).
fn method_debug_tags(method: &SkeletonMethod, program: &SkeletonProgram) -> usize {
    if method_debug_enabled(method, program) {
        10
    } else {
        0
    }
}

/// The map from the offsets AIM carries to the offsets of the text its debug information is
/// spelled in (see [`SkeletonProgram::span_maps`]).
///
/// It is the composition of the text transforms the pipeline applied to the lowered source:
/// each `stage` is one transform's edit list -- `(start, end, replacement length)` measured in
/// that transform's own input text -- applied in order. A `synthetic` segment names a run of
/// offsets that belongs to nodes the shared front end lowered from *replacement* text: those
/// nodes were built with a filler prefix of `src_start` bytes, so their offsets are
/// `src_start + local`, and the segment translates them to the replacement's offset in the
/// staged text. Nothing else in AIM uses that range.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SpanMap {
    stages: Vec<Vec<(u32, u32, u32)>>,
    synthetic: Vec<(u32, u32, u32)>,
    /// When set, every offset at or above it is a **staged-text** offset (the staging lowered
    /// the text a rewrite produced with a filler prefix of this length, so its spans came out
    /// as `base + staged offset`); such an offset maps to itself minus the base and does not
    /// run through the stages. The opened text is shorter than the base, so no first-lowering
    /// span can be mistaken for one.
    content_base: Option<u32>,
}

impl SpanMap {
    pub(crate) fn new() -> SpanMap {
        SpanMap::default()
    }

    /// Append one text transform's edits, measured in that transform's input text.
    pub(crate) fn with_stage(mut self, edits: &[(usize, usize, String)]) -> SpanMap {
        if !edits.is_empty() {
            let mut stage: Vec<(u32, u32, u32)> = edits
                .iter()
                .map(|(start, end, replacement)| {
                    (*start as u32, *end as u32, replacement.len() as u32)
                })
                .collect();
            stage.sort_by_key(|(start, _, _)| *start);
            self.stages.push(stage);
        }
        self
    }

    /// Name one synthesized run: offsets `[src_start, src_start + src_len)` map to `dst_start`.
    pub(crate) fn with_synthetic(
        mut self,
        src_start: u32,
        src_len: u32,
        dst_start: u32,
    ) -> SpanMap {
        if src_len > 0 {
            self.synthetic.push((src_start, src_len, dst_start));
        }
        self
    }

    /// `true` from this offset on: those spans are staged-text offsets (see the field docs).
    pub(crate) fn with_content_base(mut self, base: u32) -> SpanMap {
        self.content_base = Some(base);
        self
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.stages.is_empty() && self.synthetic.is_empty() && self.content_base.is_none()
    }

    /// The offset of the staged text that the AIM offset names.
    ///
    /// `u32::MAX` is the writer's invalid marker and passes through. A position inside a
    /// replaced range keeps its relative offset, clamped into the replacement: a substituted
    /// literal's own nodes are measured at the access they replace, and the replacement starts
    /// where that access did.
    pub(crate) fn map(&self, offset: u32) -> u32 {
        if offset == u32::MAX {
            return offset;
        }
        if let Some(base) = self.content_base {
            if offset >= base {
                return offset - base;
            }
        }
        for (start, length, destination) in &self.synthetic {
            if offset >= *start && offset < start.saturating_add(*length) {
                return destination + (offset - start);
            }
        }
        let mut at = offset;
        for stage in &self.stages {
            let mut delta: i64 = 0;
            let mut placed = false;
            for (start, end, replacement) in stage {
                if at < *start {
                    break;
                }
                if at >= *end {
                    delta += *replacement as i64 - (*end - *start) as i64;
                    continue;
                }
                let inside = (at - start).min(*replacement) as i64;
                at = (*start as i64 + delta + inside) as u32;
                placed = true;
                break;
            }
            if !placed {
                at = (at as i64 + delta) as u32;
            }
        }
        at
    }
}

/// A source line index: the byte offset of every line start. `GetLineIndex().GetLocation`
/// (`compiler/core/emitter/emitter.cpp:192-196`) turns a byte offset into a 1-based line and a
/// 1-based column; the line-number program stores the line and `column - 1` (0-based).
struct LineIndex {
    line_starts: Vec<u32>,
    /// AIM offset -> staged-text offset, when the record's spans are not already staged offsets
    /// ([`SpanMap`]).
    span_map: Option<SpanMap>,
}

impl LineIndex {
    fn new(source: &str) -> LineIndex {
        LineIndex::new_with_map(source, None)
    }

    fn new_with_map(source: &str, span_map: Option<&SpanMap>) -> LineIndex {
        let mut line_starts = vec![0u32];
        for (index, byte) in source.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push(index as u32 + 1);
            }
        }
        LineIndex {
            line_starts,
            span_map: span_map.filter(|map| !map.is_empty()).cloned(),
        }
    }

    /// The staged-text offset an AIM offset names.
    fn stage_offset(&self, offset: u32) -> u32 {
        match &self.span_map {
            Some(map) => map.map(offset),
            None => offset,
        }
    }

    /// 1-based line of a byte offset.
    fn line(&self, offset: u32) -> u32 {
        self.line_of(self.stage_offset(offset))
    }

    /// 0-based column of a byte offset (`GetLocation(offset).col - 1`).
    fn column(&self, offset: u32) -> u32 {
        let offset = self.stage_offset(offset);
        let line = self.line_of(offset);
        offset - self.line_starts[line as usize - 1]
    }

    /// The line of an offset that is already a staged-text offset.
    fn line_of(&self, offset: u32) -> u32 {
        self.line_starts.partition_point(|&start| start <= offset) as u32
    }
}

/// `LineNumberProgramItem::EmitSpecialOpcode` (`libpandafile/file_items.cpp:1465-1478`):
/// `OPCODE_BASE = 12`, `LINE_BASE = -4`, `LINE_RANGE = 15`.
fn lnps_emit_special(data: &mut Vec<u8>, pc_inc: u32, line_inc: i32) -> bool {
    if line_inc < -4 || (line_inc + 4) >= 15 {
        return false;
    }
    let opcode = (line_inc + 4) as usize + pc_inc as usize * 15 + 12;
    if opcode > u8::MAX as usize {
        return false;
    }
    data.push(opcode as u8);
    true
}

/// `EmitAdvancePc`: opcode 1 + uleb128 into the constant pool.
fn lnps_advance_pc(data: &mut Vec<u8>, pool: &mut Vec<u8>, value: u32) {
    data.push(0x01);
    write_uleb128(pool, value);
}

/// `EmitAdvanceLine`: opcode 2 + sleb128 into the constant pool.
fn lnps_advance_line(data: &mut Vec<u8>, pool: &mut Vec<u8>, value: i32) {
    data.push(0x02);
    write_sleb128(pool, value);
}

/// `Function::EmitNumber` (`assembler/assembly-emitter.cpp:1681-1697`).
fn lnps_emit_number(data: &mut Vec<u8>, pool: &mut Vec<u8>, pc_inc: u32, line_inc: i32) {
    if lnps_emit_special(data, pc_inc, line_inc) {
        return;
    }
    if pc_inc != 0 {
        lnps_advance_pc(data, pool, pc_inc);
        if lnps_emit_special(data, 0, line_inc) {
            return;
        }
        lnps_advance_line(data, pool, line_inc);
        lnps_emit_special(data, 0, 0);
    } else {
        lnps_advance_line(data, pool, line_inc);
        lnps_emit_special(data, 0, 0);
    }
}

/// `EmitColumn` (`file_items.cpp:1420-1427`): an advance-pc first when pc moved, then opcode
/// 0x0b + uleb128 column into the constant pool.
fn lnps_emit_column(data: &mut Vec<u8>, pool: &mut Vec<u8>, pc_inc: u32, column: u32) {
    if pc_inc != 0 {
        lnps_advance_pc(data, pool, pc_inc);
    }
    data.push(0x0b);
    write_uleb128(pool, column);
}

/// `Function::BuildLineNumberProgram` (`assembler/assembly-emitter.cpp:1746-1810`) in debug
/// mode: walk the finished instruction stream, emit a line change then a column change per
/// instruction, accumulating the byte advance between changes. Returns the opcode stream, the
/// constant pool, and `line_start` (the first instruction's line, `DebugInfoItem::SetLineNumber`).
///
/// Local-variable start/end opcodes are not emitted: the carried payload has no register /
/// start / length for them (`Function::CollectLocalVariable`), a recorded residue.
/// libstdc++ `std::sort` (`bits/stl_algo.h` `__sort`): introsort (`__introsort_loop`) followed
/// by `__final_insertion_sort`. `Function::CollectLocalVariable` sorts its local-variable events
/// with `std::sort` (`runtime_core/assembler/assembly-emitter.cpp:1732-1743`), which is **not**
/// stable: events the comparator ranks equal (one instruction ordinal, distinct registers) keep
/// the introsort permutation of the `local_variable_debug` input order, not the input order a
/// stable sort would preserve. This is a literal port of that algorithm (GCC 13 libstdc++, the
/// Orson Peters introsort unchanged since GCC 5), index-based over one mutable slice; `T: Copy`
/// because the event tuple is `Copy`. The `_S_threshold` is 16 (`stl_algo.h:1848`).
fn introsort_by<T: Copy, F: Fn(&T, &T) -> bool + Copy>(v: &mut [T], comp: F) {
    let n = v.len();
    if n == 0 {
        return;
    }
    // `std::__lg(n)` = `bit_width(n) - 1` = floor(log2(n)) (`stl_algobase.h:1515`).
    let depth = (usize::BITS as usize - 1 - n.leading_zeros() as usize) * 2;
    introsort_loop(v, 0, n, depth, comp);
    final_insertion_sort(v, 0, n, comp);
}

/// `__introsort_loop` (`stl_algo.h:1918`): partition until each block is <= 16, recursing on the
/// right block and looping on the left; at depth 0 fall back to heapsort (`__partial_sort`).
fn introsort_loop<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    mut last: usize,
    mut depth: usize,
    comp: F,
) {
    while last - first > 16 {
        if depth == 0 {
            heap_select(v, first, last, last, comp);
            sort_heap(v, first, last, comp);
            return;
        }
        depth -= 1;
        let cut = unguarded_partition_pivot(v, first, last, comp);
        introsort_loop(v, cut, last, depth, comp);
        last = cut;
    }
}

/// `__final_insertion_sort` (`stl_algo.h:1854`).
fn final_insertion_sort<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    last: usize,
    comp: F,
) {
    if last - first > 16 {
        insertion_sort(v, first, first + 16, comp);
        unguarded_insertion_sort(v, first + 16, last, comp);
    } else {
        insertion_sort(v, first, last, comp);
    }
}

/// `__insertion_sort` (`stl_algo.h:1812`): the `comp(i, first)` branch moves `*i` to `first` and
/// shifts `[first, i)` right one (`_GLIBCXX_MOVE_BACKWARD3`), which is `rotate_right(1)` on
/// `[first, i]`; otherwise `__unguarded_linear_insert`.
fn insertion_sort<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    last: usize,
    comp: F,
) {
    if first == last {
        return;
    }
    for i in first + 1..last {
        if comp(&v[i], &v[first]) {
            v[first..=i].rotate_right(1);
        } else {
            unguarded_linear_insert(v, i, comp);
        }
    }
}

/// `__unguarded_linear_insert` (`stl_algo.h:1791`): shift `*last` left past every element it is
/// less than. The `p > 0` guard never fires in valid use (the first block's minimum is the
/// sentinel), and the net permutation is `rotate_right(1)` on `[p, last]`.
fn unguarded_linear_insert<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    last: usize,
    comp: F,
) {
    let val = v[last];
    let mut p = last;
    while p > 0 && comp(&val, &v[p - 1]) {
        p -= 1;
    }
    v[p..=last].rotate_right(1);
}

/// `__unguarded_insertion_sort` (`stl_algo.h:1836`).
fn unguarded_insertion_sort<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    last: usize,
    comp: F,
) {
    for i in first..last {
        unguarded_linear_insert(v, i, comp);
    }
}

/// `__unguarded_partition_pivot` (`stl_algo.h:1893`): median-of-three to `first`, then partition
/// `[first+1, last)` around the pivot held at `first`.
fn unguarded_partition_pivot<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    last: usize,
    comp: F,
) -> usize {
    let mid = first + (last - first) / 2;
    move_median_to_first(v, first, first + 1, mid, last - 1, comp);
    unguarded_partition(v, first + 1, last, first, comp)
}

/// `__move_median_to_first` (`stl_algo.h:85`).
fn move_median_to_first<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    result: usize,
    a: usize,
    b: usize,
    c: usize,
    comp: F,
) {
    if comp(&v[a], &v[b]) {
        if comp(&v[b], &v[c]) {
            v.swap(result, b);
        } else if comp(&v[a], &v[c]) {
            v.swap(result, c);
        } else {
            v.swap(result, a);
        }
    } else if comp(&v[a], &v[c]) {
        v.swap(result, a);
    } else if comp(&v[b], &v[c]) {
        v.swap(result, c);
    } else {
        v.swap(result, b);
    }
}

/// `__unguarded_partition` (`stl_algo.h:1871`).
fn unguarded_partition<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    mut first: usize,
    mut last: usize,
    pivot: usize,
    comp: F,
) -> usize {
    loop {
        while comp(&v[first], &v[pivot]) {
            first += 1;
        }
        last -= 1;
        while comp(&v[pivot], &v[last]) {
            last -= 1;
        }
        if !(first < last) {
            return first;
        }
        v.swap(first, last);
        first += 1;
    }
}

/// `__heap_select` (`stl_algo.h:1631`) with `middle == last` is `__make_heap` over the whole
/// range (the `middle..last` loop is empty); `__partial_sort` then `__sort_heap`s it.
fn heap_select<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    middle: usize,
    last: usize,
    comp: F,
) {
    make_heap(v, first, middle, comp);
    for i in middle..last {
        if comp(&v[i], &v[first]) {
            pop_heap(v, first, middle, i, comp);
        }
    }
}

/// `__make_heap` (`stl_heap.h:340`).
fn make_heap<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    last: usize,
    comp: F,
) {
    if last - first < 2 {
        return;
    }
    let len = last - first;
    let mut parent = (len - 2) / 2;
    loop {
        let value = v[first + parent];
        adjust_heap(v, first, parent, len, value, comp);
        if parent == 0 {
            return;
        }
        parent -= 1;
    }
}

/// `__adjust_heap` (`stl_heap.h:224`).
fn adjust_heap<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    hole: usize,
    len: usize,
    value: T,
    comp: F,
) {
    let top = hole;
    let mut hole = hole;
    let mut second_child = hole;
    while second_child < (len - 1) / 2 {
        second_child = 2 * (second_child + 1);
        if comp(&v[first + second_child], &v[first + second_child - 1]) {
            second_child -= 1;
        }
        v[first + hole] = v[first + second_child];
        hole = second_child;
    }
    if (len & 1) == 0 && second_child == (len - 2) / 2 {
        second_child = 2 * (second_child + 1);
        v[first + hole] = v[first + second_child - 1];
        hole = second_child - 1;
    }
    push_heap(v, first, hole, top, value, comp);
}

/// `__push_heap` (`stl_heap.h:135`); `parent` is computed only while `hole > top` so the
/// `hole - 1` never underflows (the C++ signed `(0-1)/2` truncates to 0 and the loop guard
/// `hole > top` already excludes it).
fn push_heap<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    hole: usize,
    top: usize,
    value: T,
    comp: F,
) {
    let mut hole = hole;
    while hole > top {
        let parent = (hole - 1) / 2;
        if !comp(&v[first + parent], &value) {
            break;
        }
        v[first + hole] = v[first + parent];
        hole = parent;
    }
    v[first + hole] = value;
}

/// `__pop_heap` (`stl_heap.h:254`).
fn pop_heap<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    last: usize,
    result: usize,
    comp: F,
) {
    let value = v[result];
    v[result] = v[first];
    adjust_heap(v, first, 0, last - first, value, comp);
}

/// `__sort_heap` (`stl_heap.h:419`).
fn sort_heap<T: Copy, F: Fn(&T, &T) -> bool + Copy>(
    v: &mut [T],
    first: usize,
    mut last: usize,
    comp: F,
) {
    while last - first > 1 {
        last -= 1;
        pop_heap(v, first, last, last, comp);
    }
}

fn build_line_number_program(
    code: &CodeItem,
    debug: &BodyDebug,
    line_index: &LineIndex,
    table: &mut StringTable,
) -> (Vec<u8>, Vec<u8>, u32) {
    let mut data: Vec<u8> = Vec::new();
    let mut pool: Vec<u8> = Vec::new();
    let stream = match code.decode() {
        Ok(stream) => stream,
        Err(_) => {
            data.push(0x00);
            return (data, pool, 0);
        }
    };
    if stream.is_empty() {
        data.push(0x00);
        return (data, pool, 0);
    }
    let spans: BTreeMap<u32, (u32, u32)> = debug
        .insns
        .iter()
        .map(|insn| (insn.pc, (insn.start, insn.end)))
        .collect();
    // `UpdateForReturnIns` (`emitter.cpp:172-199`): a return takes the node end, every other
    // instruction its start; an instruction with no AST node gets `INVALID_LINE`/`INVALID_COL`
    // (`-1`). The front-allocated prelude and any node the walker did not cover carry no span,
    // so they take the invalid pair -- which is what the reference records for most methods.
    let line_col = |pc: usize, mnemonic: &str| -> (u32, u32) {
        // `UpdateForReturnIns` (`compiler/core/emitter/emitter.cpp:181-196`): a
        // RETURN/RETURNUNDEFINED takes the enclosing `ScriptFunction.Range().end`, not the
        // return statement's own end. The function's full span end is carried in
        // `function_end`; the module entry has no `ScriptFunction` ancestor, so its returns
        // stay invalid (`u32::MAX`), which is what the reference records for `func_main_0`.
        if mnemonic == "return" || mnemonic == "returnundefined" {
            if debug.function_end == u32::MAX {
                return (u32::MAX, u32::MAX);
            }
            return (
                line_index.line(debug.function_end),
                line_index.column(debug.function_end),
            );
        }
        match spans.get(&(pc as u32)).copied() {
            Some((start, _end)) => (line_index.line(start), line_index.column(start)),
            None => (u32::MAX, u32::MAX),
        }
    };
    let (first_line, _) = line_col(stream[0].pc, stream[0].mnemonic());

    // `Function::CollectLocalVariable` (`assembly-emitter.cpp:1721-1745`): one event at each
    // variable's start ordinal and one at `start + length` (its end), skipping parameters
    // (`IsParameter(reg)` = `reg >= regs_num`, `assembly-function.h:206`), sorted by ordinal;
    // at one ordinal the same register orders by start so an ending variable precedes the one
    // that reuses its register. A stable sort keeps the `local_variable_debug` order for the
    // distinct-register ties, which is what the reference emits for the function scope.
    let num_vregs = code.num_vregs;
    let mut events: Vec<(u32, usize, bool)> = Vec::new();
    for (index, local) in debug.locals.iter().enumerate() {
        if local.reg >= num_vregs {
            continue;
        }
        // Only a binding whose name string the record created (`local_variable_debug`) is a
        // `GenScopeVariableInfo` entry; a register the walker bound but the binder did not file
        // as a local (a synthesised `##var`, a TS-only `_Params` spelling) emits nothing.
        if table.get(&local.name).is_none() {
            continue;
        }
        events.push((local.start, index, true));
        events.push((local.end, index, false));
    }
    // `std::sort` here is libstdc++ introsort, not a stable sort (`CollectLocalVariable`,
    // `assembly-emitter.cpp:1732-1743`): the comparator ranks by instruction ordinal, and at one
    // ordinal the same register orders by start so an ending variable precedes the one reusing
    // its register; distinct-register ties are left in the introsort permutation of the
    // `local_variable_debug` input order. `introsort_by` is the literal port of that `std::sort`.
    let less = |a: &(u32, usize, bool), b: &(u32, usize, bool)| -> bool {
        if a.0 == b.0 {
            let av = &debug.locals[a.1];
            let bv = &debug.locals[b.1];
            if av.reg == bv.reg {
                return av.start < bv.start;
            }
        }
        a.0 < b.0
    };
    introsort_by(&mut events, less);

    let mut prev_line = first_line as i32;
    let mut prev_column = u32::MAX;
    let mut pc_inc = 0u32;
    let num_ins = stream.len();
    let mut cursor = 0usize;
    // `Function::BuildLineNumberProgram` (`assembly-emitter.cpp:1746-1810`): walk the
    // instructions up to each local-variable event ordinal, emit the line/column changes, then
    // flush the accumulated pc advance and emit the event; after the last event walk the rest.
    let emit_insn = |data: &mut Vec<u8>,
                     pool: &mut Vec<u8>,
                     insn: &super::isa::Instruction,
                     prev_line: &mut i32,
                     prev_column: &mut u32,
                     pc_inc: &mut u32| {
        let (line, column) = line_col(insn.pc, insn.mnemonic());
        let line_inc = line as i32 - *prev_line;
        if line_inc != 0 {
            *prev_line = line as i32;
            lnps_emit_number(data, pool, *pc_inc, line_inc);
            *pc_inc = 0;
        }
        if column != *prev_column {
            lnps_emit_column(data, pool, *pc_inc, column);
            *pc_inc = 0;
            *prev_column = column;
        }
        *pc_inc += insn.size() as u32;
    };
    for (ordinal, index, is_start) in &events {
        let end = (*ordinal as usize).min(num_ins);
        while cursor < end {
            emit_insn(
                &mut data,
                &mut pool,
                &stream[cursor],
                &mut prev_line,
                &mut prev_column,
                &mut pc_inc,
            );
            cursor += 1;
        }
        // `TryEmitPc` then `EmitLocalVariable` (`assembly-emitter.cpp:1641-1672`).
        if pc_inc != 0 {
            lnps_advance_pc(&mut data, &mut pool, pc_inc);
            pc_inc = 0;
        }
        let local = &debug.locals[*index];
        if *is_start {
            // `EmitStartLocalExtended` (`file_items.cpp:1435-1451`): opcode, sleb register, then
            // the name / type / type-signature string offsets into the constant pool. The type
            // and signature are both "any" (`Function::EmitLocalVariable`, `:1655-1660`).
            let name_ref = table
                .get(&local.name)
                .expect("event local name was filtered in");
            let name_off = table.offset_of(name_ref);
            let any_ref = table.intern("any");
            let any_off = table.offset_of(any_ref);
            data.push(0x04);
            write_sleb128(&mut data, local.reg as i32);
            write_uleb128(&mut pool, name_off);
            write_uleb128(&mut pool, any_off);
            write_uleb128(&mut pool, any_off);
        } else {
            // `EmitEndLocal` (`file_items.cpp:1453-1457`): opcode, sleb register.
            data.push(0x05);
            write_sleb128(&mut data, local.reg as i32);
        }
    }
    while cursor < num_ins {
        emit_insn(
            &mut data,
            &mut pool,
            &stream[cursor],
            &mut prev_line,
            &mut prev_column,
            &mut pc_inc,
        );
        cursor += 1;
    }
    data.push(0x00); // END_SEQUENCE
    (data, pool, first_line)
}

/// `DebugInfoItem::Write` (`file_items.cpp:1580-1612`): line_start, num_parameters (0 — every
/// reference debug info has none), the constant pool, and the line-number program's index.
fn debug_info_bytes(line_num: u32, pool: &[u8], lnps_index: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_uleb128(&mut out, line_num);
    write_uleb128(&mut out, 0);
    write_uleb128(&mut out, pool.len() as u32);
    out.extend_from_slice(pool);
    write_uleb128(&mut out, lnps_index);
    out
}

/// `AnnotationItem::Write` (`file_items.cpp:1344-1399`) for a single-element u32 annotation
/// (the `SlotNumber` and `ExpectedPropertyCount` method annotations): class index, count 1,
/// name offset, the inline u32 value, and the U32 tag `'7'` (`Value::GetTypeAsChar`,
/// `assembler/annotation.h:135`). The u32 value is inline because `Elem` sets
/// `NeedsEmit(!Is32bit())` (`file_items.h:1638`).
fn u32_element_annotation_bytes(class_index: u16, name_off: u32, slots_num: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&class_index.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&name_off.to_le_bytes());
    out.extend_from_slice(&slots_num.to_le_bytes());
    out.push(b'7');
    out
}

/// The precomputed debug payload of one method, sized before the layout so its offsets are
/// known when the method item and the id table are written.
struct MethodDebug {
    lnps_data: Vec<u8>,
    constant_pool: Vec<u8>,
    line_num: u32,
    slots_num: u32,
}

/// Align `value` up to the next multiple of four.
fn align4(value: u32) -> u32 {
    value.wrapping_add(3) & !3
}

/// `ACC_ANNOTATION` (`libpandafile/modifiers.h:38`).
const ACC_ANNOTATION: u32 = 0x2000;

/// The merge-level records `es2abc` adds beside the source files' own records, produced the
/// way the producer produces them and placed in the creation order `EmitPrograms` gives them:
///
/// * the **npm entry** records -- `ModuleHelpers::CompileNpmModuleEntryList`
///   (`es2panda/util/moduleHelpers.cpp:21-67`) turns every `name:field` line of the product's
///   `npmEntries.txt` ([`crate::build::compile::abc_compile::NPM_ENTRIES`]) into one record with
///   a single `u8` field named `field` and value `0`. `Record`'s constructor sets `ACC_PUBLIC`
///   (`assembler/assembly-record.h:51-55`) and the language is `DEFAULT_LANGUAGE = ECMASCRIPT`
///   (`extensions/extensions.h:30`, `source_lang_enum.h.erb:33`). `MakeRecordItems` walks the
///   program's `record_table` (`std::map`) in **name order**, so the classes are name-sorted.
///   The npm program is its own merge-list element keyed by the `npmEntries.txt` path, which
///   sorts before the relative source paths, so its classes are created **first**.
/// * the three **internal annotation** records -- `Emitter`'s constructor adds
///   `_ESSlotNumberAnnotation` / `_ESConcurrentModuleRequestsAnnotation`
///   (`compiler/core/emitter/emitter.cpp:1333-1351`) and `_ESExpectedPropertyCountAnnotation`
///   (`:1152-1158`) to every file program with `ACC_ANNOTATION` (over the default `ACC_PUBLIC`)
///   and no field. They are created in the **first** file program's `MakeRecordItems`, after
///   that program's own record (`L&...` sorts before `L_ES...`), and dedup keeps them once.
///
/// These are plain `ClassItem`s, not `ForeignClassItem`s: a foreign class carries only a name,
/// while these carry fields/flags (`HandleRecord`, `assembly-emitter.cpp:855-881`).
fn with_module_records(program: &SkeletonProgram) -> SkeletonProgram {
    let mut merged = program.clone();
    let file_units = merged.units.len();

    let mut npm: Vec<(&str, &str)> = crate::build::compile::abc_compile::NPM_ENTRIES
        .lines()
        .filter_map(|line| line.split_once(':'))
        .collect();
    npm.sort_by(|a, b| a.0.cmp(b.0));
    for (name, field) in npm {
        let mut class = SkeletonClass::new(format!("L{name};"));
        class.access_flags = super::lower::ACC_PUBLIC;
        class.source_lang = Some(SOURCE_LANG_ECMASCRIPT);
        class.push_field(SkeletonField::new(field, 0x04, 0).with_value(FieldValue::Int(0)));
        merged.push_class(class);
    }
    let npm_count = merged.units.len() - file_units;

    for name in [
        "_ESConcurrentModuleRequestsAnnotation",
        "_ESExpectedPropertyCountAnnotation",
        "_ESSlotNumberAnnotation",
    ] {
        let mut class = SkeletonClass::new(format!("L{name};"));
        class.access_flags = super::lower::ACC_PUBLIC | ACC_ANNOTATION;
        class.source_lang = Some(SOURCE_LANG_ECMASCRIPT);
        merged.push_class(class);
    }

    // Creation order: npm program first, then the first file program. The three annotation
    // records belong to that program's `record_table` (`Emitter`'s ctor adds them to every file
    // program, `compiler/core/emitter/emitter.cpp:695-700`; dedup keeps the first program's
    // copies), so `MakeRecordItems` creates them in the same phase as the program's own record
    // — before that program's `MakeFunctionItems`/`MakeLiteralItems` phases
    // (`MakeItemsForSingleProgram`, `assembler/assembly-emitter.cpp:1353-1370`). They join the
    // first file unit's class list, after its own record (`L&…` sorts before `L_ES…` in the
    // `std::map` walk).
    let units = std::mem::take(&mut merged.units);
    let (files, added) = units.split_at(file_units);
    let (npm_units, anno_units) = added.split_at(npm_count);
    let mut ordered: Vec<SkeletonUnit> = npm_units.to_vec();
    if let Some(first) = files.first() {
        let mut first = first.clone();
        for anno in anno_units {
            first.classes.extend(anno.classes.iter().copied());
        }
        ordered.push(first);
        ordered.extend(files.iter().skip(1).cloned());
    } else {
        ordered.extend_from_slice(anno_units);
    }
    merged.units = ordered;
    merged
}

/// Apply the driver-supplied `source_file` carriers to the record classes: the carrier text
/// replaces the model's placeholder so the container creates the string the producer created
/// (`HandleRecord`, `assembler/assembly-emitter.cpp:863-867`). Every function of the record
/// carries the same `source_file` (`FunctionEmitter::GenSourceFileDebugInfo`,
/// `compiler/core/emitter/emitter.cpp:510-516`: `pg_->SourceFile()` is the same filesInfo
/// column), a dedup hit on the record's string; and the module entry (`func_main_0`, the
/// function whose root node `IsProgram`) carries `source_code = "not supported"` in a debug
/// build (`:523-529`, `IsRecordDebugSource` off). Only called when a carrier exists; the sealed
/// codegen reading supplies none and keeps its bytes.
fn apply_source_files(program: &SkeletonProgram) -> SkeletonProgram {
    let mut owned = program.clone();
    for class in &mut owned.classes {
        let record = record_of_class(class).map(str::to_string);
        if let Some(record) = record {
            if let Some(text) = program.source_files.get(&record) {
                class.source_file = Some(text.clone());
                let debug_build = program.source_texts.contains_key(&record);
                for method in &mut class.methods {
                    method.source_file = Some(text.clone());
                    if debug_build && method.name == "func_main_0" {
                        method.source_code = Some(String::from("not supported"));
                    }
                }
            }
        }
    }
    owned
}

/// Write a whole skeleton `.abc` file.
pub(crate) fn write_program(program: &SkeletonProgram) -> Result<Vec<u8>, WriteError> {
    if program.classes.is_empty() {
        return Err(WriteError::NoClasses);
    }
    let merged;
    let program = if program.emit_module_records {
        merged = with_module_records(program);
        &merged
    } else {
        program
    };
    // The record `source_file` carrier overrides the model's placeholder text before the
    // container creates the string items, so the string's content and creation position are the
    // carrier's. With no carrier the program is untouched (the sealed codegen reading).
    let with_sources;
    let program = if program.source_files.is_empty() {
        program
    } else {
        with_sources = apply_source_files(program);
        &with_sources
    };
    let container = super::item_container::ItemContainer::build(program);
    let mut reference_layout = container.reference_layout().clone();

    // Debug region plan: one line-number program / debug info / SlotNumber annotation per body
    // method whose record's source text was supplied (`SkeletonProgram::source_texts`). Built
    // before the layout so every item size -- and therefore every offset -- is known. With no
    // source text (the sealed codegen reading) the plan is empty and the bytes are unchanged.
    let debug_any = program.classes.iter().any(|class| {
        class
            .methods
            .iter()
            .any(|m| method_debug_enabled(m, program))
    });
    let mut debug_plan: BTreeMap<(usize, usize), MethodDebug> = BTreeMap::new();
    let mut debug_order: Vec<(usize, usize)> = Vec::new();
    let mut debug_enabled: BTreeSet<(usize, usize)> = BTreeSet::new();
    if debug_any {
        // The line-number program itself is built after the layout fixes every string offset
        // (its `StartLocalExtended` operands name string items); here only the creation order
        // and the enabled set are collected.
        for event in &reference_layout.items {
            if let super::layout::LayoutItem::Code { class, method } = event {
                let m = &program.classes[*class].methods[*method];
                if !method_debug_enabled(m, program) {
                    continue;
                }
                debug_order.push((*class, *method));
                debug_enabled.insert((*class, *method));
            }
        }
        // The annotation element name strings, placed in the string region before the code
        // items. `AddMethodAndParamsAnnotations` creates each method's annotations in metadata
        // order — ExpectedPropertyCount before SlotNumber (`emitter.cpp:80-85`,
        // `assembly-emitter.cpp:1189-1196`) — so the first debug method decides which element
        // string is created first: its ExpectedPropertyCount annotation (when it carries a
        // count) precedes its SlotNumber annotation.
        let slot_name = String::from("SlotNumber");
        let expected_name = String::from("ExpectedPropertyCount");
        let first_expected = debug_order.first().is_some_and(|&(class, method)| {
            program.classes[class].methods[method].expected_property_count > 0
        });
        let mut names: Vec<String> = Vec::new();
        if first_expected {
            names.push(expected_name);
            names.push(slot_name);
        } else {
            names.push(slot_name);
            if debug_order.iter().any(|&(class, method)| {
                program.classes[class].methods[method].expected_property_count > 0
            }) {
                names.push(expected_name);
            }
        }
        let first_code = reference_layout
            .items
            .iter()
            .position(|item| matches!(item, super::layout::LayoutItem::Code { .. }));
        let mut at = first_code.unwrap_or(reference_layout.items.len());
        for name in names {
            let present = reference_layout.items.iter().any(
                |item| matches!(item, super::layout::LayoutItem::String(text) if text == &name),
            );
            if !present {
                reference_layout
                    .items
                    .insert(at, super::layout::LayoutItem::String(name));
                at += 1;
            }
        }
    }

    // The CLASS region index carries only the classes an emitted item's index dependencies
    // name: a field names its class and its type (`BaseFieldItem` ctor,
    // `libpandafile/file_items.cpp:1207-1212`), a method names its class and its proto
    // (`BaseMethodItem` ctor, `:533-539`), an annotation names its class (`AnnotationItem` ctor,
    // `file_items.h:1684-1688`). `RebuildIndexSection` walks the emitted items and adds those
    // dependencies (`file_item_container.cpp:528-606`); a class with no field, no method and no
    // emitted annotation referencing it never enters the index. The two internal annotation
    // classes the writer emits annotations for are named by those annotations
    // (`emitter.cpp:607/643`); the third (`_ESConcurrentModuleRequestsAnnotation`) is referenced
    // only by a concurrent-function annotation, which this corpus never emits.
    let emits_expected = program.classes.iter().any(|class| {
        class
            .methods
            .iter()
            .any(|m| method_expected_annotation(m, program))
    });
    let emits_concurrent = program.classes.iter().any(|class| {
        class
            .methods
            .iter()
            .any(|m| method_concurrent_annotation(m, program))
    });
    let class_referenced: Vec<bool> = program
        .classes
        .iter()
        .map(|class| {
            !class.fields.is_empty()
                || !class.methods.is_empty()
                || (debug_any && class.name == "L_ESSlotNumberAnnotation;")
                || (emits_expected && class.name == "L_ESExpectedPropertyCountAnnotation;")
                || (emits_concurrent && class.name == "L_ESConcurrentModuleRequestsAnnotation;")
        })
        .collect();
    let num_referenced_classes = class_referenced
        .iter()
        .filter(|&&referenced| referenced)
        .count();

    // 1. Class-id order is class-name order: the header's ClassIndex is sorted by the MUTF-8
    //    bytes of the descriptor so the runtime can binary-search it.
    let mut order: Vec<usize> = (0..program.classes.len()).collect();
    let keys: Vec<Vec<u8>> = program
        .classes
        .iter()
        .map(|c| encode_mutf8(&c.name))
        .collect();
    order.sort_by(|&a, &b| keys[a].cmp(&keys[b]));
    for pair in order.windows(2) {
        if keys[pair[0]] == keys[pair[1]] {
            return Err(WriteError::DuplicateClass(
                program.classes[pair[0]].name.clone(),
            ));
        }
    }
    // 2. Primitive types used by fields, ascending: the first entries of the class region
    //    index. `type_idx` in a field item is an index into this array.
    let mut primitives: Vec<u8> = Vec::new();
    for class in &program.classes {
        for field in &class.fields {
            if !is_supported_field_type(field.type_code) {
                return Err(WriteError::NonPrimitiveTypeCode(field.type_code));
            }
            primitives.push(field.type_code);
        }
    }
    primitives.sort_unstable();
    primitives.dedup();

    // 3. Intern every string in the shared ReferenceLayout. Looking up the refs below uses
    //    `intern` again but cannot change placement order. StringEvent is not an order input.
    let num_classes = program.classes.len();
    let mut table = StringTable::new();
    for item in &reference_layout.items {
        if let super::layout::LayoutItem::String(text) = item {
            table.intern(text);
        }
    }
    let mut field_refs: Vec<Vec<StringRef>> = vec![Vec::new(); num_classes];
    let mut method_refs: Vec<Vec<StringRef>> = vec![Vec::new(); num_classes];
    for (orig, class) in program.classes.iter().enumerate() {
        field_refs[orig] = class.fields.iter().map(|f| table.intern(&f.name)).collect();
        method_refs[orig] = class
            .methods
            .iter()
            .map(|m| table.intern(&m.name))
            .collect();
    }
    let mut literal_strings: BTreeMap<String, StringRef> = BTreeMap::new();
    for literal in &program.literals {
        for name in literal.names() {
            if let std::collections::btree_map::Entry::Vacant(entry) =
                literal_strings.entry(name.clone())
            {
                let reference = table.intern(&name);
                entry.insert(reference);
            }
        }
    }
    let mut foreign_class_refs: Vec<StringRef> = Vec::with_capacity(program.foreign_classes.len());
    let mut foreign_method_refs: Vec<StringRef> = Vec::with_capacity(program.foreign_methods.len());
    for class in &program.foreign_classes {
        foreign_class_refs.push(table.intern(&class.name));
    }
    for method in &program.foreign_methods {
        foreign_method_refs.push(table.intern(&method.name));
    }
    let mut body_strings: BTreeMap<String, StringRef> = BTreeMap::new();
    for class in &program.classes {
        for method in &class.methods {
            let Some(code) = &method.code else { continue };
            for patch in &code.id_patches {
                if let IdRef::Text(text) = &patch.reference {
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        body_strings.entry(text.clone())
                    {
                        entry.insert(table.intern(text));
                    }
                }
            }
        }
    }

    // 3c. How many entity-id entries the file needs. Distinct items do not depend on the
    //     layout, but the *index array's size* depends on this count, and the count in turn
    //     decides every item offset -- so the count has to be known here, before the layout,
    //     while the ids themselves are only known after it (an entry stores the item's offset
    //     and the target order key is that layout offset).
    //     Two references are one entry when they name the same item: same text is one
    //     `StringItem`, one literal index is one item, and a **method** is one entry per
    //     `(record, filed name)`: `MakeFunctionItems` walks `program.function_table`, which is
    //     keyed by the full name `<record>.<item name>` (`assembler/assembly-emitter.cpp:1039`,
    //     `GetOwnerName` at `:1898-1908`), and files the item into `entities.method_items`
    //     under that same key (`:1024`). Two records may therefore file the same short name --
    //     `#~@0>@1*#` is one closure per record -- and each gets its own `MethodItem` and its
    //     own id, while the name `StringItem` is shared (it is `GetItemName`'s text,
    //     `:1909-1919`).
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum IdKey {
        Text(String),
        Method { record: String, name: String },
        Literal(usize),
    }
    let mut id_keys: BTreeSet<IdKey> = BTreeSet::new();
    for class in &program.classes {
        for method in &class.methods {
            let Some(code) = &method.code else { continue };
            for patch in &code.id_patches {
                let key = match &patch.reference {
                    IdRef::Text(text) => IdKey::Text(text.clone()),
                    IdRef::Method(name) => IdKey::Method {
                        record: class.name.clone(),
                        name: name.clone(),
                    },
                    IdRef::LiteralArray(index) => IdKey::Literal(*index),
                };
                id_keys.insert(key);
            }
        }
    }
    // The other two operand kinds keep the same shape of gap. `AddBytecodeIndexDependencies`
    // (`assembler/assembly-emitter.cpp:540-592`) adds one dependency per instruction operand:
    // `METHOD_ID` names a `MethodItem`, `LITERALARRAY_ID` a `LiteralArrayItem`. A body this
    // batch degrades contributes neither, yet the producer referenced both, so the table is
    // short by those items. There is no `STRING_ID` counterpart: a degraded body's strings are
    // a counted body-generation gap (`LowerReport::string_gap_bodies`), not table entries,
    // because placing them without their instructions would invent an order the source does
    // not have.
    //
    // A class buffer is the `LITERALARRAY_ID` of `defineclasswithbuffer`, whose `METHOD_ID`
    // operand is the constructor (`ir/base/classDefinition.cpp:401-402`).
    for literal in &program.class_buffers {
        id_keys.insert(IdKey::Literal(*literal));
    }
    // The methods a body names with a `METHOD_ID` operand, collected by the record model
    // (`super::record`) so that a body this batch degrades still contributes its share. A
    // `STRING_ID` has no counterpart on purpose: the strings belong to the body's own
    // instruction stream, and placing them without it would invent an order the source does
    // not have (`LowerReport::string_gap_bodies` counts them instead).
    // A record whose body this batch did not generate still names one `METHOD_ID` operand per
    // class it defines: `defineclasswithbuffer` names that class's constructor
    // (`ir/base/classDefinition.cpp:401-402`). Nothing else is an operand -- a module-level
    // function declaration is a `METHOD` literal **value** of the record's module array and an
    // overload implementation is named by no instruction (`assembler/assembly-emitter.cpp`
    // `AddBytecodeIndexDependencies`, `:540-592`) -- so only a constructor enters the table.
    for (record, name) in &program.referenced_methods {
        if !names_a_constructor(name) {
            continue;
        }
        id_keys.insert(IdKey::Method {
            record: record.clone(),
            name: name.clone(),
        });
    }
    let num_id_targets = id_keys.len();

    // 4. Counts and their caps. Foreign classes are class items as far as the header is
    //    concerned: `num_classes` is `class_map_.size()`
    //    (`libpandafile/file_item_container.cpp:455`, `:607`), and
    //    `GetOrCreateForeignClassItem` inserts into that same `class_map_` (`:181-184`).
    let num_total_classes = num_classes + program.foreign_classes.len();
    let num_methods: usize = program.classes.iter().map(|c| c.methods.len()).sum();
    // The region index carries the primitives, the referenced local classes and the foreign
    // classes (a foreign class is created as a reference type's `TypeItem`, which a field names
    // as its type dependency, `assembly-emitter.cpp:1578-1604`).
    let class_idx_size = primitives.len() + num_referenced_classes + program.foreign_classes.len();
    if class_idx_size > MAX_INDEX_16 as usize {
        return Err(WriteError::TooManyIndexedItems("class region index"));
    }
    if num_methods > MAX_INDEX_16 as usize {
        return Err(WriteError::TooManyIndexedItems("method region index"));
    }

    // 4b. Every foreign method needs a declared foreign class: its `class_idx` is a slot in
    //     the class region index that must resolve to a `Class` or a `ForeignClass`
    //     (`file_format.md:392-405`).
    let foreign_class_slot = |name: &str| -> Option<usize> {
        program
            .foreign_classes
            .iter()
            .position(|class| class.name == name)
    };
    for method in &program.foreign_methods {
        if foreign_class_slot(&method.class).is_none() {
            return Err(WriteError::UnresolvedForeignClass(method.class.clone()));
        }
    }

    // 5. Header skeleton, then the index-section layout.
    let mut header = Header {
        checksum: 0,
        version: program.version,
        file_size: 0,
        foreign_off: 0,
        foreign_size: 0,
        num_classes: num_total_classes as u32,
        class_idx_off: HEADER_SIZE,
        num_lnps: 0,
        lnp_idx_off: 0,
        num_literalarrays: 0,
        literalarray_idx_off: 0,
        num_indexes: 1,
        index_section_off: 0,
    };
    header.set_literalarray_layout();
    debug_assert_eq!(
        header.index_section_off as usize,
        literalarray_index_end(&header)
    );
    let layout = layout_index_section(
        header.index_section_off,
        1,
        class_idx_size as u32,
        num_id_targets as u32,
    );

    // 6a. The foreign region. `ItemContainer::ComputeLayout`
    //     (`libpandafile/file_item_container.cpp:476-483`) lays `foreign_items_` out **before**
    //     every regular item, so `foreign_off` is the first byte after the index arrays and
    //     `foreign_size` covers exactly that run; `GetForeignOffset`/`GetForeignSize`
    //     (`:866-882`) write `0`/`0` when there is nothing foreign. Creation order inside it is
    //     the producer's: array-type and foreign-record classes first (`MakeArrayTypeItems`,
    //     `assembler/assembly-emitter.cpp:747-754`; `MakeRecordItems`, `:888-904`), then
    //     foreign methods (`MakeFunctionItems` -> `CreateMethodItem`, `:1007-1040`).
    let mut cursor = layout.start_off;
    let foreign_region_off = cursor;
    let mut foreign_class_offsets: Vec<u32> = Vec::with_capacity(program.foreign_classes.len());
    for class in &program.foreign_classes {
        foreign_class_offsets.push(cursor);
        cursor += StringItem::from_str(&class.name).size() as u32;
    }
    let mut foreign_method_offsets: Vec<u32> = Vec::with_capacity(program.foreign_methods.len());
    for method in &program.foreign_methods {
        foreign_method_offsets.push(cursor);
        cursor += foreign_method_item_size(method) as u32;
    }
    if program.foreign_classes.is_empty() && program.foreign_methods.is_empty() {
        header.foreign_off = 0;
        header.foreign_size = 0;
    } else {
        header.foreign_off = foreign_region_off;
        header.foreign_size = cursor - foreign_region_off;
    }

    // 6–7. Place every regular item from the same ReferenceLayout the container ranks.
    //      Classes carry their fields and sorted methods inline; S/L retain their existing
    //      event positions rather than being sorted into new fitted orders.
    let mut class_offsets = vec![0u32; num_classes];
    let mut literal_offsets = vec![0u32; program.literals.len()];
    let mut code_offsets: Vec<Vec<Option<u32>>> = program
        .classes
        .iter()
        .map(|class| vec![None; class.methods.len()])
        .collect();
    let mut annotation_offsets: Vec<Vec<Option<u32>>> = program
        .classes
        .iter()
        .map(|class| vec![None; class.methods.len()])
        .collect();
    let mut expected_annotation_offsets: Vec<Vec<Option<u32>>> = program
        .classes
        .iter()
        .map(|class| vec![None; class.methods.len()])
        .collect();
    let mut concurrent_annotation_offsets: Vec<Vec<Option<u32>>> = program
        .classes
        .iter()
        .map(|class| vec![None; class.methods.len()])
        .collect();
    let mut debug_info_offsets: Vec<Vec<Option<u32>>> = program
        .classes
        .iter()
        .map(|class| vec![None; class.methods.len()])
        .collect();
    for event in &reference_layout.items {
        match event {
            super::layout::LayoutItem::Class(orig) => {
                class_offsets[*orig] = cursor;
                cursor += class_item_size(&program.classes[*orig], program) as u32;
            }
            super::layout::LayoutItem::String(text) => {
                let reference = table.intern(text);
                table.place_item(reference, cursor);
                cursor += table.item(reference).size() as u32;
            }
            super::layout::LayoutItem::Literal(index) => {
                let literal = &program.literals[*index];
                literal_offsets[*index] = cursor;
                cursor = cursor
                    .checked_add(literal.size() as u32)
                    .ok_or(WriteError::LiteralRegionOverflow)?;
            }
            super::layout::LayoutItem::Code {
                class: orig,
                method: method_index,
            } => {
                let method = &program.classes[*orig].methods[*method_index];
                if let Some(code) = &method.code {
                    let item = code.item();
                    item.validate().map_err(|error| {
                        WriteError::InvalidCode(format!("{}: {error}", method.name))
                    })?;
                    code_offsets[*orig][*method_index] = Some(cursor);
                    cursor =
                        cursor
                            .checked_add(item.size() as u32)
                            .ok_or(WriteError::InvalidCode(format!(
                                "{}: code region overflows u32",
                                method.name
                            )))?;
                    // The method annotations share the code partition and sit immediately
                    // after their body, in metadata creation order: ExpectedPropertyCount
                    // before SlotNumber (`emitter.cpp:80-85`,
                    // `assembly-emitter.cpp:1189-1196`; reader.rs: 673/674 samples).
                    if debug_enabled.contains(&(*orig, *method_index)) {
                        if method_expected_annotation(method, program) {
                            expected_annotation_offsets[*orig][*method_index] = Some(cursor);
                            cursor += 13;
                        }
                        annotation_offsets[*orig][*method_index] = Some(cursor);
                        cursor += 13;
                        // The concurrent annotation follows SlotNumber in metadata order
                        // (`emitter.cpp:83-85`); empty (count 0) it is class_idx + count = 4 bytes.
                        if method_concurrent_annotation(method, program) {
                            concurrent_annotation_offsets[*orig][*method_index] = Some(cursor);
                            cursor += 4;
                        }
                    }
                }
            }
        }
    }
    let offset_of_class = |orig: usize| -> u32 { class_offsets[orig] };

    // Build the line-number programs now that the layout fixed every string offset: the
    // `StartLocalExtended` name/type operands are string-item offsets, so they can only be
    // encoded once `table` is placed. The debug region sizes below then follow from them.
    {
        let mut line_indices: BTreeMap<String, LineIndex> = BTreeMap::new();
        for &(class, method) in &debug_order {
            let m = &program.classes[class].methods[method];
            let code = m.code.as_ref().expect("debug enabled implies a body");
            let dbg = code
                .debug
                .as_ref()
                .expect("debug enabled implies a span payload");
            let record = record_of_method(m).expect("debug enabled implies a record");
            let line_index = line_indices.entry(record.to_string()).or_insert_with(|| {
                LineIndex::new_with_map(
                    &program.source_texts[record],
                    program.span_maps.get(record),
                )
            });
            let (lnps_data, constant_pool, line_num) =
                build_line_number_program(&code.item(), dbg, line_index, &mut table);
            debug_plan.insert(
                (class, method),
                MethodDebug {
                    lnps_data,
                    constant_pool,
                    line_num,
                    slots_num: dbg.slots_num,
                },
            );
        }
    }

    // Debug partition (`GetInsertPosition`: DebugInfoItem and LineNumberProgramItem both
    // insert at debug_items_end_): per method the line-number program then its debug info,
    // in creation order. The line-number program index follows, 4-byte aligned, last.
    let mut lnps_offsets: BTreeMap<(usize, usize), (u32, u32)> = BTreeMap::new();
    for (index, key) in debug_order.iter().enumerate() {
        let md = &debug_plan[key];
        let lnps_off = cursor;
        cursor += md.lnps_data.len() as u32;
        lnps_offsets.insert(*key, (lnps_off, index as u32));
        debug_info_offsets[key.0][key.1] = Some(cursor);
        cursor += debug_info_bytes(md.line_num, &md.constant_pool, index as u32).len() as u32;
    }
    let num_lnps = debug_order.len() as u32;
    header.num_lnps = num_lnps;

    // 8. Line-number-program index, 4-byte aligned, last (`ComputeLayoutForRest`).
    header.lnp_idx_off = align4(cursor);
    header.file_size = header.lnp_idx_off + num_lnps * 4;

    // 9. Region header and the two live index arrays.
    let region = RegionHeader::synthesise(
        layout.start_off,
        header.file_size,
        class_idx_size as u32,
        layout.class_idx_off,
        num_id_targets as u32,
        layout.method_idx_off,
        header.version.is_api_12_or_later(),
    );
    // The class region index holds the `IndexType::CLASS` items the emitted items' index
    // dependencies name: primitive `TypeItem`s (`libpandafile/file_items.h:411-414`), the
    // referenced local classes and the foreign classes -- `ForeignClassItem` derives from
    // `BaseClassItem` (`:1125-1143`). `region_index_of` spells a `class_idx` operand.
    let mut indexed_class_offsets: Vec<u32> = reference_layout
        .classes
        .iter()
        .filter(|&&orig| class_referenced[orig])
        .map(|&orig| class_offsets[orig])
        .collect();
    indexed_class_offsets.extend_from_slice(&foreign_class_offsets);
    // A primitive's entry is its field encoding, not its TypeId: `PrimitiveTypeItem`'s ctor
    // stores `GetType().GetFieldEncoding()` as the offset (`file_items.h:428`), and
    // `GetFieldEncoding() = GetEncoding() - U1` (`templates/type.h.erb:202-204`).
    let primitive_encodings: Vec<u8> = primitives.iter().map(|&code| code - TYPE_U1).collect();
    let class_region = class_region_index(&primitive_encodings, &indexed_class_offsets);
    let region_index_of = |offset: u32| -> u16 {
        class_region
            .iter()
            .position(|&entry| entry == offset)
            .map(|position| position as u16)
            .unwrap_or(0)
    };
    let mut method_offset_by_name: BTreeMap<&str, u32> = BTreeMap::new();
    // A method item is identified by its record and its filed name, the key
    // `entities.method_items` carries (`assembler/assembly-emitter.cpp:1024`): the same short
    // name in two records is two items at two offsets.
    let mut method_offset_by_owner: BTreeMap<(&str, &str), u32> = BTreeMap::new();
    let mut method_offsets: Vec<Vec<u32>> = vec![Vec::new(); num_classes];
    for &orig in &reference_layout.classes {
        let class = &program.classes[orig];
        let mut at = offset_of_class(orig)
            + StringItem::from_str(&class.name).size() as u32
            + 4
            + uleb128_len(class.access_flags) as u32
            + uleb128_len(class.fields.len() as u32) as u32
            + uleb128_len(class.methods.len() as u32) as u32
            + class_data_size(class, program) as u32;
        for field in &class.fields {
            at += field_item_size(field) as u32;
        }
        method_offsets[orig] = vec![0; class.methods.len()];
        for &method_index in &reference_layout.methods[orig] {
            let method = &class.methods[method_index];
            method_offsets[orig][method_index] = at;
            method_offset_by_name
                .entry(method.name.as_str())
                .or_insert(at);
            method_offset_by_owner
                .entry((class.name.as_str(), method.name.as_str()))
                .or_insert(at);
            at += method_item_size(method, program) as u32;
        }
    }

    // A `METHOD` literal value names the method item its **owning record** filed, not the
    // first record that filed the same mangled short name: `CreateLiteralItem` resolves the
    // value through `Find(entities.method_items, name)` where the literal carries the method
    // full name `<record>.<name>` (`assembler/assembly-emitter.cpp:194-197`, `:1024`), and
    // `ClassDefinition::CreateClassPublicBuffer` stores `func->Function()->Scope()->InternalName()`
    // (`ir/base/classDefinition.cpp:188-194`) -- the component own record. Two components file
    // the same `#~@0>#initialRender` under two records, so each class buffer resolves to its
    // own record item. The owner is the record whose literal phase created the array
    // (`class.literals`); a literal no record owns keeps the short-name fallback.
    let mut literal_owner: std::collections::HashMap<usize, &str> =
        std::collections::HashMap::new();
    for class in &program.classes {
        for &literal_index in &class.literals {
            literal_owner
                .entry(literal_index)
                .or_insert(class.name.as_str());
        }
    }

    // The shared table ranks referenced items by their absolute layout offset. This is the
    // measured 203/203-file invariant, not the stock creation-global-stamp comparator.
    // A `METHOD_ID` operand names the item its own record filed under that name: the operand
    // is emitted inside a body of that record, and the producer's table is keyed by
    // `<record>.<name>` (`assembler/assembly-emitter.cpp:1039`, `:1024`). A `ForeignMethod`
    // shares the table (`:1029`) and is resolved from its own list; a name no local record
    // files falls back to the first item filed under it, so a reference this model carries
    // without an owning body still resolves.
    let method_target_of = |record: &str, name: &str| -> Result<IdTarget, WriteError> {
        let offset = method_offset_by_owner
            .get(&(record, name))
            .copied()
            .or_else(|| {
                program
                    .foreign_methods
                    .iter()
                    .position(|method| method.name == name)
                    .map(|index| foreign_method_offsets[index])
            })
            .or_else(|| method_offset_by_name.get(name).copied())
            .ok_or_else(|| WriteError::UnresolvedIdReference(format!("method {record}.{name}")))?;
        Ok(IdTarget::new(offset, IdKind::Method))
    };
    let target_of = |reference: &IdRef, owner: &str| -> Result<IdTarget, WriteError> {
        match reference {
            IdRef::Text(text) => {
                let interned = body_strings
                    .get(text)
                    .copied()
                    .ok_or_else(|| WriteError::UnresolvedIdReference(format!("string {text:?}")))?;
                Ok(IdTarget::new(table.offset_of(interned), IdKind::String))
            }
            IdRef::Method(name) => method_target_of(owner, name),
            IdRef::LiteralArray(index) => {
                let offset = literal_offsets.get(*index).copied().ok_or_else(|| {
                    WriteError::UnresolvedIdReference(format!("literal array {index}"))
                })?;
                Ok(IdTarget::new(offset, IdKind::LiteralArray))
            }
        }
    };
    let mut id_targets: Vec<IdTarget> = Vec::new();
    // Build one target per **distinct** item key, not one per operand: several operands can
    // name the same item, and the table's `std::set` keeps it once (`IndexItem::Add`,
    // `libpandafile/file_item_container.cpp:999-1012`). Driving the list from `id_keys` keeps
    // `id_targets.len() == num_id_targets` by construction, so the layout reservation check
    // below cannot trip on a body that names one string twice.
    for key in &id_keys {
        let target = match key {
            IdKey::Text(text) => {
                let interned = body_strings
                    .get(text)
                    .copied()
                    .ok_or_else(|| WriteError::UnresolvedIdReference(format!("string {text:?}")))?;
                IdTarget::new(table.offset_of(interned), IdKind::String)
            }
            IdKey::Method { record, name } => method_target_of(record, name)?,
            IdKey::Literal(index) => {
                let offset = literal_offsets.get(*index).copied().ok_or_else(|| {
                    WriteError::UnresolvedIdReference(format!("literal array {index}"))
                })?;
                IdTarget::new(offset, IdKind::LiteralArray)
            }
        };
        id_targets.push(target);
    }
    let ids =
        EntityIdTable::build(id_targets).map_err(|error| WriteError::IdTable(error.to_string()))?;
    if ids.len() != num_id_targets {
        // The layout was sized from `num_id_targets`, so a difference would shift `start_off`
        // and every item after it. It cannot happen unless two kinds share one offset.
        return Err(WriteError::IdTable(format!(
            "{} entries but the layout reserved {num_id_targets}",
            ids.len()
        )));
    }
    let method_offsets_slice: Vec<u32> = ids.offsets();
    // A METHOD literal must resolve before anything is written: storing 0 would produce a
    // file that names whatever item happens to sit at offset 0.
    for literal in &program.literals {
        for name in literal.methods() {
            let local = method_offset_by_name.contains_key(name.as_str());
            let foreign = program
                .foreign_methods
                .iter()
                .any(|method| method.name == name.as_str());
            if !local && !foreign {
                return Err(WriteError::UnresolvedLiteralMethod(name));
            }
        }
    }

    // 9b. The header ClassIndex: every class item -- local and foreign -- sorted by descriptor.
    //     `class_map_` is a `std::map<std::string, BaseClassItem *>`
    //     (`libpandafile/file_item_container.h:584`) holding both kinds (`:176-184`) and is
    //     written in that order (`file_item_container.cpp:735-739`).
    let mut class_index: Vec<(Vec<u8>, u32)> = Vec::with_capacity(num_total_classes);
    for &orig in &order {
        class_index.push((keys[orig].clone(), offset_of_class(orig)));
    }
    for (index, class) in program.foreign_classes.iter().enumerate() {
        class_index.push((encode_mutf8(&class.name), foreign_class_offsets[index]));
    }
    class_index.sort_by(|a, b| a.0.cmp(&b.0));
    for pair in class_index.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(WriteError::DuplicateClass(
                String::from_utf8_lossy(&pair[0].0).into_owned(),
            ));
        }
    }
    let class_index_offsets: Vec<u32> = class_index.iter().map(|entry| entry.1).collect();

    // 10. Emit.
    let mut out: Vec<u8> = Vec::with_capacity(header.file_size as usize);
    let placeholder = Header {
        checksum: 0,
        ..header
    };
    out.extend_from_slice(&placeholder.encode());
    out.extend_from_slice(&encode_index(&class_index_offsets));
    debug_assert_eq!(
        out.len() as u32,
        if header.version.contains_literalarray_in_header() {
            header.literalarray_idx_off
        } else {
            header.index_section_off
        }
    );
    out.extend_from_slice(&region.encode());
    out.extend_from_slice(&encode_index(&class_region));
    out.extend_from_slice(&encode_index(&method_offsets_slice));
    debug_assert_eq!(out.len() as u32, layout.start_off);

    let mut super_offsets: Vec<Option<u32>> = vec![None; num_classes];
    for (orig, class) in program.classes.iter().enumerate() {
        if let Some(name) = &class.super_name {
            // A base may be local or foreign: `HandleBaseRecord` picks `GetOrCreateClassItem`
            // or `GetOrCreateForeignClassItem` from `IsForeign()`
            // (`assembler/assembly-emitter.cpp:785-804`).
            let target = program
                .classes
                .iter()
                .position(|c| &c.name == name)
                .map(offset_of_class)
                .or_else(|| {
                    program
                        .foreign_classes
                        .iter()
                        .position(|c| &c.name == name)
                        .map(|index| foreign_class_offsets[index])
                })
                .ok_or_else(|| WriteError::UnresolvedSuperClass(name.clone()))?;
            super_offsets[orig] = Some(target);
        }
    }

    // 10a. Foreign items, in creation order. The region's size was accounted for in 6a, so the
    //      bytes must start exactly at the first item after the index arrays.
    debug_assert_eq!(out.len() as u32, layout.start_off);
    for (index, class) in program.foreign_classes.iter().enumerate() {
        debug_assert_eq!(out.len() as u32, foreign_class_offsets[index]);
        StringItem::from_str(&class.name).write(&mut out);
    }
    for (index, method) in program.foreign_methods.iter().enumerate() {
        debug_assert_eq!(out.len() as u32, foreign_method_offsets[index]);
        let slot = foreign_class_slot(&method.class).expect("validated in 4b");
        out.extend_from_slice(&region_index_of(foreign_class_offsets[slot]).to_le_bytes());
        // API 12+ reserves the proto slot and writes the sentinel
        // (`libpandafile/file_items.cpp:584-589`).
        out.extend_from_slice(&INVALID16.to_le_bytes());
        out.extend_from_slice(&table.offset_of(foreign_method_refs[index]).to_le_bytes());
        write_uleb128(&mut out, method.access_flags);
    }

    let prim_index = prims_index(&primitives);
    let string_off = |name: &str| -> u32 {
        literal_strings
            .get(name)
            .map(|r| table.offset_of(*r))
            .unwrap_or(0)
    };
    // A `LITERALARRAY` value stores the referenced array's own absolute offset; every literal
    // was placed above, so the index resolves here without a second layout pass.
    let literal_off = |index: usize| -> u32 { literal_offsets.get(index).copied().unwrap_or(0) };
    // The SlotNumber annotation's class index (the merge-level `_ESSlotNumberAnnotation`
    // record) and element-name string offset, resolved once for every annotation.
    let slot_class_index: u16 = if debug_any {
        program
            .classes
            .iter()
            .position(|class| class.name == "L_ESSlotNumberAnnotation;")
            .map(|orig| region_index_of(class_offsets[orig]))
            .unwrap_or(0)
    } else {
        0
    };
    let slot_name_off: u32 = if debug_any {
        table
            .get("SlotNumber")
            .map(|r| table.offset_of(r))
            .unwrap_or(0)
    } else {
        0
    };
    // The ExpectedPropertyCount annotation's class index and element-name string offset,
    // resolved the same way (`emitter.cpp:607-608`).
    let expected_class_index: u16 = if emits_expected {
        program
            .classes
            .iter()
            .position(|class| class.name == "L_ESExpectedPropertyCountAnnotation;")
            .map(|orig| region_index_of(class_offsets[orig]))
            .unwrap_or(0)
    } else {
        0
    };
    let expected_name_off: u32 = if emits_expected {
        table
            .get("ExpectedPropertyCount")
            .map(|r| table.offset_of(r))
            .unwrap_or(0)
    } else {
        0
    };
    // The concurrent annotation's class index (the merge-level
    // `_ESConcurrentModuleRequestsAnnotation` record, `emitter.cpp:643/1343`).
    let concurrent_class_index: u16 = if emits_concurrent {
        program
            .classes
            .iter()
            .position(|class| class.name == "L_ESConcurrentModuleRequestsAnnotation;")
            .map(|orig| region_index_of(class_offsets[orig]))
            .unwrap_or(0)
    } else {
        0
    };
    for event in &reference_layout.items {
        match event {
            super::layout::LayoutItem::Class(orig) => {
                let class = &program.classes[*orig];
                let self_index = region_index_of(offset_of_class(*orig));
                write_class(
                    &mut out,
                    class,
                    program,
                    self_index,
                    &prim_index,
                    &field_refs[*orig],
                    &method_refs[*orig],
                    &table,
                    super_offsets[*orig],
                    &code_offsets[*orig],
                    &debug_info_offsets[*orig],
                    &expected_annotation_offsets[*orig],
                    &annotation_offsets[*orig],
                    &concurrent_annotation_offsets[*orig],
                    &literal_offsets,
                    &reference_layout.methods[*orig],
                );
            }
            super::layout::LayoutItem::String(text) => {
                let reference = table.get(text).expect("layout strings were interned");
                debug_assert_eq!(
                    out.len() as u32,
                    table.offset_of(reference),
                    "string {:?}",
                    text
                );
                table.write_item(reference, &mut out);
            }
            super::layout::LayoutItem::Literal(index) => {
                let literal = &program.literals[*index];
                let before = out.len() as u32;
                debug_assert_eq!(before, literal_offsets[*index]);
                // Resolve this array `METHOD` values against its owning record first
                // (`method_offset_by_owner`), falling back to the short-name map only for a
                // literal no record owns. See `literal_owner` above.
                let owner = literal_owner.get(index).copied();
                let method_off_owned = |name: &str| -> u32 {
                    owner
                        .and_then(|owner_record| {
                            method_offset_by_owner.get(&(owner_record, name)).copied()
                        })
                        .or_else(|| method_offset_by_name.get(name).copied())
                        .unwrap_or(0)
                };
                match literal {
                    SkeletonLiteral::Tagged(array) => {
                        array.write(&mut out, &string_off, &method_off_owned, &literal_off)
                    }
                    SkeletonLiteral::Module(record) => record.write(&mut out, &string_off),
                }
                debug_assert_eq!(out.len() as u32 - before, literal.size() as u32);
            }
            super::layout::LayoutItem::Code {
                class: orig,
                method: method_index,
            } => {
                let method = &program.classes[*orig].methods[*method_index];
                if let Some(code) = &method.code {
                    let mut item = code.item();
                    let owner = program.classes[*orig].name.as_str();
                    for patch in &code.id_patches {
                        let target = target_of(&patch.reference, owner)?;
                        let id = ids.id_of(target.offset).ok_or_else(|| {
                            WriteError::UnresolvedIdReference(format!("{target:?}"))
                        })?;
                        patch
                            .apply(id, &mut item.instructions)
                            .map_err(|error| WriteError::IdTable(error.to_string()))?;
                    }
                    let before = out.len();
                    item.write(&mut out);
                    debug_assert_eq!(out.len() - before, item.size());
                    if let Some(md) = debug_plan.get(&(*orig, *method_index)) {
                        if method_expected_annotation(method, program) {
                            let anno = u32_element_annotation_bytes(
                                expected_class_index,
                                expected_name_off,
                                method.expected_property_count,
                            );
                            debug_assert_eq!(
                                out.len() as u32,
                                expected_annotation_offsets[*orig][*method_index].unwrap()
                            );
                            out.extend_from_slice(&anno);
                        }
                        let anno = u32_element_annotation_bytes(
                            slot_class_index,
                            slot_name_off,
                            md.slots_num,
                        );
                        debug_assert_eq!(
                            out.len() as u32,
                            annotation_offsets[*orig][*method_index].unwrap()
                        );
                        out.extend_from_slice(&anno);
                        if method_concurrent_annotation(method, program) {
                            debug_assert_eq!(
                                out.len() as u32,
                                concurrent_annotation_offsets[*orig][*method_index].unwrap()
                            );
                            // Empty annotation: class_idx (u16) + count 0 (u16), no elements.
                            out.extend_from_slice(&concurrent_class_index.to_le_bytes());
                            out.extend_from_slice(&0u16.to_le_bytes());
                        }
                    }
                }
            }
        }
    }
    // Debug partition: per method the line-number program bytes then its debug info, in
    // creation order, exactly where the layout placed them.
    for key in &debug_order {
        let md = &debug_plan[key];
        let (lnps_off, lnps_index) = lnps_offsets[key];
        debug_assert_eq!(out.len() as u32, lnps_off);
        out.extend_from_slice(&md.lnps_data);
        debug_assert_eq!(out.len() as u32, debug_info_offsets[key.0][key.1].unwrap());
        out.extend_from_slice(&debug_info_bytes(
            md.line_num,
            &md.constant_pool,
            lnps_index,
        ));
    }
    // Pad to the 4-aligned index, then the index entries (line-number program offsets in
    // index order). With no debug region this is the original empty-index zero fill.
    out.resize(header.lnp_idx_off as usize, 0);
    for key in &debug_order {
        out.extend_from_slice(&lnps_offsets[key].0.to_le_bytes());
    }
    out.resize(header.file_size as usize, 0);

    // 11. Checksum last, over everything but magic and the checksum word itself.
    let sum = checksum::file_checksum(&out);
    out[OFF_CHECKSUM..OFF_CHECKSUM + 4].copy_from_slice(&sum.to_le_bytes());

    debug_assert_eq!(out.len(), header.file_size as usize);
    debug_assert_eq!(region.identities(&header), [true; 4]);
    Ok(out)
}

/// Byte offset just past the class index (and past the literalarray index when that block
/// exists at all).
fn literalarray_index_end(header: &Header) -> usize {
    if header.version.contains_literalarray_in_header() {
        header.literalarray_idx_off as usize + header.num_literalarrays as usize * ID_SIZE as usize
    } else {
        header.index_section_off as usize
    }
}

/// `type_code -> index in the class region index` lookup for the primitive prefix.
fn prims_index(primitives: &[u8]) -> Vec<(u8, u16)> {
    primitives
        .iter()
        .enumerate()
        .map(|(i, &c)| (c, i as u16))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn write_class(
    out: &mut Vec<u8>,
    class: &SkeletonClass,
    program: &SkeletonProgram,
    self_index: u16,
    prim_index: &[(u8, u16)],
    field_refs: &[StringRef],
    method_refs: &[StringRef],
    table: &StringTable,
    super_off: Option<u32>,
    code_offsets: &[Option<u32>],
    debug_info_offsets: &[Option<u32>],
    expected_annotation_offsets: &[Option<u32>],
    annotation_offsets: &[Option<u32>],
    concurrent_annotation_offsets: &[Option<u32>],
    literal_offsets: &[u32],
    method_order: &[usize],
) {
    StringItem::from_str(&class.name).write(out);
    out.extend_from_slice(&super_off.unwrap_or(0).to_le_bytes());
    write_uleb128(out, class.access_flags);
    write_uleb128(out, class.fields.len() as u32);
    write_uleb128(out, class.methods.len() as u32);
    if let Some(lang) = class_source_lang(class, program) {
        if lang != SOURCE_LANG_PANDA_ASSEMBLY {
            out.push(CLASS_TAG_SOURCE_LANG);
            out.push(lang);
        }
    }
    // `ClassItem::WriteTaggedData` order: INTERFACES, SOURCE_LANG, ANNOTATION, SOURCE_FILE,
    // NOTHING (`libpandafile/file_items.cpp:357-379`). The record's source-file string was
    // created by `HandleRecord` (`assembly-emitter.cpp:863-867`) and placed by the layout.
    if let Some(text) = class_source_file(class, program) {
        let reference = table
            .get(text)
            .expect("the source_file carrier string was interned");
        out.push(CLASS_TAG_SOURCE_FILE);
        out.extend_from_slice(&table.offset_of(reference).to_le_bytes());
    }
    out.push(TAG_NOTHING);

    for (field, &name_ref) in class.fields.iter().zip(field_refs) {
        let type_index = prim_index
            .iter()
            .find(|(code, _)| *code == field.type_code)
            .map(|(_, i)| *i)
            .unwrap_or_default();
        out.extend_from_slice(&self_index.to_le_bytes());
        out.extend_from_slice(&type_index.to_le_bytes());
        out.extend_from_slice(&table.offset_of(name_ref).to_le_bytes());
        write_uleb128(out, field.access_flags);
        match &field.value {
            None => {}
            Some(FieldValue::Int(v)) => {
                out.push(FIELD_TAG_INT_VALUE);
                write_sleb128(out, *v as i32);
            }
            Some(FieldValue::LiteralArray(index)) => {
                out.push(FIELD_TAG_LITERAL_ARRAY);
                out.extend_from_slice(&literal_offsets[*index].to_le_bytes());
            }
        }
        out.push(TAG_NOTHING);
    }

    for &method_index in method_order {
        let method = &class.methods[method_index];
        let name_ref = method_refs[method_index];
        let code_off = code_offsets[method_index];
        out.extend_from_slice(&self_index.to_le_bytes());
        out.extend_from_slice(&INVALID16.to_le_bytes());
        out.extend_from_slice(&table.offset_of(name_ref).to_le_bytes());
        write_uleb128(out, method.access_flags);
        if let Some(offset) = code_off {
            out.push(METHOD_TAG_CODE);
            out.extend_from_slice(&offset.to_le_bytes());
        }
        // `MethodItem::WriteTaggedData` order: CODE, [SOURCE_LANG], DEBUG_INFO, ANNOTATION,
        // NOTHING (`libpandafile/file_items.cpp:637-679`). The SOURCE_LANG tag sits between
        // CODE and DEBUG_INFO and is written only when the record carries a language
        // (`method->SetSourceLang(func.language)`, `assembler/assembly-emitter.cpp:1240`).
        if let Some(lang) = method_source_lang(method, program) {
            if lang != SOURCE_LANG_PANDA_ASSEMBLY {
                out.push(METHOD_TAG_SOURCE_LANG);
                out.push(lang);
            }
        }
        if let Some(offset) = debug_info_offsets[method_index] {
            out.push(METHOD_TAG_DEBUG_INFO);
            out.extend_from_slice(&offset.to_le_bytes());
        }
        // `annotations_` in metadata order: ExpectedPropertyCount before SlotNumber
        // (`MethodItem::WriteTaggedData`, `libpandafile/file_items.cpp:637-679`).
        if let Some(offset) = expected_annotation_offsets[method_index] {
            out.push(METHOD_TAG_ANNOTATION);
            out.extend_from_slice(&offset.to_le_bytes());
        }
        if let Some(offset) = annotation_offsets[method_index] {
            out.push(METHOD_TAG_ANNOTATION);
            out.extend_from_slice(&offset.to_le_bytes());
        }
        if let Some(offset) = concurrent_annotation_offsets[method_index] {
            out.push(METHOD_TAG_ANNOTATION);
            out.extend_from_slice(&offset.to_le_bytes());
        }
        out.push(METHOD_TAG_NOTHING);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::backend::abc::code::{CatchBlock, TryBlock};
    use crate::aim::backend::abc::reader::AbcFile;
    use crate::aim::backend::abc::regions::FOUR_IDENTITIES;
    use crate::aim::backend::abc::INVALID32;

    fn program() -> SkeletonProgram {
        let mut program = SkeletonProgram::new();
        let mut index = SkeletonClass::new("L&entry/src/main/ets/pages/Index&;");
        index.access_flags = 1;
        index.push_field(SkeletonField::new("message", 0x0E, 0));
        index.push_field(SkeletonField::new("flag", 0x02, 0));
        index.push_method(SkeletonMethod::new("constructor", 1));
        index.push_method(SkeletonMethod::new("build", 1));
        let mut ability = SkeletonClass::new("L&entry/src/main/ets/entryability/EntryAbility&;");
        ability.access_flags = 1;
        ability.push_method(SkeletonMethod::new("onCreate", 1));
        program.push_class(index);
        program.push_class(ability);
        program
    }

    #[test]
    fn writes_a_header_and_region_header_that_parse_back() {
        let bytes = write_program(&program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.header.version, Version::TARGET);
        assert_eq!(file.header.file_size as usize, bytes.len());
        assert_eq!(file.header.class_idx_off, HEADER_SIZE);
        assert_eq!(file.header.num_classes, 2);
        assert_eq!(file.header.num_indexes, 1);
        assert_eq!(file.header.num_lnps, 0);
        assert_eq!(file.header.num_literalarrays, INVALID32);
        assert_eq!(file.header.literalarray_idx_off, INVALID32);
        assert_eq!(file.header.index_section_off, 60 + 2 * 4);
        assert_eq!(file.region.identities(&file.header), [true; 4]);
        assert!(file.region.field_proto_is_sentinel());
    }

    #[test]
    fn event_records_carry_the_frontend_literal_buffer_key() {
        let mut program = SkeletonProgram::new();
        let literal = program.push_literal(SkeletonLiteral::Tagged(
            super::super::literal::LiteralArray::of_names(&["from-literal"]),
        ));
        let mut class = SkeletonClass::new("L&first-input&;");
        class.literals.push(literal);
        class.push_method(SkeletonMethod::new("method-name", 0).with_code(
            SkeletonCode::new(4, 3, vec![0x64]).with_id_patches(vec![IdPatch::new(
                1,
                IdRef::Text(String::from("from-body")),
            )]),
        ));
        program.push_class(class);
        program.push_class(SkeletonClass::new("L&second-input&;"));

        let unit = &program.units[0];
        assert_eq!(unit.program_ordinal, 0);
        assert!(unit.string_events.iter().any(|event| {
            event.program == 0
                && event.phase == StringPhase::Record
                && event.text == "L&first-input&;"
        }));
        assert!(unit
            .string_events
            .iter()
            .any(|event| { event.phase == StringPhase::Method && event.text == "method-name" }));
        assert!(unit.string_events.iter().any(|event| {
            event.phase == StringPhase::LiteralContent && event.text == "from-literal"
        }));
        assert!(unit
            .string_events
            .iter()
            .any(|event| { event.phase == StringPhase::Body && event.text == "from-body" }));
        assert_eq!(unit.literal_events.len(), 1);
        let event = &unit.literal_events[0];
        assert_eq!(event.program_ordinal, 0);
        assert_eq!(event.buffer_index, Some(0));
        assert_eq!(event.literal_key.as_deref(), Some("first-input_0"));
        assert_eq!(event.kind, LiteralEventKind::TaggedArray);
        assert_eq!(event.owner, "L&first-input&;");
        assert_eq!(event.literal_index, literal);
        assert_eq!(program.units[1].program_ordinal, 1);
    }

    #[test]
    fn class_id_name_order_is_separate_from_physical_program_order() {
        let bytes = write_program(&program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let classes = file.class_items().unwrap();
        let physical_names: Vec<String> = classes.iter().map(|class| class.name_str()).collect();
        assert_eq!(
            physical_names,
            vec![
                "L&entry/src/main/ets/pages/Index&;",
                "L&entry/src/main/ets/entryability/EntryAbility&;",
            ]
        );
        let class_id_names: Vec<String> = file
            .class_index
            .iter()
            .map(|offset| {
                classes
                    .iter()
                    .find(|class| class.offset == *offset)
                    .expect("class index offset")
                    .name_str()
            })
            .collect();
        assert_eq!(
            class_id_names,
            vec![
                "L&entry/src/main/ets/entryability/EntryAbility&;",
                "L&entry/src/main/ets/pages/Index&;",
            ]
        );
    }

    #[test]
    fn the_stored_checksum_is_the_recomputation() {
        let bytes = write_program(&program()).unwrap();
        let stored = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        assert_eq!(stored, checksum::file_checksum(&bytes));
        assert_ne!(stored, 0);
    }

    #[test]
    fn regions_are_four_byte_aligned() {
        let bytes = write_program(&program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.header.index_section_off % 4, 0);
        assert_eq!(file.region.start_off % 4, 0);
        assert_eq!(file.region.class_idx_off % 4, 0);
        assert_eq!(file.region.method_idx_off % 4, 0);
        assert_eq!(file.region.end_off % 4, 0);
        assert_eq!(file.header.lnp_idx_off % 4, 0);
        assert_eq!(file.header.file_size, file.header.lnp_idx_off);
    }

    #[test]
    fn rewriting_the_header_reproduces_the_written_bytes() {
        let bytes = write_program(&program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let rewritten = file.rewrite_header();
        assert_eq!(rewritten.len(), bytes.len());
        assert_eq!(
            &rewritten[..file.region.start_off as usize],
            &bytes[..file.region.start_off as usize]
        );
        assert_eq!(rewritten, bytes);
    }

    #[test]
    fn string_region_holds_every_field_and_method_name_once() {
        let bytes = write_program(&program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let mut names = file.name_strings().unwrap();
        names.sort();
        assert_eq!(
            names,
            vec!["build", "constructor", "flag", "message", "onCreate"]
        );
    }

    #[test]
    fn an_older_version_keeps_the_literalarray_pair_in_the_header() {
        let mut program = program();
        program.version = Version([12, 0, 6, 0]);
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.header.num_literalarrays, 0);
        assert_eq!(file.header.literalarray_idx_off, 60 + 2 * 4);
        assert_eq!(
            file.header.index_section_off,
            file.header.literalarray_idx_off
        );
        assert_eq!(file.region.identities(&file.header), [true; 4]);
    }

    #[test]
    fn field_and_method_items_carry_the_expected_indexes() {
        let bytes = write_program(&program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let classes = file.class_items().unwrap();
        let index_class = classes.iter().find(|c| c.num_fields == 2).unwrap();
        // Primitives used: 0x02 (u1) and 0x0E (any), ascending, then the two classes. A
        // primitive's entry is its field encoding `TypeId - U1` (`file_items.h:428`,
        // `templates/type.h.erb:202-204`): 0x02 - 0x02 = 0x00, 0x0E - 0x02 = 0x0C.
        assert_eq!(file.class_region_index[0], 0x00);
        assert_eq!(file.class_region_index[1], 0x0C);
        assert_eq!(index_class.num_methods, 2);
        // The table lists only items an id operand refers to. `program()` names no string,
        // method or literal array from a body, so the table is empty -- real files behave the
        // same way: `accessor-pair` defines 23 methods and indexes 7 of them.
        assert!(file.method_region_index.is_empty());
    }

    #[test]
    fn empty_program_is_refused() {
        assert_eq!(
            write_program(&SkeletonProgram::new()),
            Err(WriteError::NoClasses)
        );
    }

    #[test]
    fn duplicate_classes_are_refused() {
        let mut program = SkeletonProgram::new();
        program.push_class(SkeletonClass::new("Lx;"));
        program.push_class(SkeletonClass::new("Lx;"));
        assert_eq!(
            write_program(&program),
            Err(WriteError::DuplicateClass("Lx;".into()))
        );
    }

    #[test]
    fn reference_typed_fields_are_refused_in_stage_one() {
        for code in [0x00u8, 0x0D] {
            let mut class = SkeletonClass::new("Lx;");
            class.push_field(SkeletonField::new("other", code, 0));
            let mut program = SkeletonProgram::new();
            program.push_class(class);
            assert_eq!(
                write_program(&program),
                Err(WriteError::NonPrimitiveTypeCode(code)),
                "type code {code:#04x} must be refused"
            );
        }
        // `any` (0x0E) is accepted, because that is what plain ArkTS fields use.
        let mut class = SkeletonClass::new("Lx;");
        class.push_field(SkeletonField::new("value", 0x0E, 0));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        assert!(write_program(&program).is_ok());
    }

    #[test]
    fn an_unknown_super_class_is_refused() {
        let mut program = SkeletonProgram::new();
        program.push_class(SkeletonClass::new("Lx;").with_super("Lmissing;"));
        assert_eq!(
            write_program(&program),
            Err(WriteError::UnresolvedSuperClass("Lmissing;".into()))
        );
    }

    #[test]
    fn super_class_offsets_resolve_to_the_declaring_class() {
        let mut program = SkeletonProgram::new();
        program.push_class(SkeletonClass::new("Lbase;"));
        program.push_class(SkeletonClass::new("Lderived;").with_super("Lbase;"));
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let derived = file
            .class_items()
            .unwrap()
            .into_iter()
            .find(|c| c.name == b"Lderived;".to_vec())
            .unwrap();
        assert!(file.class_index.contains(&derived.super_class));
        assert_ne!(derived.super_class, 0);
    }

    #[test]
    fn four_identities_are_named_in_the_diagnostics() {
        assert_eq!(FOUR_IDENTITIES.len(), 4);
        assert!(FOUR_IDENTITIES[0].starts_with("class_idx_off"));
    }

    /// Constructor prologue of a real fixture class: mov v0, v6 / mov v1, v7 / lda v0 /
    /// sta v5 / return.
    fn prologue() -> SkeletonCode {
        SkeletonCode::new(
            6,
            4,
            vec![0x44, 0x60, 0x44, 0x71, 0x60, 0x00, 0x61, 0x05, 0x64],
        )
    }

    fn code_program() -> SkeletonProgram {
        let mut class = SkeletonClass::new("La/b/C;");
        class.push_method(SkeletonMethod::new("constructor", 1).with_code(prologue()));
        class.push_method(SkeletonMethod::new("declaredOnly", 1));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        program
    }

    #[test]
    fn methods_with_a_body_get_a_code_tag_and_read_back() {
        let bytes = write_program(&code_program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let methods = file.method_items().unwrap();
        assert_eq!(methods.len(), 2);
        assert!(methods[0].has_code());
        assert!(!methods[1].has_code());
        // A method without a body writes no CODE tag at all, only NOTHING.
        let items = file.code_items().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].code.offset as u32, methods[0].code_off.unwrap());
        assert_eq!(items[0].code.item, prologue().item());
        assert_eq!(
            items[0].code.item.disassemble().unwrap(),
            vec![
                "0000: mov v0, v6".to_string(),
                "0002: mov v1, v7".to_string(),
                "0004: lda v0".to_string(),
                "0006: sta v5".to_string(),
                "0008: return".to_string(),
            ]
        );
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
        assert_eq!(inv.code_items, 1);
        assert_eq!(inv.instructions, 5);
        // mov, lda, sta, return.
        assert_eq!(inv.opcodes_used, 4);
        assert_eq!(file.rewrite_header(), bytes);
    }

    #[test]
    fn code_items_sit_between_the_strings_and_the_lnp_index() {
        let bytes = write_program(&code_program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let body = file.code_items().unwrap()[0].code.clone();
        assert!(body.offset as u32 >= file.region.start_off);
        assert_eq!(body.item.size(), body.end - body.offset);
        // The body is the last thing before the (empty) line-number-program index; only
        // zero padding may follow it.
        assert!(body.end as u32 <= file.header.lnp_idx_off);
        assert!(body.end <= bytes.len());
        assert!(bytes[body.end..file.header.lnp_idx_off as usize]
            .iter()
            .all(|byte| *byte == 0));
        // Bodies are emitted in method order, so their offsets ascend.
        let mut two = SkeletonClass::new("La/b/D;");
        two.push_method(SkeletonMethod::new("one", 1).with_code(prologue()));
        two.push_method(SkeletonMethod::new("two", 1).with_code(prologue()));
        let mut program = SkeletonProgram::new();
        program.push_class(two);
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let offsets: Vec<u32> = file
            .code_items()
            .unwrap()
            .iter()
            .map(|item| item.code.offset as u32)
            .collect();
        assert_eq!(offsets.len(), 2);
        assert!(offsets[0] < offsets[1]);
        assert!(file.verify().ok());
    }

    #[test]
    fn a_body_with_broken_bytecode_is_refused() {
        // `ldai` is five bytes; three are given, so the walk cannot end on `code_size`.
        let mut class = SkeletonClass::new("Lx;");
        class.push_method(
            SkeletonMethod::new("broken", 1).with_code(SkeletonCode::new(
                1,
                0,
                vec![0x62, 0x01, 0x02],
            )),
        );
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        match write_program(&program) {
            Err(WriteError::InvalidCode(message)) => {
                assert!(message.starts_with("broken: "), "{message}");
            }
            other => panic!("expected InvalidCode, got {other:?}"),
        }
    }

    #[test]
    fn a_body_with_an_out_of_range_try_block_is_refused() {
        let mut class = SkeletonClass::new("Lx;");
        class.push_method(SkeletonMethod::new("tryOut", 1).with_code(
            SkeletonCode::new(1, 0, vec![0x64]).with_tries(vec![TryBlock::new(
                0,
                2,
                vec![CatchBlock::new(None, 0, 1)],
            )]),
        ));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        match write_program(&program) {
            Err(WriteError::InvalidCode(message)) => {
                assert!(message.contains("try block"), "{message}");
            }
            other => panic!("expected InvalidCode, got {other:?}"),
        }
    }

    #[test]
    fn a_try_block_survives_the_round_trip() {
        // jeqz +2 skips one `return`; the handler is the second one at pc 3.
        let code =
            SkeletonCode::new(3, 1, vec![0x4F, 0x02, 0x64, 0x64]).with_tries(vec![TryBlock::new(
                0,
                3,
                vec![CatchBlock::new(Some(4), 3, 1), CatchBlock::new(None, 3, 1)],
            )]);
        let mut class = SkeletonClass::new("Lx;");
        class.push_method(SkeletonMethod::new("guarded", 1).with_code(code.clone()));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        let items = file.code_items().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].code.item, code.item());
        assert_eq!(items[0].code.item.tries.len(), 1);
        assert_eq!(items[0].code.item.tries[0].catches.len(), 2);
        assert_eq!(
            items[0].code.item.tries[0].catches[0].class_index(),
            Some(4)
        );
        assert!(items[0].code.item.tries[0].catches[1].is_catch_all());
        assert_eq!(SkeletonCode::from_item(&items[0].code.item), code);
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
        assert_eq!(inv.try_blocks, 1);
    }

    #[test]
    fn a_body_that_names_strings_gets_table_ids_that_resolve_back() {
        // `lda.str <u16>`, `return`: one id operand, one patch site at byte 1.
        let mut class = SkeletonClass::new("Lbody;");
        for (method, text) in [("greet", "hello"), ("part", "world")] {
            let code = SkeletonCode::new(4, 3, vec![0x3E, 0x00, 0x00, 0x64])
                .with_id_patches(vec![IdPatch::new(1, IdRef::Text(String::from(text)))]);
            class.push_method(SkeletonMethod::new(method, 0).with_code(code));
        }
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        // Two referenced strings, so exactly two entries, ascending by offset.
        assert_eq!(file.method_region_index.len(), 2);
        assert!(file.method_region_index.windows(2).all(|w| w[0] < w[1]));

        let items = file.class_items().unwrap();
        let body = items.iter().find(|c| c.num_methods == 2).unwrap();
        let mut seen = Vec::new();
        for method in &body.methods {
            let parsed = crate::aim::backend::abc::code::CodeItem::parse(
                file.buf,
                method.code_off.unwrap() as usize,
            )
            .unwrap();
            // The operand holds the id, and the id resolves back to the string's text.
            let id = u16::from_le_bytes([parsed.item.instructions[1], parsed.item.instructions[2]]);
            let target = file.method_region_index[id as usize];
            seen.push(file.name_at(target).unwrap());
            // The patch did not disturb the stream: it still decodes to two instructions.
            assert_eq!(parsed.item.decode().unwrap().len(), 2);
            assert!(parsed.item.validate().is_ok());
        }
        seen.sort();
        assert_eq!(seen, vec![String::from("hello"), String::from("world")]);
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
    }

    #[test]
    fn a_method_id_operand_lands_on_a_method_item() {
        // `definefunc 0x0, <u16 method_id>` — the only family that carries a method id.
        let mut class = SkeletonClass::new("Lcaller;");
        class.push_method(SkeletonMethod::new("callee", 0));
        let code = SkeletonCode::new(4, 3, vec![0xFB, 0x00, 0x00, 0x00, 0x64])
            .with_id_patches(vec![IdPatch::new(2, IdRef::Method(String::from("callee")))]);
        class.push_method(SkeletonMethod::new("caller", 0).with_code(code));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.method_region_index.len(), 1);
        let target = file.method_region_index[0];
        let items = file.class_items().unwrap();
        let owner = items.iter().find(|c| c.num_methods == 2).unwrap();
        assert!(
            owner.methods.iter().any(|m| m.offset == target),
            "the single entry must point at a method item, got {target:#x}"
        );
    }

    #[test]
    fn an_id_operand_naming_a_missing_method_is_refused() {
        let mut class = SkeletonClass::new("Lbody;");
        let code = SkeletonCode::new(4, 3, vec![0x3E, 0x00, 0x00, 0x64])
            .with_id_patches(vec![IdPatch::new(1, IdRef::Method(String::from("absent")))]);
        class.push_method(SkeletonMethod::new("greet", 0).with_code(code));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        // The message names the record the operand was resolved against, because a method
        // item's identity is `<record>.<name>` (`assembler/assembly-emitter.cpp:1039`).
        assert_eq!(
            write_program(&program),
            Err(WriteError::UnresolvedIdReference(String::from(
                "method Lbody;.absent"
            )))
        );
    }

    /// Two records may each file a method under the same short name. `function_table` is keyed
    /// by the full name `<record>.<item name>` (`assembler/assembly-emitter.cpp:1039`,
    /// `GetOwnerName` `:1898-1908`) and `entities.method_items` keeps one item per key
    /// (`:1024`), while the name `StringItem` is shared because it is `GetItemName`'s text
    /// (`:1909-1919`). So the table carries one id per record, and each body's operand
    /// resolves to its **own** record's item -- not to whichever record was created first.
    #[test]
    fn two_records_filing_the_same_method_name_get_two_ids() {
        // `definefunc 0x0, <u16 method_id>, 0x0`, then `return`: one method-id operand.
        let mut program = SkeletonProgram::new();
        for class_name in ["Lfirst;", "Lsecond;"] {
            let mut class = SkeletonClass::new(class_name);
            let code =
                SkeletonCode::new(4, 3, vec![0x33, 0x00, 0x00, 0x00, 0x00, 0x64]).with_id_patches(
                    vec![IdPatch::new(2, IdRef::Method(String::from("#*#work")))],
                );
            class.push_method(SkeletonMethod::new("#*#caller", 0).with_code(code));
            class.push_method(SkeletonMethod::new("#*#work", 0));
            program.push_class(class);
        }
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(
            file.method_region_index.len(),
            2,
            "one id per record filing `#*#work`"
        );
        let classes = file.class_items().unwrap();
        assert_eq!(classes.len(), 2);
        let mut targets = Vec::new();
        for class in &classes {
            let caller = class
                .methods
                .iter()
                .find(|method| file.name_at(method.name_off).as_deref() == Some("#*#caller"))
                .expect("the caller item");
            let parsed = crate::aim::backend::abc::code::CodeItem::parse(
                file.buf,
                caller.code_off.expect("the caller has a body") as usize,
            )
            .unwrap();
            let id = u16::from_le_bytes([parsed.item.instructions[2], parsed.item.instructions[3]]);
            let target = file.method_region_index[id as usize];
            let own = class
                .methods
                .iter()
                .find(|method| method.offset == target)
                .expect("the operand resolves inside its own record");
            assert_eq!(
                file.name_at(own.name_off),
                Some(String::from("#*#work")),
                "the operand names the record's own method item"
            );
            targets.push(target);
        }
        assert_ne!(
            targets[0], targets[1],
            "the two records keep two distinct item offsets"
        );
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
    }

    /// One `.abc` in which two records each name one string by id.
    fn two_records_naming_strings(first_text: &str, second_text: &str) -> Vec<u8> {
        // `lda.str <u16>`, `return`: one id operand, one patch site at byte 1.
        let mut program = SkeletonProgram::new();
        for (class_name, method_name, text) in [
            ("Lfirst;", "one", first_text),
            ("Lsecond;", "two", second_text),
        ] {
            let mut class = SkeletonClass::new(class_name);
            let code = SkeletonCode::new(4, 3, vec![0x3E, 0x00, 0x00, 0x64])
                .with_id_patches(vec![IdPatch::new(1, IdRef::Text(String::from(text)))]);
            class.push_method(SkeletonMethod::new(method_name, 0).with_code(code));
            program.push_class(class);
        }
        write_program(&program).unwrap()
    }

    #[test]
    fn text_ids_are_ranks_over_the_programs_string_creation_order() {
        // A string item is created when the function walk reaches the operand that names it:
        // `MakeFunctionItems` iterates `program.function_table`, a `std::map<std::string,
        // Function>` (`assembler/assembly-program.h:35`), and runs in mangled-name order
        // (`assembler/assembly-emitter.cpp:1038-1043`). So an id is the text's rank among the
        // referenced strings of the **whole program** in that creation order -- not a per-record
        // number, not the intern order, and not a text sort.
        let bytes = two_records_naming_strings("zulu", "alpha");
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.method_region_index.len(), 2);
        let mut ids: BTreeMap<String, u16> = BTreeMap::new();
        for class in file.class_items().unwrap() {
            for method in &class.methods {
                let parsed = crate::aim::backend::abc::code::CodeItem::parse(
                    file.buf,
                    method.code_off.unwrap() as usize,
                )
                .unwrap();
                let id =
                    u16::from_le_bytes([parsed.item.instructions[1], parsed.item.instructions[2]]);
                let text = file
                    .name_at(file.method_region_index[id as usize])
                    .expect("the id resolves to a string item");
                ids.insert(text, id);
            }
        }
        // `Lfirst;.one` is walked before `Lsecond;.two`, so `zulu` is created first.
        assert_eq!(ids.get("zulu"), Some(&0), "zulu is created first: {ids:?}");
        assert_eq!(
            ids.get("alpha"),
            Some(&1),
            "alpha is created second: {ids:?}"
        );
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
    }

    #[test]
    fn a_foreign_method_is_written_into_the_foreign_region_and_indexed() {
        // `CreateMethodItem` emits a `ForeignMethodItem` when the function is foreign
        // (`assembler/assembly-emitter.cpp:1017`) and files it in the same name-keyed map as a
        // local method (`:1029`), which is what makes it a legal `METHOD_ID` target. The item
        // lives in the foreign region, and the runtime identifies foreign offsets by range
        // (`libpandafile/file.h:169-175`).
        let mut class = SkeletonClass::new("Lcaller;");
        // `definefunc 0x0, <u16 method_id>, 0x0`, then `return`.
        let code = SkeletonCode::new(4, 3, vec![0x33, 0x00, 0x00, 0x00, 0x00, 0x64])
            .with_id_patches(vec![IdPatch::new(
                2,
                IdRef::Method(String::from("#~@0>@1*#info")),
            )]);
        class.push_method(SkeletonMethod::new("caller", 0).with_code(code));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        program.push_foreign_class(SkeletonForeignClass::new("L@ohos.hilog.hilog;"));
        program.push_foreign_method(SkeletonForeignMethod::new(
            "L@ohos.hilog.hilog;",
            "#~@0>@1*#info",
            0x0001,
        ));
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        assert!(
            file.header.foreign_size > 0,
            "a foreign item means a region"
        );
        assert_eq!(file.header.foreign_off, file.region.start_off);
        assert_eq!(
            file.method_region_index.len(),
            1,
            "the call target is indexed"
        );
        let target = file.method_region_index[0];
        assert!(file.is_foreign(target), "the id resolves into the region");
        let foreign = file.parse_foreign_method(target).unwrap();
        assert_eq!(
            file.name_at(foreign.name_off),
            Some(String::from("#~@0>@1*#info"))
        );
        assert_eq!(foreign.access_flags, 0x0001);
        assert_eq!(foreign.proto_idx, INVALID16);
        let class_off = file.class_region_index[foreign.class_idx as usize];
        assert_eq!(
            file.foreign_class_name(class_off),
            Some(String::from("L@ohos.hilog.hilog;"))
        );
        // The header ClassIndex carries both kinds, sorted by descriptor, while only the local
        // class parses as a `Class`.
        let names: Vec<String> = file
            .class_index
            .iter()
            .map(|&off| file.name_at(off).unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                String::from("L@ohos.hilog.hilog;"),
                String::from("Lcaller;")
            ]
        );
        let classes = file.class_items().unwrap();
        assert_eq!(classes.len(), 1);
        assert_eq!(classes[0].name_str(), "Lcaller;");
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
    }

    #[test]
    fn a_program_without_foreign_items_has_no_foreign_region() {
        // `GetForeignOffset`/`GetForeignSize` return 0 when `foreign_items_` is empty
        // (`libpandafile/file_item_container.cpp:866-882`), which keeps every earlier write
        // byte-identical.
        let bytes = write_program(&program()).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.header.foreign_off, 0);
        assert_eq!(file.header.foreign_size, 0);
        assert_eq!(file.header.num_classes, 2, "only the two local records");
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
    }

    #[test]
    fn method_ids_follow_utf16_length_then_name_layout() {
        // Target ids rank physical offsets. Methods are inline in their class and ordered by
        // UTF-16 length then name, so zeta (4 units) precedes alpha (5 units).
        let mut class = SkeletonClass::new("Lcaller;");
        // Declared zeta first, alpha second; the length-first layout keeps that order.
        class.push_method(SkeletonMethod::new("zeta", 0));
        class.push_method(SkeletonMethod::new("alpha", 0));
        // `definefunc 0x0, <u16 method_id>, 0x0` twice, then `return`.
        let code = SkeletonCode::new(
            4,
            3,
            vec![
                0xFB, 0x00, 0x00, 0x00, 0x00, 0xFB, 0x00, 0x00, 0x00, 0x00, 0x64,
            ],
        )
        .with_id_patches(vec![
            IdPatch::new(2, IdRef::Method(String::from("zeta"))),
            IdPatch::new(7, IdRef::Method(String::from("alpha"))),
        ]);
        class.push_method(SkeletonMethod::new("caller", 0).with_code(code));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        let bytes = write_program(&program).unwrap();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.method_region_index.len(), 2);
        assert!(file
            .method_region_index
            .windows(2)
            .all(|pair| pair[0] < pair[1]));
        let owner = file
            .class_items()
            .unwrap()
            .into_iter()
            .find(|class| class.num_methods == 3)
            .expect("the class");
        let caller = owner
            .methods
            .iter()
            .filter_map(|method| method.code_off)
            .map(|offset| {
                crate::aim::backend::abc::code::CodeItem::parse(file.buf, offset as usize).unwrap()
            })
            .find(|parsed| parsed.item.instructions.len() == 11)
            .expect("the caller body: the only body with two definefuncs");
        let first = u16::from_le_bytes([caller.item.instructions[2], caller.item.instructions[3]]);
        let second = u16::from_le_bytes([caller.item.instructions[7], caller.item.instructions[8]]);
        // A `METHOD_ID` entry points at the method item, not at its name string.
        let named = |offset: u32| -> Option<String> {
            owner
                .methods
                .iter()
                .find(|method| method.offset == offset)
                .and_then(|method| file.name_at(method.name_off))
        };
        // `first` is the operand that names zeta, `second` the one that names alpha.
        assert_eq!(
            named(file.method_region_index[first as usize]),
            Some(String::from("zeta"))
        );
        assert_eq!(
            named(file.method_region_index[second as usize]),
            Some(String::from("alpha"))
        );
        assert!(
            first < second,
            "zeta has fewer UTF-16 units than alpha, so its layout id is smaller"
        );
    }
}
