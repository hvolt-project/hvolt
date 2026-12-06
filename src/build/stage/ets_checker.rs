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

// Live in every build: the shared entry (`check_with_imports`) and its diagnostic plumbing
// name these four node types.
use oxc_ast::ast::{Argument, CallExpression, Expression, Program};
// The `oxc` reference arm (`check_with_oxc_arm` plus the rule helpers, all gated with
// `any(test, not(feature = "typed-checker"))`) is the only reader of everything below: the
// production typed build has no `oxc` walk, so these would be unused imports there.
#[cfg(any(test, not(feature = "typed-checker")))]
use oxc_allocator::Allocator;
#[cfg(any(test, not(feature = "typed-checker")))]
use oxc_ast::ast::{
    CatchClause, Class, ClassElement, Decorator, FormalParameter, Function, FunctionBody,
    ImportDeclaration, ImportDeclarationSpecifier, MethodDefinition, MethodDefinitionKind,
    ModuleExportName, NewExpression, ObjectExpression, ObjectProperty, ObjectPropertyKind,
    PropertyDefinition, PropertyKey, ReturnStatement, Statement, TSConditionalType,
    TSConstructSignatureDeclaration, TSConstructorType, TSEnumDeclaration, TSIndexSignature,
    TSMappedType, TSType, TSTypeAnnotation, TSTypeAssertion, TSTypeLiteral, TSTypeName,
    TSTypeQuery, TSTypeReference, ThisExpression, UnaryOperator, VariableDeclaration,
    VariableDeclarationKind, VariableDeclarator,
};
use oxc_ast_visit::Visit;
#[cfg(any(test, not(feature = "typed-checker")))]
use oxc_parser::Parser;
use oxc_span::GetSpan;
#[cfg(any(test, not(feature = "typed-checker")))]
use oxc_span::SourceType;

mod checker;
mod helpers;
mod rules;
#[cfg(feature = "syntax")]
mod typed_base;

use crate::build::compile::ets_source_map::LineIndex;
use crate::build::stage::trace;
use helpers::ast_walk::*;
use helpers::decl::*;
use helpers::line_text::*;
use helpers::messages::*;
use helpers::misc::*;
use helpers::state::*;
use rules::*;

#[cfg(test)]
pub(crate) use helpers::misc::check_with_declarations;

pub(crate) use helpers::misc::check_with_imports;

pub(crate) use helpers::state::{
    enabled, kit_member_module, set_builtin_style_tables, set_component_attributes,
    set_dialog_options, set_extend_styles, set_external_components, set_global_declarations,
    set_kit_members, set_primitive_members, set_resource_names, set_system_module_symbols,
    set_system_module_values, set_system_modules, took_file_level_linter,
};

// The items below moved to child modules; re-exported so every path that named them
// through `ets_checker` still resolves (`rules/`, `helpers/`, `program.rs`).
pub(crate) use checker::diagnostics::{BuiltinStyleTables, CheckCtx, ComponentTables, Diagnostic};
pub(in crate::build::stage::ets_checker) use checker::inference::DeclaredShapes;
// `TypeShape` is named only by the `oxc` reference arm's judges (`expression_rules.rs` and the
// gated `inference` methods); `DeclaredShapes` above keeps the type for its own fields.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) use checker::inference::TypeShape;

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

thread_local! {
    /// Published by the build from the installed SDK (`ets_assemble::read_component_attributes`).
    static COMPONENT_ATTRIBUTES: std::cell::RefCell<Option<ComponentTables>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// Published by `ProgramModel::install` from the installed SDK
    /// (`ets_assemble::read_component_attributes`), beside `COMPONENT_ATTRIBUTES` and never
    /// merged with it: one table, one rule side (ADR §6.4).
    static BUILTIN_STYLE_TABLES: std::cell::RefCell<Option<BuiltinStyleTables>> =
        const { std::cell::RefCell::new(None) };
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

/// The **`oxc` reference arm** of the checker: what the default build runs, and what
/// `--features syntax` keeps as the comparison arm of C14's gate. Unchanged from the default
/// build's body; the syntax arm is `checker::entry_typed::check`.
///
/// CMIG-3 (2026-12-06, task-263): reference arm only -- compiled for tests and for the
/// `typed-checker`-off build. The default production build reads
/// `checker::entry_typed::check` and never this function.
#[cfg(any(test, not(feature = "typed-checker")))]
#[cfg_attr(feature = "syntax", allow(dead_code))]
fn check_with_oxc_arm(
    file: &str,
    source: &str,
    model: &crate::build::stage::program::FileModel<'_>,
) -> Vec<Diagnostic> {
    if is_third_party_path(file) {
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
    report_parse_errors(file, &parsed, &view, source);
    if !parsed.errors.is_empty() {
        return text_only_diagnostics(file, source);
    }
    // C9's two constructions reach the same `Checker::from_tables`; this arm is the `oxc` base.
    let mut checker = new_checker(file, source, model, &parsed.program);
    // Under `--features syntax` `visit_program` dispatches through C10's typed runner, which needs
    // the masked view to skip what the view blanked. `new_checker` passes an empty view (it has
    // none); hand it the one this arm parsed, so the reference arm differs from the typed arm
    // only in the helpers and tables C14 owns.
    #[cfg(feature = "syntax")]
    {
        checker.view = &view;
    }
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
        let masked = prepare_ui_style_tables(&mut checker, source, &known, &mut unknown_extends);
        check_component_parameter_rules(&mut checker, source, &parsed.program, &masked);
        check_initialiser_rules(&mut checker, source, &parsed.program);
        check_ui_body_text_rules(&mut checker, source, &ui, &ui_program, &masked);
        check_computed_rules(&mut checker, &parsed.program);
        check_ui_log_message_rules(
            &mut checker,
            source,
            &parsed.program,
            &ui,
            &ui_program,
            &facts,
        );
        check_source_text_rules(&mut checker, file, source, &parsed.program, model);
    }
    checker.visit_program(&parsed.program);
    checker.scan_call_sites();
    // 写在 `build()` 体里的 `Counter.bump()` 落在 ArkUI 语法上，带方法体的解析会失败，
    // 退回的视图没有方法体，AST 走不到这次调用；类名集仍来自那次解析，规则改走词法。
    if checker.lints {
        run_build_body_calls(&mut checker, source);
    }
    // `validate_ui_syntax`, file level: a page must carry exactly one `@Entry`. Two rules are
    // reported together when there are two, both against the file rather than a position
    // (`fixtures/ui-entry-count`). Only pages are judged — the message itself says "a page
    // configured in main_pages.json or build-profile.json5".
    if checker.lints {
        check_declared_names(&mut checker, source, &parsed.program);
    }
    if checker.lints && file.contains("/pages/") {
        let Some(entries) = run_page_entry_rules(&mut checker, source, &parsed.program) else {
            return checker.out;
        };
        run_page_struct_member_rules(&mut checker, source, &parsed.program, &ui, &ui_program);
        run_page_external_component_rules(&mut checker, source, &parsed.program);
        run_page_ui_node_rules(&mut checker, source, &parsed.program, &ui, &ui_program);
        check_page_rules(&mut checker, source);
        run_page_text_rules(&mut checker, source, &parsed.program);
        run_page_builder_and_extend_rules(
            &mut checker,
            source,
            &ui,
            &ui_program,
            known,
            &unknown_extends,
        );
        run_page_static_and_instance_rules(&mut checker, source, &parsed.program);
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
    finish_diagnostics(checker, source, &view, model, false)
}

/// The main entry: the default build runs the `oxc` reference arm; `--features syntax` runs the
/// typed arm (C14). The two produce the same diagnostics on the corpus — the difference is
/// measured by `checker::entry_typed`'s gate, not asserted here.
#[cfg(feature = "typed-checker")]
fn check_with_declarations_tree(
    file: &str,
    source: &str,
    model: &crate::build::stage::program::FileModel<'_>,
) -> Vec<Diagnostic> {
    checker::entry_typed::check(file, source, model)
}

#[cfg(not(feature = "typed-checker"))]
fn check_with_declarations_tree(
    file: &str,
    source: &str,
    model: &crate::build::stage::program::FileModel<'_>,
) -> Vec<Diagnostic> {
    check_with_oxc_arm(file, source, model)
}

/// Third-party packages are not the project's source: the reference checks the project's own
/// modules and leaves `oh_modules` alone. Judging them reported 178 `arkts-no-props-by-index`
/// and 100 type errors inside a vendored SDK, none of which a build should fail on.
fn is_third_party_path(file: &str) -> bool {
    file.contains("oh_modules") || file.contains("node_modules")
}

/// `HVOLT_TYPE_CHECK_DEBUG` 打开的解析诊断：两份视图的长度、头三条解析错误。
/// 只打日志、不参与判定，所以与主函数分开后判据仍是同一个 `trace::Switch::TypeCheckDebug`。
#[cfg(any(test, not(feature = "typed-checker")))]
fn report_parse_errors(
    file: &str,
    parsed: &oxc_parser::ParserReturn<'_>,
    view: &str,
    source: &str,
) {
    if trace::Switch::TypeCheckDebug.on() {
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
}

/// 解析失败时的纯文本入口：树是半解析的，树规则跳过，只判文本能判的那些。
/// 三条入口的先后与拆分前一致（`early_diagnostics` → `class_object_diagnostics` →
/// `sendable_type_alias_diagnostics`），最后一条放在外面是既有判据（见原注释）。
fn text_only_diagnostics(file: &str, source: &str) -> Vec<Diagnostic> {
    // ArkTS spelling this parser does not accept: the tree is half parsed, so the
    // tree-driven rules are skipped. The ones that are pure text are still judged, because
    // the reference reports them on the same file (`@Entry` on a function makes the parser
    // choke while `10905337` is still printed — `fixtures/arkts-entry-on-function`).
    let mut out = early_diagnostics(file, source);
    out.extend(class_object_diagnostics(file, source));
    // `@Sendable export type …` 这种写法 oxc 解析不了（`Decorators are not valid here.`），
    // 整份文件落到这条纯文本入口；10605175 的判据要在这里走一遍
    // （实测 `probes/probe-sendable-typealias-tuple`）。放在入口之外：让它不参与
    // `early_diagnostics` 的 `FILE_LEVEL_LINTER`，否则 FAQ 行会与 `fail_on_types`
    // 各打一条（金标只有一条）。
    out.extend(sendable_type_alias_diagnostics(file, source));
    // 提取前这是 `if !parsed.errors.is_empty() { … return out; }` 的块尾，`return` 是必需的；
    // 提成函数后它落在函数尾部，clippy 判 `needless_return`。改成尾表达式 `out`，语义相同。
    out
}

/// 一次解析的全部派生表：`Checker` 的每个字段都由 `program` / `source` / `model` 一次算出，
/// 主函数只留编排。构造顺序与拆分前逐字一致。
///
/// 程序派生的表由 [`DerivedTables::from_program`] 一次算出（C9 把这段搬进
/// `checker/derived_tables.rs`，调用顺序不变）；`--features syntax` 的入口
/// [`new_checker_from_tree`] 用 typed 底座算同一组表。
#[cfg(any(test, not(feature = "typed-checker")))]
fn new_checker<'a>(
    file: &str,
    source: &'a str,
    model: &crate::build::stage::program::FileModel<'_>,
    parsed_program: &Program<'_>,
) -> Checker<'a> {
    checker_from_tables(
        file,
        source,
        model,
        checker::derived_tables::DerivedTables::from_program(parsed_program, source),
        "",
    )
}

/// syntax 臂的入口：表全部来自 typed 树（C11 起不再吃 `&parsed.program`）。树拿不到
/// （解析失败或恢复区非空）时返回 `None`，调用方退回 [`new_checker`] ——「树没答」不等于
/// 「没有违规」，与 [`typed_base`] 同一条口径。
#[cfg(feature = "syntax")]
fn new_checker_from_tree<'a>(
    file: &str,
    source: &'a str,
    model: &crate::build::stage::program::FileModel<'_>,
    view: &'a str,
) -> Option<Checker<'a>> {
    let tables = checker::derived_tables::DerivedTables::from_tree_with_view(source, view)?;
    Some(checker_from_tables(file, source, model, tables, view))
}

/// One construction for both bases.
fn checker_from_tables<'a>(
    file: &str,
    source: &'a str,
    model: &crate::build::stage::program::FileModel<'_>,
    tables: checker::derived_tables::DerivedTables,
    view: &'a str,
) -> Checker<'a> {
    Checker {
        style_names: std::collections::HashSet::new(),
        file: file.to_string(),
        source,
        view,
        legacy_walk: false,
        line_index: LineIndex::new(source),
        out: Vec::new(),
        #[cfg(any(test, not(feature = "typed-checker")))]
        data_fields: Vec::new(),
        every_data_field: Vec::new(),
        lints: file.ends_with(".ets"),
        unannotated_fns: tables.unannotated_fns,
        instances: tables.instances,
        extended_classes: tables.extended_classes,
        fn_returns: tables.fn_returns,
        generic_arity: tables.generic_arity,
        generic_mismatch: false,
        linter_hit: false,
        class_member_types: tables.class_member_types,
        class_names: tables.class_names,
        arity: tables.arity,
        primitives: std::collections::HashMap::new(),
        inferred_numbers: std::collections::HashSet::new(),
        union_types: std::collections::HashMap::new(),
        member_types: tables.member_types,
        optional_members: tables.optional_members,
        argument_types: tables.argument_types,
        parameter_types: tables.parameter_types,
        array_elements: tables.array_elements,
        enums: tables.enums,
        any_locals: tables.any_locals,
        merged_types: tables.merged_types,
        index_signatures: index_signature_types(source),
        method_parameter_types: tables.method_parameter_types,
        #[cfg(any(test, not(feature = "typed-checker")))]
        return_type: None,
        #[cfg(any(test, not(feature = "typed-checker")))]
        return_spelling: None,
        members: tables.members,
        statics: tables.statics,
        entries: tables.entries,
        structs: tables.structs,
        v2_classes: tables.v2_classes,
        observed_v2_classes: tables.observed_v2_classes,
        #[cfg(any(test, not(feature = "typed-checker")))]
        current_class: None,
        class_locals: std::collections::HashMap::new(),
        assignment_targets: std::collections::HashSet::new(),
        #[cfg(any(test, not(feature = "typed-checker")))]
        arrow_depth: 0,
        #[cfg(any(test, not(feature = "typed-checker")))]
        method_depth: 0,
        #[cfg(any(test, not(feature = "typed-checker")))]
        module_functions: tables.module_functions,
        default_system_imports: std::collections::HashMap::new(),
        shadowed_imports: parameter_names(source),
        shapes: tables.shapes,
        private_members: tables.private_members,
        protected_members: tables.protected_members,
        standalone_this_lines: std::collections::HashSet::new(),
        declarations: model.returns().to_vec(),
        #[cfg(any(test, not(feature = "typed-checker")))]
        ui_view: std::cell::OnceCell::new(),
    }
}

/// `validate_ui_syntax` 的 `@Styles` / `@Extend` / `@AnimatableExtend` 登记：三条规则共用同一份
/// `masked`，返回它是因为后面的 `$name` 规则要读 `masked.source`；`@Extend` 的目标不在组件表
/// 里时记进 `unknown_extends`，留给页面段的 `WARN`。
fn prepare_ui_style_tables(
    checker: &mut Checker<'_>,
    source: &str,
    known: &std::collections::HashSet<String>,
    unknown_extends: &mut Vec<String>,
) -> crate::build::stage::process_ui_syntax::Masked {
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
    let styles = &masked.styles;
    for style in styles {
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
    masked
}

/// `@BuilderParam` 的初始化来源、`struct` 的继承、`@LocalBuilder` 的位置、自由函数装饰器、
/// 观测型继承、资源串格式、`@Component` 构造里被禁止 / 必须的初始化。判据与拆分前逐字相同，
/// 只把整段搬进这里。
#[cfg(any(test, not(feature = "typed-checker")))]
fn check_component_parameter_rules(
    checker: &mut Checker<'_>,
    source: &str,
    parsed_program: &Program<'_>,
    masked: &crate::build::stage::process_ui_syntax::Masked,
) {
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
    for (at, _) in struct_heritage_violations(parsed_program, source) {
        checker.push(
            "ERROR",
            "10905212",
            at,
            "Structs are not allowed to inherit from classes or implement interfaces.".to_string(),
        );
    }
    // `@LocalBuilder` 不能标在 static 方法上（10905104，实测 `fixtures/static-localbuilder`
    // 4:3，锚点在装饰器的 `@`）。
    for at in static_local_builder_violations(parsed_program, source) {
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
    for (at, code, message) in observed_heritage_violations(parsed_program) {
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
}

/// 初始化式与状态装饰器：`forbidden_initialization` / `required_not_initialized`、
/// `@Observed` / `@Track` 的 v1/v2 判定与 `track_trace`。
#[cfg(any(test, not(feature = "typed-checker")))]
fn check_initialiser_rules(checker: &mut Checker<'_>, source: &str, parsed_program: &Program<'_>) {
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
    for (at, message) in v1_property_of_v2_violations(parsed_program) {
        checker.push("ERROR", "10905348", at, message);
    }
    for (at, message) in v2_decorator_on_method_violations(parsed_program) {
        checker.push("ERROR", "10905346", at, message);
    }
    for (at, code, message) in track_trace_violations(parsed_program, source) {
        checker.push("ERROR", code, at, message);
    }
}

/// 只在 `UiView` 树上看得到的两条：子组件个数（`10905244/245/246`）与 `$name` 引用
/// （`10505001` + `10905314`）。视图造不出时不产诊断（文本版已拆除，2026-11-29）。
#[cfg(any(test, not(feature = "typed-checker")))]
fn check_ui_body_text_rules(
    checker: &mut Checker<'_>,
    source: &str,
    ui: &Option<UiView>,
    ui_program: &Option<Program<'_>>,
    masked: &crate::build::stage::process_ui_syntax::Masked,
) {
    // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
    let child_counts = match (ui, ui_program) {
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
}

/// `@Computed`：字段装饰器的三条码与「不能定义 setter」一条。
#[cfg(any(test, not(feature = "typed-checker")))]
fn check_computed_rules(checker: &mut Checker<'_>, parsed_program: &Program<'_>) {
    for at in computed_on_field_violations(parsed_program) {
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
    for at in computed_setter_violations(parsed_program) {
        checker.push(
            "ERROR",
            "10905130",
            at,
            "A property decorated by '@Computed' cannot define a set method.".to_string(),
        );
    }
}

/// `log_message_collection.js` 的 7 个校验器（10 个诊断点）：嵌套组件、two-bind、`$` 事件、
/// Repeat 模板、静态属性赋值。全部读 `UiView` 树与 `struct_facts`；视图造不出时不产诊断。
#[cfg(any(test, not(feature = "typed-checker")))]
fn check_ui_log_message_rules(
    checker: &mut Checker<'_>,
    source: &str,
    parsed_program: &Program<'_>,
    ui: &Option<UiView>,
    ui_program: &Option<Program<'_>>,
    facts: &std::collections::HashMap<String, StructFacts>,
) {
    // ---- `log_message_collection.js` 的 7 个校验器（10 个诊断点）----
    // `checkNestedComponents`（@2106..3165）：10905244/245/246 + 一条无码 WARN。
    // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
    let nested_components = match (ui, ui_program) {
        (Some(view), Some(program)) => nested_component_violations(program, view, facts),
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
    let two_way = match (ui, ui_program) {
        (Some(view), Some(program)) => two_way_computed_violations(program, view, facts),
        _ => Vec::new(),
    };
    for at in two_way {
        checker.push(
            "ERROR",
            "10905129",
            at,
            "A property decorated by '@Computed' cannot be used with two-bind syntax.".to_string(),
        );
    }
    // `checkIfNeedDollarEvent`（@1496..1908）：10905358。
    // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
    let dollar_events = match (ui, ui_program) {
        (Some(view), Some(program)) => dollar_event_violations(program, view, facts),
        _ => Vec::new(),
    };
    for (at, message) in dollar_events {
        checker.push("ERROR", "10905358", at, message);
    }
    // `checkIfReuseV2InRepeatTemplate`（@3165..3412）：10905247。
    // 文本版已拆除（2026-11-29）：视图造不出时这条规则不产诊断，只走 AST。
    let repeat_templates = match (ui, ui_program) {
        (Some(view), Some(program)) => repeat_template_reusable_v2_violations(program, view, facts),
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
    let static_properties = match (ui, ui_program) {
        (Some(view), Some(program)) => {
            static_property_violations(program, view, &plain_static_members(parsed_program, source))
        }
        _ => Vec::new(),
    };
    for (at, message) in static_properties {
        checker.push("WARN", "-", at, message);
    }
}

/// 纯文本 / 单树能判的其余规则：Kit 命名空间导入、`@Concurrent` 位置、声明上的装饰器、
/// `@Extend` 作用域与参数个数、成员多装饰器、匿名 `struct`、以及匿名 struct + 页面文件的
/// `10905402`（`model.is_page` 是后半边，缺一不可）。
#[cfg(any(test, not(feature = "typed-checker")))]
fn check_source_text_rules(
    checker: &mut Checker<'_>,
    file: &str,
    source: &str,
    parsed_program: &Program<'_>,
    model: &crate::build::stage::program::FileModel<'_>,
) {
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
    for (at, code, message) in declaration_decorator_violations(parsed_program, source) {
        checker.push("ERROR", code, at, message);
    }
    // `10905113` 是纯文本判据（理由见 `extend_scope_violations`）：与上面那三条不同，
    // 它判的正是「解析不了」的那半边。
    for (at, code, message) in extend_scope_violations(&mask_literals(source)) {
        checker.push("ERROR", code, at, message);
    }
    // 文本版已拆除（2026-11-29，用户批准）：这条规则的兜底原本挂在解析失败路径
    // （`early_diagnostics`），不是 `match (&ui, &ui_program)` 的 `_` 臂，所以上面的
    // 注释形态与它不同。解析失败的文件从此不判这条规则；受影响码：10905302 / 10905305 /
    // 10905310 / 10905312 / 10905325 / 10905326 / 10905327 / 10905328 / 10605008 / 10605999。
    for (at, severity, code, message) in member_multi_decorator_violations(parsed_program, source) {
        checker.push(severity, code, at, message);
    }
    for (at, code, message) in anonymous_struct_violations(parsed_program, source) {
        checker.push("ERROR", code, at, message);
    }
    // #34 的两半，缺一不可：本文件里有匿名 `struct { … }`（`anonymous_struct_of`，立面
    // 在树、兜底在文本），**并且**该文件是模块 `main_pages.json` 配的页面
    // （`FileModel::is_page`，配置来自 hvolt.toml 的 `[module] routes`，等价于生成的
    // `main_pages.json`）。缺后半边时，任何带匿名 struct 的文件都会报 —— 消息自己说的是
    // 「a page configured in main_pages.json」，而「文件在 `pages/` 目录下」不是配置。
    if anonymous_struct_of(source) && model.is_page(file) {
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

/// `build()` 体里的 `Counter.bump()`：体被抹空，AST 走不到，按 `build_body_range` 的词法扫描判
/// `class` 当对象用那一组。
fn run_build_body_calls(checker: &mut Checker<'_>, source: &str) {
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

/// 与 SDK 全局声明同名的 `class`（`10505001`）与与 ArkUI 组件同名的类型（`10605004`）。
#[cfg(any(test, not(feature = "typed-checker")))]
fn check_declared_names(checker: &mut Checker<'_>, source: &str, parsed_program: &Program<'_>) {
    // `Cannot redeclare block-scoped variable 'Counter'.`: a class or interface may not take a
    // name the SDK declares globally (measured 1:7 of `fixtures/type-redeclare`, at the name).
    for (offset, name, is_class) in declared_type_names(parsed_program, source) {
        if trace::Switch::GlobalDebug.on() {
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
    for offset in component_name_collisions(parsed_program, &known) {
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

/// 页面文件的 `@Entry` 闸：`@Entry` 落在 `class` 上、页面里既无组件也无 `@Entry` 这两条各自
/// 单独收尾并**早退**（返回 `None`，主函数直接返回 `checker.out`）；`entries > 1` 只报不早退。
/// `Some(entries)` 把页面块后半段还要用的计数带出去。
#[cfg(any(test, not(feature = "typed-checker")))]
fn run_page_entry_rules(
    checker: &mut Checker<'_>,
    source: &str,
    parsed_program: &Program<'_>,
) -> Option<usize> {
    let (entries, components) = structure_counts(parsed_program);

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
            (line.trim_start() == "@Entry").then(|| (offset, line.len() - line.trim_start().len()))
        });
        if let Some((this_line, indent)) = entry_at {
            checker.push(
                "ERROR",
                "10905337",
                this_line + indent + 1,
                "The '@Entry' decorator can only be used with 'struct'.".to_string(),
            );
        }
        return None;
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
        return None;
    }
    if entries > 1 {
        checker.push_file_level(
            "ERROR",
            "10905231",
            "A page can't contain more than one '@Entry' decorator.".to_string(),
        );
    }
    Some(entries)
}

/// 页面段：`this.<member>`（`@Styles` 名字并入成员表）、子组件实参、字段赋值、`@Builder`
/// 参数个数。
#[cfg(any(test, not(feature = "typed-checker")))]
fn run_page_struct_member_rules(
    checker: &mut Checker<'_>,
    source: &str,
    parsed_program: &Program<'_>,
    ui: &Option<UiView>,
    ui_program: &Option<Program<'_>>,
) {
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
        struct_heritage_violations(parsed_program, source)
            .into_iter()
            .map(|(_, name)| name)
            .collect();
    for (offset, message) in struct_member_violations(&masked, &members_with_styles, &inherited) {
        checker.push("ERROR", "10505001", offset, message);
    }
    // A child instantiation that hands a literal of the wrong type to a declared member
    // (measured 17:19 of `fixtures/ui-component-argument`).
    let struct_fields = struct_field_types(parsed_program, source);
    for (offset, message) in component_argument_violations(source, &struct_fields) {
        checker.push("ERROR", "10505001", offset, message);
    }
    for (offset, message) in field_assignment_violations(source, &struct_fields) {
        checker.push("ERROR", "10505001", offset, message);
    }
    // A `@Builder` method's declared parameter count, and the calls that disagree with it.
    let builders = builder_arities(source);
    // 文本版已拆除（2026-11-30）：视图造不出时这条规则不产诊断，只走 AST。
    let builder_arity = match (ui, ui_program) {
        (Some(view), Some(program)) => builder_arity_violations(program, view, &builders),
        _ => Vec::new(),
    };
    for (offset, message) in builder_arity {
        checker.push("ERROR", "10505001", offset, message);
    }
}

/// ArkUI 元数据之外的 SDK 组件（`hms/ets/api`）：按导入名找到组件构造，逐字面量键判成员。
#[cfg(any(test, not(feature = "typed-checker")))]
fn run_page_external_component_rules(
    checker: &mut Checker<'_>,
    source: &str,
    parsed_program: &Program<'_>,
) {
    // An SDK component declared outside the ArkUI metadata (`hms/ets/api`): its parameter
    // literal is checked against the members the declaration lists, and the message spells the
    // whole expected type the way the reference does (8:22 of `fixtures/hms-component-params`).
    let imported_names: Vec<(String, String)> = parsed_program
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
}

/// 页面段的 UI 节点规则：展开实参、`@ObjectLink` 收到普通字段、`CustomDialogController` 选项对象、
/// `@Sendable` typeAlias 右值。
#[cfg(any(test, not(feature = "typed-checker")))]
fn run_page_ui_node_rules(
    checker: &mut Checker<'_>,
    source: &str,
    parsed_program: &Program<'_>,
    ui: &Option<UiView>,
    ui_program: &Option<Program<'_>>,
) {
    // 只有剩余参数的函数接受展开实参；其余调用报在 `...` 上。
    let rest_functions = functions_with_rest(parsed_program);
    // 文本版已拆除（2026-11-30）：视图造不出时这条规则不产诊断，只走 AST。
    let calls_with_spread = match (ui, ui_program) {
        (Some(view), Some(program)) => spread_argument_violations(program, view, &rest_functions),
        _ => Vec::new(),
    };
    for (offset, message) in calls_with_spread {
        checker.push("ERROR", "10505001", offset, message);
    }
    // `@ObjectLink` 收到普通字段。
    let (link_fields, regular_fields) = struct_link_and_regular_fields(parsed_program);
    let struct_names_all: std::collections::HashSet<String> =
        checker.structs.iter().cloned().collect();
    let owner = enclosing_declaration(source, source.len().saturating_sub(1));
    // 文本版已拆除（2026-11-30）：视图造不出时这条规则不产诊断，只走 AST。
    let link_violations = match (ui, ui_program) {
        (Some(view), Some(program)) => object_link_violations(
            program,
            view,
            &struct_names_all,
            &link_fields,
            &regular_fields,
            owner.as_deref(),
        ),
        _ => Vec::new(),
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
    // `CustomDialogController` 的选项对象里出现未知名。两棵树合起来判：`parsed_program`
    // 覆盖字段初始化式与非 `build()` 的方法体，`build()` 体只有 [`UiView`] 里还留着
    // （参考侧的 visitor 是全树递归，体内部一样走到）。`UiView` 也带整份文件，所以同一个
    // 节点可能在两份视图里各出一次 —— 按 `(锚点, 消息)` 去重，别按行号（同一行可以有多个键）。
    #[cfg(not(feature = "typed-checker"))]
    {
        let mut dialog_options = dialog_option_violations(parsed_program, source, None);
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
}

/// 页面段的规则表派发（[`RULES`]）：先跑完所有规则再统一 `push`，因为有一条要读 `ctx.out`。
fn check_page_rules(checker: &mut Checker<'_>, source: &str) {
    // Rules that read the source text and the declaration tree. The anchor each one reports
    // is a byte offset; `Checker::push` turns it into line and column.
    {
        let ctx = CheckCtx {
            source,
            fn_returns: &checker.fn_returns,
            class_names: &checker.class_names,
            instances: &checker.instances,
            private_members: &checker.private_members,
            protected_members: &checker.protected_members,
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
}

/// 页面段的纯文本 / 单树规则：`export =`、方法重新赋值、字段成员读、重复转发导出、实参个数、
/// 对象字面量必填字段、泛型实参、`as any/unknown`、系统模块成员、`struct` 里无 `build`、
/// `$r`/`$rawfile` 资源、声明合并、索引签名。
#[cfg(any(test, not(feature = "typed-checker")))]
fn run_page_text_rules(checker: &mut Checker<'_>, source: &str, parsed_program: &Program<'_>) {
    // `export = X`。
    for (offset, code, message) in export_assignment_violations(parsed_program) {
        checker.push("ERROR", code, offset, message.to_string());
    }
    // 给对象的方法重新赋值。
    let methods_for_text = class_method_names(parsed_program);
    let locals_for_text = checker.class_locals.clone();
    for (offset, message) in text_method_reassignments(source, &methods_for_text, &locals_for_text)
    {
        checker.push("ERROR", "10605052", offset, message);
    }
    // `build()` 体里读字段类型上不存在的成员。
    let field_types_for_text = struct_object_field_types(parsed_program, source);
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
    for (name, at) in declaration_merges(parsed_program) {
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
    let mut signature_offsets: Vec<usize> = signature_table.values().map(|(at, _)| *at).collect();
    signature_offsets.sort_unstable();
    for at in signature_offsets {
        checker.push(
            "ERROR",
            "10605017",
            at,
            "Indexed signatures are not supported (arkts-no-indexed-signatures)".to_string(),
        );
    }
    for (offset, message) in index_signature_literal_violations(source, &record_alias_types(source))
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
}

/// 页面段的 `@Builder` 参数类型、`Text(数字)` 实参拒绝、`@Extend` 目标与重复 `@Extend`。
/// `known` 按值传入：原函数在这里把组件表消费掉（`into_iter`），之后不再使用。
fn run_page_builder_and_extend_rules(
    checker: &mut Checker<'_>,
    source: &str,
    ui: &Option<UiView>,
    ui_program: &Option<Program<'_>>,
    known: std::collections::HashSet<String>,
    unknown_extends: &[String],
) {
    // A `@Builder` method's declared parameter types, likewise.
    // 文本版已拆除（2026-11-30）：视图造不出时这条规则不产诊断，只走 AST。
    let builder_types = match (ui, ui_program) {
        (Some(view), Some(program)) => {
            builder_type_violations(program, view, &builder_param_spellings(source))
        }
        _ => Vec::new(),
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
    for (offset, message) in unknown_extend_call_violations(source, unknown_extends, &components) {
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
}

/// 页面段的静态成员 / 实例成员误用（`L4631` / `L4664`）与缺组件装饰器的 `struct`。
#[cfg(any(test, not(feature = "typed-checker")))]
fn run_page_static_and_instance_rules(
    checker: &mut Checker<'_>,
    source: &str,
    parsed_program: &Program<'_>,
) {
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
    for (offset, name, entry) in undecorated_structs(parsed_program, source) {
        let message = format!(
            "Decorator '@Component', '@ComponentV2', or '@CustomDialog' is missing for struct '{name}'."
        );
        if entry {
            checker.push("WARN", "-", offset, message);
        } else {
            checker.push("ERROR", "10905233", offset, message);
        }
    }
}

/// 文件末尾的汇总路：排序 → [`ETS_RULES`] → `arkts_linter` → `process_ui_syntax` 的 diagnostics →
/// FAQ 标记 → 两轮 `(line, column, code, message)` 去重。顺序与去重位置都是输出的一部分，
/// 与拆分前逐字相同。
fn finish_diagnostics(
    mut checker: Checker<'_>,
    source: &str,
    view: &str,
    model: &crate::build::stage::program::FileModel<'_>,
    typed_linter: bool,
) -> Vec<Diagnostic> {
    checker
        .out
        .sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));

    // The rules the reference reports on every `.ets` file, page or not: their blocks sat in this
    // `if checker.lints` block rather than in the `"/pages/"` one above, so they are dispatched
    // here rather than with [`RULES`] (see [`ETS_RULES`]).
    {
        let ctx = CheckCtx {
            source,
            fn_returns: &checker.fn_returns,
            class_names: &checker.class_names,
            instances: &checker.instances,
            private_members: &checker.private_members,
            protected_members: &checker.protected_members,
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
        let found = linter_diagnostics(&checker.file, view, model, typed_linter);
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
    // Read only by the `oxc` reference arm's UI rules (`parse_ui(...)` call sites, all gated
    // with `any(test, not(feature = "typed-checker"))`); the typed production build never reads
    // the view text. X5 leaves with the reference arm.
    #[cfg_attr(all(feature = "typed-checker", not(test)), allow(dead_code))]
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
    /// The masked text this checker was built for (`parser_view` / `parser_view_without_bodies`).
    /// The typed runner reads it to offset-mask decorator text; until C11 replaces the mask it is
    /// the only place the view is needed after construction.
    // The only reads are the typed `Visit` fallback in `checker/dispatch.rs`
    // (`cfg(all(feature = "typed-checker", test))`); the production typed build and the
    // `typed-checker`-off build both leave this field unread (X4-READINESS §5.2 H). Both
    // fields leave with that fallback in X5.
    #[allow(dead_code)]
    view: &'a str,
    /// `--features syntax` only: the typed runner could not answer for this source, so the `oxc`
    /// visitor forwards are walking it instead (see `checker/dispatch.rs`).
    #[allow(dead_code)]
    legacy_walk: bool,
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
    #[cfg(any(test, not(feature = "typed-checker")))]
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
    #[cfg(any(test, not(feature = "typed-checker")))]
    return_type: Option<String>,
    /// The primitive a function's declared return type spells, when it is one.
    #[cfg(any(test, not(feature = "typed-checker")))]
    return_spelling: Option<String>,
    /// Members of each class this file declares.
    members: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// Static members of each class this file declares: `class -> {name}`.
    statics: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// 每个类声明为 `private` 的成员名：`PrivateMemberAccess` 读它（C9 从
    /// `rules/heritage.rs` 的私有 `private_members(ctx.program)` 搬进派生表）。
    private_members: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// 每个类声明为 `protected` 的成员名：`ProtectedMemberAccess` 读它。
    protected_members: std::collections::HashMap<String, std::collections::HashSet<String>>,
    entries: std::collections::HashSet<String>,
    structs: std::collections::HashSet<String>,
    v2_classes: std::collections::HashSet<String>,
    observed_v2_classes: std::collections::HashSet<String>,
    /// Which class the walk is inside, for `this.<static>`.
    #[cfg(any(test, not(feature = "typed-checker")))]
    current_class: Option<String>,
    /// Locals and parameters annotated with a class of this file: `name -> class name`.
    class_locals: std::collections::HashMap<String, String>,
    /// 赋值左值上的成员名偏移：`options.newFileNames = [...]` 是写成员，不是读成员，
    /// 参考侧不按「类型没有该成员」报（`fixtures/configuration-page` 的 1282:13）。
    assignment_targets: std::collections::HashSet<usize>,
    /// How many arrow functions enclose the node being visited. A callback's parameter is typed by
    /// the call it is passed to, so an unannotated one there is not `any` (the reference stays
    /// silent for the `(err) => …` callbacks of `ets/EntryAbility.ets`).
    #[cfg(any(test, not(feature = "typed-checker")))]
    arrow_depth: usize,
    /// How many class methods enclose the node being visited. `this` is legal inside a method and
    /// rejected inside a stand-alone function (`arkts-no-standalone-this`).
    #[cfg(any(test, not(feature = "typed-checker")))]
    method_depth: usize,
    /// Offsets of the `function` declarations whose parent is a `SourceFile`/`ModuleBlock`, i.e.
    /// the ones that are *not* local functions. See [`module_scope_function_declarations`].
    #[cfg(any(test, not(feature = "typed-checker")))]
    module_functions: std::collections::HashSet<usize>,
    /// What each declaration says a value's type is. `arkts-no-props-by-index` reads a receiver's
    /// shape from here, because hvolt has no type checker to ask. See [`DeclaredShapes`].
    shapes: DeclaredShapes,
    /// UI 体的可解析视图（[`UiView`]）。`build()` 体在 [`parser_view`] 里是空的，
    /// 组件调用与属性链只有这里拿得到。第一次问的时候才算：多数文件没有 UI 体。
    #[cfg(any(test, not(feature = "typed-checker")))]
    ui_view: std::cell::OnceCell<Option<UiView>>,
}

impl Checker<'_> {
    /// 本文件的 [`UiView`]，只算一次。`None` 表示这份文件退回文本扫描。
    #[cfg(any(test, not(feature = "typed-checker")))]
    fn ui_syntax_view(&self) -> Option<&UiView> {
        self.ui_view.get_or_init(|| ui_view(self.source)).as_ref()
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
#[cfg(any(test, not(feature = "typed-checker")))]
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
#[cfg(any(test, not(feature = "typed-checker")))]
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

thread_local! {
    /// 最近一次检查是否命中过整文件级 linter 规则（`10905231` / `10905402`）。
    static FILE_LEVEL_LINTER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 六条 early 规则的读数（顺序就是诊断顺序）。
///
/// 底座只有一份：typed AST（[`typed_base`]）。2026-12-06 的 X4 全量版把 `text/*.rs` 的
/// 文本扫描与 `EarlyRules::text` 一起退役 —— 在此之前，两份底座在整份 `.ets` 语料与 6 个
/// hard-blocked fixture 上已被 `typed_base_gate` 的对拍门禁逐条钉成同一组
/// `(码, 锚点, 消息)`，所以删掉文本那一份不改变任何一条诊断。
///
/// `build` 带非 `void` 返回类型（10905210）的文本判据更早已于 2026-12-01 退役
/// （stage-retire 批），它的字段一直只是树判据的出口。
struct EarlyRules {
    sendable_only_decorator: Vec<TextFinding>,
    sendable_function_assignment: Vec<TextFinding>,
    sendable_function_capture: Vec<TextFinding>,
    sendable_function_property: Vec<TextFinding>,
    ui_build_with_return: Vec<TextFinding>,
    entry_on_non_struct: Vec<TextFinding>,
}

impl EarlyRules {
    /// 没有树时的读数：六条规则都空着。
    ///
    /// 只会在「树拿不到」的构建/文件上出现（没有 `syntax` 特性的构建，或 PEG 解析失败、
    /// 树上带恢复区的文件）。**「树没答」不等于「没有违规」**：分支判定会如实记成
    /// `no_tree`，调用方据此区分「判过、无违规」与「没有判据」。
    fn none() -> EarlyRules {
        EarlyRules {
            sendable_only_decorator: Vec::new(),
            sendable_function_assignment: Vec::new(),
            sendable_function_capture: Vec::new(),
            sendable_function_property: Vec::new(),
            ui_build_with_return: Vec::new(),
            entry_on_non_struct: Vec::new(),
        }
    }
}

/// 六条规则的读数，以及**哪份底座答的**。
///
/// 底座只有 typed AST 一份（X4 全量版，2026-12-06）。返回的 `&'static str` 是分支判定本身
/// （`"typed_tree"` / `"no_tree"`），`HVOLT_TYPE_CHECK_DEBUG=1` 时逐文件打一行
/// `[typecheck] <file>: early_rules=…` —— 这是「哪份底座回答了这六条」的可复验证据。
///
/// `no_tree` 出现在两种场合，都不解释成「没有违规」：没有 `syntax` 特性的构建（那里编不出
/// 树），以及树解析失败 / 带恢复区的文件。判据是树那一份（[`typed_base`]），文本扫描已随
/// X4 全量版退役。
#[cfg_attr(not(feature = "syntax"), allow(unused_variables))]
fn early_rules(source: &str) -> (EarlyRules, &'static str) {
    #[cfg(feature = "syntax")]
    if let Some(found) = typed_base::early_rules_from_tree(source) {
        return (found, "typed_tree");
    }
    (EarlyRules::none(), "no_tree")
}

/// 解析失败时仍要报的那些（参考侧在 `@Entry` 加在函数上时同样解析失败，但
/// `Decorators are not valid here.`（10505001，锚在 `@`）与
/// `The '@Entry' decorator can only be used with 'struct'.`（10905337，锚在名字）照报：
/// `fixtures/arkts-entry-on-function` 的 16:1、16:2）。
///
/// 名字里的 `early` 指「这一趟只在解析失败时走」；六条规则的读数来自 [`early_rules`]
/// 的树底座（X4 全量版之后只剩这一份）。
fn early_diagnostics(file: &str, source: &str) -> Vec<Diagnostic> {
    let (rules, base) = early_rules(source);
    if trace::Switch::TypeCheckDebug.on() {
        eprintln!("[typecheck] {file}: early_rules={base}");
    }
    let mut out = Vec::new();
    // 判据在 `typed_base`（树底座）里；这里只按原顺序调用，行列换算与
    // `Diagnostic` 组装统一交给 `text_diags`。**这个顺序就是诊断顺序**
    // （oracle 逐行比控制台文本）。
    out.extend(text_diags(file, source, rules.sendable_only_decorator));
    out.extend(text_diags(file, source, rules.sendable_function_assignment));
    out.extend(text_diags(file, source, rules.sendable_function_capture));
    out.extend(text_diags(file, source, rules.sendable_function_property));
    // `build` 带非 `void` 返回类型那条：读的是树底座 `typed_base` 的答案
    // （它的文本判据已于 2026-12-01 退役，树这一份是唯一实现）。
    out.extend(text_diags(file, source, rules.ui_build_with_return));
    out.extend(text_diags(file, source, rules.entry_on_non_struct));
    // 文本版已拆除（2026-12-01，A2-remain 批）：解析失败的文件不再报「`Sendable` 用在类型
    // 位置」（10505001，`text/sendable.rs::sendable_bare_type_use_text`）与「`declare global`
    // 的两条 10505001」（同文件的 `declare_global_text`）。判据在主路径上逐行相同
    // （`rules/sendable.rs::SendableAsType`；`checker/type_rules.rs` 的 ambient 分支 +
    // `rules/arkui_decl.rs::DeclareGlobalNames`），`sendable-as-type` / `ts-declare-global`
    // 两个 fixture 的 `parse_errors=0` ⇒ 那两条文本版在任何 fixture 上都没有跑过。
    // 文本版已拆除（2026-12-01，A2-remain 批）：解析失败的文件不再报「`build` 带参数」
    // （10505001 + 10905106 的文本版，`text/arkui_page.rs::ui_build_parameter_text`）。
    // 判据与 `rules/arkui_decl.rs::BuildWithParameters` 逐行相同，`ui-build-parameter` 的
    // `parse_errors=0` ⇒ 那条文本版在任何 fixture 上都没有跑过；主路径照旧发这两条。
    // 文本版已拆除（2026-12-01，用户批准，`GOAL.md` §2.6）：解析失败的文件不再报这 9 条
    // 薄包装规则（禁止初始化的属性、`@Require` 缺传、Kit 命名空间导入、方法上的
    // `@Concurrent`、`@Extend` 参数个数、函数级装饰器、`.reuseId()`/`.reuse()`、匿名 struct
    // 的页面报法、`$r()` 参数格式），它们只走 AST 主路径（`helpers/misc/*`）。判据与主路径
    // 共用同一批 helper，删掉的只是「再发一遍消息」。
    // 文本版已拆除（2026-11-30，用户批准）：解析失败的文件不再报这 8 条声明级规则
    // （v1/v2 状态混用、@Track/@Trace、@Computed 的 getter 与 setter、声明级装饰器组合、
    // @Observed(V2) 继承、匿名 struct），它们只走 AST 主路径。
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
mod tests;

/// P7 的门禁：typed AST 底座（`typed_base`）与文本底座给出**同一组诊断码与锚点**。
///
/// 六条规则各一条对拍（判据 6），外加两条整份语料的：一条比两只底座（一致性），一条比
/// 「这个 fixture 走哪个底座」（判据 3）。全部只在 `--features syntax` 下存在 —— 默认构建
/// 里树那一侧不编译，这组门禁也就无从比对，而默认构建的行为由 `cargo test --lib` 的既有
/// 用例与 oracle 读数守住。
#[cfg(all(test, feature = "syntax"))]
mod typed_base_gate;
