//! The leg `aim2abc` was missing: `AimFile` in, `SkeletonProgram` out.
//!
//! `writer` has turned a `SkeletonProgram` into `.abc` bytes since stage 1, and stage 2 taught
//! it method bodies, but nothing ever *built* a `SkeletonProgram` from AIM: `AimFile` appeared
//! nowhere under `abc/`, and `write_program` was only ever called from tests. This module is
//! that bridge, restricted to **layout**: classes, fields and methods, every body empty.
//!
//! This file and [`super::record`] are the only ones in `abc/` that read `aim::node`. Stage 1
//! kept the writer free of the node set so it could be built and tested on its own; that still
//! holds for every other file here, and the dependency is confined to those two modules: this
//! one is the *declaration* view (a debug view of AIM's shape), `record` is the product.
//!
//! # What is mapped
//!
//! | AIM | skeleton entry |
//! |---|---|
//! | `Declaration::Class(ClassDeclaration)` | `SkeletonClass` |
//! | `Declaration::Function(FunctionDeclaration)` | `SkeletonMethod` on the file's record class |
//! | `ClassElement::Property(PropertyDefinition)` | `SkeletonField` |
//! | `ClassElement::Accessor(AccessorProperty)` | `SkeletonField` |
//! | `Component` | `SkeletonClass` |
//! | `Component::fields[i]` (`StateField`) | `SkeletonField` |
//! | `MethodDefinition`, `LifecycleMember`, `Component::build` | `SkeletonMethod` |
//!
//! Classes and functions are also found behind `export` / `export default`, because a module's
//! declarations usually are. Everything else -- top-level variables, enums, namespaces,
//! interfaces, type aliases, `using`, import/export bindings, static blocks, index/call/construct
//! signatures -- is counted in [`LowerReport::skipped`] and dropped: none of it is a class, a
//! field or a method, and the literal-array and annotation regions that would carry it are the
//! next batch's work.
//!
//! # Empty bodies
//!
//! A method that has a body gets `SkeletonCode::new(0, 0, Vec::new())` -- `num_vregs = 0`,
//! `num_args = 0`, `code_size = 0`. A method *without* a body (an `abstract` member) gets no
//! `CODE` tag at all, which is what the reference does for a declaration. No instruction is
//! generated, so nothing here touches `isa`.
//!
//! # Descriptors
//!
//! * A class is `L<name>;` (`RefType` = `'L' ClassName ';'`); a record is
//!   `L&<path>&<version>;`, where the version segment is empty for the entry module's records
//!   and the module's/package's version otherwise ([`record_parts`]).
//! * A field's type is a `TypeId` encoding (`types.yaml`: `u1 = 0x02`, `i32 = 0x07`,
//!   `f64 = 0x0C`, `reference = 0x0D`, `any = 0x0E`): `number` is `f64`, `boolean` is `u1`,
//!   `bigint` is `i64`, `any`/`unknown`/an absent annotation is `any`. Every *reference* type
//!   (a class, an interface, `string`, an array, a union, a generic) is written as `any`,
//!   because a reference field stores a `ClassRegionIndex` entry for its class and `writer`
//!   refuses `reference` until the region-index and foreign-record machinery exists. The count
//!   of such fields is [`LowerReport::reference_fields`].
//! * A method's signature is `(param,param)return` in `pandasm` spelling, one descriptor per
//!   type position ([`aim::TypeFacts::descriptor`]). **It cannot be written**: API 12 and later
//!   emit no `Proto` region (`proto_idx` is the `0xFFFF` sentinel in every real sample), so a
//!   signature has no landing place in the file. In the reference product it travels inside the
//!   class-buffer literal array (`defineclasswithbuffer … :(any,any,…)`), which is the next
//!   batch's work; that batch composes the signature from the same facts.
//!
//! # The record class, and why the class list cannot match `es2abc`
//!
//! `es2abc`'s merged `modules.abc` has **one class item per source file** -- a *record*, named
//! `L&<module>/src/main/ets/<path>&;` -- carrying six fixed fields (`pkgName`, `isCommonjs`,
//! `hasTopLevelAwait`, `isSharedModule`, `scopeNames`, `moduleRecordIdx`) and one `<static>`
//! method per module-level function or flattened class method, named `#~@0>#initialRender` and
//! friends. A TypeScript `class` is *not* a class item there: it is a `defineclasswithbuffer`
//! inside a method body, and the class's own name is the operand `&record&.#~@0=#<Class>`.
//!
//! So the mapping above reproduces AIM's shape, not `es2abc`'s, and the two disagree by
//! construction (measured per axis in `work/migrate-align/AIM2ABC-BRIDGE.md` §4). Top-level
//! functions still have to land somewhere, so they go on one class standing for the file's
//! record. Its descriptor needs the record name, which is a *build input* (`module` plus the
//! source path) that `AimFile` does not carry -- hence two entry points:
//!
//! * [`lower_program`] -- the required signature, `file` only; the record is named
//!   [`UNNAMED_RECORD`], a placeholder that is never right and is never meant to ship.
//! * [`lower_program_for_record`] -- the real one, for a caller that knows the record name
//!   (`abc_compile::record_name_from_ts` derives it). A driver should call this one.

use core::fmt;
use std::collections::BTreeMap;

use crate::aim::node as aim;

use super::writer::{
    SkeletonClass, SkeletonCode, SkeletonField, SkeletonMethod, SkeletonProgram, SkeletonType,
};

/// `TypeId::GetEncoding()` codes (`types.yaml`) -- the vocabulary `SkeletonField` documents.
/// `0x0D` (`reference`) and `0x00` (`invalid`) are refused by the writer; `0x0E` (`any`) is the
/// widest code it accepts, which is why a reference type falls back to it here.
const TYPE_VOID: u8 = 0x01;
const TYPE_U1: u8 = 0x02;
/// The record model's four flag fields and its two offsets (`super::record`).
pub(crate) const TYPE_U8: u8 = 0x04;
pub(crate) const TYPE_U32: u8 = 0x08;
const TYPE_I64: u8 = 0x09;
const TYPE_F64: u8 = 0x0C;
const TYPE_ANY: u8 = 0x0E;

/// `AccessFlags` (`access_flags.h`): the bits a class, field or method item stores as a uleb.
pub(crate) const ACC_PUBLIC: u32 = 0x0001;
const ACC_PRIVATE: u32 = 0x0002;
const ACC_PROTECTED: u32 = 0x0004;
pub(crate) const ACC_STATIC: u32 = 0x0008;
/// `readonly` is a final member; there is no separate Panda flag for it.
const ACC_FINAL: u32 = 0x0010;
const ACC_ABSTRACT: u32 = 0x0400;

/// The record name used when the caller has none. A real record is
/// `<module>/src/main/ets/<path>`; `AimFile` carries no path, so this stands in and any output
/// carrying it is reported as unresolved.
pub(crate) const UNNAMED_RECORD: &str = "hvolt/unnamed-record";

/// Why a file could not be lowered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LowerError {
    /// A `ClassDeclaration` or `Component` has no name, so no descriptor can be built.
    EmptyClassName,
    /// A member has no name. The parser does not produce one, so this is a guard against a
    /// hand-built node rather than a reachable state.
    EmptyMemberName(String),
    /// Two declarations in one file lower to the same descriptor; `writer` would refuse the
    /// program with `DuplicateClass`, a diagnostic that does not say which file.
    DuplicateClass(String),
}

impl fmt::Display for LowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LowerError::EmptyClassName => f.write_str("a class declaration has no name"),
            LowerError::EmptyMemberName(owner) => write!(f, "a member of {owner} has no name"),
            LowerError::DuplicateClass(name) => write!(f, "two declarations lower to {name}"),
        }
    }
}

/// What the lowering produced besides the program: the counts the reconciliation report needs,
/// and the reasons a declaration was dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LowerReport {
    pub(crate) classes: usize,
    pub(crate) fields: usize,
    pub(crate) methods: usize,
    /// Methods that got an empty `CodeItem`, i.e. that had a body.
    pub(crate) bodies: usize,
    /// Fields whose reference type had to be written as `any` (see the module docs).
    pub(crate) reference_fields: usize,
    /// Literal arrays the program carries (the record model emits `scopeNames` and the module
    /// record).
    pub(crate) literal_arrays: usize,
    /// Module requests in the module record.
    pub(crate) module_requests: usize,
    /// Flattened methods whose source name collides with an earlier one. Mangle is what
    /// resolves them in the product; until then they are counted, not dropped.
    pub(crate) flattened_collisions: usize,
    /// Flattened methods whose **mangled** name collides with an earlier one. Must be 0: the
    /// mangle scheme exists precisely to make the record's method names distinct.
    pub(crate) mangled_collisions: usize,
    /// How many names [`super::mangle`] produced minus how many methods the flatten walk
    /// found. Non-zero means the two walks disagree and no name is filed at all.
    pub(crate) mangle_mismatch: usize,
    /// Class buffer literal arrays emitted (one per class or component).
    pub(crate) class_buffers: usize,
    /// Classes whose buffer names a method this program does not carry, so no buffer was
    /// emitted for them.
    pub(crate) class_buffer_orphans: usize,
    /// The emitted class buffers' class names, in literal-array order (index 2 onward).
    pub(crate) class_buffer_names: Vec<String>,
    /// Method bodies whose instructions this batch generated, by label
    /// (`SkeletonMethod::outcome`).
    pub(crate) body_shapes: BTreeMap<&'static str, usize>,
    /// Method bodies this batch refused, by reason: the source shape is outside the four the
    /// generator supports, so the body degrades to `returnundefined` and is counted here
    /// rather than half-generated.
    pub(crate) body_degraded: BTreeMap<&'static str, usize>,
    /// Bodies whose function scope needed a lexical environment, so a `newlexenv*` was
    /// emitted (`VariableScope::NeedLexEnv`, `binder/scope.h:566-569`).
    pub(crate) lex_envs: usize,
    /// Bodies whose lexical model could not be decided, by reason. A refused model emits
    /// nothing: a guessed env would put a real instruction into a body.
    pub(crate) lex_refused: BTreeMap<&'static str, usize>,
    /// Bodies whose AIM walk names a string-id operand the generated instruction stream does
    /// not carry: a `STRING_ID` this batch did not generate. Counted, never placed by a
    /// fallback order.
    pub(crate) string_gap_bodies: usize,
    /// The name count behind [`Self::string_gap_bodies`] (`string_refs` minus the body's
    /// operand names, summed over those bodies).
    pub(crate) string_gap_names: usize,
    /// Declarations this batch does not map, by node kind.
    pub(crate) skipped: BTreeMap<&'static str, usize>,
}

/// A lowered program together with its [`LowerReport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lowered {
    pub(crate) program: SkeletonProgram,
    pub(crate) report: LowerReport,
}

impl LowerReport {
    /// Fold another source file's report into this one: a module's report is the sum.
    pub(crate) fn absorb(&mut self, other: LowerReport) {
        self.classes += other.classes;
        self.fields += other.fields;
        self.methods += other.methods;
        self.bodies += other.bodies;
        self.reference_fields += other.reference_fields;
        // `literal_arrays` is the program's count (see the field's doc), not a per-file count:
        // [`ProgramLowering::push`] recomputes it from the program after every file.
        self.module_requests += other.module_requests;
        self.flattened_collisions += other.flattened_collisions;
        self.mangled_collisions += other.mangled_collisions;
        self.mangle_mismatch += other.mangle_mismatch;
        self.class_buffers += other.class_buffers;
        self.class_buffer_orphans += other.class_buffer_orphans;
        self.class_buffer_names.extend(other.class_buffer_names);
        for (shape, count) in other.body_shapes {
            *self.body_shapes.entry(shape).or_default() += count;
        }
        for (reason, count) in other.body_degraded {
            *self.body_degraded.entry(reason).or_default() += count;
        }
        for (kind, count) in other.skipped {
            *self.skipped.entry(kind).or_default() += count;
        }
        self.lex_envs += other.lex_envs;
        self.string_gap_bodies += other.string_gap_bodies;
        self.string_gap_names += other.string_gap_names;
        for (reason, count) in other.lex_refused {
            *self.lex_refused.entry(reason).or_default() += count;
        }
    }
}

/// One module under construction: every source file's record in **one** `SkeletonProgram`.
///
/// Do **not** read that as "one `pandasm::Program` holds several files": it does not.
/// `EmitMergedAbcJob` hands `EmitPrograms` one `Program` per source file -- `progs.push_back`
/// over `progsInfo_` (`es2panda/aot/emitFiles.cpp:105-115`), whose entries are keyed by the
/// compiled file (`es2panda/compiler/core/compileQueue.cpp:222`) -- and
/// `AsmEmitter::EmitPrograms` (`assembler/assembly-emitter.cpp:1367-1401`) calls
/// `MakeItemsForSingleProgram` (`:1347-1365`) **once per program**, i.e. once per source file,
/// so that program's `record_table`, `function_table`, `literalarray_table` and `strings`
/// (`assembler/assembly-program.h:34-38`) hold only its own file's items. What *is*
/// module-wide is the **`ItemContainer`** (`auto items = ItemContainer {}`, `:1374`): every
/// program's items are created into that one container, in merge-list order, and only
/// afterwards does it `ReLayout`/`ComputeLayout` (`:1395-1396`). The entity-id table ranks by
/// the creation stamp that container hands out (`IndexedItem::IndexedItem`,
/// `libpandafile/file_items.cpp:193-197`), so the writing side has to see the whole module at
/// once for those ranks to mean in our file what they mean in the product -- while each
/// program's **phases** still repeat once per `SkeletonUnit`.
///
/// This is the **record** model ([`super::record`]), which is the shipping shape; the
/// declaration model behind [`lower_program_for_record`] remains the debug view.
#[derive(Default)]
pub(crate) struct ProgramLowering {
    program: SkeletonProgram,
    report: LowerReport,
    /// Records pushed so far: one per source file.
    records: usize,
    /// The module declares a `@Sendable` class: every class implicit constructor is a sendable
    /// method (`SetFunctionKind` `IsMethod` -> NONE), a module-wide fact the reference knows
    /// before it compiles any single record.
    module_sendable: bool,
}

impl ProgramLowering {
    pub(crate) fn new(module_sendable: bool) -> ProgramLowering {
        ProgramLowering {
            module_sendable,
            ..ProgramLowering::default()
        }
    }

    /// Lower one source file's record into this module.
    ///
    /// Returns the file's own report, so a driver can read one file's numbers while the
    /// module-level report keeps accumulating: that is what the codegen driver does, because
    /// its readings are per page even though the program is per module.
    pub(crate) fn push(
        &mut self,
        file: &aim::AimFile,
        record: &str,
    ) -> Result<LowerReport, LowerError> {
        let report = super::record::lower_record_into(
            &mut self.program,
            file,
            record,
            self.module_sendable,
        )?;
        self.report.absorb(report.clone());
        self.report.literal_arrays = self.program.literals.len();
        self.records += 1;
        Ok(report)
    }

    /// Records pushed so far (one per source file).
    pub(crate) fn records(&self) -> usize {
        self.records
    }

    pub(crate) fn program(&self) -> &SkeletonProgram {
        &self.program
    }

    pub(crate) fn report(&self) -> &LowerReport {
        &self.report
    }

    pub(crate) fn finish(mut self) -> Lowered {
        // The whole-module emission carries the merge-level records (`es2abc`'s npm program
        // and the internal annotation records); `write_program` adds them on this flag.
        self.program.emit_module_records = true;
        Lowered {
            program: self.program,
            report: self.report,
        }
    }
}

/// Lower a whole module: every `(file, record)` pair lands in one [`SkeletonProgram`].
pub(crate) fn lower_program_files<'a, I>(files: I) -> Result<Lowered, LowerError>
where
    I: IntoIterator<Item = (&'a aim::AimFile, &'a str)>,
{
    let pairs: Vec<(&aim::AimFile, &str)> = files.into_iter().collect();
    let module_sendable = pairs
        .iter()
        .any(|(file, _)| super::record::file_has_sendable(file));
    let mut lowering = ProgramLowering::new(module_sendable);
    for (file, record) in pairs {
        lowering.push(file, record)?;
    }
    Ok(lowering.finish())
}

/// Lower one file. The record class, if any, is named [`UNNAMED_RECORD`].
pub(crate) fn lower_program(file: &aim::AimFile) -> Result<SkeletonProgram, LowerError> {
    Ok(lower_program_for_record(file, UNNAMED_RECORD)?.program)
}

/// Lower one file whose class items are the records of `record` (e.g.
/// `entry/src/main/ets/pages/Index`). This is the entry point a driver should use.
pub(crate) fn lower_program_for_record(
    file: &aim::AimFile,
    record: &str,
) -> Result<Lowered, LowerError> {
    let mut lowering = Lowering::default();
    for statement in &file.statements {
        lowering.statement(statement)?;
    }
    // Components are the ETS front end's axis and statements the TypeScript front end's; a
    // file has one or the other, so appending keeps source order in both cases.
    for component in &file.components {
        lowering.component(component)?;
    }
    lowering.finish(record)
}

/// A class under construction. `super_name` is kept as written because whether it resolves
/// depends on every declaration in the file, which is only known at the end.
struct ClassDraft {
    class: SkeletonClass,
    super_name: Option<String>,
}

#[derive(Default)]
struct Lowering {
    classes: Vec<ClassDraft>,
    /// Top-level functions, which belong to the file's record class.
    record_methods: Vec<SkeletonMethod>,
    report: LowerReport,
}

/// The body every lowering produces: no registers, no arguments, no code.
fn empty_body() -> SkeletonCode {
    SkeletonCode::new(0, 0, Vec::new())
}

/// A method item as the record model wants it: `ACC_PUBLIC | ACC_STATIC` and an empty body
/// when the source had one. Every flattened method of a record is `<static>` in the product.
pub(crate) fn record_method(name: String, has_body: bool) -> SkeletonMethod {
    method(name, ACC_PUBLIC | ACC_STATIC, has_body)
}

/// A method item, with a body only when the source had one.
fn method(name: String, access_flags: u32, has_body: bool) -> SkeletonMethod {
    let method = SkeletonMethod::new(name, access_flags);
    if has_body {
        method.with_code(empty_body())
    } else {
        method
    }
}

impl Lowering {
    fn skip(&mut self, kind: &'static str) {
        *self.report.skipped.entry(kind).or_default() += 1;
    }

    fn statement(&mut self, statement: &aim::Statement) -> Result<(), LowerError> {
        match statement {
            aim::Statement::Declaration(declaration) => self.declaration(declaration),
            aim::Statement::ModuleDeclaration(module) => self.module_declaration(module),
            _ => {
                self.skip("statement");
                Ok(())
            }
        }
    }

    fn module_declaration(&mut self, module: &aim::ModuleDeclaration) -> Result<(), LowerError> {
        match module {
            aim::ModuleDeclaration::ExportNamed(export) => match &export.declaration {
                Some(declaration) => self.declaration(declaration),
                None => {
                    // `export { a, b } from 'c'` names no entity of its own.
                    self.skip("export-binding");
                    Ok(())
                }
            },
            aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                aim::ExportDefaultDeclarationKind::Class(class) => self.class(class),
                aim::ExportDefaultDeclarationKind::Function(function) => self.function(function),
                _ => {
                    self.skip("export-default-expression");
                    Ok(())
                }
            },
            aim::ModuleDeclaration::Import(_) => {
                self.skip("import");
                Ok(())
            }
            aim::ModuleDeclaration::ExportAll(_) => {
                self.skip("export-all");
                Ok(())
            }
            aim::ModuleDeclaration::TsExportAssignment(_) => {
                self.skip("ts-export-assignment");
                Ok(())
            }
            aim::ModuleDeclaration::TsNamespaceExport(_) => {
                self.skip("ts-namespace-export");
                Ok(())
            }
        }
    }

    fn declaration(&mut self, declaration: &aim::Declaration) -> Result<(), LowerError> {
        match declaration {
            aim::Declaration::Class(class) => self.class(class),
            aim::Declaration::Function(function) => self.function(function),
            // A module-level binding is not a record field: the reference carries it in
            // `scopeNames` (a literal array), not in the record's six fields.
            aim::Declaration::Variable(_) => {
                self.skip("variable-declaration");
                Ok(())
            }
            aim::Declaration::Using(_) => {
                self.skip("using-declaration");
                Ok(())
            }
            aim::Declaration::Enum(_) => {
                self.skip("enum");
                Ok(())
            }
            aim::Declaration::Namespace(_) => {
                self.skip("namespace");
                Ok(())
            }
            // A TypeScript-only declaration is not a record field: it binds a name
            // (`binder/scope.cpp:782-793`) and the reference emits no class item for it.
            aim::Declaration::Interface(_) | aim::Declaration::TypeAlias(_) => {
                self.skip("ts-only-declaration");
                Ok(())
            }
        }
    }

    fn class(&mut self, class: &aim::ClassDeclaration) -> Result<(), LowerError> {
        if class.name.is_empty() {
            return Err(LowerError::EmptyClassName);
        }
        let mut class_flags = ACC_PUBLIC;
        if class.is_abstract {
            class_flags |= ACC_ABSTRACT;
        }
        let mut draft = ClassDraft {
            class: SkeletonClass::new(class_descriptor(&class.name)).with_access_flags(class_flags),
            super_name: extends_name(class.extends.as_ref()),
        };
        for member in &class.members {
            match member {
                aim::ClassElement::Property(property) => {
                    if property.computed {
                        self.skip("computed-property");
                        continue;
                    }
                    let mut flags = member_access_flags(
                        property.accessibility.as_ref(),
                        property.is_static,
                        property.is_abstract,
                    );
                    if property.readonly {
                        flags |= ACC_FINAL;
                    }
                    self.field(
                        &mut draft.class,
                        &property.key,
                        property.field_type,
                        property.type_facts.descriptor.as_deref(),
                        flags,
                    )?;
                }
                aim::ClassElement::Accessor(accessor) => {
                    if accessor.computed {
                        self.skip("computed-property");
                        continue;
                    }
                    self.field(
                        &mut draft.class,
                        &accessor.key,
                        accessor.field_type,
                        accessor.type_facts.descriptor.as_deref(),
                        ACC_PUBLIC,
                    )?;
                }
                aim::ClassElement::Method(method) => {
                    self.method_definition(&mut draft.class, method, &class.name)?;
                }
                aim::ClassElement::StaticBlock(_) => self.skip("static-block"),
            }
        }
        self.report.classes += 1;
        self.classes.push(draft);
        Ok(())
    }

    fn component(&mut self, component: &aim::Component) -> Result<(), LowerError> {
        if component.name.is_empty() {
            return Err(LowerError::EmptyClassName);
        }
        let mut class =
            SkeletonClass::new(class_descriptor(&component.name)).with_access_flags(ACC_PUBLIC);
        for field in &component.fields {
            let flags = state_field_access_flags(field.accessibility.as_deref(), field.is_readonly);
            // A `StateField` carries its declared type as a name, not as `TypeFacts` (S9-0);
            // the descriptor the field item needs is that name's projection, one rule.
            let descriptor = field
                .type_name
                .as_deref()
                .map(crate::aim::types::descriptor_from_text);
            self.field(
                &mut class,
                &field.name,
                field.field_type,
                descriptor.as_deref(),
                flags,
            )?;
        }
        for member in &component.methods {
            self.method_definition(&mut class, member, &component.name)?;
        }
        for lifecycle in &component.lifecycle {
            let has_body = lifecycle.body.is_some();
            class.push_method(method(
                String::from(lifecycle_name(lifecycle.kind)),
                ACC_PUBLIC,
                has_body,
            ));
            self.report.methods += 1;
            if has_body {
                self.report.bodies += 1;
            }
        }
        if !component.build.is_empty() {
            class.push_method(method(String::from("initialRender"), ACC_PUBLIC, true));
            self.report.methods += 1;
            self.report.bodies += 1;
        }
        self.report.classes += 1;
        self.classes.push(ClassDraft {
            class,
            // A component extends `ViewPU`/`ViewV2`, never a declaration in the same file.
            super_name: None,
        });
        Ok(())
    }

    fn function(&mut self, function: &aim::FunctionDeclaration) -> Result<(), LowerError> {
        if function.name.is_empty() {
            return Err(LowerError::EmptyMemberName(String::from("the file record")));
        }
        let has_body = function.body.is_some();
        self.record_methods.push(method(
            function.name.clone(),
            ACC_PUBLIC | ACC_STATIC,
            has_body,
        ));
        self.report.methods += 1;
        if has_body {
            self.report.bodies += 1;
        }
        Ok(())
    }

    fn method_definition(
        &mut self,
        class: &mut SkeletonClass,
        member: &aim::MethodDefinition,
        owner: &str,
    ) -> Result<(), LowerError> {
        if member.computed {
            self.skip("computed-method");
            return Ok(());
        }
        let name = method_name(member);
        if name.is_empty() {
            return Err(LowerError::EmptyMemberName(owner.to_string()));
        }
        let flags = member_access_flags(
            member.accessibility.as_ref(),
            member.is_static,
            member.is_abstract,
        );
        let has_body = member.body.is_some();
        let mut skeleton = method(name, flags, has_body);
        // Carry the parameter and return types so `GetOrCreateProtoItem` / `GetTypeItem` in the
        // container model resolve them (`assembly-emitter.cpp:1009`, `:1076`). Each position is
        // the producer's structured facts (S9-0), so this walk reads no source spelling.
        skeleton.params = member
            .params
            .iter()
            .map(|p| skeleton_type(&p.type_facts))
            .collect();
        skeleton.return_type = skeleton_type(&member.return_type_facts);
        class.push_method(skeleton);
        self.report.methods += 1;
        if has_body {
            self.report.bodies += 1;
        }
        Ok(())
    }

    fn field(
        &mut self,
        class: &mut SkeletonClass,
        name: &str,
        field_type: aim::FieldType,
        descriptor: Option<&str>,
        access_flags: u32,
    ) -> Result<(), LowerError> {
        if name.is_empty() {
            return Err(LowerError::EmptyMemberName(class.name.clone()));
        }
        // The two halves of the old `field_type_code` answer: the code a field item stores, and
        // whether a reference type (or `void`) had to be written as `any`.
        let type_code = field_type.code;
        let degraded = matches!(
            field_type.shape,
            aim::FieldTypeShape::Reference | aim::FieldTypeShape::VoidOnField
        );
        if degraded {
            self.report.reference_fields += 1;
        }
        let mut field = SkeletonField::new(name, type_code, access_flags);
        // Carry the reference descriptor for the container's `GetTypeItem`. The writer still
        // emits the primitive `type_code` (it refuses `0x0D`); the name is the type identity the
        // creation-order model resolves (`assembly-emitter.cpp:1504-1529`). `Reference` is
        // exactly the case the old `builtin_type_code(…).is_none()` test selected.
        if field_type.shape == aim::FieldTypeShape::Reference {
            field.type_name = descriptor.map(String::from);
        }
        class.push_field(field);
        self.report.fields += 1;
        Ok(())
    }

    fn finish(self, record: &str) -> Result<Lowered, LowerError> {
        let descriptors: Vec<String> = self
            .classes
            .iter()
            .map(|draft| draft.class.name.clone())
            .collect();
        for (index, descriptor) in descriptors.iter().enumerate() {
            if descriptors[..index].contains(descriptor) {
                return Err(LowerError::DuplicateClass(descriptor.clone()));
            }
        }

        let mut program = SkeletonProgram::new();
        for draft in self.classes {
            let mut class = draft.class;
            if let Some(super_name) = draft.super_name {
                let descriptor = class_descriptor(&super_name);
                // A superclass declared in this file is an item the writer can point at; one
                // from outside it is not, and there is no foreign-record machinery yet, so the
                // class becomes a root rather than an unresolved reference.
                if descriptors.contains(&descriptor) {
                    class = class.with_super(descriptor);
                }
            }
            program.push_class(class);
        }
        if !self.record_methods.is_empty() {
            let mut record_class = SkeletonClass::new(record_descriptor(record));
            for member in self.record_methods {
                record_class.push_method(member);
            }
            program.push_class(record_class);
        }
        Ok(Lowered {
            program,
            report: self.report,
        })
    }
}

/// A class descriptor: `RefType` is `'L' ClassName ';'`.
fn class_descriptor(name: &str) -> String {
    format!("L{name};")
}

/// Split a build record name into its path and its version segment.
///
/// A record name is the address the device loads a file by, and the build spells it the way
/// `abc_compile::write_files_info` writes it into filesInfo: the entry module's records carry
/// no version (`entry/src/main/ets/pages/Index`), every other record carries `&<version>` --
/// the module convention's `1.0.0` (`abc_compile::record_version`, `:438`) or a package's own
/// version (`calledhsp/pages/Index&1.0.0`, `write_files_info`'s package branch). Lowering
/// receives that name with the version after the path joined by `&`, which is the same string
/// the descriptor carries between its own brackets.
pub(crate) fn record_parts(record: &str) -> (&str, &str) {
    match record.rsplit_once('&') {
        Some((path, version)) => (path, version),
        None => (record, ""),
    }
}

/// A record descriptor: `L&<path>&<version>;`.
///
/// Both corpus forms are this one shape: the entry module's records have an empty version
/// segment (`L&entry/src/main/ets/pages/Index&;`), a dependency's records carry theirs
/// (`L&calledhsp/pages/Index&1.0.0;`). The version is the build's rule, not this module's, and
/// both halves of it are read from the production naming: `record_version` (`:438`) for a
/// module's records and `write_files_info`'s package branch (`:511-547`) for a package's.
pub(crate) fn record_descriptor(record: &str) -> String {
    let (path, version) = record_parts(record);
    format!("L&{path}&{version};")
}

/// The name an `extends` clause gives, when it is a plain identifier.
///
/// `extends A.B` and `extends f()` have no descriptor this batch can build, so they are dropped
/// (the class becomes a root) rather than guessed.
fn extends_name(extends: Option<&aim::Expression>) -> Option<String> {
    match extends {
        Some(aim::Expression::Identifier(identifier)) if !identifier.name.is_empty() => {
            Some(identifier.name.clone())
        }
        _ => None,
    }
}

/// The name a method item carries.
///
/// A constructor is `<ctor>` -- Panda's own name for it. The reference product instead mangles
/// it as `#~@0=#<Class>`, which needs the class's slot number and therefore the literal array.
/// Getters and setters keep the source's key, so a class declaring both produces two same-named
/// methods: the reference tells them apart with an access flag this model has no room for yet.
pub(crate) fn method_name(member: &aim::MethodDefinition) -> String {
    match member.kind {
        aim::MethodKind::Constructor => String::from("<ctor>"),
        aim::MethodKind::Method | aim::MethodKind::Get | aim::MethodKind::Set => member.key.clone(),
    }
}

/// The member name for a component lifecycle kind.
///
/// The six names `backend::component` prints are kept verbatim so both back ends spell a
/// protocol member the same way; the five V2 kinds that printer has no signature for use the
/// camel-case spelling of the kind. A component only reaches this module through the ETS front
/// end, which is not wired into the chain yet.
pub(crate) fn lifecycle_name(kind: aim::LifecycleKind) -> &'static str {
    use aim::LifecycleKind::*;
    match kind {
        SetInitiallyProvidedValue => "setInitiallyProvidedValue",
        UpdateStateVars => "updateStateVars",
        PurgeVariableDependenciesOnElmtId => "purgeVariableDependenciesOnElmtId",
        AboutToBeDeleted => "aboutToBeDeleted",
        UpdateRecycleElmtId => "updateRecycleElmtId",
        ResetStateVarsOnReuse => "resetStateVarsOnReuse",
        InitParam => "initParam",
        ResetParam => "resetParam",
        ResetConsumer => "resetConsumer",
        ResetComputed => "resetComputed",
        ResetMonitorsOnReuse => "resetMonitorsOnReuse",
    }
}

fn member_access_flags(
    access: Option<&aim::Accessibility>,
    is_static: bool,
    is_abstract: bool,
) -> u32 {
    let mut flags = match access {
        Some(aim::Accessibility::Private) => ACC_PRIVATE,
        Some(aim::Accessibility::Protected) => ACC_PROTECTED,
        Some(aim::Accessibility::Public) | None => ACC_PUBLIC,
    };
    if is_static {
        flags |= ACC_STATIC;
    }
    if is_abstract {
        flags |= ACC_ABSTRACT;
    }
    flags
}

/// A component state field carries its accessibility as the source's word, not as an enum.
fn state_field_access_flags(access: Option<&str>, is_readonly: bool) -> u32 {
    let mut flags = match access.map(str::trim) {
        Some("private") => ACC_PRIVATE,
        Some("protected") => ACC_PROTECTED,
        _ => ACC_PUBLIC,
    };
    if is_readonly {
        flags |= ACC_FINAL;
    }
    flags
}

/// The [`SkeletonType`] a type position lowers to, read from the producer's facts (S9-0): a
/// primitive's `TypeId` code, or `reference` (`0x0D`) carrying the descriptor so
/// `ItemContainer::get_type_item` resolves it the way `GetTypeItem`
/// (`assembly-emitter.cpp:1504-1529`) does. An absent annotation is `any`.
fn skeleton_type(facts: &aim::TypeFacts) -> SkeletonType {
    let Some(descriptor) = facts.descriptor.as_deref() else {
        return SkeletonType::default();
    };
    match primitive_code_of_descriptor(descriptor) {
        Some(code) => SkeletonType::primitive(code),
        None => SkeletonType::reference(descriptor),
    }
}

/// The `TypeId` code a descriptor spells, or `None` when the descriptor names a reference.
///
/// `aim::types::descriptor_from_text` produces exactly five primitive spellings -- `void`,
/// `u1` (`boolean`), `i64` (`bigint`), `f64` (`number`), `any` (`any` / `unknown`) -- and
/// `L<no-whitespace spelling>;` for every other type. This is its inverse, so no source
/// spelling is read here.
fn primitive_code_of_descriptor(descriptor: &str) -> Option<u8> {
    match descriptor {
        "void" => Some(TYPE_VOID),
        "u1" => Some(TYPE_U1),
        "i64" => Some(TYPE_I64),
        "f64" => Some(TYPE_F64),
        "any" => Some(TYPE_ANY),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
