// process stage: `ets_checker.js` — the pass that decides a file is not provably correct.
//
// The reference builds one TypeScript program per module, runs `doArkTSLinter` over it and then
// prints `getSyntacticDiagnostics() + getSemanticDiagnostics()` as `ArkTS:ERROR` / `ArkTS:WARN`.
// That pass is why a file with `let x: any` or with `"three"` assigned to a `number` never
// reaches a package. hvolt compiles through oxc and es2abc with no type checker, so until now
// such a file built successfully and failed on the device instead.
//
// What is implemented here is a subset, and the subset is named rather than implied:
//
// * `arkts-no-any-unknown` (code 10605008): every type annotation that names `any` or `unknown`.
//   The rule is positional — it fires on the type, not on the value — so it needs no inference.
// * literal-to-primitive assignment (code 10505001): a property declared with a primitive type
//   keyword whose initialiser is a literal of a different primitive type. This is the first
//   slice of the reference's assignability check, not the check: a value that is a call, an
//   identifier, or a non-primitive type is not judged here, and stays a false negative until the
//   inference it needs exists.
//
// Everything else the reference reports — implicit `any`, member existence, argument counts,
// generics — is still missing. A file that passes here is "no diagnostic hvolt can produce yet",
// not "clean under the reference".
//
// Measured on `fixtures/type-error` (2026-11-20): the reference reports
//   10505001 `ets/pages/Index.ets:4:11 Type 'string' is not assignable to type 'number'.`
//   10605008 `ets/pages/Index.ets:6:20 Use explicit types instead of "any", "unknown" (arkts-no-any-unknown)`
// and these two positions are what the rules below reproduce.

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Argument, CallExpression, CatchClause, Class, ClassElement, Decorator, Expression,
    FormalParameter, Function, FunctionBody, ImportDeclaration, ImportDeclarationSpecifier,
    MethodDefinition, MethodDefinitionKind, ModuleExportName, NewExpression, ObjectExpression,
    ObjectProperty, ObjectPropertyKind, Program, PropertyDefinition, PropertyKey, ReturnStatement,
    Statement, TSConditionalType, TSConstructSignatureDeclaration, TSConstructorType,
    TSEnumDeclaration, TSIndexSignature, TSMappedType, TSType, TSTypeAnnotation, TSTypeAssertion,
    TSTypeLiteral, TSTypeName, TSTypeQuery, TSTypeReference, ThisExpression, UnaryOperator,
    VariableDeclaration, VariableDeclarationKind, VariableDeclarator,
};
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

mod helpers;
mod rules;
mod text;

use crate::build::compile::ets_source_map::LineIndex;
use helpers::ast_walk::*;
use helpers::decl::*;
use helpers::line_text::*;
use helpers::messages::*;
use helpers::misc::*;
use helpers::state::*;
use rules::*;
use text::*;

#[cfg(test)]
pub(crate) use helpers::misc::check_with_declarations;

pub(crate) use helpers::misc::check_with_imports;

pub(crate) use helpers::state::{
    enabled, kit_member_module, set_builtin_style_tables, set_component_attributes,
    set_dialog_options, set_extend_styles, set_external_components, set_global_declarations,
    set_kit_members, set_primitive_members, set_resource_names, set_system_module_symbols,
    set_system_module_values, set_system_modules, took_file_level_linter,
};

/// One diagnostic, in the form both the console and `scripts/oracle/diagnostics.py` read:
/// `<severity> <code> <file>:<line>:<col> <message>`.
pub(crate) struct Diagnostic {
    pub(crate) severity: &'static str,
    /// The reference's console error code (`10605008`), or `-` when it prints none.
    pub(crate) code: &'static str,
    pub(crate) file: String,
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) message: String,
}

impl Diagnostic {
    pub(crate) fn line(&self) -> String {
        if std::env::var("HVOLT_OBJ_TRACE").is_ok()
            && self.message.contains("arkts-no-untyped-obj-literals")
        {
            eprintln!(
                "[obj] {}:{} {}\n{}",
                self.file,
                self.line,
                self.column,
                std::backtrace::Backtrace::force_capture()
            );
        }
        // A diagnostic the reference reports against the whole file (`10905231`, `10905402`) has
        // no line or column; both are zero and print as `-`, the form `diagnostics.py` documents.
        let line = if self.line == 0 {
            "-".to_string()
        } else {
            self.line.to_string()
        };
        let column = if self.column == 0 {
            "-".to_string()
        } else {
            self.column.to_string()
        };
        format!(
            "{} {} {}:{}:{} {}",
            self.severity, self.code, self.file, line, column, self.message
        )
    }
}

thread_local! {
    /// Every `@ohos.*` / `@system.*` module the installed SDK declares, published by the build
    /// once it has resolved the SDK (`stage/program.rs`, `SystemModules`). `None` until then: a module
    /// missing from a list that was never read is not a diagnostic.
    static SYSTEM_MODULES: std::cell::RefCell<Option<std::collections::HashSet<String>>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// Names the installed SDK declares globally. `None` until the build has resolved the SDK, and
    /// stays `None` when it found no declaration files: an SDK laid out differently must not turn
    /// every local class into a redeclaration.
    static GLOBAL_DECLARATIONS: std::cell::RefCell<Option<std::collections::HashSet<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// What the SDK says about ArkUI components: each one's own attribute names, the names every
/// component inherits, and the parents a component may be nested in.
#[derive(Default, Clone)]
pub(crate) struct ComponentTables {
    attributes: std::collections::HashMap<String, std::collections::HashSet<String>>,
    common: std::collections::HashSet<String>,
    parents: std::collections::HashMap<String, Vec<String>>,
    children: std::collections::HashMap<String, Vec<String>>,
}

thread_local! {
    /// Published by the build from the installed SDK (`ets_assemble::read_component_attributes`).
    static COMPONENT_ATTRIBUTES: std::cell::RefCell<Option<ComponentTables>> =
        const { std::cell::RefCell::new(None) };
}

/// The **JSON** side of the same metadata: what `build-tools/ets-loader/components/*.json`
/// says, which is a different set of names from the declarations above (ADR §6.4).
///
/// The reference keeps these as six JS values in `component_map.js`, and the two rules that read
/// them must not read the declarations instead: `10505001` is the declaration side's rule, and
/// P2 analysis §1.5 measures how far the two global sets are apart (56 names narrow, 208 wide).
///
/// | field | reference value | consumer |
/// |---|---|---|
/// | `buildin_style_names` | `BUILDIN_STYLE_NAMES` | `10905228` |
/// | `attrs` | `COMPONENT_MAP[c].attrs` | `10905360` |
/// | `has_attrs_key` | `!(!COMPONENT_MAP[c] \|\| !COMPONENT_MAP[c].attrs)` | `10905360` |
/// | `common` | `COMMON_ATTRS` (`components/common_attrs.json`) | `10905360` |
/// | `special` | `GESTURE_ATTRS` ∪ `TRANSITION_COMMON_ATTRS` ∪ `FOREACH_ATTRIBUTE` | `10905360` |
/// | `systemapi` | `COMPONENT_SYSTEMAPI_NAMES` | `10905228` (the exemption list) |
///
/// `attrs` keeps an entry for **every** component, including the nine whose JSON has no `attrs`
/// key at all (their set is empty). That is why `has_attrs_key` is a separate field: the
/// reference rejects every name — the shared tables included — for those nine, while a
/// component with `"attrs": []` (truthy in JS) still accepts the four shared tables.
#[derive(Default, Clone)]
pub(crate) struct BuiltinStyleTables {
    attrs: std::collections::HashMap<String, std::collections::HashSet<String>>,
    has_attrs_key: std::collections::HashSet<String>,
    common: std::collections::HashSet<String>,
    special: std::collections::HashSet<String>,
    buildin_style_names: std::collections::HashSet<String>,
    /// `COMPONENT_SYSTEMAPI_NAMES`: the attribute names the `systemApi: true` components lend,
    /// which `10905228` exempts. Derived from `components/*.json` (`systemApi`), so it is the
    /// JSON side's data even though the *rule* it serves sits next to the declaration rule.
    systemapi: std::collections::HashSet<String>,
}

thread_local! {
    /// Published by `ProgramModel::install` from the installed SDK
    /// (`ets_assemble::read_component_attributes`), beside `COMPONENT_ATTRIBUTES` and never
    /// merged with it: one table, one rule side (ADR §6.4).
    static BUILTIN_STYLE_TABLES: std::cell::RefCell<Option<BuiltinStyleTables>> =
        const { std::cell::RefCell::new(None) };
}

impl BuiltinStyleTables {
    /// `GESTURE_ATTRS` — a literal in the shipped `component_map.js`.
    const GESTURE_ATTRS: [&'static str; 3] = ["gesture", "parallelGesture", "priorityGesture"];
    /// `TRANSITION_COMMON_ATTRS` — likewise a literal.
    const TRANSITION_COMMON_ATTRS: [&'static str; 4] = ["slide", "translate", "scale", "opacity"];
    /// `FOREACH_ATTRIBUTE` — likewise a literal.
    const FOREACH_ATTRIBUTE: [&'static str; 1] = ["onMove"];

    /// The JSON side as one value, with `BUILDIN_STYLE_NAMES` derived here rather than at each
    /// read: the reference fills it in one place and both rules ask the same value.
    pub(crate) fn from_parts(
        attrs: std::collections::HashMap<String, std::collections::HashSet<String>>,
        has_attrs_key: std::collections::HashSet<String>,
        common: std::collections::HashSet<String>,
        systemapi: std::collections::HashSet<String>,
    ) -> Self {
        let special: std::collections::HashSet<String> = Self::GESTURE_ATTRS
            .iter()
            .chain(Self::TRANSITION_COMMON_ATTRS.iter())
            .chain(Self::FOREACH_ATTRIBUTE.iter())
            .map(|name| (*name).to_string())
            .collect();
        // `component_map.js` fills `BUILDIN_STYLE_NAMES` in two steps: the four tables first,
        // then `COMPONENT_MAP[e].attrs && COMPONENT_MAP[e].attrs.length && forEach(add)`.
        let mut buildin_style_names = common.clone();
        buildin_style_names.extend(special.iter().cloned());
        for names in attrs.values() {
            buildin_style_names.extend(names.iter().cloned());
        }
        Self {
            attrs,
            has_attrs_key,
            common,
            special,
            buildin_style_names,
            systemapi,
        }
    }

    /// `(BUILDIN_STYLE_NAMES, COMMON_ATTRS)` sizes — the 902 / 210 of the P2 analysis §1.3.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> (usize, usize) {
        (self.buildin_style_names.len(), self.common.len())
    }
}

/// A component's non-method members: name and the type text the reference prints for it.
pub(crate) type ExternalMembers = std::collections::HashMap<String, Vec<(String, String)>>;

/// 一个模块的资源名：`(kind, name)` 与 `rawfile` 下的相对路径。
type ModuleResources = (
    std::collections::HashSet<(String, String)>,
    std::collections::HashSet<String>,
);

// 资源名表是**进程级**的：发布在主线程，判定在编译工作线程里跑，thread_local 会让
// 工作线程看到空表，于是每个 `$r(…)` 都被判成缺失（`fixtures/resource-audit` 的 8:15）。
static RESOURCE_NAMES: std::sync::OnceLock<std::sync::RwLock<Option<ModuleResources>>> =
    std::sync::OnceLock::new();

// `@Extend(Text) function loud()` 定义在别的文件里时，用它的是页面而不是定义处：
// 表必须是进程级、并且由编译前的一次扫描填满（`fixtures/helper-export-default` 的
// `Text('loud').loud()` 参考侧无诊断）。
static EXTEND_STYLES: std::sync::OnceLock<std::sync::RwLock<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

thread_local! {
    /// Components the SDK declares outside the ArkUI component metadata: the `@Component struct`s
    /// under `hms/ets/api` that `external_component_map` covers.
    static EXTERNAL_COMPONENTS: std::cell::RefCell<Option<ExternalMembers>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// Members of the primitive types, published by the build from the TypeScript standard library
    /// the loader ships (`ets_assemble::read_primitive_members`).
    static PRIMITIVE_MEMBERS: std::cell::RefCell<
        Option<std::collections::HashMap<String, std::collections::HashSet<String>>>,
    > = const { std::cell::RefCell::new(None) };
}

impl ComponentTables {
    /// The four tables the SDK scan produced, as one value.
    ///
    /// The model owns the table (`stage/program.rs`) and hands it over here, so the fields stay
    /// private to this module: no rule can reach a table except through a query, and the storage
    /// below is written exactly once, by [`set_component_attributes`].
    ///
    /// `COMPONENT_SYSTEMAPI_NAMES` is **not** one of them any more: it is derived from
    /// `components/*.json`'s `systemApi`, so it belongs to the JSON side and travels in
    /// [`BuiltinStyleTables`] (P2 leftover 2, ADR §6.4). Its only reader, `10905228`, reads that
    /// side anyway.
    pub(crate) fn from_parts(
        attributes: std::collections::HashMap<String, std::collections::HashSet<String>>,
        common: std::collections::HashSet<String>,
        parents: std::collections::HashMap<String, Vec<String>>,
        children: std::collections::HashMap<String, Vec<String>>,
    ) -> Self {
        Self {
            attributes,
            common,
            parents,
            children,
        }
    }
}

thread_local! {
    /// Top-level names each `@ohos.*` / `@system.*` module's declaration file declares. An entry
    /// that is `None` means the file names everything (`export * from`), so nothing is reported.
    static SYSTEM_MODULE_SYMBOLS: std::cell::RefCell<
        Option<std::collections::HashMap<String, Option<std::collections::HashSet<String>>>>,
    > = const { std::cell::RefCell::new(None) };
    /// `typeof <module>` 的成员：每个系统模块在值空间里的名字（不含 interface/type）。
    static SYSTEM_MODULE_VALUES: std::cell::RefCell<
        Option<std::collections::HashMap<String, std::collections::HashSet<String>>>,
    > = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// `@kit.*` 聚合模块的成员 → 它实际来源的模块：`@kit.ArkTS` 的 `util` 来自
    /// `@ohos.util`。`typeof util` 的成员判定要按源模块的名字来
    /// （`fixtures/system-module-named-import` 的 4:19、5:22）。
    static KIT_MEMBERS: std::cell::RefCell<
        Option<std::collections::HashMap<String, std::collections::HashMap<String, String>>>,
    > = const { std::cell::RefCell::new(None) };
}

/// Utility types ArkTS does not carry. `Partial`/`Required`/`Readonly`/`Record` are the ones it
/// keeps (measured on `fixtures/arkts-utility-types`: `Required<…>` reports nothing at the type
/// name while `Exclude<…>` reports 10605138).
const UNSUPPORTED_UTILITY_TYPES: &[&str] = &[
    "Exclude",
    "Extract",
    "NonNullable",
    "Parameters",
    "ConstructorParameters",
    "ReturnType",
    "InstanceType",
    "ThisParameterType",
    "OmitThisParameter",
    "Uppercase",
    "Lowercase",
    "Capitalize",
    "Uncapitalize",
    "Awaited",
];

/// [`check_with_declarations`] 的树与 linter 两段（原样）。`validate_ui_syntax` 那批由外层补，
/// 理由见外层的注释。
/// One rule of the type checker.
///
/// A rule reports byte offsets, never line/column: the conversion lives in [`Checker::push`] and
/// nowhere else, so a rule that computes its own column would be the second implementation of it.
/// The tuple is `(offset, severity, code, message)`, matching `Checker::push`'s parameters.
// `id` names a rule in traces and in the failure message when a rule panics; nothing calls it
// yet, so the dead-code lint would fire. Drop this once the dispatch logs which rule ran.
#[allow(dead_code)]
pub(crate) trait ArktsRule {
    /// The ArkTS rule name (`arkts-no-new-target`), or a short slug for the tsc-side checks that
    /// the reference prints without a rule name.
    fn id(&self) -> &'static str;

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)>;
}

/// What a rule is allowed to read.
///
/// Deliberately narrow: `source` and the declaration tree. Anything a rule needs that is not here
/// (the UI view, the semantic tables) gets added when a rule actually needs it, so the struct stays
/// a description of real needs instead of a bag of everything the old inline blocks could reach.
pub(crate) struct CheckCtx<'a> {
    pub(crate) source: &'a str,
    pub(crate) program: &'a Program<'a>,
    /// The diagnostics this file has already reported, in the order they were pushed.
    ///
    /// One rule reads it: `class X extends <interface>` is only reported when the earlier
    /// `arkts-unique-names` pass did not already answer the same name (`10605004`), which is
    /// what keeps `fixtures/arkts-extends-interface-name` at its single line.
    pub(crate) out: &'a [Diagnostic],
    /// `Checker::lints`: the file is `.ets`, so the ArkTS rules apply at all.
    ///
    /// One rule keeps the `if checker.lints` its block sat in ([`SendableAsType`]) — that block
    /// was the only guard around it, and a plain `.ts` file must not report it.
    pub(crate) lints: bool,
    /// The return types of the declaration files this file imports — `Checker::declarations`,
    /// which is `FileModel::returns` copied once at construction.
    ///
    /// One rule reads it ([`DeclaredReturnAssignment`]): `const n: number = helper()` where the
    /// imported `helper` returns `string`.
    pub(crate) declarations: &'a [(String, String)],
    /// The line index for `source`.
    ///
    /// A rule iterates `ctx.line_index.lines()` to get `(offset, line)` instead of keeping its
    /// own `offset += line.len() + 1` prologue — that six-line prologue was copied 120 times
    /// across the checker.
    pub(crate) line_index: &'a LineIndex<'a>,
}

/// Every rule the dispatch inside `check_with_declarations_tree` runs, in the order the
/// diagnostics must come out: the oracle compares the console text line by line, so the order of
/// this slice is part of the output: it is the order the blocks sat in the function before they
/// moved here.
///
/// That dispatch lives inside the `"/pages/"` gate (`if checker.lints && file.contains("/pages/")`),
/// because every block these replace lived there. A rule the reference also reports outside a page
/// file belongs in [`ETS_RULES`] instead.
///
/// [`NamespaceAndImportPlacement`] is appended at the end: it is the last rule-shaped block
/// the page gate held (the only blocks after it there are the explicit `sendable_type_alias`
/// one and this dispatch), and no other rule emits its two codes (`10605150` / `10605114`), so
/// its place among the others cannot reorder any output.
const RULES: &[&dyn ArktsRule] = &[
    &SendableClassDecorator,
    &ExtendsFunction,
    &DuplicateBuild,
    &BuildWithParameters,
    &SharedModuleWildcardExport,
    &FunctionPrototypeAssignment,
    &NoRequire,
    &ObjectInstanceProperty,
    &FunctionTypedV1Field,
    &SendableDecoratorConstraints,
    &NoAnyUnknown,
    &UntypedObjectLiteral,
    &PolymorphicUnaryOperators,
    &NoImportAssertions,
    &NoDestructAssignment,
    &NoMultipleStaticBlocks,
    &SendablePropertyTypes,
    &SendableClassInheritance,
    &ConstructorImplementationMissing,
    &NoIs,
    &TypingWithThis,
    &CustomDialogControllerProperty,
    &NoIntersectionTypes,
    &NoWith,
    &NoNewTarget,
    &NoGenerators,
    &NoRequireCall,
    &NoStylesArguments,
    &SendableExplicitFieldType,
    &ClassDecoratorNotCallable,
    &NonInferrableArrayLiterals,
    &DecoratorObjectLiteral,
    &HeritageClauses,
    &CommaOperatorOutsideLoops,
    &PrivateMemberAccess,
    &ProtectedMemberAccess,
    &BuilderBodyReturn,
    &GenericReturnAssignment,
    &DeclaredReturnAssignment,
    &UmdNamespaceStatements,
    &StructuralTyping,
    &InstanceofRefTypes,
    &NamespaceAndImportPlacement,
];

/// The rules the reference reports on every `.ets` file, page or not.
///
/// They cannot ride [`RULES`]: that dispatch sits inside the `"/pages/"` gate, which is narrower
/// than the `if checker.lints` blocks (every `.ets` file) the first three blocks lived in, so
/// moving them there would drop their diagnostics for a non-page `.ets` file. They get one
/// dispatch of their own at the level that block ends at, in the order their blocks sat there.
/// [`SendableAsType`] keeps its own `if ctx.lints` rather than relying on where it is dispatched:
/// a plain `.ts` file must not report it, and nothing else here is gated.
///
/// The eleven `ts-*` entries after [`SendableAsType`] came from bare `{ … }` blocks that sat at
/// the top level of `check_with_declarations_tree`, outside both gates: pure text scans with
/// neither a page nor a lint condition of their own, so this dispatch — which sits at that same
/// level — is the only one where they still run for every file. Their order is again the order
/// their blocks sat in.
///
/// Five more `ts-*` entries ([`DeclareGlobalNames`] ... [`EnumMemberMissing`]) are appended:
/// bare blocks that sat after the page gate, at the tail of `check_with_declarations_tree`, in
/// the order they sat there.
const ETS_RULES: &[&dyn ArktsRule] = &[
    &TaggedTemplate,
    &AbstractInstantiate,
    &SendableAsType,
    &InterfaceExtendSameProp,
    &ReadonlyAssign,
    &GenericConstraint,
    &NullAssign,
    &UndefinedReturn,
    &ConstructorArity,
    &ImportTsExtension,
    &ComponentInfoMember,
    &SdkDeprecatedCall,
    &ContextMember,
    &ResourceManagerMember,
    &DeleteNonOptional,
    &NoSymbol,
    &BuildBodySyntax,
    &StructWithoutBuild,
    &InterfaceExtendsClass,
    &DeclareGlobalNames,
    &ImplementsMissingMember,
    &StaticMemberViaInstance,
    &AbstractMemberMissing,
    &EnumMemberMissing,
];

fn check_with_declarations_tree(
    file: &str,
    source: &str,
    model: &crate::build::stage::program::FileModel<'_>,
) -> Vec<Diagnostic> {
    // Third-party packages are not the project's source: the reference checks the project's own
    // modules and leaves `oh_modules` alone. Judging them reported 178 `arkts-no-props-by-index`
    // and 100 type errors inside a vendored SDK, none of which a build should fail on.
    if file.contains("oh_modules") || file.contains("node_modules") {
        return Vec::new();
    }
    // `.ets` is not TypeScript: `struct`, the decorators and the ArkUI call-with-a-block bodies
    // are the loader's own spelling. `process_ui_syntax::mask` is what turns a page into text a
    // parser accepts, and the lowering already reads every page through it; the mask rewrites in
    // place, so an offset in the masked text is the same offset in the source and a diagnostic
    // can be reported against the file the reader has open.
    let allocator = Allocator::default();
    let source_type = SourceType::default().with_typescript(true);
    // Two views, tried in order. The first keeps every body, so an annotation written inside one
    // is still judged; the second blanks them all, and exists because `@Builder` / `@Extend` /
    // `@Styles` bodies are the loader's syntax too. Dropping to the second view costs the
    // annotations inside bodies but keeps the file's declarations judged — better than skipping
    // the file, which is what happens when neither view parses.
    let mut view = parser_view(source);
    let mut parsed = Parser::new(&allocator, &view, source_type).parse();
    if !parsed.errors.is_empty() {
        view = parser_view_without_bodies(source);
        parsed = Parser::new(&allocator, &view, source_type).parse();
    }
    if std::env::var("HVOLT_TYPE_CHECK_DEBUG").is_ok() {
        eprintln!(
            "[typecheck] {file}: parse_errors={} masked={} src={}",
            parsed.errors.len(),
            view.len(),
            source.len()
        );
        for error in parsed.errors.iter().take(3) {
            eprintln!("[typecheck] err: {error:?}");
        }
    }
    if !parsed.errors.is_empty() {
        // ArkTS spelling this parser does not accept: the tree is half parsed, so the
        // tree-driven rules are skipped. The ones that are pure text are still judged, because
        // the reference reports them on the same file (`@Entry` on a function makes the parser
        // choke while `10905337` is still printed — `fixtures/arkts-entry-on-function`).
        let mut out = early_text_diagnostics(file, source);
        out.extend(class_object_diagnostics(file, source));
        // `@Sendable export type …` 这种写法 oxc 解析不了（`Decorators are not valid here.`），
        // 整份文件落到这条纯文本入口；10605175 的判据要在这里走一遍
        // （实测 `probes/probe-sendable-typealias-tuple`）。放在入口之外：让它不参与
        // `early_text_diagnostics` 的 `FILE_LEVEL_LINTER`，否则 FAQ 行会与 `fail_on_types`
        // 各打一条（金标只有一条）。
        out.extend(sendable_type_alias_diagnostics(file, source));
        return out;
    }
    let mut checker = Checker {
        style_names: std::collections::HashSet::new(),
        file: file.to_string(),
        source,
        line_index: LineIndex::new(source),
        out: Vec::new(),
        data_fields: Vec::new(),
        every_data_field: Vec::new(),
        lints: file.ends_with(".ets"),
        unannotated_fns: unannotated_functions(&parsed.program),
        instances: instance_bindings(&parsed.program),
        extended_classes: extended_classes(&parsed.program),
        fn_returns: function_return_types(&parsed.program),
        generic_arity: generic_function_arity(&parsed.program),
        generic_mismatch: false,
        linter_hit: false,
        class_member_types: class_member_types(&parsed.program),
        class_names: class_names(&parsed.program),
        arity: declared_arity(&parsed.program),
        primitives: std::collections::HashMap::new(),
        inferred_numbers: std::collections::HashSet::new(),
        union_types: std::collections::HashMap::new(),
        member_types: interface_member_types(&parsed.program),
        optional_members: optional_members(&parsed.program),
        argument_types: {
            let known = interface_member_types(&parsed.program);
            function_parameter_named_types(&parsed.program, &known)
        },
        parameter_types: function_parameter_types(&parsed.program),
        array_elements: array_element_types(&parsed.program),
        enums: enum_names(&parsed.program),
        any_locals: any_typed_locals(&parsed.program),
        merged_types: declaration_merges(&parsed.program)
            .into_iter()
            .map(|(name, _)| name)
            .collect(),
        index_signatures: index_signature_types(source),
        method_parameter_types: method_parameter_types(&parsed.program),
        return_type: None,
        return_spelling: None,
        members: class_members(&parsed.program),
        statics: static_members(&parsed.program),
        entries: entry_classes(&parsed.program),
        structs: struct_names(&parsed.program, source),
        v2_classes: v2_classes(&parsed.program),
        observed_v2_classes: observed_v2_classes(&parsed.program),
        current_class: None,
        class_locals: std::collections::HashMap::new(),
        assignment_targets: std::collections::HashSet::new(),
        arrow_depth: 0,
        method_depth: 0,
        module_functions: module_scope_function_declarations(&parsed.program),
        default_system_imports: std::collections::HashMap::new(),
        shadowed_imports: parameter_names(source),
        shapes: declared_shapes(&parsed.program),
        standalone_this_lines: std::collections::HashSet::new(),
        declarations: model.returns().to_vec(),
        ui_view: std::cell::OnceCell::new(),
    };
    // Shared by the checks below: the component names, and the `@Extend`s no component answers.
    let known = known_components();
    let mut unknown_extends: Vec<String> = Vec::new();
    // `build()` 体里的两条规则（`@ObjectLink` 收到普通字段、组件构造给静态属性赋值）都要读
    // 子组件构造，而 `parser_view` 把 `build()` 体抹空了 —— 用 [`UiView`] 的树。视图只建
    // 一次，两条共用；建不成（`ui_view` 返回 `None`、或视图解析失败）就各自退回文本扫描，
    // 输出与迁移前一致。
    let ui_allocator = Allocator::default();
    let ui = checker.ui_syntax_view().cloned();
    let ui_program = ui
        .as_ref()
        .and_then(|view| parse_ui(&view.text, &ui_allocator));
    let facts = struct_facts(&parsed.program, source);
    if checker.lints {
        // `validate_ui_syntax`: a `@Styles` takes no arguments (`10905105`, measured 8:3 of
        // `fixtures/ui-styles-arguments`, at the decorator). The mask blanks the whole member, so
        // the declaration is read from the file's own `@Styles` list rather than from the tree.
        let masked = crate::build::stage::process_ui_syntax::mask_builder_decorators(source);
        // An `@Extend` name is a style call too: `.fancy()` on a `Text` is the generated helper,
        // not an attribute the component lacks (`fixtures/ui-extend-duplicate`).
        for extend in &masked.extends {
            // The name stays accepted by the attribute scan either way: an `@Extend` whose target
            // no component answers is reported as its own warning instead
            // (`fixtures/ui-extend-target`), not as a missing attribute error.
            checker.style_names.insert(extend.name.clone());
            if !known.contains(extend.comp.as_str()) {
                unknown_extends.push(extend.name.clone());
            }
        }
        let styles = masked.styles;
        for style in &styles {
            if !style.params_text.is_empty() {
                checker.push(
                    "ERROR",
                    "10905105",
                    style.order,
                    "'@Styles' decorated functions and methods cannot have arguments.".to_string(),
                );
            }
            // Its call stays in the page as `.styledColumn(100)`, and that is a style call, not an
            // attribute the component lacks.
            checker.style_names.insert(style.name.clone());
        }
        // `@AnimatableExtend(Text) function animWidth(…)` names an attribute of `Text` the same
        // way an `@Extend` name does: `Text().animWidth(20)` is the generated helper, not a member
        // the component lacks. The reference reads the name off the decorator's own declaration;
        // the mask tables it (`animatable_extends`) because it replaces that declaration before a
        // parser sees it. It is not added to `unknown_extends`: the reference's answer to an
        // `@AnimatableExtend` whose target no component answers is its own decorator warning
        // (`10905108`-style), not the missing-member line an `@Extend` gets.
        //
        // Only a file that parses reaches this point, and until the parser view kept the source's
        // length every `@AnimatableExtend` file failed to parse and fell to the text-only path —
        // which is why the name was never missed here (`fixtures/comment-leading` 237:10 reported
        // `10505001 Property 'animWidth' does not exist on type 'TextAttribute'.` once it parsed).
        for (_, property) in &masked.animatable_extends {
            checker.style_names.insert(property.clone());
        }
        // `@BuilderParam` 只能由 `@Builder` 函数或 `@LocalBuilder` 方法初始化（10905101，实测
        // `fixtures/builderparam-init` 6:3，锚点在装饰器、不在初始化表达式上）。参考侧
        // `judgeBuilderParamAssignedByBuilder` 认两种写法：裸标识符，以及 `a.b` 属性访问取最后
        // 一个名字；没写初始化表达式的一条都不判。
        let mut builder_names: std::collections::HashSet<String> =
            masked.builders.iter().cloned().collect();
        builder_names.extend(masked.locals.iter().cloned());
        for (at, name) in builder_param_initialisers(source) {
            if !builder_names.contains(&name) {
                checker.push(
                    "ERROR",
                    "10905101",
                    at,
                    "'@BuilderParam' property can only initialized by '@Builder' function or \
                     '@LocalBuilder' method in struct."
                        .to_string(),
                );
            }
        }
        // `struct` 不带继承：`extends` 与 `implements` 都非法（10905212，实测
        // `fixtures/struct-inherit` 7:21，锚点在 struct 名结束处）。
        for (at, _) in struct_heritage_violations(&parsed.program, source) {
            checker.push(
                "ERROR",
                "10905212",
                at,
                "Structs are not allowed to inherit from classes or implement interfaces."
                    .to_string(),
            );
        }
        // `@LocalBuilder` 不能标在 static 方法上（10905104，实测 `fixtures/static-localbuilder`
        // 4:3，锚点在装饰器的 `@`）。
        for at in static_local_builder_violations(&parsed.program, source) {
            checker.push(
                "ERROR",
                "10905104",
                at,
                "Static methods in custom components cannot be decorated by '@LocalBuilder'."
                    .to_string(),
            );
        }
        // 一个自由函数只能带六个装饰器里的一个（10905117），`@Extend` 与
        // `@AnimatableExtend` 不能同时出现（10905111）。这是纯词法判定，放在这里而不是
        // `check_with_declarations` 尾部：尾部对能被 mask 编过的文件不一定执行
        // （`fixtures/extend-animatable-conflict` 实测一次都没进）。
        for (offset, code, message) in global_function_decorator_violations(source) {
            checker.push("ERROR", code, offset, message);
        }
        for (at, code, message) in observed_heritage_violations(&parsed.program) {
            checker.push("ERROR", code, at, message);
        }
        for at in resource_format_violations(source) {
            checker.push(
                "ERROR",
                "10905332",
                at,
                "Invalid resource file parameter. Enter a value in the format of 'xxx.yyy.zzz'."
                    .to_string(),
            );
        }
        for (at, name, property, decorator, code) in forbidden_initialization_violations(source) {
            checker.push(
                "ERROR",
                code,
                at,
                if decorator == "regular" {
                    format!(
                        "The 'regular' property '{property}' in the custom component '{name}' cannot be initialized here (forbidden to specify)."
                    )
                } else {
                    format!(
                        "The '@{decorator}' property '{property}' in the custom component '{name}' cannot be initialized here (forbidden to specify)."
                    )
                },
            );
        }
        for (at, name, property, code) in required_not_initialized_violations(source) {
            let message = if code == "10905316" {
                format!("The property '{property}' in the custom component '{name}' is missing (mandatory to specify).")
            } else {
                format!(
                    "'@Require' decorated '{property}' must be initialized through the component constructor."
                )
            };
            checker.push("ERROR", code, at, message);
        }
        for (at, message) in v1_property_of_v2_violations(&parsed.program) {
            checker.push("ERROR", "10905348", at, message);
        }
        for (at, message) in v2_decorator_on_method_violations(&parsed.program) {
            checker.push("ERROR", "10905346", at, message);
        }
        for (at, code, message) in track_trace_violations(&parsed.program, source) {
            checker.push("ERROR", code, at, message);
        }
        // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
        let child_counts = match (&ui, &ui_program) {
            (Some(view), Some(program)) => child_count_violations(program, view),
            _ => Vec::new(),
        };
        for (at, code, message) in child_counts {
            checker.push("ERROR", code, at, message);
        }
        // 源里连一个 `$` 都没有时就没有 `$name` 引用可判，也不必为它建一份 UI 视图 ——
        // 建视图要跑 mask、子块改写和一次 parse，逐文件摊下来不便宜。
        let ui_allocator = Allocator::default();
        // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
        let dollars = if !masked.source.contains('$') {
            Vec::new()
        } else {
            match checker.ui_syntax_view() {
                Some(view) => match parse_ui(&view.text, &ui_allocator) {
                    Some(program) => dollar_reference_violations(&program, view, source),
                    None => Vec::new(),
                },
                None => Vec::new(),
            }
        };
        for (at, property) in dollars {
            let name: String = source[at + 1..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            checker.push(
                "ERROR",
                "10505001",
                at,
                format!("Cannot find name '${name}'."),
            );
            checker.push(
                "ERROR",
                "10905314",
                at,
                format!(
                    "Property '{property}' cannot initialize using '$' to create a reference to a variable."
                ),
            );
        }
        for at in computed_on_field_violations(&parsed.program) {
            checker.push(
                "ERROR",
                "10505001",
                at,
                "Decorator function return type is 'void | TypedPropertyDescriptor<unknown>' but is expected to be 'void' or 'any'. Type 'TypedPropertyDescriptor<unknown>' is not assignable to type 'void'."
                    .to_string(),
            );
            checker.push(
                "ERROR",
                "10505001",
                at,
                "Unable to resolve signature of property decorator when called as an expression."
                    .to_string(),
            );
            checker.push(
                "ERROR",
                "10905116",
                at,
                "'@Computed' can only decorate 'GetAccessor'.".to_string(),
            );
        }
        for at in computed_setter_violations(&parsed.program) {
            checker.push(
                "ERROR",
                "10905130",
                at,
                "A property decorated by '@Computed' cannot define a set method.".to_string(),
            );
        }
        // ---- `log_message_collection.js` 的 7 个校验器（10 个诊断点）----
        // `checkNestedComponents`（@2106..3165）：10905244/245/246 + 一条无码 WARN。
        // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
        let nested_components = match (&ui, &ui_program) {
            (Some(view), Some(program)) => nested_component_violations(program, view, &facts),
            _ => Vec::new(),
        };
        for (at, severity, code, message) in nested_components {
            checker.push(severity, code, at, message);
        }
        // `checkUsageOfReuseAttribute` / `checkUsageOfReuseIdAttribute`（@3412..3893）：
        // 同一个 `isReuseInV2` 标志，条件相反（10905248 / 10905249）。
        for (at, code, message) in reuse_attribute_violations(source) {
            checker.push("ERROR", code, at, message);
        }
        // `checkTwoWayComputed`（@690..1134）：10905129。
        // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
        let two_way = match (&ui, &ui_program) {
            (Some(view), Some(program)) => two_way_computed_violations(program, view, &facts),
            _ => Vec::new(),
        };
        for at in two_way {
            checker.push(
                "ERROR",
                "10905129",
                at,
                "A property decorated by '@Computed' cannot be used with two-bind syntax."
                    .to_string(),
            );
        }
        // `checkIfNeedDollarEvent`（@1496..1908）：10905358。
        // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
        let dollar_events = match (&ui, &ui_program) {
            (Some(view), Some(program)) => dollar_event_violations(program, view, &facts),
            _ => Vec::new(),
        };
        for (at, message) in dollar_events {
            checker.push("ERROR", "10905358", at, message);
        }
        // `checkIfReuseV2InRepeatTemplate`（@3165..3412）：10905247。
        // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
        let repeat_templates = match (&ui, &ui_program) {
            (Some(view), Some(program)) => {
                repeat_template_reusable_v2_violations(program, view, &facts)
            }
            _ => Vec::new(),
        };
        for at in repeat_templates {
            checker.push(
                "ERROR",
                "10905247",
                at,
                "The template attribute of the Repeat component cannot contain any custom component decorated with '@ReusableV2'."
                    .to_string(),
            );
        }
        // `checkIfAssignToStaticProps`（@1908..2106）：无码 WARN。
        // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
        let static_properties = match (&ui, &ui_program) {
            (Some(view), Some(program)) => static_property_violations(
                program,
                view,
                &plain_static_members(&parsed.program, source),
            ),
            _ => Vec::new(),
        };
        for (at, message) in static_properties {
            checker.push("WARN", "-", at, message);
        }
        for at in kit_namespace_import_violations(source) {
            checker.push(
                "ERROR",
                "10311007",
                at,
                "Namespace import or export of Kit is not supported currently.".to_string(),
            );
        }
        for at in concurrent_on_method_violations(source) {
            checker.push(
                "ERROR",
                "10905123",
                at,
                "'@Concurrent' can not be used on method, please use it on function declaration."
                    .to_string(),
            );
        }
        for (at, code, message) in declaration_decorator_violations(&parsed.program, source) {
            checker.push("ERROR", code, at, message);
        }
        // `10905113` 是纯文本判据（理由见 `extend_scope_violations`）：与上面那三条不同，
        // 它判的正是「解析不了」的那半边。
        for (at, code, message) in extend_scope_violations(&mask_literals(source)) {
            checker.push("ERROR", code, at, message);
        }
        // 文本版已拆除（2026-11-29，用户批准）：这条规则的兜底原本挂在解析失败路径
        // （`early_text_diagnostics`），不是 `match (&ui, &ui_program)` 的 `_` 臂，所以上面的
        // 注释形态与它不同。解析失败的文件从此不判这条规则；受影响码：10905302 / 10905305 /
        // 10905310 / 10905312 / 10905325 / 10905326 / 10905327 / 10905328 / 10605008 / 10605999。
        for (at, severity, code, message) in
            member_multi_decorator_violations(&parsed.program, source)
        {
            checker.push(severity, code, at, message);
        }
        for (at, code, message) in anonymous_struct_violations(&parsed.program, source) {
            checker.push("ERROR", code, at, message);
        }
        if has_anonymous_struct(source) {
            checker.push_file_level(
                "ERROR",
                "10905402",
                "A page configured in 'main_pages.json or build-profile.json5' must have one and only one '@Entry' decorator."
                    .to_string(),
            );
        }
        // `@Extend` 的参数个数（10905108）。
        for at in extend_argument_count_violations(source) {
            checker.push(
                "ERROR",
                "10905108",
                at,
                "'@Extend' should have one and only one parameter.".to_string(),
            );
        }
    }
    checker.visit_program(&parsed.program);
    checker.scan_call_sites();
    // 写在 `build()` 体里的 `Counter.bump()` 落在 ArkUI 语法上，带方法体的解析会失败，
    // 退回的视图没有方法体，AST 走不到这次调用；类名集仍来自那次解析，规则改走词法。
    if checker.lints {
        let names = checker.class_names.clone();
        // 参考侧只在 `build()` 体内按类名当对象用报这一组：`aboutToAppear()` 里的
        // `EventHub.on(…)` 一条都没有（`fixtures/proxy-node-item` 金标为空），
        // 而 `Text(`${Counter.bump()}`)` 要报（`fixtures/arkts-standalone-this-static`）。
        let calls = match build_body_range(source) {
            Some((start, end)) => class_member_calls(&source[start..end], &names)
                .into_iter()
                .map(|(a, b, c, d)| (a + start, b + start, c + start, d + start))
                .collect::<Vec<_>>(),
            None => Vec::new(),
        };
        for (object_start, dot_start, member_start, call_end) in calls {
            let name = source[object_start..]
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                continue;
            }
            checker.class_as_object(object_start, dot_start, member_start, call_end, &name);
        }
    }
    // `validate_ui_syntax`, file level: a page must carry exactly one `@Entry`. Two rules are
    // reported together when there are two, both against the file rather than a position
    // (`fixtures/ui-entry-count`). Only pages are judged — the message itself says "a page
    // configured in main_pages.json or build-profile.json5".
    if checker.lints {
        // `Cannot redeclare block-scoped variable 'Counter'.`: a class or interface may not take a
        // name the SDK declares globally (measured 1:7 of `fixtures/type-redeclare`, at the name).
        for (offset, name, is_class) in declared_type_names(&parsed.program, source) {
            if std::env::var("HVOLT_GLOBAL_DEBUG").is_ok() {
                eprintln!(
                    "[decl] {name} class={is_class} sdk={:?}",
                    sdk_declares(&name)
                );
            }
            // Only a `class` collides this way: an interface of the same name is answered by
            // `arkts-unique-names` instead (`fixtures/arkts-unique-names` keeps its single 10605004).
            if is_class && !is_module_source(source) && sdk_declares(&name) == Some(true) {
                checker.push(
                    "ERROR",
                    "10505001",
                    offset,
                    format!("Cannot redeclare block-scoped variable '{name}'."),
                );
            }
        }
        // `arkts-unique-names` (10605004): a type may not take a name the ArkUI components already
        // use — `interface Shape` collides with the `Shape` component
        // (measured 1:11 of `fixtures/arkts-unique-names`).
        let known = known_components();
        for offset in component_name_collisions(&parsed.program, &known) {
            // 导出的类型由使用它的模块判：参考侧不在这里报
            // （`fixtures/import-type-audit` 的 `export interface Shape` 金标里没有这一条，
            // 而同名的非导出 `interface Shape` 在 `fixtures/arkts-unique-names` 里要报）。
            if is_module_source(source) {
                continue;
            }
            checker.push(
                "ERROR",
                "10605004",
                offset,
                "Use unique names for types and namespaces. (arkts-unique-names)".to_string(),
            );
        }
    }
    if checker.lints && file.contains("/pages/") {
        let (entries, components) = structure_counts(&parsed.program);

        // `@Entry` 挂在 `class`（而非 `struct`）上时，参考侧只报
        // `The '@Entry' decorator can only be used with 'struct'.`，不再报页面级的两条
        // （`fixtures/ui-entry-on-class`）。
        let entry_on_class = {
            let mut pending_entry = false;
            let mut found = false;
            for (_, line) in checker.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed == "@Entry" {
                    pending_entry = true;
                    continue;
                }
                if trimmed.is_empty() {
                    continue;
                }
                if pending_entry {
                    if trimmed.starts_with("class ") || trimmed.starts_with("export class ") {
                        found = true;
                        break;
                    }
                    pending_entry = false;
                }
            }
            found
        };
        if entry_on_class {
            // 只留这一条：`@Entry` 只能用于 struct，锚在 `@` 后一位
            // （`fixtures/ui-entry-on-class` 的 2:2）。
            let entry_at = checker.line_index.lines().find_map(|(offset, line)| {
                (line.trim_start() == "@Entry")
                    .then(|| (offset, line.len() - line.trim_start().len()))
            });
            if let Some((this_line, indent)) = entry_at {
                checker.push(
                    "ERROR",
                    "10905337",
                    this_line + indent + 1,
                    "The '@Entry' decorator can only be used with 'struct'.".to_string(),
                );
            }
            return checker.out;
        }
        // 页面文件不导出东西：带 `export` 的是普通模块文件，参考侧不按「必须恰好一个
        // `@Entry`」判它（`fixtures/barrel-comment` 的 `Helper.ets` 与
        // `fixtures/import-type-audit` 的 `Types.ets` 都只有导出、金标里无这一条）。
        if components == 0 && entries == 0 && !source.contains("export ") {
            // 页面文件里既没有组件也没有 `@Entry`：参考侧按「必须恰好一个 `@Entry`」报
            // （`fixtures/type-implicit-any` 的整文件一条）。组件计数不含 V2，
            // 所以带 `@Entry` 的 V2 页面不走这里
            // （`fixtures/state-in-observed-v2-class`）。
            checker.push_file_level(
                "ERROR",
                "10905402",
                "A page configured in 'main_pages.json or build-profile.json5' must have one and only one '@Entry' decorator."
                    .to_string(),
            );
            checker
                .out
                .sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
            // 这条早退发生在文件末尾统一设置之前，FAQ 标记要在这里补上
            // （`fixtures/type-implicit-any` 的 WARN 行）。
            FILE_LEVEL_LINTER.with(|cell| cell.set(true));
            return checker.out;
        }
        if entries > 1 {
            checker.push_file_level(
                "ERROR",
                "10905231",
                "A page can't contain more than one '@Entry' decorator.".to_string(),
            );
        }
        // 函数上的装饰器合法性是词法判定，已经早段判过：那条路径对能编过的文件不一定走到
        // （`fixtures/extend-animatable-conflict` 实测尾部一次都没进），所以不在这里重复。
        // `this.<name>` that no struct of the file declares (measured 8:35 of
        // `fixtures/type-struct-member`).
        // `@Styles` 方法在文件级登记，结构体成员表里也要有，否则 `this.<style>` 会被当成
        // 不存在的成员（`fixtures/ui-watch-method` 的参考侧对此不报）。
        let mut members_with_styles = checker.members.clone();
        for set in members_with_styles.values_mut() {
            for style in &checker.style_names {
                set.insert(style.clone());
            }
        }
        // 注释与字符串里的 `this.<name>` 不是成员读取（`fixtures/configuration-page` 的 864:42）。
        let masked = mask_literals(source);
        // 带 `extends`/`implements` 的 struct 已经在 10905212 判过，参考侧不再看它的成员
        // （`fixtures/struct-inherit` 的 golden 只有 7:21 那一条，`this.tag` 不报）。
        let inherited: std::collections::HashSet<String> =
            struct_heritage_violations(&parsed.program, source)
                .into_iter()
                .map(|(_, name)| name)
                .collect();
        for (offset, message) in struct_member_violations(&masked, &members_with_styles, &inherited)
        {
            checker.push("ERROR", "10505001", offset, message);
        }
        // A child instantiation that hands a literal of the wrong type to a declared member
        // (measured 17:19 of `fixtures/ui-component-argument`).
        let struct_fields = struct_field_types(&parsed.program, source);
        for (offset, message) in component_argument_violations(source, &struct_fields) {
            checker.push("ERROR", "10505001", offset, message);
        }
        for (offset, message) in field_assignment_violations(source, &struct_fields) {
            checker.push("ERROR", "10505001", offset, message);
        }
        // A `@Builder` method's declared parameter count, and the calls that disagree with it.
        let builders = builder_arities(source);
        let builder_arity = match (&ui, &ui_program) {
            (Some(view), Some(program)) => builder_arity_violations(program, view, &builders),
            _ => builder_arity_violations_text(source, &builders),
        };
        for (offset, message) in builder_arity {
            checker.push("ERROR", "10505001", offset, message);
        }
        // An SDK component declared outside the ArkUI metadata (`hms/ets/api`): its parameter
        // literal is checked against the members the declaration lists, and the message spells the
        // whole expected type the way the reference does (8:22 of `fixtures/hms-component-params`).
        let imported_names: Vec<(String, String)> = parsed
            .program
            .body
            .iter()
            .filter_map(|statement| match statement {
                oxc_ast::ast::Statement::ImportDeclaration(import) => Some(import),
                _ => None,
            })
            .flat_map(|import| import.specifiers.iter().flatten())
            .filter_map(|specifier| match specifier {
                ImportDeclarationSpecifier::ImportSpecifier(specifier) => Some((
                    specifier.local.name.to_string(),
                    specifier.imported.name().to_string(),
                )),
                _ => None,
            })
            .collect();
        for (local, imported) in imported_names {
            let (local, imported) = (local, imported);
            if let Some(members) = external_component(imported.as_str()) {
                let expected = format!(
                    "{{ {} }}",
                    members
                        .iter()
                        .map(|(name, spelling)| format!("{name}?: {spelling};"))
                        .collect::<Vec<_>>()
                        .join(" ")
                );
                let needle = format!("{local}(");
                let mut from = 0usize;
                while let Some(at) = source[from..].find(&needle) {
                    let start = from + at;
                    let open = start + needle.len() - 1;
                    let Some(close) = matching_paren(source, open) else {
                        break;
                    };
                    from = close;
                    let inside = &source[open + 1..close];
                    let trimmed = inside.trim_start();
                    let Some(body) = trimmed.strip_prefix('{') else {
                        continue;
                    };
                    let Some(end) = body.rfind('}') else {
                        continue;
                    };
                    let body_start = open + 1 + (inside.len() - trimmed.len()) + 1;
                    // The reference spells the literal's type, not its source: `{ nope: number; }`.
                    let spelled_items: Vec<String> = split_top_level(&body[..end])
                        .iter()
                        .filter_map(|item| {
                            let colon = item.find(':')?;
                            let key = item[..colon].trim();
                            let spelling = literal_spelling(item[colon + 1..].trim());
                            if key.is_empty() || spelling.is_empty() {
                                return None;
                            }
                            Some(format!("{key}: {spelling};"))
                        })
                        .collect();
                    let literal = format!("{{ {} }}", spelled_items.join(" "));
                    for item in split_top_level(&body[..end]) {
                        let Some(colon) = item.find(':') else {
                            continue;
                        };
                        let key = item[..colon].trim();
                        if members.iter().any(|(name, _)| name == key) {
                            continue;
                        }
                        let key_at = body[..end]
                            .find(key)
                            .map(|offset| body_start + offset)
                            .unwrap_or(body_start);
                        checker.push(
                            "ERROR",
                            "10505001",
                            key_at,
                            format!(
                                "Argument of type '{literal}' is not assignable to parameter of type '{expected}'. Object literal may only specify known properties, and '{key}' does not exist in type '{expected}'."
                            ),
                        );
                    }
                }
            }
        }
        // 只有剩余参数的函数接受展开实参；其余调用报在 `...` 上。
        let rest_functions = functions_with_rest(&parsed.program);
        let calls_with_spread = match (&ui, &ui_program) {
            (Some(view), Some(program)) => {
                spread_argument_violations(program, view, &rest_functions)
            }
            _ => spread_argument_violations_text(source, &rest_functions),
        };
        for (offset, message) in calls_with_spread {
            checker.push("ERROR", "10505001", offset, message);
        }
        // `@ObjectLink` 收到普通字段。
        let (link_fields, regular_fields) = struct_link_and_regular_fields(&parsed.program);
        let struct_names_all: std::collections::HashSet<String> =
            checker.structs.iter().cloned().collect();
        let owner = enclosing_declaration(source, source.len().saturating_sub(1));
        let link_violations = match (&ui, &ui_program) {
            (Some(view), Some(program)) => object_link_violations(
                program,
                view,
                &struct_names_all,
                &link_fields,
                &regular_fields,
                owner.as_deref(),
            ),
            _ => object_link_violations_text(
                source,
                &struct_names_all,
                &link_fields,
                &regular_fields,
                owner.as_deref(),
            ),
        };
        for (offset, code, message) in link_violations {
            if code == "10905315-WARN" {
                checker.push("WARN", "-", offset, message);
                if let Some(last) = checker.out.last_mut() {
                    last.column = last.column.saturating_sub(1);
                }
                continue;
            }
            checker.push("ERROR", code, offset, message);
            // `10905364` counts its column from zero while every other diagnostic here is
            // one-based (fixtures/r01-max-link-nesting golden sits at 27:22 for a name that
            // starts in the 23rd character).
            if code == "10905364" {
                if let Some(last) = checker.out.last_mut() {
                    last.column = last.column.saturating_sub(3);
                }
            }
        }
        // `CustomDialogController` 的选项对象里出现未知名。两棵树合起来判：`parsed.program`
        // 覆盖字段初始化式与非 `build()` 的方法体，`build()` 体只有 [`UiView`] 里还留着
        // （参考侧的 visitor 是全树递归，体内部一样走到）。`UiView` 也带整份文件，所以同一个
        // 节点可能在两份视图里各出一次 —— 按 `(锚点, 消息)` 去重，别按行号（同一行可以有多个键）。
        let mut dialog_options = dialog_option_violations(&parsed.program, source, None);
        // 建 `UiView` 要跑 mask、子块改写和一次 parse；源里没有这个名字就不必付。
        if source.contains(CUSTOM_DIALOG_CONTROLLER) {
            let ui_allocator = Allocator::default();
            if let Some(view) = checker.ui_syntax_view() {
                if let Some(ui_program) = parse_ui(&view.text, &ui_allocator) {
                    dialog_options.extend(dialog_option_violations(
                        &ui_program,
                        &view.text,
                        Some(view),
                    ));
                }
            }
        }
        dialog_options.sort_unstable();
        dialog_options.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        for (offset, message) in dialog_options {
            checker.push("ERROR", "10505001", offset, message);
        }
        // `@Sendable` 的 typeAlias 右值必须是函数类型（10605175）：判据在
        // `sendable_type_alias_diagnostics`，两个入口共用同一份实现。
        // 参考侧 `handleTypeAliasDeclaration`（`typescript.js:164119`）：
        // `hasSendableDecorator(tsTypeAlias)` 且 `!isFunctionTypeNode(tsTypeAlias.type)` →
        // `SendableTypeAliasDeclaration`（FaultID 102 → cookBook 175，
        // `typescript.js:162531`），锚在 `tsTypeAlias.type` 起点。
        {
            let extra = sendable_type_alias_diagnostics(&checker.file, source);
            checker.out.extend(extra);
        }
        // Rules that read the source text and the declaration tree. The anchor each one reports
        // is a byte offset; `Checker::push` turns it into line and column.
        {
            let ctx = CheckCtx {
                source,
                program: &parsed.program,
                out: &checker.out,
                lints: checker.lints,
                declarations: &checker.declarations,
                line_index: &checker.line_index,
            };
            // 每条规则都先跑完再统一报：其中一条要读 `ctx.out`（它借住已报出的诊断），
            // 而 `Checker::push` 需要可变借用。报出的顺序按规则表，最后的输出按位置排序，
            // 所以入列顺序到不了输出。
            let mut found = Vec::new();
            for rule in RULES {
                found.extend(rule.check(&ctx));
            }
            for (at, severity, code, message) in found {
                checker.push(severity, code, at, message);
            }
        }
        // `export = X`。
        for (offset, code, message) in export_assignment_violations(&parsed.program) {
            checker.push("ERROR", code, offset, message.to_string());
        }
        // 给对象的方法重新赋值。
        let methods_for_text = class_method_names(&parsed.program);
        let locals_for_text = checker.class_locals.clone();
        for (offset, message) in
            text_method_reassignments(source, &methods_for_text, &locals_for_text)
        {
            checker.push("ERROR", "10605052", offset, message);
        }
        // `build()` 体里读字段类型上不存在的成员。
        let field_types_for_text = struct_object_field_types(&parsed.program, source);
        let members_for_text = checker.member_types.clone();
        for (offset, message) in
            text_field_member_reads(source, &field_types_for_text, &members_for_text)
        {
            checker.push("ERROR", "10505001", offset, message);
        }
        // 同一文件里重复的转发导出名。
        for (offset, message) in duplicate_reexport_names(source) {
            checker.push("ERROR", "10505001", offset, message);
        }
        // `build()` 体里少传实参的调用。
        let arity_for_text = checker.arity.clone();
        for (offset, message) in text_arity_calls(source, &arity_for_text) {
            checker.push("ERROR", "10505001", offset, message);
        }
        // `build()` 体里缺必填字段的对象字面量实参。
        for (offset, message) in text_missing_literal_fields(source) {
            checker.push("ERROR", "10505001", offset, message);
        }
        // `build()` 体里的泛型实参与类型参数约束冲突。
        for (offset, message) in text_generic_literal_calls(source) {
            checker.push("ERROR", "10505001", offset, message);
        }
        // `build()` 体里被抹白的 `as any` / `as unknown`。
        for (offset, message) in text_any_unknown_casts(source) {
            checker.push("ERROR", "10605008", offset, message);
        }
        // 系统模块默认导入上的未知成员（`build()` 体在 AST 视图里是抹白的，只能按文本看）。
        let system_reads = system_member_reads(source, &checker.default_system_imports);
        for (offset, message) in system_reads {
            checker.push("ERROR", "10505001", offset, message);
        }
        let components_for_ui = known_components();
        for (offset, code, message) in ui_in_struct_without_build(source, &components_for_ui) {
            checker.push("ERROR", code, offset, message);
        }
        // `$r` / `$rawfile` 指向不存在的资源。
        for (offset, code, message) in missing_resource_refs(source) {
            checker.push("ERROR", code, offset, message);
        }
        // A name declared twice in this file. 只有重复的 `interface` 各报两条：合并本身
        // 与「名字要唯一」（`fixtures/interface-decl-merge` 的 2:1 / 2:11、6:1 / 6:11）；
        // 重复的 `type` 别名只报合并（`fixtures/type-declaration-merge`）。
        for (name, at) in declaration_merges(&parsed.program) {
            checker.push(
                "ERROR",
                "10605103",
                at,
                "Declaration merging is not supported (arkts-no-decl-merging)".to_string(),
            );
            if source[at..].starts_with("interface ") && components_for_ui.contains(&name) {
                checker.push(
                    "ERROR",
                    "10605004",
                    at + "interface ".len(),
                    "Use unique names for types and namespaces. (arkts-unique-names)".to_string(),
                );
            }
        }
        // An interface with an index signature, and the literals declared to be it.
        let signature_table = checker.index_signatures.clone();
        let mut signature_offsets: Vec<usize> =
            signature_table.values().map(|(at, _)| *at).collect();
        signature_offsets.sort_unstable();
        for at in signature_offsets {
            checker.push(
                "ERROR",
                "10605017",
                at,
                "Indexed signatures are not supported (arkts-no-indexed-signatures)".to_string(),
            );
        }
        for (offset, message) in
            index_signature_literal_violations(source, &record_alias_types(source))
        {
            let code = if message.starts_with("Object literal must") {
                "10605038"
            } else {
                "10505001"
            };
            checker.push("ERROR", code, offset, message);
        }
        for (offset, message) in index_signature_literal_violations(source, &signature_table) {
            let code = if message.starts_with("Object literal must") {
                "10605038"
            } else {
                "10505001"
            };
            checker.push("ERROR", code, offset, message);
        }
        // A `@Builder` method's declared parameter types, likewise.
        let builder_types = match (&ui, &ui_program) {
            (Some(view), Some(program)) => {
                builder_type_violations(program, view, &builder_param_spellings(source))
            }
            _ => builder_type_violations_text(source, &builder_param_spellings(source)),
        };
        for (offset, message) in builder_types {
            checker.push("ERROR", "10505001", offset, message);
        }
        // `component_map` carries each component's constructor signature; `Text` takes
        // `string | Resource`, so a numeric literal is refused at the argument
        // (measured 7:12 of `fixtures/ui-text-argument`).
        for offset in text_number_arguments(source) {
            checker.push(
                "ERROR",
                "10505001",
                offset,
                "Argument of type 'number' is not assignable to parameter of type 'string | Resource'."
                    .to_string(),
            );
        }
        // An `@Extend(<component>)` whose target no component answers.
        let components: std::collections::HashSet<String> = known.into_iter().collect();
        for (offset, severity, message) in extend_target_violations(source, &components) {
            checker.push(
                severity,
                if severity == "ERROR" { "10505001" } else { "-" },
                offset,
                message,
            );
        }
        for (offset, message) in
            unknown_extend_call_violations(source, &unknown_extends, &components)
        {
            checker.push("WARN", "-", offset, message);
        }
        // Two `@Extend(C)` functions of the same name emit one helper twice, which the reference
        // reports as `Duplicate function implementation.` at each name (`fixtures/ui-extend-duplicate`:
        // 1:24 and 5:24).
        for offset in duplicate_extends(source) {
            checker.push(
                "ERROR",
                "10505001",
                offset,
                "Duplicate function implementation.".to_string(),
            );
        }
        // `this.<static>`: the reference names the fix
        // (`… Did you mean to access the static member 'UiStaticState.counter' instead?`, measured
        // 10:20 of `fixtures/ui-static-state`). The build body is blanked out of the checked view,
        // so the occurrence is found in the file's own text.
        let statics: Vec<(String, Vec<String>)> = checker
            .statics
            .iter()
            .map(|(class, members)| (class.clone(), members.iter().cloned().collect()))
            .collect();
        let suppressed_lines = checker.standalone_this_lines.clone();
        for (class, members) in &statics {
            for member in members {
                for offset in this_member_offsets(source, member) {
                    if suppressed_lines.contains(&checker.position(offset).0) {
                        continue;
                    }
                    checker.push(
                        "ERROR",
                        "10505001",
                        offset,
                        trace_rule("L4631", format!(
                            "Property '{member}' does not exist on type '{class}'. Did you mean to access the static member '{class}.{member}' instead?"
                        )),
                    );
                }
            }
        }
        // The same mistake without `this`: a value whose declared type names the class reaches a
        // static member through the instance (`input.total`, measured 7:16 of
        // `fixtures/ts-static-member-access`). A class that also declares the member as an
        // instance property has it, so nothing is reported there.
        let class_names: Vec<String> = statics.iter().map(|(class, _)| class.clone()).collect();
        let variables = variable_class_types(source, &class_names);
        for (class, members) in &statics {
            for member in members {
                if class_has_instance_member(source, class, member) {
                    continue;
                }
                for offset in instance_member_offsets(source, &variables, class, member) {
                    checker.push(
                        "ERROR",
                        "10505001",
                        offset,
                        trace_rule("L4664", format!(
                            "Property '{member}' does not exist on type '{class}'. Did you mean to access the static member '{class}.{member}' instead?"
                        )),
                    );
                }
            }
        }
        // A `struct` that is none of the component kinds: a warning when it carries `@Entry`
        // (22:7 of `fixtures/ui-entry-count`), an error with its own code otherwise (`10905233`
        // at 1:1 of `fixtures/ui-struct-decorator`).
        for (offset, name, entry) in undecorated_structs(&parsed.program, source) {
            let message = format!(
                "Decorator '@Component', '@ComponentV2', or '@CustomDialog' is missing for struct '{name}'."
            );
            if entry {
                checker.push("WARN", "-", offset, message);
            } else {
                checker.push("ERROR", "10905233", offset, message);
            }
        }
        // 只有页面文件受「恰好一个 `@Entry`」约束。带 `export` 的是普通模块文件，参考侧
        // 不判它（`fixtures/barrel-comment` 的 `Helper.ets`、`import-type-audit` 的
        // `Types.ets`、`kit-two-imports` 的 `Plain.ets` 金标里都没有这一条）。
        if entries != 1 && !source.contains("export ") {
            checker.push_file_level(
                "ERROR",
                "10905402",
                "A page configured in 'main_pages.json or build-profile.json5' must have one and only one '@Entry' decorator.".to_string(),
            );
        }
    }
    checker
        .out
        .sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));

    // The rules the reference reports on every `.ets` file, page or not: their blocks sat in this
    // `if checker.lints` block rather than in the `"/pages/"` one above, so they are dispatched
    // here rather than with [`RULES`] (see [`ETS_RULES`]).
    {
        let ctx = CheckCtx {
            source,
            program: &parsed.program,
            out: &checker.out,
            lints: checker.lints,
            declarations: &checker.declarations,
            line_index: &checker.line_index,
        };
        // 与上面那张表同一个形状：先跑完再报，`ctx.out` 的借用才不会撞上 `Checker::push`。
        let mut found = Vec::new();
        for rule in ETS_RULES {
            found.extend(rule.check(&ctx));
        }
        for (at, severity, code, message) in found {
            checker.push(severity, code, at, message);
        }
    }

    // `arkts_linter` 的规则表（`arkts_linter.rs` 头部记了 `typescript.js` 的出处）里，
    // 一次单文件 AST 遍历能决定的那些（`Criterion::Kind` / `Criterion::Syntax`）在这里作为
    // 第二条通路接进来：参考侧的 ArkTS 1.0 linter 与这份 `ets_checker` 判的本来就是同一套
    // fault，重复的由下面同一处 `dedup_by` 收掉，只有这边漏掉的才留下来。判的是 checker
    // 自己解析的同一份 `view`（等长改写），所以 linter 报的行列就是原文的行列。
    //
    // 这是文件末尾的汇总路：两处早退走不到这里 —— `@Entry` 落在 class 上（2350 一带）与页面
    // 文件里既没有组件也没有 `@Entry`（10905402 那条）—— 它们的诊断由那两条路径自己的规则
    // 独占，`arkts_linter` 的那份清单不参与。已知边界，不是遗漏。
    if checker.lints {
        let found = linter_diagnostics(&checker.file, &view, model);
        checker.out.extend(found);
    }
    // 同一条汇总路上的第三批：`process_ui_syntax.js` 末尾的 `diagnostics`（`10905109` /
    // `10905335` / `10906334`，见 [`ui_syntax_diagnostics`]）。参考侧在 transform 阶段就判、
    // 写进同一份 log，所以并进 `checker.out` 之后走同一处去重与排序。
    if checker.lints {
        let found = ui_syntax_diagnostics(&checker.file, source);
        checker.out.extend(found);
    }
    if checker.linter_hit {
        FILE_LEVEL_LINTER.with(|cell| cell.set(true));
    }
    // 同一条诊断可能同时来自文本扫描与 AST 访问者（`Property 'X' does not exist on type
    // 'typeof m'.` 在两处都判）；按 (line, column, code, message) 去重。
    checker.out.dedup_by(|a, b| {
        a.line == b.line && a.column == b.column && a.code == b.code && a.message == b.message
    });
    checker
        .out
        .sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
    checker.out.dedup_by(|a, b| {
        a.line == b.line && a.column == b.column && a.code == b.code && a.message == b.message
    });
    checker.out
}

/// `projectConfig.isPreview` / 资源构建配置的 `isAcceleratePreview` 两个开关守着的 2 条码：它们在
/// hvolt 的构建形态下**取不到值**，接上也永远拿不到，所以挡在汇总处之外。
///
/// | code | 参考侧的门 | 为什么取不到 |
/// |---|---|---|
/// | `10906217` | `0 !== componentCollection.previewComponent.length && projectConfig.isPreview` | `main.js::initProjectConfig` 把它算成 `projectConfig.isPreview \|\| process.env.isPreview === "true"`，即 hvigor 预览构建注入的**构建模式**；hvolt 只产一个 debug HAP，没有预览模式，也不收集 `@Preview` 装饰的 struct 列表 |
/// | `10906401` | 资源构建配置的 `isAcceleratePreview` | 它不是工程字段：唯一生产者是 IDE 加速预览管道（`ets-loader/server/build_pipe_server.js` 的 per-request `supplement = {isAcceleratePreview: true, line, column, fileName}`），批构建只见到 `processComponentBlock` 的 `{isAcceleratePreview: !1}` 默认值 |
///
/// `cardObj` 那条已经接上了：`ProjectSwitches::for_file` 从模块的 `[[module.forms]]`
/// （`form_config.json` 的 `forms[]`，`ets_assemble::publish_card_pages` 发布、`card_page` 查表）
/// 取 `projectConfig.cardObj[resourceFileName]`，故 `10905215` / `10905216` / `10906218` 不再挡在
/// 这里。`partialUpdateMode` 恒为真（hvolt 一律按 partial-update 降低）。
///
/// 另两条不在这里：`10904336` 不在 `diagnostics` 里（它要模块的 `routerMap`）；
/// `10906334` 要 `_main.resources` 那份索引（`app.string.title` 形状）才判得了「名字存在」，
/// `ProjectSwitches::resources` 因此留在 `None`，那条码暂时静默。
///
/// **接上之前先看 `helpers/messages.rs:86-95`**：那里 `severity` 与 `code` 是原样搬运的
/// （`severity: finding.severity, code: finding.code`），而 `10906334` 在参考侧有一条
/// 「`WARN` + 真码」的分支（`process_ui_syntax.rs:2482`，测试 `:2896` 期望
/// `("WARN", "10906334")` 共存）。接上 resources 索引那天，这里会产出 `WARN 10906334`，
/// 破掉「`WARN` 的码必须是 `-`」这条不变式——当前 18 条 `WARN` 全部配 `-`，0 例外。
const UNWIRED_UI_SYNTAX_CODES: [&str; 2] = ["10906217", "10906401"];

/// 判得出来、但**不接**的 1 条：`10905372`（`The value of 'enableWildcard' must be a Boolean
/// keyword.`，`shouldMonitorCheckWild` @39233）。
///
/// 依据一（金标实测，2026-11-27）：`fixtures/*/golden/` 对下面 15 条码
/// （`10905119 10905122 10905227 10905230 10905241 10905242 10905250 10905340 10905341 10905342
/// 10905360 10905365 10905367 10905372 10905404`）逐条 `grep -rl` **全空**，即现有 557 个 fixture
/// 的参考侧输出里一条都没有。所以接与不接在现有语料上不可分辨 —— 这条不是金标逼出来的，
/// 而是按锚点语义留出来的，不能拿「artifacts 一样」当它成立的理由。
///
/// 依据二（锚点语义）：它和 `10905250` 同走 `transformLog.errors.push({…, pos})`，行列不在产出
/// 时算，而由 `getTransformLog` 用 `transformLog.sourceFile` 补 —— 那个 `sourceFile` 是
/// `process_ui_syntax.js::processUISyntax` **最后设下的那个**。`validateUISyntax` 有四条调用链
/// （`pre_process.js::preProcess` @505、`process_visual.js::parseVisual` @1775、
/// `rollup-plugin-ets-typescript.js::validateEts` @22877、`jsBundlePreProcess` @23291），后两条
/// 不经过 `processUISyntax`，那条链上参考侧打出来的 `line/column` 是 undefined（打印 `-:-`）；
/// hvolt 只有「扫哪个文件就用哪个文件定锚」这一种口径，复现不了这段时序。
/// `10905250` 之所以接：`checkEnvDecorator` 只在 transform 链上被调到
/// （`collectComponentProps → traversalComponentProps`），时序只有一种可能。
///
/// 判据本身是活的：`validate_rules::monitor_decorator_arguments` 里
/// `should_monitor_check_wild` 已经实现并有单测（`a_non_boolean_enable_wildcard_reports_10905372`），
/// 只是这一条不并进汇总路。要放开就把这里改成空数组并删掉下面的 `filter`。
const UNWIRED_VALIDATE_RULES_CODES: [&str; 1] = ["10905372"];

/// The linter codes `linter_diagnostics` can print: exactly the codes of the rows
/// `arkts_linter::implemented_rules()` can produce. The contents are decided by that iterator, not
/// here — `every_linter_code_has_a_static_literal` compares the two lists, so **redoing the ArkTS
/// table in `arkts_linter.rs` (row count, fault numbering, refs) means re-deriving this one too**.
/// A code missing here does not swallow the diagnostic: it prints it as `-`, which the golden
/// comparison then reads as a malformed line.
const LINTER_CODES: [&str; 76] = [
    "10605001", "10605002", "10605003", "10605004", "10605005", "10605008", "10605014", "10605015",
    "10605016", "10605017", "10605019", "10605021", "10605022", "10605025", "10605027", "10605028",
    "10605029", "10605040", "10605046", "10605050", "10605051", "10605052", "10605053", "10605054",
    "10605055", "10605059", "10605060", "10605065", "10605066", "10605069", "10605071", "10605074",
    "10605079", "10605080", "10605083", "10605084", "10605087", "10605090", "10605091", "10605092",
    "10605093", "10605094", "10605096", "10605099", "10605102", "10605103", "10605104", "10605106",
    "10605111", "10605113", "10605114", "10605116", "10605121", "10605126", "10605128", "10605129",
    "10605130", "10605132", "10605134", "10605137", "10605138", "10605139", "10605140", "10605142",
    "10605143", "10605144", "10605146", "10605149", "10605150", "10605151", "10605156", "10605161",
    "10605162", "10605177", "10605179", "10605183",
];

/// 接线表目前为空：10 条 linter 规则全部接上了，一条也不再挡。
///
/// 三条来源都在 `arkts_linter.rs` 里改了**判据本身**，不是在这里挡住的：
///
/// * 锚点对齐参考侧（`ArkTSLinter_1_1` 的 `getHighlightRange`）打印的那个 token ——
///   `10605066` 的 `in`、`10605079` 的 catch 参数名、`10605080` 的 `in`、
///   `10605142` 的 `as`、`10605093` 的 `this`。这五条本文件的 checker 侧早就按同一
///   (line, column, code, message) 打过，linter 现在落在同一个字节上，由上面的
///   `dedup_by` 收成一行；
/// * `10605134`：`@Sendable` 类的字段归 `10605155`，局部变量参考不判（金标
///   `fixtures/definite-assign` 是 0 字节）；
/// * `10605037` / `10605119` / `10605120` / `10605148`：这四个 ref 只在 1.0 的
///   `faultsAttrs` 里，参考侧跑的 1.1 `faultsAttrs2` 没有它们（`new FaultAttributes(37`
///   等全文件 0 命中），552 份金标里也 0 条 —— 表里已改成 `Criterion::Unproduced`，
///   linter 不再产出。
const UNWIRED_LINTER_CODES: [&str; 0] = [];

/// 一份可以被 oxc 解析的视图：`build()` 体保留，UI 子块改写成尾随回调。
///
/// [`parser_view`] 把每个 `build() { … }` 体清空（[`blank_build_bodies`]），所以那棵树里
/// 既没有组件调用、也没有属性链 —— UI 体规则要的节点全在被清掉的那一段里。lowering 一直
/// 需要另一个视图（`lower/ets_component.rs`）：把 `Foo() { … }` 改写成
/// `Foo(args, () => { … })` 之后，UI 体就是普通 TypeScript —— 组件是 `CallExpression`，
/// 子组件是那个回调体里的语句，属性是 `StaticMemberExpression`。
///
/// 这份改写**插入**字面量，所以 `text` 里的 offset 不是源 offset：[`UiView::at`] 把它换回来。
/// 另外两处改写（`struct` → `class`、装饰器遮蔽）都是等长替换，不进这张表。
#[derive(Clone)]
struct UiView {
    text: String,
    /// `(text` 里插入开始的位置, 插入的字节数`)`，`text` 坐标。
    shifts: Vec<(usize, usize)>,
}

impl UiView {
    /// 把 `text` 里的一个 offset 换回源 offset。
    ///
    /// 每个起点在它之前的插入都把它后面的文本推右了那么多字节，按累计量减回去。锚点不会落在
    /// 插入文本的中间：插入的是 `, () =>` / `()` 这些记号，没有节点从它们中间开始。
    fn at(&self, offset: usize) -> usize {
        let added: usize = self
            .shifts
            .iter()
            .filter(|(starts, _)| *starts <= offset)
            .map(|(_, bytes)| *bytes)
            .sum();
        offset - added.min(offset)
    }
}

struct Checker<'a> {
    /// Names declared as `@Styles` in this file: a call to one is not an unknown attribute.
    style_names: std::collections::HashSet<String>,
    file: String,
    source: &'a str,
    /// Byte offset to (one-based line, one-based character column): the same measurement
    /// `ets_source_map::line_column` makes, and held to it by that module's tests. The
    /// arithmetic lives there rather than here so there is one implementation of it.
    line_index: LineIndex<'a>,
    out: Vec<Diagnostic>,
    /// Decorated data fields of the class being walked: name and the type the reference prints
    /// (`@State private sdkState: string` → `sdkState` → `String`). A call site on one of these
    /// names is `This expression is not callable`.
    data_fields: Vec<(String, &'static str)>,
    /// The same fields, kept for the whole file: a call site inside a `build()` body is not in
    /// the parsed tree (that body is blanked for the parser), so it is found in the token stream
    /// instead, and the name has to outlive the class walk.
    every_data_field: Vec<(String, &'static str)>,
    /// 被 import 的声明文件里的函数返回类型：名字 → 返回类型原文。
    declarations: Vec<(String, String)>,
    /// 已报过 `arkts-no-standalone-this` 的行号：同一行里的 `this.<x>` 不再报成员不存在
    /// （参考侧对静态方法只报前者）。
    standalone_this_lines: std::collections::HashSet<usize>,
    /// Default imports of system modules: the local name → the module it comes from. A member
    /// read on one is judged against the module's declared names
    /// (`Property 'AutoFinalizer' does not exist on type 'typeof util'.`, 8:24 of
    /// `fixtures/system-module-member`).
    default_system_imports: std::collections::HashMap<String, String>,
    /// Imported names that a parameter of the same spelling shadows in this file.
    shadowed_imports: std::collections::HashSet<String>,
    /// The ArkTS rules below are the *linter's*, and the reference runs the linter over `.ets`
    /// files only. A plain `.ts` file is TypeScript: `function () { … }` is legal there, and
    /// flagging it would fail a build the reference accepts (measured on
    /// `fixtures/favorite-configuration`, whose `common/utils/*.ts` were reported).
    lints: bool,
    /// Functions of this file declared without a return type. `arkts-no-implicit-return-types`
    /// fires when such a function returns a call to *another* such function: the reference can
    /// infer `1` and `"x"` but refuses to chain two inferences (`fixtures/arkts-return-types`).
    unannotated_fns: std::collections::BTreeSet<String>,
    /// Classes declared in this file. A reference to one is not an object the reference accepts
    /// (`arkts-no-classes-as-obj`, a warning).
    /// `const x = new SomeClass();` 的 `x -> SomeClass`：实例上的成员判定要用它
    /// （`Property 'notThere' does not exist on type 'Box'.`，
    /// `fixtures/type-instance-member` 的 8:17）。
    instances: std::collections::HashMap<String, String>,
    /// Classes with an `extends` clause: their declared members are only part of the surface.
    extended_classes: std::collections::HashSet<String>,
    /// 本文件函数的返回类型注解：`compute -> number`，用来判
    /// `const s: string = compute()`
    /// （`fixtures/type-return-mismatch` 的 6:7）。
    fn_returns: std::collections::HashMap<String, String>,
    /// 泛型函数的形参个数：`pair -> 2`，用来判显式类型实参数量
    /// （`fixtures/type-generic-arity` 的 6:18、6:13）。
    generic_arity: std::collections::HashMap<String, usize>,
    /// 本次调用已因类型实参数量不符报过：实参数量那条不再补
    /// （`fixtures/type-generic-arity` 只有类型实参那一条）。
    generic_mismatch: bool,
    /// 本文件是否命中过 linter 侧规则（决定参考侧的 FAQ 行）。
    linter_hit: bool,
    /// class 成员的声明类型：`Outer -> {inner: Inner}`，用来判 `outer.inner.notThere`
    /// （`fixtures/type-instance-member` 的嵌套形态）。
    class_member_types:
        std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    class_names: std::collections::BTreeSet<String>,
    /// Arguments each function of this file takes: `name -> (minimum, maximum)`.
    arity: std::collections::HashMap<String, (usize, usize)>,
    /// Locals declared with a primitive annotation: `name -> "string" | "number" | "boolean"`.
    primitives: std::collections::HashMap<String, &'static str>,
    /// Locals whose type is a number only by their initialiser: `let x = 1`.
    inferred_numbers: std::collections::HashSet<String>,
    /// Locals declared with a primitive union: `u -> [number, string]`.
    union_types: std::collections::HashMap<String, Vec<String>>,
    /// Property types of the file's interfaces: `Holder -> {count: "number"}`.
    member_types: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    /// Members each interface declares optional (`?`).
    optional_members: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// Interface types named by each function's parameters, by position.
    argument_types: std::collections::HashMap<String, Vec<String>>,
    /// Declared parameter types of the file's functions, by name.
    parameter_types: std::collections::HashMap<String, Vec<String>>,
    array_elements: std::collections::HashMap<String, String>,
    /// Names of the file's enums: a string literal is not one of their values.
    enums: std::collections::HashSet<String>,
    /// Locals the file declares as `any`/`unknown`, or as `x as any`: a function returning what
    /// they hold cannot have its return type inferred (`fixtures/arkts-any-unknown`, 1:10).
    any_locals: std::collections::HashSet<String>,
    /// Names this file declares more than once; their literals are not judged.
    merged_types: std::collections::HashSet<String>,
    /// Interfaces of this file that declare an index signature, with its offset and type. Their
    /// literals are judged by the index-signature scan, not by the member tables.
    index_signatures: std::collections::HashMap<String, (usize, String)>,

    /// Declared parameter types of the file's class methods, keyed `Class.method`.
    method_parameter_types: std::collections::HashMap<String, Vec<String>>,
    /// The declared return type of the function being walked, when it names such an interface.
    return_type: Option<String>,
    /// The primitive a function's declared return type spells, when it is one.
    return_spelling: Option<String>,
    /// Members of each class this file declares.
    members: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// Static members of each class this file declares: `class -> {name}`.
    statics: std::collections::HashMap<String, std::collections::HashSet<String>>,
    entries: std::collections::HashSet<String>,
    structs: std::collections::HashSet<String>,
    v2_classes: std::collections::HashSet<String>,
    observed_v2_classes: std::collections::HashSet<String>,
    /// Which class the walk is inside, for `this.<static>`.
    current_class: Option<String>,
    /// Locals and parameters annotated with a class of this file: `name -> class name`.
    class_locals: std::collections::HashMap<String, String>,
    /// 赋值左值上的成员名偏移：`options.newFileNames = [...]` 是写成员，不是读成员，
    /// 参考侧不按「类型没有该成员」报（`fixtures/configuration-page` 的 1282:13）。
    assignment_targets: std::collections::HashSet<usize>,
    /// How many arrow functions enclose the node being visited. A callback's parameter is typed by
    /// the call it is passed to, so an unannotated one there is not `any` (the reference stays
    /// silent for the `(err) => …` callbacks of `ets/EntryAbility.ets`).
    arrow_depth: usize,
    /// How many class methods enclose the node being visited. `this` is legal inside a method and
    /// rejected inside a stand-alone function (`arkts-no-standalone-this`).
    method_depth: usize,
    /// Offsets of the `function` declarations whose parent is a `SourceFile`/`ModuleBlock`, i.e.
    /// the ones that are *not* local functions. See [`module_scope_function_declarations`].
    module_functions: std::collections::HashSet<usize>,
    /// What each declaration says a value's type is. `arkts-no-props-by-index` reads a receiver's
    /// shape from here, because hvolt has no type checker to ask. See [`DeclaredShapes`].
    shapes: DeclaredShapes,
    /// UI 体的可解析视图（[`UiView`]）。`build()` 体在 [`parser_view`] 里是空的，
    /// 组件调用与属性链只有这里拿得到。第一次问的时候才算：多数文件没有 UI 体。
    ui_view: std::cell::OnceCell<Option<UiView>>,
}

impl Checker<'_> {
    /// 本文件的 [`UiView`]，只算一次。`None` 表示这份文件退回文本扫描。
    fn ui_syntax_view(&self) -> Option<&UiView> {
        self.ui_view.get_or_init(|| ui_view(self.source)).as_ref()
    }

    /// 数组字面量的每个元素都要能赋给元素类型（`numbers: number[] = [1, 'two']` 报在
    /// `'two'`，9:27 of `fixtures/type-assign-return-element`）。
    fn judge_array_initializer(
        &mut self,
        annotation: Option<&TSTypeAnnotation<'_>>,
        init: Option<&Expression<'_>>,
    ) {
        let Some(annotation) = annotation else {
            return;
        };
        let TSType::TSArrayType(array) = &annotation.type_annotation else {
            return;
        };
        let element = match array.element_type {
            TSType::TSNumberKeyword(_) => "number",
            TSType::TSStringKeyword(_) => "string",
            TSType::TSBooleanKeyword(_) => "boolean",
            _ => return,
        };
        let Some(Expression::ArrayExpression(literal)) = init else {
            return;
        };
        for item in &literal.elements {
            let spelling = match item {
                oxc_ast::ast::ArrayExpressionElement::NumericLiteral(_) => "number",
                oxc_ast::ast::ArrayExpressionElement::StringLiteral(_) => "string",
                oxc_ast::ast::ArrayExpressionElement::BooleanLiteral(_) => "boolean",
                _ => continue,
            };
            if spelling == element {
                continue;
            }
            self.push(
                "ERROR",
                "10505001",
                item.span().start as usize,
                trace_rule(
                    "L6694",
                    format!("Type '{spelling}' is not assignable to type '{element}'."),
                ),
            );
        }
    }

    /// `process_system_module.js`: an `@ohos.*` / `@system.*` request the SDK does not declare
    /// has no declaration file behind it. The reference reports it at the specifier instead of
    /// letting the runtime fail to resolve it (measured on `fixtures/ohos-missing-module`).
    /// Records `name -> class` when the annotation names a class of this file, so a member access
    /// through it can be judged (`Property 'notAReal' does not exist on type 'Holder'.`).
    fn remember_class_type(&mut self, pattern: &oxc_ast::ast::BindingPattern<'_>) {
        let (oxc_ast::ast::BindingPatternKind::BindingIdentifier(name), Some(annotation)) =
            (&pattern.kind, pattern.type_annotation.as_ref())
        else {
            return;
        };
        let oxc_ast::ast::TSType::TSTypeReference(reference) = &annotation.type_annotation else {
            return;
        };
        let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) = &reference.type_name else {
            return;
        };
        if self.members.contains_key(type_name.name.as_str()) {
            // The reference prints the type as written, arguments included
            // (`Property 'notAReal' does not exist on type 'Box<number>'.`, 10:41 of
            // `fixtures/type-generic-member`).
            let mut display = type_name.name.to_string();
            if let Some(arguments) = &reference.type_arguments {
                let rendered: Vec<String> = arguments
                    .params
                    .iter()
                    .map(|argument| match argument {
                        oxc_ast::ast::TSType::TSNumberKeyword(_) => "number".to_string(),
                        oxc_ast::ast::TSType::TSStringKeyword(_) => "string".to_string(),
                        oxc_ast::ast::TSType::TSBooleanKeyword(_) => "boolean".to_string(),
                        oxc_ast::ast::TSType::TSTypeReference(reference) => {
                            match &reference.type_name {
                                oxc_ast::ast::TSTypeName::IdentifierReference(identifier) => {
                                    identifier.name.to_string()
                                }
                                _ => "_".to_string(),
                            }
                        }
                        _ => "_".to_string(),
                    })
                    .collect();
                display = format!("{display}<{}>", rendered.join(", "));
            }
            // 同名局部在多处按不同类型声明时按名字全局映射会串台：
            // `fixtures/configuration-page` 里 `options` 既被标成本文件的 `ToastOptions`，
            // 又在新行上是 `new picker.DocumentSaveOptions()`，后者的成员在 SDK 里，
            // 于是 `options.newFileNames` 被报成「ToastOptions 没有该成员」（1282:13）。
            // 冲突时不登记，宁可不判。
            if self.class_locals.remove(name.name.as_str()).is_none() {
                self.class_locals.insert(name.name.to_string(), display);
            }
        } else {
            // The annotation names a type this file does not declare, so its members are unknown
            // here. An earlier declaration of the same name must not decide this one: two locals
            // called `budget` with different classes reported a field of the second as missing
            // from the first.
            if std::env::var("HVOLT_CLASS_TRACE").is_ok() {
                eprintln!(
                    "[class] cleared {} (annotation {})",
                    name.name.as_str(),
                    type_name.name
                );
            }
            self.class_locals.remove(name.name.as_str());
        }
    }

    fn check_system_request(&mut self, it: &ImportDeclaration<'_>) {
        let request = it.source.value.as_str();
        // `@hms.*` is the same shape of module, declared under the SDK's `hms/ets/api`
        // (`fixtures/hms-missing-symbol` measures the same wording there).
        if !(request.starts_with("@ohos.")
            || request.starts_with("@system.")
            || request.starts_with("@hms.")
            // `@kit.*` 的成员是聚合导入，仍要登记本地名，让 `typeof util` 的成员判定生效
            // （`fixtures/system-module-named-import` 的 4:19、5:22）。
            || request.starts_with("@kit."))
        {
            return;
        }
        // `@kit.*` 不在这里判定：KIT_TABLE 只装了带 `@kit.*.json` 配置的 kit，SDK 里真实存在
        // 但没有配置文件的 kit（`@kit.ShareKit`）会被它判成不存在，`fixtures/configuration-page`
        // 因此多出 10505001。要判就得看 `ets/kits/@kit.<Name>.d.ts` 是否存在，那是文件系统，
        // 不属于这个纯文本 pass。
        if !request.starts_with("@kit.") && system_module_declared(request) == Some(false) {
            self.push(
                "ERROR",
                "10505001",
                it.source.span.start as usize,
                format!("Cannot find module '{request}' or its corresponding type declarations."),
            );
            return;
        }
        // `process_system_module.js`: a named import the module's declaration does not have is
        // reported at the name, with the reference's own wording (`fixtures/ohos-missing-symbol`).
        if let Some(specifiers) = &it.specifiers {
            for specifier in specifiers.iter() {
                // 默认导入的系统模块：记住本地名，属性访问时按模块声明的名字判定。
                if let ImportDeclarationSpecifier::ImportDefaultSpecifier(default) = specifier {
                    let local = default.local.name.to_string();
                    if system_module_declared(request) == Some(true) {
                        self.default_system_imports
                            .insert(local, request.to_string());
                    }
                    continue;
                }
                let ImportDeclarationSpecifier::ImportSpecifier(specifier) = specifier else {
                    continue;
                };
                let imported = specifier.imported.name().as_str();
                let lookup =
                    kit_member_module(request, imported).unwrap_or_else(|| request.to_string());
                if system_module_has_symbol(&lookup, imported) != Some(false) {
                    // 具名导入的系统模块（`import { util } from "@kit.ArkTS"`）同样要记住本地名，
                    // 属性访问时按该模块声明的名字判定
                    // （`fixtures/system-module-named-import` 的 4:19、5:22）。
                    //
                    // 但首字母大写的是类、枚举或接口，不是命名空间：`AppStorageV2.connect`、
                    // `KeyCode.KEYCODE_ESCAPE` 读的是类型成员，参考侧不按「模块没有这个导出」判
                    // （`fixtures/kit-arkui-state`、`fixtures/declare-enum-value` 金标里都没有诊断）。
                    let local_name = specifier.local.name.to_string();
                    let is_namespace = local_name
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_lowercase());
                    let resolved = lookup.clone();
                    if is_namespace && system_module_declared(&resolved) == Some(true) {
                        self.default_system_imports.insert(local_name, resolved);
                    }
                    continue;
                }
                // `@kit.*` 的缺成员由 `visit_import_declaration` 的 kit 表分支报
                // （不带这条建议，`fixtures/system-module-named-import` 只有那一条）。
                if !request.starts_with("@kit.") {
                    self.push(
                        "ERROR",
                        "10505001",
                        specifier.span.start as usize,
                        format!(
                            "Module '\"{request}\"' has no exported member '{imported}'. Did you mean to use 'import {imported} from \"{request}\"' instead?"
                        ),
                    );
                }
            }
        }
    }

    /// 该偏移所在行若是无注解的 `const <name> = …`，返回 `name` 的偏移。
    fn unannotated_binding_at(&self, at: usize) -> Option<usize> {
        let start = self.source[..at.min(self.source.len())]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let end = self.source[at.min(self.source.len())..]
            .find('\n')
            .map(|i| at + i)
            .unwrap_or(self.source.len());
        let line = &self.source[start..end];
        let trimmed = line.trim_start();
        let rest = trimmed.strip_prefix("const ")?;
        let eq = rest.find('=')?;
        if rest[..eq].contains(':') {
            return None;
        }
        let name = rest[..eq].trim();
        if name.is_empty() {
            return None;
        }
        Some(start + (line.len() - trimmed.len()) + "const ".len())
    }

    /// A diagnostic that belongs to the file rather than to a position in it.
    fn push_file_level(&mut self, severity: &'static str, code: &'static str, message: String) {
        self.out.push(Diagnostic {
            severity,
            code,
            file: self.file.clone(),
            line: 0,
            column: 0,
            message,
        });
    }

    /// 类名当作可调用对象用的一条记录：四条 `10505001` 加一条 `arkts-no-classes-as-obj`。
    fn class_as_object(
        &mut self,
        object_start: usize,
        dot_start: usize,
        member_start: usize,
        call_end: usize,
        name: &str,
    ) {
        let (line, column) = self.position(object_start);
        if self
            .out
            .iter()
            .any(|d| d.line == line && d.column == column && d.message.contains("is not callable"))
        {
            return;
        }
        let member = self.source[member_start..]
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or("")
            .to_string();
        self.push(
            "ERROR",
            "10505001",
            object_start,
            format!(
                "Value of type 'typeof {name}' is not callable. Did you mean to include 'new'?"
            ),
        );
        self.push("ERROR", "10505001", dot_start, "'(' expected.".to_string());
        self.push(
            "ERROR",
            "10505001",
            member_start,
            format!("Cannot find name '{member}'."),
        );
        self.push("ERROR", "10505001", call_end, "',' expected.".to_string());
        self.push(
            "WARN",
            "-",
            object_start,
            "Classes cannot be used as objects (arkts-no-classes-as-obj)".to_string(),
        );
    }

    fn push(&mut self, severity: &'static str, code: &'static str, offset: usize, message: String) {
        // 参考侧的 FAQ 行只在真有 ArkTS linter 规则报错时出现
        // （`fixtures/ui-entry-count` 只有页面结构错误，没有这一行）。
        if message.contains("(arkts-") {
            self.linter_hit = true;
        }
        let (line, column) = self.position(offset);
        self.out.push(Diagnostic {
            severity,
            code,
            file: self.file.clone(),
            line,
            column,
            message,
        });
    }

    /// 1-based line, 1-based column counted in characters (the reference counts columns the way
    /// an editor shows them, not in bytes).
    ///
    /// The arithmetic is [`LineIndex`]'s, not this file's: the index must answer exactly what
    /// `ets_source_map::line_column` answers (that module sweeps their equality), so the clamp
    /// past the end and the retreat to a character boundary come along with it.
    fn position(&self, offset: usize) -> (usize, usize) {
        let position = self.line_index.line_col(offset);
        (position.line, position.column)
    }
}

impl Checker<'_> {
    /// The shape of an indexed receiver, from this file's declarations. See [`TypeShape`] for why
    /// an unresolvable receiver is not judged instead of being assumed to be a field.
    fn receiver_shape(&self, receiver: &Expression<'_>) -> TypeShape {
        match receiver {
            Expression::Identifier(identifier) => self
                .shapes
                .values
                .get(identifier.name.as_str())
                .copied()
                .unwrap_or(TypeShape::Unknown),
            // `isStringType` is whitelisted, and so is `isArrayLiteralExpression`.
            Expression::StringLiteral(_) | Expression::TemplateLiteral(_) => TypeShape::Indexable,
            Expression::ArrayExpression(_) => TypeShape::Sequence,
            Expression::ParenthesizedExpression(parenthesized) => {
                self.receiver_shape(&parenthesized.expression)
            }
            // `this.<field>[i]`: the field's annotation is the only declaration to read.
            Expression::StaticMemberExpression(member) => {
                if !matches!(&member.object, Expression::ThisExpression(_)) {
                    return TypeShape::Unknown;
                }
                let field = member.property.name.as_str();
                let own = self
                    .current_class
                    .as_ref()
                    .and_then(|class| self.shapes.fields.get(class))
                    .and_then(|fields| fields.get(field));
                own.or_else(|| {
                    self.shapes
                        .fields
                        .values()
                        .find_map(|fields| fields.get(field))
                })
                .copied()
                .unwrap_or(TypeShape::Unknown)
            }
            Expression::NewExpression(new) => match &new.callee {
                Expression::Identifier(identifier) => self
                    .shapes
                    .types
                    .get(identifier.name.as_str())
                    .copied()
                    .unwrap_or(TypeShape::Unknown),
                _ => TypeShape::Unknown,
            },
            _ => TypeShape::Unknown,
        }
    }

    /// Judges an object literal against the interface it is declared to be: value mismatches, a
    /// member the interface does not declare (with the untyped-literal rule), and a member the
    /// literal leaves out. `anchor` is where the missing-member line points — the declarator's name
    /// (`fixtures/type-missing-member`: 6:9) or the field's name
    /// (`fixtures/type-field-shape`: 8:10).
    fn judge_literal(
        &mut self,
        spelled: &str,
        expected: &std::collections::HashMap<String, String>,
        literal: &oxc_ast::ast::ObjectExpression<'_>,
        anchor: usize,
    ) {
        // An empty table is no information: judging a literal against it calls every property
        // excess and raises the untyped-literal rule as well.
        if expected.is_empty() {
            return;
        }
        // An index-signature interface answers every key, so the member tables do not describe it:
        // its literals are covered by `index_signature_literal_violations`.
        if self.index_signatures.contains_key(spelled) {
            return;
        }
        // A merged declaration has no single member list either; the reference reports the merge
        // itself and stops (`fixtures/type-declaration-merge`).
        if self.merged_types.contains(spelled) {
            return;
        }
        for (offset, message) in object_literal_violations(literal, expected) {
            self.push("ERROR", "10505001", offset, message);
        }
        let provided: std::collections::HashSet<&str> = literal
            .properties
            .iter()
            .filter_map(|property| match property {
                ObjectPropertyKind::ObjectProperty(property) => match &property.key {
                    PropertyKey::StaticIdentifier(key) => Some(key.name.as_str()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let mut excess: Vec<&str> = provided
            .iter()
            .copied()
            .filter(|member| !expected.contains_key(*member))
            .collect();
        excess.sort_unstable();
        if let Some(member) = excess.first() {
            let start = literal.span.start as usize;
            let at = self
                .source
                .get(start..)
                .and_then(|rest| rest.find(member))
                .map(|found| start + found)
                .unwrap_or(start);
            self.push(
                "ERROR",
                "10505001",
                at,
                trace_rule("L7003", format!(
                    "Type '{}' is not assignable to type '{spelled}'. Object literal may only specify known properties, and '{member}' does not exist in type '{spelled}'.",
                    object_spelling(literal)
                )),
            );
            self.push(
                "ERROR",
                "10605038",
                start,
                "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)"
                    .to_string(),
            );
        }
        // 字面量里带展开（`{ ...input }`）时字段来源在运行时才知道，不判缺字段
        // （`fixtures/arkts-spread-object` 只有 `arkts-no-spread` 一条）。
        if self
            .source
            .get(literal.span.start as usize..literal.span.end as usize)
            .is_some_and(|text| text.contains("..."))
        {
            return;
        }
        let optional = self
            .optional_members
            .get(spelled)
            .cloned()
            .unwrap_or_default();
        let mut missing: Vec<&String> = expected
            .keys()
            .filter(|member| !provided.contains(member.as_str()))
            .filter(|member| !optional.contains(member.as_str()))
            .collect();
        missing.sort();
        if let Some(member) = missing.first() {
            self.push(
                "ERROR",
                "10505001",
                anchor,
                format!(
                    "Property '{member}' is missing in type '{}' but required in type '{spelled}'.",
                    object_spelling(literal)
                ),
            );
        }
    }

    /// A cast that cannot be honest: `"s" as number` reports at the expression
    /// (`Conversion of type 'string' to type 'number' may be a mistake …`, 8:13 of
    /// `fixtures/type-union`). `as const` keeps its own rule.
    fn judge_conversion(&mut self, it: &oxc_ast::ast::TSAsExpression<'_>) {
        let found = match &it.expression {
            Expression::StringLiteral(_) => "string",
            Expression::NumericLiteral(_) => "number",
            Expression::BooleanLiteral(_) => "boolean",
            _ => return,
        };
        let wanted = match &it.type_annotation {
            TSType::TSNumberKeyword(_) => "number",
            TSType::TSStringKeyword(_) => "string",
            TSType::TSBooleanKeyword(_) => "boolean",
            _ => return,
        };
        if found == wanted {
            return;
        }
        self.push(
            "ERROR",
            "10505001",
            it.expression.span().start as usize,
            format!(
                "Conversion of type '{found}' to type '{wanted}' may be a mistake because neither type sufficiently overlaps with the other. If this was intentional, convert the expression to 'unknown' first."
            ),
        );
    }

    /// `this.name(` where `name` is a decorated data field, at the member name.
    ///
    /// The parsed tree cannot answer this: a `build()` body is blanked so the parser accepts the
    /// file at all, and that is exactly where the call site of
    /// `fixtures/member-collision` lives (line 15). The token stream has no such blind spot.
    fn scan_call_sites(&mut self) {
        if !self.lints || self.every_data_field.is_empty() {
            return;
        }
        use crate::build::lex::{tokenize, Kind};
        let tokens = tokenize(self.source);
        let mut index = 0usize;
        while index + 3 < tokens.len() {
            let ok = tokens[index].kind == Kind::Ident
                && self.source.get(tokens[index].start..tokens[index].end) == Some("this")
                && tokens[index + 1].is_punct('.')
                && tokens[index + 2].kind == Kind::Ident
                && tokens[index + 3].is_punct('(');
            if !ok {
                index += 1;
                continue;
            }
            let name = self
                .source
                .get(tokens[index + 2].start..tokens[index + 2].end);
            if let Some(name) = name {
                if let Some((_, display)) = self
                    .every_data_field
                    .iter()
                    .find(|(field, _)| field == name)
                {
                    let display = *display;
                    self.push(
                        "ERROR",
                        "10505001",
                        tokens[index + 2].start,
                        format!(
                            "This expression is not callable. Type '{display}' has no call signatures."
                        ),
                    );
                }
            }
            index += 4;
        }
    }
}

impl<'a> Visit<'a> for Checker<'_> {
    /// `"size" in bag` —— ArkTS 不支持 `in` 运算符（`arkts-no-in`，10605066，锚点是 `in`
    /// 关键字，`fixtures/arkts-in-and-dynamic-import` 的 10:17）。
    fn visit_binary_expression(&mut self, it: &oxc_ast::ast::BinaryExpression<'a>) {
        if self.lints && matches!(it.operator, oxc_syntax::operator::BinaryOperator::In) {
            let from = it.left.span().end as usize;
            let to = it.right.span().start as usize;
            let window = self.source.get(from..to).unwrap_or("");
            let at = window.find("in").map(|found| from + found).unwrap_or(from);
            self.push(
                "ERROR",
                "10605066",
                at,
                "\"in\" operator is not supported (arkts-no-in)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_binary_expression(self, it);
    }

    /// `throw "boom"` — only an `Error` may be thrown (`arkts-limited-throw`, 10605087 at the
    /// `throw` — 2:3 of `fixtures/arkts-throw-as-const`).
    fn visit_throw_statement(&mut self, it: &oxc_ast::ast::ThrowStatement<'a>) {
        if self.lints {
            let arbitrary = matches!(
                &it.argument,
                Expression::StringLiteral(_)
                    | Expression::NumericLiteral(_)
                    | Expression::BooleanLiteral(_)
                    | Expression::TemplateLiteral(_)
            );
            if arbitrary {
                self.push(
                    "ERROR",
                    "10605087",
                    it.span.start as usize,
                    "\"throw\" statements cannot accept values of arbitrary types (arkts-limited-throw)"
                        .to_string(),
                );
            }
        }
        oxc_ast_visit::walk::walk_throw_statement(self, it);
    }

    /// `for (const key in obj)` — at the `in` keyword (measured 2:18 of
    /// `fixtures/arkts-for-in`).
    fn visit_for_in_statement(&mut self, it: &oxc_ast::ast::ForInStatement<'a>) {
        if self.lints {
            let from = it.left.span().end as usize;
            let to = it.right.span().start as usize;
            let window = self.source.get(from..to).unwrap_or("");
            let at = window.find("in").map(|found| from + found).unwrap_or(from);
            self.push(
                "ERROR",
                "10605080",
                at,
                "\"for .. in\" is not supported (arkts-no-for-in)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_for_in_statement(self, it);
    }

    /// `bag[key]` on an object: ArkTS has no indexed access to fields (`arkts-no-props-by-index`,
    /// 10605029). `handleElementAccessExpression` (`typescript.js:164277`) decides it from the
    /// **type of the indexed expression** and reports there:
    ///
    /// ```js
    /// if (!isLibrarySymbol(sym) && !isArrayLiteralExpression(expr.expression)
    ///     && !this.isElementAcessAllowed(baseType, argType)) { report(47) }
    /// ```
    ///
    /// so what matters is the receiver's shape, not the shape of its index and not its name: an
    /// array, a tuple, a `Record`, a `Map`, a string, an `any`, an enum or a library type is
    /// whitelisted and legal (`SITES[i]` is an array read — reading it by index is not a field
    /// access), while a class, an interface or an object literal of this project is what the rule
    /// is about. [`DeclaredShapes`] answers the shape question from the declarations; anything it
    /// cannot answer stays [`TypeShape::Unknown`] and is not judged.
    ///
    /// Not gated on `self.lints`: ArkTS 1.1 lints `.ts` as well, and the text scan this replaces
    /// judged both extensions.
    fn visit_computed_member_expression(
        &mut self,
        it: &oxc_ast::ast::ComputedMemberExpression<'a>,
    ) {
        // `delete o["a"]` is the delete rule's business; the reference reports `arkts-no-delete`
        // there and not this one (`fixtures/unsupported-syntax`).
        let head = &self.source[..it.object.span().start as usize];
        if !head.trim_end().ends_with("delete")
            && self.receiver_shape(&it.object) == TypeShape::Object
        {
            self.push(
                "ERROR",
                "10605029",
                it.object.span().start as usize,
                "Indexed access is not supported for fields (arkts-no-props-by-index)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_computed_member_expression(self, it);
    }

    /// `arkts-no-any-unknown`: the annotation names the type `any` or `unknown`.
    fn visit_ts_type_annotation(&mut self, it: &TSTypeAnnotation<'a>) {
        if self.lints
            && matches!(
                it.type_annotation,
                TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
            )
        {
            let offset = it.type_annotation.span().start as usize;
            self.push(
                "ERROR",
                "10605008",
                offset,
                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_type_annotation(self, it);
    }

    /// The two Kit-import diagnostics the reference reports (`process_kit_import.js`).
    ///
    /// A Kit is the SDK's public namespace, so an import that names a symbol the Kit does not
    /// export is a compile error rather than something the runtime discovers: the reference
    /// prints `ETS2BUNDLE_EXTERNAL_IMPORT_NAME_NOT_EXPORTED_FROM_KIT` and the console code
    /// `10505001`, at the symbol. A side-effect-only import is the other error
    /// (`..._EMPTY_IMPORT_NOT_ALLOWED_WITH_KIT`, code `10311008`), reported at the statement.
    ///
    /// The Kit's symbol table is the one the build already loaded from the SDK
    /// (`load_kit_configs`); when it is not loaded nothing is claimed, because "not in a table I
    /// do not have" is not a diagnostic.
    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        let request = it.source.value.as_str();
        if request.starts_with("@kit.") {
            let empty: &[ImportDeclarationSpecifier<'a>] = &[];
            let specifiers = match &it.specifiers {
                Some(list) => list.as_slice(),
                None => empty,
            };
            if specifiers.is_empty() {
                self.push(
                    "ERROR",
                    "10311008",
                    it.span.start as usize,
                    format!(
                        "Can not use empty import(side-effect import) statement with Kit \
                         '{request}'."
                    ),
                );
            } else if let Some(table) = crate::build::stage::process_import::kit_table(request) {
                for specifier in specifiers {
                    let ImportDeclarationSpecifier::ImportSpecifier(named) = specifier else {
                        continue;
                    };
                    let name = match &named.imported {
                        ModuleExportName::IdentifierName(identifier) => {
                            identifier.name.as_str().to_string()
                        }
                        ModuleExportName::StringLiteral(literal) => {
                            literal.value.as_str().to_string()
                        }
                        // `import { a as "b" }` names a string export on the left and a local on
                        // the right; the imported name is what the Kit must export.
                        ModuleExportName::IdentifierReference(identifier) => {
                            identifier.name.as_str().to_string()
                        }
                    };
                    if table.contains_key(&name) {
                        continue;
                    }
                    self.push(
                        "ERROR",
                        "10505001",
                        named.span.start as usize,
                        format!("Module '\"{request}\"' has no exported member '{name}'."),
                    );
                }
            }
        }
        self.check_system_request(it);
        oxc_ast_visit::walk::walk_import_declaration(self, it);
    }

    /// `arkts-no-ctor-signatures-iface` (10605027): a construct signature in an interface, at the
    /// `new` (2:3 of `fixtures/arkts-iface-and-stdlib`).
    fn visit_ts_construct_signature_declaration(
        &mut self,
        it: &TSConstructSignatureDeclaration<'a>,
    ) {
        if self.lints {
            self.push(
                "ERROR",
                "10605027",
                it.span.start as usize,
                "Construct signatures are not supported in interfaces (arkts-no-ctor-signatures-iface)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_construct_signature_declaration(self, it);
    }

    /// Two more syntactic refusals, anchored where the reference anchors them
    /// (`fixtures/arkts-ctor-and-casts`): a constructor parameter that declares a field, at the
    /// `public` (2:15), and an angle-bracket cast, at the `<` (10:19).
    /// A parameter that carries a modifier declares a field (`constructor(public label: string)`),
    /// which ArkTS refuses. The parser keeps the modifiers on the parameter, so the test is the
    /// presence of one; the anchor is the parameter's first token (2:15, the `public`).
    /// `arkts-no-any-unknown` for a parameter written without a type: the reference reports the
    /// parameter's own name (measured 11:21 of `fixtures/type-implicit-any`), not the function.
    fn visit_arrow_function_expression(&mut self, it: &oxc_ast::ast::ArrowFunctionExpression<'a>) {
        self.arrow_depth += 1;
        oxc_ast_visit::walk::walk_arrow_function_expression(self, it);
        self.arrow_depth -= 1;
    }

    fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
        self.remember_class_type(&it.pattern);
        if self.lints {
            if let Some(offset) = destructuring_parameter(it) {
                self.push(
                    "ERROR",
                    "10605091",
                    offset,
                    "Destructuring parameter declarations are not supported (arkts-no-destruct-params)"
                        .to_string(),
                );
            }
        }
        if self.lints
            && self.arrow_depth == 0
            && it.pattern.type_annotation.is_none()
            && matches!(
                it.pattern.kind,
                oxc_ast::ast::BindingPatternKind::BindingIdentifier(_)
            )
        {
            self.push(
                "ERROR",
                "10605008",
                it.pattern.span().start as usize,
                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
            );
        }
        if self.lints
            && (it.accessibility.is_some()
                || it.readonly
                || it.r#override
                || !it.decorators.is_empty())
        {
            self.push(
                "ERROR",
                "10605025",
                it.span.start as usize,
                "Declaring fields in \"constructor\" is not supported (arkts-no-ctor-prop-decls)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_formal_parameter(self, it);
    }

    fn visit_ts_type_assertion(&mut self, it: &TSTypeAssertion<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605053",
                it.span.start as usize,
                "Only \"as T\" syntax is supported for type casts (arkts-as-casts)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_type_assertion(self, it);
    }

    /// Three more shapes, anchored where the reference anchors them
    /// (`fixtures/arkts-classes-and-enums`): the `new` of a constructor type (10:16), the first
    /// member of an enum whose members disagree in kind (3:3), and a class used as a value
    /// (13:10, a warning).
    fn visit_ts_constructor_type(&mut self, it: &TSConstructorType<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605106",
                it.span.start as usize,
                "Constructor function type is not supported (arkts-no-ctor-signatures-funcs)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_constructor_type(self, it);
    }

    fn visit_ts_enum_declaration(&mut self, it: &TSEnumDeclaration<'a>) {
        if self.lints {
            // An enum that takes a name the SDK already declares: the merge is refused, and each
            // of its members is a duplicate identifier (measured 1:1 and 2:3/3:3 of
            // `fixtures/arkts-enum-merging` with `enum Color { Red, Green }`).
            let name = it.id.name.to_string();
            if sdk_declares(&name) == Some(true) {
                self.push(
                    "ERROR",
                    "10605113",
                    it.span.start as usize,
                    "\"enum\" declaration merging is not supported (arkts-no-enum-merging)"
                        .to_string(),
                );
                for member in &it.body.members {
                    let member_name = match &member.id {
                        oxc_ast::ast::TSEnumMemberName::Identifier(identifier) => {
                            identifier.name.to_string()
                        }
                        oxc_ast::ast::TSEnumMemberName::String(name) => name.value.to_string(),
                        _ => continue,
                    };
                    self.push(
                        "ERROR",
                        "10505001",
                        member.id.span().start as usize,
                        format!("Duplicate identifier '{member_name}'."),
                    );
                }
            }
            let kind_of = |member: &oxc_ast::ast::TSEnumMember<'a>| -> u8 {
                match member.initializer.as_ref() {
                    Some(Expression::NumericLiteral(_)) => 1,
                    Some(Expression::StringLiteral(_)) => 2,
                    _ => 0,
                }
            };
            let first = it.body.members.first().map(kind_of).unwrap_or(0);
            // The rule is reported at the member that breaks the kind, not at the first one
            // (`fixtures/arkts-classes-and-enums`: `A = 1` is fine, `B = "b"` is 3:3).
            let offender = it.body.members.iter().find(|member| {
                let kind = kind_of(member);
                kind != 0 && first != 0 && kind != first
            });
            if let Some(member) = offender.filter(|_| first != 0) {
                {
                    // The parser's span for an enum member does not land on the member's name
                    // (measured: it pointed into the `enum` keyword), so the name is found in the
                    // source from the body's start instead.
                    let name = match &member.id {
                        oxc_ast::ast::TSEnumMemberName::Identifier(id) => id.name.to_string(),
                        oxc_ast::ast::TSEnumMemberName::String(literal) => {
                            literal.value.to_string()
                        }
                        _ => String::new(),
                    };
                    let from = it.body.span.start as usize;
                    let offset = self
                        .source
                        .get(from..)
                        .and_then(|rest| rest.find(&name))
                        .map(|found| from + found)
                        .unwrap_or(from);
                    self.push(
                        "ERROR",
                        "10605111",
                        offset,
                        "Enumeration members can be initialized only with compile time expressions of the same type (arkts-no-enum-mixed-types)"
                            .to_string(),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_ts_enum_declaration(self, it);
    }

    /// `arkts-limited-stdlib` (10605144): members the reference's restricted standard library
    /// refuses. Measured on `fixtures/arkts-iface-and-stdlib` — `Object.assign` (22:10),
    /// `Object.freeze` (2:18) and `Object.create` (5:19) are refused, while `Object.entries`,
    /// `Object.getOwnPropertyNames`, `Date.parse`, `parseInt` and `JSON.stringify` are not, so the
    /// table holds exactly the measured members, anchored at the `Object` identifier.
    fn visit_call_expression(&mut self, it: &oxc_ast::ast::CallExpression<'a>) {
        // `Counter.bump()`：类名当可调用对象用。参考侧对这种「类名 + 成员方法调用」
        // 出四条 10505001（不能调用 / 期望 `(` / 找不到成员名 / 期望 `,`）与一条
        // `arkts-no-classes-as-obj` 的 WARN；属性访问（`Widget.width`）不同，只出
        // `10605093`。两处都是实跑读数：`fixtures/arkts-standalone-this-static`
        // 的 14:15、14:22、14:23、14:29，以及探测工程 `probe-class-obj` 的 4:18。
        if false && self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if let Expression::Identifier(object) = &member.object {
                    if self.class_names.contains(object.name.as_str()) {
                        let name = object.name.as_str().to_string();
                        self.class_as_object(
                            object.span.start as usize,
                            (member.property.span.start as usize).saturating_sub(1),
                            member.property.span.start as usize,
                            it.span.end as usize,
                            &name,
                        );
                    }
                }
            }
        }
        // 显式类型实参数量与形参不符：`pair<number>(1)` 对 `pair<Left, Right>`
        // （`fixtures/type-generic-arity` 的 6:18 与 6:13）。
        if self.lints {
            if let Expression::Identifier(callee) = &it.callee {
                if let Some(expected) = self.generic_arity.get(callee.name.as_str()).copied() {
                    if let Some(arguments) = &it.type_arguments {
                        let given = arguments.params.len();
                        if given != expected {
                            // 锚在第一个类型实参（`pair<number>` 的 `number`，6:18）。
                            let first = arguments
                                .params
                                .first()
                                .map(|param| param.span().start as usize)
                                .unwrap_or(arguments.span.start as usize);
                            self.push(
                                "ERROR",
                                "10505001",
                                first,
                                format!("Expected {expected} type arguments, but got {given}."),
                            );
                            self.generic_mismatch = true;
                            self.push(
                                "ERROR",
                                "10605034",
                                it.span.start as usize,
                                "Type inference in case of generic function calls is limited (arkts-no-inferred-generic-params)"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
        }
        if self.generic_mismatch {
            self.generic_mismatch = false;
            oxc_ast_visit::walk::walk_call_expression(self, it);
            return;
        }
        // `Expected N arguments, but got M.` — anchored at the call's closing `)` (measured 8:22 of
        // `fixtures/type-call-arity`).
        if self.lints {
            if let Expression::Identifier(callee) = &it.callee {
                if let Some((minimum, maximum)) = self.arity.get(callee.name.as_str()) {
                    let given = it.arguments.len();
                    if given > *maximum || given < *minimum {
                        let expected = if *maximum == usize::MAX {
                            format!("at least {minimum}")
                        } else if minimum == maximum {
                            format!("{minimum}")
                        } else {
                            format!("{minimum}-{maximum}")
                        };
                        // Too many: anchored at the last argument it was given
                        // (6:22 of `fixtures/type-call-arity`). Too few: anchored at the callee
                        // (5:13 of `fixtures/ts-argument-count-and-type`).
                        let offset = if given > *maximum {
                            it.arguments
                                .last()
                                .map(|argument| argument.span().start as usize)
                                .unwrap_or_else(|| it.span.end.saturating_sub(1) as usize)
                        } else {
                            it.callee.span().start as usize
                        };
                        self.push(
                            "ERROR",
                            "10505001",
                            offset,
                            format!("Expected {expected} arguments, but got {given}."),
                        );
                    }
                }
            }
        }
        // `takeHolder({ count: "x" })` where the parameter is `Holder`: at the property name
        // (measured 11:23 of `fixtures/type-object-shape`).
        if self.lints {
            if let Expression::Identifier(callee) = &it.callee {
                if let Some(types) = self.argument_types.get(callee.name.as_str()).cloned() {
                    for (index, argument) in it.arguments.iter().enumerate() {
                        let Some(type_name) = types.get(index) else {
                            continue;
                        };
                        if type_name.is_empty() {
                            continue;
                        }
                        let Some(expected) = self.member_types.get(type_name).cloned() else {
                            continue;
                        };
                        let Some(Expression::ObjectExpression(literal)) = argument.as_expression()
                        else {
                            continue;
                        };
                        for (offset, message) in object_literal_violations(literal, &expected) {
                            self.push("ERROR", "10505001", offset, message);
                        }
                    }
                }
            }
        }
        // `xs.push("s")` on a `number[]`: at the argument (measured 3:11 of `fixtures/type-array`).
        if self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if let Expression::Identifier(object) = &member.object {
                    if let Some(element) = self.array_elements.get(object.name.as_str()).cloned() {
                        if matches!(member.property.name.as_str(), "push" | "unshift") {
                            for argument in &it.arguments {
                                let Some(expression) = argument.as_expression() else {
                                    continue;
                                };
                                let found = match expression {
                                    Expression::StringLiteral(_) => "string",
                                    Expression::NumericLiteral(_) => "number",
                                    Expression::BooleanLiteral(_) => "boolean",
                                    _ => continue,
                                };
                                if found != element {
                                    self.push(
                                        "ERROR",
                                        "10505001",
                                        expression.span().start as usize,
                                        format!(
                                            "Argument of type '{found}' is not assignable to parameter of type '{element}'."
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        // `counter.bump("x")` where the method takes a `number`: at the argument (measured 12:16 of
        // `fixtures/type-return`).
        if self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if let Expression::Identifier(object) = &member.object {
                    if let Some(class) = self.class_locals.get(object.name.as_str()).cloned() {
                        let base = class.split('<').next().unwrap_or(&class).to_string();
                        let key = format!("{}.{}", base, member.property.name);
                        if let Some(types) = self.method_parameter_types.get(&key).cloned() {
                            for (index, argument) in it.arguments.iter().enumerate() {
                                let Some(expected) = types.get(index) else {
                                    continue;
                                };
                                let Some(expression) = argument.as_expression() else {
                                    continue;
                                };
                                let found = match expression {
                                    Expression::StringLiteral(_) => "string",
                                    Expression::NumericLiteral(_) => "number",
                                    Expression::BooleanLiteral(_) => "boolean",
                                    _ => continue,
                                };
                                if expected != "_" && found != expected {
                                    self.push(
                                        "ERROR",
                                        "10505001",
                                        expression.span().start as usize,
                                        format!(
                                            "Argument of type '{found}' is not assignable to parameter of type '{expected}'."
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        // A call that hands a string literal to a `number` parameter, or the other way round:
        // `Argument of type 'string' is not assignable to parameter of type 'number'.` at the
        // argument (measured 6:15 of `fixtures/type-call-argument`).
        if self.lints {
            if let Expression::Identifier(callee) = &it.callee {
                if let Some(types) = self.parameter_types.get(callee.name.as_str()).cloned() {
                    for (index, argument) in it.arguments.iter().enumerate() {
                        let Some(expected) = types.get(index) else {
                            continue;
                        };
                        let Some(expression) = argument.as_expression() else {
                            continue;
                        };
                        let found = match expression {
                            Expression::StringLiteral(_) => "string",
                            Expression::NumericLiteral(_) => "number",
                            Expression::BooleanLiteral(_) => "boolean",
                            _ => continue,
                        };
                        if expected != "_" && found != expected {
                            self.push(
                                "ERROR",
                                "10505001",
                                expression.span().start as usize,
                                format!(
                                    "Argument of type '{found}' is not assignable to parameter of type '{expected}'."
                                ),
                            );
                        }
                    }
                }
            }
        }
        // `arkts-no-func-apply-call` (10605152): `f.apply(…)` and `f.call(…)`, at the method name
        // (measured 14:26 of `fixtures/arkts-indexed-and-apply`); `f.bind(…)` is accepted.
        if self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if matches!(member.property.name.as_str(), "apply" | "call") {
                    self.push(
                        "ERROR",
                        "10605152",
                        member.property.span.start as usize,
                        "'Function.apply', 'Function.call' are not supported (arkts-no-func-apply-call)"
                            .to_string(),
                    );
                }
                // `f.bind(…)` is refused too, as a warning with no code of its own
                // (12:17 of `fixtures/arkts-indexed-and-apply`).
                if member.property.name.as_str() == "bind" {
                    self.push(
                        "WARN",
                        "-",
                        member.property.span.start as usize,
                        "'Function.bind' is not supported (arkts-no-func-bind)".to_string(),
                    );
                }
            }
        }
        if self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if let Expression::Identifier(object) = &member.object {
                    if object.name.as_str() == "Object"
                        && matches!(
                            member.property.name.as_str(),
                            "assign" | "freeze" | "create"
                        )
                    {
                        self.push(
                            "ERROR",
                            "10605144",
                            object.span.start as usize,
                            "Usage of standard library is restricted (arkts-limited-stdlib)"
                                .to_string(),
                        );
                        // `Object.assign({}, …)`: the parameters are untyped, so the literal has
                        // no contextual type either and draws the same rule a declarator would
                        // (7:24 of `fixtures/arkts-iface-and-stdlib`). An object literal passed to
                        // a typed parameter — the ordinary component call — does not.
                        if member.property.name.as_str() == "assign" {
                            for argument in &it.arguments {
                                if let Some(Expression::ObjectExpression(literal)) =
                                    argument.as_expression()
                                {
                                    self.push(
                                        "ERROR",
                                        "10605038",
                                        literal.span.start as usize,
                                        "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)".to_string(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_call_expression(self, it);
    }

    /// `new Holder(...)` names the class as a constructor, which is allowed; every other mention
    /// of a class name is a value use.
    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        for argument in &it.arguments {
            if let Some(expression) = argument.as_expression() {
                self.visit_expression(expression);
            }
        }
    }

    /// Five type forms ArkTS does not have, each anchored where the reference anchors it
    /// (`fixtures/arkts-type-shapes`): the indexed signature's `[` (2:3), a conditional type's
    /// check type (5:23), a mapped type's `{` (7:15), the `typeof` (12:15), and an object literal
    /// used as a type (17:16).
    fn visit_ts_index_signature(&mut self, it: &TSIndexSignature<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605017",
                it.span.start as usize,
                "Indexed signatures are not supported (arkts-no-indexed-signatures)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_index_signature(self, it);
    }

    fn visit_ts_conditional_type(&mut self, it: &TSConditionalType<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605022",
                it.check_type.span().start as usize,
                "Conditional types are not supported (arkts-no-conditional-types)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_conditional_type(self, it);
    }

    fn visit_ts_mapped_type(&mut self, it: &TSMappedType<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605083",
                it.span.start as usize,
                "Mapped type expression is not supported (arkts-no-mapped-types)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_mapped_type(self, it);
    }

    fn visit_ts_type_query(&mut self, it: &TSTypeQuery<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605060",
                it.span.start as usize,
                "\"typeof\" operator is allowed only in expression contexts (arkts-no-type-query)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_type_query(self, it);
    }

    /// `arkts-no-utility-types` (10605138): a utility type ArkTS does not carry, at the type
    /// name (`Exclude<string | number, string>` → 2:17 of `fixtures/arkts-utility-types`).
    ///
    /// `Partial`, `Required`, `Readonly` and `Record` are the ones ArkTS keeps: the reference
    /// reports nothing for `Required<…>` while it reports the `Exclude<…>` beside it.
    fn visit_ts_type_reference(&mut self, it: &TSTypeReference<'a>) {
        if self.lints {
            if let TSTypeName::IdentifierReference(name) = &it.type_name {
                if UNSUPPORTED_UTILITY_TYPES.contains(&name.name.as_str()) {
                    self.push(
                        "ERROR",
                        "10605138",
                        it.span.start as usize,
                        "Some of utility types are not supported (arkts-no-utility-types)"
                            .to_string(),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_ts_type_reference(self, it);
    }

    fn visit_ts_type_literal(&mut self, it: &TSTypeLiteral<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605040",
                it.span.start as usize,
                "Object literals cannot be used as type declarations (arkts-no-obj-literals-as-types)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_type_literal(self, it);
    }

    /// `arkts-no-call-signatures` (10605014): a call signature in an interface, at the `(`
    /// (measured 2:3 of `fixtures/arkts-call-signature-and-symbol`).
    fn visit_ts_call_signature_declaration(
        &mut self,
        it: &oxc_ast::ast::TSCallSignatureDeclaration<'a>,
    ) {
        if self.lints {
            self.push(
                "ERROR",
                "10605014",
                it.span.start as usize,
                "Use \"class\" instead of a type with call signature (arkts-no-call-signatures)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_call_signature_declaration(self, it);
    }

    /// `arkts-no-symbol` (10605002): the `symbol` type, at the keyword (measured 9:28 and 9:37 —
    /// the parameter's type and the return type).
    fn visit_ts_symbol_keyword(&mut self, it: &oxc_ast::ast::TSSymbolKeyword) {
        if self.lints {
            self.push(
                "ERROR",
                "10605002",
                it.span.start as usize,
                "\"Symbol()\" API is not supported (arkts-no-symbol)".to_string(),
            );
        }
    }

    /// An ambient module declaration is refused at the `declare` (10605128, measured 1:1 of
    /// `fixtures/arkts-ambient-decl`). A probe that also carried an overloaded function and a
    /// default export drew a second diagnostic — `Invalid module name in augmentation, module
    /// 'virtual' cannot be found.` at the name — that this fixture does not reproduce, so only the
    /// rule is judged until the condition behind that one is measured.
    fn visit_ts_module_declaration(&mut self, it: &oxc_ast::ast::TSModuleDeclaration<'a>) {
        // `namespace Utils { … }` is not ambient and the reference accepts it
        // (`fixtures/arkts-namespace` builds clean); only `declare module …` is this rule's
        // business. The declaration is reset afterwards because a nested `namespace` inside a
        // `declare module` inherits the flag.
        if self.lints && it.declare {
            self.push(
                "ERROR",
                "10605128",
                it.span.start as usize,
                "Ambient module declaration is not supported (arkts-no-ambient-decls)".to_string(),
            );
            // `declare global { … }` 另报一条：全局增强只能在外部模块或环境模块声明里嵌套，
            // 锚在 `global`（`fixtures/ts-declare-global` 的 2:9）。
            if matches!(
                &it.id,
                oxc_ast::ast::TSModuleDeclarationName::Identifier(id)
                    if id.name.as_str() == "global"
            ) {
                self.push(
                    "ERROR",
                    "10505001",
                    it.id.span().start as usize,
                    "Augmentations for the global scope can only be directly nested in external modules or ambient module declarations."
                        .to_string(),
                );
            }
        }
        oxc_ast_visit::walk::walk_ts_module_declaration(self, it);
    }

    /// `arkts-no-aliases-by-index` (10605028), reported at the indexed type.
    fn visit_ts_indexed_access_type(&mut self, it: &oxc_ast::ast::TSIndexedAccessType<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605028",
                indexed_access_violation(it),
                "Indexed access types are not supported (arkts-no-aliases-by-index)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_ts_indexed_access_type(self, it);
    }

    /// `arkts-no-as-const` (10605142): an `as const` assertion, anchored at the `as`
    /// (measured 6:28 of `fixtures/arkts-as-const`).
    fn visit_ts_as_expression(&mut self, it: &oxc_ast::ast::TSAsExpression<'a>) {
        if self.lints {
            // `x as unknown` names the type just as an annotation does
            // (`9:29` of `fixtures/arkts-utility-types`).
            if matches!(
                it.type_annotation,
                TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
            ) {
                self.push(
                    "ERROR",
                    "10605008",
                    it.type_annotation.span().start as usize,
                    "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                        .to_string(),
                );
            }
            if let TSType::TSTypeReference(reference) = &it.type_annotation {
                if matches!(&reference.type_name,
                    oxc_ast::ast::TSTypeName::IdentifierReference(name) if name.name.as_str() == "const")
                {
                    let after = it.expression.span().end as usize;
                    let offset = self
                        .source
                        .get(after..)
                        .and_then(|rest| rest.find("as"))
                        .map(|at| after + at)
                        .unwrap_or(after);
                    self.push(
                        "ERROR",
                        "10605142",
                        offset,
                        "\"as const\" assertions are not supported (arkts-no-as-const)".to_string(),
                    );
                    // The literal under the assertion has no contextual type either (10605038 at
                    // the `{` — 5:16 of `fixtures/arkts-throw-as-const`).
                    if let Expression::ObjectExpression(literal) = &it.expression {
                        self.push(
                            "ERROR",
                            "10605038",
                            literal.span.start as usize,
                            "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)"
                                .to_string(),
                        );
                    }
                }
            }
        }
        self.judge_conversion(it);
        oxc_ast_visit::walk::walk_ts_as_expression(self, it);
    }

    /// `arkts-no-private-identifiers` (10605003): a `#name`, at the `#` on both its declaration and
    /// its use (measured 2:3 and 5:17 of `fixtures/arkts-private-identifiers`).
    fn visit_private_field_expression(&mut self, it: &oxc_ast::ast::PrivateFieldExpression<'a>) {
        if self.lints {
            self.push(
                "ERROR",
                "10605003",
                it.field.span.start as usize,
                "Private \"#\" identifiers are not supported (arkts-no-private-identifiers)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_private_field_expression(self, it);
    }

    /// `arkts-no-untyped-obj-literals` (10605038): an object literal with no contextual type, at
    /// the `{`. Measured on `fixtures/arkts-object-shapes`: `return { ...a }` (2:10) and
    /// `const o = { … }` without an annotation (10:13); the same literal passed to a typed
    /// parameter is accepted, so only these two positions are judged.
    /// A member the primitive does not have (`Property 'notARealMethod' does not exist on type
    /// 'string'.`, 7:24 of `fixtures/type-primitive-member`).
    fn visit_static_member_expression(&mut self, it: &oxc_ast::ast::StaticMemberExpression<'a>) {
        // 读取 `<Class>.prototype`（不是赋值目标）同样被拒
        // （`fixtures/arkts-prototype-read` 的 6:18）。
        // 嵌套实例成员：`outer.inner.notThere`（`outer -> Outer`，`Outer.inner -> Inner`）。
        if self.lints {
            if let Expression::StaticMemberExpression(inner) = &it.object {
                if let Expression::Identifier(root) = &inner.object {
                    if let Some(root_class) = self.instances.get(root.name.as_str()) {
                        let inner_type = self
                            .class_member_types
                            .get(root_class)
                            .and_then(|fields| fields.get(inner.property.name.as_str()))
                            .cloned();
                        if let Some(inner_type) = inner_type {
                            let member = it.property.name.as_str();
                            let known = self.extended_classes.contains(&inner_type)
                                || self
                                    .members
                                    .get(&inner_type)
                                    .map(|set| set.is_empty() || set.contains(member))
                                    .unwrap_or(true);
                            if !known {
                                self.push(
                                    "ERROR",
                                    "10505001",
                                    it.property.span.start as usize,
                                    trace_rule(
                                        "L8069",
                                        format!(
                                        "Property '{member}' does not exist on type '{inner_type}'."
                                    ),
                                    ),
                                );
                                if let Some(binding) =
                                    self.unannotated_binding_at(it.property.span.start as usize)
                                {
                                    self.push(
                                        "ERROR",
                                        "10605008",
                                        binding,
                                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                                            .to_string(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        // 实例上不存在的成员：`class Box { value }` 的 `box.notThere`
        // （`fixtures/type-instance-member` 的 8:17、8:7）。
        if self.lints {
            if let Expression::Identifier(object) = &it.object {
                let local = object.name.as_str();
                let class = self.instances.get(local).cloned();
                if let Some(class) = class {
                    let member = it.property.name.as_str();
                    let known = self.extended_classes.contains(&class)
                        || self
                            .members
                            .get(&class)
                            .map(|set| set.is_empty() || set.contains(member))
                            .unwrap_or(true);
                    if !known {
                        self.push(
                            "ERROR",
                            "10505001",
                            it.property.span.start as usize,
                            trace_rule(
                                "L8108",
                                format!("Property '{member}' does not exist on type '{class}'."),
                            ),
                        );
                        if let Some(binding) =
                            self.unannotated_binding_at(it.property.span.start as usize)
                        {
                            self.push(
                                "ERROR",
                                "10605008",
                                binding,
                                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
        }
        if self.lints && it.property.name.as_str() == "prototype" {
            if let Expression::Identifier(constructor) = &it.object {
                if self.class_names.contains(constructor.name.as_str()) {
                    self.push(
                        "ERROR",
                        "10605136",
                        it.property.span.start as usize,
                        "Prototype assignment is not supported (arkts-no-prototype-assignment)"
                            .to_string(),
                    );
                }
            }
        }
        // `util.AutoFinalizer`: a member the system module's declaration does not carry
        // (`Property 'AutoFinalizer' does not exist on type 'typeof util'.`, 8:24 of
        // `fixtures/system-module-member`).
        if let Expression::Identifier(object) = &it.object {
            if let Some(request) = self
                .default_system_imports
                .get(object.name.as_str())
                .filter(|_| !self.shadowed_imports.contains(object.name.as_str()))
                .cloned()
            {
                let member = it.property.name.as_str();
                if system_module_has_value(&request, member) == Some(false) {
                    self.push(
                        "ERROR",
                        "10505001",
                        it.property.span.start as usize,
                        trace_rule(
                            "L8153",
                            format!(
                                "Property '{member}' does not exist on type 'typeof {}'.",
                                object.name
                            ),
                        ),
                    );
                    // 少了成员的读取落在无注解的 `const` 上时，参考侧再报一条 any
                    // （`fixtures/system-module-named-import` 的 5:7）。
                    if let Some(binding) =
                        self.unannotated_binding_at(it.property.span.start as usize)
                    {
                        self.push(
                            "ERROR",
                            "10605008",
                            binding,
                            "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                                .to_string(),
                        );
                    }
                }
            }
        }
        if self.lints {
            // An element of an array local: `xs.push("s")` is refused at the argument and
            // `xs.notAReal` as a member the array does not have (3:11 and 4:13 of
            // `fixtures/type-array`).
            if let Expression::Identifier(object) = &it.object {
                if let Some(element) = self.array_elements.get(object.name.as_str()).cloned() {
                    let member = it.property.name.as_str();
                    if !ARRAY_MEMBERS.contains(&member) {
                        self.push(
                            "ERROR",
                            "10505001",
                            it.property.span.start as usize,
                            trace_rule(
                                "L8186",
                                format!(
                                    "Property '{member}' does not exist on type '{element}[]'."
                                ),
                            ),
                        );
                    }
                }
            }
            if let Expression::Identifier(object) = &it.object {
                // `Property 'notAReal' does not exist on type 'Holder'.` — a class of this file,
                // reached through a local or a parameter annotated with it (measured 10:51 of
                // `fixtures/type-class-member`).
                if let Some(class) = self.class_locals.get(object.name.as_str()).cloned() {
                    if self
                        .assignment_targets
                        .contains(&(it.property.span.start as usize))
                    {
                        oxc_ast_visit::walk::walk_static_member_expression(self, it);
                        return;
                    }
                    // The table is keyed by the base name; the message shows the written type.
                    let base = class.split('<').next().unwrap_or(&class).to_string();
                    if let Some(members) = self.members.get(&base) {
                        if members.is_empty() {
                            oxc_ast_visit::walk::walk_static_member_expression(self, it);
                            return;
                        }
                        let member = it.property.name.as_str();
                        if !members.contains(member) {
                            self.push(
                                "ERROR",
                                "10505001",
                                it.property.span.start as usize,
                                trace_rule(
                                    "L8216",
                                    format!(
                                        "Property '{member}' does not exist on type '{class}'."
                                    ),
                                ),
                            );
                            self.push(
                                "ERROR",
                                "10505001",
                                it.property.span.start as usize,
                                trace_rule(
                                    "L8222",
                                    format!(
                                        "Property '{member}' does not exist on type '{class}'."
                                    ),
                                ),
                            );
                        }
                    }
                }
                if let Some(kind) = self.primitives.get(object.name.as_str()).copied() {
                    let member = it.property.name.as_str();
                    if primitive_has_member(kind, member) == Some(false) {
                        self.push(
                            "ERROR",
                            "10505001",
                            it.property.span.start as usize,
                            trace_rule(
                                "L8234",
                                format!("Property '{member}' does not exist on type '{kind}'."),
                            ),
                        );
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_static_member_expression(self, it);
    }

    /// `x = "s"` where `x` is a number: `Type 'string' is not assignable to type 'number'.` at
    /// the target (measured 3:3 of `fixtures/type-assign`).
    fn visit_assignment_expression(&mut self, it: &oxc_ast::ast::AssignmentExpression<'a>) {
        if let oxc_ast::ast::AssignmentTarget::StaticMemberExpression(target) = &it.left {
            self.assignment_targets
                .insert(target.property.span.start as usize);
        }
        // `Animal.prototype.extra = 1`: 参考侧锚在构造器名
        // （`fixtures/arkts-prototype-and-class-literal` 的 5:8）。
        if self.lints {
            if let oxc_ast::ast::AssignmentTarget::StaticMemberExpression(target) = &it.left {
                if let Expression::StaticMemberExpression(inner) = &target.object {
                    if inner.property.name.as_str() == "prototype" {
                        if let Expression::Identifier(constructor) = &inner.object {
                            // 锚在 `prototype` 上（参考侧 5:8），不是构造器名。
                            self.push(
                                "ERROR",
                                "10605136",
                                inner.property.span.start as usize,
                                "Prototype assignment is not supported (arkts-no-prototype-assignment)"
                                    .to_string(),
                            );
                            // 被赋的属性名在类上不存在时再报一条
                            // （`Property 'extra' does not exist on type 'Animal'.`，5:18）。
                            let member = target.property.name.as_str();
                            let known = self
                                .members
                                .get(constructor.name.as_str())
                                .is_some_and(|members| members.contains(member));
                            if !known {
                                self.push(
                                    "ERROR",
                                    "10505001",
                                    target.property.span.start as usize,
                                    trace_rule(
                                        "L8277",
                                        format!(
                                            "Property '{member}' does not exist on type '{}'.",
                                            constructor.name
                                        ),
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
        if self.lints {
            if let oxc_ast::ast::AssignmentTarget::AssignmentTargetIdentifier(target) = &it.left {
                let numeric = self.primitives.get(target.name.as_str()) == Some(&"number")
                    || self.inferred_numbers.contains(target.name.as_str());
                if numeric && matches!(&it.right, Expression::StringLiteral(_)) {
                    self.push(
                        "ERROR",
                        "10505001",
                        target.span.start as usize,
                        "Type 'string' is not assignable to type 'number'.".to_string(),
                    );
                }
                // `u = true` against `let u: number | string` — the union is spelled in the order
                // the reference prints it, which is the declaration's reversed (measured 3:3 of
                // `fixtures/type-union`: declared `number | string`, reported `string | number`).
                if let Some(members) = self.union_types.get(target.name.as_str()).cloned() {
                    let found = match &it.right {
                        Expression::StringLiteral(_) => "string",
                        Expression::NumericLiteral(_) => "number",
                        Expression::BooleanLiteral(_) => "boolean",
                        _ => "",
                    };
                    if !found.is_empty() && !members.iter().any(|member| member == found) {
                        let mut spelled = members.clone();
                        spelled.reverse();
                        self.push(
                            "ERROR",
                            "10505001",
                            target.span.start as usize,
                            trace_rule(
                                "L8317",
                                format!(
                                    "Type '{found}' is not assignable to type '{}'.",
                                    spelled.join(" | ")
                                ),
                            ),
                        );
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_assignment_expression(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        // A type *literal* annotation declares no class or interface, so the initialiser still has
        // no contextual type: the reference reports both the type literal (10605040) and this
        // (measured at 17:16 and 17:32 of `fixtures/arkts-type-shapes`).
        self.remember_class_type(&it.id);
        if let (oxc_ast::ast::BindingPatternKind::BindingIdentifier(name), Some(initialiser)) =
            (&it.id.kind, &it.init)
        {
            // `const x: any = 1` — at the annotation (2:12), and `const y = 2 as any` at both the
            // declarator's name and the assertion's type (3:9 and 3:18 of
            // `fixtures/arkts-any-unknown`).
            if let Some(annotation) = &it.id.type_annotation {
                let is_any = matches!(
                    annotation.type_annotation,
                    TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
                );
                if is_any {
                    self.push(
                        "ERROR",
                        "10605008",
                        annotation.type_annotation.span().start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                }
            }
            if let Some(Expression::TSAsExpression(assertion)) = &it.init {
                let is_any = matches!(
                    assertion.type_annotation,
                    TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
                );
                if is_any {
                    self.push(
                        "ERROR",
                        "10605008",
                        name.span.start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                    self.push(
                        "ERROR",
                        "10605008",
                        assertion.type_annotation.span().start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                }
            }
            // `const t: Tone = "s"` where `Tone` is an enum: the literal is spelled as written,
            // quotes included (`Type '"s"' is not assignable to type 'Tone'.`, 7:9 of
            // `fixtures/type-enum`).
            if let Some(annotation) = &it.id.type_annotation {
                if let TSType::TSTypeReference(reference) = &annotation.type_annotation {
                    if let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) =
                        &reference.type_name
                    {
                        let spelled = type_name.name.to_string();
                        if self.enums.contains(&spelled) {
                            if let Expression::StringLiteral(literal) = initialiser {
                                self.push(
                                    "ERROR",
                                    "10505001",
                                    name.span.start as usize,
                                    trace_rule(
                                        "L8392",
                                        format!(
                                            "Type '\"{}\"' is not assignable to type '{}'.",
                                            literal.value, spelled
                                        ),
                                    ),
                                );
                            }
                        }
                    }
                }
            }
            // `const h: Holder = { count: "s" }` — at the property name (measured 10:23 of
            // `fixtures/type-object-shape`).
            if let Some(annotation) = &it.id.type_annotation {
                if let TSType::TSTypeReference(reference) = &annotation.type_annotation {
                    if let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) =
                        &reference.type_name
                    {
                        let spelled = type_name.name.to_string();
                        if let Some(expected) = self.member_types.get(&spelled).cloned() {
                            if let Expression::ObjectExpression(literal) = initialiser {
                                // A member the literal leaves out is reported at the declarator's
                                // name (measured 6:9 of `fixtures/type-missing-member`); the struct
                                // field of `fixtures/type-field-shape` anchors at its own name.
                                self.judge_literal(
                                    &spelled,
                                    &expected,
                                    literal,
                                    name.span.start as usize,
                                );
                            }
                        }
                    }
                }
            }
            // `const n: number = "s"` — at the declarator's name (measured 2:9 of
            // `fixtures/type-declaration`); `const s: string = 1` at 10:9 of
            // `fixtures/type-call-argument`.
            // `let u: number | string = 1` — remember the union so a later assignment can be
            // judged against it (`fixtures/type-union`).
            if let Some(annotation) = &it.id.type_annotation {
                if let TSType::TSUnionType(union) = &annotation.type_annotation {
                    let members: Vec<String> = union
                        .types
                        .iter()
                        .filter_map(|member| match member {
                            TSType::TSNumberKeyword(_) => Some("number".to_string()),
                            TSType::TSStringKeyword(_) => Some("string".to_string()),
                            TSType::TSBooleanKeyword(_) => Some("boolean".to_string()),
                            _ => None,
                        })
                        .collect();
                    if !members.is_empty() {
                        self.union_types.insert(name.name.to_string(), members);
                    }
                }
            }
            if let Some(annotation) = &it.id.type_annotation {
                let mismatch = match (&annotation.type_annotation, initialiser) {
                    (TSType::TSNumberKeyword(_), Expression::StringLiteral(_)) => {
                        Some(("string", "number"))
                    }
                    (TSType::TSStringKeyword(_), Expression::NumericLiteral(_)) => {
                        Some(("number", "string"))
                    }
                    _ => None,
                };
                if let Some((found, expected)) = mismatch {
                    self.push(
                        "ERROR",
                        "10505001",
                        name.span.start as usize,
                        trace_rule(
                            "L8463",
                            format!("Type '{found}' is not assignable to type '{expected}'."),
                        ),
                    );
                }
            }
            // Only an *unannotated* declaration infers its type from the initialiser: `let u:
            // number | string = 1` is a union, not a number (`fixtures/type-union` caught this —
            // the union local drew a spurious `string is not assignable to number`).
            if it.id.type_annotation.is_none()
                && matches!(initialiser, Expression::NumericLiteral(_))
            {
                self.inferred_numbers.insert(name.name.to_string());
            }
            // `const arr: number[] = ["a"]` — the literal is refused at the `[` (measured 8:26 of
            // `fixtures/type-assign`).
            if let Some(annotation) = &it.id.type_annotation {
                if let TSType::TSArrayType(array) = &annotation.type_annotation {
                    if matches!(array.element_type, TSType::TSNumberKeyword(_)) {
                        if let Expression::ArrayExpression(literal) = initialiser {
                            let offending = literal.elements.iter().any(|element| {
                                matches!(
                                    element,
                                    oxc_ast::ast::ArrayExpressionElement::StringLiteral(_)
                                )
                            });
                            if offending {
                                // The reference anchors the offending element, not the bracket:
                                // `["a"]` is refused at the `"a"` (8:26).
                                let anchor = literal
                                    .elements
                                    .iter()
                                    .find_map(|element| match element {
                                        oxc_ast::ast::ArrayExpressionElement::StringLiteral(
                                            string,
                                        ) => Some(string.span.start as usize),
                                        _ => None,
                                    })
                                    .unwrap_or(literal.span.start as usize);
                                self.push(
                                    "ERROR",
                                    "10505001",
                                    anchor,
                                    "Type 'string' is not assignable to type 'number'.".to_string(),
                                );
                            }
                        }
                    }
                }
            }
        }
        // `arkts-no-destruct-decls` (10605074): a destructured declaration, at the pattern
        // (measured 12:9 and 17:9 of `fixtures/arkts-destructuring`).
        if self.lints
            && matches!(
                it.id.kind,
                oxc_ast::ast::BindingPatternKind::ObjectPattern(_)
                    | oxc_ast::ast::BindingPatternKind::ArrayPattern(_)
            )
        {
            self.push(
                "ERROR",
                "10605074",
                it.id.span().start as usize,
                "Destructuring variable declarations are not supported (arkts-no-destruct-decls)"
                    .to_string(),
            );
        }
        if let (
            oxc_ast::ast::BindingPatternKind::BindingIdentifier(name),
            Some(oxc_ast::ast::TSType::TSStringKeyword(_)),
        ) = (
            &it.id.kind,
            it.id.type_annotation.as_ref().map(|a| &a.type_annotation),
        ) {
            self.primitives.insert(name.name.to_string(), "string");
        }
        if let (
            oxc_ast::ast::BindingPatternKind::BindingIdentifier(name),
            Some(oxc_ast::ast::TSType::TSNumberKeyword(_)),
        ) = (
            &it.id.kind,
            it.id.type_annotation.as_ref().map(|a| &a.type_annotation),
        ) {
            self.primitives.insert(name.name.to_string(), "number");
        }
        // The table is keyed by name alone, so a later declaration with a non-primitive type has to
        // clear an earlier one: `const uploaded: string` then
        // `const uploaded: XmaxUploadedFile = …` made the second one's members judged against
        // `string` (`uploaded.url` reported as missing on `string`).
        if let (oxc_ast::ast::BindingPatternKind::BindingIdentifier(name), Some(annotation)) = (
            &it.id.kind,
            it.id.type_annotation.as_ref().map(|a| &a.type_annotation),
        ) {
            let primitive = matches!(
                annotation,
                oxc_ast::ast::TSType::TSStringKeyword(_) | oxc_ast::ast::TSType::TSNumberKeyword(_)
            );
            if !primitive {
                self.primitives.remove(name.name.as_str());
            }
        }
        // `arkts-no-any-unknown` also covers a declaration that has to take its type from something
        // that is `any`: a call of a member the primitive does not have has no type, so the local
        // that receives it is `any` (measured 3:9 of `fixtures/type-any-cascade`, next to the
        // member error at 3:20).
        if self.lints {
            let untyped = it.id.type_annotation.is_none();
            let missing_member_call = matches!(&it.init, Some(Expression::CallExpression(call))
                if matches!(&call.callee, Expression::StaticMemberExpression(member)
                    if matches!(&member.object, Expression::Identifier(object)
                        if self
                            .primitives
                            .get(object.name.as_str())
                            .is_some_and(|kind| primitive_has_member(kind, member.property.name.as_str()) == Some(false)))));
            if untyped && missing_member_call {
                if let oxc_ast::ast::BindingPatternKind::BindingIdentifier(name) = &it.id.kind {
                    self.push(
                        "ERROR",
                        "10605008",
                        name.span.start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                }
            }
        }
        let typed = matches!(
            it.id.type_annotation.as_ref().map(|annotation| &annotation.type_annotation),
            Some(annotation) if !matches!(annotation, TSType::TSTypeLiteral(_))
        );
        if self.lints && !typed {
            if let Some(Expression::ObjectExpression(object)) = &it.init {
                self.push(
                    "ERROR",
                    "10605038",
                    object.span.start as usize,
                    "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)".to_string(),
                );
            }
        }
        oxc_ast_visit::walk::walk_variable_declarator(self, it);
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        if self.lints {
            // `return "s"` in a function declared to return `number`: at the `return`
            // (measured 8:3 of `fixtures/type-return`).
            if let Some(expected) = self.return_spelling.clone() {
                if let Some(argument) = &it.argument {
                    let found = match argument {
                        Expression::StringLiteral(_) => "string",
                        Expression::NumericLiteral(_) => "number",
                        Expression::BooleanLiteral(_) => "boolean",
                        _ => "",
                    };
                    if !found.is_empty() && found != expected {
                        self.push(
                            "ERROR",
                            "10505001",
                            it.span.start as usize,
                            trace_rule(
                                "L8606",
                                format!("Type '{found}' is not assignable to type '{expected}'."),
                            ),
                        );
                    }
                }
            }
            // A class returned as a value: `arkts-no-classes-as-obj`, a warning. Only this
            // position is measured (`fixtures/arkts-classes-and-enums`, 13:10); a class named in
            // a type position (`new () => Holder`) draws nothing.
            if let Some(Expression::Identifier(id)) = &it.argument {
                if self.class_names.contains(id.name.as_str()) {
                    self.push(
                        "WARN",
                        "-",
                        id.span.start as usize,
                        "Classes cannot be used as objects (arkts-no-classes-as-obj)".to_string(),
                    );
                }
            }
            // A returned literal whose function declares a return type of this file has a
            // contextual type, so it is a typed literal like any other
            // (`fixtures/type-declaration`, where the interface answers for it).
            if let Some(Expression::ObjectExpression(object)) = &it.argument {
                if self.return_type.is_some() {
                    oxc_ast_visit::walk::walk_return_statement(self, it);
                    return;
                }
                self.push(
                    "ERROR",
                    "10605038",
                    object.span.start as usize,
                    "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)".to_string(),
                );
            }
        }
        oxc_ast_visit::walk::walk_return_statement(self, it);
    }

    /// `arkts-no-spread` (10605099): a spread inside an object literal (arrays only), at the
    /// `...`.
    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        if self.lints {
            // `return { count: "s" }` against `interface Holder { count: number }` — at the
            // property name (measured 15:12 of `fixtures/type-declaration`).
            if let Some(name) = self.return_type.clone() {
                if let Some(properties) = self.member_types.get(&name).cloned() {
                    for property in &it.properties {
                        let ObjectPropertyKind::ObjectProperty(property) = property else {
                            continue;
                        };
                        let PropertyKey::StaticIdentifier(key) = &property.key else {
                            continue;
                        };
                        let Some(expected) = properties.get(key.name.as_str()) else {
                            continue;
                        };
                        let found = match &property.value {
                            Expression::StringLiteral(_) => "string",
                            Expression::NumericLiteral(_) => "number",
                            Expression::BooleanLiteral(_) => "boolean",
                            _ => continue,
                        };
                        if found != expected {
                            self.push(
                                "ERROR",
                                "10505001",
                                key.span.start as usize,
                                trace_rule(
                                    "L8672",
                                    format!(
                                        "Type '{found}' is not assignable to type '{expected}'."
                                    ),
                                ),
                            );
                        }
                    }
                }
            }
            for property in &it.properties {
                if let ObjectPropertyKind::SpreadProperty(spread) = property {
                    self.push(
                        "ERROR",
                        "10605099",
                        spread.span.start as usize,
                        "It is possible to spread only arrays or classes derived from arrays into the rest parameter or array literals (arkts-no-spread)"
                            .to_string(),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_object_expression(self, it);
    }

    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        if self.lints {
            // 静态方法里的 `this` 与独立函数里的同义：参考侧报
            // `Using "this" inside stand-alone functions is not supported
            // (arkts-no-standalone-this)`，锚在 `this`
            // （`fixtures/arkts-standalone-this-in-static` 的 5:12）。
            if it.r#static {
                {
                    let function = &it.value;
                    for span in this_spans(function) {
                        let line = self.position(span).0;
                        self.standalone_this_lines.insert(line);
                        self.push(
                            "ERROR",
                            "10605093",
                            span,
                            "Using \"this\" inside stand-alone functions is not supported (arkts-no-standalone-this)".to_string(),
                        );
                    }
                }
            }
            // `@Watch("onCount")` 装饰在方法上：`'@Watch("onCount")' can not decorate the method.`
            // （10905112，锚点在装饰器起始，`fixtures/ui-watch-method` 的 11:3）。
            for decorator in &it.decorators {
                let Expression::CallExpression(call) = &decorator.expression else {
                    continue;
                };
                let Expression::Identifier(callee) = &call.callee else {
                    continue;
                };
                if callee.name.as_str() != "Watch" {
                    continue;
                }
                let text = &self.source[decorator.span.start as usize..decorator.span.end as usize];
                let name = text
                    .split('(')
                    .nth(1)
                    .map(|rest| rest.trim_end_matches(')').trim())
                    .unwrap_or("");
                self.push(
                    "ERROR",
                    "10905112",
                    decorator.span.start as usize,
                    format!("'@Watch({name})' can not decorate the method."),
                );
            }
        }
        self.method_depth += 1;
        // A method's declared return type answers for a literal it returns, the same way a
        // function's does (`fixtures/type-field-assign`: 6:5).
        let previous_spelling = self.return_spelling.clone();
        if let Some(annotation) = &it.value.return_type {
            self.return_spelling = match &annotation.type_annotation {
                TSType::TSNumberKeyword(_) => Some("number".to_string()),
                TSType::TSStringKeyword(_) => Some("string".to_string()),
                TSType::TSBooleanKeyword(_) => Some("boolean".to_string()),
                _ => None,
            };
        }
        oxc_ast_visit::walk::walk_method_definition(self, it);
        self.return_spelling = previous_spelling;
        self.method_depth -= 1;
    }

    /// Two rules about functions, both anchored on the function itself:
    ///
    /// · `arkts-no-standalone-this` (10605093) — `this` in a function that is not a method, at the
    ///   `this` (15:10 in the fixture);
    /// · `arkts-no-implicit-return-types` (10605090) — a function with no return type that
    ///   returns `this` or a call to another unannotated function, at the function name (14:10).
    fn visit_function(&mut self, it: &Function<'a>, flags: oxc_syntax::scope::ScopeFlags) {
        // The declared return type decides what an object literal returned here must look like.
        let previous_return = self.return_type.clone();
        let previous_spelling = self.return_spelling.clone();
        self.return_spelling = None;
        if let Some(annotation) = &it.return_type {
            match &annotation.type_annotation {
                TSType::TSNumberKeyword(_) => self.return_spelling = Some("number".to_string()),
                TSType::TSStringKeyword(_) => self.return_spelling = Some("string".to_string()),
                TSType::TSBooleanKeyword(_) => self.return_spelling = Some("boolean".to_string()),
                TSType::TSTypeReference(reference) => {
                    if let oxc_ast::ast::TSTypeName::IdentifierReference(name) =
                        &reference.type_name
                    {
                        let spelling = name.name.to_string();
                        // 返回类型不必是本文件声明的类型：`static isClickEffect(): ClickEffect`
                        // 的 `ClickEffect` 来自 SDK，标注同样给了上下文类型，参考侧不报无类型
                        // 字面量（`fixtures/configuration-page` 的 138:12）。
                        self.return_type = Some(spelling);
                    }
                }
                _ => {}
            }
            // A qualified name (`audio.AudioRendererOptions`) and a union
            // (`PresetMatch | undefined`) declare a return type just as a bare identifier does,
            // and a returned object literal takes its context from it. Leaving these unset made
            // every `return { … }` in such a function an untyped literal.
            if self.return_type.is_none() {
                let span = annotation.type_annotation.span();
                self.return_type = self
                    .source
                    .get(span.start as usize..span.end as usize)
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty());
            }
        }
        // `arkts-no-nested-funcs` (10605092). `handleFunctionDeclaration` (`typescript.js:163688`)
        // decides it by the parent's kind alone: a declaration whose parent is neither the file
        // nor a namespace block is a local one. Judged here, on the node, rather than by scanning
        // lines for `function` at an indent — indentation is not nesting, and a `function` inside
        // a template literal is text, not a `FunctionDeclaration`
        // (`migrate-align/WebReader-flat/entry/pages/Index.ets` 28:5 is HTML in `ERROR_PAGE_HTML`).
        // Not gated on `self.lints`: ArkTS 1.1 judges `.ts` too, and this rule did before.
        if matches!(
            it.r#type,
            oxc_ast::ast::FunctionType::FunctionDeclaration
                | oxc_ast::ast::FunctionType::TSDeclareFunction
        ) && !self.module_functions.contains(&(it.span.start as usize))
        {
            // `getLocalFunctionHighlightRange` (`typescript.js:160148`) is
            // `getKeywordHighlightRange(node, "function")`: the anchor is the keyword, not the
            // declaration's first byte (a decorator or `export` may precede it).
            let at =
                function_keyword_offset(self.source, it.span.start as usize, it.span.end as usize);
            self.push(
                "ERROR",
                "10605092",
                at,
                "Nested functions are not supported (arkts-no-nested-funcs)".to_string(),
            );
        }
        if self.lints {
            if self.method_depth == 0 {
                for span in this_spans(it) {
                    self.push(
                        "ERROR",
                        "10605093",
                        span,
                        "Using \"this\" inside stand-alone functions is not supported (arkts-no-standalone-this)".to_string(),
                    );
                }
            }
            if it.return_type.is_none() {
                if let (Some(id), Some(body)) = (&it.id, &it.body) {
                    let any_params: std::collections::HashSet<String> = it
                        .params
                        .items
                        .iter()
                        .filter(|parameter| parameter.pattern.type_annotation.is_none())
                        .filter_map(|parameter| match &parameter.pattern.kind {
                            oxc_ast::ast::BindingPatternKind::BindingIdentifier(name) => {
                                Some(name.name.to_string())
                            }
                            _ => None,
                        })
                        .collect();
                    if returns_limited_type(
                        body,
                        &self.unannotated_fns,
                        &any_params,
                        &self.array_elements,
                        &self.any_locals,
                    ) {
                        self.push(
                            "ERROR",
                            "10605090",
                            id.span.start as usize,
                            "Function return type inference is limited (arkts-no-implicit-return-types)"
                                .to_string(),
                        );
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_function(self, it, flags);
        self.return_type = previous_return;
        self.return_spelling = previous_spelling;
    }

    /// Three rules the reference reports on constructs ArkTS does not have.
    ///
    /// · `arkts-no-delete` (10605059): the `delete` operator, at the operator;
    /// · `arkts-no-globalthis` (a warning, no code): `globalThis`, at the identifier;
    /// · `arkts-no-types-in-catch` (10605079): a type annotation on a catch parameter, at the
    ///   `:`; the same file also draws the type system's own error, at the type itself.
    ///
    /// Measured on `fixtures/unsupported-syntax`: 2:3, 6:3, 12:12 and 12:15.
    fn visit_unary_expression(&mut self, it: &oxc_ast::ast::UnaryExpression<'a>) {
        if self.lints && it.operator == UnaryOperator::Delete {
            self.push(
                "ERROR",
                "10605059",
                it.span.start as usize,
                "\"delete\" operator is not supported (arkts-no-delete)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_unary_expression(self, it);
    }

    fn visit_identifier_reference(&mut self, it: &oxc_ast::ast::IdentifierReference<'a>) {
        // 只有作为属性访问基底的 `globalThis.` 才报；裸引用不报
        // （`fixtures/globalthis-decl` 的 `const x = globalThis;` 两侧无诊断）。
        if self.lints
            && it.name.as_str() == "globalThis"
            && self.source[it.span.end as usize..].starts_with('.')
        {
            self.push(
                "WARN",
                "-",
                it.span.start as usize,
                "\"globalThis\" is not supported (arkts-no-globalthis)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_identifier_reference(self, it);
    }

    fn visit_catch_clause(&mut self, it: &CatchClause<'a>) {
        if self.lints {
            if let Some(parameter) = &it.param {
                if let Some(annotation) = &parameter.pattern.type_annotation {
                    // The reference anchors the rule at the parameter itself (`e`), one column
                    // before the `:` the annotation span starts at.
                    self.push(
                        "ERROR",
                        "10605079",
                        parameter.pattern.span().start as usize,
                        "Type annotation in catch clause is not supported (arkts-no-types-in-catch)"
                            .to_string(),
                    );
                    // The type system rejects the annotation too, unless it names `any` or
                    // `unknown`; the reference prints both diagnostics.
                    let allowed = matches!(
                        annotation.type_annotation,
                        TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
                    );
                    if !allowed {
                        self.push(
                            "ERROR",
                            "10505001",
                            annotation.type_annotation.span().start as usize,
                            "Catch clause variable type annotation must be 'any' or 'unknown' if specified."
                                .to_string(),
                        );
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_catch_clause(self, it);
    }

    /// `arkts-no-var`: a `var` declaration, which ArkTS rejects in favour of `let`.
    /// Measured on `fixtures/var-declaration` (11:1, the keyword).
    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        if self.lints && it.kind == VariableDeclarationKind::Var {
            self.push(
                "ERROR",
                "10605005",
                it.span.start as usize,
                "Use \"let\" instead of \"var\" (arkts-no-var)".to_string(),
            );
        }
        // `const x: string = compute()`（`compute(): number`）：
        // `Type 'number' is not assignable to type 'string'.`，锚在绑定名
        // （`fixtures/type-return-mismatch` 的 6:7）。
        if self.lints {
            for declarator in &it.declarations {
                let Some(init) = &declarator.init else {
                    continue;
                };
                let Expression::CallExpression(call) = init else {
                    continue;
                };
                let Expression::Identifier(callee) = &call.callee else {
                    continue;
                };
                let Some(returned) = self.fn_returns.get(callee.name.as_str()).cloned() else {
                    continue;
                };
                let Some(annotation) = &declarator.id.type_annotation else {
                    continue;
                };
                let Some(declared) = primitive_name(&annotation.type_annotation) else {
                    continue;
                };
                if declared != returned {
                    self.push(
                        "ERROR",
                        "10505001",
                        declarator.id.kind.span().start as usize,
                        trace_rule(
                            "L8945",
                            format!("Type '{returned}' is not assignable to type '{declared}'."),
                        ),
                    );
                }
            }
        }
        // `let untyped;`（既无注解也无初值）与 `const x = untyped;`：参考侧各报一条
        // `arkts-no-any-unknown`，锚在绑定名
        // （`fixtures/type-implicit-any` 的 2:5、4:7）。
        if self.lints {
            for declarator in &it.declarations {
                let oxc_ast::ast::BindingPatternKind::BindingIdentifier(id) = &declarator.id.kind
                else {
                    continue;
                };
                // `for (const k in obj)` / `for (const v of list)` 的绑定不算隐式 any
                // （`fixtures/arkts-for-in` 对 `const key in obj` 不报）。
                let line_start = self.source[..id.span.start as usize]
                    .rfind('\n')
                    .map(|index| index + 1)
                    .unwrap_or(0);
                let line_of = self.source[line_start..].lines().next().unwrap_or("");
                let in_for_header = line_of.contains("for (");
                if in_for_header {
                    continue;
                }
                if declarator.init.is_none() && declarator.id.type_annotation.is_none() {
                    self.push(
                        "ERROR",
                        "10605008",
                        id.span.start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                    self.any_locals.insert(id.name.to_string());
                    continue;
                }
                let Some(Expression::Identifier(source)) = &declarator.init else {
                    continue;
                };
                if declarator.id.type_annotation.is_none()
                    && self.any_locals.contains(source.name.as_str())
                {
                    self.push(
                        "ERROR",
                        "10605008",
                        id.span.start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                }
            }
        }
        for declarator in &it.declarations {
            let oxc_ast::ast::BindingPatternKind::BindingIdentifier(_) = &declarator.id.kind else {
                continue;
            };
            self.judge_array_initializer(
                declarator.id.type_annotation.as_deref(),
                declarator.init.as_ref(),
            );
        }
        oxc_ast_visit::walk::walk_variable_declaration(self, it);
    }

    /// A decorated field and a method with the same name: `@State sdkState` and `sdkState()`.
    /// The state field lowers to a `get`/`set` pair, so the runtime keeps a value where the call
    /// site expects a function (`sdkState is not callable`, 2026-11-12).
    ///
    /// The reference reports `Duplicate identifier` once per declaration, at each name.
    /// Measured on `fixtures/member-collision` (7:18 the field, 9:11 the method).
    fn visit_class(&mut self, class: &Class<'a>) {
        // `const A = class { … }`: 类字面量，参考侧锚在 `class` 关键字
        // （`fixtures/arkts-prototype-and-class-literal` 的 7:19）。
        if self.lints && class.id.is_none() {
            // 匿名 `struct {}` 经 mask 后也是一个无 id 的 class，但它不是类字面量：参考侧对它
            // 报 10905232/10905238/10905337，不报 10605050（`fixtures/struct-unnamed`）。
            // `parser_view` 是等长改写：`class.span.start` 处就是原文的 `struct` 关键字。
            // 匿名 struct 的 class span 从它第一个装饰器的 `@` 开始（实测 AT=0、
            // tail="@Entry\n@Component\nst"），单看 span 起点认不出 struct，所以直接问文件。
            let declared_as_struct = has_anonymous_struct(self.source);
            if !declared_as_struct {
                self.push(
                    "ERROR",
                    "10605050",
                    class.span.start as usize,
                    "Class literals are not supported (arkts-no-class-literals)".to_string(),
                );
            }
        }
        let previous_class = self.current_class.clone();
        if let Some(id) = &class.id {
            self.current_class = Some(id.name.to_string());
            // `10905114`: a `@Builder` method outside a struct, anchored at the decorator's name
            // (measured 2:4 of `fixtures/ui-builder-scope`).
            if !self.structs.contains(id.name.as_str()) {
                for element in &class.body.body {
                    let ClassElement::MethodDefinition(method) = element else {
                        continue;
                    };
                    for decorator in &method.decorators {
                        if let Expression::Identifier(name) = &decorator.expression {
                            if name.name.as_str() == "Builder" {
                                self.push(
                                    "ERROR",
                                    "10905114",
                                    decorator.span.start as usize + 1,
                                    "Use the '@Builder' decorator only in the global scope or in a struct."
                                        .to_string(),
                                );
                            }
                        }
                    }
                }
            }
        }
        // `@Entry` is what makes the page-level and body-level rules apply to this structure.
        let entry = class.decorators.iter().any(|decorator| {
            matches!(
                &decorator.expression,
                Expression::Identifier(name) if name.name.as_str() == "Entry"
            )
        });
        let component = class.decorators.iter().any(|decorator| {
            matches!(
                &decorator.expression,
                Expression::Identifier(name) if name.name.as_str() == "Component"
            )
        });
        // A `@ComponentV2` struct is a struct too: its V1-decorator complaint is `10905339`, and
        // `10905337` must not answer for it (`fixtures/ui-v1-decorator-in-v2`).
        let v2 = class.decorators.iter().any(|decorator| {
            matches!(
                &decorator.expression,
                Expression::Identifier(name) if name.name.as_str() == "ComponentV2"
            )
        });
        // `struct` 在 AST 里也是一个 class：源码上写的是 `struct` 时不算「装饰器用错地方」，
        // 那条由 struct 自己的检查给出（`fixtures/ui-struct-without-component`）。
        // `class.span` 从装饰器起算，`@CustomDialog struct X` 的文本是 `@` 开头，按前缀判会漏；
        // 名字落在 `struct_names` 里的也算（`fixtures/link-call-site` 的 `@CustomDialog struct
        // LinkDialog` 里 `@Link` 是合法的，参考侧无诊断）。
        let declared_as_struct = self
            .source
            .get(class.span.start as usize..)
            .is_some_and(|rest| rest.trim_start().starts_with("struct "))
            || class
                .id
                .as_ref()
                .is_some_and(|id| self.structs.contains(id.name.as_str()));
        // `constant_define.js:488` 的 `COMPONENT_LIFECYCLE_MEMBER_DECORATOR` 八条
        // （`@ComponentInit` `@ComponentAppear` `@ComponentBuilt` `@ComponentAttach`
        // `@ComponentDetach` `@ComponentReuse` `@ComponentRecycle` `@ComponentDisappear`）。
        // 两个消费者都在 `validate_ui_syntax.js`：
        //
        // * `validateStructDecorator`（:44459）：**不在 struct 里**时，八条中任何一条报
        //   `10905337`，锚在装饰器名的 TS `pos`（`@` 的后一位）。
        // * `checkComponentReuseSyntax`（:18240）→ `handleLifecycleDecorator`（:70965）：
        //   struct 的**方法**上，除 `@ComponentReuse` 外的七条只要有形参就报 `10905371`；
        //   `@ComponentReuse` 在 `@Component` struct 里，形参不是唯一的
        //   `Record`/`Object`/`ESObject`/`object` 就报 `10905369`。
        //
        // 后两条的锚是 TypeScript 的 `o.name.pos` —— 上一个 token 的末尾（含 trivia），不是名字
        // 自己的起点：装饰器独占一行时，报出来的位置落在**装饰器行的行末**。这条口径由
        // `lifecycle_method_anchor` 复现。
        if self.lints {
            // 名字只从 `@Name` / `@Name(...)` 两种形状取：参考侧的守卫是
            // `isDecorator(t.parent) || (isCallExpression(t.parent) && isDecorator(t.parent.parent))`，
            // `@ns.Name` 因此不在其中。
            fn lifecycle_decorator_name<'e>(expression: &'e Expression<'_>) -> Option<&'e str> {
                match expression {
                    Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                    Expression::CallExpression(call) => match &call.callee {
                        Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                        _ => None,
                    },
                    _ => None,
                }
            }
            // 常量表按 `getDecoratorName` 的输出形态带 `@`（`process_struct_componentV2.js:14793`
            // 只剥调用实参，保留 `@`）；AST 侧拿到的是标识符文本，所以拆前缀比。
            fn is_lifecycle_decorator(name: &str) -> bool {
                crate::build::stage::pre_define::COMPONENT_LIFECYCLE_MEMBER_DECORATOR
                    .iter()
                    .any(|entry| entry.strip_prefix('@') == Some(name))
            }
            // TS 的 `parameters.length` 把 rest 也算一个形参。
            fn lifecycle_parameter_count(method: &MethodDefinition<'_>) -> usize {
                let parameters = &method.value.params;
                parameters.items.len() + usize::from(parameters.rest.is_some())
            }
            // `checkComponentV1Reuse`（:70461）合上 `checkParamsMethod`（:70613）：形参个数不是 1，
            // 或那一个形参的**语法**类型标注不是 `Record`/`Object`/`ESObject`/`object`。泛型实参
            // 不参与判定（参考侧只看 `typeName`），checker 也不参与（`getText()` 是语法文本）。
            fn lifecycle_reuse_parameter_is_wrong(method: &MethodDefinition<'_>) -> bool {
                let parameters = &method.value.params;
                if lifecycle_parameter_count(method) != 1 {
                    // 只有「有形参」才会进这条分支，所以「不是 1」就是多于 1。
                    return true;
                }
                let annotation = match parameters.items.first() {
                    Some(parameter) => parameter.pattern.type_annotation.as_ref(),
                    None => parameters
                        .rest
                        .as_ref()
                        .and_then(|rest| rest.argument.type_annotation.as_ref()),
                };
                let Some(annotation) = annotation else {
                    return true;
                };
                match &annotation.type_annotation {
                    TSType::TSTypeReference(reference) => !matches!(
                        &reference.type_name,
                        TSTypeName::IdentifierReference(identifier)
                            if matches!(
                                identifier.name.as_str(),
                                "Record" | "Object" | "ESObject" | "object"
                            )
                    ),
                    // 小写 `object` 是关键字（`SyntaxKind.ObjectKeyword`），不是类型引用。
                    TSType::TSObjectKeyword(_) => false,
                    _ => true,
                }
            }
            // `o.name.pos`：上一个 token 的末尾。装饰器 / 修饰符与方法名之间只有空白时，从名字
            // 起点回退空白即可复现（注释场景回退到注释末尾，仍然一致；非 ASCII 空白会偏）。
            fn lifecycle_method_anchor(source: &str, method: &MethodDefinition<'_>) -> usize {
                let bytes = source.as_bytes();
                let mut anchor = method.key.span().start as usize;
                while anchor > 0 && bytes.get(anchor - 1).is_some_and(u8::is_ascii_whitespace) {
                    anchor -= 1;
                }
                anchor
            }
            for element in &class.body.body {
                let decorators = match element {
                    ClassElement::MethodDefinition(method) => &method.decorators,
                    ClassElement::PropertyDefinition(property) => &property.decorators,
                    _ => continue,
                };
                for decorator in decorators {
                    let Some(bare) = lifecycle_decorator_name(&decorator.expression) else {
                        continue;
                    };
                    if !is_lifecycle_decorator(bare) {
                        continue;
                    }
                    if !declared_as_struct {
                        // 参考侧这一支不问宿主节点种类（`checkDecorator` 只看「这个标识符是不是
                        // 装饰器表达式」），属性与方法是同一条。
                        self.push(
                            "ERROR",
                            "10905337",
                            decorator.span.start as usize + 1,
                            format!("The '@{bare}' decorator can only be used with 'struct'."),
                        );
                        continue;
                    }
                    let ClassElement::MethodDefinition(method) = element else {
                        continue;
                    };
                    // 守卫 `t.name && isIdentifier(t.name)` 说的是 **struct** 的名字：匿名 struct
                    // 一条 10905369 / 10905371 都不报。
                    if class.id.is_none() {
                        continue;
                    }
                    if bare == "ComponentReuse" {
                        // V2 的 `10905370` 是同一个 `if/else` 链的另一支，不在本段范围内：
                        // 这里只走 V1（`@Component`），无 `@Component` 的 struct 一条都不报。
                        if component && lifecycle_reuse_parameter_is_wrong(method) {
                            let anchor = lifecycle_method_anchor(self.source, method);
                            self.push(
                                "ERROR",
                                "10905369",
                                anchor,
                                "In a struct decorated with '@Component', the function decorated \
                                 with '@ComponentReuse' should have only one input parameter of \
                                 the following type: Record<string, Object | null | undefined>."
                                    .to_string(),
                            );
                        }
                        continue;
                    }
                    if lifecycle_parameter_count(method) > 0 {
                        let anchor = lifecycle_method_anchor(self.source, method);
                        self.push(
                            "ERROR",
                            "10905371",
                            anchor,
                            format!(
                                "Methods decorated with '@{bare}' cannot have input parameters."
                            ),
                        );
                    }
                }
            }
        }
        // @Builder 的方法体里只能写 UI 语法（10905209，锚在语句开头，实测
        // fixtures/builder-dollar-ref 6:5 的 let）。这里走 AST 的 FunctionBody，
        // 纯文本 pass 无法判定方法体的边界。
        if self.lints && declared_as_struct {
            for element in &class.body.body {
                let ClassElement::MethodDefinition(method) = element else {
                    continue;
                };
                // 方法与成员一样，不能叠多个内建装饰器（10905121，锚在第一个装饰器的 @，
                // 实测 fixtures/method-two-decorators 4:3 的 @Builder @Styles）。
                // 多个状态装饰器的情形归 10905302，两者不重叠。
                if self.lints && method.decorators.len() > 1 {
                    const BUILTIN: [&str; 20] = [
                        "Builder",
                        "Styles",
                        "BuilderParam",
                        "LocalBuilder",
                        "Extend",
                        "AnimatableExtend",
                        "Watch",
                        "Track",
                        "Require",
                        "State",
                        "Prop",
                        "Link",
                        "Provide",
                        "Consume",
                        "ObjectLink",
                        "StorageLink",
                        "StorageProp",
                        "LocalStorageLink",
                        "LocalStorageProp",
                        "Computed",
                    ];
                    let names: Vec<&str> = method
                        .decorators
                        .iter()
                        .filter_map(|decorator| match &decorator.expression {
                            Expression::Identifier(name) => Some(name.name.as_str()),
                            _ => None,
                        })
                        .collect();
                    let all_builtin =
                        !names.is_empty() && names.iter().all(|name| BUILTIN.contains(name));
                    let states = names
                        .iter()
                        .filter(|name| {
                            matches!(
                                **name,
                                "State"
                                    | "Prop"
                                    | "Link"
                                    | "Provide"
                                    | "Consume"
                                    | "ObjectLink"
                                    | "StorageLink"
                                    | "StorageProp"
                                    | "LocalStorageLink"
                                    | "LocalStorageProp"
                            )
                        })
                        .count();
                    if all_builtin && states < 2 {
                        if let Some(first) = method.decorators.first() {
                            // @LocalBuilder 在场时参考侧报的是不带 "built-in" 的那条
                            // （10905125，实测 fixtures/localbuilder-two-decorators 4:3）；
                            // 其余内建组合走 10905121（fixtures/method-two-decorators）。
                            let local_builder = names.contains(&"LocalBuilder");
                            let (code, message) = if local_builder {
                                (
                                    "10905125",
                                    "The member property or method can not be decorated by multiple decorators.",
                                )
                            } else {
                                (
                                    "10905121",
                                    "The member property or method can not be decorated by multiple built-in decorators.",
                                )
                            };
                            self.push(
                                "ERROR",
                                code,
                                first.span.start as usize,
                                message.to_string(),
                            );
                        }
                    }
                }
                let is_builder = method.decorators.iter().any(|decorator| {
                    matches!(
                        &decorator.expression,
                        Expression::Identifier(name) if name.name.as_str() == "Builder"
                    )
                });
                if !is_builder {
                    continue;
                }
                let Some(body) = &method.value.body else {
                    continue;
                };
                for statement in &body.statements {
                    // 变量声明与 return 都不是 UI 语法（fixtures/builder-dollar-ref 的 6:5
                    // 是 let，fixtures/builder-with-return 的 6:5 是 return）。
                    let span_start = match statement {
                        oxc_ast::ast::Statement::VariableDeclaration(declaration) => {
                            declaration.span.start
                        }
                        oxc_ast::ast::Statement::ReturnStatement(statement) => statement.span.start,
                        _ => continue,
                    };
                    self.push(
                        "ERROR",
                        "10905209",
                        span_start as usize,
                        "Only UI component syntax can be written here.".to_string(),
                    );
                }
            }
        }
        if self.lints && !component && !v2 && !declared_as_struct {
            // `10905337`: a state decorator belongs to a `struct`, and this class is not one
            // (measured 2:4 of `fixtures/ui-decorator-on-class`, at the decorator's name).
            for element in &class.body.body {
                let ClassElement::PropertyDefinition(property) = element else {
                    continue;
                };
                for decorator in &property.decorators {
                    let Expression::Identifier(name) = &decorator.expression else {
                        continue;
                    };
                    // Measured for `@State`, `@Prop`, `@Link` and `@Provide`, each with its own name
                    // in the message (`fixtures/ui-state-decorator-on-class`).
                    if !matches!(name.name.as_str(), "State" | "Prop" | "Link" | "Provide") {
                        continue;
                    }
                    self.push(
                        "ERROR",
                        "10905337",
                        name.span.start as usize,
                        format!(
                            "The '@{}' decorator can only be used with 'struct'.",
                            name.name
                        ),
                    );
                }
            }
        }
        if self.lints {
            // `validate_ui_syntax`: a `@Component` struct needs exactly one `build` method,
            // reported at the struct name (`fixtures/ui-build-method`: 10905103, 2:8). The masked
            // view turns `struct X` into `class X`, so the test is a decorated class without one.
            if component {
                let builds = class
                    .body
                    .body
                    .iter()
                    .filter(|element| {
                        matches!(
                            element,
                            ClassElement::MethodDefinition(method)
                                if method.key.static_name().as_deref() == Some("build")
                        )
                    })
                    .count();
                if builds != 1 {
                    if let Some(id) = &class.id {
                        self.push(
                            "ERROR",
                            "10905103",
                            id.span.start as usize,
                            format!(
                                "The struct '{}' must have at least and at most one 'build' method.",
                                id.name
                            ),
                        );
                    }
                }
            }
        }

        let base = self.data_fields.len();
        if self.lints {
            let mut fields: Vec<(String, u32)> = Vec::new();
            let mut methods: Vec<(String, u32)> = Vec::new();
            for element in &class.body.body {
                match element {
                    ClassElement::PropertyDefinition(property)
                        if !property.decorators.is_empty() =>
                    {
                        if let PropertyKey::StaticIdentifier(ident) = &property.key {
                            fields.push((ident.name.to_string(), ident.span.start));
                        }
                    }
                    ClassElement::MethodDefinition(method)
                        if method.kind == MethodDefinitionKind::Method =>
                    {
                        if let PropertyKey::StaticIdentifier(ident) = &method.key {
                            methods.push((ident.name.to_string(), ident.span.start));
                        }
                    }
                    _ => {}
                }
            }
            // The call-site rule needs the types as the reference prints them.
            for element in &class.body.body {
                if let ClassElement::PropertyDefinition(property) = element {
                    if property.decorators.is_empty() {
                        continue;
                    }
                    let (PropertyKey::StaticIdentifier(ident), Some(annotation)) =
                        (&property.key, &property.type_annotation)
                    else {
                        continue;
                    };
                    if let Some(primitive) = primitive_name(&annotation.type_annotation) {
                        let display = match primitive {
                            "number" => "Number",
                            "string" => "String",
                            _ => "Boolean",
                        };
                        self.data_fields.push((ident.name.to_string(), display));
                        self.every_data_field
                            .push((ident.name.to_string(), display));
                    }
                }
            }
            for (name, field_start) in &fields {
                let Some((_, method_start)) = methods.iter().find(|(method, _)| method == name)
                else {
                    continue;
                };
                let message = format!("Duplicate identifier '{name}'.");
                self.push("ERROR", "10505001", *field_start as usize, message.clone());
                self.push("ERROR", "10505001", *method_start as usize, message);
            }
        } else {
            // A file that carries no lints still walks; the call-site stack stays empty.
        }

        // `10905209` / `10905210`: the body of an `@Entry` component's `build`. A declaration
        // statement is not UI syntax, and the body needs exactly one root node — measured as
        // 5:5 for the declaration and 12:12 for two roots (`fixtures/ui-build-statements`,
        // `fixtures/ui-build-roots`).
        if self.lints && (entry || component) {
            for element in &class.body.body {
                let ClassElement::MethodDefinition(method) = element else {
                    continue;
                };
                if method.key.static_name().as_deref() != Some("build") {
                    continue;
                }
                let from = method.span.start as usize;
                let Some(brace) = self.source[from..].find('{').map(|at| from + at) else {
                    continue;
                };
                let Some(body) = build_body(self.source, brace) else {
                    continue;
                };
                let brace_end = body.brace + 1 + body.span_len;
                for offset in &body.declarations {
                    self.push(
                        "ERROR",
                        "10905209",
                        *offset,
                        "Only UI component syntax can be written here.".to_string(),
                    );
                }
                let builders: std::collections::HashSet<String> = class
                    .body
                    .body
                    .iter()
                    .filter_map(|element| {
                        let ClassElement::MethodDefinition(method) = element else {
                            return None;
                        };
                        let builder = method.decorators.iter().any(|decorator| {
                            matches!(
                                &decorator.expression,
                                Expression::Identifier(name) if name.name.as_str() == "Builder"
                            )
                        });
                        if !builder {
                            return None;
                        }
                        method.key.static_name().map(|name| name.to_string())
                    })
                    .collect();
                for (offset, quoted) in
                    non_component_statements(self.source, (body.brace, brace_end), &builders)
                {
                    self.push(
                        "ERROR",
                        "10905204",
                        offset,
                        format!("'{quoted}' does not meet UI component syntax."),
                    );
                }
                // 三条 UI 体规则读的是 `build()` 体的结构，而 `parser_view` 把这个体清空
                // 了：结构只能从 [`UiView`] 的树里读。视图解析不了就退回原来的文本扫描，
                // 输出不变。
                let ui_allocator = Allocator::default();
                let ui = self.ui_syntax_view().cloned();
                let ui_program = ui
                    .as_ref()
                    .and_then(|view| parse_ui(&view.text, &ui_allocator));
                let ui_tree = match (&ui, &ui_program) {
                    (Some(view), Some(program)) => Some((view, program)),
                    _ => None,
                };
                let known = known_components();
                {
                    let restricted: Vec<(usize, String, String)> = match ui_tree {
                        Some((view, program)) => restricted_children_violations(
                            program,
                            view,
                            (body.brace, brace_end),
                            &known,
                        ),
                        None => {
                            let blocks = component_blocks(self.source, (body.brace, brace_end));
                            restricted_children_violations_text(
                                self.source,
                                (body.brace, brace_end),
                                &blocks,
                                &known,
                            )
                        }
                    };
                    for (offset, parent, allowed) in restricted {
                        self.push(
                            "ERROR",
                            "10905219",
                            offset,
                            format!(
                                "The component '{parent}' can only have the child component '{allowed}'."
                            ),
                        );
                    }
                }
                let nested: Vec<(usize, String, String)> = match ui_tree {
                    Some((view, program)) => {
                        nesting_violations(program, view, (body.brace, brace_end))
                    }
                    None => nesting_violations_text(self.source, (body.brace, brace_end)),
                };
                for (offset, child, allowed) in nested {
                    self.push(
                        "ERROR",
                        "10905201",
                        offset,
                        format!(
                            "The '{child}' component can only be nested in the '{allowed}' parent component."
                        ),
                    );
                }
                let attributes: Vec<(usize, String, String)> = match ui_tree {
                    Some((view, program)) => {
                        attribute_violations(program, view, (body.brace, brace_end))
                    }
                    None => body
                        .statements
                        .iter()
                        .flat_map(|statement| attribute_violations_text(self.source, *statement))
                        .collect(),
                };
                for (offset, attribute, type_name) in attributes {
                    if self.style_names.contains(&attribute) || is_extend_style(&attribute) {
                        continue;
                    }
                    self.push(
                        "ERROR",
                        "10505001",
                        offset,
                        trace_rule(
                            "L9446",
                            format!("Property '{attribute}' does not exist on type '{type_name}'."),
                        ),
                    );
                }
                for statement in &body.statements {
                    // `10905202`: a `Button` whose label argument is a string (or a `$r`/`Resource`
                    // call) cannot also carry children. Reported at the `Button`
                    // (measured 6:7 of `fixtures/ui-button-label`); the call is looked for
                    // anywhere in the statement, since a nested component is not a top-level one.
                    for offset in button_label_with_children(self.source, *statement) {
                        self.push(
                            "ERROR",
                            "10905202",
                            offset,
                            "The Button component with a label parameter can not have any child."
                                .to_string(),
                        );
                    }
                }
                // `build()` 整个包在 `if (…) { … }` 里是允许的写法：根节点在分支内部，参考侧
                // 不报（`fixtures/proxy-node-item` 的 `if (this.appConfig.proxyCardSize === …)`）。
                // 语句切分在这里把一个 if 块数成多段，所以条件写进一份看作单节点。
                let conditional_root = body.statements.first().is_some_and(|(start, _)| {
                    let text = self.source[*start..].trim_start();
                    text.starts_with("if ") || text.starts_with("if(")
                });
                // 空 `build() {}` 不报：参考侧只判「多于一个根节点」
                // （`fixtures/visual-page` 的 golden 为空）。
                if body.nodes > 1 && !conditional_root {
                    self.push(
                        "ERROR",
                        "10905210",
                        // The reference anchors one character past the `{` (measured 4:12 on
                        // `fixtures/ui-build-roots`, where the `{` itself is column 11).
                        body.brace + 1,
                        "In an '@Entry' decorated component, the 'build' method can have only one root node, which must be a container component."
                            .to_string(),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_class(self, class);
        self.current_class = previous_class;
        self.data_fields.truncate(base);
    }

    /// `arkts-no-func-expressions`: a `function () { … }` expression, which ArkTS rejects in
    /// favour of an arrow function. Measured on `fixtures/func-expression`.
    fn visit_expression(&mut self, it: &Expression<'a>) {
        if !self.lints {
            oxc_ast_visit::walk::walk_expression(self, it);
            return;
        }
        // `this.sdkState()` where `sdkState` is a decorated data field: the field wins at run
        // time, so the call site is calling a value. Position is the member name, the message is
        // the reference's (`fixtures/member-collision`: 15:17).
        if let Expression::CallExpression(call) = it {
            if let Expression::StaticMemberExpression(member) = &call.callee {
                if matches!(member.object, Expression::ThisExpression(_)) {
                    if let Some((_, display)) = self
                        .data_fields
                        .iter()
                        .find(|(name, _)| *name == member.property.name.as_str())
                    {
                        self.push(
                            "ERROR",
                            "10505001",
                            member.property.span.start as usize,
                            format!(
                                "This expression is not callable. Type '{display}' has no call signatures."
                            ),
                        );
                    }
                }
            }
        }
        if let Expression::FunctionExpression(function) = it {
            self.push(
                "ERROR",
                "10605046",
                function.span.start as usize,
                "Use arrow functions instead of function expressions (arkts-no-func-expressions)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_expression(self, it);
    }

    /// The assignability slice: a property whose declared type and literal initialiser disagree.
    fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
        self.judge_array_initializer(it.type_annotation.as_deref(), it.value.as_ref());
        // `arkts-no-private-identifiers` (10605003): a `#name` field, at the `#`
        // (measured 2:3 of `fixtures/arkts-private-identifiers`).
        if self.lints {
            if let PropertyKey::PrivateIdentifier(name) = &it.key {
                self.push(
                    "ERROR",
                    "10605003",
                    name.span.start as usize,
                    "Private \"#\" identifiers are not supported (arkts-no-private-identifiers)"
                        .to_string(),
                );
            }
        }
        if self.lints {
            // A field whose annotation names an interface and whose initialiser is an object
            // literal: judged like a declaration (`fixtures/type-field-shape`: 8:10).
            if let Some(annotation) = &it.type_annotation {
                if let TSType::TSTypeReference(reference) = &annotation.type_annotation {
                    if let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) =
                        &reference.type_name
                    {
                        let spelled = type_name.name.to_string();
                        if let Some(expected) = self.member_types.get(&spelled).cloned() {
                            if let Some(Expression::ObjectExpression(literal)) = &it.value {
                                let anchor = it.key.span().start as usize;
                                self.judge_literal(&spelled, &expected, literal, anchor);
                            }
                        }
                    }
                }
            }
            // `10905313`: a `static` field of a struct cannot carry a built-in decorator
            // (measured 4:3 of `fixtures/ui-static-state`, at the decorator).
            let in_struct = self
                .current_class
                .as_ref()
                .is_some_and(|class| self.structs.contains(class));
            // `10905337` (`The '@Prop' decorator can only be used with 'struct'.`) answers a
            // built-in decorator on a plain class instead, so the struct-only rules below stay
            // out of that case (`fixtures/ui-state-decorator-on-class`).
            // `10905308`：`@State` 一类装饰器不能持有 `forbiddenUseStateType` 那 24 个控制器 /
            // 绘制对象。判据与消息原文在
            // `src/build/stage/process_component_member.rs::member_rules`：
            //   * `FORBIDDEN_USE_STATE_TYPE` = `lib/component_map.js`@2990 的 24 个名字；
            //   * `forbidden_use_state_type_error` = `checkDecoratorIsForbidden`@13135
            //     → `validateForbiddenUseStateType`@40629；
            //   * `@Watch` / `@Require` 的短路在判据函数里（参考侧 `[ @Watch, @Require ]
            //     .includes(u)` 为真时整条不看），这里不重复。
            // 锚在属性名上：参考侧 `pos: e.getStart()`，`e` 是属性名标识符。
            // 类型只在「类型引用 + 标识符」这一种形状下给出（参考侧
            // `isTypeReferenceNode(e.type) && isIdentifier(e.type.typeName)`）：`Scroller` 给
            // `Some`，`Scroller | undefined` / `Array<Scroller>` / `number` 一律 `None`。
            if in_struct && !it.decorators.is_empty() {
                let written: Vec<String> = it
                    .decorators
                    .iter()
                    .map(|decorator| {
                        self.source[decorator.span.start as usize..decorator.span.end as usize]
                            .to_string()
                    })
                    .collect();
                let declared = match &it.type_annotation {
                    Some(annotation) => match &annotation.type_annotation {
                        TSType::TSTypeReference(reference) => match &reference.type_name {
                            TSTypeName::IdentifierReference(name) => Some(name.name.as_str()),
                            _ => None,
                        },
                        _ => None,
                    },
                    None => None,
                };
                let property = match &it.key {
                    PropertyKey::StaticIdentifier(key) => Some(key.name.as_str()),
                    _ => None,
                };
                if let Some(property) = property {
                    if let Some((code, message)) =
                        super::process_component_member::member_rules::
                            forbidden_use_state_type_error(&written, property, declared)
                    {
                        self.push("ERROR", code, it.key.span().start as usize, message);
                    }
                }
            }
            if !it.decorators.is_empty() && it.r#static && in_struct {
                if let Some(decorator) = it.decorators.first() {
                    self.push(
                        "ERROR",
                        "10905313",
                        decorator.span.start as usize,
                        "The static variable of struct cannot be used together with built-in decorators."
                            .to_string(),
                    );
                }
            }
            // `10905304`: `@Link` takes no default value (measured 6:9 of `fixtures/ui-static-state`,
            // at the property name).
            let link = it.decorators.iter().any(|decorator| {
                matches!(&decorator.expression, Expression::Identifier(name) if name.name.as_str() == "Link")
            });
            if link && it.value.is_some() && in_struct {
                self.push(
                    "ERROR",
                    "10905304",
                    it.key.span().start as usize,
                    "The '@Link' property cannot be specified a default value.".to_string(),
                );
            }
            // `10905301`: `@Watch('name')` has to name a method of the struct (measured 4:17 of
            // `fixtures/ui-watch-name`, at the string).
            for decorator in &it.decorators {
                let Expression::CallExpression(call) = &decorator.expression else {
                    continue;
                };
                let Expression::Identifier(callee) = &call.callee else {
                    continue;
                };
                if callee.name.as_str() != "Watch" {
                    continue;
                }
                let Some(argument) = call.arguments.first() else {
                    continue;
                };
                let oxc_ast::ast::Argument::StringLiteral(literal) = argument else {
                    // `@Watch(1)`：参考侧在同一个位置出两条 —— TS 的实参类型不匹配（10505001）
                    // 与 ArkTS 的规则（10905311）。实测 `fixtures/watch-non-string` 4:17，
                    // 10505001 在前。
                    let oxc_ast::ast::Argument::NumericLiteral(number) = argument else {
                        continue;
                    };
                    let span = number.span.start as usize;
                    self.push(
                        "ERROR",
                        "10505001",
                        span,
                        "Argument of type 'number' is not assignable to parameter of type 'string'."
                            .to_string(),
                    );
                    let printed = if number.value.fract() == 0.0 {
                        format!("{}", number.value as i64)
                    } else {
                        format!("{}", number.value)
                    };
                    self.push(
                        "ERROR",
                        "10905311",
                        span,
                        format!(
                            "'@Watch' cannot be used with '{printed}'. Apply it only to 'string' parameters."
                        ),
                    );
                    continue;
                };
                let Some(class) = self.current_class.clone() else {
                    continue;
                };
                let known = self
                    .members
                    .get(&class)
                    .is_some_and(|set| set.contains(literal.value.as_str()));
                if !known {
                    self.push(
                        "ERROR",
                        "10905301",
                        literal.span.start as usize,
                        // 参考侧保留源里字面量的引号：单引号源出单引号、双引号源出双引号
                        // （`fixtures/ui-watch-name` 与 `fixtures/ui-watch-missing-method`
                        // 的 4:17 各是一种）。
                        format!(
                            "'@Watch' cannot be used with {}. Apply it only to parameters that correspond to existing methods.",
                            &self.source[literal.span.start as usize..literal.span.end as usize]
                        ),
                    );
                }
            }
            // `10905339`: the mirror rule — a V1 decorator belongs to an `@Component` struct
            // (measured 4:4 of `fixtures/ui-v1-decorator-in-v2`, at the decorator's name).
            let in_v2 = self
                .current_class
                .as_ref()
                .is_some_and(|class| self.v2_classes.contains(class));
            if in_v2 {
                for decorator in &it.decorators {
                    if let Expression::Identifier(name) = &decorator.expression {
                        if matches!(
                            name.name.as_str(),
                            "State"
                                | "Link"
                                | "Prop"
                                | "Provide"
                                | "Consume"
                                | "ObjectLink"
                                | "StorageLink"
                                | "StorageProp"
                        ) {
                            self.push(
                                "ERROR",
                                "10905339",
                                decorator.span.start as usize + 1,
                                format!(
                                    "The '@{}' decorator can only be used in a 'struct' decorated with '@Component'.",
                                    name.name
                                ),
                            );
                        }
                    }
                }
            }
            // `10905338`: a V2-only decorator belongs to an `@ComponentV2` struct (measured 4:4 and
            // 6:4 of `fixtures/ui-v2-decorators`, at the decorator's name).
            // @ObservedV2 class 里的 V2 成员装饰器是合法的：参考侧在
            // fixtures/computed-on-property 一条 10905338 都不报。
            // 不在 struct 里是 10905337（措辞不带 @ComponentV2），在 struct 但不是 V2 才是
            // 10905338（fixtures/observed-class-with-local 的参考侧是前者）。
            let in_struct = self
                .current_class
                .as_ref()
                .is_some_and(|class| self.structs.contains(class));
            let v2_only = self.current_class.as_ref().is_some_and(|class| {
                !self.v2_classes.contains(class) && !self.observed_v2_classes.contains(class)
            });
            if !in_struct {
                for decorator in &it.decorators {
                    if let Expression::Identifier(name) = &decorator.expression {
                        // @Computed / @Monitor 不在这个名单里：@ObservedV2 class 里的
                        // @Computed 走 10905116 那三条（fixtures/computed-on-property）。
                        if matches!(
                            name.name.as_str(),
                            "Param" | "Local" | "Once" | "Event" | "Provider" | "Consumer"
                        ) {
                            self.push(
                                "ERROR",
                                "10905337",
                                decorator.span.start as usize + 1,
                                format!(
                                    "The '@{}' decorator can only be used with 'struct'.",
                                    name.name
                                ),
                            );
                        }
                    }
                }
            }
            if v2_only && in_struct {
                for decorator in &it.decorators {
                    if let Expression::Identifier(name) = &decorator.expression {
                        if matches!(
                            name.name.as_str(),
                            "Param"
                                | "Local"
                                | "Once"
                                | "Event"
                                | "Monitor"
                                | "Computed"
                                | "Provider"
                                | "Consumer"
                        ) {
                            self.push(
                                "ERROR",
                                "10905338",
                                decorator.span.start as usize + 1,
                                format!(
                                    "The '@{}' decorator can only be used in a 'struct' decorated with '@ComponentV2'.",
                                    name.name
                                ),
                            );
                        }
                    }
                }
            }
            // `10905303`: a `@State` field needs a default value (measured 8:10 of
            // `fixtures/ui-state-default`, at the name).
            let state = it.decorators.iter().any(|decorator| {
                matches!(&decorator.expression, Expression::Identifier(name) if name.name.as_str() == "State")
            });
            // 成员上还叠着一个属性访问头的装饰器（`@Deco.State('k')` 这类自定义装饰器）、自己又没有
            // 类型注解时，参考侧只出「没写类型」那两条（10605008 + 10905305，见
            // `member_multi_decorator_violations`），默认值与严格初始化这两条都不出 —— 实测
            // probe-customdeco-notype-mixed 的 golden 只有 10605008 14:3 与 10905305 14:27。
            // 纯标识符的自定义装饰器再叠 `@State`、且无类型的形状还没实测，这里只收实测到的属性访问头。
            let untyped_with_custom_head = it.type_annotation.is_none()
                && it
                    .decorators
                    .iter()
                    .any(|decorator| match &decorator.expression {
                        Expression::CallExpression(call) => {
                            !matches!(&call.callee, Expression::Identifier(_))
                        }
                        Expression::StaticMemberExpression(_) => true,
                        _ => false,
                    });
            if state && it.value.is_none() && in_struct && !untyped_with_custom_head {
                if let Some(name) = it.key.static_name() {
                    // 参考侧在同一点再报一条 TS 侧的「没有初始化器」——但可选成员
                    // （`@State optional?: number`）不报
                    // （`fixtures/ui-state-default` 只有 10905303 那一条）。
                    if !it.optional {
                        self.push(
                            "ERROR",
                            "10605999",
                        it.key.span().start as usize,
                        format!(
                                "Property '{name}' has no initializer and is not definitely assigned in the constructor."
                            ),
                        );
                    }
                    self.push(
                        "ERROR",
                        "10905303",
                        it.key.span().start as usize,
                        format!(
                            "The '@State' property '{name}' must be specified a default value."
                        ),
                    );
                }
            }
            // A page takes no `@Link` **with a default value** (measured 6:9 of
            // `fixtures/ui-static-state`, a warning on the same name as the default-value error
            // above). A `@Link` that declares no value is not reported
            // (`fixtures/ui-extend-args-and-link-no-init`: reference is silent, this build warned).
            if link && it.value.is_some() {
                if let Some(class) = self.current_class.clone() {
                    if self.entries.contains(&class) {
                        if let Some(name) = it.key.static_name() {
                            self.push(
                                "WARN",
                                "-",
                                it.key.span().start as usize,
                                format!(
                                    "The '@Entry' component '{class}' cannot have the '@Link' property '{name}'."
                                ),
                            );
                        }
                    }
                }
            }
        }
        // `arkts-no-definite-assignment`: `value!: number`. The reference reports it as a
        // warning, at the property, and the build still produces a package.
        // `@Sendable` 类的字段由 `arkts-sendable-definite-assignment` 独占报告，不再重复 WARN
        // （`fixtures/arkts-sendable-definite`）。
        if it.definite
            && self.lints
            && !in_sendable_class_range(self.source, it.span.start as usize)
        {
            self.push(
                "WARN",
                "-",
                it.span.start as usize,
                "Definite assignment assertions are not supported (arkts-no-definite-assignment)"
                    .to_string(),
            );
        }
        if let (Some(annotation), Some(value)) = (&it.type_annotation, &it.value) {
            let declared = primitive_name(&annotation.type_annotation);
            let given = literal_name(value);
            if let (Some(declared), Some(given)) = (declared, given) {
                if declared != given {
                    let offset = it.key.span().start as usize;
                    self.push(
                        "ERROR",
                        "10505001",
                        offset,
                        trace_rule(
                            "L9825",
                            format!("Type '{given}' is not assignable to type '{declared}'."),
                        ),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_property_definition(self, it);
    }
}

/// What a `build()` body holds: its top-level nodes, and the declaration statements among them.
struct BuildBody {
    /// Offset of the body's `{`.
    brace: usize,
    /// Length of the body between the braces.
    span_len: usize,
    /// `(start, end)` of every top-level statement that is not a declaration.
    statements: Vec<(usize, usize)>,
    /// One offset per top-level statement that is a declaration (`10905209`, at its first token).
    declarations: Vec<usize>,
    /// How many top-level statements are not declarations (`10905210` wants exactly one).
    nodes: usize,
}

/// `new CustomDialogController({…})` 的类名（参考侧 `pre_define.SET_CONTROLLER_CTR_TYPE`）。
const CUSTOM_DIALOG_CONTROLLER: &str = "CustomDialogController";

thread_local! {
    /// `CustomDialogControllerOptions` 的合法键，由构建从 SDK 发布。
    static DIALOG_OPTIONS: std::cell::RefCell<Option<std::collections::HashSet<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// `(struct, 字段)` 的集合：`@ObjectLink` 字段与普通字段各一份。
type StructLinkFields = (
    std::collections::HashSet<(String, String, String)>,
    std::collections::HashSet<(String, String)>,
);

/// 组件能带几个子组件。
///
/// 两组名单直接取自参考侧 `component_map.js` 的 `AUTOMIC_COMPONENT`（55 个原子组件，
/// 一个子都不能有 → 10905222）与 `SINGLE_CHILD_COMPONENT`（18 个，只能有一个子 →
/// 10905220）。实测 `fixtures/image-with-child` 与 `fixtures/refresh-with-two` 都是 6:7，
/// 锚在组件名上。
const ATOMIC_COMPONENTS: [&str; 55] = [
    "AbilityComponent",
    "AlphabetIndexer",
    "Animator",
    "ArcAlphabetIndexer",
    "Blank",
    "CalendarPicker",
    "Camera",
    "Circle",
    "Component3D",
    "ContentSlot",
    "Divider",
    "DotMatrix",
    "Ellipse",
    "EmbeddedComponent",
    "FormComponent",
    "FrictionMotion",
    "GeometryView",
    "Image",
    "ImageAnimator",
    "ImageSpan",
    "IndicatorComponent",
    "Line",
    "LoadingProgress",
    "LocationButton",
    "Marquee",
    "MediaCachedImage",
    "NodeContainer",
    "PageTransitionEnter",
    "PageTransitionExit",
    "Particle",
    "PasteButton",
    "Path",
    "PatternLock",
    "Polygon",
    "Polyline",
    "Progress",
    "Radio",
    "Rect",
    "RemoteWindow",
    "RichEditor",
    "RichText",
    "SaveButton",
    "ScrollMotion",
    "Search",
    "Slider",
    "Span",
    "SpringMotion",
    "SpringProp",
    "SymbolGlyph",
    "SymbolSpan",
    "TextArea",
    "TextInput",
    "UIExtensionComponent",
    "Video",
    "Web",
];

const SINGLE_CHILD_COMPONENTS: [&str; 18] = [
    "ArcListItem",
    "ArcScrollBar",
    "Button",
    "DistortionComponent",
    "FlowItem",
    "FormLink",
    "Gauge",
    "GridCol",
    "GridItem",
    "ListItem",
    "Navigator",
    "Refresh",
    "Scroll",
    "ScrollBar",
    "StepperItem",
    "TabContent",
    "ToolBarItem",
    "WithTheme",
];

// ===========================================================================
// `log_message_collection.js` 的 7 个校验器（10 个诊断点）
//
// 参考实现（本机实测，单行压缩 4632 字节，md5 75cb0b42870e7ef98cff4ea038a2d5b4）：
//   ~/.hvolt/sdk/default/openharmony/ets/build-tools/ets-loader/lib/log_message_collection.js
// 每个收集器的注释里都标了参考侧函数的**字节区间**和调用方的**字节偏移**；那些偏移是本轮
// 在这个文件上逐个切片核过的（`verify_ref.py` / `verify_callers.py`），不是抄文档。
//
// 一条共通前提：子组件的 `@Reusable` / `@ReusableV2` 取自**本文件**那个 struct 的装饰器。
// 参考侧读的是全局 `recycleComponents` / `reuseComponentsV2` 两张表（跨文件填充），
// 本文件看不到别的模块，所以跨文件组件一律不判 —— 宁可少报，不误报。
// ===========================================================================

/// 本文件的一个 `struct` 声明：体和它前面的装饰器名。
struct StructDecl {
    name: String,
    /// 装饰器名，按源序；`@Reusable({…})` 也记成 `Reusable`。
    decorators: Vec<String>,
}

impl StructDecl {
    fn has(&self, name: &str) -> bool {
        self.decorators.iter().any(|item| item == name)
    }
}

/// 一次子组件构造：`Child({ … })`。
struct ChildCall {
    name: String,
    /// `Child` 标识符起点 —— 参考侧每条嵌套/复用报告的 `getStart()`。
    start: usize,
    /// 实参表的 `(` / `)`。
    paren: (usize, usize),
}

/// 本文件每个 struct 的声明级事实：装饰器名、`@Computed` getter 名，以及参考侧
/// `getParentComponentType`（process_custom_component.js@45331）的四种组合。第五批里
/// 「子组件能不能出现在这个父组件里」要用它，全部取自 `parsed.program`（类体装饰器在
/// `parser_view` 里原样保留）。
struct StructFacts {
    decorators: std::collections::HashSet<String>,
    computed_getters: std::collections::HashSet<String>,
    /// 0 = `@Component`、1 = `@ComponentV2`、2 = `@Component`+`@Reusable`、
    /// 3 = `@ComponentV2`+`@ReusableV2`；不是组件时 `None`。与 `StructDecl::parent_type` 同口径。
    parent_type: Option<u8>,
}

/// Members `Array` has, for the element-type checks: a name outside this list is not one
/// (`Property 'notAReal' does not exist on type 'number[]'.`, 4:13 of `fixtures/type-array`).
const ARRAY_MEMBERS: [&str; 40] = [
    "at",
    "concat",
    "copyWithin",
    "entries",
    "every",
    "fill",
    "filter",
    "find",
    "findIndex",
    "flat",
    "flatMap",
    "forEach",
    "includes",
    "indexOf",
    "join",
    "keys",
    "lastIndexOf",
    "length",
    "map",
    "pop",
    "push",
    "reduce",
    "reduceRight",
    "reverse",
    "shift",
    "slice",
    "some",
    "sort",
    "splice",
    "toString",
    "unshift",
    "values",
    "toLocaleString",
    "toReversed",
    "toSorted",
    "toSpliced",
    "with",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
];

/// What an indexed receiver *is*, as far as `arkts-no-props-by-index` is concerned.
///
/// The reference asks its type checker (`isElementAcessAllowed`, `typescript.js:164260`); hvolt
/// has none, so the shape is read off the **declaration** — an annotation, an initialiser, or a
/// class field. Naming the four answers keeps the rule's judge one comparison wide.
///
/// Boundary, and it is this rule's honest limit: `Unknown` covers everything the declaration
/// cannot answer — a call's return value, a generic instantiation, a chain through members. Those
/// are **not judged**. Judging them was the behaviour that reported `SITES[i]`: guessing "not a
/// known array, therefore a field" is a false positive generator. Filling that gap needs a type
/// checker, not a longer list of names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeShape {
    /// `T[]`, `[A, B]`, `Array<T>`, `ReadonlyArray<T>`, a typed array, an array or tuple literal.
    /// `isIndexableArray` / `isTuple` whitelist the index, so this is legal.
    Sequence,
    /// `Record<K, V>`, `Map<K, V>`, `string`, `any`/`unknown`, an enum, `esObject`, or a symbol
    /// from a library — every one of them is whitelisted, so the index is legal.
    Indexable,
    /// A class, an interface or an object literal this project declares: the "field" the rule
    /// reports.
    Object,
    /// No declaration in reach. Not judged; see above.
    Unknown,
}

/// The declarations [`TypeShape`] is read from — the stand-in for the type checker hvolt does not
/// have.
#[derive(Default)]
struct DeclaredShapes {
    /// Named types this file resolves: classes and interfaces (`Object`), enums (`Indexable`),
    /// type aliases and imported names (whatever their right-hand side says).
    types: std::collections::HashMap<String, TypeShape>,
    /// `const` / `let` / `var` names and function parameters, by bare name. A bare name is all the
    /// scope hvolt keeps: a shadowed name is one entry, and a wrong guess still has to resolve to
    /// `Object` before anything is reported.
    values: std::collections::HashMap<String, TypeShape>,
    /// Class fields: `class -> field -> shape`. `this.<field>[i]` is read from here.
    fields: std::collections::HashMap<String, std::collections::HashMap<String, TypeShape>>,
}

thread_local! {
    /// 最近一次检查是否命中过整文件级 linter 规则（`10905231` / `10905402`）。
    static FILE_LEVEL_LINTER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 文本级判据：解析失败时仍要报的那些。
///
/// `@Entry` 加在函数上时，`parser_view` 产不出树（参考侧同样解析失败），但
/// `Decorators are not valid here.`（10505001，锚在 `@`）与
/// `The '@Entry' decorator can only be used with 'struct'.`（10905337，锚在名字）照报
/// （`fixtures/arkts-entry-on-function` 的 16:1、16:2）。
fn early_text_diagnostics(file: &str, source: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    // 判据都在下面各自的 `*_text` fn 里；这里只按原顺序调用，行列换算与 `Diagnostic`
    // 组装统一交给 `text_diags`。**这个顺序就是诊断顺序**（oracle 逐行比控制台文本）。
    out.extend(text_diags(
        file,
        source,
        sendable_only_decorator_text(source),
    ));
    out.extend(text_diags(
        file,
        source,
        sendable_bare_type_use_text(source),
    ));
    out.extend(text_diags(file, source, declare_global_text(source)));
    out.extend(text_diags(
        file,
        source,
        sendable_function_assignment_text(source),
    ));
    out.extend(text_diags(file, source, sendable_as_type_text(source)));
    out.extend(text_diags(
        file,
        source,
        sendable_function_capture_text(source),
    ));
    out.extend(text_diags(
        file,
        source,
        sendable_function_property_text(source),
    ));
    out.extend(text_diags(file, source, ui_build_parameter_text(source)));
    out.extend(text_diags(file, source, ui_build_with_return_text(source)));
    out.extend(text_diags(file, source, entry_on_non_struct_text(source)));
    // 早期路径的诊断不经 `Checker::push`，FAQ 标记在这里按本文件的结果重设，
    // 不沿用上一个文件留下的值。
    // 函数上的装饰器合法性：`check_with_declarations` 的常规尾段在「两个视图都解析失败」
    // 时到不了（`fixtures/extend-animatable-conflict` 实测入口进了、尾段一次没进），
    // 而这两条规则本身就是纯文本的，所以在这里补上。
    out.extend(text_diags(file, source, resource_format_text(source)));
    out.extend(text_diags(
        file,
        source,
        forbidden_initialization_text(source),
    ));
    out.extend(text_diags(
        file,
        source,
        required_not_initialized_text(source),
    ));
    out.extend(text_diags(file, source, v1_property_of_v2_text(source)));
    out.extend(text_diags(
        file,
        source,
        v2_decorator_on_method_text(source),
    ));
    out.extend(text_diags(file, source, track_trace_text(source)));
    out.extend(text_diags(file, source, computed_on_field_text(source)));
    out.extend(text_diags(file, source, computed_setter_text(source)));
    // ---- `log_message_collection.js` 的 7 个校验器（10 个诊断点）----
    out.extend(text_diags(file, source, reuse_attribute_text(source)));
    out.extend(text_diags(file, source, kit_namespace_import_text(source)));
    out.extend(text_diags(file, source, concurrent_on_method_text(source)));
    out.extend(text_diags(file, source, declaration_decorator_text(source)));
    out.extend(text_diags(file, source, anonymous_struct_text(source)));
    out.extend(text_diags(file, source, anonymous_struct_page_text(source)));
    out.extend(text_diags(file, source, observed_heritage_text(source)));
    out.extend(text_diags(file, source, extend_argument_count_text(source)));
    out.extend(text_diags(
        file,
        source,
        global_function_decorator_text(source),
    ));
    // 解析失败的文件走不到末尾那条汇总路，而这一批规则的判据正是 loader 自己的写法
    // （`@AnimatableExtend`、`@Sendable` 装饰的 type alias 这类 oxc 读不了的语法），所以在早退
    // 路上也要判一遍：15 个 fixture 走的是这条路（实测 `@AnimatableExtend` /
    // `@Sendable` 那几组）。
    if file.ends_with(".ets") {
        out.extend(ui_syntax_diagnostics(file, source));
    }
    let has_linter = out.iter().any(|d| d.message.contains("(arkts-"));
    FILE_LEVEL_LINTER.with(|cell| cell.set(has_linter));
    out.sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
    out
}

/// 一条文本级规则的原始读数：`(锚点, 严重级, 码, 消息)`。
///
/// 锚点是**字节偏移**，行列由 `text_diags` 统一换算（口径见 `position_of`）。`None` 表示
/// 参考侧不给位置：`line`/`column` 记 0，`Diagnostic::line` 把它打印成 `-`。
type TextFinding = (Option<usize>, &'static str, &'static str, String);

/// 把一条规则的读数换算成行列并组装 `Diagnostic`——全文件只有这一处做这件事。
fn text_diags(file: &str, source: &str, findings: Vec<TextFinding>) -> Vec<Diagnostic> {
    findings
        .into_iter()
        .map(|(at, severity, code, message)| {
            let (line, column) = match at {
                Some(at) => position_of(source, at),
                None => (0, 0),
            };
            Diagnostic {
                severity,
                code,
                file: file.to_string(),
                line,
                column,
                message,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::check_a_snippet;

    /// 10905228 的 `systemApi` 豁免：`Animator`（`"systemApi": true`）的属性名 `duration` 让给
    /// 用户 struct，`Component3D`（`"systemApi": false`）的 `renderWidth` 不让。参考实现见
    /// `component_map.js` 的 `COMPONENT_SYSTEMAPI_NAMES` 填充与
    /// `validate_ui_syntax.js::validateStruct`。
    ///
    /// 两半都要发：判据是 **JSON 侧**（`BUILDIN_STYLE_NAMES`），豁免名单 `COMMON_SYSTEMAPI_NAMES`
    /// 是随声明侧那张表一起发布的。只发声明侧的话 `10905228` 永远为假 —— 那是拆表之前的口径。
    fn publish_systemapi_tables() {
        use std::collections::{HashMap, HashSet};
        crate::build::stage::program::install_components_for_test(
            super::ComponentTables::from_parts(
                HashMap::from([
                    (
                        "Animator".to_string(),
                        HashSet::from(["duration".to_string()]),
                    ),
                    (
                        "Component3D".to_string(),
                        HashSet::from(["renderWidth".to_string()]),
                    ),
                ]),
                HashSet::new(),
                HashMap::new(),
                HashMap::new(),
            ),
        );
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::from([
                    (
                        "Animator".to_string(),
                        HashSet::from(["duration".to_string()]),
                    ),
                    (
                        "Component3D".to_string(),
                        HashSet::from(["renderWidth".to_string()]),
                    ),
                ]),
                HashSet::from(["Animator".to_string(), "Component3D".to_string()]),
                HashSet::new(),
                HashSet::from(["duration".to_string()]),
            ),
        );
    }

    /// 线程间不共享（`COMPONENT_ATTRIBUTES` 是 `thread_local!`），但同一进程里留着这张表
    /// 会让后面的用例少看到 10905228，所以用完就收回 —— 两半都收。
    fn clear_systemapi_tables() {
        use std::collections::{HashMap, HashSet};
        crate::build::stage::program::install_components_for_test(
            super::ComponentTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashMap::new(),
                HashMap::new(),
            ),
        );
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashSet::new(),
                HashSet::new(),
            ),
        );
    }

    fn declaration_codes(source: &str) -> Vec<&'static str> {
        let allocator = super::Allocator::default();
        let view = super::parser_view(source);
        let parsed = super::Parser::new(
            &allocator,
            &view,
            super::SourceType::default().with_typescript(true),
        )
        .parse();
        super::declaration_decorator_violations(&parsed.program, source)
            .into_iter()
            .map(|(_, code, _)| code)
            .collect()
    }

    #[test]
    fn a_systemapi_attribute_name_is_not_a_struct_name_clash() {
        publish_systemapi_tables();
        assert!(
            !declaration_codes("@Component\nstruct duration {\n}\n").contains(&"10905228"),
            "duration 是 systemApi 组件的属性名，不该报 10905228"
        );
        clear_systemapi_tables();
    }

    #[test]
    fn a_plain_attribute_name_still_clashes_with_a_struct_name() {
        publish_systemapi_tables();
        assert!(
            declaration_codes("@Component\nstruct renderWidth {\n}\n").contains(&"10905228"),
            "renderWidth 不属于 systemApi 组件，仍要报 10905228"
        );
        clear_systemapi_tables();
    }

    /// The two sides **disagreeing** is the only shape that can tell them apart, so this publishes
    /// a pair with one real name on each side: `singleLine` (in `rich_editor.d.ts`, absent from its
    /// JSON `attrs`) and `paddingTop` (in `components/common_attrs.json`, absent from
    /// `common.d.ts`'s `CommonMethod`). Both are from P2 analysis §1.3 / §1.5.
    fn with_disagreeing_tables(body: impl FnOnce()) {
        use std::collections::{HashMap, HashSet};
        crate::build::stage::program::install_components_for_test(
            super::ComponentTables::from_parts(
                HashMap::from([(
                    "RichEditor".to_string(),
                    HashSet::from(["singleLine".to_string()]),
                )]),
                HashSet::new(),
                HashMap::new(),
                HashMap::new(),
            ),
        );
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::from([("Text".to_string(), HashSet::from(["fontColor".to_string()]))]),
                HashSet::from(["Text".to_string()]),
                HashSet::from(["paddingTop".to_string()]),
                HashSet::new(),
            ),
        );
        body();
        crate::build::stage::program::install_components_for_test(
            super::ComponentTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashMap::new(),
                HashMap::new(),
            ),
        );
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashSet::new(),
                HashSet::new(),
            ),
        );
    }

    /// 声明侧独有的 208 个名字（`singleLine` 是其中一个）不能进 `10905228`：参考侧
    /// `BUILDIN_STYLE_NAMES.has("singleLine")` 为假。拆表前这条用例是**红**的。
    #[test]
    fn a_declaration_only_attribute_name_is_not_10905228() {
        with_disagreeing_tables(|| {
            assert!(
                !declaration_codes("@Component\nstruct singleLine {\n}\n").contains(&"10905228"),
                "singleLine 只在声明里（208 个名字之一），10905228 判的是 JSON 侧"
            );
        });
    }

    /// 反方向：`paddingTop` 在 `components/common_attrs.json` 里有、`common.d.ts` 的
    /// `CommonMethod` 里没有，所以拆表前 `struct paddingTop {}` 一条诊断都没有。
    #[test]
    fn a_common_attrs_only_name_is_10905228() {
        with_disagreeing_tables(|| {
            assert!(
                declaration_codes("@Component\nstruct paddingTop {\n}\n").contains(&"10905228"),
                "paddingTop 是 COMMON_ATTRS 的成员，10905228 要报"
            );
        });
    }

    /// 同文件声明的 `@Styles` 名也是 `10905228` 的判据：`collectStyles`
    /// （`validate_ui_syntax.js`）把名字塞进 `BUILDIN_STYLE_NAMES`，`struct <名字>` 于是撞上
    /// 「内建属性名」。
    ///
    /// 两半都判：写在 struct **之后**的那份同样生效 —— 参考侧是靠
    /// `pre_process.js::preProcess` → `parseVisual` 的**第二遍** `validateUISyntax` 才看到本文件
    /// 自己的名字（判名的那遍在前，登记的那遍在后），所以位置无关，只按文件收。
    #[test]
    fn a_local_styles_name_is_a_10905228_for_a_same_file_struct() {
        with_disagreeing_tables(|| {
            let after =
                "@Styles function padTop() {\n  .width(1)\n}\n\n@Component\nstruct padTop {\n}\n";
            assert!(
                declaration_codes(after).contains(&"10905228"),
                "@Styles 在前：同文件的 struct padTop 要报 10905228"
            );
            let before =
                "@Component\nstruct padTop {\n}\n\n@Styles function padTop() {\n  .width(1)\n}\n";
            assert!(
                declaration_codes(before).contains(&"10905228"),
                "@Styles 在后也报：参考侧靠第二遍 validateUISyntax 才看到本文件的名字"
            );
        });
    }

    /// 片段跑一遍，只取带位置的诊断：整文件级的两条（`10905231` / `10905402`）不属于
    /// 任何一条片段规则，由各自的 fixture 覆盖。
    fn lines(source: &str) -> Vec<String> {
        check_a_snippet("ets/pages/Index.ets", source)
            .into_iter()
            .filter(|diagnostic| diagnostic.line != 0)
            .map(|diagnostic| diagnostic.line())
            .collect()
    }

    #[test]
    fn any_and_unknown_are_reported_at_the_type() {
        let source = "class A {\n  private payload: any = undefined;\n}\n";
        assert_eq!(
            lines(source),
            vec![
                "ERROR 10605008 ets/pages/Index.ets:2:20 Use explicit types instead of \"any\", \
                 \"unknown\" (arkts-no-any-unknown)"
                    .to_string()
            ]
        );
        let source = "class A {\n  private payload: unknown = 1;\n}\n";
        assert_eq!(lines(source).len(), 1);
    }

    #[test]
    fn a_mismatched_literal_is_reported_at_the_property_name() {
        let source = "class A {\n  private count: number = \"three\";\n}\n";
        assert_eq!(
            lines(source),
            vec![
                "ERROR 10505001 ets/pages/Index.ets:2:11 Type 'string' is not assignable to type \
                 'number'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_matching_literal_is_silent() {
        assert!(lines("class A {\n  private count: number = 3;\n}\n").is_empty());
    }

    #[test]
    fn a_function_expression_is_an_error_and_a_definite_assertion_is_a_warning() {
        // A `@Component` struct needs one `build` (10905103), so the snippet carries it; the two
        // diagnostics under test are the ones below it.
        let source = "@Entry\n@Component\nstruct Index {\n  private value!: number;\n\n\
                      \x20 private tick = function () {\n    return 1;\n  };\n\n\
                      \x20 build() {\n    Column() {\n    }\n  }\n}\n";
        let reported = lines(source);
        assert_eq!(reported.len(), 2, "{reported:?}");
        // Sorted by position, which is what the comparison and the console both read.
        assert_eq!(
            reported[0],
            "WARN - ets/pages/Index.ets:4:3 Definite assignment assertions are not supported \
             (arkts-no-definite-assignment)"
        );
        assert_eq!(
            reported[1],
            "ERROR 10605046 ets/pages/Index.ets:6:18 Use arrow functions instead of function \
             expressions (arkts-no-func-expressions)"
        );
    }

    #[test]
    fn a_state_field_and_a_method_of_one_name_collide_and_its_call_site_is_not_callable() {
        let source = "@Entry\n@Component\nstruct Index {\n  @State private sdkState: string = \
                      \'\';\n\n  private sdkState(): string {\n    return \'disk\';\n  }\n\n  build() \
                      {\n    Column() {\n      Text(this.sdkState())\n    }\n  }\n}\n";
        let reported = lines(source);
        assert_eq!(reported.len(), 3, "{reported:?}");
        assert!(reported.iter().any(|line| line
            == "ERROR 10505001 ets/pages/Index.ets:4:18 Duplicate identifier \'sdkState\'."));
        assert!(reported.iter().any(|line| line
            == "ERROR 10505001 ets/pages/Index.ets:6:11 Duplicate identifier \'sdkState\'."));
        assert!(reported.iter().any(|line| line
            == "ERROR 10505001 ets/pages/Index.ets:12:17 This expression is not callable. Type \
               \'String\' has no call signatures."));
    }

    #[test]
    fn an_arrow_function_is_silent() {
        assert!(lines("class A {\n  private tick = () => 1;\n}\n").is_empty());
    }

    #[test]
    fn a_side_effect_kit_import_is_reported_at_the_statement() {
        let source = "import \"@kit.AbilityKit\";\n\n@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n    }\n  }\n}\n";
        let reported = lines(source);
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert_eq!(
            reported[0],
            "ERROR 10311008 ets/pages/Index.ets:1:1 Can not use empty import(side-effect \
             import) statement with Kit '@kit.AbilityKit'."
        );
    }

    #[test]
    fn an_unparseable_source_is_skipped_rather_than_judged() {
        assert!(lines("@Entry @@@ struct {").is_empty());
    }

    #[test]
    fn a_decorator_body_the_parser_rejects_does_not_hide_the_declarations() {
        // `@Extend` bodies are attribute chains — `{ .fontSize(12) }` — which no TypeScript
        // parser reads. The field above them is still the file's own declaration.
        let source = "@Extend(Text)\nfunction wide() {\n  .fontSize(12)\n}\n\n\
                      @Entry\n@Component\nstruct Index {\n  private count: number = \"three\";\n\
                      \n  build() {\n    Column() {\n      Text('x')\n    }\n  }\n}\n";
        let reported = lines(source);
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert!(reported[0].starts_with("ERROR 10505001 ets/pages/Index.ets:9:11 "));
    }

    /// 内建装饰器与自定义装饰器叠在同一个成员上（10905312）。
    ///
    /// 锚点是**内建那一个**装饰器的 `@`，不是行首那个 —— 两种顺序都实测过：
    /// `probe-customdeco-mixed` 15:3（`@State @Deco.State('k') mixed`）与
    /// `probe-customdeco-rev` 15:20（`@Deco.State('k') @State rev`）；
    /// `fixtures/member-multi-builtin` 4:3 的 `@State @Local value` 是同一形状的 V2 版本。
    #[test]
    fn a_custom_decorator_on_a_state_member_is_reported_at_the_inner_at() {
        let source = "class Deco {\n  static State(key: string): (target: Object, name: string) => \
                      void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\n\n\
                      @Entry\n@Component\nstruct Index {\n  @State @Deco.State('k') mixed: number = \
                      0;\n\n  build() {\n    Column() {\n      Text(`${this.mixed}`)\n    }\n  }\n}\n";
        assert_eq!(
            lines(source),
            vec![
                "ERROR 10905312 ets/pages/Index.ets:11:3 The inner decorator '@State' cannot be \
                 used together with custom decorator."
                    .to_string()
            ]
        );
        // 同样的成员、顺序反过来：锚点仍在 `@State` 的 `@`。缩进 2 + `@Deco.State('k')` 16 +
        // 空格 1 = `@State` 的 `@` 在第 20 列。
        let custom_first = source.replace(
            "@State @Deco.State('k') mixed: number = 0;",
            "@Deco.State('k') @State mixed: number = 0;",
        );
        assert_eq!(
            lines(&custom_first),
            vec![
                "ERROR 10905312 ets/pages/Index.ets:11:20 The inner decorator '@State' cannot be \
                 used together with custom decorator."
                    .to_string()
            ]
        );
        // `@Watch` 是内建成员装饰器，`@Watch('onMixed') @State value` 是合法组合，不报
        // （`fixtures/probe-memopt-decorators:31` 的参考侧也是空的）。被调的 `onMixed` 必须是
        // 真方法，否则是另一条规则（10905301）在报。
        let with_watch = source.replace(
            "@State @Deco.State('k') mixed: number = 0;",
            "@Watch('onMixed') @State mixed: number = 0;\n\n  onMixed(): void {\n  }",
        );
        let reported = lines(&with_watch);
        assert!(reported.is_empty(), "{reported:?}");
    }

    /// 自定义装饰器成员没有初始化值时报 10605999，锚在成员名（`probe-customdeco-noinit-bad`
    /// 15:20）。可选成员、带初始化值、成员上还有内建装饰器这三种形状不报。
    #[test]
    fn a_custom_decorator_member_without_an_initializer_is_reported_at_its_name() {
        let skeleton = "class Deco {\n  static State(key: string): (target: Object, name: string) \
                        => void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\
                        \n\n@Entry\n@Component\nstruct Index {\n  MEMBER\n\n  build() {\n    \
                        Column() {\n      Text('x')\n    }\n  }\n}\n";
        let reported = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value: number;"));
        assert_eq!(
            reported,
            vec![
                "ERROR 10605999 ets/pages/Index.ets:11:20 Property 'value' has no initializer \
                 and is not definitely assigned in the constructor."
                    .to_string()
            ]
        );
        // 可选成员：`@State` 那条对 `optional?: number` 也是空的，自定义这条同口径
        // （`probe-customdeco-opt` 的参考侧空）。
        let optional = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value?: number;"));
        assert!(optional.is_empty(), "{optional:?}");
        // 带初始化值：参考侧空（`probe-customdeco-noinit`）。
        let initialized = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value: number = 0;"));
        assert!(initialized.is_empty(), "{initialized:?}");
        // 成员上还有内建装饰器时不是「自定义」成员：`@Prop @Watch('onOptionsChanged') options:
        // ProbeOptions;` 同样没有初始化值，参考侧不报（`fixtures/trailing-comment:80` 的形状）。
        let inner_too = lines(&skeleton.replace(
            "MEMBER",
            "@Prop @Watch('onOptionsChanged') options: ProbeOptions;\n\n  onOptionsChanged(): \
             void {\n  }",
        ));
        assert!(inner_too.is_empty(), "{inner_too:?}");
    }

    /// 带自定义装饰器、**没有类型注解**的成员出另外两条码：`10605008` 锚在本行第一个装饰器的
    /// `@`（且只在连初始化值也没有时才出，因为初始化值会把类型推断出来），`10905305` 锚在成员名
    /// 且与初始化值无关。与 `10605999`（有类型、无初始化值）分开判。
    /// 实测：`probe-customdeco-notype` 15:3 + 15:20、`-notype-plain` 11:3 + 11:10、
    /// `-notype-init` 只有 10905305 14:20。
    #[test]
    fn a_custom_decorator_member_without_a_type_is_reported_at_the_decorator_and_its_name() {
        let skeleton = "function Plain(target: Object, name: string): void {\n}\n\n\
                        class Deco {\n  static State(key: string): (target: Object, name: string) \
                        => void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\
                        \n\n@Entry\n@Component\nstruct Index {\n  MEMBER\n\n  build() {\n    \
                        Column() {\n      Text('x')\n    }\n  }\n}\n";
        let untyped = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value;"));
        assert_eq!(
            untyped,
            vec![
                "ERROR 10605008 ets/pages/Index.ets:14:3 Use explicit types instead of \"any\", \
                 \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
                "ERROR 10905305 ets/pages/Index.ets:14:20 The property 'value' must specify a type."
                    .to_string(),
            ]
        );
        // `@Plain value;`：纯标识符的自定义装饰器，两条的来源与锚点一样。
        let plain = lines(&skeleton.replace("MEMBER", "@Plain value;"));
        assert_eq!(
            plain,
            vec![
                "ERROR 10605008 ets/pages/Index.ets:14:3 Use explicit types instead of \"any\", \
                 \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
                "ERROR 10905305 ets/pages/Index.ets:14:10 The property 'value' must specify a type."
                    .to_string(),
            ]
        );
        // 有初始化值：类型被推断出来，`any/unknown` 那条不出，只有 10905305。
        let initialized = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value = 0;"));
        assert_eq!(
            initialized,
            vec![
                "ERROR 10905305 ets/pages/Index.ets:14:20 The property 'value' must specify a type."
                    .to_string()
            ]
        );
    }

    /// 没有类型注解时，mixed 成员只留「没写类型」那两条：`10905303` / `10605999`（`@State` 路径）
    /// 与 `10905312` 都不出（实测 `probe-customdeco-notype-mixed` 的 golden 只有 14:3 与 14:27 两条）。
    /// 有类型注解的 mixed 成员反过来仍以 10905312 为主（`probe-customdeco-mixed` 15:3）。
    #[test]
    fn an_untyped_mixed_member_keeps_only_the_type_rules() {
        let skeleton = "class Deco {\n  static State(key: string): (target: Object, name: string) \
                        => void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\
                        \n\n@Entry\n@Component\nstruct Index {\n  MEMBER\n\n  build() {\n    \
                        Column() {\n      Text('x')\n    }\n  }\n}\n";
        let untyped = lines(&skeleton.replace("MEMBER", "@State @Deco.State('k') mixed;"));
        assert_eq!(
            untyped,
            vec![
                "ERROR 10605008 ets/pages/Index.ets:11:3 Use explicit types instead of \"any\", \
                 \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
                "ERROR 10905305 ets/pages/Index.ets:11:27 The property 'mixed' must specify a type."
                    .to_string(),
            ]
        );
        // 有初始化值、没有类型注解：只剩 10905305（由内建 `@State` 那条 V1 规则出，不重复）。
        let initialized = lines(&skeleton.replace("MEMBER", "@State @Deco.State('k') mixed = 0;"));
        assert_eq!(
            initialized,
            vec![
                "ERROR 10905305 ets/pages/Index.ets:11:27 The property 'mixed' must specify a type."
                    .to_string()
            ]
        );
        // 有类型注解：回到 10905312，锚在内建装饰器的 `@`。
        let typed =
            lines(&skeleton.replace("MEMBER", "@State @Deco.State('k') mixed: number = 0;"));
        assert_eq!(
            typed,
            vec![
                "ERROR 10905312 ets/pages/Index.ets:11:3 The inner decorator '@State' cannot be \
                 used together with custom decorator."
                    .to_string()
            ]
        );
    }

    /// 装饰器 + 声明关键字 + 名字是**顶层声明**，不是成员：`@Styles function …`、
    /// `@Extend(Text) function …`、`@Builder function …` 都不许出「没写类型」那两条
    /// （实测 `fixtures/reusable-guard-boundary:277` 被误报成 277:1 的 10605008 与 277:9 的
    /// 10905305，把 `function` 当成了成员名）。三种都写在 struct 之后 —— 那是误报漏出来的前提。
    #[test]
    fn a_top_level_decorated_declaration_is_not_a_member() {
        let source = "@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n    }\n  \
                      }\n}\n\n@Styles function globalStyle() {\n  .width(99)\n}\n\n\
                      @Extend(Text) function bold(size: number) {\n  .fontSize(size)\n}\n\n\
                      @Builder function card(title: string) {\n  Column() {\n    Text(title)\n  \
                      }\n}\n";
        let reported = lines(source);
        assert!(reported.is_empty(), "{reported:?}");
        // 反过来：`function` 是真成员名（后面紧跟 `:`）时判据照旧生效，排的是形状不是名字。
        let skeleton = "class Deco {\n  static State(key: string): (target: Object, name: string) \
                        => void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\
                        \n\n@Entry\n@Component\nstruct Index {\n  MEMBER\n\n  build() {\n    \
                        Column() {\n      Text('x')\n    }\n  }\n}\n";
        let keyword_member =
            lines(&skeleton.replace("MEMBER", "@Deco.State('k') function: number;"));
        assert_eq!(
            keyword_member,
            vec![
                "ERROR 10605999 ets/pages/Index.ets:11:20 Property 'function' has no initializer \
                 and is not definitely assigned in the constructor."
                    .to_string()
            ]
        );
    }
    /// 函数类型的成员不是 Sendable 数据类型：两条 10605154，锚在成员名
    /// （`probes/probe-sendable-fnmember` 的 4:3 / 5:3）。
    const SENDABLE_FN_MEMBER: &str = "@Sendable\nclass FnBox {\n  cb?: () => void;\n  \
         named?: (n: number) => string;\n}\n\n@Entry\n@Component\nstruct Index {\n  \
         build() {\n    Column() {\n      Text('s')\n    }\n  }\n}\n";

    fn codes(source: &str, code: &str) -> Vec<String> {
        lines(source)
            .into_iter()
            .filter(|line| line.contains(code))
            .collect()
    }

    #[test]
    fn a_function_typed_member_of_a_sendable_class_is_not_sendable() {
        assert_eq!(
            codes(SENDABLE_FN_MEMBER, "10605154"),
            vec![
                "ERROR 10605154 ets/pages/Index.ets:3:3 Properties in \"Sendable\" classes and interfaces must have a Sendable data type (arkts-sendable-prop-types)"
                    .to_string(),
                "ERROR 10605154 ets/pages/Index.ets:4:3 Properties in \"Sendable\" classes and interfaces must have a Sendable data type (arkts-sendable-prop-types)"
                    .to_string(),
            ]
        );
        // 联合里的函数类型同样不是 Sendable（`probes/probe-rule-sendable-fn-union` 的 4:3）。
        let union =
            "@Sendable\nclass UnionFnBox {\n  cb?: (() => void) | undefined = undefined;\n}\n\n\
                     @Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                     Text('s')\n    }\n  }\n}\n";
        assert_eq!(codes(union, "10605154").len(), 1);
    }

    /// 类型参数算 Sendable 数据类型（`isSendableType` 的 `TypeParameter`）：
    /// `value: T | undefined` 不报（`probes/probe-sendable-generic-extends` 零诊断）。
    #[test]
    fn a_type_parameter_is_a_sendable_data_type() {
        let source = "@Sendable\nclass Base2 {\n  a: number = 1;\n}\n\n@Sendable\n\
                      class GenericBox<T extends Base2> {\n  value: T | undefined = undefined;\n\
                      }\n\n@Sendable\nclass PlainBox<U> {\n  other: U | undefined = undefined;\n\
                      }\n\n@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                      Text('s')\n    }\n  }\n}\n";
        assert!(codes(source, "10605154").is_empty(), "{:?}", lines(source));
    }

    /// 无体构造器没有实现：10505001，锚在最后一条声明；有实现体不报。
    #[test]
    fn a_constructor_declaration_without_implementation_is_reported() {
        let source = "class PlainCtorBox {\n  a: number = 1;\n  constructor();\n  \
                      method(): number {\n    return this.a;\n  }\n}\n\n\
                      @Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                      Text('s')\n    }\n  }\n}\n";
        assert_eq!(
            codes(source, "10505001"),
            vec![
                "ERROR 10505001 ets/pages/Index.ets:3:3 Constructor implementation is missing."
                    .to_string()
            ]
        );
        let overload = "class PlainOverloadBox {\n  a: number = 1;\n  constructor();\n  \
                        constructor(a?: number) {\n    this.a = a ?? 1;\n  }\n}\n\n\
                        @Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                        Text('s')\n    }\n  }\n}\n";
        assert!(codes(overload, "10505001").is_empty());
    }

    /// `@Sendable` 的 typeAlias 右值必须是函数类型：非函数右值报 10605175，锚在右值起点。
    #[test]
    fn a_sendable_type_alias_must_be_a_function_type() {
        let tuple = "@Sendable\nexport type Pair = [number, number];\n\n@Entry\n@Component\n\
                     struct Index {\n  build() {\n    Column() {\n      Text('s')\n    }\n  }\n}\n";
        assert_eq!(
            codes(tuple, "10605175"),
            vec![
                "ERROR 10605175 ets/pages/Index.ets:2:20 Only \"FunctionType\" can declare \"Sendable\" typeAlias (arkts-sendable-typeAlias-declaration)"
                    .to_string()
            ]
        );
        let primitive = "@Sendable\nexport type Num = number;\n\n@Entry\n@Component\n\
                         struct Index {\n  build() {\n    Column() {\n      Text('s')\n    }\n  }\n}\n";
        assert_eq!(codes(primitive, "10605175").len(), 1);
        let function = "@Sendable\nexport type Callback = (n: number) => string;\n\n@Entry\n\
                        @Component\nstruct Index {\n  build() {\n    Column() {\n      \
                        Text('s')\n    }\n  }\n}\n";
        assert!(codes(function, "10605175").is_empty());
    }

    /// `@Sendable` 后面跟别的装饰符不改变声明节点 kind：不报 10605180；挂在 struct 上才报，
    /// 并补一条 WARN（`fixtures/arkts-sendable-decorator` 的 2:1 / 2:2）。
    #[test]
    fn a_second_decorator_does_not_make_sendable_limited() {
        let observed = "@Sendable\n@Observed\nclass ObservedBox {\n  a: number = 1;\n}\n\n\
                        @Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                        Text('s')\n    }\n  }\n}\n";
        assert!(
            codes(observed, "10605180").is_empty(),
            "{:?}",
            lines(observed)
        );
        let on_struct = "@Sendable\n@Component\nstruct ShareComponent {\n  build() {\n    \
                        Column() {\n      Text('x')\n    }\n  }\n}\n";
        let reported = codes(on_struct, "10605180");
        assert_eq!(
            reported,
            vec![
                "ERROR 10605180 ets/pages/Index.ets:1:1 The \"@Sendable\" decorator can only be used on \"class\", \"function\" and \"typeAlias\" (arkts-sendable-decorator-limited)"
                    .to_string()
            ]
        );
        assert!(lines(on_struct)
            .iter()
            .any(|line| line.contains("The struct 'ShareComponent' use invalid decorator.")));
    }
    /// 只取某个码的行（`-` 是无码 WARN 的码位，按第二个字段精确比）。
    fn with_code(source: &str, code: &str) -> Vec<String> {
        lines(source)
            .into_iter()
            .filter(|line| line.split(' ').nth(1) == Some(code))
            .collect()
    }

    /// `checkNestedComponents`（log_message_collection.js@2106..3165）：
    /// 四个分支都是「父类型 × 子标志」，锚在子组件表达式起点。
    #[test]
    fn a_v1_component_cannot_hold_a_reusablev2_child() {
        let source = "@Component\nstruct Parent {\n  build() {\n    Column() {\n      \
                      Kid({})\n    }\n  }\n}\n\n@ComponentV2\n@ReusableV2\nstruct Kid {\n  \
                      build() {\n    Column() {\n    }\n  }\n}\n";
        assert_eq!(
            with_code(source, "10905244"),
            vec![
                "ERROR 10905244 ets/pages/Index.ets:5:7 A custom component decorated with \
                 '@Component' cannot contain child components decorated with '@ReusableV2'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_reusable_v1_component_cannot_hold_a_reusablev2_child() {
        let source = "@Component\n@Reusable\nstruct Parent {\n  build() {\n    Column() {\n      \
                      Kid({})\n    }\n  }\n}\n\n@ComponentV2\n@ReusableV2\nstruct Kid {\n  \
                      build() {\n    Column() {\n    }\n  }\n}\n";
        assert_eq!(with_code(source, "10905245").len(), 1);
    }

    /// 反向：`@ReusableV2` 父里出现 V1 `@Reusable` 子。
    #[test]
    fn a_reusablev2_parent_cannot_hold_a_reusable_v1_child() {
        let source = "@ComponentV2\n@ReusableV2\nstruct Parent {\n  build() {\n    Column() {\n      \
                      Kid({})\n    }\n  }\n}\n\n@Component\n@Reusable\nstruct Kid {\n  build() {\n    \
                      Column() {\n    }\n  }\n}\n";
        assert_eq!(with_code(source, "10905246").len(), 1);
        // 同一条边在 V2 普通组件父下只是无码 WARN，不是 10905246。
        assert!(with_code(source, "10905244").is_empty());
        assert!(with_code(source, "10905245").is_empty());
    }

    /// `@ComponentV2`（不带 `@ReusableV2`）父 + `@Reusable` 子 = 无码 WARN，非 ERROR。
    #[test]
    fn a_componentv2_parent_only_warns_about_a_reusable_child() {
        let source =
            "@ComponentV2\nstruct Parent {\n  build() {\n    Column() {\n      Kid({})\n    \
                      }\n  }\n}\n\n@Component\n@Reusable\nstruct Kid {\n  build() {\n    Column() \
                      {\n    }\n  }\n}\n";
        let warned = with_code(source, "-");
        assert_eq!(warned.len(), 1, "{:?}", lines(source));
        assert!(warned[0].starts_with("WARN - ets/pages/Index.ets:5:7 "));
        assert!(warned[0].ends_with(
            "When a custom component is decorated with '@ComponentV2' and contains a child \
             decorated with '@Reusable', the child component will not create."
        ));
        assert!(with_code(source, "10905246").is_empty());
    }

    /// `checkTwoWayComputed`（@690..1134）：锚在 `this.X`，且要求 `X` 是 `@Computed` getter、
    /// 当前 struct 是 `@ComponentV2`。
    #[test]
    fn a_computed_getter_cannot_be_two_way_bound() {
        let source = "@ComponentV2\nstruct Parent {\n  count: number = 0;\n\n  @Computed\n  \
                      get doubled(): number {\n    return this.count * 2;\n  }\n\n  build() {\n    \
                      Column() {\n      Kid({ v: this.doubled!! })\n    }\n  }\n}\n\n\
                      @ComponentV2\nstruct Kid {\n  @Param v: number = 0;\n\n  build() {\n    \
                      Text(`${this.v}`)\n  }\n}\n";
        assert_eq!(
            with_code(source, "10905129"),
            vec![
                "ERROR 10905129 ets/pages/Index.ets:12:16 A property decorated by '@Computed' \
                 cannot be used with two-bind syntax."
                    .to_string()
            ]
        );
        // 同一个 getter 用普通属性绑（不带 `!!`）不报。
        let plain = source.replace("this.doubled!!", "this.doubled");
        assert!(with_code(&plain, "10905129").is_empty());
        // 不带 `@Computed` 的普通字段双向绑定不报。
        let not_computed = source.replace("@Computed\n  get doubled", "get doubled");
        assert!(with_code(&not_computed, "10905129").is_empty());
    }

    /// `checkIfNeedDollarEvent`（@1496..1908）：同一份对象字面量里 `X: …!!` 与 `$X` 同时存在，
    /// 锚在**子组件表达式起点**。
    #[test]
    fn a_two_way_binding_forbids_assigning_the_generated_dollar_event() {
        let source = "@ComponentV2\nstruct Parent {\n  @Local value: number = 0;\n\n  build() {\n    \
                      Column() {\n      Kid({ v: this.value!!, $v: () => {} })\n    }\n  }\n}\n\n\
                      @ComponentV2\nstruct Kid {\n  @Param v: number = 0;\n  @Event $v: () => void;\n\
                      \n  build() {\n    Text(`${this.v}`)\n  }\n}\n";
        // 锚是 `Kid`（13 列 7），不是 `$v`。
        assert_eq!(
            with_code(source, "10905358"),
            vec![
                "ERROR 10905358 ets/pages/Index.ets:7:7 When the two-way binding syntax is used, \
                 do not assign a value to '@Event' variable '$v' because the framework generates \
                 the default assignment."
                    .to_string()
            ]
        );
        // 只有 `$v`、没有 `v: …!!`：不报。
        let only_dollar = source.replace("v: this.value!!, ", "");
        assert!(with_code(&only_dollar, "10905358").is_empty());
    }

    /// `checkIfReuseV2InRepeatTemplate`（@3165..3412）：只认 `.template(…)` 的**第二实参**。
    #[test]
    fn a_reusablev2_child_is_refused_only_inside_repeat_template() {
        // `template(type: string, itemBuilder)`（SDK `component/repeat.d.ts:373`）：第二实参才是
        // 渲染回调，`processRepeatPropWithChild` 判的也是 `t[1].body`。
        let source = "@Component\nstruct Parent {\n  items: string[] = [];\n\n  build() {\n    \
                      Column() {\n      Repeat<string>(this.items)\n        .each((item: string) => \
                      {\n          Text(item)\n        })\n        .template('default', (item: \
                      string) => {\n          Kid({})\n        })\n    }\n  }\n}\n\n\
                      @ComponentV2\n@ReusableV2\nstruct Kid {\n  build() {\n    Column() {\n    \
                      }\n  }\n}\n";
        assert_eq!(with_code(source, "10905247").len(), 1);
        // 同一个 `@ReusableV2` 子组件放进 `.each` 的回调体：**不报** 10905247。
        // `.each` 分支把末位实参交给形参 `s`（默认 `!1`），只有 `.template` 分支传 `!0`；
        // 把 `.each` 判进去就是误报。
        let each = "@Component\nstruct Parent {\n  items: string[] = [];\n\n  build() {\n    \
                    Column() {\n      Repeat<string>(this.items)\n        .each((item: string) => \
                    {\n          Kid({})\n        })\n    }\n  }\n}\n\n\
                    @ComponentV2\n@ReusableV2\nstruct Kid {\n  build() {\n    Column() {\n    \
                    }\n  }\n}\n";
        assert!(with_code(each, "10905247").is_empty(), "{:?}", lines(each));
        // 两条校验互相独立：`.each` 里那个子组件照样命中嵌套规则 10905244
        // （`checkNestedComponents` 与 `checkIfReuseV2InRepeatTemplate` 是同一个调用点的两问）。
        assert_eq!(with_code(each, "10905244").len(), 1);
    }

    /// `checkUsageOfReuseAttribute` / `checkUsageOfReuseIdAttribute`：
    /// 共用 `isReuseInV2(子)`，条件**相反**；锚在 `Child` 起点。
    #[test]
    fn reuse_and_reuseid_are_refused_on_opposite_children() {
        // 子不是（`@ComponentV2` + `@ReusableV2`）→ `.reuse(…)` 报、`.reuseId(…)` 不报。
        let plain = "@Component\nstruct Parent {\n  build() {\n    Column() {\n      \
                     Kid({}).reuse({})\n    }\n  }\n}\n\n@Component\nstruct Kid {\n  build() {\n    \
                     Column() {\n    }\n  }\n}\n";
        assert_eq!(with_code(plain, "10905248").len(), 1);
        assert!(with_code(plain, "10905249").is_empty());
        let plain_id = plain.replace(".reuse({})", ".reuseId('a')");
        assert_eq!(with_code(&plain_id, "10905249").len(), 0);
        // 子是（`@ComponentV2` + `@ReusableV2`）→ `.reuseId(…)` 报、`.reuse(…)` 不报。
        let v2 = "@ComponentV2\n@ReusableV2\nstruct Parent {\n  build() {\n    Column() {\n      \
                  Kid({}).reuse({})\n    }\n  }\n}\n\n@ComponentV2\n@ReusableV2\nstruct Kid {\n  \
                  build() {\n    Column() {\n    }\n  }\n}\n";
        assert!(with_code(v2, "10905248").is_empty());
        assert!(with_code(v2, "10905249").is_empty(), "{:?}", lines(v2));
        let v2_id = v2.replace(".reuse({})", ".reuseId('a')");
        assert_eq!(with_code(&v2_id, "10905249").len(), 1);
        assert!(with_code(&v2_id, "10905248").is_empty());
        // 没有实参就整段短路（`0<e.arguments.length` 不成立）。
        let no_argument = plain.replace(".reuse({})", ".reuse()");
        assert!(with_code(&no_argument, "10905248").is_empty());
    }

    /// `checkIfAssignToStaticProps`（@1908..2106）：子 struct 的 `static` 且无装饰器成员被
    /// 构造实参初始化 → 无码 WARN，锚在该属性赋值起点。
    #[test]
    fn a_static_property_cannot_be_initialized_from_the_constructor() {
        let source = "@Component\nstruct Parent {\n  build() {\n    Column() {\n      \
                      Kid({ TAG: 'x', name: 'y' })\n    }\n  }\n}\n\n@Component\nstruct Kid {\n  \
                      static TAG: string = 'k';\n  name: string = '';\n\n  build() {\n    \
                      Column() {\n    }\n  }\n}\n";
        let warned = with_code(source, "-");
        assert_eq!(warned.len(), 1, "{:?}", lines(source));
        assert!(warned[0].starts_with("WARN - ets/pages/Index.ets:5:13 "));
        assert!(warned[0].ends_with(
            "Static property 'TAG' can not be initialized through the component constructor."
        ));
        // 名字对上但那是实例字段 → 不报；成员带装饰器 → 也不报。
        let instance = source.replace("Kid({ TAG: 'x', name: 'y' })", "Kid({ name: 'y' })");
        assert!(with_code(&instance, "-").is_empty());
        let decorated = source.replace("static TAG: string = 'k';", "@State TAG: string = 'k';");
        assert!(with_code(&decorated, "-").is_empty());
    }

    /// 非 ASCII 的**声明名**：这三处文本收集器都把 `name_len` 当字节数用，但取的是
    /// `chars().count()`（字符数），`struct 中文组件` 会让 `source[from..]` 落在字符中间
    /// panic。锚点也要落在组件名/`[` 的真实字节位置上。
    #[test]
    fn a_multibyte_declaration_name_does_not_panic() {
        let source = "struct 中文组件 {\n  Text('x')\n  Column() {\n  }\n}\n";
        let components: std::collections::HashSet<String> = ["Text", "Column"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let found = super::ui_in_struct_without_build(source, &components);
        // 组件名集合是 `HashSet`，命中顺序不是源码顺序：排序后比较锚点本身。
        let mut positions: Vec<usize> = found
            .iter()
            .filter(|(_, code, _)| *code == "10905236")
            .map(|(at, _, _)| *at)
            .collect();
        positions.sort_unstable();
        let mut expected = vec![source.find("Text").unwrap(), source.find("Column").unwrap()];
        expected.sort_unstable();
        assert_eq!(positions, expected, "{found:?}");

        let interface = "interface 接口 {\n  [key: string]: number;\n}\n";
        let found = super::index_signature_types(interface);
        let (at, spelling) = found
            .get("接口")
            .expect("the ASCII-named key is still read");
        assert_eq!(
            (*at, spelling.as_str()),
            (interface.find('[').unwrap(), "number")
        );

        assert!(
            super::record_alias_types("type 别名 = Record<string, number>;\n").contains_key("别名"),
            "the alias name is read past a multibyte declaration name"
        );
    }

    /// 多字节标识符不能让文本收集器在字符**中间**切 `&str`：`fixtures/unicode-comments`
    /// 的 `@State 计数` / `标题` 就在 struct 体里，逐字节扫到中间那个字节就 panic，
    /// 该 fixture 因此整份文件没有产出（oracle 的 `ACTUAL FAIL`）。
    ///
    /// struct 名本身取 ASCII：非 ASCII 的**声明名**走另一条路，由
    /// `a_multibyte_declaration_name_does_not_panic` 单独覆盖（`ui_in_struct_without_build`
    /// 与 `index_signature_types` / `record_alias_types` 里的 `name_len` 现在都按字节数）。
    #[test]
    fn a_multibyte_member_name_does_not_break_the_text_collectors() {
        let source = "@Component\nstruct ChineseMembers {\n  static 标签: string = 'a'\n  @State \
                      计数: number = 0\n\n  build() {\n    Column() {\n      \
                      Text(`${this.计数}`)\n    }\n  }\n}\n";
        let reported = lines(source);
        assert!(
            !reported.iter().any(|line| line.contains("Static property")),
            "{reported:?}"
        );
    }

    /// `10905337`：不在 struct 上的生命周期装饰器。出处 `validate_ui_syntax.js` 的
    /// `validateStructDecorator`（`@44459`，code `@44235` 一带）：八条里任何一条都报，
    /// 锚在装饰器名的 TS `pos` —— `@` 的后一位。参考侧这一支**不问宿主节点种类**，
    /// 属性与方法同一条。
    #[test]
    fn a_lifecycle_decorator_outside_a_struct_is_reported_at_its_name() {
        let source = "@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n    }\n  \
                      }\n}\n\nclass Helper {\n  @ComponentInit\n  aboutToAppear(): void {}\n}\n";
        assert_eq!(
            lines(source),
            vec![
                "ERROR 10905337 ets/pages/Index.ets:11:4 The '@ComponentInit' decorator can only \
                 be used with 'struct'."
                    .to_string()
            ]
        );
    }

    /// `10905371`：struct 的**方法**上，除 `@ComponentReuse` 外的七条只要有形参就报
    /// （`checkComponentReuseSyntax` `@18240` → `handleLifecycleDecorator` `@70965`）。
    /// 锚是 TypeScript 的 `o.name.pos` —— 上一个 token 的末尾，也就是装饰器行的行末
    /// （这里 `@ComponentAppear` 结束于 18，报 19）。
    #[test]
    fn a_lifecycle_method_with_parameters_is_reported_at_the_name_pos() {
        let source = "@Entry\n@Component\nstruct Index {\n  @ComponentAppear\n  \
                      onAppear(value: string): void {}\n\n  build() {\n    Column() {\n    \
                      }\n  }\n}\n";
        assert_eq!(
            lines(source),
            vec![
                "ERROR 10905371 ets/pages/Index.ets:4:19 Methods decorated with \
                 '@ComponentAppear' cannot have input parameters."
                    .to_string()
            ]
        );
    }

    /// `10905369`：`@Component` struct 里 `@ComponentReuse` 的形参不是唯一的
    /// `Record`/`Object`/`ESObject`/`object`（`checkComponentV1Reuse` `@70461` 合
    /// `checkParamsMethod` `@70613`），锚同上。
    #[test]
    fn a_component_reuse_parameter_must_be_a_record() {
        let source = "@Entry\n@Component\nstruct Index {\n  @ComponentReuse\n  \
                      reuse(param: string): void {}\n\n  build() {\n    Column() {\n    \
                      }\n  }\n}\n";
        assert_eq!(
            lines(source),
            vec![
                "ERROR 10905369 ets/pages/Index.ets:4:18 In a struct decorated with '@Component', \
                 the function decorated with '@ComponentReuse' should have only one input \
                 parameter of the following type: Record<string, Object | null | undefined>."
                    .to_string()
            ]
        );
    }

    /// 已知缺口（`lifecycle-fix` 列的第 3 条，是「缺」不是「错」）：V2 的 `10905370` ——
    /// `@ComponentV2` struct 上的 `@ComponentReuse` 带形参 —— 没有实现，参考侧那条
    /// `if/else` 链的另一支还没有走。锁住现状：将来谁补上，这条测试会先红。
    ///
    /// 另两处缺口不是靠测试能锁的：`10905337` 的触发面比参考侧窄（参考侧按遍历栈认
    /// 「在不在 struct 里」，这里按文件与 AST 认 `declared_as_struct`）。
    #[test]
    fn the_v2_component_reuse_code_is_not_implemented_yet() {
        let source = "@Entry\n@ComponentV2\nstruct Index {\n  @ComponentReuse\n  \
                      reuse(param: string): void {}\n\n  build() {\n    Column() {\n    \
                      }\n  }\n}\n";
        let reported = lines(source);
        assert!(
            !reported.iter().any(|line| line.contains("10905370")),
            "{reported:?}"
        );
    }

    /// 接上 `process_ui_syntax::diagnostics` 的第一条证据：`wrapBuilder` 的实参不是本文件的
    /// `@Builder` 函数时报 `10905109`（`process_ui_syntax.js` 主访问器 `f(e)` `@6364`，
    /// code `@12222`；`pos` 是 `e.getStart()`，即调用点）。
    #[test]
    fn the_ui_syntax_channel_reports_wrapbuilder_with_a_non_builder_argument() {
        let reported = lines(
            "@Entry\n@Component\nstruct Index {\n  handler = wrapBuilder(1)\n\n  build() {\n    \
             Column() {\n    }\n  }\n}\n",
        );
        assert!(
            reported
                .iter()
                .any(|line| line.starts_with("ERROR 10905109 ")
                    && line
                        .ends_with("The wrapBuilder's parameter should be '@Builder' function.")),
            "{reported:?}"
        );
    }

    /// 解析失败的文件走早退路（`check_with_declarations` 的两份 view 都解析不了时），那条路
    /// 也要带上这一批 —— 判据只用词法，与能不能解析无关。测的是早退路本身
    /// （`early_text_diagnostics`），因为页面上再没有组件又没有 `@Entry` 时还会早退一次
    /// （10905402 那条），拿 `lines()` 反而测不到这里。
    #[test]
    fn the_early_path_also_carries_ui_syntax_findings() {
        let reported = super::early_text_diagnostics(
            "ets/pages/Index.ets",
            "@Concurrent\nfunction computeTask(value: number): number {\n  return value * 2;\n\
             }\n\nconst handler = wrapBuilder(1);\n",
        );
        assert!(
            reported
                .iter()
                .any(|diagnostic| diagnostic.code == "10905109"),
            "{:?}",
            reported.iter().map(|d| d.code).collect::<Vec<_>>()
        );
    }

    /// 那 2 条要预览开关的码打不出来。`card` 已经有取值源（模块的 `[[module.forms]]`），但这里
    /// 没有构建发布过任何卡页，所以卡页写法的三个码同样静默；`10906217` / `10906401` 的开关
    /// 取不到值，一条都不该出现。
    #[test]
    fn ui_syntax_codes_that_need_project_config_stay_silent() {
        assert_eq!(super::UNWIRED_UI_SYNTAX_CODES.len(), 2);
        let source = "@Entry({ route: 'pages/Index' })\n@Component\nstruct Index {\n  \
                      @StorageLink('count') count: number = 0\n\n  build() {\n    Column() {\n      \
                      XComponent({ id: 'x', type: 'surface' })\n    }\n  }\n}\n";
        let reported = lines(source);
        for code in super::UNWIRED_UI_SYNTAX_CODES {
            assert!(
                !reported.iter().any(|line| line.contains(code)),
                "{code} leaked: {reported:?}"
            );
        }
    }

    /// `arkts_linter` 接进来的第一条证据：`{ new (): void }` 的
    /// `10605015`（`arkts-no-ctor-signatures-type`）只由那条通路给出 —— 本文件里没有这个码的
    /// 任何其它来源，出现了就只可能是 linter 给的。片段带着 `@Entry`/`@Component`：页面文件里
    /// 既没有组件也没有 `@Entry` 时 `check_with_declarations` 会早退（10905402 那条），走不到
    /// 接线的那一处。
    #[test]
    fn the_linter_channel_reports_a_rule_the_checker_lacks() {
        let reported = lines(
            "@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n    }\n  }\n}\n\
             type Factory = { new (): void };\n",
        );
        assert!(
            reported
                .iter()
                .any(|line| line.starts_with("ERROR 10605015 ")
                    && line.ends_with("(arkts-no-ctor-signatures-type)")),
            "{reported:?}"
        );
    }

    /// 参考侧的 WARN 行不带码（`fixtures/func-expression` 的金标是 `WARN - …`），所以
    /// linter 的 warning 也要搬成 `-`，否则同一个 fault 会「有码」和「无码」各打一行。
    /// 两个 warning 规则都标了 unwired，所以口径直接测那个映射。
    #[test]
    fn a_linter_warning_is_printed_without_a_code() {
        let findings = crate::build::stage::arkts_linter::lint("class A { x!: number; }");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].level.as_str(), "WARN");
        assert_eq!(findings[0].code, "10605134");
        assert_eq!(super::linter_finding_code(&findings[0]), "-");
    }

    /// 接线表是空的，而且不许悄悄长回来；同时锁住「改的是判据，不是在这里挡」：
    /// linter 给出的位置就是参考侧打印的那一列（`in`，而不是表达式起点），
    /// 以及 1.1 不产出的那四个码确实一条都不出来。
    #[test]
    fn the_linter_channel_does_not_suppress_anything() {
        use super::{linter_diagnostics, UNWIRED_LINTER_CODES};
        assert!(
            UNWIRED_LINTER_CODES.is_empty(),
            "nothing may be filtered on this channel: {UNWIRED_LINTER_CODES:?}"
        );
        let source = "let o = {}; if (\"a\" in o) {}";
        let program = crate::build::stage::program::ProgramModel::default();
        let model = crate::build::stage::program::FileModel::for_source(&program, None, source);
        let wired = linter_diagnostics("ets/pages/Index.ets", source, &model);
        let found = wired
            .iter()
            .find(|diagnostic| diagnostic.code == "10605066")
            .expect("the in operator comes through the wiring");
        assert_eq!(
            found.column,
            source.find("in").unwrap() + 1,
            "the linter must anchor on the `in` token, not on the expression"
        );
        // 1.1 的 faultsAttrs2 里没有 37/119/120/148 这四个 ref。
        for source in [
            "const r = /ab+c/gi;\n",
            "import \"mod\";\n",
            "import { default as d } from \"mod\";\n",
            "@Foo() class A {}\n",
        ] {
            assert_eq!(
                crate::build::stage::arkts_linter::lint(source),
                Vec::new(),
                "{source:?} still produces an ArkTS fault"
            );
        }
    }

    /// `Diagnostic::code` 要 `&'static str`，而 linter 的码在运行期算出来：表与规则表必须
    /// 一一对上，否则那条规则在 ERROR 级别下会打成 `-`。
    #[test]
    fn every_linter_code_has_a_static_literal() {
        for rule in crate::build::stage::arkts_linter::implemented_rules() {
            let code = rule.code();
            assert_eq!(
                super::linter_code(&code),
                code,
                "missing literal for {code}"
            );
        }
    }
    // -- ② `10905308`（`forbiddenUseStateType`）----------------------------------------------

    /// 一条码是否真从汇总路打出来（本步自带，`fix_wire_rules.py` 会再加一份别名）。
    fn wired_codes_10905308(file: &str, source: &str) -> Vec<&'static str> {
        super::check_a_snippet(file, source)
            .into_iter()
            .map(|diagnostic| diagnostic.code)
            .collect()
    }

    /// `10905308` 真从汇总路打出来。判据在
    /// `process_component_member::member_rules::forbidden_use_state_type_error`，接线在
    /// `Checker::visit_property_definition`。`Scroller` 是那 24 个名字里的一员，`@State` 不在
    /// `@Watch` / `@Require` 的短路里，所以必须报一条。
    #[test]
    fn a_forbidden_use_state_type_reaches_the_console_as_10905308() {
        let found = wired_codes_10905308(
            "ets/pages/Index.ets",
            "@Component\nstruct V {\n  @State scroller: Scroller = new Scroller()\n  build() {\n    Text('x')\n  }\n}\n",
        );
        assert!(
            found.contains(&"10905308"),
            "10905308 没从汇总路出来：{found:?}"
        );
    }

    /// 两个反例：
    /// * 成员只挂 `@Watch('cb')` 时，参考侧在装饰器循环里全被短路，一条不报；
    /// * `@State count: number` 的声明类型不是类型引用，`declared` 是 `None`，同样不报。
    #[test]
    fn a_watch_only_forbidden_type_and_a_plain_state_type_are_quiet() {
        let watch = wired_codes_10905308(
            "ets/pages/Index.ets",
            "@Component\nstruct V {\n  @Watch('cb') scroller: Scroller = new Scroller()\n  build() {\n    Text('x')\n  }\n}\n",
        );
        assert!(
            !watch.contains(&"10905308"),
            "只挂 @Watch 的成员不该报 10905308：{watch:?}"
        );
        let plain = wired_codes_10905308(
            "ets/pages/Index.ets",
            "@Component\nstruct V {\n  @State count: number = 0\n  build() {\n    Text('x')\n  }\n}\n",
        );
        assert!(
            !plain.contains(&"10905308"),
            "普通类型不该报 10905308：{plain:?}"
        );
    }
    // -- ① `validate_rules` 的 14 条码：每条一条真触发 ------------------------------------------

    /// 一条码是否真从 `check_with_declarations` 那条汇总路打出来（而不是只在判据函数里成立）。
    fn wired_codes(file: &str, source: &str) -> Vec<&'static str> {
        super::check_a_snippet(file, source)
            .into_iter()
            .map(|diagnostic| diagnostic.code)
            .collect()
    }

    fn assert_wired(file: &str, source: &str, code: &'static str) {
        let found = wired_codes(file, source);
        assert!(found.contains(&code), "{code} 没从汇总路出来：{found:?}");
    }

    /// `10905227` 与 `10905360` 各读一张表，两张都要发：`10905227` 读声明侧的键集
    /// （`known_components`），`10905360` 读 JSON 侧（`style_accepts`：`Text` 带 `fontColor`，
    /// 公共表带 `width`）。表没发布这两条判据永远为假。判完清空两张：两张都是 `thread_local!`，
    /// 同一测试线程里留表会影响后面的用例（与 `publish_systemapi_tables` 同一个做法）。
    fn with_component_tables(body: impl FnOnce()) {
        use std::collections::{HashMap, HashSet};
        crate::build::stage::program::install_components_for_test(
            super::ComponentTables::from_parts(
                HashMap::from([("Text".to_string(), HashSet::from(["fontColor".to_string()]))]),
                HashSet::from(["width".to_string()]),
                HashMap::new(),
                HashMap::new(),
            ),
        );
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::from([("Text".to_string(), HashSet::from(["fontColor".to_string()]))]),
                HashSet::from(["Text".to_string()]),
                HashSet::from(["width".to_string()]),
                HashSet::new(),
            ),
        );
        body();
        crate::build::stage::program::install_components_for_test(
            super::ComponentTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashMap::new(),
                HashMap::new(),
            ),
        );
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashSet::new(),
                HashSet::new(),
            ),
        );
    }

    /// `10905119` —— `checkDecoratorCount` @20386（V2 桶里重复）。锚在成员第一个装饰器的 `@`。
    #[test]
    fn a_repeated_v2_decorator_reaches_the_console_as_10905119() {
        assert_wired(
            "ets/pages/Index.ets",
            "@ComponentV2\nstruct V {\n  @Local @Param @Local value: number = 0\n}\n",
            "10905119",
        );
    }

    /// `10905122` —— `checkConcurrentDecorator` @15441。锚在 `@Concurrent` 的 `@`。
    #[test]
    fn a_concurrent_generator_reaches_the_console_as_10905122() {
        assert_wired(
            "ets/Concurrent.ets",
            "@Concurrent\nfunction* produce(): number {\n  return 1;\n}\n",
            "10905122",
        );
    }

    /// `10905230` —— `validateStruct` @14173（struct 没有组件装饰器）。锚是 struct 名标识符的
    /// 原始 `pos`，所以列号落在名字前一个字符上。
    #[test]
    fn a_struct_without_a_component_decorator_reaches_the_console_as_10905230() {
        assert_wired(
            "ets/Plain.ets",
            "@Observed\nstruct Plain {\n  x: number = 0\n}\n",
            "10905230",
        );
    }

    /// `10905241` / `10905242` —— 同一个 `validateStruct` 趟里的两条，`@Reusable` 与
    /// `@ReusableV2` 同挂时一起报。
    #[test]
    fn reusable_with_reusable_v2_reaches_the_console_as_10905242_and_10905241() {
        let found = wired_codes("ets/Card.ets", "@Reusable\n@ReusableV2\nstruct Card {\n}\n");
        assert!(found.contains(&"10905242"), "{found:?}");
        assert!(found.contains(&"10905241"), "{found:?}");
    }

    /// `10905227` —— struct 名与内建组件同名（`INNER_COMPONENT_NAMES`）。
    #[test]
    fn a_struct_named_after_a_builtin_component_reaches_the_console_as_10905227() {
        with_component_tables(|| {
            assert_wired("ets/Text.ets", "@Component\nstruct Text {\n}\n", "10905227");
        });
    }

    /// `10905250` —— `checkEnvDecorator` @59960，默认 `EnvStructRouting::Visitor`：
    /// 只挂 `@Preview` 的 struct 带 `@Env` 要报；只挂 `@ComponentV2` 的不报（shipped 行为）。
    #[test]
    fn env_outside_a_component_struct_reaches_the_console_as_10905250() {
        assert_wired(
            "ets/Card.ets",
            "@Preview\nstruct Card {\n  @Env size: Size = new Size()\n}\n",
            "10905250",
        );
        let v2 = wired_codes(
            "ets/Card.ets",
            "@ComponentV2\nstruct Card {\n  @Env size: Size = new Size()\n}\n",
        );
        assert!(
            !v2.contains(&"10905250"),
            "@ComponentV2 在 shipped 路由下不报 10905250：{v2:?}"
        );
    }

    /// `10905340` —— `validType` @40975（`@Type` 装饰的不是成员变量）。
    #[test]
    fn type_on_a_method_reaches_the_console_as_10905340() {
        assert_wired(
            "ets/Model.ets",
            "class Model {\n  @Type(Item) value(): void {}\n}\n",
            "10905340",
        );
    }

    /// `10905341` —— `@Type` 用在 `@Observed` 的 class 里。
    #[test]
    fn type_in_an_observed_class_reaches_the_console_as_10905341() {
        assert_wired(
            "ets/Model.ets",
            "@Observed\nclass Model {\n  @Type(Item) value: Item = new Item()\n}\n",
            "10905341",
        );
    }

    /// `10905342` —— `@Type` 用在 `@Sendable` 的 class 里（`@Sendable` 那条先报）。
    #[test]
    fn type_in_a_sendable_class_reaches_the_console_as_10905342() {
        assert_wired(
            "ets/Model.ets",
            "@Sendable\nclass Model {\n  @Type(Item) value: Item = new Item()\n}\n",
            "10905342",
        );
    }

    /// `10905360` —— `validateFunction` @23849：`@Extend` 的函数名与内建属性同名，且函数体
    /// 第一条语句就是调自己（`checkNameAttrCalled` @27672）。
    #[test]
    fn an_extend_function_reusing_an_attribute_name_reaches_the_console_as_10905360() {
        with_component_tables(|| {
            assert_wired(
                "ets/Extend.ets",
                "@Extend(Text)\nfunction fontColor(self: Text) {\n  self.fontColor(Color.Red)\n}\n",
                "10905360",
            );
        });
    }

    /// `checkComponentAttrs` 的三层逐层钉住（P2 分析 §2.2）：未发布的组件是「没有证据」
    /// （`None`），JSON 里没有 `attrs` 键的组件**连公共表都不认**，而 `slide` 这种只活在
    /// `TRANSITION_COMMON_ATTRS` 里的名字必须被认。
    #[test]
    fn style_accepts_follows_the_json_side_layers() {
        use std::collections::{HashMap, HashSet};
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::from([
                    ("Text".to_string(), HashSet::from(["fontColor".to_string()])),
                    // 有 `attrs` 键但是空数组：JS 里是 truthy，所以四张公共表照认。
                    ("Circle".to_string(), HashSet::new()),
                    // 没有 `attrs` 键：参考侧一律 false（`Screen`/`MenuItemGroup` 等 9 个）。
                    ("Swiper".to_string(), HashSet::new()),
                ]),
                HashSet::from(["Text".to_string(), "Circle".to_string()]),
                HashSet::from(["width".to_string()]),
                HashSet::new(),
            ),
        );
        assert_eq!(super::style_accepts("Text", "fontColor"), Some(true));
        assert_eq!(
            super::style_accepts("Text", "width"),
            Some(true),
            "COMMON_ATTRS 每个组件都认"
        );
        assert_eq!(
            super::style_accepts("Text", "slide"),
            Some(true),
            "TRANSITION_COMMON_ATTRS 只活在 JSON 侧"
        );
        assert_eq!(
            super::style_accepts("Circle", "width"),
            Some(true),
            "空数组的 attrs 仍然认公共表"
        );
        assert_eq!(
            super::style_accepts("Swiper", "width"),
            Some(false),
            "没有 attrs 键 → 连公共表都不认"
        );
        assert_eq!(
            super::style_accepts("Text", "singleLine"),
            Some(false),
            "声明侧独有的名字不进 JSON 侧"
        );
        assert_eq!(super::style_accepts("NotAComponent", "width"), None);
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashSet::new(),
                HashSet::new(),
            ),
        );
    }

    /// 新认出来的一类：`slide` 只在 `TRANSITION_COMMON_ATTRS` 里（`common.d.ts` 的
    /// `CommonMethod` 没有它），所以拆表前 `@Extend(Text) function slide` 一条诊断都没有。
    #[test]
    fn an_extend_function_named_slide_reaches_the_console_as_10905360() {
        with_component_tables(|| {
            assert_wired(
                "ets/Extend.ets",
                "@Extend(Text)\nfunction slide(self: Text) {\n  self.slide(0, 0)\n}\n",
                "10905360",
            );
            // 这两行就是分界：声明侧不认 `slide`（`CommonMethod` 里没有它），JSON 侧的
            // `TRANSITION_COMMON_ATTRS` 认。拆表前判据读的是前者，所以这条永远为假。
            assert_eq!(super::component_accepts("Text", "slide"), Some(false));
            assert_eq!(super::style_accepts("Text", "slide"), Some(true));
        });
    }

    /// 反方向（拆表前是**红**的）：声明里有、JSON `attrs` 里没有的名字不能触发 `10905360`。
    /// `singleLine` 就在那 3487 对里 —— 参考侧 `checkComponentAttrs("Text", "singleLine")` 为假。
    #[test]
    fn an_extend_function_named_after_a_declaration_only_attribute_is_not_10905360() {
        use std::collections::{HashMap, HashSet};
        crate::build::stage::program::install_components_for_test(
            super::ComponentTables::from_parts(
                HashMap::from([(
                    "Text".to_string(),
                    HashSet::from(["singleLine".to_string()]),
                )]),
                HashSet::new(),
                HashMap::new(),
                HashMap::new(),
            ),
        );
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::from([("Text".to_string(), HashSet::from(["fontColor".to_string()]))]),
                HashSet::from(["Text".to_string()]),
                HashSet::new(),
                HashSet::new(),
            ),
        );
        // 分界的另一半：两个函数对同一个名字给出相反的答案，而拆表前判据读的是
        // `component_accepts` —— 所以这条用例在拆表前是红的。
        assert_eq!(
            super::component_accepts("Text", "singleLine"),
            Some(true),
            "声明侧认 singleLine（拆表前的 10905360 就是从这里来的）"
        );
        assert_eq!(super::style_accepts("Text", "singleLine"), Some(false));
        let found = wired_codes(
            "ets/Extend.ets",
            "@Extend(Text)\nfunction singleLine(self: Text) {\n  self.singleLine()\n}\n",
        );
        assert!(
            !found.contains(&"10905360"),
            "声明侧独有的 singleLine 不该触发 10905360：{found:?}"
        );
        crate::build::stage::program::install_components_for_test(
            super::ComponentTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashMap::new(),
                HashMap::new(),
            ),
        );
        crate::build::stage::program::install_builtin_style_tables_for_test(
            super::BuiltinStyleTables::from_parts(
                HashMap::new(),
                HashSet::new(),
                HashSet::new(),
                HashSet::new(),
            ),
        );
    }

    /// `10905365` —— `checkMonitorDecoratorsArg` @38822：`@SyncMonitor` 的实参不是常量子面量。
    #[test]
    fn a_variable_sync_monitor_argument_reaches_the_console_as_10905365() {
        assert_wired(
            "ets/Model.ets",
            "@ObservedV2\nclass Model {\n  @SyncMonitor(this.count) count: number = 0\n}\n",
            "10905365",
        );
    }

    /// `10905367` —— `checkWildCard` @38297 / @38775：`.*` 不在字符串末尾。
    #[test]
    fn a_misplaced_wildcard_reaches_the_console_as_10905367() {
        assert_wired(
            "ets/Model.ets",
            "@ObservedV2\nclass Model {\n  @SyncMonitor('a.*.b') x: number = 0\n}\n",
            "10905367",
        );
    }

    /// `10905404` —— `validateEntryAndPreviewCount` @10972：页面里超过十个 `@Preview`。
    /// 没有 `pos`，所以 `line`/`column` 都是 0（打印 `-:-`），这里只锁「打出来了」。
    #[test]
    fn eleven_previews_on_a_page_reach_the_console_as_10905404() {
        let mut source = String::new();
        for index in 0..11 {
            source.push_str(&format!("@Preview\nstruct Page{index} {{\n}}\n"));
        }
        assert_wired("ets/pages/Index.ets", &source, "10905404");
    }

    /// 第 15 条 `10905372` 标了 unwired：判据活着（真的产出一条），但不进汇总路。
    /// 依据见 [`super::UNWIRED_VALIDATE_RULES_CODES`] 的注释（金标里 0 命中 + `transformLog`
    /// 时序）。
    #[test]
    fn the_unwired_enable_wildcard_code_stays_out_of_the_console() {
        let source =
            "@ObservedV2\nclass Model {\n  @Monitor({enableWildcard: 1}) x: number = 0\n}\n";
        let judged = crate::build::stage::validate_rules::monitor_decorator_arguments(
            source,
            "ets/Model.ets",
        );
        assert!(
            judged.iter().any(|finding| finding.code == "10905372"),
            "判据本身应该产出 10905372"
        );
        let found = wired_codes("ets/Model.ets", source);
        assert!(
            !found.contains(&"10905372"),
            "10905372 标了 unwired 却从汇总路出来了：{found:?}"
        );
    }

    // -- ② P5 的两条 `10905xxx`（判据在 `arkts_linter.rs`，这里接线）---------------------------

    /// 一行不漏的 console 原文，用来锁码以外的锚与消息。
    fn printed_lines(file: &str, source: &str) -> Vec<String> {
        super::check_a_snippet(file, source)
            .into_iter()
            .map(|diagnostic| diagnostic.line())
            .collect()
    }

    /// `10905251` —— `validateEnvType` @62397：`@Env` 属性的类型不在
    /// `envAllowTypesAndArgs` 的 7 个名字（或其子类）里。锚是 `o.getStart()`，即 `@Env` 的 `@`
    /// （3:3）；消息是参考侧那句逐字的 `envAllowTypesAndArgs` 列表。
    ///
    /// 这条测的是**接线**：判据早就在 `arkts_linter.rs` 里活着，这里要的是它从
    /// `check_with_declarations` 那条汇总路（`validate_ui_syntax_rules`）打出来。
    #[test]
    fn the_p5_env_type_criterion_reaches_the_console_as_10905251() {
        let output = printed_lines(
            "ets/Model.ets",
            "@ComponentV2\nstruct V {\n  @Env('a.b') size: Scroller = new Scroller()\n  \
build() {\n  }\n}\n",
        );
        assert!(
            output
                .iter()
                .any(|line| line.starts_with("ERROR 10905251 ets/Model.ets:3:3 ")
                    && line.contains("can only decorate")
                    && line.ends_with("classes or their child classes.")),
            "{output:?}"
        );
    }

    /// `10905366` —— `validateSyncMonitorArgExist` @39222 的 ERROR 臂：路径某一段走进了基本类型。
    /// 锚是 `e.pos`，即实参的原始起点（`('count.size')` 的引号，4:16）——参考侧不跳过 trivia。
    ///
    /// 与 `10905365` / `10905367` / `10905372` 同源（`checkMonitorDecorators`），但那三条在
    /// `validate_rules.rs`，这条的判据在 `arkts_linter.rs`，由本文件的接线送出来。
    #[test]
    fn the_p5_sync_monitor_path_criterion_reaches_the_console_as_10905366() {
        let output = printed_lines(
            "ets/Model.ets",
            "@ComponentV2\nstruct V {\n  @Local count: number = 0\n  \
@SyncMonitor('count.size') onSize() {}\n}\n",
        );
        assert!(
            output.iter().any(
                |line| line.starts_with("ERROR 10905366 ets/Model.ets:4:16 ")
                    && line.ends_with(
                        "'@SyncMonitor' cannot observe non-existent variables or non-state \
variables, except in wildcard-based monitoring scenarios."
                    )
            ),
            "{output:?}"
        );
    }
}
