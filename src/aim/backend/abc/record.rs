//! The record model: **one class item per source file**, which is what `es2abc` produces.
//!
//! `lower` maps AIM onto the *declarations* the source writes, which reproduces AIM's shape
//! and not the product's: a real `modules.abc` has no class item per TypeScript class at all.
//! A TypeScript class is a `defineclasswithbuffer` inside a method body, named
//! `&record&.#~@0=#<Class>`; the only class item a source file owns is its **record**, whose
//! descriptor is `L&<module>/src/main/ets/<path>&;`.
//!
//! This module builds that record. Measured shape (`work/migrate-align/AIM2ABC-RECORD.md` §1;
//! 806/806 record classes in `fixtures/*/actual/modules.abc` agree on all of it):
//!
//! | axis | value |
//! |---|---|
//! | class items per source file | **1** |
//! | `access_flags` | `0x0001` (`ACC_PUBLIC`) |
//! | fields | **six**, always the same six names, `access_flags = 0` |
//! | field types | the four flags are `u8` (class-region index 0), the two offsets `u32` (1) |
//! | field values | four `Int(0)`; `scopeNames` / `moduleRecordIdx` carry a literal array offset |
//! | methods | every module-scope function and every class method flattened onto the record |
//!
//! # The six fields
//!
//! ```text
//! pkgName@<module>   u8   Int(0)            the suffix is the module's kind: `@entry`
//! isCommonjs         u8   Int(0)
//! hasTopLevelAwait   u8   Int(0)
//! isSharedModule     u8   Int(0)
//! scopeNames         u32  literal array     the module scope's binding names
//! moduleRecordIdx    u32  literal array     the module record (requests, imports, exports)
//! ```
//!
//! `pkgName@entry` is not a typo for `pkgName`: 805 of the 806 records in the corpus spell the
//! first field that way, and the 806th spells it `pkgName@mylib` because it is a HAR package's
//! own record. The four flags are 0 in 805/806; the exception is `isSharedModule = 1` in
//! `use-shared`, which is a build-side fact `AimFile` does not carry, so this lowering writes
//! 0 and reports the difference rather than guessing.
//!
//! # What is *not* flattened here
//!
//! Fields and accessors stay out: in the product they are members of the class buffer literal
//! array, not of the record. Method *names* are mangled by [`super::mangle`], which is also
//! what produces the `scopeNames` array: the `@<hex>` slot an `es2abc` scope name shortens to
//! is an index into that very array, so the two facts are computed together or not at all.
//! [`LowerReport::flattened_collisions`] keeps counting **source-name** collisions (the debt
//! mangle has to resolve); after mangling the record names are distinct.

use crate::aim::node as aim;

use super::body;
use super::lexscope::{self, LexSlot};
use super::literal::{LiteralArray, LiteralValue, ModuleRecord, SkeletonLiteral};
use super::lower::{
    lifecycle_name, method_name, record_descriptor, record_parts, LowerError, LowerReport, Lowered,
    ACC_PUBLIC, ACC_STATIC, TYPE_U32, TYPE_U8,
};
use super::mangle;
use super::writer::{FieldValue, SkeletonClass, SkeletonField, SkeletonMethod, SkeletonProgram};

/// The three flag fields that follow `pkgName@<module>`.
const FLAG_FIELDS: [&str; 3] = ["isCommonjs", "hasTopLevelAwait", "isSharedModule"];

/// The name the compiler gives a component's `build`, in the record's scope and method table.
const BUILD_NAME: &str = "initialRender";

/// The module entry the producer emits once per record.
const MODULE_ENTRY: &str = "func_main_0";

/// Lower one source file into its record class.
///
/// `record` is `<module>/src/main/ets/<path>`, the build input
/// (`abc_compile::record_name_from_ts`). The two literal arrays the record points at come from
/// AIM's module structure: `scopeNames` from the module scope's binding names and
/// `moduleRecordIdx` from the imports and exports.
pub(crate) fn lower_record(file: &aim::AimFile, record: &str) -> Result<Lowered, LowerError> {
    let mut program = SkeletonProgram::new();
    let report = lower_record_into(&mut program, file, record)?;
    Ok(Lowered { program, report })
}

/// The module-body classes whose scope opens a lexical env.
///
/// `ClassDefinition::Compile` constructs `VariableEnvScope classEnvScope(pg, scope_, target)`
/// (`ir/base/classDefinition.cpp:384-385`) **before** `CreateClassPublicBuffer` (`:402`), so
/// the class env's literal buffer takes its `NewLiteralIndex()` one below the class public
/// buffer's. The walker pushes the env literal while it compiles the class statement; this
/// record allocated every class buffer up front, so the table lets the record file the buffer
/// after that env. Only module-body classes reach the walker's class arm.
fn module_class_env_slots(file: &aim::AimFile) -> std::collections::HashMap<String, Vec<LexSlot>> {
    fn collect<'a>(statements: &'a [aim::Statement], out: &mut Vec<&'a aim::ClassDeclaration>) {
        for statement in statements {
            match statement {
                aim::Statement::Declaration(aim::Declaration::Class(class)) => out.push(class),
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                    if let Some(aim::Declaration::Class(class)) = export.declaration.as_deref() {
                        out.push(class);
                    }
                }
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportDefault(
                    export,
                )) => {
                    if let aim::ExportDefaultDeclarationKind::Class(class) = &export.declaration {
                        out.push(class.as_ref());
                    }
                }
                _ => {}
            }
        }
    }
    let mut classes = Vec::new();
    collect(&file.statements, &mut classes);
    let mut out = std::collections::HashMap::new();
    for class in classes {
        let Some(env) = lexscope::class_env(class) else {
            continue;
        };
        if !env.need_env() {
            continue;
        }
        out.insert(class.name.clone(), env.slots);
    }
    out
}

/// Lower one source file's record into `program`, which may already carry other files' records.
///
/// **Why one program for the whole module.** `pandasm::Program` is **one source file**, not one
/// module: `EmitMergedAbcJob` pushes one `Program` per `progsInfo_` entry
/// (`es2panda/aot/emitFiles.cpp:108`), and `progsInfo_` is keyed by the compiled file
/// (`es2panda/compiler/core/compileQueue.cpp:222`). `AsmEmitter::EmitPrograms`
/// (`assembler/assembly-emitter.cpp:1367-1401`) calls `MakeItemsForSingleProgram`
/// (`:1347-1365`) once **per** program, so each call sees only its own file's `record_table`,
/// `function_table` and `strings` (`assembler/assembly-program.h:34-38`) -- it does not see the
/// other files'. What is module-wide is the `ItemContainer` (`:1374`): every program's items are
/// created into that one container before `ReLayout`/`ComputeLayout` (`:1395-1396`), so its
/// running creation counter (`IndexedItem::IndexedItem`,
/// `libpandafile/file_items.cpp:193-197`) is the module-wide stamp. That is why our
/// `SkeletonProgram` carries every file's record: lowering one record per program would restart
/// that counter per source file and turn every id into a per-file number, which no product has.
/// The sink a body writes its scope-info literal into.
///
/// It has to reach two places at once: the program's literal table, which is where the item
/// is created, and the class's own literal list, which is the record's `NewLiteralIndex()`
/// order that `Emitter::Emitter` keys literals by
/// (`compiler/core/emitter/emitter.cpp:741-745`). Bodies are compiled in the producer's queue
/// order before `func_main_0`; `func_main_0` compiles last and allocates each class statement's
/// env and buffers where the statement runs, and the record files them there, so the literals a
/// body appends land ahead of them.
struct RecordScopeInfo<'a> {
    program: &'a mut SkeletonProgram,
    literals: &'a mut Vec<usize>,
    /// The names a body cannot derive from itself: the method item a hoisted closure is filed
    /// under, and the class buffer a `defineclasswithbuffer` addresses.
    tables: &'a BodyTables,
    /// The names this body loads through `TryLoadGlobalByName`: the ones the file binds
    /// nowhere (`deps::global_groups`).
    globals: &'a [String],
    /// The class whose buffer the walker just asked for. `ClassDefinition::Compile` opens its
    /// `VariableEnvScope` right after that lookup and before `CreateClassPublicBuffer`
    /// (`ir/base/classDefinition.cpp:384-385`, `:402`), so the next scope-info push is that
    /// class env's literal.
    pending_class_env: std::cell::RefCell<Option<(String, Vec<LexSlot>)>>,
    /// Class source name -> the literal index of its class-scope env, recorded from the
    /// module body's push. The class buffer is filed after it.
    class_env_literals: Option<&'a mut std::collections::HashMap<String, usize>>,
    /// `(class, class.literals.len())` per `class_buffer` lookup: the number of literals the
    /// record has appended when the class statement compiles, i.e. the statement's position.
    class_buffer_marks: Option<&'a std::cell::RefCell<Vec<(String, usize)>>>,
}

/// `(name, slot, check_hole)` for each module-scope lexical slot.
type ModuleSlots = Vec<(String, u32, bool)>;

/// `(name, assignable)` for each module-scope binding that lives in a register.
type ModuleRegisters = Vec<(String, bool)>;

/// The two name tables the walker reads while it emits.
///
/// Both are `mangle`'s output, produced before any body compiles, so a body only has to look
/// them up. A class appears here once its buffer has been created -- `defineclasswithbuffer`
/// carries the class buffer's literal index, and buffers are created after every function body
/// and before `func_main_0`, which is the only body that emits the instruction
/// (`ir/base/classDefinition.cpp:377-405`).
#[derive(Default)]
struct BodyTables {
    /// AIM node address of a hoisted closure -> the record method it is filed under.
    closures: std::collections::HashMap<usize, String>,
    /// Class source name -> the record literal index of its class buffer.
    class_buffers: std::collections::HashMap<String, usize>,
    /// A class name that appears twice in one file: its buffer index is ambiguous, so the
    /// walker refuses a `defineclasswithbuffer` for it instead of picking one.
    ambiguous: std::collections::HashSet<String>,
    /// Every name the module binds (`deps`'s module-binding set): a reference to one of these
    /// is a module variable or a capture, never a global.
    bound: std::collections::BTreeSet<String>,
    /// The module scope's lexical slots, `(name, slot, check_hole)`, in `NextSlot()` order.
    module_slots: ModuleSlots,
    /// The module scope's **sendable** env slots, in `NextSendableSlot()` order: a separate
    /// index space, addressed by its own instructions.
    sendable_slots: ModuleSlots,
    /// The module scope's register bindings, `(name, assignable)` in `Bindings()` (name) order.
    module_registers: ModuleRegisters,
    /// A top-level declaration the file exports -> `(ldlocalmodulevar index, check_hole)`.
    local_module_vars: std::collections::HashMap<String, (u32, bool)>,
    /// A regular import's local name -> its module-record index: the slot
    /// `AssignIndexToModuleVariable` gives it (`parser/module/sourceTextModuleRecord.cpp:175-205`)
    /// and the operand `ldexternalmodulevar` takes (`compiler/core/pandagen.cpp:1903-1940`).
    module_variables: std::collections::HashMap<String, u32>,
    /// A namespace import's local name -> its **module request** index, in the record's
    /// namespace table order. `Hoisting::HoistNameSpaceImports`
    /// (`compiler/base/hoisting.cpp:92-104`) stores each one with
    /// `getmodulenamespace <moduleRequestIdx_>` at the end of the hoist.
    namespace_imports: Vec<(String, u16)>,
    /// Module-level function name -> the record method its hoisted `definefunc` names.
    functions: std::collections::HashMap<String, String>,
    /// Class source name -> `(constructor method, FormalParamsLength())`; the two operands
    /// `defineclasswithbuffer` takes (`PandaGen::DefineClassWithBuffer`,
    /// `compiler/core/pandagen.cpp:1865-1875`).
    class_ctors: std::collections::HashMap<String, (String, u32)>,
    /// AIM node address of a class member -> the record method it is filed under. The class
    /// declaration names each member's `definemethod` / `definegettersetterbyvalue` operand
    /// from here (`CompileMissingProperties`, `ir/base/classDefinition.cpp:271-321`).
    members: std::collections::HashMap<usize, String>,
    /// Class source name -> the record method its static initializer is filed under, which
    /// `ClassDefinition::StaticInitialize` names with `definemethod`
    /// (`ir/base/classDefinition.cpp:330-332`). It is keyed by class name rather than by node
    /// because the initializer is a parser-synthesised `MethodDefinition` with no AIM node.
    static_initializers: std::collections::HashMap<String, String>,
    /// Enum source name -> the method item its declaration's call expression names, which is
    /// the synthesised function the transformer wraps the members in
    /// (`parser/transformer/transformer.cpp:2125-2180`).
    enums: std::collections::HashMap<String, String>,
    /// Namespace source name -> the method item its IIFE is filed under: the module entry's
    /// `definefunc` names it (`VisitTsModuleDeclaration`,
    /// `parser/transformer/transformer.cpp:2052-2066`).
    namespaces: std::collections::HashMap<String, String>,
    /// AIM node address of a namespace member function -> the method item the IIFE body's
    /// hoisted `definefunc` names.
    namespace_members: std::collections::HashMap<usize, String>,
    /// A module-body class whose scope opens a lexical env (`VariableEnvScope classEnvScope`,
    /// `ir/base/classDefinition.cpp:384-385`): the slots its env literal carries.
    class_env_slots: std::collections::HashMap<String, Vec<LexSlot>>,
    /// A sendable class -> the literal index of its field-type buffer, which
    /// `CompileSendableClass` creates before the public buffer (`:633-667`, `:679-681`).
    class_field_type_buffers: std::collections::HashMap<String, usize>,
}

/// Everything a body needs from the record it is being compiled into, so one call site does
/// not have to spell four borrows out.
struct RecordTargets<'a> {
    program: &'a mut SkeletonProgram,
    literals: &'a mut Vec<usize>,
    tables: &'a BodyTables,
    globals: &'a [String],
    class_env_literals: Option<&'a mut std::collections::HashMap<String, usize>>,
    class_buffer_marks: Option<&'a std::cell::RefCell<Vec<(String, usize)>>>,
}

impl body::BodyContext for RecordScopeInfo<'_> {
    fn push_scope_info(&mut self, slots: &[LexSlot]) -> usize {
        // `ClassDefinition::Compile` builds `VariableEnvScope classEnvScope` before
        // `CreateClassPublicBuffer` (`ir/base/classDefinition.cpp:384-385`, `:402`), so the
        // class scope's env buffer is allocated before its public buffer. The walker looks the
        // buffer up first (`class_buffer`) and pushes the env right after: this is that push.
        let pending = self.pending_class_env.borrow_mut().take();
        if let Some((class, expected)) = pending {
            if expected.as_slice() == slots {
                if let Some(recorded) = self.class_env_literals.as_deref_mut() {
                    let index = self
                        .program
                        .push_literal(SkeletonLiteral::Tagged(body::scope_info_literal(slots)));
                    self.literals.push(index);
                    recorded.insert(class, index);
                    return index;
                }
            }
        }
        let index = self
            .program
            .push_literal(SkeletonLiteral::Tagged(body::scope_info_literal(slots)));
        self.literals.push(index);
        index
    }

    fn push_literal(&mut self, values: LiteralArray) -> Option<usize> {
        let index = self.program.push_literal(SkeletonLiteral::Tagged(values));
        self.literals.push(index);
        Some(index)
    }

    fn class_buffer(&self, class: &str) -> Option<usize> {
        if self.tables.ambiguous.contains(class) {
            return None;
        }
        let buffer = self.tables.class_buffers.get(class).copied()?;
        // The next scope-info push is this class's env: `ClassDefinition::Compile` opens the
        // env scope right before it creates the public buffer (`:384-385` then `:402`).
        if let Some(slots) = self.tables.class_env_slots.get(class) {
            *self.pending_class_env.borrow_mut() = Some((class.to_string(), slots.clone()));
        }
        // The number of literals already appended is where this class statement allocates
        // (`CreateClassPublicBuffer` runs now); the record files its buffers there.
        if let Some(marks) = self.class_buffer_marks {
            marks
                .borrow_mut()
                .push((class.to_string(), self.literals.len()));
        }
        Some(buffer)
    }

    fn closure_method(&self, node: usize) -> Option<String> {
        self.tables.closures.get(&node).cloned()
    }

    fn declares(&self, name: &str) -> bool {
        self.tables.bound.contains(name)
    }

    fn is_global(&self, name: &str) -> bool {
        self.globals.iter().any(|global| global == name)
    }

    fn external_module_vars(&self) -> std::collections::HashMap<String, u32> {
        self.tables.module_variables.clone()
    }

    fn local_module_vars(&self) -> std::collections::HashMap<String, (u32, bool)> {
        self.tables.local_module_vars.clone()
    }

    fn module_slots(&self) -> Vec<(String, u32, bool)> {
        self.tables.module_slots.clone()
    }

    fn sendable_slots(&self) -> Vec<(String, u32, bool)> {
        self.tables.sendable_slots.clone()
    }

    fn namespace_imports(&self) -> Vec<(String, u16)> {
        self.tables.namespace_imports.clone()
    }

    fn module_registers(&self) -> Vec<(String, bool)> {
        self.tables.module_registers.clone()
    }

    fn module_variable_names(&self) -> Vec<String> {
        self.tables
            .module_variables
            .keys()
            .chain(self.tables.local_module_vars.keys())
            .cloned()
            .collect()
    }

    fn function_method(&self, name: &str) -> Option<String> {
        self.tables.functions.get(name).cloned()
    }

    fn member_method(&self, node: usize) -> Option<String> {
        self.tables.members.get(&node).cloned()
    }

    fn static_initializer_method(&self, class: &str) -> Option<String> {
        self.tables.static_initializers.get(class).cloned()
    }

    fn enum_method(&self, name: &str) -> Option<String> {
        self.tables.enums.get(name).cloned()
    }

    fn namespace_method(&self, name: &str) -> Option<String> {
        self.tables.namespaces.get(name).cloned()
    }

    fn namespace_member(&self, node: usize) -> Option<String> {
        self.tables.namespace_members.get(&node).cloned()
    }

    fn class_ctor(&self, class: &str) -> Option<(String, u32)> {
        if self.tables.ambiguous.contains(class) {
            return None;
        }
        self.tables.class_ctors.get(class).cloned()
    }

    fn literal_mark(&self) -> usize {
        self.program.literals.len()
    }

    fn truncate_literals(&mut self, mark: usize) {
        self.program.literals.truncate(mark);
        self.literals.retain(|index| *index < mark);
    }
}

pub(crate) fn lower_record_into(
    program: &mut SkeletonProgram,
    file: &aim::AimFile,
    record: &str,
) -> Result<LowerReport, LowerError> {
    let mut report = LowerReport::default();

    // The name the build hands in is `<path>` for the entry module and `<path>&<version>` for
    // every other record. The record's own paths -- the module record's relative resolution,
    // `source_file` and `pkgName` -- are the path half; the descriptor and the mangled prefix
    // are the whole name.
    let (path, _version) = record_parts(record);
    let scopes = mangle::scopes(file, record);
    let names = scopes.table();
    let scope_index = program.push_literal(SkeletonLiteral::Tagged(LiteralArray::of_names(names)));
    let module = module_record(file, path, &mut report);
    report.module_requests = module.requests.len();
    // The index every `import` binding loads with. `AssignIndexToModuleVariable` walks the
    // record's regular import table and numbers its entries from zero
    // (`parser/module/sourceTextModuleRecord.cpp:175-205`); the table is keyed on the local
    // name, so the numbering is the sorted entry order the emitter writes
    // (`compiler/core/emitter/moduleRecordEmitter.cpp:40-61`), which is what
    // [`module_record`] already sorts. A namespace import is a separate table entry with no
    // index of its own, so it stays out (`:187-193`).
    let import_indices: std::collections::HashMap<String, u32> = module
        .regular
        .iter()
        .enumerate()
        .map(|(index, (local, _, _))| (local.clone(), index as u32))
        .collect();
    // The index a top-level declaration the file **exports** loads with. The local export table
    // is keyed on the local name, so its numbering is one index per distinct local name in
    // sorted order -- `AssignIndexToModuleVariable` walks it that way
    // (`parser/module/sourceTextModuleRecord.cpp:175-193`) and the emitter reproduces the same
    // numbering with its `local_export_local_names` set
    // (`compiler/core/emitter/moduleRecordEmitter.cpp:82-113`). `*default*` is the synthetic
    // local name of `export default <expression>`; it **does** bind a `ModuleVariable`
    // (`ExportDefaultDeclaration::Compile` finds it with `Scope()->FindLocal` and asserts
    // `IsModuleVariable()`, `ir/module/exportDefaultDeclaration.cpp:48-64`), so it takes a
    // slot in the numbering like any other local name — and because `*` sorts before every
    // letter, it takes index 0 and shifts the rest.
    let export_bindings = module_bindings(file);
    let mut local_export_indices: std::collections::HashMap<String, (u32, bool)> =
        std::collections::HashMap::new();
    let mut next_local_export = 0u32;
    for (local, _) in &module.local_exports {
        if local_export_indices.contains_key(local) {
            continue;
        }
        let check_hole = export_bindings
            .iter()
            .find(|binding| &binding.name == local)
            .is_some_and(|binding| binding.check_hole);
        local_export_indices.insert(local.clone(), (next_local_export, check_hole));
        next_local_export += 1;
    }
    // The namespace import table is read again by the body tables below, after the module
    // record literal has taken ownership of the record.
    let namespace_import_table = module.namespace.clone();
    // A sendable field's type reference asks the regular import table whether the name is an
    // import type (`classDefinition.cpp:571-574`), so the local names are kept beside the
    // namespace table, before the module record literal takes ownership of it.
    let regular_imports: std::collections::BTreeSet<String> = module
        .regular
        .iter()
        .map(|(local, _, _)| local.clone())
        .collect();
    let module_index = program.push_literal(SkeletonLiteral::Module(module));
    report.literal_arrays = program.literals.len();

    let mut class = SkeletonClass::new(record_descriptor(record)).with_access_flags(ACC_PUBLIC);
    // `rec.source_file` (`assembly-emitter.cpp:863-866`): the source path the record names.
    class.source_file = Some(format!("{path}.ets"));
    // This record owns its scopeNames / moduleRecord literals: `MakeLiteralItems` runs per
    // program, so they are created in this record's literal phase (`item_container`).
    class.literals.push(scope_index);
    class.literals.push(module_index);
    class.push_field(
        SkeletonField::new(pkg_name_field(path), TYPE_U8, 0).with_value(FieldValue::Int(0)),
    );
    // `AddSharedModuleRecord` writes the four flags from `Program::IsShared()`
    // (`compiler/core/emitter/emitter.cpp:1131-1147`); the other three are the measured
    // constants 0 and the shared flag is the source's own `use shared` directive.
    let shared = is_shared_module(file);
    for name in FLAG_FIELDS {
        let value = i64::from(name == "isSharedModule" && shared);
        class.push_field(SkeletonField::new(name, TYPE_U8, 0).with_value(FieldValue::Int(value)));
    }
    class.push_field(
        SkeletonField::new("scopeNames", TYPE_U32, 0)
            .with_value(FieldValue::LiteralArray(scope_index)),
    );
    class.push_field(
        SkeletonField::new("moduleRecordIdx", TYPE_U32, 0)
            .with_value(FieldValue::LiteralArray(module_index)),
    );
    report.fields = class.fields.len();

    // --- `NewLiteralIndex()` order ---------------------------------------------------------
    //
    // A literal index is taken while a body is **compiled** (`AddLiteralBuffer`,
    // `compiler/core/pandagen.cpp:306-312`), not while the record is assembled, so the record's
    // literal sequence is the producer's *compile* order. Read off the source:
    //
    // * `CompilerImpl::Compile` builds a `CompileFuncQueue`, `Schedule`s and `Consume`s it
    //   (`compiler/core/compilerImpl.cpp:42-47`).
    // * `CompileFuncQueue::Schedule` pushes one job per `Binder()->Functions()` entry and appends
    //   the module-record job **last** (`compiler/core/compileQueue.cpp:382-402`, module record
    //   at `:396-398`); that job takes the next literal index for itself
    //   (`CompileModuleRecordJob::Run`, `:52-60`).
    // * `WorkerQueue::Consume` takes `jobs_[--jobsCount_]`, i.e. from the **tail**
    //   (`util/workerQueue.cpp:81-83`). `--function-threads` defaults to `0`
    //   (`aot/options.cpp:374`), so `WorkerQueue` starts no worker thread
    //   (`util/workerQueue.cpp:36-43`) and the main thread is the only consumer
    //   (`compilerImpl.cpp:46`). The order is therefore deterministic and the **reverse** of
    //   `Schedule`'s.
    // * `Binder::IdentifierAnalysis` binds `func_main_0` **before** walking the AST
    //   (`binder/binder.cpp:189`, `:199`), and `Binder::BuildFunction` appends in bind order
    //   (`:369`), so `Functions()` starts with `func_main_0` and the compile order **ends** with
    //   it.
    // * Inside one function the entry env is allocated **last**: `Function::Compile` compiles the
    //   body first and calls `InitializeLexEnv` afterwards (`compiler/core/function.cpp:298-310`,
    //   body `:302`, env `:305`), and that call is where `AddLexicalVarNamesForDebugInfo` takes
    //   the index (`compiler/core/pandagen.cpp:314-327`). Only the *instruction* is prepended
    //   (`FrontAllocator`), the buffer is not.
    //
    // So the record's literal sequence is: `scopeNames`(0) -> `moduleRecord`(1) -> one entry-env
    // buffer per function in the reverse of the binder's order -> the literals `func_main_0`
    // allocates while it compiles its statements, each class statement's env
    // (`VariableEnvScope classEnvScope`, `:384-385`) then its buffers
    // (`CreateClassPublicBuffer`, `:402`; sendable: field-type then public, `:633-681`)
    // (`ir/base/classDefinition.cpp:130-220`) -> `func_main_0`'s own entry env last.
    let sources = flattened_sources(file, record, &mut report);
    let filed_names: Vec<String> = sources
        .iter()
        .map(|source| {
            if source.mangled.is_empty() {
                source.name.clone()
            } else {
                source.mangled.clone()
            }
        })
        .collect();
    let module_entry = sources
        .iter()
        .position(|source| source.degraded == Some("module-entry"));

    // The bodies' string-id operands, grouped per body in the AST pre-order
    // `flattened_sources` uses. Group 0 is the module scope, which `flattened_sources` puts
    // last (`func_main_0`), so the group indices are shifted by one against the positions. A
    // synthesized function has no source body and therefore no group; it contributes no
    // string-id operand of its own, so it is skipped rather than shifting the rest.
    let groups = super::deps::string_groups(file);
    let mut group_of: Vec<Option<usize>> = vec![None; sources.len()];
    if let Some(entry) = module_entry {
        group_of[entry] = Some(0);
    }
    // Only a source that has a body of its own has a group: `deps` opens one body group per
    // function body it walks, and a synthesised method or a bodyless one (an interface member,
    // a `declare` method) contributes no operand anywhere. Handing it a group would shift
    // every later body onto the wrong list, so it is left `None`.
    // A synthesised class body is still a body: the static initializer
    // (`Compiler::CompileClassInitializer`, `compiler/core/function.cpp:167-213`) and the
    // generated implicit constructor both have code and therefore string-id operands of their
    // own. The `deps` walk opens their groups in the same order this list files them.
    let has_group: Vec<bool> = sources
        .iter()
        .map(|source| match &source.closure {
            Some(closure) => closure.body.is_some() || closure.expression.is_some(),
            // A namespace's body is synthesised from the statement list, so it has a group
            // like any other generated body (`deps` opens one for it).
            None => {
                source.body.is_some()
                    || source.implicit_ctor.is_some()
                    || source.static_init.is_some()
                    || source.namespace.is_some()
                    || source.enumeration.is_some()
            }
        })
        .collect();
    let mut next = 1usize;
    for (position, slot) in group_of.iter_mut().enumerate() {
        if slot.is_some() || !has_group[position] {
            continue;
        }
        if next < groups.len() {
            *slot = Some(next);
            next += 1;
        }
    }

    // The method item a hoisted closure is filed under, keyed by its AIM node: a generated
    // parent body names it with `definefunc` (`compiler/core/pandagen.cpp:1516-1529`), and the
    // name comes from `mangle`, not from the walk.
    let (module_slots, module_registers, sendable_slots) = module_scope_tables(file);
    let class_env_slots = module_class_env_slots(file);
    let mut tables = BodyTables {
        class_env_slots,
        bound: super::deps::module_binding_names(file),
        module_slots,
        sendable_slots,
        module_registers,
        module_variables: import_indices,
        namespace_imports: namespace_import_table,
        local_module_vars: local_export_indices,
        class_ctors: class_constructors(&super::mangle::scopes(file, record)),
        ..BodyTables::default()
    };
    // Whether a name loads as a global is a **module** property, not a body property
    // (`deps::global_names`: the binder resolves the whole program AST before any body
    // compiles, `binder/binder.cpp:189`, `:199`).
    let globals = super::deps::global_names(file);
    for (position, source) in sources.iter().enumerate() {
        let Some(node) = source.closure_node else {
            continue;
        };
        if filed_names[position].is_empty() {
            continue;
        }
        tables.closures.insert(node, filed_names[position].clone());
    }
    // The method item a class member is filed under, keyed by its AIM node: a generated class
    // declaration names it in `definemethod` and `definegettersetterbyvalue`.
    for (position, source) in sources.iter().enumerate() {
        let Some(node) = source.member_node else {
            continue;
        };
        if filed_names[position].is_empty() {
            continue;
        }
        tables.members.insert(node, filed_names[position].clone());
    }
    // The method item a class's static initializer is filed under, keyed by the class name:
    // the class declaration's `StaticInitialize` names it in `definemethod`
    // (`ir/base/classDefinition.cpp:330-332`).
    for (position, source) in sources.iter().enumerate() {
        let Some(static_init) = &source.static_init else {
            continue;
        };
        if filed_names[position].is_empty() {
            continue;
        }
        tables
            .static_initializers
            .insert(static_init.class.to_string(), filed_names[position].clone());
    }
    // The method item a module-level function declaration is hoisted as, keyed by its source
    // name: `func_main_0` emits `definefunc` for it before any statement runs.
    for (position, source) in sources.iter().enumerate() {
        if source.declaration_node.is_none() || filed_names[position].is_empty() {
            continue;
        }
        tables
            .functions
            .insert(source.name.clone(), filed_names[position].clone());
    }
    // The method item an `enum` declaration's call expression names, keyed by the enum's
    // source name: that `definefunc`'s operand.
    for (position, source) in sources.iter().enumerate() {
        let Some(enumeration) = &source.enumeration else {
            continue;
        };
        if filed_names[position].is_empty() {
            continue;
        }
        tables
            .enums
            .insert(enumeration.name.clone(), filed_names[position].clone());
    }

    // The method item a `namespace` declaration's IIFE is filed under, keyed by the
    // namespace's source name: the module entry's `definefunc` names it.
    for (position, source) in sources.iter().enumerate() {
        let Some(namespace) = source.namespace else {
            continue;
        };
        if filed_names[position].is_empty() {
            continue;
        }
        tables
            .namespaces
            .insert(namespace.name.clone(), filed_names[position].clone());
    }
    // The method item a namespace member function is filed under, keyed by its AIM node: the
    // IIFE body's hoisted `definefunc` names it.
    for (position, source) in sources.iter().enumerate() {
        let Some(node) = source.namespace_member_node else {
            continue;
        };
        if filed_names[position].is_empty() {
            continue;
        }
        tables
            .namespace_members
            .insert(node, filed_names[position].clone());
    }

    // Every function except `func_main_0`, last-bound first.
    let mut built: Vec<Option<SkeletonMethod>> = sources.iter().map(|_| None).collect();
    for position in (0..sources.len()).rev() {
        if Some(position) == module_entry {
            continue;
        }
        built[position] = Some(compile_source(
            &sources[position],
            &filed_names[position],
            &file.statements,
            &mut RecordTargets {
                program,
                literals: &mut class.literals,
                tables: &tables,
                globals: &globals,
                class_env_literals: None,
                class_buffer_marks: None,
            },
            &mut report,
        ));
    }
    // --- the class buffers `defineclasswithbuffer` will address ---------------------------
    //
    // One literal array per class (or component), in declaration order. The instruction that
    // consumes them (`defineclasswithbuffer`) belongs to the method-body batch, so nothing
    // references them yet; they are emitted now because their *names* had to exist first and
    // because the record's method table is exactly what they point into.
    let filed: std::collections::BTreeSet<&str> = filed_names.iter().map(String::as_str).collect();
    // --- the class bodies a sendable buffer needs ------------------------------------------
    //
    // `CompileSendableClass` creates the class's **field-type buffer** before its public
    // buffer (`ir/base/classDefinition.cpp:633-667`, called at `:679-681`), and that buffer's
    // contents come from the class body. `ClassBuffer::key` is the class's own source name --
    // the same key the walker resolves `defineclasswithbuffer` / `definesendableclass` by
    // (`BodyContext::class_buffer`) -- so the declaration is looked up by that name. A name two
    // declarations claim is refused exactly like an ambiguous class buffer: nothing is picked.
    let mut class_declarations: std::collections::HashMap<&str, Option<&aim::ClassDeclaration>> =
        std::collections::HashMap::new();
    for source in &sources {
        let Some(class) = source.class else {
            continue;
        };
        if class.name.is_empty() {
            continue;
        }
        match class_declarations.entry(class.name.as_str()) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(Some(class));
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                if !slot.get().is_some_and(|other| std::ptr::eq(other, class)) {
                    slot.insert(None);
                }
            }
        }
    }
    let enumerations = module_enumerations(file);
    let mut orphans = 0usize;
    let mut class_buffers = 0usize;
    for buffer in scopes.class_buffers() {
        if buffer.methods().iter().any(|name| !filed.contains(*name)) {
            // A buffer that names a method this program does not carry would not write, and a
            // truncated one would be wrong; the class is counted instead of emitted.
            orphans += 1;
            continue;
        }
        // The field-type buffer is created **first**, so its `NewLiteralIndex()` is one below
        // the public buffer's and every later literal of the record keeps the producer's
        // number (`compiler/core/compilerContext.h:70`, `classDefinition.cpp:679-681`).
        let field_type_index = match class_declarations
            .get(buffer.key.as_str())
            .copied()
            .flatten()
            .filter(|declaration| lexscope::is_sendable_class(declaration))
        {
            Some(declaration) => {
                match field_type_buffer(
                    declaration,
                    &export_bindings,
                    &regular_imports,
                    &enumerations,
                ) {
                    Some(values) => {
                        let index = program
                            .push_literal(SkeletonLiteral::Tagged(LiteralArray::new(values)));
                        class.literals.push(index);
                        tables
                            .class_field_type_buffers
                            .insert(buffer.key.clone(), index);
                        count(&mut report, "sendable-field-type-buffer");
                        Some(index)
                    }
                    None => {
                        // The source rule does not decide (no annotation, a computed key, or a
                        // type form `AddFieldType` treats as `UNREACHABLE`): counted, not guessed.
                        count(&mut report, "sendable-field-type");
                        None
                    }
                }
            }
            None => None,
        };
        let mut values = Vec::with_capacity(buffer.values.len() + 1);
        for value in &buffer.values {
            values.push(match value {
                mangle::BufferValue::Str(name) => LiteralValue::Str(name.clone()),
                mangle::BufferValue::Method(name) => LiteralValue::Method(name.clone()),
                mangle::BufferValue::Affiliate(params) => {
                    LiteralValue::MethodAffiliate(*params as u16)
                }
                mangle::BufferValue::InstanceCount(count) => LiteralValue::Integer(*count),
            });
        }
        // `CreateClassPublicBuffer`'s sendable tail: `TaggedLiteral(LITERALARRAY,
        // fieldTypeLitId)` after the instance count (`classDefinition.cpp:206-214`).
        if let Some(index) = field_type_index {
            values.push(LiteralValue::LiteralArrayRef(index));
        }
        let buffer_index = program.push_literal(SkeletonLiteral::Tagged(LiteralArray::new(values)));
        program.class_buffers.push(buffer_index);
        class.literals.push(buffer_index);
        if tables
            .class_buffers
            .insert(buffer.key.clone(), buffer_index)
            .is_some()
        {
            // Two classes with one definition name (two anonymous class expressions share the
            // empty key): the buffer index cannot be chosen by name, so the walker refuses
            // `defineclasswithbuffer` for that name.
            tables.ambiguous.insert(buffer.key.clone());
        }
        report.class_buffer_names.push(buffer.name.clone());
        class_buffers += 1;
    }

    // --- `CreateFieldTypeBuffer` -----------------------------------------------------------
    //
    // `FieldType` (`ir/base/classDefinition.h:36-47`): one bit per literal type a sendable field
    // may hold, OR-ed together for a union.
    const FIELD_NUMBER: u16 = 1 << 0;
    const FIELD_STRING: u16 = 1 << 1;
    const FIELD_BOOLEAN: u16 = 1 << 2;
    const FIELD_TYPE_REF: u16 = 1 << 3;
    const FIELD_BIGINT: u16 = 1 << 4;
    const FIELD_GENERIC: u16 = 1 << 5;
    const FIELD_NULL: u16 = 1 << 6;
    const FIELD_UNDEFINED: u16 = 1 << 7;

    /// The module-level `enum` names of a file: `AddFieldTypeForTypeReference` gives an enum-typed
    /// field `STRING | NUMBER` (`ir/base/classDefinition.cpp:583-586`).
    fn module_enumerations(file: &aim::AimFile) -> std::collections::BTreeSet<&str> {
        fn declare<'a>(
            declaration: &'a aim::Declaration,
            out: &mut std::collections::BTreeSet<&'a str>,
        ) {
            if let aim::Declaration::Enum(declaration) = declaration {
                out.insert(declaration.name.as_str());
            }
        }
        let mut out = std::collections::BTreeSet::new();
        for statement in &file.statements {
            match statement {
                aim::Statement::Declaration(declaration) => declare(declaration, &mut out),
                aim::Statement::ModuleDeclaration(module) => match module {
                    aim::ModuleDeclaration::ExportNamed(export) => {
                        if let Some(declaration) = &export.declaration {
                            declare(declaration, &mut out);
                        }
                    }
                    // `export default class` declares no enumerable name.
                    aim::ModuleDeclaration::ExportDefault(_) => {}
                    _ => {}
                },
                _ => {}
            }
        }
        out
    }

    /// `ClassDefinition::CreateFieldTypeBuffer` (`ir/base/classDefinition.cpp:633-667`): for every
    /// class **property** in body order one `(name, FieldType)` pair, instance properties first and
    /// the static ones appended after them, then the instance-property count.
    ///
    /// `None` means the source rule does **not** decide:
    ///
    /// * no annotation at all (an empty `field_type_members`) — the producer throws "Field in
    ///   sendable class must have type annotation" (`:647-653`), so such a class never reaches
    ///   the emitter;
    /// * a computed key — `LiteralToPropName` would be applied to the key *expression*
    ///   (`util/helpers.cpp:68-96`) and AIM keeps the key as written, not the expression's value;
    /// * a type form `AddFieldType` treats as `UNREACHABLE` (`:546-550`): arrays, tuples, object,
    ///   function and literal types;
    /// * a key AIM does not spell as a plain name (a string or number literal key: the producer
    ///   takes the literal's *content*, `util/helpers.cpp:74-88`).
    ///
    /// The caller records the refusal and leaves that class's buffer exactly as it was.
    fn field_type_buffer(
        class: &aim::ClassDeclaration,
        module_bindings: &[ModuleBindingInfo],
        regular_imports: &std::collections::BTreeSet<String>,
        enumerations: &std::collections::BTreeSet<&str>,
    ) -> Option<Vec<LiteralValue>> {
        let mut instance: Vec<LiteralValue> = Vec::new();
        let mut statics: Vec<LiteralValue> = Vec::new();
        let mut instance_count = 0u32;
        for member in &class.members {
            let aim::ClassElement::Property(property) = member else {
                continue;
            };
            if property.computed || !is_plain_name(&property.key) {
                return None;
            }
            let buffer = if property.is_static {
                &mut statics
            } else {
                instance_count += 1;
                &mut instance
            };
            buffer.push(LiteralValue::Str(property.key.clone()));
            // The `AddFieldType` operands, projected off the type structure by the producer
            // (`aim::types::field_type_members_from_text`, S9-0): this walk no longer splits the
            // annotation's spelling.
            let bits = field_type_bits(
                &property.field_type_members,
                module_bindings,
                regular_imports,
                enumerations,
            )?;
            // `NumberLiteral(static_cast<uint8_t>(fieldType))`: the mask is written as one byte.
            buffer.push(LiteralValue::Integer(u32::from(bits)));
        }
        instance.extend(statics);
        instance.push(LiteralValue::Integer(instance_count));
        Some(instance)
    }

    /// `true` for a key AIM spells as an identifier: `CreateFieldTypeBuffer` writes the property
    /// name, and an identifier key's spelling is its name.
    fn is_plain_name(key: &str) -> bool {
        let mut chars = key.chars();
        match chars.next() {
            Some(first) if first == '_' || first == '$' || first.is_alphabetic() => {}
            _ => return false,
        }
        chars.all(|c| c == '_' || c == '$' || c.is_alphanumeric())
    }

    /// `ClassDefinition::AddFieldType` (`ir/base/classDefinition.cpp:516-552`): a union ORs its
    /// members one by one; every other form is one keyword or one type reference.
    ///
    /// `members` is the `AddFieldType` operand sequence the producer projects off the type
    /// structure (`aim::FieldTypeMember`, S9-0), in source order. An empty sequence is "no
    /// annotation"; `Unsupported` is a spelling the type-reference arm refuses.
    fn field_type_bits(
        members: &[aim::FieldTypeMember],
        module_bindings: &[ModuleBindingInfo],
        regular_imports: &std::collections::BTreeSet<String>,
        enumerations: &std::collections::BTreeSet<&str>,
    ) -> Option<u16> {
        if members.is_empty() {
            return None;
        }
        let mut bits = 0u16;
        for member in members {
            bits |= single_field_type(member, module_bindings, regular_imports, enumerations)?;
        }
        Some(bits)
    }

    /// One `AddFieldType` operand (`ir/base/classDefinition.cpp:518-552`): the keyword arm, or the
    /// type-reference arm (`:554-591`).
    fn single_field_type(
        member: &aim::FieldTypeMember,
        module_bindings: &[ModuleBindingInfo],
        regular_imports: &std::collections::BTreeSet<String>,
        enumerations: &std::collections::BTreeSet<&str>,
    ) -> Option<u16> {
        let name = match member {
            aim::FieldTypeMember::Keyword(keyword) => {
                return Some(match keyword {
                    aim::FieldKeyword::Number => FIELD_NUMBER,
                    aim::FieldKeyword::String => FIELD_STRING,
                    aim::FieldKeyword::Boolean => FIELD_BOOLEAN,
                    aim::FieldKeyword::BigInt => FIELD_BIGINT,
                    aim::FieldKeyword::Null => FIELD_NULL,
                    aim::FieldKeyword::Undefined => FIELD_UNDEFINED,
                });
            }
            // `AddFieldTypeForTypeReference` (`:554-591`), in its own order: a qualified name is
            // not an identifier, so it is `GENERIC` (`:554-560`).
            aim::FieldTypeMember::Reference {
                qualified: true, ..
            } => return Some(FIELD_GENERIC),
            aim::FieldTypeMember::Reference {
                qualified: false,
                name,
            } => name.as_str(),
            aim::FieldTypeMember::Unsupported => return None,
        };
        // "identify import type": a regular import entry is `GENERIC` (`:563-575`).
        if regular_imports.contains(name) {
            return Some(FIELD_GENERIC);
        }
        // a type parameter or a module variable is `GENERIC` (`:577-580`).
        if module_bindings
            .iter()
            .any(|binding| binding.name == name && binding.module_variable)
        {
            return Some(FIELD_GENERIC);
        }
        // a `ts enum` declaration is `STRING | NUMBER` (`:582-586`).
        if enumerations.contains(name) {
            return Some(FIELD_STRING | FIELD_NUMBER);
        }
        // everything else is a `sendable class`/`sendable function` type: `TS_TYPE_REF` (`:588`).
        Some(FIELD_TYPE_REF)
    }

    // `func_main_0` compiles last, and its own entry env is allocated after its body, so its
    // buffer is the last literal this record creates (`compiler/core/function.cpp:298-310`).
    let mut class_env_literals: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let class_buffer_marks: std::cell::RefCell<Vec<(String, usize)>> =
        std::cell::RefCell::new(Vec::new());
    if let Some(position) = module_entry {
        built[position] = Some(compile_source(
            &sources[position],
            &filed_names[position],
            &file.statements,
            &mut RecordTargets {
                program,
                literals: &mut class.literals,
                tables: &tables,
                globals: &globals,
                class_env_literals: Some(&mut class_env_literals),
                class_buffer_marks: Some(&class_buffer_marks),
            },
            &mut report,
        ));
        // `ClassDefinition::Compile` allocates the class buffers while the class statement
        // compiles (`CreateClassPublicBuffer`, `ir/base/classDefinition.cpp:402`), i.e. after
        // the literals of the statements before it. The pre-pass that computes the buffers
        // filed them ahead of every module-body literal; each mark recorded by `class_buffer`
        // is the number of literals appended at that statement, so the buffers are moved back
        // there: the class env first (`VariableEnvScope`, `:384-385`), then the field-type
        // buffer, then the public buffer.
        let class_buffer_marks = class_buffer_marks.into_inner();
        let recorded_removed = class_buffer_marks
            .iter()
            .map(|(class, _)| 1 + usize::from(tables.class_field_type_buffers.contains_key(class)))
            .sum::<usize>();
        let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
        for (class, position) in class_buffer_marks {
            let Some(&public) = tables.class_buffers.get(&class) else {
                continue;
            };
            let mut group = Vec::new();
            if let Some(&field_type) = tables.class_field_type_buffers.get(&class) {
                group.push(field_type);
            }
            group.push(public);
            let env = usize::from(class_env_literals.contains_key(&class));
            groups.push((position - recorded_removed + env, group));
        }
        let removed: std::collections::HashSet<usize> = groups
            .iter()
            .flat_map(|(_, group)| group.iter().copied())
            .collect();
        class.literals.retain(|index| !removed.contains(index));
        groups.sort_by_key(|(position, _)| *position);
        let mut inserted = 0usize;
        for (position, group) in groups {
            let at = (position + inserted).min(class.literals.len());
            for (offset, literal) in group.iter().enumerate() {
                class.literals.insert(at + offset, *literal);
            }
            inserted += group.len();
        }
    }
    for (position, method) in built.iter_mut().enumerate() {
        let Some(method) = method else {
            continue;
        };
        // Only a function the producer compiled has a `FunctionEmitter`, and only that emitter
        // runs `GenVariablesDebugInfo`; a declaration with no body has neither.
        if method.code.is_some() {
            method.local_variable_debug = local_variable_debug(file, &sources[position]);
        }
        // `MakeFunctionItems` adds `ACC_STATIC` (`assembly-emitter.cpp:1058-1061`) and
        // `CreateMethodItem` packs the kind (`:1015`, `file_items.h:762-766/806`):
        // `|16-bit header|8-bit kind|8-bit flag|`. The producer sets no `ACC_PUBLIC` here.
        method.access_flags = ACC_STATIC | ((sources[position].function_kind as u32) << 8);
        // `PandaGen::GetExpectedPropertyCount` (`compiler/core/pandagen.cpp:117-138`): the
        // constructor's class count was set at the flatten site; a class method is zero
        // (`IsMethod` branch); any other function with a body counts its own top-level
        // `this.<key>` stores (`ScriptFunction::CalculateFunctionExpectedPropertyCount`).
        let mut expected = sources[position].expected_property_count;
        if expected == 0 && sources[position].class.is_none() {
            if let Some(body) = sources[position].body {
                expected = function_expected_property_count(body);
            }
        }
        method.expected_property_count = expected;
        if let Some(index) = group_of[position] {
            method.string_refs = groups[index].clone();
        }
    }
    for method in built {
        class.push_method(method.expect("every flattened source is compiled"));
    }
    // The body-generation gap, measured rather than papered over. A body's AIM walk records the
    // string-id names its source names; the generated stream carries one operand per `STRING_ID`
    // instruction it emits (`AddBytecodeIndexDependencies`, `assembler/assembly-emitter.cpp:540-592`).
    // A name in the walk and not in the stream is a `STRING_ID` this batch did not generate: it
    // is counted here, never placed by a fallback order.
    let mut gap_bodies = 0usize;
    let mut gap_names = 0usize;
    for method in &class.methods {
        let Some(code) = &method.code else {
            continue;
        };
        let mut covered: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for patch in &code.id_patches {
            if let super::id_table::IdRef::Text(text) = &patch.reference {
                covered.insert(text.as_str());
            }
        }
        let missing = method
            .string_refs
            .iter()
            .filter(|name| !covered.contains(name.as_str()))
            .count();
        if missing > 0 {
            gap_bodies += 1;
            gap_names += missing;
        }
    }
    report.string_gap_bodies = gap_bodies;
    report.string_gap_names = gap_names;
    // The `METHOD_ID` dependencies of this record's program. A method is named by an operand
    // exactly twice in the producer: `defineclasswithbuffer` names each class's constructor
    // (`ir/base/classDefinition.cpp:401-402`), and `definefunc` names every function expression
    // in the body that declares it (`compiler/core/pandagen.cpp:1516`). A class-buffer member
    // is a `METHOD` literal **value** -- array content, not an operand
    // (`ir/base/classDefinition.cpp:194`) -- so it is excluded, and `func_main_0` is the entry
    // point that no instruction names.
    let mut member_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for index in &class.literals {
        if let Some(literal) = program.literals.get(*index) {
            member_names.extend(literal.methods());
        }
    }
    for method in &class.methods {
        if method.name == MODULE_ENTRY || member_names.contains(&method.name) {
            continue;
        }
        // The record half of the key is the class descriptor the method item is filed under
        // (`<record>.<name>`, `assembler/assembly-emitter.cpp:1039`), not the record path.
        program
            .referenced_methods
            .insert((class.name.clone(), method.name.clone()));
    }
    // The class buffers this record emitted, not `literals.len() - 2`: an object or array
    // literal inside a body appends to the same sequence (`AddLiteralBuffer`), so the length
    // difference stopped meaning "class buffers" the moment bodies could emit literals.
    report.class_buffers = class_buffers;
    report.class_buffer_orphans = orphans;
    report.literal_arrays = program.literals.len();
    report.classes = 1;
    program.push_class(class);
    Ok(report)
}

/// Compile one flattened source into its method item, in the producer's order.
///
/// The sink appends the function-entry scope-info buffer to the record's literal list, so the
/// **call order** of this function is the record's `NewLiteralIndex()` sequence; the method item
/// it returns is filed afterwards, in source order.
fn compile_source(
    source: &FlatMethod<'_>,
    filed: &str,
    statements: &[aim::Statement],
    record: &mut RecordTargets<'_>,
    report: &mut LowerReport,
) -> SkeletonMethod {
    let mut sink = RecordScopeInfo {
        program: record.program,
        literals: record.literals,
        tables: record.tables,
        globals: record.globals,
        pending_class_env: std::cell::RefCell::new(None),
        class_env_literals: record.class_env_literals.take(),
        class_buffer_marks: record.class_buffer_marks.take(),
    };
    if let Some(static_init) = &source.static_init {
        return body::static_initializer_body(filed, &static_init.items, report, Some(&mut sink));
    }
    if let Some(implicit) = &source.implicit_ctor {
        return body::implicit_constructor_body(
            filed,
            implicit.derived,
            &implicit.fields,
            report,
            Some(&mut sink),
        );
    }
    match source.degraded {
        // `func_main_0` is the module scope, so its env decision comes from the file's
        // statement list even though its body stays a placeholder.
        Some("module-entry") => body::module_entry_body(
            filed,
            statements,
            source.header.params,
            report,
            Some(&mut sink),
        ),
        // A hoisted closure is a method item of its own with its own function scope, so its
        // body is generated from its own statement list (or its single arrow-body expression)
        // and keeps the entry env of that scope when it refuses.
        // The enum's own function body: one member assignment each, generated from the
        // declaration itself because AIM carries no statement list for it
        // (`Transformer::CreateCallExpressionForTsEnum`,
        // `parser/transformer/transformer.cpp:2125-2180`).
        Some("enum") => {
            let enumeration = source
                .enumeration
                .expect("an enum source carries its declaration");
            body::enum_body(filed, enumeration, report, Some(&mut sink))
        }
        Some("closure") => {
            let (block, expression, has_this) = match &source.closure {
                Some(closure) => (closure.body, closure.expression, closure.has_this),
                None => (None, None, true),
            };
            body::closure_body_at(
                filed,
                &source.header,
                body::ClosureSource {
                    block,
                    expression,
                    has_this,
                },
                &source.enclosing,
                &source.enclosing_classes,
                source.closure_span,
                report,
                Some(&mut sink),
            )
        }
        // A namespace's IIFE body: the transformer's synthesized statement list, generated
        // from the declaration itself (`VisitTsModuleDeclaration`,
        // `parser/transformer/transformer.cpp:2052-2066`).
        Some("namespace") => {
            let namespace = source
                .namespace
                .expect("a namespace source carries its declaration");
            body::namespace_body(filed, namespace, report, Some(&mut sink))
        }
        Some(reason) => {
            // The entry env is a frame property: `Function::Compile` creates it whatever the
            // body compiles to (`compiler/core/function.cpp:298-310`).
            let statements = match &source.closure {
                Some(closure) => closure.body.map(|block| &block.statements[..]),
                None => source.body.map(|block| &block.statements[..]),
            };
            let expression = source
                .closure
                .as_ref()
                .and_then(|closure| closure.expression);
            let has_this = match &source.closure {
                Some(closure) => closure.has_this,
                None => true,
            };
            body::degraded_body_with_env(
                filed,
                reason,
                &source.header,
                body::DegradedBodySource {
                    statements,
                    expression,
                    has_this,
                },
                report,
                Some(&mut sink),
            )
        }
        None => {
            let method = SkeletonMethod::new(filed, ACC_PUBLIC | ACC_STATIC);
            match source.body {
                // A class member's body resolves an outer name through its class's scope too
                // (`ClassScope` is the parent `VariableScope` of the method's own scope,
                // `binder/scope.cpp:110-132`).
                Some(block) => {
                    let (code, outcome) = body::method_body_in_class(
                        block,
                        source.header.clone(),
                        source.class,
                        report,
                        Some(&mut sink),
                    );
                    method.with_code(code).with_outcome(outcome)
                }
                None => method,
            }
        }
    }
}

/// `pkgName@<module>`: the module is the first segment of the record name.
fn pkg_name_field(record: &str) -> String {
    let module = record.split('/').next().unwrap_or(record);
    format!("pkgName@{module}")
}

fn count(report: &mut LowerReport, kind: &'static str) {
    *report.skipped.entry(kind).or_default() += 1;
}

// ---------------------------------------------------------------------------
// moduleRecordIdx
// ---------------------------------------------------------------------------

/// The module record: requests, regular and namespace imports, then local, indirect and star
/// exports, in the emitter's order.
///
/// The grammar and the byte widths are measured; see [`super::literal`]. Two rules decide
/// whether an offset here matches a real product:
///
/// * a **relative** specifier becomes `@normalized:N&&&<module>/<rooted path>&`, resolved
///   against this file's own directory;
/// * an `@ohos.*` specifier becomes `@ohos:*` (the product rewrites the first dot to a colon).
///
/// * the **order** of the indirect export vector is the order in which
///   `CheckImplicitIndirectExport` moves an entry out of the local table
///   (`parser/module/sourceTextModuleRecord.cpp:97-200`), not the order the statements were
///   written in on their own.
///
/// Everything else is copied as the source spells it, which is what makes `@kit.*` requests
/// differ: the product resolves those through the SDK's kit index, which AIM does not carry.
fn module_record(file: &aim::AimFile, record: &str, report: &mut LowerReport) -> ModuleRecord {
    let mut module = ModuleRecord::default();
    let mut requests: Vec<String> = Vec::new();
    // `regularImportEntries_` and `localExportEntries_` are the containers the record keys on
    // the local name (`parser/module/sourceTextModuleRecord.cpp:50-58`, `:97-118`). They are
    // kept beside the emitted tables because `CheckImplicitIndirectExport` reads them while
    // the statements are still being walked: an export of a name that is a regular import is
    // no local export at all, and it enters the indirect vector **at the moment** the later
    // statement of the pair is reached (`:159-200`, `ConvertLocalExportToIndirect`
    // `:202-215`). The indirect table is a vector the emitter writes in insertion order
    // (`compiler/core/emitter/moduleRecordEmitter.cpp:113-131`), so the conversion can never
    // be a post-pass that appends at the end.
    let mut imported: std::collections::HashMap<String, (String, u16)> =
        std::collections::HashMap::new();
    let mut local_exports: Vec<(String, String)> = Vec::new();
    // `HasDuplicateExport` (`:137-157`): an export name already named by the local or the
    // indirect table is dropped from both.
    let mut export_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for statement in &file.statements {
        let aim::Statement::ModuleDeclaration(declaration) = statement else {
            continue;
        };
        match declaration {
            aim::ModuleDeclaration::Import(import) => {
                // A statement the source wrote `import type` binds nothing at run time, and so
                // does one whose bindings the final code never reads in a value position (P6,
                // `aim::pass::imports`): the reference builds both as a `TypeAliasDecl` clause
                // (`parser/statementParser.cpp:2945-2954`) and a type alias never takes a module
                // record entry (`parser/module/sourceTextModuleRecord.cpp:175-201`). The printed
                // text used to say this by splitting the statement in two
                // (`D11-DESIGN.md` §3.3 P6); the node says it now.
                if import.is_type_only || !import.runtime_referenced {
                    count(report, "type-only-import");
                    continue;
                }
                let index = request_index(&import.source, record, &mut requests);
                for specifier in &import.specifiers {
                    // Per binding, from the same rule: one the program never reads is a type
                    // alias, so it takes no `regular` entry and no index (`:175-201`).
                    if !specifier.value_used() {
                        count(report, "type-only-binding");
                        continue;
                    }
                    let (local, imported_name) = match specifier {
                        aim::ImportSpecifier::Named {
                            imported, local, ..
                        } => (local.clone(), imported.clone()),
                        aim::ImportSpecifier::Default { local, .. } => {
                            (local.clone(), String::from("default"))
                        }
                        // `AddStarImportEntry` (`:60-70`): a namespace import has its own table
                        // and takes no part in the implicit indirect conversion.
                        aim::ImportSpecifier::Namespace { local, .. } => {
                            module.namespace.push((local.clone(), index));
                            continue;
                        }
                    };
                    module
                        .regular
                        .push((local.clone(), imported_name.clone(), index));
                    // `AddImportEntry` (`:50-58`): the map entry is inserted and then every
                    // pending local export of the same name is converted.
                    imported
                        .entry(local.clone())
                        .or_insert((imported_name.clone(), index));
                    convert_local_exports(
                        &mut local_exports,
                        &mut module.indirect_exports,
                        &local,
                        &imported_name,
                        index,
                    );
                }
                if import.specifiers.is_empty() {
                    count(report, "side-effect-import");
                }
            }
            aim::ModuleDeclaration::ExportAll(export) => {
                let index = request_index(&export.source, record, &mut requests);
                module.star_exports.push(index);
            }
            aim::ModuleDeclaration::ExportNamed(export) => {
                if let Some(declaration) = &export.declaration {
                    for name in declared_names(declaration, report) {
                        add_local_export(
                            &mut local_exports,
                            &mut module.indirect_exports,
                            &mut export_names,
                            &imported,
                            &name,
                            &name,
                        );
                    }
                }
                match &export.source {
                    Some(source) => {
                        // `AddIndirectExportEntry` (`:120-135`): a duplicate export name is
                        // dropped, and the vector keeps the source order.
                        let index = request_index(source, record, &mut requests);
                        for (local, exported) in &export.specifiers {
                            if export_names.insert(exported.clone()) {
                                module.indirect_exports.push((
                                    exported.clone(),
                                    local.clone(),
                                    index,
                                ));
                            }
                        }
                    }
                    None => {
                        for (local, exported) in &export.specifiers {
                            add_local_export(
                                &mut local_exports,
                                &mut module.indirect_exports,
                                &mut export_names,
                                &imported,
                                local,
                                exported,
                            );
                        }
                    }
                }
            }
            aim::ModuleDeclaration::ExportDefault(export) => {
                let local = match &export.declaration {
                    aim::ExportDefaultDeclarationKind::Class(class) => class.name.clone(),
                    aim::ExportDefaultDeclarationKind::Function(function) => function.name.clone(),
                    aim::ExportDefaultDeclarationKind::Expression(_) => {
                        // An anonymous default export still needs a local name for the export
                        // table; the product writes the marker `*default*`.
                        count(report, "export-default-expression");
                        String::from("*default*")
                    }
                };
                add_local_export(
                    &mut local_exports,
                    &mut module.indirect_exports,
                    &mut export_names,
                    &imported,
                    &local,
                    "default",
                );
            }
            aim::ModuleDeclaration::TsExportAssignment(assignment) => {
                // `export = X` is an `ExportDefaultDeclaration` with `IsExportEquals()`
                // (`ir/module/exportDefaultDeclaration.cpp:31`), and its `Compile` stores the
                // expression's value into the `*default*` module variable (`:48-64`).
                let _ = assignment;
                add_local_export(
                    &mut local_exports,
                    &mut module.indirect_exports,
                    &mut export_names,
                    &imported,
                    "*default*",
                    "default",
                );
            }
            aim::ModuleDeclaration::TsNamespaceExport(_) => count(report, "ts-namespace-export"),
        }
    }
    module.local_exports = local_exports;
    // The emitter walks maps keyed on the local name, so both tables come out sorted
    // (`module_emitter`: `GenRegularImportEntries` `:40-61`, `GenLocalExportEntries`
    // `:82-113`); a stable sort keeps a `std::multimap`'s equal-key insertion order.
    module.regular.sort_by(|a, b| a.0.cmp(&b.0));
    module.local_exports.sort_by(|a, b| a.0.cmp(&b.0));
    module.requests = requests;
    module
}

/// `SourceTextModuleRecord::AddLocalExportEntry` (`parser/module/sourceTextModuleRecord.cpp:97-118`):
/// an export whose local name is a regular import is converted to an indirect export on the
/// spot, otherwise it joins the local table unless its export name is already taken.
fn add_local_export(
    local_exports: &mut Vec<(String, String)>,
    indirect_exports: &mut Vec<(String, String, u16)>,
    export_names: &mut std::collections::HashSet<String>,
    imported: &std::collections::HashMap<String, (String, u16)>,
    local: &str,
    exported: &str,
) {
    if let Some((imported_name, index)) = imported.get(local) {
        // `ConvertLocalExportToIndirect` + `AddIndirectExportEntry` (`:184-200`).
        if export_names.insert(exported.to_string()) {
            indirect_exports.push((exported.to_string(), imported_name.clone(), *index));
        }
        return;
    }
    if export_names.insert(exported.to_string()) {
        local_exports.push((local.to_string(), exported.to_string()));
    }
}

/// `SourceTextModuleRecord::CheckImplicitIndirectExport`'s import arm
/// (`parser/module/sourceTextModuleRecord.cpp:159-183`): every pending local export of a name
/// a later import binds becomes an indirect export of the imported name. The upstream call
/// pushes straight into the vector (no duplicate check), in the order the local map holds the
/// equal keys.
fn convert_local_exports(
    local_exports: &mut Vec<(String, String)>,
    indirect_exports: &mut Vec<(String, String, u16)>,
    local: &str,
    imported_name: &str,
    index: u16,
) {
    let mut kept: Vec<(String, String)> = Vec::with_capacity(local_exports.len());
    for (entry_local, exported) in local_exports.drain(..) {
        if entry_local == local {
            indirect_exports.push((exported, imported_name.to_string(), index));
        } else {
            kept.push((entry_local, exported));
        }
    }
    *local_exports = kept;
}

/// `Program::IsShared()` (`parser/parserImpl.cpp:125`, `:177-184`): the driver's filesInfo
/// column, or — for a transformed source the loader did not mark — a top-level expression
/// statement the parser reads with `Helpers::IsUseShared` (`util/helpers.cpp:916-927`: an
/// expression statement whose expression is the string literal `use shared`). The gauge feeds
/// the module through AIM and carries no filesInfo column, so the statement scan is the rule;
/// oxc also lifts a leading directive out of the statement list, hence both are read.
/// `AddSharedModuleRecord` writes the answer as the record's `isSharedModule` field
/// (`compiler/core/emitter/emitter.cpp:1131-1147`).
fn is_shared_module(file: &aim::AimFile) -> bool {
    const USE_SHARED: &str = "use shared";
    if file
        .directives
        .iter()
        .any(|directive| directive == USE_SHARED)
    {
        return true;
    }
    file.statements.iter().any(|statement| {
        let aim::Statement::Expression(statement) = statement else {
            return false;
        };
        matches!(
            &statement.expression,
            aim::Expression::String(literal) if literal.value == USE_SHARED
        )
    })
}

/// The binding names a declaration introduces, for the local-export table.
fn declared_names(declaration: &aim::Declaration, report: &mut LowerReport) -> Vec<String> {
    match declaration {
        aim::Declaration::Class(class) => vec![class.name.clone()],
        aim::Declaration::Function(function) => vec![function.name.clone()],
        aim::Declaration::Variable(variable) => variable
            .declarations
            .iter()
            .flat_map(|declarator| binding_names(&declarator.binding))
            .collect(),
        // An `export enum` is a **value** binding: the transformer wraps it in a variable
        // declaration whose initializer builds the enum object
        // (`CreateVariableDeclarationForTSEnumOrTSModule`, `parser/transformer/transformer.cpp:2113-2117`),
        // so the module record carries it in `local_exports` like an exported `let`
        // (`module_bindings` already files it as an assignable `ModuleVariable`). Only
        // `export interface` / `export type` introduce no value binding.
        aim::Declaration::Enum(declaration) => vec![declaration.name.clone()],
        _ => {
            count(report, "type-only-export");
            Vec::new()
        }
    }
}

/// Every identifier a binding pattern introduces, in source order.
fn binding_names(pattern: &aim::BindingPattern) -> Vec<String> {
    match pattern {
        aim::BindingPattern::Identifier(name) => vec![name.clone()],
        aim::BindingPattern::Assignment(assignment) => binding_names(&assignment.left),
        aim::BindingPattern::Object(object) => object
            .properties
            .iter()
            .flat_map(|(_, pattern)| binding_names(pattern))
            .collect(),
        aim::BindingPattern::Array(array) => array
            .elements
            .iter()
            .flatten()
            .flat_map(binding_names)
            .collect(),
        aim::BindingPattern::Member(_) => Vec::new(),
    }
}

fn request_index(specifier: &str, record: &str, requests: &mut Vec<String>) -> u16 {
    let name = request_name(specifier, record);
    if let Some(index) = requests.iter().position(|existing| *existing == name) {
        return index as u16;
    }
    requests.push(name);
    (requests.len() - 1) as u16
}

/// The request string the product stores for a specifier.
fn request_name(specifier: &str, record: &str) -> String {
    if specifier.starts_with("./") || specifier.starts_with("../") || specifier == "." {
        return format!("@normalized:N&&&{}&", resolve_relative(record, specifier));
    }
    if let Some(rest) = specifier.strip_prefix("@ohos.") {
        return format!("@ohos:{rest}");
    }
    String::from(specifier)
}

/// Resolve a relative specifier against the record's own path, dropping `.` and `..`.
fn resolve_relative(record: &str, specifier: &str) -> String {
    let mut segments: Vec<&str> = record.split('/').collect();
    // Drop the file name: the base is the directory the importing file sits in.
    segments.pop();
    for segment in specifier.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/")
}

// ---------------------------------------------------------------------------
// flattened methods
// ---------------------------------------------------------------------------

/// Every module-scope function and every class method, as a `<static>` method of the record.
///
/// In the product each of them carries a mangled name (`#~@0>#initialRender`) and one empty
/// body is one `CodeItem`. Mangle needs the class buffer's slot numbers, so this batch keeps
/// the source name and counts the collisions mangle will have to resolve.
/// One flattened method before it becomes a method item.
///
/// The record model needs three things per method: the name it is filed under, the AIM body
/// the instruction generator reads (absent when the source declared the method without a body),
/// and the declared parameter count its frame is built from. Keeping them together is what lets
/// a driver ask "which source shape did this body come from?" without re-walking the tree.
#[derive(Clone)]
/// The implicit constructor the parser synthesises for a class that declares none
/// (`ParserImpl::CreateImplicitMethod`, `parser/parserImpl.cpp:3182-3250`), together with the
/// field initialisers `Transformer::VisitInstanceProperty`
/// (`parser/transformer/transformer.cpp:670-735`) moves into it as `this.<key> = <value>`
/// statements.
pub(crate) struct ImplicitConstructor<'a> {
    /// `ClassDefinition::Super() != nullptr`.
    pub(crate) derived: bool,
    /// `(key, value)` of every instance field the transformer turns into a statement, in
    /// declaration order. Empty when the class initialises no instance field.
    pub(crate) fields: Vec<(&'a str, &'a aim::Expression)>,
}

pub(crate) struct FlatMethod<'a> {
    /// The source name, kept for the diagnostics and for the reference pairing.
    pub(crate) name: String,
    /// The name the method is **filed** under: `#~@0>#initialRender`, `#*#helper`, ….
    ///
    /// Empty when [`super::mangle`] and this walk disagreed about how many methods the file
    /// has; the driver then falls back to [`FlatMethod::name`] rather than guessing.
    pub(crate) mangled: String,
    pub(crate) body: Option<&'a aim::Block>,
    /// The frame the body needs, including whether the header rules the body out.
    pub(crate) header: body::Header,
    /// The product has this method, but AIM carries only the render frame (`build`) or
    /// nothing at all (`func_main_0`), not the statement list the producer compiled it from.
    pub(crate) synthesised: bool,
    /// The reason body generation is skipped, when it is: the key the degraded count is
    /// filed under.
    pub(crate) degraded: Option<&'static str>,
    /// The statement list of `func_main_0`: the file's top level, which is the module scope's
    /// body. `Some` only for the module entry.
    pub(crate) module_statements: Option<&'a [aim::Statement]>,
    /// What a closure's body is, kept even though the body itself degrades: the entry env is a
    /// frame property and does not depend on the body being generated
    /// (`compiler/core/function.cpp:298-310`). `Some` only for hoisted closures.
    pub(crate) closure: Option<ClosureBody<'a>>,
    /// The address of the closure's AIM node, which is the key a generated parent body uses to
    /// find the method item its `definefunc` names.
    pub(crate) closure_node: Option<usize>,
    /// The address of the AIM node a module-level function declaration is: the key the module
    /// entry's hoisted `definefunc` uses to find its method item
    /// (`Hoisting::HoistFunction`, `compiler/base/hoisting.cpp:69-90`).
    pub(crate) declaration_node: Option<usize>,
    /// The address of the AIM node a **class member** method is: the key a generated class
    /// declaration uses to name the member's `definemethod`
    /// (`CompileMissingProperties`, `ir/base/classDefinition.cpp:271-321`).
    pub(crate) member_node: Option<usize>,
    /// `Some(..)` when this method is a class's synthesised constructor: the parser's frame
    /// and the field statements the transformer moved into it.
    pub(crate) implicit_ctor: Option<ImplicitConstructor<'a>>,
    /// `Some(..)` when this method is a class's static initializer: the class it belongs to
    /// and the static properties `Compiler::CompileClassInitializer` installs
    /// (`compiler/core/function.cpp:167-213`).
    pub(crate) static_init: Option<mangle::StaticInitializer<'a>>,
    /// `Some(..)` when this method is the function an `enum` declaration is wrapped in: the
    /// members its body installs, in declaration order
    /// (`parser/transformer/transformer.cpp:2125-2180`).
    pub(crate) enumeration: Option<&'a aim::EnumDeclaration>,
    /// The functions this closure body is nested in, outermost first, for the capture chain
    /// `Scope::Find` walks (`binder/scope.cpp:94-146`). Empty for every non-closure method.
    pub(crate) enclosing: Vec<body::EnclosingFrame<'a>>,
    /// The class each [`FlatMethod::enclosing`] frame is a member of, when it is one: the class
    /// scope is a `VariableScope`, so its env adds a level to every outer load
    /// (`binder/scope.cpp:110-132`).
    pub(crate) enclosing_classes: Vec<Option<&'a aim::ClassDeclaration>>,
    /// The class this method item is a member of (a constructor, a method, the static
    /// initializer): the class scope sits directly outside this frame's function scope.
    pub(crate) class: Option<&'a aim::ClassDeclaration>,
    /// A hoisted closure's own start position: the source anchor `frame::slot_named` uses to
    /// pick between two same-named slots (`binder/variable.cpp:42-46`).
    pub(crate) closure_span: Option<u32>,
    /// `Some(..)` when this method is a `namespace` declaration's IIFE: the transformer wraps
    /// the namespace body in a function expression (`VisitTsModuleDeclaration`,
    /// `parser/transformer/transformer.cpp:2052-2066`), so the body is generated from the
    /// declaration, not from an AIM statement list.
    pub(crate) namespace: Option<&'a aim::NamespaceDeclaration>,
    /// The AIM node a **namespace member** function declaration is: the key the IIFE body's
    /// hoisted `definefunc` names its method item by.
    pub(crate) namespace_member_node: Option<usize>,
    /// `FunctionKind` (`libpandafile/file_items.h:74-84`), packed into `access_flags`
    /// at filing time the way `BaseMethodItem::SetFunctionKind` does (`:762-766`).
    pub(crate) function_kind: u8,
    /// `func.GetExpectedPropertyCount()` (`compiler/core/pandagen.cpp:117-138`): a constructor
    /// carries its class's expected property count (`ClassDefinition::CalculateClassExpectedPropertyCount`,
    /// `ir/base/classDefinition.cpp:720-741`), another non-method function its own
    /// `this.<key> = …` count (`ScriptFunction::CalculateFunctionExpectedPropertyCount`,
    /// `ir/base/scriptFunction.cpp:145-164`), a class method zero. Set at the flatten site that
    /// knows the class; filed into the method item's annotation carrier.
    pub(crate) expected_property_count: u32,
}

/// `FunctionKind` (`runtime_core/libpandafile/file_items.h:74-84`).
const KIND_NONE: u8 = 0x0;
const KIND_FUNCTION: u8 = 0x1;
const KIND_NC_FUNCTION: u8 = 0x2;
const KIND_GENERATOR_FUNCTION: u8 = 0x3;
const KIND_ASYNC_FUNCTION: u8 = 0x4;
const KIND_ASYNC_GENERATOR_FUNCTION: u8 = 0x5;
const KIND_ASYNC_NC_FUNCTION: u8 = 0x6;
const KIND_CONCURRENT_FUNCTION: u8 = 0x7;
const KIND_SENDABLE_FUNCTION: u8 = 1 << 3;

/// `GetMethodKind` (`compiler/core/pandagen.cpp:38-50`).
fn kind_method(is_async: bool, is_generator: bool) -> u8 {
    if is_async {
        if is_generator {
            KIND_ASYNC_GENERATOR_FUNCTION
        } else {
            KIND_ASYNC_FUNCTION
        }
    } else if is_generator {
        KIND_GENERATOR_FUNCTION
    } else {
        KIND_NONE
    }
}

/// `ClassDefinition::CalculateClassExpectedPropertyCount`
/// (`ir/base/classDefinition.cpp:720-741`): the distinct non-static property keys plus the
/// constructor body's top-level `this.<key> = …` assignments. A `#`-private property increments
/// unconditionally (`ProcessClassProperty`, `:743-755`); a computed key the model cannot spell
/// as an identifier/string/number is not counted (`ProcessPropertyKey`, `:782-800`).
fn class_expected_property_count(class: &aim::ClassDeclaration) -> u32 {
    let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut private = 0u32;
    for member in &class.members {
        if let aim::ClassElement::Property(property) = member {
            if property.is_static {
                continue;
            }
            if property.key.starts_with('#') {
                private += 1;
            } else if !property.computed {
                names.insert(property.key.clone());
            }
        }
    }
    for member in &class.members {
        if let aim::ClassElement::Method(method) = member {
            if matches!(method.kind, aim::MethodKind::Constructor) {
                if let Some(body) = &method.body {
                    count_this_properties(&body.statements, &mut names);
                }
            }
        }
    }
    private + names.len() as u32
}

/// The same count for a component class: its declared state fields are the class properties,
/// and its constructor (when the member list carries one) contributes its `this.<key>` stores.
fn component_expected_property_count(component: &aim::Component) -> u32 {
    let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut private = 0u32;
    for field in &component.fields {
        if field.name.starts_with('#') {
            private += 1;
        } else {
            names.insert(field.name.clone());
        }
    }
    for method in &component.methods {
        if matches!(method.kind, aim::MethodKind::Constructor) {
            if let Some(body) = &method.body {
                count_this_properties(&body.statements, &mut names);
            }
        }
    }
    private + names.len() as u32
}

/// `ScriptFunction::CalculateFunctionExpectedPropertyCount`
/// (`ir/base/scriptFunction.cpp:145-164`): a non-method function's own top-level
/// `this.<key> = …` assignments.
fn function_expected_property_count(body: &aim::Block) -> u32 {
    let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    count_this_properties(&body.statements, &mut names);
    names.len() as u32
}

/// `ProcessConstructorBody` / `ExtractThisPropertyFromStatement`
/// (`ir/base/classDefinition.cpp:757-780`, `ir/base/scriptFunction.cpp:166-190`): a top-level
/// expression statement whose expression is an assignment with a `this.<key>` member on the
/// left; the key counts when it is an identifier, a string literal or a number literal
/// (`ProcessPropertyKey`, `ir/base/classDefinition.cpp:782-800`).
fn count_this_properties(
    statements: &[aim::Statement],
    names: &mut std::collections::BTreeSet<String>,
) {
    for statement in statements {
        let aim::Statement::Expression(expr_stmt) = statement else {
            continue;
        };
        let aim::Expression::Assignment(assign) = &expr_stmt.expression else {
            continue;
        };
        let aim::AssignmentTarget::Expression(left) = &assign.left else {
            continue;
        };
        match left.as_ref() {
            aim::Expression::StaticMember(member)
                if matches!(member.object.as_ref(), aim::Expression::This(_)) =>
            {
                names.insert(member.property.clone());
            }
            aim::Expression::ComputedMember(member)
                if matches!(member.object.as_ref(), aim::Expression::This(_)) =>
            {
                match member.expression.as_ref() {
                    aim::Expression::String(lit) => {
                        names.insert(lit.value.clone());
                    }
                    aim::Expression::Numeric(lit) => {
                        names.insert(lit.raw.clone());
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// `PandaGen::SetFunctionKind` (`compiler/core/pandagen.cpp:52-105`), non-method branch.
fn kind_function(
    is_async: bool,
    is_generator: bool,
    is_arrow: bool,
    concurrent: bool,
    sendable: bool,
) -> u8 {
    if concurrent {
        return KIND_CONCURRENT_FUNCTION;
    }
    if is_async {
        if is_generator {
            return KIND_ASYNC_GENERATOR_FUNCTION;
        }
        if is_arrow {
            return KIND_ASYNC_NC_FUNCTION;
        }
        return KIND_ASYNC_FUNCTION | if sendable { KIND_SENDABLE_FUNCTION } else { 0 };
    }
    if is_generator {
        return KIND_GENERATOR_FUNCTION;
    }
    if is_arrow {
        return KIND_NC_FUNCTION;
    }
    KIND_FUNCTION | if sendable { KIND_SENDABLE_FUNCTION } else { 0 }
}

pub(crate) fn flattened_sources<'a>(
    file: &'a aim::AimFile,
    record: &str,
    report: &mut LowerReport,
) -> Vec<FlatMethod<'a>> {
    let mut methods: Vec<FlatMethod<'a>> = Vec::new();
    for statement in &file.statements {
        match statement {
            aim::Statement::Declaration(declaration) => {
                declaration_methods(declaration, &mut methods, report);
            }
            aim::Statement::ModuleDeclaration(module) => match module {
                aim::ModuleDeclaration::ExportNamed(export) => {
                    if let Some(declaration) = &export.declaration {
                        declaration_methods(declaration, &mut methods, report);
                    } else {
                        for _ in &export.specifiers {
                            count(report, "export-binding");
                        }
                    }
                }
                aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                    aim::ExportDefaultDeclarationKind::Class(class) => {
                        class_methods(class, &class.name, &mut methods, report);
                    }
                    aim::ExportDefaultDeclarationKind::Function(function) => {
                        if mangle::function_is_bound(function) {
                            push_source(
                                function.name.clone(),
                                function.body.as_ref(),
                                body::Header::new(
                                    &function.params,
                                    function.is_async,
                                    function.is_generator,
                                ),
                                Some(&function.params),
                                None,
                                &mut Enclosing::default(),
                                kind_function(
                                    function.is_async,
                                    function.is_generator,
                                    false,
                                    function.directives.concurrent,
                                    function.directives.sendable,
                                ),
                                &mut methods,
                                report,
                            );
                        }
                    }
                    aim::ExportDefaultDeclarationKind::Expression(expression) => {
                        count(report, "export-default-expression-method");
                        push_closures_from_expression(expression, &mut methods, report);
                    }
                },
                _ => {}
            },
            _ => push_closures_from_statement(statement, &mut methods, report),
        }
    }
    for component in &file.components {
        for member in &component.methods {
            if member.computed {
                count(report, "computed-method");
                continue;
            }
            let before = methods.len();
            push_source(
                method_name(member),
                member.body.as_ref(),
                method_header(member, None),
                Some(&member.params),
                None,
                &mut Enclosing::default(),
                kind_method(member.is_async, member.is_generator),
                &mut methods,
                report,
            );
            if matches!(member.kind, aim::MethodKind::Constructor) && methods.len() > before {
                methods[before].expected_property_count =
                    component_expected_property_count(component);
            }
        }
        for lifecycle in &component.lifecycle {
            // `LifecycleMember` carries the kind and the body, but no parameter list: the
            // frame's argument count is the protocol's, not AIM's, so the body is degraded.
            push_source(
                String::from(lifecycle_name(lifecycle.kind)),
                lifecycle.body.as_ref(),
                body::Header::unknown_frame("component-lifecycle-frame"),
                // A `LifecycleMember` carries no parameter list, so the frame's slot
                // numbering is unknown: a closure inside it cannot load a name from it.
                None,
                None,
                &mut Enclosing::default(),
                KIND_NONE,
                &mut methods,
                report,
            );
        }
        if component.build.is_some() {
            push_synthesised_source(BUILD_NAME, "component-build", &mut methods, report);
        }
        let has_constructor = component
            .methods
            .iter()
            .any(|method| matches!(method.kind, aim::MethodKind::Constructor));
        let before = methods.len();
        push_implicit_constructor(&component.name, has_constructor, None, &mut methods, report);
        if methods.len() > before {
            methods[before].expected_property_count = component_expected_property_count(component);
        }
    }
    file_method_names(file, record, &mut methods, report);
    push_module_entry(&mut methods, file, report);
    methods
}

/// The parts of a hoisted closure that the entry-env model needs.
///
/// `Function::Compile` runs `InitializeLexEnv` whatever the body compiles to
/// (`compiler/core/function.cpp:298-310`), so the env decision is taken from the closure's own
/// scope: its declared parameters, the statements (or the single expression) its body is, and
/// whether it binds `this` — an arrow inherits the enclosing `this` and binds none
/// (`binder/binder.cpp:426-443`, `BuildScriptFunction`).
#[derive(Clone, Copy)]
pub(crate) struct ClosureBody<'a> {
    pub(crate) params: &'a [aim::Parameter],
    pub(crate) body: Option<&'a aim::Block>,
    pub(crate) expression: Option<&'a aim::Expression>,
    pub(crate) has_this: bool,
}

/// The record's last method: `func_main_0`, the module entry the producer always emits.
///
/// It is not a scope in [`super::mangle`]'s tree -- it *is* the module scope -- so it is not
/// part of the name alignment and keeps its literal name. Its body runs the file's top-level
/// statements, which AIM holds as [`aim::AimFile::statements`] rather than as a block, so it
/// degrades like the other bodies this batch cannot generate.
fn push_module_entry<'a>(
    methods: &mut Vec<FlatMethod<'a>>,
    file: &'a aim::AimFile,
    report: &mut LowerReport,
) {
    methods.push(FlatMethod {
        name: String::from(MODULE_ENTRY),
        mangled: String::from(MODULE_ENTRY),
        body: None,
        header: body::Header::plain(0),
        synthesised: true,
        degraded: Some("module-entry"),
        function_kind: KIND_FUNCTION,
        expected_property_count: 0,
        module_statements: Some(&file.statements),
        closure: None,
        closure_node: None,
        declaration_node: None,
        member_node: None,
        enclosing: Vec::new(),
        enclosing_classes: Vec::new(),
        class: None,
        closure_span: None,
        implicit_ctor: None,
        static_init: None,
        enumeration: None,
        namespace: None,
        namespace_member_node: None,
    });
    report.methods += 1;
    report.bodies += 1;
}

/// One module-scope binding, as `func_main_0`'s register allocation needs it.
struct ModuleBindingInfo {
    name: String,
    assignable: bool,
    /// `IsLetOrConstOrClassDecl()`: the load is followed by `throw.undefinedifholewithname`
    /// (`ExpandLoadLexVar`, `compiler/base/lexenv.cpp:38-68`).
    check_hole: bool,
    /// The binder files this as a `ModuleVariable` (an import or an exported declaration): it
    /// has no register and no env slot, and its index comes from the module record.
    module_variable: bool,
}

/// Every binding the module scope holds, in source order.
fn module_bindings(file: &aim::AimFile) -> Vec<ModuleBindingInfo> {
    let mut out = Vec::new();
    for statement in &file.statements {
        match statement {
            aim::Statement::Declaration(declaration) => {
                declaration_bindings_for_module(declaration, false, &mut out)
            }
            // A type-only declaration still binds at module scope: `ModuleScope::AddBinding`
            // files an interface as a `LocalVariable` (`binder/scope.cpp:782-784`) and a type
            // alias through the `default:` arm (`:785-793`), so both take a register
            // (`FunctionRegScope`, `compiler/core/regScope.cpp:112-119`) even though no
            // instruction ever names them.
            #[expect(deprecated)]
            aim::Statement::PendingDeclaration(declaration) => {
                if let Some(name) = pending_declaration_name(&declaration.raw) {
                    out.push(ModuleBindingInfo {
                        name,
                        assignable: false,
                        check_hole: false,
                        module_variable: false,
                    });
                }
            }
            aim::Statement::ModuleDeclaration(module) => match module {
                aim::ModuleDeclaration::Import(import) => {
                    for specifier in &import.specifiers {
                        // `ModuleScope::AddBinding`'s `IsImportOrExportDecl()` arms build a
                        // `ModuleVariable` for the `VAR`/`FUNC`/`CLASS`/lexical declaration
                        // types (`binder/scope.cpp:744-793`), which is what a **regular**
                        // import binds (`AddImportDecl` makes a `ConstDecl` with the IMPORT
                        // flag, `parser/statementParser.cpp:2945-2954`). A **namespace**
                        // import is different: the product keeps it in the namespace-import
                        // table and stores it at the entry into the module env
                        // (`Hoisting::HoistNameSpaceImports`, `compiler/base/hoisting.cpp:92-104`
                        // emits `getmodulenamespace` + `stlexvar`), so it is a lexical
                        // `LocalVariable` that takes an env slot and carries the `const` hole
                        // check, not a module variable.
                        let (local, module_variable) = match specifier {
                            aim::ImportSpecifier::Named { local, .. } => (local, true),
                            aim::ImportSpecifier::Default { local, .. } => (local, true),
                            aim::ImportSpecifier::Namespace { local, .. } => (local, false),
                        };
                        out.push(ModuleBindingInfo {
                            name: local.clone(),
                            assignable: false,
                            check_hole: !module_variable,
                            module_variable,
                        });
                    }
                }
                aim::ModuleDeclaration::ExportNamed(export) => {
                    if let Some(declaration) = &export.declaration {
                        declaration_bindings_for_module(declaration, true, &mut out);
                    }
                }
                // `export default class X` / `export default function X` declare `X` at module
                // scope like the named form: `ModuleScope::AddBinding`'s `IsImportOrExportDecl()`
                // arms build a `ModuleVariable` for the declaration (`binder/scope.cpp:744-793`),
                // which is what `ExportDefaultDeclaration::Compile` looks up with
                // `Scope()->FindLocal` before storing into the `*default*` slot
                // (`ir/module/exportDefaultDeclaration.cpp:48-64`). The class arm keeps the
                // `IsLetOrConstOrClassDecl()` hole check its loads carry
                // (`compiler/core/pandagen.cpp:370-372`); `export default <expression>` declares
                // no name, only the synthetic `*default*` module variable.
                aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                    aim::ExportDefaultDeclarationKind::Class(class) => {
                        out.push(ModuleBindingInfo {
                            name: class.name.clone(),
                            assignable: true,
                            check_hole: true,
                            module_variable: true,
                        })
                    }
                    aim::ExportDefaultDeclarationKind::Function(function) => {
                        out.push(ModuleBindingInfo {
                            name: function.name.clone(),
                            assignable: true,
                            check_hole: false,
                            module_variable: true,
                        })
                    }
                    aim::ExportDefaultDeclarationKind::Expression(_) => {}
                },
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn declaration_bindings_for_module(
    declaration: &aim::Declaration,
    exported: bool,
    out: &mut Vec<ModuleBindingInfo>,
) {
    match declaration {
        aim::Declaration::Variable(declaration) => {
            for declarator in &declaration.declarations {
                let aim::BindingPattern::Identifier(name) = &declarator.binding else {
                    continue;
                };
                let (assignable, check_hole) = match declaration.kind {
                    aim::VariableKind::Var => (true, false),
                    aim::VariableKind::Let => (true, true),
                    aim::VariableKind::Const => (false, true),
                    aim::VariableKind::Using | aim::VariableKind::AwaitUsing => (false, true),
                };
                out.push(ModuleBindingInfo {
                    name: name.clone(),
                    assignable,
                    check_hole,
                    module_variable: exported,
                });
            }
        }
        aim::Declaration::Function(function) => out.push(ModuleBindingInfo {
            name: function.name.clone(),
            assignable: true,
            check_hole: false,
            module_variable: exported,
        }),
        aim::Declaration::Class(class) => out.push(ModuleBindingInfo {
            name: class.name.clone(),
            assignable: true,
            check_hole: true,
            module_variable: exported,
        }),
        aim::Declaration::Enum(declaration) => out.push(ModuleBindingInfo {
            name: declaration.name.clone(),
            assignable: true,
            check_hole: false,
            module_variable: exported,
        }),
        // The transformer declares the namespace object with `let`
        // (`CreateVariableDeclarationForTSEnumOrTSModule`, `transformer.cpp:2113-2117`), and
        // the reference's `newlexenvwithname` lists `Utils`: it is a lexical binding, so it
        // takes an env slot like a `let`. Its declaration is a `TSModuleDeclaration`, not a
        // `VariableDecl`, so the binder does **not** treat the load as
        // `IsLetOrConstOrClassDecl()` and the reference's `ldlexvar` carries no hole check.
        // An `export namespace` is a local export, hence a `ModuleVariable` like an exported
        // `let`.
        aim::Declaration::Namespace(declaration) => out.push(ModuleBindingInfo {
            name: declaration.name.clone(),
            assignable: true,
            check_hole: false,
            module_variable: exported,
        }),
        aim::Declaration::Using(declaration) => {
            for declarator in &declaration.declarations {
                let aim::BindingPattern::Identifier(name) = &declarator.binding else {
                    continue;
                };
                out.push(ModuleBindingInfo {
                    name: name.clone(),
                    assignable: false,
                    check_hole: false,
                    module_variable: exported,
                });
            }
        }
    }
}

/// The name an `interface` / `type` declaration binds.
///
/// AIM carries these as source text (`aim::PendingDeclaration`), so the name is read from the
/// text: an optional `export` / `declare`, the keyword, then an identifier.
fn pending_declaration_name(raw: &str) -> Option<String> {
    let mut rest = raw.trim_start();
    for keyword in ["export", "declare"] {
        if let Some(tail) = rest.strip_prefix(keyword) {
            if tail.starts_with(|c: char| c.is_whitespace()) {
                rest = tail.trim_start();
            }
        }
    }
    for keyword in ["interface", "type"] {
        if let Some(tail) = rest.strip_prefix(keyword) {
            if tail.starts_with(|c: char| c.is_whitespace()) {
                let name: String = tail
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// `func.local_variable_debug`: the names the function phase creates strings for
// ---------------------------------------------------------------------------

/// The `local_variable_debug` names of one function, in the order
/// `AsmEmitter::HandleFunctionLocalVariables` creates their string items
/// (`runtime_core/assembler/assembly-emitter.cpp:979-1001`).
///
/// **Where the list comes from.** `FunctionEmitter::GenVariablesDebugInfo`
/// (`compiler/core/emitter/emitter.cpp:569-582`) walks `pg_->Debuginfo().variableDebugInfo` --
/// the scopes in the order the compiler constructed them -- and `GenScopeVariableInfo`
/// (`:532-567`) appends, per scope, every binding whose variable `IsLocalVariable()` and is not
/// `LexicalBound()`. `Bindings()` is an `ArenaMap` (`binder/scope.h:52`; `ArenaMap` is a
/// `std::map`), so a scope's entries come out in **name order**
/// (`util::StringView::operator<` is `std::string_view::operator<`, byte-wise).
///
/// **The scopes.** `compiler/core/regScope.cpp` pushes the function scope first
/// (`FunctionRegScope`, `:88-125`) and then one `LocalRegScope` (`:54-84`) per scope that owns
/// bindings, as its code compiles: a `BlockStatement` that has a scope
/// (`ir/statements/blockStatement.cpp:33-44`), a class definition
/// (`ir/base/classDefinition.cpp:392` `VariableEnvScope`; `:674` the sendable path), a `for` /
/// `for-in` / `for-of` head (`ir/statements/forUpdateStatement.cpp:50`,
/// `forInStatement.cpp:44`, `forOfStatement.cpp:39`), a `switch` body
/// (`switchStatement.cpp:46`) and a `catch` parameter scope (`ir/base/catchClause.cpp:44`).
///
/// **Two spellings.** A TypeScript-only declaration is filed under `#` + name
/// (`binder::TSBinding::TS_PREFIX`, `binder/tsBinding.h:33`), so an interface is
/// `#Point_Params`. A non-arrow function binds `this` and `4newTarget`, an arrow binds `0this`
/// and `0newTarget` (`binder/binder.h:192-199`); both bind `4funcObj`.
///
/// **Which entries are dropped.** `LexicalBound()` is decided per *variable*, not per spelling:
/// a module-scope `class Point` captured by a closure and the class scope's own `Point` are two
/// variables with one name, and only the first is dropped. The env model names the captured
/// bindings and, for an inner scope, the site the capture is anchored to
/// (`lexscope::LexModel::slot_sites`, `:classses`), so the filter below is per scope.
///
/// **Not modelled, and therefore absent instead of guessed.** A class *expression*'s
/// `ClassScope` (the scope walk below is statement-level), the private `#` and computed-key
/// bindings `ClassDefinition::BuildClassEnvironment` installs
/// (`ir/base/classDefinition.cpp:461-514`), the locals of a synthesised body (`<build>`, the
/// implicit constructor, the static initializer, an `enum`'s function) beyond its declared
/// parameters, and a capture that lands on a **loop** scope, which the env model counts but
/// does not resolve (`LexModel::nested_scope_slots`). A model that refuses itself
/// (`LexModel::refused`) emits no name at all.
#[expect(deprecated)]
fn local_variable_debug(file: &aim::AimFile, source: &FlatMethod<'_>) -> Vec<String> {
    let statements: &[aim::Statement] = if let Some(module) = source.module_statements {
        module
    } else if let Some(namespace) = &source.namespace {
        // A namespace's IIFE body is the transformer's statement list
        // (`VisitTsModuleDeclaration`, `parser/transformer/transformer.cpp:2052-2066`).
        &namespace.body[..]
    } else if let Some(closure) = &source.closure {
        closure.body.map_or(&[][..], |block| &block.statements[..])
    } else {
        source.body.map_or(&[][..], |block| &block.statements[..])
    };
    let has_this = source.closure.is_none_or(|closure| closure.has_this);
    let module_scope = source.module_statements.is_some();
    let model = if module_scope {
        super::lexscope::model_module(statements)
    } else {
        super::lexscope::model(&source.header.names, statements, has_this)
    };
    if model.refused.is_some() {
        return Vec::new();
    }
    // The function scope's own captured bindings: `FunctionRegScope`'s scope holds them whether
    // the reference came from a nested block or a nested function, so they are dropped by name.
    let mut function_captured: std::collections::BTreeSet<String> =
        model.slots.iter().map(|slot| slot.name.clone()).collect();
    for slot in &model.sendable {
        function_captured.insert(slot.name.clone());
    }
    // An inner scope's captured bindings, keyed by the site its env slot is anchored to.
    // `block_declarations` anchors a block's names at the block's own start (`lexscope.rs`,
    // `AimSpan::new(scope_start, ...)`), so a captured block name is filed under the block's
    // `span.start`. A class env is a **separate** table keyed by `ClassEnv::start`
    // (`class.span.start`), and it cannot share the block table: a *module-scope* class binding
    // captured by a closure is anchored at the class declaration's own span, i.e. at the same
    // offset as the class env -- and those are two different variables with one name.
    let mut block_captured: std::collections::BTreeMap<u32, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for (slot, site) in model.slots.iter().zip(model.slot_sites.iter()) {
        if slot.name == "this" || slot.name == "0this" || slot.name == "arguments" {
            // The delayed slots have no declaring node: their site is the empty span, which is
            // not a block.
            continue;
        }
        block_captured
            .entry(site.start)
            .or_default()
            .insert(slot.name.clone());
    }
    let mut class_captured: std::collections::BTreeMap<u32, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for class in &model.classes {
        for slot in &class.slots {
            class_captured
                .entry(class.start)
                .or_default()
                .insert(slot.name.clone());
        }
    }

    let mut scopes: Vec<(Vec<String>, DebugScopeSite)> = Vec::new();
    let mut own: Vec<String> = vec![String::from("4funcObj")];
    if has_this {
        own.push(String::from("this"));
        own.push(String::from("4newTarget"));
    } else {
        own.push(String::from("0this"));
        own.push(String::from("0newTarget"));
    }
    own.extend(
        source
            .header
            .names
            .iter()
            .filter(|name| !name.is_empty())
            .cloned(),
    );
    if source
        .implicit_ctor
        .as_ref()
        .is_some_and(|implicit| implicit.derived)
    {
        // The parser's implicit constructor of a derived class is
        // `constructor(...args) { super(...args); }` (`ParserImpl::CreateImplicitMethod`,
        // `parser/parserImpl.cpp:3182-3250`), so its one declared parameter is `args`.
        own.push(String::from("args"));
    }
    if module_scope {
        for binding in module_bindings(file) {
            if binding.module_variable {
                // A `ModuleVariable` is neither a `LocalVariable` nor lexical: it lives in the
                // module record (`binder/variable.cpp:82`, `binder/scope.cpp:744-793`).
                continue;
            }
            own.push(binding.name);
        }
        // A TS-only declaration is filed under `#` + name, not under the spelling the source
        // text gives `module_bindings`.
        for statement in &file.statements {
            if let aim::Statement::PendingDeclaration(declaration) = statement {
                if let Some(name) = pending_declaration_name(&declaration.raw) {
                    own.retain(|entry| entry != &name);
                    own.push(format!("#{name}"));
                }
            }
        }
        // The decorator transform's `##var_N` temporaries are module-scope `LocalVariable`s
        // (`CreateNewVariable` / `AddVariableToNearestStatements`,
        // `parser/transformer/transformer.cpp:388-425` / `:140-154`), so `GenScopeVariableInfo`
        // (`compiler/core/emitter/emitter.cpp:532-567`) files them in `local_variable_debug`
        // like any other module local. The walker's `module_body` binds their registers from
        // the same `decorator_plan`; carry the names here so the writer's name-in-table filter
        // emits the `StartLocalExtended` the walker already bound.
        own.extend(super::body::module_decorator_variables(statements));
    } else {
        function_scope_declarations(statements, &mut own);
    }
    hoisted_vars(statements, &mut own);
    scopes.push((own, DebugScopeSite::Function));

    walk_statement_scopes(statements, &mut scopes);

    let mut names: Vec<String> = Vec::new();
    for (mut scope, site) in scopes {
        scope.sort();
        scope.dedup();
        let empty = std::collections::BTreeSet::new();
        let dropped: &std::collections::BTreeSet<String> = match site {
            DebugScopeSite::Function => &function_captured,
            DebugScopeSite::Block(start) => block_captured.get(&start).unwrap_or(&empty),
            DebugScopeSite::Class(start) => class_captured.get(&start).unwrap_or(&empty),
        };
        names.extend(scope.into_iter().filter(|name| !dropped.contains(name)));
    }
    names
}

/// The declarations a function's own `Bindings()` holds besides its parameters: the top-level
/// `let` / `const` of its body (the body block **is** the function scope,
/// `compiler/core/function.cpp:47-72`) and its `function` / `class` / `enum` / `namespace` /
/// `using` declarations. `var` is not here; it hoists to the same scope from any depth, so
/// [`hoisted_vars`] collects it.
fn function_scope_declarations(statements: &[aim::Statement], out: &mut Vec<String>) {
    for statement in statements {
        match statement {
            aim::Statement::Declaration(declaration) => {
                if matches!(
                    declaration,
                    aim::Declaration::Variable(variable)
                        if matches!(variable.kind, aim::VariableKind::Var)
                ) {
                    continue;
                }
                declaration_bindings(declaration, out);
            }
            // A namespace body keeps its exported members' declarations inside the IIFE: the
            // transformer rewrites `namespace N { export const X = 1 }` into a function whose
            // body still declares `X` (`VisitTsModuleDeclaration`,
            // `parser/transformer/transformer.cpp:2052-2066`; `VisitExportNamedVariable`,
            // `:1815-1847`), so the binder files `X` as a `LocalVariable` of the IIFE's
            // function scope, not as a module variable. `export { a }` names no declaration:
            // its specifier list refers to bindings the body already declares.
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                if let Some(declaration) = export.declaration.as_deref() {
                    declaration_bindings(declaration, out);
                }
            }
            _ => {}
        }
    }
}

/// The names one declaration binds.
fn declaration_bindings(declaration: &aim::Declaration, out: &mut Vec<String>) {
    match declaration {
        aim::Declaration::Variable(variable) => {
            for declarator in &variable.declarations {
                if let aim::BindingPattern::Identifier(name) = &declarator.binding {
                    out.push(name.clone());
                }
            }
        }
        aim::Declaration::Function(function) => out.push(function.name.clone()),
        aim::Declaration::Class(class) => out.push(class.name.clone()),
        aim::Declaration::Enum(declaration) => out.push(declaration.name.clone()),
        aim::Declaration::Namespace(declaration) => out.push(declaration.name.clone()),
        aim::Declaration::Using(declaration) => {
            for declarator in &declaration.declarations {
                if let aim::BindingPattern::Identifier(name) = &declarator.binding {
                    out.push(name.clone());
                }
            }
        }
    }
}

/// Every `var` the body declares, at any depth: `var` binds in the function scope and
/// `Hoisting::Hoist` stores `undefined` into it at entry (`compiler/base/hoisting.cpp`), so it
/// is one of the function's own `Bindings()` whatever block it was written in.
fn hoisted_vars(statements: &[aim::Statement], out: &mut Vec<String>) {
    for statement in statements {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Variable(variable)) => {
                if matches!(variable.kind, aim::VariableKind::Var) {
                    variable_bindings(variable, out);
                }
            }
            aim::Statement::Block(block) => hoisted_vars(&block.statements, out),
            aim::Statement::If(statement) => {
                hoisted_vars(std::slice::from_ref(&*statement.consequent), out);
                if let Some(alternate) = statement.alternate.as_deref() {
                    hoisted_vars(std::slice::from_ref(alternate), out);
                }
            }
            aim::Statement::While(statement) => {
                hoisted_vars(std::slice::from_ref(&*statement.body), out);
            }
            aim::Statement::DoWhile(statement) => {
                hoisted_vars(std::slice::from_ref(&*statement.body), out);
            }
            aim::Statement::For(statement) => {
                if let Some(aim::ForInit::VariableDeclaration(declaration)) = &statement.init {
                    hoisted_init(declaration, out);
                }
                hoisted_vars(std::slice::from_ref(&*statement.body), out);
            }
            aim::Statement::ForIn(statement) => {
                hoisted_target(&statement.left, out);
                hoisted_vars(std::slice::from_ref(&*statement.body), out);
            }
            aim::Statement::ForOf(statement) => {
                hoisted_target(&statement.left, out);
                hoisted_vars(std::slice::from_ref(&*statement.body), out);
            }
            aim::Statement::Labeled(statement) => {
                hoisted_vars(std::slice::from_ref(&*statement.body), out);
            }
            aim::Statement::Switch(statement) => {
                for case in &statement.cases {
                    hoisted_vars(&case.statements, out);
                }
            }
            aim::Statement::Try(statement) => {
                hoisted_vars(&statement.block.statements, out);
                if let Some(handler) = &statement.handler {
                    hoisted_vars(&handler.body.statements, out);
                }
                if let Some(finalizer) = &statement.finalizer {
                    hoisted_vars(&finalizer.statements, out);
                }
            }
            aim::Statement::With(statement) => {
                hoisted_vars(std::slice::from_ref(&*statement.body), out);
            }
            _ => {}
        }
    }
}

/// A `let`/`const`/`var` declaration's plain-identifier names.
fn variable_bindings(variable: &aim::VariableDeclaration, out: &mut Vec<String>) {
    for declarator in &variable.declarations {
        if let aim::BindingPattern::Identifier(name) = &declarator.binding {
            out.push(name.clone());
        }
    }
}

/// A `for` head's `var` names.
fn hoisted_init(declaration: &aim::VariableDeclaration, out: &mut Vec<String>) {
    if matches!(declaration.kind, aim::VariableKind::Var) {
        variable_bindings(declaration, out);
    }
}

/// A `for-in` / `for-of` target's `var` names.
fn hoisted_target(target: &aim::ForTarget, out: &mut Vec<String>) {
    if let aim::ForTarget::VariableDeclaration(declaration) = target {
        hoisted_init(declaration, out);
    }
}

/// Which env a scope's captured bindings belong to, and where that env is anchored.
///
/// The block table and the class table are kept apart because their sites can coincide: a
/// module-scope class binding captured by a closure is anchored at the class declaration's
/// `span.start`, which is also `ClassEnv::start`, and the two are different variables.
#[derive(Clone, Copy)]
enum DebugScopeSite {
    /// The function scope: `FunctionRegScope`, filtered by name.
    Function,
    /// A block, loop, `switch` or `catch` scope, filtered by the `slot_site` of the capture.
    Block(u32),
    /// A class definition's own scope, filtered by its `ClassEnv`'s slots.
    Class(u32),
}

/// Every inner scope of one body, in the order the compiler constructs it.
fn walk_statement_scopes(
    statements: &[aim::Statement],
    scopes: &mut Vec<(Vec<String>, DebugScopeSite)>,
) {
    for statement in statements {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Class(class)) => {
                // `ClassDefinition::Compile` opens the class's `VariableEnvScope` here, whatever
                // the enclosing level.
                if !class.name.is_empty() {
                    scopes.push((
                        vec![class.name.clone()],
                        DebugScopeSite::Class(class.span.start),
                    ));
                }
            }
            aim::Statement::ModuleDeclaration(module) => {
                // An `export class` still compiles the class definition (and therefore still
                // opens its scope) in the enclosing body; the `export` only changes which
                // binding the module record carries.
                let class = match module {
                    aim::ModuleDeclaration::ExportNamed(export) => {
                        match export.declaration.as_deref() {
                            Some(aim::Declaration::Class(class)) => Some(class),
                            _ => None,
                        }
                    }
                    aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                        aim::ExportDefaultDeclarationKind::Class(class) => Some(&**class),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(class) = class {
                    if !class.name.is_empty() {
                        scopes.push((
                            vec![class.name.clone()],
                            DebugScopeSite::Class(class.span.start),
                        ));
                    }
                }
            }
            aim::Statement::Block(block) => {
                push_scope(scopes, &block.statements, block.span.start);
                walk_statement_scopes(&block.statements, scopes);
            }
            aim::Statement::If(statement) => {
                walk_statement_scopes(std::slice::from_ref(&*statement.consequent), scopes);
                if let Some(alternate) = statement.alternate.as_deref() {
                    walk_statement_scopes(std::slice::from_ref(alternate), scopes);
                }
            }
            aim::Statement::While(statement) => {
                walk_statement_scopes(std::slice::from_ref(&*statement.body), scopes);
            }
            aim::Statement::DoWhile(statement) => {
                walk_statement_scopes(std::slice::from_ref(&*statement.body), scopes);
            }
            aim::Statement::For(statement) => {
                if let Some(aim::ForInit::VariableDeclaration(declaration)) = &statement.init {
                    push_lexical_scope(scopes, declaration, statement.span.start);
                }
                walk_statement_scopes(std::slice::from_ref(&*statement.body), scopes);
            }
            aim::Statement::ForIn(statement) => {
                if let aim::ForTarget::VariableDeclaration(declaration) = &statement.left {
                    push_lexical_scope(scopes, declaration, statement.span.start);
                }
                walk_statement_scopes(std::slice::from_ref(&*statement.body), scopes);
            }
            aim::Statement::ForOf(statement) => {
                if let aim::ForTarget::VariableDeclaration(declaration) = &statement.left {
                    push_lexical_scope(scopes, declaration, statement.span.start);
                }
                walk_statement_scopes(std::slice::from_ref(&*statement.body), scopes);
            }
            aim::Statement::Switch(statement) => {
                // `SwitchStatement::Compile` pushes the switch's own scope
                // (`ir/statements/switchStatement.cpp:46`); its bindings are the `let` /
                // `const` / `class` / `function` declarations written directly in a case.
                let mut own = Vec::new();
                for case in &statement.cases {
                    for statement in &case.statements {
                        if let aim::Statement::Declaration(declaration) = statement {
                            declaration_bindings(declaration, &mut own);
                        }
                    }
                }
                if !own.is_empty() {
                    scopes.push((own, DebugScopeSite::Block(statement.span.start)));
                }
                for case in &statement.cases {
                    walk_statement_scopes(&case.statements, scopes);
                }
            }
            aim::Statement::Try(statement) => {
                push_scope(
                    scopes,
                    &statement.block.statements,
                    statement.block.span.start,
                );
                walk_statement_scopes(&statement.block.statements, scopes);
                if let Some(handler) = &statement.handler {
                    // `CatchClause::Compile` pushes the parameter scope
                    // (`ir/base/catchClause.cpp:44`), whose only binding is the parameter.
                    if let Some(aim::BindingPattern::Identifier(name)) = &handler.binding {
                        scopes.push((
                            vec![name.clone()],
                            DebugScopeSite::Block(handler.span.start),
                        ));
                    }
                    push_scope(scopes, &handler.body.statements, handler.body.span.start);
                    walk_statement_scopes(&handler.body.statements, scopes);
                }
                if let Some(finalizer) = &statement.finalizer {
                    push_scope(scopes, &finalizer.statements, finalizer.span.start);
                    walk_statement_scopes(&finalizer.statements, scopes);
                }
            }
            aim::Statement::Labeled(statement) => {
                walk_statement_scopes(std::slice::from_ref(&*statement.body), scopes);
            }
            aim::Statement::With(statement) => {
                walk_statement_scopes(std::slice::from_ref(&*statement.body), scopes);
            }
            _ => {}
        }
    }
}

/// The scope a block opens, when it opens one: `BlockStatement::Compile` runs its own
/// `LocalRegScope` only when the binder gave the block a scope
/// (`ir/statements/blockStatement.cpp:33-44`), which happens when it declares something.
fn push_scope(
    scopes: &mut Vec<(Vec<String>, DebugScopeSite)>,
    statements: &[aim::Statement],
    site: u32,
) {
    let mut own = Vec::new();
    for statement in statements {
        if let aim::Statement::Declaration(declaration) = statement {
            declaration_bindings(declaration, &mut own);
        }
    }
    if !own.is_empty() {
        scopes.push((own, DebugScopeSite::Block(site)));
    }
}

/// A loop head's own scope, when the head declares a lexical binding (`let` / `const`); a
/// `var` head binds in the function scope instead and opens no scope.
fn push_lexical_scope(
    scopes: &mut Vec<(Vec<String>, DebugScopeSite)>,
    declaration: &aim::VariableDeclaration,
    site: u32,
) {
    if matches!(declaration.kind, aim::VariableKind::Var) {
        return;
    }
    let mut own = Vec::new();
    variable_bindings(declaration, &mut own);
    if !own.is_empty() {
        scopes.push((own, DebugScopeSite::Block(site)));
    }
}

/// The module scope, as `func_main_0` sees it: the lexical slots the binder handed out and the
/// bindings it left in registers.
///
/// `NextSlot()` order is first-captured-reference order (`binder/scope.h:548-551`), which
/// [`super::lexscope::model_module`] reproduces. A module-scope binding that is neither a slot
/// nor a module variable is a register, in `Bindings()` (name) order
/// (`FunctionRegScope`, `compiler/core/regScope.cpp:88-125`).
fn module_scope_tables(file: &aim::AimFile) -> (ModuleSlots, ModuleRegisters, ModuleSlots) {
    // The modelled scope is the **module** scope: `func_main_0`'s function scope *is* it, and
    // it is the one scope for which `Decl::NeedSetInSendableEnv` can hold
    // (`binder/declaration.cpp:25-45`), so the sendable rule is modelled here and not by the
    // generic entry point.
    let model = super::lexscope::model_module(&file.statements);
    let bindings = module_bindings(file);
    // A `ModuleVariable` -- an `import` binding, or a top-level declaration the file exports --
    // lives in the module record, never in the module's env: both `IsImportOrExportDecl()` arms
    // of `ModuleScope::AddBinding` build one (`binder/scope.cpp:744-793`), and
    // `ModuleVariable::SetLexical` is a no-op (`binder/variable.cpp:82`), so it never takes a
    // `NextSlot()` (`binder/scope.h:548`). The env's numbering counts only the
    // `LocalVariable`s, which is why the filtered list is renumbered from zero.
    let slots: Vec<(String, u32, bool)> = model
        .slots
        .iter()
        .filter(|entry| {
            !bindings
                .iter()
                .any(|binding| binding.name == entry.name && binding.module_variable)
        })
        .enumerate()
        .map(|(slot, entry)| {
            let check_hole = bindings
                .iter()
                .find(|binding| binding.name == entry.name)
                .is_some_and(|binding| binding.check_hole);
            (entry.name.clone(), slot as u32, check_hole)
        })
        .collect();
    // The module scope also owns a **sendable** env: a second env of its own, whose slots are
    // numbered from zero by `NextSendableSlot()` (`binder/variable.cpp:63-73`,
    // `binder/scope.h:553-568`). Its entries are absent from the lexical env above and from the
    // scope-info buffer, which is why they are not in `model.slots`; they are a table of their
    // own, addressed by `callruntime.ldsendablevar` / `callruntime.stsendablevar`
    // (`compiler/base/lexenv.cpp:57-61`, `:112-116`).
    let sendable: Vec<(String, u32, bool)> = model
        .sendable
        .iter()
        .enumerate()
        .map(|(slot, entry)| (entry.name.clone(), slot as u32, entry.check_hole))
        .collect();
    let mut registers: Vec<(String, bool)> = bindings
        .iter()
        .filter(|binding| !binding.module_variable)
        // A binding with an env slot of **either** env has no register: `FunctionRegScope`
        // skips every `LexicalBound()` local (`compiler/core/regScope.cpp:96-119`).
        .filter(|binding| !slots.iter().any(|(slot, _, _)| *slot == binding.name))
        .filter(|binding| !sendable.iter().any(|(slot, _, _)| *slot == binding.name))
        .map(|binding| (binding.name.clone(), binding.assignable))
        .collect();
    // `FunctionRegScope` binds one register per entry of `Bindings()`
    // (`compiler/core/regScope.cpp:104-119`), so the order is the order the binder inserted the
    // module scope's own variables in: the parser adds each top-level declaration as it parses
    // it, so it is **source order** (`parser/statementParser.cpp`: every declaration goes
    // through `Binder()->AddDecl`), not name order. The decorator transform's `##var_N`
    // declarations are inserted at position 0 of the statement list
    // (`parser/transformer/transformer.cpp:140-154`), so they take the first registers; that
    // list is added by [`super::body::walker`]'s `module_body`, in creation order.
    let mut seen = std::collections::HashSet::new();
    registers.retain(|(name, _)| seen.insert(name.clone()));
    // `FunctionRegScope` binds one register per `Bindings()` entry
    // (`compiler/core/regScope.cpp:104-119`), and the producer's order hands out three groups,
    // each in name order first: the decorator transform's `##var_N` temporaries -- it pushes
    // them to position 0 of the module's statement list (`transformer.cpp:140-154`) and
    // [`super::body::walker`]'s `module_body` puts them ahead of this list -- then the TS-only
    // declarations, which `ModuleScope::AddBinding` files through `AddTSBinding`
    // (`binder/scope.cpp:782-793`), then every other binding.
    #[expect(deprecated)]
    let ts_names: std::collections::HashSet<String> = file
        .statements
        .iter()
        .filter_map(|statement| match statement {
            aim::Statement::PendingDeclaration(declaration) => {
                pending_declaration_name(&declaration.raw)
            }
            _ => None,
        })
        .collect();
    // `ModuleScope::AddBinding` files a TypeScript-only declaration through `AddTSBinding`
    // under `#` + name (`binder::TSBinding::TS_PREFIX`, `binder/tsBinding.h:40`;
    // `binder/scope.cpp:782-793`), so `Bindings()` -- and the register `FunctionRegScope` hands
    // it (`compiler/core/regScope.cpp:104-119`) -- carry the `#` spelling, not the source text's.
    // A TS-only declaration emits no instruction, so the spelling reaches only the debug carrier
    // and the string table (`local_variable_debug` already files it under `#`), never the body.
    let mut ts: Vec<(String, bool)> = registers
        .iter()
        .filter(|(name, _)| ts_names.contains(name))
        .map(|(name, assignable)| (format!("#{name}"), *assignable))
        .collect();
    let mut rest: Vec<(String, bool)> = registers
        .into_iter()
        .filter(|(name, _)| !ts_names.contains(name))
        .collect();
    for group in [&mut ts, &mut rest] {
        group.sort_by(|left, right| left.0.cmp(&right.0));
        group.dedup_by(|left, right| left.0 == right.0);
    }
    ts.extend(rest);
    (slots, ts, sendable)
}

/// `(constructor method, FormalParamsLength())` for every class the record files a buffer for.
fn class_constructors(
    scopes: &super::mangle::Scopes,
) -> std::collections::HashMap<String, (String, u32)> {
    let mut out = std::collections::HashMap::new();
    for class_scope in scopes.classes() {
        // The key is the class definition's own source name, which is the name
        // `ClassExpression::Compile` hands `ClassDefinition::Compile`: an anonymous class
        // expression keeps the empty key, while its scope name comes from its binding
        // (`ClassScope::GetSelfScopeName`, `binder/scope.cpp:258-278`).
        out.insert(
            class_scope.key.clone(),
            (class_scope.ctor_method(), class_scope.params),
        );
    }
    out
}

/// Hand every flattened method the name it is filed under.
///
/// [`super::mangle`] walks the same tree in the same order, so the two lists align
/// one-for-one; a length disagreement is a bug in one of the walks, and it is counted rather
/// than papered over (the method then keeps its source name).
fn file_method_names(
    file: &aim::AimFile,
    record: &str,
    methods: &mut [FlatMethod<'_>],
    report: &mut LowerReport,
) {
    let scopes = mangle::scopes(file, record);
    let names = scopes.names();
    if names.len() != methods.len() {
        report.mangle_mismatch = names.len().abs_diff(methods.len());
        return;
    }
    for (method, name) in methods.iter_mut().zip(names) {
        method.mangled = name.clone();
    }
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for method in methods.iter() {
        if !seen.insert(method.mangled.as_str()) {
            report.mangled_collisions += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_source<'a>(
    name: String,
    body: Option<&'a aim::Block>,
    header: body::Header,
    params: Option<&'a [aim::Parameter]>,
    class: Option<&'a aim::ClassDeclaration>,
    chain: &mut Enclosing<'a>,
    function_kind: u8,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    if !push_method_source(name, body, header, class, function_kind, methods, report) {
        return;
    }
    // A method body is a scope a closure inside it can capture from: its parameters, its
    // statements and its own `this` binding (every non-arrow function binds one).
    push_closures(
        body,
        body::EnclosingFrame {
            params,
            body,
            expression: None,
            has_this: true,
            moved_from: None,
            from_moved_initializer: false,
        },
        class,
        chain,
        methods,
        report,
    );
}

/// The method-item half of [`push_source`], split out for the class constructor: the
/// transformer inserts a public instance property's initializer at the top of the constructor
/// body (`binder/binder.cpp:860-872`), so the constructor's method item is filed first, then
/// the initializer closures, and only then the constructor's own statements.
fn push_method_source<'a>(
    name: String,
    body: Option<&'a aim::Block>,
    header: body::Header,
    class: Option<&'a aim::ClassDeclaration>,
    function_kind: u8,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) -> bool {
    if name.is_empty() {
        count(report, "anonymous-method");
        return false;
    }
    if methods.iter().any(|existing| existing.name == name) {
        report.flattened_collisions += 1;
    }
    methods.push(FlatMethod {
        name,
        mangled: String::new(),
        body,
        header,
        synthesised: false,
        function_kind,
        expected_property_count: 0,
        degraded: None,
        module_statements: None,
        closure: None,
        closure_node: None,
        declaration_node: None,
        member_node: None,
        enclosing: Vec::new(),
        enclosing_classes: Vec::new(),
        class,
        closure_span: None,
        implicit_ctor: None,
        static_init: None,
        enumeration: None,
        namespace: None,
        namespace_member_node: None,
    });
    report.methods += 1;
    if body.is_some() {
        report.bodies += 1;
    }
    true
}

/// The header a method definition contributes.
///
/// A constructor body is not a plain function body: the producer ends every constructor with
/// `this` (`FunctionBuilder::ImplicitReturn`, `compiler/function/functionBuilder.cpp:39-73`),
/// and a derived constructor's `this` reads carry `throw.ifsupernotcorrectcall`
/// (`ir/expressions/thisExpression.cpp:38-49`) while its `super(...)` call installs the new
/// `this` (`ir/expressions/callExpression.cpp:89-135`). `derived` is
/// `ClassDefinition::Super() != nullptr`; `None` means the declaration AIM is reading does not
/// carry a heritage clause (a component's method list), so the body stays out.
fn method_header(method: &aim::MethodDefinition, derived: Option<bool>) -> body::Header {
    if matches!(method.kind, aim::MethodKind::Constructor) {
        return match derived {
            Some(derived) => body::Header::constructor(&method.params, derived),
            None => body::Header::unknown_frame("constructor"),
        };
    }
    body::Header::new(&method.params, method.is_async, method.is_generator)
}

/// `initialRender`: the product's name for a component's `build`. AIM keeps the render frame,
/// not the statement list the producer compiled it from, so this body has to degrade.
fn push_synthesised_source<'a>(
    name: &'a str,
    reason: &'static str,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    if methods.iter().any(|existing| existing.name == name) {
        report.flattened_collisions += 1;
    }
    methods.push(FlatMethod {
        name: String::from(name),
        mangled: String::new(),
        body: None,
        header: body::Header::plain(0),
        synthesised: true,
        degraded: Some(reason),
        function_kind: KIND_NONE,
        expected_property_count: 0,
        module_statements: None,
        closure: None,
        closure_node: None,
        declaration_node: None,
        member_node: None,
        enclosing: Vec::new(),
        enclosing_classes: Vec::new(),
        class: None,
        closure_span: None,
        implicit_ctor: None,
        static_init: None,
        enumeration: None,
        namespace: None,
        namespace_member_node: None,
    });
    report.methods += 1;
    report.bodies += 1;
}

fn push_enum_source<'a>(
    declaration: &'a aim::EnumDeclaration,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    if methods
        .iter()
        .any(|existing| existing.name == declaration.name)
    {
        report.flattened_collisions += 1;
    }
    methods.push(FlatMethod {
        name: declaration.name.clone(),
        mangled: String::new(),
        body: None,
        header: body::Header::enumeration(&declaration.name),
        synthesised: true,
        // The body is generated from `enumeration`, not from an AIM statement list, so this
        // marker doubles as `compile_source`'s dispatch key.
        degraded: Some("enum"),
        function_kind: KIND_FUNCTION,
        expected_property_count: 0,
        module_statements: None,
        closure: None,
        closure_node: None,
        declaration_node: None,
        member_node: None,
        enclosing: Vec::new(),
        enclosing_classes: Vec::new(),
        class: None,
        closure_span: None,
        implicit_ctor: None,
        static_init: None,
        enumeration: Some(declaration),
        namespace: None,
        namespace_member_node: None,
    });
    report.methods += 1;
    report.bodies += 1;
}

/// The methods a `namespace` declaration contributes: its IIFE and everything inside it.
///
/// `VisitTsModuleDeclaration` (`parser/transformer/transformer.cpp:2052-2066`) turns the
/// declaration into `let Ns;` plus `(function (Ns) { ... })(Ns || (Ns = {}))`, and
/// `VisitExportNamedVariable` (`:1815-1847`) rewrites each exported member's declaration
/// inside that body. The IIFE is the namespace's own function scope (`#&#Utils`), and each
/// member declaration is a method item under it (`#&@0*#size`), so this walk mirrors
/// [`super::mangle`]'s for the same body.
fn push_namespace_source<'a>(
    namespace: &'a aim::NamespaceDeclaration,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    methods.push(FlatMethod {
        name: namespace.name.clone(),
        mangled: String::new(),
        body: None,
        header: body::Header::namespace(&namespace.name),
        synthesised: true,
        // The body is generated from `namespace`, not from an AIM statement list, so this
        // marker doubles as `compile_source`'s dispatch key.
        degraded: Some("namespace"),
        function_kind: KIND_FUNCTION,
        expected_property_count: 0,
        module_statements: None,
        closure: None,
        closure_node: None,
        declaration_node: None,
        member_node: None,
        enclosing: Vec::new(),
        enclosing_classes: Vec::new(),
        class: None,
        closure_span: None,
        implicit_ctor: None,
        static_init: None,
        enumeration: None,
        namespace: Some(namespace),
        namespace_member_node: None,
    });
    report.methods += 1;
    report.bodies += 1;
    for statement in &namespace.body {
        match statement {
            aim::Statement::Declaration(declaration) => {
                namespace_declaration_methods(declaration, methods, report);
            }
            aim::Statement::ModuleDeclaration(module) => {
                if let aim::ModuleDeclaration::ExportNamed(export) = module {
                    if let Some(declaration) = &export.declaration {
                        namespace_declaration_methods(declaration, methods, report);
                    } else {
                        for _ in &export.specifiers {
                            count(report, "export-binding");
                        }
                    }
                }
            }
            _ => push_closures_from_statement(statement, methods, report),
        }
    }
}

/// One declaration inside a namespace body: a function or class is a method item, the rest
/// carries no method of its own (`enum` recurses, `var`/`using` do not).
fn namespace_declaration_methods<'a>(
    declaration: &'a aim::Declaration,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    match declaration {
        aim::Declaration::Function(function) => {
            // Same binder break for a namespace-member overload / ambient declaration.
            if !mangle::function_is_bound(function) {
                return;
            }
            let before = methods.len();
            push_source(
                function.name.clone(),
                function.body.as_ref(),
                body::Header::new(&function.params, function.is_async, function.is_generator),
                Some(&function.params),
                None,
                &mut Enclosing::default(),
                kind_function(
                    function.is_async,
                    function.is_generator,
                    false,
                    function.directives.concurrent,
                    function.directives.sendable,
                ),
                methods,
                report,
            );
            if methods.len() > before && methods[before].name == function.name {
                methods[before].namespace_member_node =
                    Some(function as *const aim::FunctionDeclaration as usize);
            }
        }
        aim::Declaration::Class(class) => class_methods(class, &class.name, methods, report),
        aim::Declaration::Enum(declaration) => push_enum_source(declaration, methods, report),
        aim::Declaration::Namespace(inner) => push_namespace_source(inner, methods, report),
        aim::Declaration::Variable(declaration) => {
            count(report, "module-variable");
            // A module-level (or namespace-level) declaration's initializer can hold a
            // closure: `const cfg = { run: () => {} }` at module scope is compiled by
            // `func_main_0`, which names it with `definefunc`. The binder files it like any
            // other function (see `mangle::nested_functions_in_declaration`), so the flattened
            // method list must carry it too or the two walks stop aligning.
            let mut chain = Enclosing::default();
            for nested in mangle::nested_functions_in_declaration(declaration) {
                push_closure(nested, &mut chain, methods, report);
            }
        }
        aim::Declaration::Using(_) => count(report, "module-using"),
    }
}

/// The functions written inside a body, in source order, each filed as a record method of its
/// own.
///
/// `es2abc` hoists them: a closure is a method item on the record (`#~@0>@1*#`, `#*#^1`) with
/// its own `CodeItem`. This batch names them exactly and files them with a degraded body, the
/// same way it treats every other shape it cannot generate. The walk here is
/// [`super::mangle`]'s own, so the two lists stay one-for-one.
fn push_closures_from_statement<'a>(
    statement: &'a aim::Statement,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    // At module level the enclosing scope is `func_main_0`'s, which the record already models
    // (`module_scope_tables`): the chain of *function* frames above the closure is empty.
    let mut chain = Enclosing::default();
    for nested in mangle::nested_functions_in_statement(statement) {
        push_closure(nested, &mut chain, methods, report);
    }
}

fn push_closures_from_expression<'a>(
    expression: &'a aim::Expression,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    let mut chain = Enclosing::default();
    for nested in mangle::nested_functions_in_expression(expression) {
        push_closure(nested, &mut chain, methods, report);
    }
}

fn push_closures<'a>(
    body: Option<&'a aim::Block>,
    frame: body::EnclosingFrame<'a>,
    class: Option<&'a aim::ClassDeclaration>,
    chain: &mut Enclosing<'a>,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    let Some(block) = body else {
        return;
    };
    chain.push(frame, class);
    for nested in mangle::nested_functions_in_block(block) {
        push_closure(nested, chain, methods, report);
    }
    chain.pop();
}

fn push_closure_expression<'a>(
    expression: &'a aim::Expression,
    frame: body::EnclosingFrame<'a>,
    class: Option<&'a aim::ClassDeclaration>,
    chain: &mut Enclosing<'a>,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    chain.push(frame, class);
    for nested in mangle::nested_functions_in_expression(expression) {
        push_closure(nested, chain, methods, report);
    }
    chain.pop();
}

fn node_fn(function: &aim::FunctionExpression) -> usize {
    function as *const aim::FunctionExpression as usize
}

/// The function frames above a body being filed, with the class each one is a member of.
///
/// `EnclosingFrame` cannot carry the class (the hand-built frames in `body/tests.rs` construct
/// it field by field), so the association travels beside it here and reaches
/// `body::closure_body_at` as its own slice.
#[derive(Clone, Default)]
struct Enclosing<'a> {
    frames: Vec<body::EnclosingFrame<'a>>,
    classes: Vec<Option<&'a aim::ClassDeclaration>>,
}

impl<'a> Enclosing<'a> {
    fn push(&mut self, frame: body::EnclosingFrame<'a>, class: Option<&'a aim::ClassDeclaration>) {
        self.frames.push(frame);
        self.classes.push(class);
    }

    fn pop(&mut self) {
        self.frames.pop();
        self.classes.pop();
    }
}

fn push_closure<'a>(
    nested: mangle::Nested<'a>,
    chain: &mut Enclosing<'a>,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    // `Function::Compile` compiles the body and only then calls `InitializeLexEnv`
    // (`compiler/core/function.cpp:298-310`), so the entry env of a closure is decided from the
    // closure's own scope even when the body itself degrades. Keep the parameters, the body and
    // whether it binds `this` (an arrow binds none) for the model.
    // An object-literal method carries the parser's METHOD flag, so its FunctionKind is
    // `GetMethodKind` (NONE / ASYNC / GENERATOR), not the plain-function kind
    // (`compiler/core/pandagen.cpp:64-66`, `parser/expressionParser.cpp:2210`).
    let is_method = matches!(&nested, mangle::Nested::Function(_, _, true));
    let (params, body, expression, has_this, is_async, is_generator, node, span) = match nested {
        mangle::Nested::Arrow(arrow, _) => {
            let node = arrow as *const aim::ArrowFunctionExpression as usize;
            match &arrow.body {
                aim::ArrowBody::Block(block) => (
                    &arrow.params[..],
                    Some(block),
                    None,
                    false,
                    arrow.is_async,
                    false,
                    node,
                    arrow.span.start,
                ),
                aim::ArrowBody::Expression(expression) => (
                    &arrow.params[..],
                    None,
                    Some(&**expression),
                    false,
                    arrow.is_async,
                    false,
                    node,
                    arrow.span.start,
                ),
            }
        }
        mangle::Nested::Function(function, _, _) => (
            &function.params[..],
            Some(&function.body),
            None,
            true,
            function.is_async,
            function.is_generator,
            node_fn(function),
            function.span.start,
        ),
        // A class expression is not a closure: its constructor and its members are method
        // items of their own, filed the way a class declaration's are.
        mangle::Nested::Class(class, assigned) => {
            let scope_name = if class.name.is_empty() {
                assigned.unwrap_or_default()
            } else {
                class.name.as_str()
            };
            class_methods(class, scope_name, methods, report);
            return;
        }
    };
    methods.push(FlatMethod {
        name: String::new(),
        mangled: String::new(),
        body: None,
        header: body::Header::closure(params, has_this, is_async),
        synthesised: true,
        degraded: Some("closure"),
        function_kind: if is_method {
            kind_method(is_async, is_generator)
        } else {
            kind_function(is_async, is_generator, !has_this, false, false)
        },
        expected_property_count: 0,
        module_statements: None,
        closure: Some(ClosureBody {
            params,
            body,
            expression,
            has_this,
        }),
        closure_node: Some(node),
        declaration_node: None,
        member_node: None,
        enclosing: chain.frames.clone(),
        enclosing_classes: chain.classes.clone(),
        class: None,
        closure_span: Some(span),
        implicit_ctor: None,
        static_init: None,
        enumeration: None,
        namespace: None,
        namespace_member_node: None,
    });
    report.methods += 1;
    report.bodies += 1;
    // The closure is itself a frame for the closures nested inside it, and an arrow keeps the
    // enclosing `this` (`ARROW_MANDATORY_PARAMS` binds `0this`, `binder/binder.h:195-196`).
    let frame = body::EnclosingFrame {
        params: Some(params),
        body,
        expression,
        has_this,
        moved_from: None,
        from_moved_initializer: false,
    };
    if let Some(block) = body {
        push_closures(Some(block), frame, None, chain, methods, report);
    } else if let Some(expression) = expression {
        push_closure_expression(expression, frame, None, chain, methods, report);
    }
}

/// A class or component with no declared constructor still gets one, and the record files it
/// (`#~@0=#BaseThing`).
///
/// The body is the parser's implicit constructor
/// (`ParserImpl::CreateImplicitMethod`, `parser/parserImpl.cpp:3182-3250`): a derived class
/// forwards every argument to `super` and a base class calls nothing, then the field
/// initialisers the transformer moved into the body run and the constructor returns `this`.
/// A class whose field shape this batch does not model (a computed or `#`-private key) keeps
/// the degraded body instead of a half-right one.
fn push_implicit_constructor<'a>(
    name: &str,
    has_constructor: bool,
    implicit: Option<ImplicitConstructor<'a>>,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    if has_constructor {
        return;
    }
    let header = match &implicit {
        Some(implicit) => body::Header::implicit_constructor(implicit.derived),
        None => body::Header::plain(0),
    };
    if methods.iter().any(|existing| existing.name == name) {
        report.flattened_collisions += 1;
    }
    methods.push(FlatMethod {
        name: String::from(name),
        mangled: String::new(),
        body: None,
        header,
        synthesised: true,
        degraded: Some("implicit-constructor"),
        function_kind: KIND_FUNCTION,
        expected_property_count: 0,
        module_statements: None,
        closure: None,
        closure_node: None,
        declaration_node: None,
        member_node: None,
        enclosing: Vec::new(),
        enclosing_classes: Vec::new(),
        class: None,
        closure_span: None,
        implicit_ctor: implicit,
        static_init: None,
        enumeration: None,
        namespace: None,
        namespace_member_node: None,
    });
    report.methods += 1;
    report.bodies += 1;
}

/// The class's static initializer: a method item with no declared parameter whose body is
/// `Compiler::CompileClassInitializer` (`compiler/core/function.cpp:167-213`).
///
/// It is synthesised the way the implicit constructor is -- the parser creates the
/// `MethodDefinition` itself (`ParserImpl::CreateImplicitMethod`,
/// `parser/parserImpl.cpp:3166-3168`, `:3378-3381`) and AIM carries only the properties it
/// installs.
fn push_static_initializer<'a>(
    static_init: mangle::StaticInitializer<'a>,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    methods.push(FlatMethod {
        name: String::from(mangle::STATIC_INITIALIZER_NAME),
        mangled: String::new(),
        body: None,
        header: body::Header::static_initializer(),
        synthesised: true,
        degraded: None,
        module_statements: None,
        closure: None,
        closure_node: None,
        declaration_node: None,
        member_node: None,
        enclosing: Vec::new(),
        enclosing_classes: Vec::new(),
        class: None,
        closure_span: None,
        implicit_ctor: None,
        static_init: Some(static_init),
        function_kind: KIND_NONE,
        expected_property_count: 0,
        enumeration: None,
        namespace: None,
        namespace_member_node: None,
    });
    report.methods += 1;
    report.bodies += 1;
}

/// The implicit constructor a class contributes, or `None` when there is nothing this batch can
/// synthesise: a computed or `#`-private field key needs the computed-key and private-buffer
/// paths, so such a class keeps the degraded body.
/// Whether the record files a **body** for a class with no declared constructor.
///
/// [`implicit_constructor_of_class`] is the whole decision: `None` keeps the degraded body
/// (`push_implicit_constructor` files a bodyless method item), so only `Some` has code and
/// therefore a [`super::deps::string_groups`] group of its own.
pub(crate) fn implicit_constructor_is_modelled(class: &aim::ClassDeclaration) -> bool {
    implicit_constructor_of_class(class).is_some()
}

fn implicit_constructor_of_class(class: &aim::ClassDeclaration) -> Option<ImplicitConstructor<'_>> {
    let mut fields = Vec::new();
    for member in &class.members {
        match member {
            aim::ClassElement::Property(property) => {
                // A `#`-private instance field turns `needInstanceInitializer_` on
                // (`ir/base/classDefinition.cpp:484-515`), and the constructor would have to
                // run that initializer through `callruntime.callinit`
                // (`compiler/core/function.cpp:216-231`, `ir/expressions/callExpression.cpp:122-134`).
                // This batch does not emit that sequence.
                if property.key.starts_with('#') && !property.is_static {
                    return None;
                }
                // `Transformer::VisitInstanceProperty` takes an instance property that is
                // neither static nor a private identifier and that has a value
                // (`transformer.cpp:691-693`).
                if property.is_static || property.init.is_none() {
                    continue;
                }
                // A computed key needs the transformer's extra key statement and an
                // element-access store (`transformer.cpp:727-731`); only the named form is
                // lowered here.
                if property.computed {
                    return None;
                }
                let Some(init) = property.init.as_ref() else {
                    continue;
                };
                fields.push((property.key.as_str(), init));
            }
            // A `#`-private instance method also turns the instance initializer on
            // (`ir/base/classDefinition.cpp:508-515`).
            aim::ClassElement::Method(method)
                if !method.is_static && method.key.starts_with('#') =>
            {
                return None;
            }
            // An auto-accessor is lowered to a private backing field by
            // `Transformer::ProcessAutoAccessorProperty` (`transformer.cpp:847-885`), so the
            // same instance-initializer path applies. `AccessorProperty` carries no static
            // flag, so every accessor keeps the body degraded.
            aim::ClassElement::Accessor(_) => return None,
            _ => {}
        }
    }
    Some(ImplicitConstructor {
        derived: class.extends.is_some(),
        fields,
    })
}

fn declaration_methods<'a>(
    declaration: &'a aim::Declaration,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    match declaration {
        aim::Declaration::Function(function) => {
            // An overload signature / ambient declaration is never a record method item
            // (`binder/binder.cpp:837-839`, `compiler/core/compileQueue.cpp:478`).
            if !mangle::function_is_bound(function) {
                return;
            }
            let before = methods.len();
            push_source(
                function.name.clone(),
                function.body.as_ref(),
                body::Header::new(&function.params, function.is_async, function.is_generator),
                Some(&function.params),
                None,
                &mut Enclosing::default(),
                kind_function(
                    function.is_async,
                    function.is_generator,
                    false,
                    function.directives.concurrent,
                    function.directives.sendable,
                ),
                methods,
                report,
            );
            // The module entry's hoist names this method (`definefunc`); the key is the AIM
            // node the declaration is, the same way a closure is keyed. `push_source` appends
            // the function first and its hoisted closures after it, so the function is the
            // entry at `before`, not `last`.
            if methods.len() > before && methods[before].name == function.name {
                methods[before].declaration_node =
                    Some(function as *const aim::FunctionDeclaration as usize);
            }
        }
        aim::Declaration::Class(class) => class_methods(class, &class.name, methods, report),
        aim::Declaration::Variable(declaration) => {
            count(report, "module-variable");
            // A module-level (or namespace-level) declaration's initializer can hold a
            // closure: `const cfg = { run: () => {} }` at module scope is compiled by
            // `func_main_0`, which names it with `definefunc`. The binder files it like any
            // other function (see `mangle::nested_functions_in_declaration`), so the flattened
            // method list must carry it too or the two walks stop aligning.
            let mut chain = Enclosing::default();
            for nested in mangle::nested_functions_in_declaration(declaration) {
                push_closure(nested, &mut chain, methods, report);
            }
        }
        // An enum's own scope is one record method (`#%#Color`); its members are not methods.
        aim::Declaration::Enum(declaration) => {
            push_enum_source(declaration, methods, report);
        }
        // `VisitTsModuleDeclaration` (`parser/transformer/transformer.cpp:2052-2066`): the
        // namespace is an IIFE, and its members are method items under it.
        aim::Declaration::Namespace(namespace) => push_namespace_source(namespace, methods, report),
        aim::Declaration::Using(_) => count(report, "module-using"),
    }
}

fn class_methods<'a>(
    class: &'a aim::ClassDeclaration,
    scope_name: &str,
    methods: &mut Vec<FlatMethod<'a>>,
    report: &mut LowerReport,
) {
    // `ProcessNodeInStaticInitializer` binds the static initializer before the constructor and
    // before the members (`binder/binder.cpp:644`), so `mangle` registers it first and the
    // record files its method item first.
    if let Some(static_init) = mangle::static_initializer(class) {
        push_static_initializer(static_init, methods, report);
    }
    // `Binder::BuildClassDefinition` resolves `classDef->Ctor()` before it walks the body
    // (`binder/binder.cpp:649-651`); a class that declares no constructor gets the parser's
    // implicit one (`ParserImpl::CreateImplicitMethod`, `parser/parserImpl.cpp:3182-3250`),
    // which the record still files (`#~@0=#BaseThing`). The constructor is therefore always
    // the class's first filed member, and it is the scope a public instance property's
    // initializer is bound in.
    let constructor = class.members.iter().find_map(|member| match member {
        aim::ClassElement::Method(method)
            if matches!(method.kind, aim::MethodKind::Constructor) =>
        {
            Some(method)
        }
        _ => None,
    });
    let ctor_frame = match constructor {
        Some(method) => {
            let before = methods.len();
            push_method_source(
                method_name(method),
                method.body.as_ref(),
                method_header(method, Some(class.extends.is_some())),
                Some(class),
                KIND_NONE,
                methods,
                report,
            );
            // The class declaration names this member's method item; the key is the AIM node,
            // because the recorded name is `mangle`'s.
            if methods.len() > before && methods[before].name == method_name(method) {
                methods[before].member_node = Some(method as *const aim::MethodDefinition as usize);
                methods[before].expected_property_count = class_expected_property_count(class);
            }
            body::EnclosingFrame {
                params: Some(&method.params),
                body: method.body.as_ref(),
                expression: None,
                has_this: true,
                // The transformer files this class's instance-property initialisers in the
                // constructor's scope and moves their statements into its body
                // (`binder/binder.cpp:860-872`), so the constructor's env holds what they
                // capture even though AIM's constructor body does not contain them.
                moved_from: Some(&class.members),
                from_moved_initializer: false,
            }
        }
        None => {
            let before = methods.len();
            push_implicit_constructor(
                scope_name,
                false,
                implicit_constructor_of_class(class),
                methods,
                report,
            );
            if methods.len() > before {
                methods[before].expected_property_count = class_expected_property_count(class);
            }
            body::EnclosingFrame {
                params: None,
                body: None,
                expression: None,
                has_this: true,
                // An implicit constructor has no AIM body to model, so its scope stays unknown
                // and the frame refuses as before.
                moved_from: None,
                from_moved_initializer: false,
            }
        }
    };
    // The transformer moves a public instance property's initializer into the constructor body
    // (`binder/binder.cpp:860-872`: the TS branch for a key that is neither static nor
    // `#`-private enters `Helpers::GetContainingConstructor`'s scope and resolves the whole
    // node there). The moved store reads `this.<key> = <value>`, whose left side is not a bare
    // identifier, so `GetName(ASSIGNMENT_EXPRESSION)` (`util/helpers.cpp:471-491`, `:531-539`)
    // names the function with the empty string -- the name the reference files
    // (`#~@2=@2*#`). The initializers sit at the top of the constructor body, so their scopes
    // are resolved before the constructor's own statements.
    for member in &class.members {
        let aim::ClassElement::Property(property) = member else {
            continue;
        };
        if property.is_static || property.key.starts_with('#') {
            continue;
        }
        let Some(init) = &property.init else {
            continue;
        };
        // The constructor is the enclosing frame: the moved initializer runs in its body, so
        // a name the closure does not bind resolves through the constructor's own scope.
        let mut chain = Enclosing {
            // The move's own boundary: the initialiser's nodes keep their `ClassProperty`
            // parent, so an arrow inside one never reaches the constructor for
            // `Helpers::GetContainingConstructor` -- it gets no super-call guard
            // (`util/helpers.cpp:318-335`, `ir/expressions/thisExpression.cpp:43-46`).
            frames: vec![body::EnclosingFrame {
                from_moved_initializer: true,
                ..ctor_frame
            }],
            classes: vec![Some(class)],
        };
        for nested in mangle::nested_functions_in_expression(init) {
            push_closure(nested, &mut chain, methods, report);
        }
    }
    if let Some(method) = constructor {
        if let Some(body) = &method.body {
            push_closures(
                Some(body),
                ctor_frame,
                Some(class),
                &mut Enclosing::default(),
                methods,
                report,
            );
        }
    }
    for member in &class.members {
        let aim::ClassElement::Method(method) = member else {
            // A class's own field, accessor or static block is never a method of the record;
            // a field's initializer functions were filed above under the constructor.
            match member {
                aim::ClassElement::Property(_) => count(report, "class-field"),
                aim::ClassElement::Accessor(_) => count(report, "class-accessor"),
                aim::ClassElement::StaticBlock(_) => count(report, "class-static-block"),
                aim::ClassElement::Method(_) => {}
            }
            continue;
        };
        if matches!(method.kind, aim::MethodKind::Constructor) {
            continue;
        }
        // An abstract member or an overload signature is never a record method item
        // (`binder/binder.cpp:837-839`, `ir/base/classDefinition.cpp:159-167`).
        if !mangle::method_is_bound(method) {
            continue;
        }
        if method.computed {
            count(report, "computed-method");
            continue;
        }
        let before = methods.len();
        push_source(
            method_name(method),
            method.body.as_ref(),
            method_header(method, Some(class.extends.is_some())),
            Some(&method.params),
            Some(class),
            &mut Enclosing::default(),
            kind_method(method.is_async, method.is_generator),
            methods,
            report,
        );
        // The class declaration names this member's method item; the key is the AIM node,
        // because the recorded name is `mangle`'s.
        if methods.len() > before && methods[before].name == method_name(method) {
            methods[before].member_node = Some(method as *const aim::MethodDefinition as usize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::backend::abc::reader::AbcFile;
    use crate::aim::backend::abc::writer::write_program;
    use crate::aim::node as aim;
    use crate::build::lower::ets2aim::frontend::legacy as frontend;
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    /// `ModuleScope::AddBinding` files an `interface` as a `LocalVariable`
    /// (`binder/scope.cpp:782-784`) and a type alias through its `default:` arm (`:785-793`);
    /// `FunctionRegScope` then gives every non-captured local a register
    /// (`compiler/core/regScope.cpp:112-119`). Both therefore take a module-scope register even
    /// though no instruction ever names them — the `animation-span` reference body is one
    /// register wider because of its `interface`.
    #[test]
    fn an_interface_takes_a_module_scope_register() {
        let file =
            aim_file("interface Shape { kind: string; }\ntype Alias = number;\nlet value = 1;\n");
        let (slots, registers, sendable) = module_scope_tables(&file);
        assert!(
            sendable.is_empty(),
            "no sendable declaration, so the sendable env has no slots"
        );
        assert!(
            slots.is_empty(),
            "nothing is captured, so the module env has no slots"
        );
        let names: Vec<&str> = registers.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            vec!["#Alias", "#Shape", "value"],
            "`FunctionRegScope` walks `Bindings()` in name order; a TS-only declaration is filed under `#` + name (`binder::TSBinding::TS_PREFIX`, `binder/tsBinding.h:40`)"
        );
    }

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    /// `func_main_0`'s `local_variable_debug` carries the class name from **two** scopes when
    /// neither binding is captured: the module scope's own binding and the class definition's
    /// scope (`GenScopeVariableInfo` walks `variableDebugInfo` in construction order,
    /// `compiler/core/emitter/emitter.cpp:532-582`; a scope's entries are its `Bindings()` in
    /// name order, `binder/scope.h:52`).
    #[test]
    fn func_main_0_lists_the_class_name_from_the_class_scope() {
        let (program, _) =
            record_of("class Point {\n  x: number = 0;\n}\nconst point = new Point();\n");
        let entry = class_of(&program, DESCRIPTOR)
            .methods
            .iter()
            .find(|method| method.name == "func_main_0")
            .expect("the module entry");
        assert_eq!(
            entry.local_variable_debug,
            vec![
                String::from("4funcObj"),
                String::from("4newTarget"),
                String::from("Point"),
                String::from("point"),
                String::from("this"),
                String::from("Point"),
            ]
        );
    }

    /// A captured module-scope class binding is `LexicalBound()` and the producer drops it
    /// (`compiler/core/emitter/emitter.cpp:546-553`); the class scope's own `ConstDecl` of the
    /// same name is a different variable and stays.
    #[test]
    fn a_captured_class_binding_is_dropped_only_in_the_module_scope() {
        let (program, _) =
            record_of("class Branch {}\nregisterNamedRoute(() => new Branch(), '');\n");
        let entry = class_of(&program, DESCRIPTOR)
            .methods
            .iter()
            .find(|method| method.name == "func_main_0")
            .expect("the module entry");
        let names: Vec<&str> = entry
            .local_variable_debug
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(names, vec!["4funcObj", "4newTarget", "this", "Branch"]);
    }
    const DESCRIPTOR: &str = "L&entry/src/main/ets/pages/Index&;";

    fn aim_file(source: &str) -> aim::AimFile {
        let alloc = Allocator::default();
        let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
        assert!(
            !parsed.panicked && parsed.errors.is_empty(),
            "the test source must parse cleanly: {:?}",
            parsed.errors
        );
        let ctx = frontend::LowerCtx::new(source);
        frontend::lower_program(&ctx, &parsed.program)
    }

    fn record_of(source: &str) -> (SkeletonProgram, LowerReport) {
        let lowered = lower_record(&aim_file(source), RECORD).expect("lowering succeeds");
        (lowered.program, lowered.report)
    }

    fn class_of<'a>(program: &'a SkeletonProgram, name: &str) -> &'a SkeletonClass {
        program
            .classes
            .iter()
            .find(|class| class.name == name)
            .unwrap_or_else(|| panic!("no class {name}"))
    }

    fn scope_of(program: &SkeletonProgram) -> Vec<String> {
        match &program.literals[0] {
            SkeletonLiteral::Tagged(array) => array
                .values
                .iter()
                .filter_map(|value| match value {
                    super::super::literal::LiteralValue::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
            SkeletonLiteral::Module(_) => panic!("literal 0 is not scopeNames"),
        }
    }

    fn module_of(program: &SkeletonProgram) -> &ModuleRecord {
        match &program.literals[1] {
            SkeletonLiteral::Module(record) => record,
            SkeletonLiteral::Tagged(_) => panic!("literal 1 is not the module record"),
        }
    }

    const SOURCE: &str = r#"
const DOMAIN = 1;
function helper(a: number): string {
    return '';
}
class Holder {
    private value: number = 0;
    constructor() {}
    get current(): number {
        return this.value;
    }
    set current(next: number) {
        this.value = next;
    }
    run(): void {
        [1].forEach((item) => item);
    }
}
export default class Page extends Holder {}
"#;

    #[test]
    fn one_source_file_lowers_to_exactly_one_record_class() {
        let (program, report) = record_of(SOURCE);
        assert_eq!(program.classes.len(), 1, "one class item per source file");
        assert_eq!(program.classes[0].name, DESCRIPTOR);
        assert_eq!(program.classes[0].access_flags, ACC_PUBLIC);
        assert_eq!(report.classes, 1);
        assert_eq!(report.fields, 6);
    }

    #[test]
    fn the_six_fields_are_the_measured_six() {
        let (program, _) = record_of(SOURCE);
        let class = class_of(&program, DESCRIPTOR);
        let names: Vec<&str> = class.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "pkgName@entry",
                "isCommonjs",
                "hasTopLevelAwait",
                "isSharedModule",
                "scopeNames",
                "moduleRecordIdx",
            ]
        );
        // `u8` for the four flags, `u32` for the two offsets: that is what puts the field
        // types at class-region indexes 0 and 1, which is what the reference shows.
        assert_eq!(
            class
                .fields
                .iter()
                .map(|f| f.type_code)
                .collect::<Vec<u8>>(),
            vec![TYPE_U8, TYPE_U8, TYPE_U8, TYPE_U8, TYPE_U32, TYPE_U32]
        );
        assert!(class.fields.iter().all(|f| f.access_flags == 0));
        assert_eq!(class.fields[0].value, Some(FieldValue::Int(0)));
        assert_eq!(class.fields[1].value, Some(FieldValue::Int(0)));
        assert_eq!(class.fields[2].value, Some(FieldValue::Int(0)));
        assert_eq!(class.fields[3].value, Some(FieldValue::Int(0)));
        assert_eq!(class.fields[4].value, Some(FieldValue::LiteralArray(0)));
        assert_eq!(class.fields[5].value, Some(FieldValue::LiteralArray(1)));
    }

    #[test]
    fn the_pkg_name_field_names_its_module() {
        let lowered =
            lower_record(&aim_file(SOURCE), "mylib/src/main/ets/index").expect("lowering succeeds");
        let class = class_of(&lowered.program, "L&mylib/src/main/ets/index&;");
        assert_eq!(class.fields[0].name, "pkgName@mylib");
    }

    #[test]
    fn scope_names_are_the_scopes_whose_full_name_was_materialised() {
        let (program, _) = record_of(SOURCE);
        // Not a list of module bindings: `scopeNames` is the map `Scope::OptimizeSelfScopeName`
        // fills, so an entry exists exactly for a scope whose full name was needed *and* whose
        // `@<hex slot>` form is shorter. `helper` has no nested scope and therefore never
        // materialises a name; `Holder` takes slot 0 when its first method binds, `run` slot 1
        // when the arrow inside it binds, `Page` slot 2 (its implicit constructor is the only
        // thing that asks for the name). `const DOMAIN` is never a scope.
        assert_eq!(
            scope_of(&program),
            vec![
                String::from("Holder"),
                String::from("run"),
                String::from("Page"),
            ]
        );
    }

    #[test]
    fn a_method_without_a_nested_function_does_not_name_one() {
        let (program, _) = record_of(
            r#"
class Plain {
    first(): void {}
    run(): void {
        const local = () => 1;
        local();
    }
}
"#,
        );
        assert_eq!(
            scope_of(&program),
            vec![String::from("Plain"), String::from("run")]
        );
    }

    #[test]
    fn the_records_literals_are_allocated_in_the_producers_compile_order() {
        // The producer takes a literal index while a body is **compiled**
        // (`AddLiteralBuffer`, `compiler/core/pandagen.cpp:306-312`), and it compiles bodies in
        // the order its job queue hands them out: `CompileFuncQueue::Schedule` appends the
        // module-record job last (`compiler/core/compileQueue.cpp:382-402`) and
        // `WorkerQueue::Consume` takes `jobs_[--jobsCount_]` (`util/workerQueue.cpp:81-83`), so
        // with the default `--function-threads 0` (`aot/options.cpp:374`) the queue runs
        // **backwards** and `func_main_0` -- bound before the AST walk
        // (`binder/binder.cpp:189`) -- compiles last. Inside one function the entry env is
        // allocated after the body (`compiler/core/function.cpp:298-310`), so `func_main_0`'s
        // own buffer comes after the class buffers its body created.
        let (program, _) = record_of(
            r#"
let shared = 1;
class Captured {
    first(p: number): number {
        const use = () => p;
        return use() + shared;
    }
    second(q: number): number {
        const use = () => q;
        return use();
    }
}
"#,
        );
        let class = class_of(&program, DESCRIPTOR);
        let names: Vec<Vec<String>> = class
            .literals
            .iter()
            .map(|&index| program.literals[index].names())
            .collect();
        assert_eq!(
            names.len(),
            6,
            "scopeNames, moduleRecord, two envs, one class buffer, one entry env: {names:?}"
        );
        // `scopeNames` and the module record take 0 and 1 (`emitter.cpp:686`/`:784`, then
        // `CompileModuleRecordJob::Run`, `compileQueue.cpp:52-60`).
        assert_eq!(
            names[0],
            vec![
                String::from("Captured"),
                String::from("first"),
                String::from("second"),
            ]
        );
        assert!(
            names[1].is_empty(),
            "this module has no imports: {:?}",
            names[1]
        );
        // `second` is bound after `first`, so it is compiled *before* it.
        assert_eq!(names[2], vec![String::from("q")]);
        assert_eq!(names[3], vec![String::from("p")]);
        // The class buffer is created by `func_main_0`'s class statement
        // (`ir/base/classDefinition.cpp:402`), i.e. before its own entry env.
        assert_eq!(
            names[4],
            vec![String::from("first"), String::from("second")]
        );
        // The module scope's own lexical env, allocated when `func_main_0` finishes its body.
        assert_eq!(names[5], vec![String::from("shared")]);
    }

    #[test]
    fn every_module_function_and_class_method_is_flattened_onto_the_record() {
        let (program, report) = record_of(SOURCE);
        let class = class_of(&program, DESCRIPTOR);
        let names: Vec<&str> = class.methods.iter().map(|m| m.name.as_str()).collect();
        // Filed names, not source names: the module function keeps `#*#`, the class takes slot
        // 0 (`Holder`), `Page` slot 2, the get/set pair is told apart by `^1`, the arrow inside
        // `run` is its own method, and the module entry is `func_main_0`.
        assert_eq!(
            names,
            vec![
                "#*#helper",
                "#~@0=#Holder",
                "#~@0>#current",
                "#~@0>#current^1",
                "#~@0>#run",
                "#~@0>@1*#",
                "#~@2=#Page",
                "func_main_0",
            ]
        );
        assert!(class
            .methods
            .iter()
            .all(|m| m.access_flags & 0x0008 == 0x0008 && m.code.is_some()));
        assert_eq!(report.methods, 8);
        assert_eq!(report.bodies, 8);
        assert_eq!(report.mangled_collisions, 0);
        assert_eq!(report.mangle_mismatch, 0);
        // A class's fields and accessors are members of the class buffer, not of the record.
        assert_eq!(report.skipped.get("class-field"), Some(&1));
    }

    #[test]
    fn a_class_property_arrow_is_filed_on_the_constructor() {
        // The transformer moves a public instance property's initializer into the constructor
        // body (`binder/binder.cpp:860-872`), so the moved arrow and the declarator inside it are
        // record methods of the class, filed under the constructor (`#~@0=@0*#`,
        // `#~@0=@0**#inner`); the names come from `mangle`, so the two walks have to agree
        // (`report.mangle_mismatch == 0`).
        let (program, report) =
            record_of("class Holder { title = (g: string) => { const inner = () => 1; }; }");
        let class = class_of(&program, DESCRIPTOR);
        let names: Vec<&str> = class.methods.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "#~@0=#Holder",
                "#~@0=@0*#",
                "#~@0=@0**#inner",
                "func_main_0",
            ]
        );
        assert_eq!(report.mangle_mismatch, 0);
        assert_eq!(report.methods, 4);
        assert_eq!(report.bodies, 4);
    }

    #[test]
    fn a_flattened_collision_is_counted_not_dropped() {
        let (program, report) = record_of(
            r#"
class A {
    run(): void {}
}
class B {
    run(): void {}
}
"#,
        );
        assert_eq!(report.flattened_collisions, 1);
        // Two `run` methods in the source, and two method items on the record: the class slot
        // is what tells them apart, so neither is dropped.
        assert_eq!(
            class_of(&program, DESCRIPTOR)
                .methods
                .iter()
                .filter(|m| m.name.ends_with(">#run"))
                .count(),
            2
        );
    }

    #[test]
    fn the_module_record_lists_requests_imports_and_exports() {
        let (program, _) = record_of(
            r#"
import { a, b as c } from '../common/util';
import Default from '@ohos.app.ability.UIAbility';
import * as all from '@ohos.hilog';
export class Shown {}
export { a as alias } from '../common/util';
export * from './extra';
export default function Main(): void {}
"#,
        );
        let module = module_of(&program);
        assert_eq!(
            module.requests,
            vec![
                String::from("@normalized:N&&&entry/src/main/ets/common/util&"),
                String::from("@ohos:app.ability.UIAbility"),
                String::from("@ohos:hilog"),
                String::from("@normalized:N&&&entry/src/main/ets/pages/extra&"),
            ]
        );
        assert_eq!(
            module.regular,
            vec![
                (String::from("Default"), String::from("default"), 1),
                (String::from("a"), String::from("a"), 0),
                (String::from("c"), String::from("b"), 0),
            ]
        );
        assert_eq!(module.namespace, vec![(String::from("all"), 2)]);
        assert_eq!(
            module.local_exports,
            vec![
                (String::from("Main"), String::from("default")),
                (String::from("Shown"), String::from("Shown")),
            ]
        );
        assert_eq!(
            module.indirect_exports,
            vec![(String::from("alias"), String::from("a"), 0)]
        );
        assert_eq!(module.star_exports, vec![3]);
    }

    #[test]
    fn the_record_writes_and_reads_back_as_the_product_shape() {
        let (program, _) = record_of(SOURCE);
        let bytes = write_program(&program).expect("the record program writes");
        let file = AbcFile::parse(&bytes).expect("its own bytes parse");
        assert_eq!(file.header.num_classes, 1);
        let invariants = file.verify();
        assert_eq!(invariants.failures(), Vec::<String>::new());

        let records = file.records().expect("records decode");
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.name, DESCRIPTOR);
        assert_eq!(
            record.field_names(),
            vec![
                "pkgName@entry",
                "isCommonjs",
                "hasTopLevelAwait",
                "isSharedModule",
                "scopeNames",
                "moduleRecordIdx",
            ]
        );
        assert_eq!(record.int_value("pkgName@entry"), Some(0));
        assert_eq!(record.int_value("isSharedModule"), Some(0));
        assert_eq!(
            record.scope_name_strings(),
            vec![
                String::from("Holder"),
                String::from("run"),
                String::from("Page"),
            ]
        );
        assert_eq!(record.module_record.as_ref(), Some(module_of(&program)));
    }

    /// `VisitTsModuleDeclaration` (`parser/transformer/transformer.cpp:2052-2066`): a
    /// namespace is the IIFE method `#&#Utils` plus one method item per member
    /// (`#&@0*#size`), the module entry defines and calls the IIFE with `Utils || (Utils = {})`,
    /// and the IIFE body installs the exported member with `stobjbyname "size"`.
    #[test]
    fn a_namespace_is_an_iife_the_module_entry_calls() {
        // `probe` reads `Utils`, so the namespace object is captured into the module env
        // (`VariableScope::NeedLexEnv`, `binder/scope.h:566-569`): the entry's load is the
        // `ldlexvar` the reference's `func_main_0` carries.
        let file = aim_file(
            "namespace Utils {\n    export function size(): number { return 1; }\n}\n\
             function probe(): number { return Utils.size(); }\n",
        );
        let lowered = lower_record(&file, RECORD).expect("lowering succeeds");
        let class = &lowered.program.classes[0];
        let names: Vec<&str> = class
            .methods
            .iter()
            .map(|method| method.name.as_str())
            .collect();
        assert!(names.contains(&"#&#Utils"), "{names:?}");
        assert!(names.contains(&"#&@0*#size"), "{names:?}");
        let iife = class
            .methods
            .iter()
            .find(|method| method.name == "#&#Utils")
            .expect("the namespace's IIFE");
        assert_eq!(iife.outcome, Some("namespace"));
        let entry = class
            .methods
            .iter()
            .find(|method| method.name == "func_main_0")
            .expect("the module entry");
        assert_eq!(
            entry.outcome,
            Some("module-entry"),
            "{:?}",
            lowered.report.body_degraded
        );
        let mnemonics = |code: &crate::aim::backend::abc::writer::SkeletonCode| -> Vec<String> {
            crate::aim::backend::abc::isa::decode_stream(&code.instructions)
                .expect("the body decodes")
                .iter()
                .map(|instruction| String::from(instruction.mnemonic()))
                .collect()
        };
        let entry_code = entry.code.as_ref().expect("the entry has a body");
        let entry_mnemonics = mnemonics(entry_code);
        assert!(
            entry_mnemonics
                .windows(4)
                .any(|window| window == ["definefunc", "sta", "ldlexvar", "sta"]),
            "{entry_mnemonics:?}"
        );
        assert!(
            entry_mnemonics.contains(&String::from("callarg1")),
            "{entry_mnemonics:?}"
        );
        let iife_code = iife.code.as_ref().expect("the IIFE has a body");
        let iife_mnemonics = mnemonics(iife_code);
        assert!(
            iife_mnemonics.contains(&String::from("stobjbyname")),
            "{iife_mnemonics:?}"
        );
    }
    /// A namespace body keeps its exported members' declarations inside the IIFE: the
    /// transformer leaves `export const X` / `export function size` as declarations of the
    /// synthesised function body (`VisitTsModuleDeclaration`,
    /// `parser/transformer/transformer.cpp:2052-2066`; `VisitExportNamedVariable`,
    /// `:1815-1847`), so the binder files them as `LocalVariable`s of that function scope and
    /// `GenScopeVariableInfo` lists them (`compiler/core/emitter/emitter.cpp:532-582`).
    /// `HandleFunctionLocalVariables` then creates each name's string in the function phase
    /// (`runtime_core/assembler/assembly-emitter.cpp:979-1001`), before the page's literal
    /// arrays.
    #[test]
    fn a_namespace_exported_member_is_a_debug_variable_of_the_iife() {
        let (program, _) = record_of(
            "namespace Host {\n  export const X: number = 1;\n}\n\
             namespace Utils {\n  export function size(): number {\n    return 1;\n  }\n}\n",
        );
        let iife = |name: &str| {
            class_of(&program, DESCRIPTOR)
                .methods
                .iter()
                .find(|method| method.name == name)
                .unwrap_or_else(|| panic!("no method {name}"))
                .local_variable_debug
                .clone()
        };
        assert_eq!(
            iife("#&#Host"),
            vec![
                String::from("4funcObj"),
                String::from("4newTarget"),
                String::from("Host"),
                String::from("X"),
                String::from("this"),
            ]
        );
        assert_eq!(
            iife("#&#Utils"),
            vec![
                String::from("4funcObj"),
                String::from("4newTarget"),
                String::from("Utils"),
                String::from("size"),
                String::from("this"),
            ]
        );
    }

    /// P6 (`aim::pass::imports`) lowers a binding the final code never reads, and the record
    /// builder honours the node: such a binding takes no `regular` entry and no index
    /// (`parser/module/sourceTextModuleRecord.cpp:175-201`). The printed text used to say this by
    /// splitting the statement into a value clause and an `import type` clause
    /// (`D11-DESIGN.md` §3.3 P6); the node says it now.
    #[test]
    fn a_binding_the_final_code_never_reads_takes_no_regular_entry() {
        fn regular_entries(file: &aim::AimFile) -> Vec<String> {
            let mut report = LowerReport::default();
            let module = module_record(file, RECORD, &mut report);
            module
                .regular
                .iter()
                .map(|(local, _, _)| local.clone())
                .collect()
        }

        let mut file = aim_file("import { A, B } from './m';\nA();\n");
        assert_eq!(
            regular_entries(&file),
            vec![String::from("A"), String::from("B")],
            "the front end spells both bindings as values"
        );
        crate::aim::pass::imports::settle(&mut file);
        assert_eq!(
            regular_entries(&file),
            vec![String::from("A")],
            "P6 lowered `B`: no value position in the final code names it"
        );
    }
}
