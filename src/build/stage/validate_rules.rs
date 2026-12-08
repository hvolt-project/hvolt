//! stage: `validate_ui_syntax.js` — the syntax-only scan, one judge per producer function.
//!
//! The reference's `validateUISyntax(source, path, resourceQuery)` is an *independent pass over
//! one file's text*: it re-parses the source itself (`checkComponentDecorator` and `checkUISyntax`
//! each call `createSourceFile`) and never reads `process_component_build`'s tree. It is called
//! from four places — `pre_process.js::preProcess` @505, `process_visual.js::parseVisual` @1775,
//! `rollup-plugin-ets-typescript.js::validateEts` @22877 and `jsBundlePreProcess` @23291 — so the
//! equivalent here is a scan of `source: &str` plus the few switches the reference reads off
//! `projectConfig` and the resource query, not a stage on the build tree. That is why nothing in
//! this module is wired: the per-file hook is the build's console path, not this stage's.
//!
//! **Offsets.** The shipped bundle is one line, so every position below is a 1-based *byte*
//! offset into `ets-loader/lib/validate_ui_syntax.js`. The numbers are the ones recorded in
//! `work/spec/validate_ui_syntax.md`, i.e. for the **72 486-byte / 54-code** build hvolt aligns
//! with. The build host's SDK carries a *different* build (80 286 bytes, 57 codes — it adds
//! `10905381/382/383`, which is why those three have no judge here), so its offsets differ; every
//! message literal below was checked verbatim against that shipped file, which is the one a build
//! actually runs (`work/validimpl-fix/check_messages.py`).
//!
//! **Anchors.** Three reporting shapes exist in the reference and they anchor differently:
//!
//! | shape | codes | resolved by |
//! |---|---|---|
//! | `addLog(…, pos, logArray, sourceFile, {code})` | 17 of 23 | immediately, `line+1` / `character+1` |
//! | `transformLog.errors.push({…, pos})` | `10905250` `10905251` `10905368` `10905372` | later, in `getTransformLog`, against `transformLog.sourceFile` |
//! | `logArray.push({type, message, fileName, code})` | `10905403` `10905404` | never: no `pos`, so `line`/`column` stay `undefined` |
//!
//! The last shape is why `preview_count` reports `line: 0, column: 0` (`Diagnostic::line` prints
//! `-` for those), and the first two shapes are why the position kinds below are *not* the same
//! thing:
//!
//! | position the reference passes | meaning | produced here by |
//! |---|---|---|
//! | `node.pos` (raw) | end of the **previous** token, leading trivia included | [`raw_pos`] |
//! | `node.getStart()` | the node's first token, trivia skipped | a token's `start` |
//!
//! So `10905227`/`10905230`/`10905241`/`10905242` (anchor `o.pos`, the struct **name** identifier)
//! land one column *before* the name, `10905340`/`341`/`342` (anchor `t.pos`, the decorator **name**
//! identifier) land exactly on the name because the token before it is `@`, and the codes whose
//! anchor is `getStart()` land on a `@` (or, for `10905372`, on the argument's `{`).
//!
//! **Order.** The reference emits in two passes: `checkComponentDecorator` walks the file's
//! statements (so every struct diagnostic comes out before any tree-walk diagnostic), then
//! `checkUISyntax` walks the tree. Every judge here is a separate pure function, so the caller owns
//! that ordering; within one judge the findings come out in source order, which is the order the
//! reference produces them in.
//!
//! **Scope.** The 15 reachable codes listed below. `10905369`/`10905370`/`10905371`
//! (`handleLifecycleDecorator` @70966) belong to `ets_checker`; `10905403` is unreachable
//! (`projectConfig.isPreview` is always false in this build, and it is the arm *before*
//! `10905402`, which `ets_checker` already reports); `10905234` needs a TypeScript
//! `MissingDeclaration`, which this parser does not produce.
//!
//! | code | producer (byte) | code literal (byte) | judge |
//! |---|---|---|---|
//! | `10905119` | `checkDecoratorCount` @20386 | @21932 | [`duplicate_member_decorators`] |
//! | `10905122` | `checkConcurrentDecorator` @15441 | @16299 | [`concurrent_generator`] |
//! | `10905227` | `validateStruct` @14173 | @15428 | [`struct_decorators`] |
//! | `10905230` | `validateStruct` @14173 | @14809 | [`struct_decorators`] |
//! | `10905241` | `validateStruct` @14173 | @14988 | [`struct_decorators`] |
//! | `10905242` | `validateStruct` @14173 | @14650 | [`struct_decorators`] |
//! | `10905250` | `checkEnvDecorator` @59960 | @60188 | [`env_in_non_component_struct`] |
//! | `10905340` | `validType` @40975 | @41550 | [`type_decorator_in_class`] |
//! | `10905341` | `validType` @40975 | @41298 | [`type_decorator_in_class`] |
//! | `10905342` | `validType` @40975 | @41146 | [`type_decorator_in_class`] |
//! | `10905360` | `validateFunction` @23849 | @25141 | [`extend_name_collision`] |
//! | `10905365` | `checkMonitorDecoratorsArg` @38822 | @39219 | [`monitor_decorator_arguments`] |
//! | `10905367` | `checkWildCard` @38297 | @38649 **and** @38775 | [`monitor_decorator_arguments`] |
//! | `10905372` | `shouldMonitorCheckWild` @39233 | @39850 | [`monitor_decorator_arguments`] |
//! | `10905404` | `validateEntryAndPreviewCount` @10972 | @11203 | [`preview_count`] |

#![allow(dead_code)] // the per-file hook is the build's console path, not this stage's

use crate::build::compile::ets_source_map::line_column;
use crate::build::lex::{tokenize, Kind, Token};
use crate::build::stage::ets_checker::Diagnostic;
use std::collections::HashSet;

// ---------------------------------------------------------------------------------------------
// The reference's own literal tables, copied by name.
// ---------------------------------------------------------------------------------------------

/// `INNER_COMPONENT_DECORATORS` (`pre_define.js` @21689 in the 72 486-byte build).
///
/// `checkDecorators` walks a struct's decorators against this set: a match both marks the struct
/// "decorated like a component" (the `e` of `validateStruct`) and switches on the per-decorator
/// bookkeeping (`entryCount`, `previewCount`, `isComponentV1/V2`, `isReusable(V2)`,
/// `isCustomDialog`). `@InsightIntentPage` is `COMPONENT_USER_INTENTS_DECORATOR_PAGE`.
const INNER_COMPONENT_DECORATORS: [&str; 8] = [
    "@Entry",
    "@Preview",
    "@Component",
    "@CustomDialog",
    "@Reusable",
    "@ComponentV2",
    "@ReusableV2",
    "@InsightIntentPage",
];

/// `DECORATOR_V2` (`constant_define.js` @1332) = `COMPONENT_MEMBER_DECORATOR_V2`
/// (`["@Local","@Param","@Once","@Event","@Provider","@Consumer"]`) followed by
/// `STRUCT_CLASS_MEMBER_DECORATOR_V2` (`["@Monitor","@Computed","@SyncMonitor"]`).
const DECORATOR_V2: [&str; 9] = [
    "@Local",
    "@Param",
    "@Once",
    "@Event",
    "@Provider",
    "@Consumer",
    "@Monitor",
    "@Computed",
    "@SyncMonitor",
];

/// `checkDecoratorCount`'s `d`: these two are skipped before any bucket is chosen, so `@Once` is
/// **not** counted as a V2 duplicate even though it is in `DECORATOR_V2`.
const SKIPPED_DECORATORS: [&str; 2] = ["@Require", "@Once"];

/// The only component-level decorator name whose presence sets `StructInfo.isComponentV1`
/// (`checkDecorators`, `case COMPONENT_DECORATOR_COMPONENT`). The second setter is the import
/// scan (`process_import.js::parseComponentInImportNode` @27495, assignment @27931), which is why
/// [`env_in_non_component_struct`] takes that scan's result as a parameter.
const COMPONENT_V1_DECORATOR: &str = "@Component";

/// `MEMBER_MODIFIERS`: what may sit between a member's decorators and its name. `get` / `set` are
/// treated separately because they can also be a member's own name.
const MEMBER_MODIFIERS: [&str; 9] = [
    "public",
    "private",
    "protected",
    "static",
    "readonly",
    "declare",
    "abstract",
    "override",
    "async",
];

/// What may sit between a declaration's decorators and its keyword (`@X\nexport struct Y {}`).
const DECLARATION_MODIFIERS: [&str; 5] = ["export", "default", "declare", "abstract", "async"];

/// Keywords that begin a statement which is *not* an expression statement: `checkNameAttrCalled`
/// requires `isExpressionStatement(body.statements[0])`.
const STATEMENT_KEYWORDS: [&str; 15] = [
    "return", "throw", "const", "let", "var", "if", "for", "while", "do", "switch", "try",
    "function", "class", "import", "export",
];

// ---------------------------------------------------------------------------------------------
// Context the reference reads off shipped tables rather than off the file being scanned.
// ---------------------------------------------------------------------------------------------

/// The two shipped tables the struct-name and `@Extend`-name judges read.
///
/// Both are built from `component_map.js` at loader start-up (`COMPONENT_MAP`,
/// `INNER_COMPONENT_NAMES`, `COMMON_ATTRS`, …), not from the file, so they arrive as a parameter
/// instead of being re-created here.
pub(crate) struct Builtins<'a> {
    /// `INNER_COMPONENT_NAMES`: the built-in components. `10905227` fires when a struct's own name
    /// is one of them.
    pub(crate) components: &'a HashSet<String>,
    /// `checkComponentAttrs(component, attribute)` (`validate_ui_syntax.js` @25449): the component
    /// exists *and* the name is in its `attrs` or in `COMMON_ATTRS` / `GESTURE_ATTRS` /
    /// `TRANSITION_COMMON_ATTRS` / `FOREACH_ATTRIBUTE`. `10905360` fires on a hit.
    pub(crate) accepts_attribute: &'a dyn Fn(&str, &str) -> bool,
}

/// Which structs reach `checkEnvDecorator` — the one place in this module where the spec and the
/// shipped visitor disagree, kept as a switch instead of a silent choice.
///
/// `checkUISyntax`'s `visitAllNode` (@17178) routes a struct by its `StructInfo.isComponentV2`: a
/// `@ComponentV2` struct goes to `process_struct_componentV2.parseComponentProperty` (whose `@Env`
/// arm is `checkEnvInitializerV2` + the type checks and **no** `10905250`), every other struct goes
/// to `collectComponentProps` → `traversalComponentProps` → `checkEnvDecorator` (@59960), whose gate
/// really is `isComponentV1` alone. [`EnvStructRouting::Visitor`] is that routing; it is what a
/// build does, and under it `@ComponentV2`-only is *not* reported.
///
/// `work/spec/validate_ui_syntax.md` §3.5 states the opposite ("只 `@ComponentV2` 的 struct 带
/// `@Env` 也会报 10905250") while its own caller chain records the routing above.
/// [`EnvStructRouting::Gate`] is that reading — the gate with no routing in front of it — so both
/// are judged and locked by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EnvStructRouting {
    /// `visitAllNode`'s routing: a `@ComponentV2` struct does not reach `checkEnvDecorator`.
    Visitor,
    /// The `isComponentV1`-only gate, applied to every struct that carries `@Env`.
    Gate,
}

// ---------------------------------------------------------------------------------------------
// 10905119 — `checkDecoratorCount` @20386, code @21932
// ---------------------------------------------------------------------------------------------

/// `Duplicate '…' decorators for method are not allowed.` — one member carries more than one
/// decorator from the V2 bucket.
///
/// The reference runs this for every `PropertyDeclaration` / `GetAccessor` / `MethodDeclaration`
/// and buckets each decorator by its text with one *paren-free* group removed
/// (`getText().replace(/\([^\(\)]*\)/,"")`, so `@Provide('x')` keys as `@Provide` but
/// `@Provide(f())` keys as nothing):
///
/// * `@Require` and `@Once` are skipped outright (`d.includes(e)` is the first branch);
/// * `@Builder` / `@Styles` go into the builder bucket;
/// * `DECORATOR_V2` plus `@BuilderParam` / `@Env` / `@CustomEnv` go into the V2 bucket;
/// * everything else is ignored (`@LocalBuilder` only feeds `checkLocalBuilderDecoratorCount`,
///   whose codes are not this one).
///
/// `10905119` is the ERROR arm: the V2 bucket has a duplicate **and** the builder bucket has none.
/// A builder duplicate takes the `WARN` arm instead, which carries *no* code, so this judge stays
/// silent there. The message joins the duplicated names with `", "` in first-seen order, `@`
/// included (`Duplicate '@Local, @Param' decorators for method are not allowed.`).
///
/// Anchor: `e.getStart()`, i.e. the `@` of the member's first decorator.
pub(crate) fn duplicate_member_decorators(source: &str, file: &str) -> Vec<Diagnostic> {
    let scan = scan(source);
    let mut out = Vec::new();
    for declaration in &scan.declarations {
        for member in &declaration.members {
            if !matches!(
                member.kind,
                MemberKind::Property | MemberKind::Method | MemberKind::GetAccessor
            ) {
                continue;
            }
            let mut builders: Vec<(String, usize)> = Vec::new();
            let mut v2: Vec<(String, usize)> = Vec::new();
            for decorator in &member.decorators {
                let Some(key) = stripped_name(&scan.tokens, decorator) else {
                    continue;
                };
                if SKIPPED_DECORATORS.contains(&key.as_str()) {
                    continue;
                }
                let bucket = if DECORATOR_V2.contains(&key.as_str())
                    || key == "@BuilderParam"
                    || key == "@Env"
                    || key == "@CustomEnv"
                {
                    &mut v2
                } else if key == "@Builder" || key == "@Styles" {
                    &mut builders
                } else {
                    continue;
                };
                match bucket.iter_mut().find(|(name, _)| *name == key) {
                    Some((_, count)) => *count += 1,
                    None => bucket.push((key, 1)),
                }
            }
            // `checkDecoratorCount` reassigns its `l` to "the V2 bucket has a duplicate"; the
            // builder bucket's duplicate wins the ternary with the uncoded WARN arm.
            let builder_duplicate = builders.iter().any(|(_, count)| *count > 1);
            let v2_duplicates: Vec<String> = v2
                .iter()
                .filter(|(_, count)| *count > 1)
                .map(|(name, _)| name.clone())
                .collect();
            if builder_duplicate || v2_duplicates.is_empty() {
                continue;
            }
            out.push(build(
                source,
                file,
                token_start(&scan.tokens, member.first),
                "10905119",
                format!(
                    "Duplicate '{}' decorators for method are not allowed.",
                    v2_duplicates.join(", ")
                ),
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// 10905122 — `checkConcurrentDecorator` @15441, code @16299
// ---------------------------------------------------------------------------------------------

/// `'@Concurrent' can not be used on '…' function declaration.` — the decorator is on a generator.
///
/// `visitAllNode` calls the check for a `MethodDeclaration` or `FunctionDeclaration` that carries
/// `@Concurrent`; inside, `node.asteriskToken` (a written `*`) is the gate and the word is
/// `Async generator` when the modifiers include `async`, `Generator` otherwise. Both node kinds
/// reach it — a method also gets `10905123`, which `ets_checker` owns.
///
/// Anchor: `getAllDecorators(node)[0].pos`, the **raw** position of the first decorator, so the
/// column is that of the last byte of whatever token precedes it (often a newline's end, i.e. the
/// end of the previous line).
pub(crate) fn concurrent_generator(source: &str, file: &str) -> Vec<Diagnostic> {
    let scan = scan(source);
    let mut out = Vec::new();
    for declaration in &scan.declarations {
        match declaration.kind {
            DeclKind::Function => concurrent(
                &scan.tokens,
                source,
                file,
                &declaration.decorators,
                declaration.generator,
                declaration.is_async,
                &mut out,
            ),
            DeclKind::Struct | DeclKind::Class => {
                for member in &declaration.members {
                    if member.kind != MemberKind::Method {
                        continue;
                    }
                    concurrent(
                        &scan.tokens,
                        source,
                        file,
                        &member.decorators,
                        member.generator,
                        member.is_async,
                        &mut out,
                    );
                }
            }
        }
    }
    out
}

fn concurrent(
    tokens: &[Token<'_>],
    source: &str,
    file: &str,
    decorators: &[Decorator],
    generator: bool,
    is_async: bool,
    out: &mut Vec<Diagnostic>,
) {
    let Some(first) = decorators.first() else {
        return;
    };
    if !generator || !decorators.iter().any(|d| d.text == "Concurrent") {
        return;
    }
    let kind = if is_async {
        "Async generator"
    } else {
        "Generator"
    };
    out.push(build(
        source,
        file,
        raw_pos(tokens, first.at),
        "10905122",
        format!("'@Concurrent' can not be used on '{kind}' function declaration."),
    ));
}

// ---------------------------------------------------------------------------------------------
// 10905227 / 10905230 / 10905241 / 10905242 — `validateStruct` @14173
// ---------------------------------------------------------------------------------------------

/// The four `validateStruct` codes, in the reference's own order (`10905230`/`10905242` first, then
/// `10905241`, then `10905227`):
///
/// * `10905230` — `Decorator '@Component', '@ComponentV2', or '@CustomDialog' is missing for struct
///   '…'.` A struct whose decorators match nothing in `INNER_COMPONENT_DECORATORS`. A struct with
///   *no* decorators never reaches `validateStruct` at all: `validateStructSpec` reports `10905233`
///   instead, so this judge skips it.
/// * `10905242` — `'@ReusableV2' is only applicable to custom components decorated by
///   '@ComponentV2'.` `hasInner && isReusableV2 && !isComponentV2`.
/// * `10905241` — `The '@Reusable' and '@ReusableV2' decoraotrs cannot be applied simultaneously.`
///   (`decoraotrs` is the reference's own misspelling, copied verbatim) — `isReusable &&
///   isReusableV2`, independent of `hasInner`, so a struct can get this and `10905242` together.
/// * `10905227` — `The struct '…' cannot have the same name as the built-in component '…'.`
///   `INNER_COMPONENT_NAMES.has(name)`, no other condition.
///
/// `10905229` (`@ComponentV2` together with `@Component`/`@Reusable`/`@CustomDialog`) and
/// `10905228` (a struct named after a built-in *attribute*) sit between these arms and are already
/// reported by `ets_checker`; they are recognised here only to keep the arm order right.
///
/// Anchor: `o.pos`, the struct **name** identifier's raw position, so the column is the one before
/// the name.
pub(crate) fn struct_decorators(
    source: &str,
    file: &str,
    builtins: &Builtins<'_>,
) -> Vec<Diagnostic> {
    let scan = scan(source);
    let mut out = Vec::new();
    for declaration in &scan.declarations {
        if declaration.kind != DeclKind::Struct || declaration.decorators.is_empty() {
            continue;
        }
        let names: Vec<String> = declaration
            .decorators
            .iter()
            .filter_map(|decorator| stripped_name(&scan.tokens, decorator))
            .collect();
        let has = |wanted: &str| names.iter().any(|name| name == wanted);
        let has_inner = names
            .iter()
            .any(|name| INNER_COMPONENT_DECORATORS.contains(&name.as_str()));
        let component_v2 = has("@ComponentV2");
        let reusable = has("@Reusable");
        let reusable_v2 = has("@ReusableV2");
        let anchor = raw_pos(&scan.tokens, declaration.name_token);
        if has_inner {
            if component_v2 && (has(COMPONENT_V1_DECORATOR) || reusable || has("@CustomDialog")) {
                // 10905229 — `ets_checker` reports it.
            } else if reusable_v2 && !component_v2 {
                out.push(build(
                    source,
                    file,
                    anchor,
                    "10905242",
                    "'@ReusableV2' is only applicable to custom components decorated by \
                     '@ComponentV2'."
                        .to_string(),
                ));
            }
        } else {
            out.push(build(
                source,
                file,
                anchor,
                "10905230",
                format!(
                    "Decorator '@Component', '@ComponentV2', or '@CustomDialog' is missing for \
                     struct '{}'.",
                    declaration.name
                ),
            ));
        }
        if reusable && reusable_v2 {
            out.push(build(
                source,
                file,
                anchor,
                "10905241",
                "The '@Reusable' and '@ReusableV2' decoraotrs cannot be applied simultaneously."
                    .to_string(),
            ));
        }
        if builtins.components.contains(&declaration.name) {
            out.push(build(
                source,
                file,
                anchor,
                "10905227",
                format!(
                    "The struct '{}' cannot have the same name as the built-in component '{}'.",
                    declaration.name, declaration.name
                ),
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// 10905250 — `checkEnvDecorator` @59960, code @60188
// ---------------------------------------------------------------------------------------------

/// `The '@Env' decorator can only be used in structs decorated with either '@Component' or
/// '@ComponentV2'.` — a property carries `@Env` and the struct's `StructInfo.isComponentV1` is
/// false.
///
/// The gate reads `isComponentV1` and **only** `isComponentV1`; the message's "or '@ComponentV2'"
/// is not what the code tests. `isComponentV1` has exactly two setters in the whole loader:
/// `checkDecorators`' `case @Component`, and the import scan
/// (`process_import.js::parseComponentInImportNode`, `isCustomComponent` → `isComponentV1 = true`,
/// for a struct whose decorators include one of `{"Component","CustomDialog","Reusable","Entry",
/// "Preview"}`), which is *cross-file* — hence `imported_component_v1`, the names that scan has
/// already marked for this build. The consequence a build sees is that an `@Preview`-only,
/// `@Entry`-only or `@CustomDialog`-only struct reports this code while the message says
/// `@ComponentV2` would do; see [`EnvStructRouting`] for the `@ComponentV2`-only case, where the
/// visitor in front of this gate matters.
///
/// Anchors and reporting go through `transformLog.errors.push({…, pos: o.getStart()})` — the
/// `line`/`column` are resolved later by `getTransformLog`, against the `sourceFile` that
/// `process_ui_syntax.js::processUISyntax` last set, which in both build chains is this same file.
/// The anchor itself is the property declaration's first token, i.e. the `@` of its first
/// decorator.
pub(crate) fn env_in_non_component_struct(
    source: &str,
    file: &str,
    imported_component_v1: &HashSet<String>,
    routing: EnvStructRouting,
) -> Vec<Diagnostic> {
    let scan = scan(source);
    let mut out = Vec::new();
    for declaration in &scan.declarations {
        if declaration.kind != DeclKind::Struct {
            continue;
        }
        let names: Vec<String> = declaration
            .decorators
            .iter()
            .filter_map(|decorator| stripped_name(&scan.tokens, decorator))
            .collect();
        if routing == EnvStructRouting::Visitor && names.iter().any(|name| name == "@ComponentV2") {
            continue;
        }
        let component_v1 = names.iter().any(|name| name == COMPONENT_V1_DECORATOR)
            || imported_component_v1.contains(&declaration.name);
        if component_v1 {
            continue;
        }
        for member in &declaration.members {
            if member.kind != MemberKind::Property {
                continue;
            }
            let has_env = member
                .decorators
                .iter()
                .filter_map(|decorator| stripped_name(&scan.tokens, decorator))
                .any(|name| name == "@Env");
            if !has_env {
                continue;
            }
            out.push(build(
                source,
                file,
                token_start(&scan.tokens, member.first),
                "10905250",
                "The '@Env' decorator can only be used in structs decorated with either \
                 '@Component' or '@ComponentV2'."
                    .to_string(),
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// 10905340 / 10905341 / 10905342 — `validType` @40975
// ---------------------------------------------------------------------------------------------

/// `@Type` on a class member, in the three shapes `validType` separates (and in its order):
///
/// * `10905342` — `The '@Type' decorator can not be used in a 'class' decorated with '@Sendable'.`
/// * `10905341` — the same for `'@Observed'`, reported after `10905342`, so a class carrying both
///   decorators gets both codes.
/// * `10905340` — `The '@Type' can decorate only member variables in a 'class'.` The only one of the
///   three that looks at the *member*: `isDecorator(t.parent?.parent)` requires the call form
///   (`@Type(Item)`; a bare `@Type` has `t.parent.parent` = the declaration and takes the WARN path
///   in `validateMemberInClass`, so nothing is reported), and
///   `!isPropertyDeclaration(t.parent?.parent?.parent)` is true for a method, accessor or
///   constructor, i.e. anything that is not a member variable.
///
/// Reachability: this is the `t === TYPE` arm of `validateMemberInClass`, which
/// `validateClassDecorator` only enters for a *class* member (`r && classMemberDecorators.includes(n)`,
/// `@Type` being in that list), and its `validTypeCallback` gate is `true` unless a `Checker` exists
/// *and* `compileTool === "rollup"` — with no checker it is always true, so the judge is AST-only.
/// `@Observed` / `@Sendable` are read the way `getClassDecoratorResult` reads them: `isIdentifier(
/// e.expression)`, i.e. the bare form, not `@Observed()`.
///
/// Anchor: `t.pos`, the decorator **name** identifier's raw position — which is the name's own
/// column, because the token before it is `@`.
pub(crate) fn type_decorator_in_class(source: &str, file: &str) -> Vec<Diagnostic> {
    let scan = scan(source);
    let mut out = Vec::new();
    for declaration in &scan.declarations {
        if declaration.kind != DeclKind::Class {
            continue;
        }
        let has = |wanted: &str| {
            declaration
                .decorators
                .iter()
                .any(|decorator| decorator.call.is_none() && decorator.text == wanted)
        };
        let observed = has("Observed");
        let sendable = has("Sendable");
        for member in &declaration.members {
            for decorator in &member.decorators {
                // `t.parent.parent` must be the `Decorator`, which only the call form gives.
                if decorator.text != "Type" || decorator.call.is_none() {
                    continue;
                }
                let anchor = token_start(&scan.tokens, decorator.name);
                if sendable {
                    out.push(build(
                        source,
                        file,
                        anchor,
                        "10905342",
                        format!(
                            "The '@{}' decorator can not be used in a 'class' decorated with \
                             '@Sendable'.",
                            decorator.text
                        ),
                    ));
                }
                if observed {
                    out.push(build(
                        source,
                        file,
                        anchor,
                        "10905341",
                        format!(
                            "The '@{}' decorator can not be used in a 'class' decorated with \
                             '@Observed'.",
                            decorator.text
                        ),
                    ));
                }
                if member.kind != MemberKind::Property {
                    out.push(build(
                        source,
                        file,
                        anchor,
                        "10905340",
                        format!(
                            "The '@{}' can decorate only member variables in a 'class'.",
                            decorator.text
                        ),
                    ));
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// 10905360 — `validateFunction` @23849, code @25141
// ---------------------------------------------------------------------------------------------

/// `The '@Extend' function cannot have the same name as the built-in style attribute '…' of the
/// component '…'.` — four layers, each of which the reference keeps in its own helper:
///
/// 1. the node is a `FunctionDeclaration`;
/// 2. `isExtendFunction` (`process_ui_syntax.js` @41374): some decorator is in *call* form with a
///    name in `CHECK_EXTEND_DECORATORS` (`["Extend","AnimatableExtend"]`) and its first argument is
///    an `Identifier` — that identifier is `componentName`. `validateFunction` additionally
///    requires the decorator name to be exactly `Extend`, not `AnimatableExtend`;
/// 3. `checkComponentAttrs(componentName, e.name.getText())` (@25449): the component is in
///    `COMPONENT_MAP` with an `attrs` list, and the function's name is in that list or in
///    `COMMON_ATTRS` / `GESTURE_ATTRS` / `TRANSITION_COMMON_ATTRS` / `FOREACH_ATTRIBUTE`
///    (`Builtins::accepts_attribute`);
/// 4. `checkNameAttrCalled` (@27672): the body's **first** statement is an expression statement
///    whose expression is a call, and walking its property-access chain
///    (`collectAttrsNames`, @27945) turns up the function's own name — the
///    `function fontColor(self) { self.fontColor(…) }` shape. Without this the reference reports
///    the same sentence as a WARN with **no** code, so `10905360` is the ERROR arm only.
///
/// Anchor: `e.getStart()`, the `@` of the function's first decorator.
pub(crate) fn extend_name_collision(
    source: &str,
    file: &str,
    builtins: &Builtins<'_>,
) -> Vec<Diagnostic> {
    let scan = scan(source);
    let mut out = Vec::new();
    for declaration in &scan.declarations {
        if declaration.kind != DeclKind::Function {
            continue;
        }
        let Some(extend) = extend_decorator(&scan.tokens, &declaration.decorators) else {
            continue;
        };
        let (decorator_index, component) = extend;
        let Some(decorator) = declaration.decorators.get(decorator_index) else {
            continue;
        };
        if !(builtins.accepts_attribute)(&component, &declaration.name) {
            continue;
        }
        let Some(body) = declaration.body else {
            continue;
        };
        // The reference's `checkNameAttrCalled` decides the severity, not whether to report:
        // when the body's first statement calls the name itself the sentence below is an ERROR
        // carrying `10905360`; otherwise it is a code-less WARN. Measured with hvigor on
        // `@Extend(Text) function slide() { .width(1) }` — the body's only call is `width`, so
        // the reference printed `WARN ... cannot have the same name as the built-in style
        // attribute 'slide'`. Treating that branch as "no diagnostic" lost it entirely.
        let named = first_statement_self_call(&scan.tokens, body, &declaration.name);
        let (code, severity) = if named {
            ("10905360", "ERROR")
        } else {
            ("-", "WARN")
        };
        let mut diagnostic = build(
            source,
            file,
            token_start(&scan.tokens, decorator.at),
            code,
            format!(
                "The '@Extend' function cannot have the same name as the built-in style \
                 attribute '{}' of the component '{}'.",
                declaration.name, component
            ),
        );
        diagnostic.severity = severity;
        out.push(diagnostic);
    }
    out
}

/// `isExtendFunction`: the first decorator that is a call whose name is in
/// `CHECK_EXTEND_DECORATORS` and whose first argument is an identifier.
fn extend_decorator(tokens: &[Token<'_>], decorators: &[Decorator]) -> Option<(usize, String)> {
    for (index, decorator) in decorators.iter().enumerate() {
        if decorator.call.is_none()
            || !matches!(decorator.text.as_str(), "Extend" | "AnimatableExtend")
        {
            continue;
        }
        let args = arguments(tokens, decorator);
        let first = args.first()?;
        if first.0 != first.1 || tokens[first.0].kind != Kind::Ident {
            continue;
        }
        // `validateFunction` compares `acc.decoratorName` with `CHECK_COMPONENT_EXTEND_DECORATOR`,
        // so `@AnimatableExtend(Text)` reaches the bucket but not this code.
        if decorator.text != "Extend" {
            continue;
        }
        return Some((index, tokens[first.0].text.to_string()));
    }
    None
}

// ---------------------------------------------------------------------------------------------
// 10905365 / 10905367 / 10905372 — `checkMonitorDecorators` @29296 and its helpers
// ---------------------------------------------------------------------------------------------

/// The three `@Monitor` / `@SyncMonitor` argument codes.
///
/// `checkMonitorDecorators(call, node, logArray, sourceFile, isMonitor)` walks the decorator's
/// arguments in order; for `@Monitor` it first runs `shouldMonitorCheckWild(arguments[0], state)`
/// (state is `{needCheck: true}`), then per argument: `checkMonitorDecoratorsArg`, and for a string
/// literal `checkMonitorDecoratorArgContent` (`@Monitor`) or `checkSyncMonitorDecoratorArgContent`
/// (`@SyncMonitor`).
///
/// * `10905372` (@39233) — `The value of 'enableWildcard' must be a Boolean keyword.` Only
///   `@Monitor`, only the first argument, and only when it is an object literal with exactly one
///   `PropertyAssignment` whose name is the identifier `enableWildcard` and whose initializer is
///   neither the `true` nor the `false` keyword (`1`, `'true'`, `x`, `(true)` all count). The gate
///   also sets `needCheck = false` before reporting, which is what exempts that first argument from
///   the two codes below.
/// * `10905365` (@38822) — `Only constant expressions are supported as parameters in
///   '@SyncMonitor'. Variables are not allowed.` `@SyncMonitor` with a non-string-literal argument.
///   The same branch under `@Monitor` is a WARN with no code, and so is `@Monitor`'s first argument
///   once `needCheck` is false, so this judge only ever reports `@SyncMonitor`.
/// * `10905367` (@38649 and @38775) — `In wildcard-based monitoring scenarios with '@…', the .*
///   pattern must be placed at the end of the string.` `checkWildCard` (@38297) runs for every
///   string argument of `@SyncMonitor`, and for `@Monitor` only when the wildcard gate above
///   returned true *and* the argument is not the first one. Two stations report the same code: the
///   string has more than one `*`, does not end in `.*`, or *is* `*` / `.*`; or, after dropping the
///   trailing `.*`, what is left still ends in `.` (`a..*`). The word `@Monitor` / `@SyncMonitor`
///   comes from a shadowed local (`var n = … ${n?"@Monitor":"@SyncMonitor"} …`), so it is decided by
///   the caller's flag, exactly as written.
///
/// Reachability: the only two call sites are `validateMemberInClass` (a class member, and only when
/// the class carries `@ObservedV2` — that is the `e` of its `monitorDecorators.includes(t) && e && c
/// && isCallExpression(o.parent)` gate) and `validateStructDecorator` (a `@ComponentV2` struct's
/// member, that being the `i` of its `r ? i ? …` branch). A V1 struct's members never reach either:
/// `@Monitor` there is `10905338`.
///
/// Anchors: `10905372` is `getStart()` of the object literal (the `{`); `10905365` and `10905367`
/// are the **raw** `pos` of the argument node, i.e. the end of the token before it (`(` or `,`).
pub(crate) fn monitor_decorator_arguments(source: &str, file: &str) -> Vec<Diagnostic> {
    let scan = scan(source);
    let mut out = Vec::new();
    for declaration in &scan.declarations {
        let reachable = match declaration.kind {
            DeclKind::Struct => declaration.decorators.iter().any(|decorator| {
                stripped_name(&scan.tokens, decorator).as_deref() == Some("@ComponentV2")
            }),
            DeclKind::Class => declaration
                .decorators
                .iter()
                .any(|decorator| decorator.call.is_none() && decorator.text == "ObservedV2"),
            DeclKind::Function => false,
        };
        if !reachable {
            continue;
        }
        for member in &declaration.members {
            for decorator in &member.decorators {
                if decorator.call.is_none() {
                    continue;
                }
                let is_monitor = match decorator.text.as_str() {
                    "Monitor" => true,
                    "SyncMonitor" => false,
                    _ => continue,
                };
                let args = arguments(&scan.tokens, decorator);
                if args.is_empty() {
                    continue;
                }
                let mut state = MonitorState { need_check: true };
                let mut wildcard = false;
                if is_monitor {
                    wildcard = should_monitor_check_wild(
                        &scan.tokens,
                        source,
                        file,
                        args[0],
                        &mut state,
                        &mut out,
                    );
                }
                for (index, argument) in args.iter().enumerate() {
                    let literal = string_literal(&scan.tokens, *argument);
                    if !(is_monitor && index == 0 && !state.need_check)
                        && literal.is_none()
                        && !is_monitor
                    {
                        out.push(build(
                            source,
                            file,
                            raw_pos(&scan.tokens, argument.0),
                            "10905365",
                            "Only constant expressions are supported as parameters in \
                             '@SyncMonitor'. Variables are not allowed."
                                .to_string(),
                        ));
                    }
                    let Some(value) = literal else {
                        continue;
                    };
                    let check = if is_monitor {
                        wildcard && index != 0
                    } else {
                        true
                    };
                    if check && !wildcard_placement_ok(&value) {
                        let decorator_name = if is_monitor {
                            "@Monitor"
                        } else {
                            "@SyncMonitor"
                        };
                        out.push(build(
                            source,
                            file,
                            raw_pos(&scan.tokens, argument.0),
                            "10905367",
                            format!(
                                "In wildcard-based monitoring scenarios with '{decorator_name}', \
                                 the .* pattern must be placed at the end of the string."
                            ),
                        ));
                    }
                }
            }
        }
    }
    out
}

/// The `{needCheck}` bag `checkMonitorDecorators` threads through its argument loop.
struct MonitorState {
    need_check: bool,
}

/// `shouldMonitorCheckWild` @39233: returns the "wildcard mode is on" flag the argument loop reads,
/// and reports `10905372` on the way.
fn should_monitor_check_wild(
    tokens: &[Token<'_>],
    source: &str,
    file: &str,
    argument: (usize, usize),
    state: &mut MonitorState,
    out: &mut Vec<Diagnostic>,
) -> bool {
    let (start, end) = argument;
    // `!isObjectLiteralExpression(e)` short-circuits to `false` immediately.
    if !tokens[start].is_punct('{') || matching_close(tokens, start) != Some(end) {
        return false;
    }
    let properties = split_range(tokens, start + 1, end);
    if properties.is_empty() {
        // `e.properties && e.properties.length` is falsy, so the whole left side is `false` and
        // the function returns `true`: an empty object literal counts as "wildcard mode".
        return true;
    }
    if properties.len() > 1 {
        return false;
    }
    let (first, last) = properties[0];
    // `isPropertyAssignment` + `isIdentifier(o.name)` + `o.name.getText() === "enableWildcard"`.
    if tokens[first].kind != Kind::Ident || tokens[first].text != "enableWildcard" {
        return false;
    }
    if first + 1 > last || !tokens[first + 1].is_punct(':') {
        return false;
    }
    let initializer = (first + 2, last);
    // The reference sets `needCheck = false` before it looks at the initializer's kind.
    state.need_check = false;
    if initializer.0 == initializer.1 && tokens[initializer.0].kind == Kind::Ident {
        match tokens[initializer.0].text {
            // `SyntaxKind.TrueKeyword` → the predicate returns `kind !== TrueKeyword`, i.e. false.
            "true" => return false,
            // `SyntaxKind.FalseKeyword` → true.
            "false" => return true,
            // Any other identifier is not a keyword, so it falls through to the report below.
            _ => {}
        }
    }
    out.push(build(
        source,
        file,
        token_start(tokens, start),
        "10905372",
        "The value of 'enableWildcard' must be a Boolean keyword.".to_string(),
    ));
    false
}

/// `checkWildCard`'s two stations, as a predicate: `true` keeps the argument, `false` reports.
fn wildcard_placement_ok(value: &str) -> bool {
    let stars = value.matches('*').count();
    if stars == 0 {
        return true;
    }
    let ends_with_pattern = value.ends_with(".*");
    // Station 1: exactly one `*`, at the end as `.*`, and not the whole string.
    if stars != 1 || !ends_with_pattern || value == "*" || value == ".*" {
        return false;
    }
    // Station 2: after dropping `. *` the rest still ends in `.` (`a..*`).
    let rest = &value[..value.len() - 2];
    !(!rest.is_empty() && rest.ends_with('.'))
}

// ---------------------------------------------------------------------------------------------
// 10905404 — `validateEntryAndPreviewCount` @10972, code @11203
// ---------------------------------------------------------------------------------------------

/// `A page can contain at most 10 '@Preview' decorators.` — more than ten `@Preview` decorators on
/// the file's structs, in a page.
///
/// Gate, verbatim: `10 < previewCount && ("?entry" === resourceQuery || "true" ===
/// process.env.watchMode)`. The resource query is the loader's "this module is a build entry"
/// marker (`t = t && !abilityPagesFullPath.has(…) ? "?entry" : ""` in the rollup chain), and this
/// build has no watch mode, so the whole gate is `preview_count > 10 && is_entry_page`. In hvolt the
/// equivalent of `?entry` is "this `.ets` is one of the pages", which the caller knows.
///
/// Anchor: none. The reference pushes `{type, message, fileName, code}` with no `pos`, so
/// `getTransformLog` leaves `line`/`column` undefined; [`Diagnostic`] spells that as `0`/`0`, which
/// prints as `-` the way `scripts/oracle/diagnostics.py` canonicalises both sides. One finding per
/// file at most, because the push is guarded by the count alone.
pub(crate) fn preview_count(source: &str, file: &str, is_entry_page: bool) -> Vec<Diagnostic> {
    if !is_entry_page {
        return Vec::new();
    }
    let scan = scan(source);
    let mut count = 0usize;
    for declaration in &scan.declarations {
        if declaration.kind != DeclKind::Struct {
            continue;
        }
        count += declaration
            .decorators
            .iter()
            .filter(|decorator| {
                stripped_name(&scan.tokens, decorator).as_deref() == Some("@Preview")
            })
            .count();
    }
    if count <= 10 {
        return Vec::new();
    }
    vec![Diagnostic {
        severity: "ERROR",
        code: "10905404",
        file: file.to_string(),
        line: 0,
        column: 0,
        message: "A page can contain at most 10 '@Preview' decorators.".to_string(),
    }]
}

// ---------------------------------------------------------------------------------------------
// The scanner: declarations, their decorators and their members.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeclKind {
    Struct,
    Class,
    Function,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MemberKind {
    Property,
    Method,
    GetAccessor,
    SetAccessor,
    Constructor,
}

/// One decorator as written: `@Name`, `@Name(…)` or `@a.Name(…)`.
struct Decorator {
    /// Token index of `@`.
    at: usize,
    /// Token index of the name (`Name`). For `@a.Name` this is `a`.
    name: usize,
    /// The name without `@` (`Component`, `Monitor`, …). A qualified name keeps its dots, which
    /// makes it match no reference table — the same effect as the reference's text comparison.
    text: String,
    /// For the call form, the token indices of `(` and `)`.
    call: Option<(usize, usize)>,
}

struct Member {
    kind: MemberKind,
    name: Option<String>,
    /// Token index of the member's first token: the first decorator's `@`, or its first modifier.
    first: usize,
    decorators: Vec<Decorator>,
    /// A written `*` in the name position (`*each()`, `function*`).
    generator: bool,
    /// An `async` modifier.
    is_async: bool,
}

struct Declaration {
    kind: DeclKind,
    name: String,
    /// Token index of the declared name.
    name_token: usize,
    decorators: Vec<Decorator>,
    /// Token indices of the body's `{` and `}`.
    body: Option<(usize, usize)>,
    generator: bool,
    is_async: bool,
    members: Vec<Member>,
}

struct Scan<'a> {
    tokens: Vec<Token<'a>>,
    declarations: Vec<Declaration>,
}

/// Lex the source once and pick out `struct` / `class` / `function` declarations with their bodies.
///
/// Comments are dropped first: the reference's `pos` is the end of the previous *token*, comments
/// being trivia, and every anchor below is either that or a token's own start.
fn scan(source: &str) -> Scan<'_> {
    let tokens: Vec<Token<'_>> = tokenize(source)
        .into_iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect();
    let mut declarations = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Ident {
            continue;
        }
        let kind = match token.text {
            "struct" => DeclKind::Struct,
            "class" => DeclKind::Class,
            "function" => DeclKind::Function,
            _ => continue,
        };
        if let Some(declaration) = declaration(&tokens, source, index, kind) {
            declarations.push(declaration);
        }
    }
    Scan {
        tokens,
        declarations,
    }
}

fn declaration(
    tokens: &[Token<'_>],
    source: &str,
    keyword: usize,
    kind: DeclKind,
) -> Option<Declaration> {
    let mut cursor = keyword + 1;
    let mut generator = false;
    if kind == DeclKind::Function && tokens.get(cursor).map(|t| t.is_punct('*')).unwrap_or(false) {
        generator = true;
        cursor += 1;
    }
    // `class {}` and `function () {}` are expressions with no name; nothing is judged on them.
    if tokens.get(cursor)?.kind != Kind::Ident {
        return None;
    }
    let name_token = cursor;
    let name = tokens[name_token].text.to_string();
    let is_async = keyword > 0
        && tokens[keyword - 1].kind == Kind::Ident
        && tokens[keyword - 1].text == "async";
    let decorators = decorators_before(tokens, keyword);
    let body = body_span(tokens, name_token);
    let mut declaration = Declaration {
        kind,
        name,
        name_token,
        decorators,
        body,
        generator,
        is_async,
        members: Vec::new(),
    };
    if let Some((open, close)) = declaration.body {
        declaration.members = members_between(tokens, source, open, close);
    }
    Some(declaration)
}

/// The decorators written immediately above `declaration`, in source order.
///
/// The walk goes backwards over `@Name` / `@Name(…)` groups, stepping over the declaration
/// modifiers that may sit between them and the keyword (`export`, `default`, `async`, …).
fn decorators_before(tokens: &[Token<'_>], declaration: usize) -> Vec<Decorator> {
    let mut found = Vec::new();
    let mut cursor = declaration;
    loop {
        if cursor == 0 {
            break;
        }
        if tokens[cursor - 1].kind == Kind::Ident
            && DECLARATION_MODIFIERS.contains(&tokens[cursor - 1].text)
        {
            cursor -= 1;
            continue;
        }
        let mut name_index = cursor - 1;
        let mut call = None;
        if tokens[name_index].is_punct(')') {
            let Some(open) = matching_open(tokens, name_index) else {
                break;
            };
            if open < 2 {
                break;
            }
            call = Some((open, name_index));
            name_index = open - 1;
        }
        if name_index == 0
            || tokens[name_index].kind != Kind::Ident
            || !tokens[name_index - 1].is_punct('@')
        {
            break;
        }
        found.push(Decorator {
            at: name_index - 1,
            name: name_index,
            text: tokens[name_index].text.to_string(),
            call,
        });
        cursor = name_index - 1;
    }
    found.reverse();
    found
}

/// One decorator starting at the `@` token, plus the index just past it.
fn decorator_at(tokens: &[Token<'_>], at: usize) -> Option<(Decorator, usize)> {
    let name_index = at + 1;
    if tokens.get(name_index)?.kind != Kind::Ident {
        return None;
    }
    let mut text = tokens[name_index].text.to_string();
    let mut after = name_index + 1;
    while tokens
        .get(after)
        .map(|token| token.is_punct('.'))
        .unwrap_or(false)
    {
        let Some(segment) = tokens.get(after + 1) else {
            break;
        };
        if segment.kind != Kind::Ident {
            break;
        }
        text.push('.');
        text.push_str(segment.text);
        after += 2;
    }
    let call = if tokens
        .get(after)
        .map(|token| token.is_punct('('))
        .unwrap_or(false)
    {
        let close = matching_close(tokens, after)?;
        Some((after, close))
    } else {
        None
    };
    let next = match call {
        Some((_, close)) => close + 1,
        None => after,
    };
    Some((
        Decorator {
            at,
            name: name_index,
            text,
            call,
        },
        next,
    ))
}

/// The members written directly inside the body `open..close`.
fn members_between(tokens: &[Token<'_>], source: &str, open: usize, close: usize) -> Vec<Member> {
    let mut members = Vec::new();
    let mut index = open + 1;
    while index < close {
        while index < close && tokens[index].is_punct(';') {
            index += 1;
        }
        if index >= close {
            break;
        }
        let mut decorators = Vec::new();
        while index < close && tokens[index].is_punct('@') {
            match decorator_at(tokens, index) {
                Some((decorator, next)) => {
                    decorators.push(decorator);
                    index = next;
                }
                None => break,
            }
        }
        let first = decorators.first().map(|d| d.at).unwrap_or(index);
        let mut generator = false;
        let mut is_async = false;
        let mut accessor: Option<bool> = None;
        while index < close {
            let token = &tokens[index];
            if token.kind == Kind::Ident && MEMBER_MODIFIERS.contains(&token.text) {
                if token.text == "async" {
                    is_async = true;
                }
                index += 1;
                continue;
            }
            // `get x() {}` / `set x(v) {}` — the keyword only when a name and `(` follow it.
            if token.kind == Kind::Ident
                && (token.text == "get" || token.text == "set")
                && accessor.is_none()
                && tokens.get(index + 1).map(|t| t.kind) == Some(Kind::Ident)
                && tokens
                    .get(index + 2)
                    .map(|t| t.is_punct('('))
                    .unwrap_or(false)
            {
                accessor = Some(token.text == "get");
                index += 1;
                continue;
            }
            if token.is_punct('*') {
                generator = true;
                index += 1;
                continue;
            }
            break;
        }
        let kind = member_kind(tokens, index, close, accessor);
        let name = if tokens.get(index).map(|t| t.kind) == Some(Kind::Ident) {
            Some(tokens[index].text.to_string())
        } else {
            None
        };
        index = skip_member(tokens, source, index, close, kind);
        members.push(Member {
            kind,
            name,
            first,
            decorators,
            generator,
            is_async,
        });
    }
    members
}

/// What the member whose name starts at `index` is. Only `Property` / `Method` / `GetAccessor` are
/// asked about downstream, but the distinction is what tells a method's closing `}` from an object
/// literal's.
fn member_kind(
    tokens: &[Token<'_>],
    index: usize,
    close: usize,
    accessor: Option<bool>,
) -> MemberKind {
    if index >= close {
        return MemberKind::Property;
    }
    if tokens[index].kind != Kind::Ident {
        // `['key']: v`, `0: v`, computed names — none of the four kinds is judged on them.
        return MemberKind::Property;
    }
    let name = tokens[index].text;
    let mut look = index + 1;
    while look < close && (tokens[look].is_punct('?') || tokens[look].is_punct('!')) {
        look += 1;
    }
    if look < close && tokens[look].is_punct('<') {
        look = matching_angle(tokens, look)
            .map(|close| close + 1)
            .unwrap_or(look);
    }
    if look < close && tokens[look].is_punct('(') {
        return match accessor {
            Some(true) => MemberKind::GetAccessor,
            Some(false) => MemberKind::SetAccessor,
            None if name == "constructor" => MemberKind::Constructor,
            None => MemberKind::Method,
        };
    }
    MemberKind::Property
}

/// Advance past one member and return the index of the next one.
///
/// Three terminators, matching how ArkTS is actually written (`fixtures/` has 1 491 struct members
/// with no trailing `;` against 29 with one):
///
/// * `;` at depth 0;
/// * the `}` that closes a method / accessor / constructor body, which ends the member with it;
/// * a line break at depth 0 where what follows can only start a new member (a decorator, a
///   modifier, or `name: T` / `name?: T` / `name = v` / `name(…)`).
fn skip_member(
    tokens: &[Token<'_>],
    source: &str,
    start: usize,
    close: usize,
    kind: MemberKind,
) -> usize {
    let mut index = start;
    let mut depth = 0usize;
    while index < close {
        let token = &tokens[index];
        if depth == 0
            && index > start
            && line_break_between(source, tokens[index - 1].end, token.start)
            && starts_member(tokens, index)
        {
            return index;
        }
        if token.kind == Kind::Punct {
            match token.text {
                "(" | "[" | "{" => {
                    depth += 1;
                }
                ")" | "]" | "}" => {
                    if depth == 0 {
                        return index.max(start + 1);
                    }
                    depth -= 1;
                    if depth == 0
                        && token.text == "}"
                        && matches!(
                            kind,
                            MemberKind::Method
                                | MemberKind::GetAccessor
                                | MemberKind::SetAccessor
                                | MemberKind::Constructor
                        )
                    {
                        return index + 1;
                    }
                }
                ";" if depth == 0 => return index + 1,
                _ => {}
            }
        }
        index += 1;
    }
    index
}

/// Whether the token at `index` can only be the start of a new member.
fn starts_member(tokens: &[Token<'_>], index: usize) -> bool {
    let Some(token) = tokens.get(index) else {
        return false;
    };
    if token.is_punct('@') {
        return true;
    }
    if token.kind != Kind::Ident {
        return false;
    }
    if MEMBER_MODIFIERS.contains(&token.text) {
        return true;
    }
    matches!(
        tokens.get(index + 1),
        Some(next)
            if next.kind == Kind::Punct
                && matches!(next.text, ":" | "?" | "!" | "=" | "(" | "<")
    )
}

/// The token range of each argument of a decorator's call form.
fn arguments(tokens: &[Token<'_>], decorator: &Decorator) -> Vec<(usize, usize)> {
    let Some((open, close)) = decorator.call else {
        return Vec::new();
    };
    split_range(tokens, open + 1, close)
}

/// Split `from..to` at depth-0 commas, dropping empty ranges (`@Monitor()` → none).
fn split_range(tokens: &[Token<'_>], from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start: Option<usize> = None;
    let mut depth = 0usize;
    for (offset, token) in tokens[from..to].iter().enumerate() {
        let index = from + offset;
        if depth == 0 && token.is_punct(',') {
            if let Some(first) = start.take() {
                ranges.push((first, index - 1));
            }
            continue;
        }
        if depth == 0 && start.is_none() {
            start = Some(index);
        }
        if token.kind == Kind::Punct {
            match token.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    if let Some(first) = start {
        if to > first {
            ranges.push((first, to - 1));
        }
    }
    ranges
}

/// The cooked value of a string literal occupying exactly `range`, or `None` when the argument is
/// not a single quoted literal (`isStringLiteral`; a template literal is a different node).
fn string_literal(tokens: &[Token<'_>], range: (usize, usize)) -> Option<String> {
    if range.0 != range.1 || tokens[range.0].kind != Kind::Str {
        return None;
    }
    let raw = tokens[range.0].text;
    let body = raw.get(1..raw.len().saturating_sub(1)).unwrap_or("");
    let mut value = String::new();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => value.push('\n'),
            Some('t') => value.push('\t'),
            Some('r') => value.push('\r'),
            Some(other) => value.push(other),
            None => value.push('\\'),
        }
    }
    Some(value)
}

/// `getText().replace(/\([^\(\)]*\)/,"").trim()` as a table key.
///
/// The reference strips exactly one parenthesis group and only when it contains no parentheses, so
/// `@Preview({title:'x'})` keys as `@Preview` while `@Preview({t: f()})` keeps its whole text and
/// matches nothing. Returning `None` is that "matches nothing".
fn stripped_name(tokens: &[Token<'_>], decorator: &Decorator) -> Option<String> {
    if let Some((open, close)) = decorator.call {
        let nested = (open + 1..close).any(|index| {
            tokens[index].kind == Kind::Punct && matches!(tokens[index].text, "(" | ")")
        });
        if nested {
            return None;
        }
    }
    Some(format!("@{}", decorator.text))
}

/// `checkNameAttrCalled` @27672: the body's first statement is a call whose property-access chain
/// names the function itself.
fn first_statement_self_call(tokens: &[Token<'_>], body: (usize, usize), name: &str) -> bool {
    let mut start = body.0 + 1;
    while start < body.1 && tokens[start].is_punct(';') {
        start += 1;
    }
    if start >= body.1 {
        return false;
    }
    // The statement ends at a depth-0 `;`, or at the body's close.
    let mut end = body.1;
    let mut depth = 0usize;
    let mut index = start;
    while index < body.1 {
        let token = &tokens[index];
        if token.kind == Kind::Punct {
            match token.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                ";" if depth == 0 => {
                    end = index;
                    break;
                }
                _ => {}
            }
        }
        index += 1;
    }
    if end <= start {
        return false;
    }
    // `isExpressionStatement`: a statement keyword is not an expression.
    if tokens[start].kind == Kind::Ident && STATEMENT_KEYWORDS.contains(&tokens[start].text) {
        return false;
    }
    // The statement's expression must be a call: it ends with the `)` that closes one.
    let last = end - 1;
    if !tokens[last].is_punct(')') {
        return false;
    }
    match matching_open(tokens, last) {
        Some(open) if open > start => {}
        _ => return false,
    }
    let mut depth = 0usize;
    let mut index = start;
    while index < end {
        let token = &tokens[index];
        if depth == 0
            && token.is_punct('(')
            && index >= start + 2
            && tokens[index - 1].kind == Kind::Ident
            && tokens[index - 1].text == name
            && tokens[index - 2].is_punct('.')
        {
            return true;
        }
        if token.kind == Kind::Punct {
            match token.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        index += 1;
    }
    false
}

/// The index of the token opening the group closed at `close`.
fn matching_open(tokens: &[Token<'_>], close: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = close;
    loop {
        let token = tokens.get(index)?;
        if token.kind == Kind::Punct {
            if matches!(token.text, ")" | "]" | "}") {
                depth += 1;
            } else if matches!(token.text, "(" | "[" | "{") {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
        }
        if index == 0 {
            return None;
        }
        index -= 1;
    }
}

/// The index of the token closing the group opened at `open`.
fn matching_close(tokens: &[Token<'_>], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.kind != Kind::Punct {
            continue;
        }
        match token.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// The `>` matching the `<` at `open` (type parameter lists).
fn matching_angle(tokens: &[Token<'_>], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.kind != Kind::Punct {
            continue;
        }
        match token.text {
            "<" => depth += 1,
            ">" => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// The body of a declaration: the `{` at bracket depth 0 after its name and that brace's match.
fn body_span(tokens: &[Token<'_>], from: usize) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut index = from + 1;
    while let Some(token) = tokens.get(index) {
        if token.kind == Kind::Punct {
            match token.text {
                "(" | "[" => depth += 1,
                ")" | "]" => depth = depth.saturating_sub(1),
                "{" if depth == 0 => {
                    return matching_close(tokens, index).map(|close| (index, close))
                }
                ";" if depth == 0 => return None,
                _ => {}
            }
        }
        index += 1;
    }
    None
}

/// Whether a line break separates two tokens.
fn line_break_between(source: &str, previous_end: usize, next_start: usize) -> bool {
    previous_end < next_start && source[previous_end..next_start].contains('\n')
}

/// A node's `pos`: the end of the previous token, or `0` when it is the file's first token.
fn raw_pos(tokens: &[Token<'_>], index: usize) -> usize {
    if index == 0 {
        0
    } else {
        tokens[index - 1].end
    }
}

/// A node's `getStart()`: the byte offset of the token itself.
fn token_start(tokens: &[Token<'_>], index: usize) -> usize {
    tokens.get(index).map(|token| token.start).unwrap_or(0)
}

/// One diagnostic at `offset`.
fn build(
    source: &str,
    file: &str,
    offset: usize,
    code: &'static str,
    message: String,
) -> Diagnostic {
    let position = line_column(source, offset);
    Diagnostic {
        severity: "ERROR",
        code,
        file: file.to_string(),
        line: position.line,
        column: position.column,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
        diagnostics.iter().map(|finding| finding.code).collect()
    }

    /// `<code> <line>:<column> <message>`, so a test can lock code, anchor and text together.
    fn findings(diagnostics: &[Diagnostic]) -> Vec<String> {
        diagnostics
            .iter()
            .map(|finding| {
                format!(
                    "{} {}:{} {}",
                    finding.code, finding.line, finding.column, finding.message
                )
            })
            .collect()
    }

    fn builtins<'a>(
        components: &'a HashSet<String>,
        accepts: &'a dyn Fn(&str, &str) -> bool,
    ) -> Builtins<'a> {
        Builtins {
            components,
            accepts_attribute: accepts,
        }
    }

    fn component_names(names: &[&str]) -> HashSet<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    fn nothing_accepts(_component: &str, _attribute: &str) -> bool {
        false
    }

    // -- 10905119 ------------------------------------------------------------------------------

    #[test]
    fn a_repeated_v2_decorator_is_10905119() {
        let source = "@ComponentV2\nstruct V {\n  @Local @Param @Local value: number = 0\n}\n";
        let found = findings(&duplicate_member_decorators(source, "V.ets"));
        assert_eq!(
            found,
            vec![
                "10905119 3:3 Duplicate '@Local' decorators for method are not allowed."
                    .to_string()
            ]
        );
    }

    #[test]
    fn the_duplicate_list_is_joined_in_first_seen_order() {
        let source =
            "@ComponentV2\nstruct V {\n  @Param @Local @Param @Local value: number = 0\n}\n";
        let found = findings(&duplicate_member_decorators(source, "V.ets"));
        assert_eq!(found.len(), 1);
        assert!(
            found[0].contains("Duplicate '@Param, @Local' decorators"),
            "{found:?}"
        );
    }

    #[test]
    fn one_decorator_each_is_not_a_duplicate() {
        let source = "@ComponentV2\nstruct V {\n  @Local @Param value: number = 0\n}\n";
        assert!(duplicate_member_decorators(source, "V.ets").is_empty());
    }

    #[test]
    fn require_and_once_are_skipped_before_the_buckets() {
        // `@Once` is in `DECORATOR_V2`, but `d.includes(e)` short-circuits it: no duplicate.
        let source = "@ComponentV2\nstruct V {\n  @Once @Once @Require value: number = 0\n}\n";
        assert!(duplicate_member_decorators(source, "V.ets").is_empty());
    }

    #[test]
    fn a_builder_duplicate_takes_the_uncoded_warning() {
        let source = "@ComponentV2\nstruct V {\n  @Builder @Builder build() {}\n}\n";
        assert!(duplicate_member_decorators(source, "V.ets").is_empty());
    }

    #[test]
    fn a_decorator_with_nested_parentheses_keys_as_nothing() {
        // `@Provide(f())` is not stripped by the reference's regex, so it matches no bucket.
        let source =
            "@ComponentV2\nstruct V {\n  @Local @Provide(f()) @Provide(f()) x: number = 0\n}\n";
        assert!(duplicate_member_decorators(source, "V.ets").is_empty());
    }

    // -- 10905122 ------------------------------------------------------------------------------

    #[test]
    fn a_generator_function_reports_10905122() {
        let source = "@Concurrent\nfunction* produce(): number {\n  return 1;\n}\n";
        let found = findings(&concurrent_generator(source, "a.ets"));
        assert_eq!(
            found,
            vec![
                "10905122 1:1 '@Concurrent' can not be used on 'Generator' function declaration."
                    .to_string()
            ]
        );
    }

    #[test]
    fn an_async_generator_says_async_generator() {
        let source = "@Concurrent\nasync function* produce() {\n  yield 1;\n}\n";
        let found = findings(&concurrent_generator(source, "a.ets"));
        assert_eq!(found.len(), 1);
        assert!(
            found[0].contains("'Async generator' function declaration"),
            "{found:?}"
        );
    }

    #[test]
    fn a_plain_concurrent_function_reports_nothing() {
        let source = "@Concurrent\nfunction produce() {\n  return 1;\n}\n";
        assert!(concurrent_generator(source, "a.ets").is_empty());
    }

    #[test]
    fn a_concurrent_generator_method_reports_10905122() {
        // The anchor is the raw `pos` of the first decorator: the end of the line before it.
        let source =
            "@ComponentV2\nstruct V {\n  @Concurrent *each(): number {\n    yield 1;\n  }\n}\n";
        let found = findings(&concurrent_generator(source, "a.ets"));
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("10905122 2:11 "), "{found:?}");
    }

    // -- 10905227 / 10905230 / 10905241 / 10905242 ---------------------------------------------

    #[test]
    fn a_struct_without_a_component_decorator_reports_10905230() {
        let source = "@Observed\nstruct Plain {\n  x: number = 0\n}\n";
        let components = component_names(&[]);
        let found = findings(&struct_decorators(
            source,
            "a.ets",
            &builtins(&components, &nothing_accepts),
        ));
        // The anchor is the struct name identifier's raw `pos`: the column of the space after
        // `struct`.
        assert_eq!(
            found,
            vec![
                "10905230 2:7 Decorator '@Component', '@ComponentV2', or '@CustomDialog' is missing \
                 for struct 'Plain'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_struct_with_no_decorators_at_all_is_10905233_not_10905230() {
        let source = "struct Plain {\n  x: number = 0\n}\n";
        let components = component_names(&[]);
        assert!(
            struct_decorators(source, "a.ets", &builtins(&components, &nothing_accepts)).is_empty()
        );
    }

    #[test]
    fn reusable_v2_without_component_v2_reports_10905242() {
        let source = "@ReusableV2\nstruct Card {\n}\n";
        let components = component_names(&[]);
        let found = findings(&struct_decorators(
            source,
            "a.ets",
            &builtins(&components, &nothing_accepts),
        ));
        assert_eq!(
            found,
            vec![
                "10905242 2:7 '@ReusableV2' is only applicable to custom components decorated by \
                 '@ComponentV2'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn reusable_with_reusable_v2_reports_10905242_then_10905241() {
        let source = "@Reusable\n@ReusableV2\nstruct Card {\n}\n";
        let components = component_names(&[]);
        let diagnostics =
            struct_decorators(source, "a.ets", &builtins(&components, &nothing_accepts));
        assert_eq!(codes(&diagnostics), vec!["10905242", "10905241"]);
        assert!(diagnostics[1]
            .message
            .contains("decoraotrs cannot be applied simultaneously"));
    }

    #[test]
    fn a_struct_named_after_a_builtin_component_reports_10905227() {
        let source = "@Component\nstruct Text {\n}\n";
        let components = component_names(&["Text"]);
        let found = findings(&struct_decorators(
            source,
            "a.ets",
            &builtins(&components, &nothing_accepts),
        ));
        assert_eq!(
            found,
            vec![
                "10905227 2:7 The struct 'Text' cannot have the same name as the built-in \
                 component 'Text'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_struct_with_component_decorators_is_quiet() {
        let source = "@Component\nstruct Mine {\n}\n";
        let components = component_names(&["Text"]);
        assert!(
            struct_decorators(source, "a.ets", &builtins(&components, &nothing_accepts)).is_empty()
        );
    }

    #[test]
    fn a_decorator_with_nested_parentheses_matches_no_component_decorator() {
        // `checkDecorators`' text strip leaves `@Preview({t: f()})` unmatched, so the struct counts
        // as having no component decorator at all.
        let source = "@Preview({title: f()})\nstruct Card {\n}\n";
        let components = component_names(&[]);
        let diagnostics =
            struct_decorators(source, "a.ets", &builtins(&components, &nothing_accepts));
        assert_eq!(codes(&diagnostics), vec!["10905230"]);
    }

    // -- 10905250 ------------------------------------------------------------------------------

    fn env_findings(source: &str, routing: EnvStructRouting) -> Vec<String> {
        let imported = HashSet::new();
        findings(&env_in_non_component_struct(
            source, "a.ets", &imported, routing,
        ))
    }

    #[test]
    fn env_outside_component_structs_reports_10905250() {
        let source = "@Preview\nstruct Card {\n  @Env size: Size = new Size()\n}\n";
        let found = env_findings(source, EnvStructRouting::Visitor);
        assert_eq!(
            found,
            vec![
                "10905250 3:3 The '@Env' decorator can only be used in structs decorated with \
                 either '@Component' or '@ComponentV2'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn env_in_a_component_struct_is_quiet() {
        let source = "@Component\nstruct Card {\n  @Env size: Size = new Size()\n}\n";
        assert!(env_findings(source, EnvStructRouting::Visitor).is_empty());
    }

    #[test]
    fn the_import_scan_can_mark_a_struct_component_v1() {
        let source = "@CustomDialog\nstruct Dialog {\n  @Env size: Size = new Size()\n}\n";
        let imported: HashSet<String> = ["Dialog".to_string()].into_iter().collect();
        let diagnostics =
            env_in_non_component_struct(source, "a.ets", &imported, EnvStructRouting::Visitor);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn a_component_v2_struct_is_not_walked_by_the_visitor() {
        let source = "@ComponentV2\nstruct Card {\n  @Env size: Size = new Size()\n}\n";
        assert!(env_findings(source, EnvStructRouting::Visitor).is_empty());
    }

    #[test]
    fn the_gate_only_reading_reports_a_component_v2_struct() {
        // `work/spec/validate_ui_syntax.md` §3.5 states this; `visitAllNode`'s routing above says
        // otherwise. Both readings are locked until the spec is settled.
        let source = "@ComponentV2\nstruct Card {\n  @Env size: Size = new Size()\n}\n";
        assert_eq!(
            env_findings(source, EnvStructRouting::Gate),
            vec![
                "10905250 3:3 The '@Env' decorator can only be used in structs decorated with \
                 either '@Component' or '@ComponentV2'."
                    .to_string()
            ]
        );
    }

    // -- 10905340 / 10905341 / 10905342 --------------------------------------------------------

    #[test]
    fn type_on_a_method_reports_10905340() {
        let source = "class Model {\n  @Type(Item) value(): void {}\n}\n";
        let found = findings(&type_decorator_in_class(source, "a.ets"));
        assert_eq!(
            found,
            vec![
                "10905340 2:4 The '@Type' can decorate only member variables in a 'class'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn type_in_an_observed_class_reports_10905341_on_a_property() {
        let source = "@Observed\nclass Model {\n  @Type(Item) value: Item = new Item()\n}\n";
        let found = findings(&type_decorator_in_class(source, "a.ets"));
        assert_eq!(
            found,
            vec![
                "10905341 3:4 The '@Type' decorator can not be used in a 'class' decorated with \
                 '@Observed'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn type_in_a_sendable_class_reports_10905342() {
        let source = "@Sendable\nclass Model {\n  @Type(Item) value: Item = new Item()\n}\n";
        assert_eq!(
            codes(&type_decorator_in_class(source, "a.ets")),
            vec!["10905342"]
        );
    }

    #[test]
    fn a_class_that_is_both_observed_and_sendable_reports_both() {
        let source =
            "@Observed\n@Sendable\nclass Model {\n  @Type(Item) value: Item = new Item()\n}\n";
        assert_eq!(
            codes(&type_decorator_in_class(source, "a.ets")),
            vec!["10905342", "10905341"]
        );
    }

    #[test]
    fn a_bare_type_decorator_reports_nothing() {
        // Without the call form `t.parent.parent` is not a `Decorator`, so `10905340` needs the
        // parentheses; `10905341`/`10905342` are gated on the same arm.
        let source = "@Observed\nclass Model {\n  @Type value(): void {}\n}\n";
        assert!(type_decorator_in_class(source, "a.ets").is_empty());
    }

    #[test]
    fn type_on_a_struct_member_is_not_a_class_decorator() {
        let source = "@Component\nstruct V {\n  @Type(Item) value(): void {}\n}\n";
        assert!(type_decorator_in_class(source, "a.ets").is_empty());
    }

    // -- 10905360 ------------------------------------------------------------------------------

    fn extend_findings(source: &str) -> Vec<String> {
        let components = component_names(&["Text"]);
        let accepts = |component: &str, attribute: &str| {
            component == "Text" && matches!(attribute, "fontColor" | "fontSize")
        };
        findings(&extend_name_collision(
            source,
            "a.ets",
            &builtins(&components, &accepts),
        ))
    }

    #[test]
    fn an_extend_function_reusing_an_attribute_name_reports_10905360() {
        let source =
            "@Extend(Text)\nfunction fontColor(self: Text) {\n  self.fontColor(Color.Red)\n}\n";
        let found = extend_findings(source);
        assert_eq!(
            found,
            vec![
                "10905360 1:1 The '@Extend' function cannot have the same name as the built-in \
                 style attribute 'fontColor' of the component 'Text'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn an_extend_function_that_does_not_call_itself_is_the_uncoded_warning() {
        let source = "@Extend(Text)\nfunction fontColor(self: Text) {\n  return 1\n}\n";
        // `checkNameAttrCalled` false: the reference still prints the sentence, as a WARN that
        // carries no code (measured with hvigor on a `slide()` whose body only calls `width`).
        assert_eq!(
            extend_findings(source),
            vec![
                "- 1:1 The '@Extend' function cannot have the same name as the built-in \
                 style attribute 'fontColor' of the component 'Text'."
                    .to_string()
            ]
        );
    }

    #[test]
    fn an_extend_name_that_is_not_an_attribute_is_quiet() {
        let source = "@Extend(Text)\nfunction fancy(self: Text) {\n  self.fancy(Color.Red)\n}\n";
        assert!(extend_findings(source).is_empty());
    }

    #[test]
    fn an_animatable_extend_decorator_is_a_different_branch() {
        // `validateFunction` compares the decorator name with `Extend`, so `@AnimatableExtend` does
        // not reach `10905360`.
        let source =
            "@AnimatableExtend(Text)\nfunction fontColor(self: Text) {\n  self.fontColor(1)\n}\n";
        assert!(extend_findings(source).is_empty());
    }

    #[test]
    fn an_unknown_component_is_quiet() {
        let source = "@Extend(Blank)\nfunction fontColor(self: Blank) {\n  self.fontColor(1)\n}\n";
        assert!(extend_findings(source).is_empty());
    }

    // -- 10905365 / 10905367 / 10905372 --------------------------------------------------------

    #[test]
    fn a_variable_sync_monitor_argument_reports_10905365() {
        let source =
            "@ObservedV2\nclass Model {\n  @SyncMonitor(this.count) count: number = 0\n}\n";
        let found = findings(&monitor_decorator_arguments(source, "a.ets"));
        assert_eq!(
            found,
            vec![
                "10905365 3:16 Only constant expressions are supported as parameters in \
                 '@SyncMonitor'. Variables are not allowed."
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_string_sync_monitor_argument_is_quiet() {
        let source = "@ObservedV2\nclass Model {\n  @SyncMonitor('count') count: number = 0\n}\n";
        assert!(monitor_decorator_arguments(source, "a.ets").is_empty());
    }

    #[test]
    fn a_misplaced_wildcard_reports_10905367_for_sync_monitor() {
        let source = "@ObservedV2\nclass Model {\n  @SyncMonitor('a.*.b') x: number = 0\n}\n";
        let found = findings(&monitor_decorator_arguments(source, "a.ets"));
        assert_eq!(
            found,
            vec![
                "10905367 3:16 In wildcard-based monitoring scenarios with '@SyncMonitor', the .* \
                 pattern must be placed at the end of the string."
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_double_dot_before_the_wildcard_is_the_second_station() {
        let source = "@ObservedV2\nclass Model {\n  @SyncMonitor('a..*') x: number = 0\n}\n";
        assert_eq!(
            codes(&monitor_decorator_arguments(source, "a.ets")),
            vec!["10905367"]
        );
    }

    #[test]
    fn a_trailing_wildcard_is_quiet() {
        let source = "@ObservedV2\nclass Model {\n  @SyncMonitor('a.*') x: number = 0\n}\n";
        assert!(monitor_decorator_arguments(source, "a.ets").is_empty());
    }

    #[test]
    fn a_monitor_wildcard_argument_is_worded_monitor() {
        // `{enableWildcard: false}` turns wildcard mode on, and only a non-first argument is
        // checked, so the message says `@Monitor`.
        let source =
            "@ObservedV2\nclass Model {\n  @Monitor({enableWildcard: false}, 'a*b') x: number \
                      = 0\n}\n";
        let found = findings(&monitor_decorator_arguments(source, "a.ets"));
        assert_eq!(found.len(), 1);
        assert!(
            found[0].contains("monitoring scenarios with '@Monitor'"),
            "{found:?}"
        );
    }

    #[test]
    fn a_monitor_without_the_wildcard_gate_does_not_check_later_arguments() {
        let source = "@ObservedV2\nclass Model {\n  @Monitor('a', 'a*b') x: number = 0\n}\n";
        assert!(monitor_decorator_arguments(source, "a.ets").is_empty());
    }

    #[test]
    fn a_non_boolean_enable_wildcard_reports_10905372() {
        let source =
            "@ObservedV2\nclass Model {\n  @Monitor({enableWildcard: 1}) x: number = 0\n}\n";
        let found = findings(&monitor_decorator_arguments(source, "a.ets"));
        assert_eq!(
            found,
            vec![
                "10905372 3:12 The value of 'enableWildcard' must be a Boolean keyword."
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_boolean_enable_wildcard_is_quiet() {
        let source =
            "@ObservedV2\nclass Model {\n  @Monitor({enableWildcard: true}) x: number = 0\n}\n";
        assert!(monitor_decorator_arguments(source, "a.ets").is_empty());
    }

    #[test]
    fn an_object_with_another_name_is_quiet() {
        let source = "@ObservedV2\nclass Model {\n  @Monitor({other: 1}) x: number = 0\n}\n";
        assert!(monitor_decorator_arguments(source, "a.ets").is_empty());
    }

    #[test]
    fn monitor_arguments_are_only_judged_in_observed_v2_classes() {
        let source = "class Model {\n  @SyncMonitor(this.count) count: number = 0\n}\n";
        assert!(monitor_decorator_arguments(source, "a.ets").is_empty());
    }

    #[test]
    fn monitor_arguments_in_a_component_v2_struct_are_judged() {
        let source = "@ComponentV2\nstruct V {\n  @SyncMonitor(this.count) count: number = 0\n}\n";
        assert_eq!(
            codes(&monitor_decorator_arguments(source, "a.ets")),
            vec!["10905365"]
        );
    }

    #[test]
    fn monitor_arguments_in_a_component_struct_are_not_judged() {
        let source = "@Component\nstruct V {\n  @SyncMonitor(this.count) count: number = 0\n}\n";
        assert!(monitor_decorator_arguments(source, "a.ets").is_empty());
    }

    // -- 10905404 ------------------------------------------------------------------------------

    fn preview_pages(count: usize, is_entry_page: bool) -> Vec<Diagnostic> {
        let mut source = String::new();
        for index in 0..count {
            source.push_str(&format!("@Preview\nstruct Page{index} {{\n}}\n"));
        }
        preview_count(&source, "a.ets", is_entry_page)
    }

    #[test]
    fn eleven_previews_on_a_page_report_10905404_without_a_position() {
        let diagnostics = preview_pages(11, true);
        assert_eq!(
            findings(&diagnostics),
            vec!["10905404 0:0 A page can contain at most 10 '@Preview' decorators.".to_string()]
        );
    }

    #[test]
    fn ten_previews_are_allowed() {
        assert!(preview_pages(10, true).is_empty());
    }

    #[test]
    fn previews_outside_a_page_are_not_counted() {
        assert!(preview_pages(11, false).is_empty());
    }

    // -- the scanner ---------------------------------------------------------------------------

    #[test]
    fn struct_members_are_read_without_semicolons() {
        let source = "@ComponentV2\nstruct V {\n  @Local a: number = 0\n  @Param b: string = ''\n  build() {\n    Text('x')\n  }\n}\n";
        let scan = scan(source);
        let members: Vec<String> = scan.declarations[0]
            .members
            .iter()
            .map(|member| {
                format!(
                    "{:?}:{}",
                    member.kind,
                    member.name.clone().unwrap_or_default()
                )
            })
            .collect();
        assert_eq!(
            members,
            vec![
                "Property:a".to_string(),
                "Property:b".to_string(),
                "Method:build".to_string()
            ]
        );
    }

    #[test]
    fn a_method_body_does_not_leak_members() {
        let source = "class C {\n  run() {\n    const local = 1\n  }\n  after: number = 0\n}\n";
        let scan = scan(source);
        let names: Vec<String> = scan.declarations[0]
            .members
            .iter()
            .filter_map(|member| member.name.clone())
            .collect();
        assert_eq!(names, vec!["run".to_string(), "after".to_string()]);
    }

    #[test]
    fn an_object_initializer_keeps_its_braces_inside_the_member() {
        let source = "class C {\n  config: Options = { a: 1, b: 2 }\n  next: number = 0\n}\n";
        let scan = scan(source);
        assert_eq!(scan.declarations[0].members.len(), 2);
        assert_eq!(
            scan.declarations[0].members[1].name.as_deref(),
            Some("next")
        );
    }

    #[test]
    fn an_exported_decorated_struct_is_still_found() {
        let source = "@Component\nexport struct Card {\n  build() {}\n}\n";
        let scan = scan(source);
        assert_eq!(scan.declarations.len(), 1);
        assert_eq!(scan.declarations[0].name, "Card");
        assert_eq!(scan.declarations[0].decorators.len(), 1);
        assert_eq!(scan.declarations[0].decorators[0].text, "Component");
    }

    #[test]
    fn raw_position_is_the_end_of_the_previous_token() {
        let source = "struct Text {\n}\n";
        let scan = scan(source);
        let name_token = scan.declarations[0].name_token;
        // `struct` ends at byte 6, so the raw position of the name is 6 (column 7).
        assert_eq!(raw_pos(&scan.tokens, name_token), 6);
        assert_eq!(line_column(source, 6).column, 7);
    }

    #[test]
    fn a_string_literal_argument_is_cooked() {
        let source = "@ObservedV2\nclass M {\n  @SyncMonitor('a\\'b') x: number = 0\n}\n";
        let scan = scan(source);
        let decorator = scan
            .declarations
            .iter()
            .flat_map(|declaration| declaration.members.iter())
            .flat_map(|member| member.decorators.iter())
            .next()
            .expect("a decorator");
        let args = arguments(&scan.tokens, decorator);
        assert_eq!(
            string_literal(&scan.tokens, args[0]),
            Some("a'b".to_string())
        );
    }
}
