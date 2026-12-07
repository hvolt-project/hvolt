// process stage: `process_component_member.js` — one decorated struct field becomes its
// backstore, its accessors and its lifecycle lines.
//
// The reference reads a field's decorators once (`processMemberVariableDecorators`) and routes
// to one `update*` function per decorator; the constructor's `this.__x = new <Class>(…)`
// statement, the `setInitiallyProvidedValue` / `updateStateVars` lines, the typed accessors and
// the `@CustomDialog` controller setter all come from here.
//
// Layout of what this module decides, with the reference location for each:
//
//   @State / @Provide   → ObservedPropertySimplePU / ObjectPU      process_component_member.js:736 (updateObservedPropertyPU)
//   @Prop               → SynchedPropertySimpleOneWayPU            process_component_member.js:745 (updateSynchedPropertyOneWayPU)
//   @Link               → SynchedPropertySimple/TwoWayPU           process_component_member.js:740 (updateSynchedPropertyTwoWayPU)
//   @ObjectLink         → SynchedPropertyNesedObjectPU             process_component_member.js:750
//   @StorageLink/@Prop  → createStorageLink / createStorageProp    process_component_member.js:428
//   @LocalStorage*      → createLocalStorageLink / Prop            process_component_member.js:428
//   @Consume            → initializeConsume / ObservedPropertyAbstractPU
//   @CustomDialog+CustomDialogController field → setController     process_component_member.js:184 (createControllerSet)

use crate::build::stage::pre_define;
use crate::build::stage::utils::{ComponentInfo, FieldInfo};

use crate::aim::node as aim;
use crate::build::stage::process_component_class::{
    aim_block, aim_call, aim_expr, aim_ident, aim_member, aim_span, aim_string, aim_this,
    Expressions,
};

/// `INNER_COMPONENT_MEMBER_DECORATORS` (`pre_define.js`), spelled the way the reference names a
/// decorator: the text as written with a trailing `(…)` removed.
const INNER_MEMBER_DECORATORS: &[&str] = &[
    "@State",
    "@Prop",
    "@Link",
    "@StorageProp",
    "@StorageLink",
    "@Provide",
    "@Consume",
    "@ObjectLink",
    "@Watch",
    "@BuilderParam",
    "@LocalStorageLink",
    "@LocalStorageProp",
    "@Require",
    "@Env",
];

/// The name `validateCustomDecorator` compares against that set
/// (`process_component_member.js`: `o.getText().replace(/\(.*\)$/,"").trim()`).
///
/// The rule is textual, and that is the point of it: below `compatibleSdkVersion` 26 a decorator
/// written `@Deco.State('k')` keeps its whole spelled name, so it is *not* the inner decorator
/// `@State` and falls through to the custom branch. Only at 26 does the reference replace the
/// name with `getDecoratorNameFromAst`, which walks a property access down to its last segment;
/// that arm needs the 26 cross-check and is deliberately not implemented here.
fn written_decorator_name(text: &str) -> &str {
    // The reference trims *after* the replace (`getText().replace(/\(.*\)$/,"").trim()`), so a
    // decorator written with a space before its argument list keeps its inner name:
    // `@Consume ('k')` is `@Consume`. Trimming only up front read that space as part of the name,
    // which made the member look custom and dropped it from `_Params` (measured:
    // fixtures/configuration-page, and the same shape in create-new-config,
    // favorite-configuration and proxy-group-item).
    let text = text.trim();
    match text.find('(') {
        // `/\(.*\)$/` is greedy but anchored at the end, so it strips from the first `(`.
        Some(open) if text.ends_with(')') => text[..open].trim(),
        _ => text,
    }
}

/// Whether this member takes the reference's "custom decorator" shape: it carries at least one
/// decorator and none of them is an inner component member decorator.
///
/// `validateCustomDecorator` returns true for exactly this shape, and the member then gets
/// neither a backstore (`processStateDecorators` never runs) nor a constructor line
/// (`createVariableInitStatement` is never called), while `addPropertyMember`
/// (`process_component_class.js`) still pushes an untyped `__<name>` declaration for it. A
/// member that mixes an inner decorator with a custom one is reported as 10905312 instead, so
/// the mixed shape needs no arm of its own here.
///
/// `decorator_texts` already drops a bare `@Require`, which `isRegularProperty` treats as a
/// plain member — the same way the reference classifies it.
pub(crate) fn custom_decorator_member(f: &FieldInfo) -> bool {
    if f.is_static || f.decorator_texts.is_empty() {
        return false;
    }
    !f.decorator_texts
        .iter()
        .any(|text| INNER_MEMBER_DECORATORS.contains(&written_decorator_name(text)))
}

/// `createControllerSet` (process_component_member.js:184).
///
/// The reference keys on two things and nothing else: the enclosing struct is in
/// `componentCollection.customDialogs`, and the field's declared type is
/// `CustomDialogController`. The setter's parameter is `SET_CONTROLLER_CTR` typed
/// `SET_CONTROLLER_CTR_TYPE`, and the body assigns that parameter to the field by its own
/// name, so the field's spelling comes from the source.
pub(crate) fn emit_controller_set(out: &mut String, comp: &ComponentInfo, field: &FieldInfo) {
    if !comp.is_dialog || !is_controller_field(field) {
        return;
    }
    // `createControllerSet` is reached only from the regular-property branch of
    // `processMemberVariableDecorators`, so a custom-decorator field gets no setter.
    if custom_decorator_member(field) {
        return;
    }
    out.push_str(&format!(
        "    {}({}: {}) {{\n        this.{} = {};\n    }}\n",
        pre_define::SET_CONTROLLER_METHOD,
        pre_define::SET_CONTROLLER_CTR,
        pre_define::SET_CONTROLLER_CTR_TYPE,
        field.name,
        pre_define::SET_CONTROLLER_CTR,
    ));
}

/// The accessibility keyword a V1 member declaration carries, with its trailing space.
///
/// A member written with a modifier keeps it. A member written without one is declared
/// `private` — except a `readonly` member, which the reference declares with no accessibility
/// keyword at all (measured: `fixtures/readonly-member`, `readonly ro: number;` beside
/// `private plain: string;`).
fn accessibility_prefix(f: &FieldInfo) -> String {
    match f.accessibility.as_deref() {
        Some(written) => format!("{written} "),
        None if f.is_readonly => String::new(),
        None => "private ".to_string(),
    }
}

/// `createVariableInitStatement` for one V1 field: the constructor statement that creates its
/// backstore (`updateObservedPropertyPU`, `updateSynchedProperty*PU`,
/// `updateStoragePropAndLinkProperty`, `updateConsumeProperty`).
pub(crate) fn emit_v1_field_init(
    out: &mut String,
    f: &FieldInfo,
    facts: &crate::build::stage::process_component_class::FileFacts,
    next_comments: &[String],
) {
    if f.is_static {
        // `isStaticProperty` (`process_component_class.js`): a static member belongs to the
        // class rather than to an instance, so the reference emits no constructor line for it.
        return;
    }
    if custom_decorator_member(f) {
        // The custom branch never reaches `createVariableInitStatement`: the initializer stays
        // on the declaration and the constructor assigns nothing (measured:
        // probe-customdeco-noinit / -adjacent at 17, `this.value = 0;` absent).
        return;
    }
    let name = &f.name;
    let init = f.initial.as_deref().unwrap_or("undefined");
    let Some(decorator) = f.decorator() else {
        // `updateNormalProperty`: a plain field keeps its initializer in the constructor.
        // A `CustomDialogController` initializer already carries the rewritten
        // `jsDialog.setController(this.<name>)`, and a plain member keeps its comment block
        // there as well (measured: `fixtures/comment-leading`, `MEMBER_PLAIN`;
        // `fixtures/configuration-page`, `/* 自定义弹框 */` + `// 配置是否保存弹框 Controller定义`).
        let init = if crate::build::stage::process_component_class::is_plain_member(f) {
            controller_comment_in_init(init, name, &f.comment)
        } else {
            init.to_string()
        };
        out.push_str(&format!("        this.{name} = {init};\n"));
        return;
    };
    // The next member's block lands in the constructor only for a field that carries its own
    // initializer: the reference appends the statement right after the initializer token. A
    // field without one seeds from `params.<name>` and takes the block inside its declared type
    // argument instead (`type_gap` below) — the two are mutually exclusive, and emitting both
    // was the double copy measured on `fixtures/proxy-group-item`
    // (`__ProxyGroupItemSelected`, `__proxyitems`).
    let construct_gap = if f.initial.is_some() {
        next_member_comments_gap(next_comments)
    } else {
        String::new()
    };
    match decorator {
        // `updateConsumeProperty`: the ancestor's provided property is looked up by key;
        // emitting a literal here would give the child a private copy.
        "Consume" => {
            out.push_str(&format!(
                "        this.__{name} = this.initializeConsume({args});\n",
                args = consume_call_args(f)
            ));
        }
        // `updateStoragePropAndLinkProperty`: AppStorage owns the value.
        "StorageLink" | "StorageProp" => {
            let Some(key) = f.key_literal() else {
                return;
            };
            let maker = if decorator == "StorageProp" {
                "createStorageProp"
            } else {
                "createStorageLink"
            };
            out.push_str(&format!(
                "        this.__{name} = this.{maker}({key}, {init}{gap}, \"{name}\");\n",
                gap = construct_gap
            ));
        }
        // `@LocalStorage*` backstores are built on the field declaration itself
        // (`createLocalStroageCallExpression`), not in the constructor.
        "LocalStorageLink" | "LocalStorageProp" => {}
        _ => {
            // The backstore class follows the decorator *and* whether the declared type is
            // simple: an array or an object must not become an `ObservedPropertySimplePU`.
            // `createTypeReferencePU` asks `isSimpleType`, which counts an enum: a member
            // declared with one takes the same simple backstore a `number` would.
            let simple = crate::build::stage::process_component_class::is_simple_type_text(
                f.type_text.as_deref(),
                facts,
            );
            let class = crate::build::ets_compile::observed_class(decorator, simple);
            // `createInitExpressionStatementForDecorator` (`process_component_member.js:523`)
            // always passes three arguments — the seed, `this`, and the field name — and
            // `createPropertyAccessExpressionWithParams` (`:527`) makes the seed
            // `params.<name>` for `@Prop` / `@Link` / `@ObjectLink`. A two-way link therefore
            // receives the parent's observed property object, never its value; `@State` and
            // `@Provide` have no parent argument and start from their own initializer.
            let seed = match decorator {
                "Prop" | "Link" | "ObjectLink" => format!("params.{name}"),
                _ => init.to_string(),
            };
            out.push_str(&format!(
                "        this.__{name} = new {class}({seed}{gap}, this, \"{name}\");\n",
                gap = construct_gap
            ));
            if decorator == "Provide" {
                emit_add_provided_var(out, f);
            }
        }
    }
}

/// `jsDialog.setController(this.<name>)` inside a rewritten controller initializer keeps the
/// member's comment block, printed between `this.` and the name.
///
/// The reference's printer puts the field's leading trivia there because the controller
/// expression it appends reuses the source node (measured: `fixtures/comment-leading`, where
/// `/* MEMBER_PLAIN */` appears three times — interface, this call, class body).
fn controller_comment_in_init(init: &str, name: &str, comments: &[String]) -> String {
    if comments.is_empty() {
        return init.to_string();
    }
    let needle = format!("setController(this.{name})");
    let Some(at) = init.find(&needle) else {
        return init.to_string();
    };
    let line_start = init[..at].rfind('\n').map_or(0, |previous| previous + 1);
    let indent: String = init[line_start..]
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    let mut block = String::new();
    for comment in comments {
        block.push_str(&format!(
            "\n{indent}{}",
            crate::build::ets::comments::reindent_block(comment, &indent)
        ));
    }
    block.push_str(&format!("\n{indent}"));
    let mut out = String::with_capacity(init.len() + block.len());
    out.push_str(&init[..at]);
    out.push_str("setController(this.");
    out.push_str(&block);
    out.push_str(&format!("{name})"));
    out.push_str(&init[at + needle.len()..]);
    out
}

/// The comment block of the member *after* this one, laid out for the inside of a backstore
/// declaration's type argument.
///
/// The reference prints the next member's trivia at the point where it stops copying the
/// declared type and closes the type argument (measured: `fixtures/configuration-page`,
/// `private __configAddPageInfos: ObservedPropertyAbstractPU<NavPathStack` /
/// `/* 主题色 */` / `>;`).
fn next_member_comments_gap_in_type(comments: &[String]) -> String {
    if comments.is_empty() {
        return String::new();
    }
    let mut gap = String::new();
    for comment in comments {
        gap.push_str(&format!(
            "\n    {}",
            crate::build::ets::comments::reindent_block(comment, "    ")
        ));
    }
    gap.push_str("\n    ");
    gap
}

/// The comment block of the member *after* this one, laid out for the inside of a generated
/// call: each line on its own row, then the indentation the appended arguments continue on.
///
/// The reference prints the next member's leading trivia at the point where it stops copying the
/// source expression and starts appending its own arguments (measured: `fixtures/comment-leading`,
/// `this.__tagged = new ObservedPropertySimplePU(1` / `/* MEMBER_READONLY */` /
/// `, this, "tagged");`, and `fixtures/configuration-page`, `this.__configStr =
/// this.createStorageLink('ConfigContent', ''` / `// 所有子组件在容器内的对齐方式` /
/// `, "configStr");`).
fn next_member_comments_gap(comments: &[String]) -> String {
    if comments.is_empty() {
        return String::new();
    }
    let mut gap = String::new();
    for comment in comments {
        gap.push_str(&format!("\n        {comment}"));
    }
    gap.push_str("\n        ");
    gap
}

/// The argument list `updateConsumeProperty` builds once and passes to both of its calls.
///
/// The reference computes one array `e` and reuses it: `this.__<name> =
/// this.initializeConsume(…e)` always, plus the API-26 reuse hook's
/// `this.<reInitializeConsume>(…e)` — so the constructor line and the hook line can never
/// disagree. The elements are
/// - the decorator's own first argument verbatim (a string literal keeps the quotes it was
///   written with: `'k1'`), or `"<name>"` when the decorator takes no single key argument;
/// - the member name as a generated string literal, `"<name>"`;
/// - the initializer expression verbatim, only when the member declares a default value.
///
/// Measured (probe-v1-reuse26, API 26, `@Consume('k1') c1: string;` beside
/// `@Consume('k1') c2: string = 'dflt';`): `this.__c1 = this.initializeConsume('k1', "c1")`,
/// `this.__c2 = this.initializeConsume('k1', "c2", 'dflt')`.
pub(crate) fn consume_call_args(f: &FieldInfo) -> String {
    let name = &f.name;
    let key = match (&f.key_value, &f.key_expr) {
        (Some(value), _) => format!(
            "\"{}\"",
            crate::build::ets_compile::escape_string_literal(value)
        ),
        (None, Some(expr)) => expr.clone(),
        (None, None) => format!("\"{name}\""),
    };
    match f.initial.as_deref() {
        Some(initial) => format!("{key}, \"{name}\", {initial}"),
        None => format!("{key}, \"{name}\""),
    }
}

/// `addAddProvidedVar`: the key the decorator carries, plus the field name when the two
/// differ; a `@Provide` without a key registers the field name only.
pub(crate) fn emit_add_provided_var(out: &mut String, f: &FieldInfo) {
    let name = &f.name;
    let alias = match (&f.key_value, &f.key_expr) {
        (Some(value), _) => Some(format!(
            "\"{}\"",
            crate::build::ets_compile::escape_string_literal(value)
        )),
        (None, Some(expr)) => Some(expr.clone()),
        (None, None) => None,
    };
    if let Some(alias) = alias {
        out.push_str(&format!(
            "        this.addProvidedVar({alias}, this.__{name}, false);\n"
        ));
        let alias_text = f
            .key_value
            .as_deref()
            .or(f.key_expr.as_deref())
            .unwrap_or_default();
        if alias_text != name {
            // `e !== r.getText()`: an aliased `@Provide` also answers to its field name.
            out.push_str(&format!(
                "        this.addProvidedVar(\"{name}\", this.__{name}, false);\n"
            ));
        }
    } else {
        out.push_str(&format!(
            "        this.addProvidedVar(\"{name}\", this.__{name}, false);\n"
        ));
    }
}

/// `setInitiallyProvidedValue`: the reference's `setUpdateParamsDecorators` set — `@State`,
/// `@Provide`, `@Prop`, `@ObjectLink` (process_component_member.js `createUpdateParams`).
pub(crate) fn emit_v1_initial_params(out: &mut String, comp: &ComponentInfo) {
    out.push_str(&format!(
        "    setInitiallyProvidedValue(params: {}_Params) {{\n",
        comp.name
    ));
    for f in comp.fields.iter().filter(|f| !f.is_static) {
        let name = &f.name;
        match f.decorator() {
            Some("State" | "Provide") => out.push_str(&format!(
                "        if (params.{name} !== undefined) {{\n            this.{name} = params.{name};\n        }}\n"
            )),
            Some("Prop") => {
                // A `@Prop` with no initializer keeps whatever the parent passed: the reference
                // only resets the ones the declaration gave a default to (`@Prop Icon1: Resource`
                // gets no block, measured 2026-11-06 on clashbox's `RoundButton`).
                if let Some(initial) = f.initial.as_deref() {
                    out.push_str(&format!(
                        "        if (params.{name} === undefined) {{\n            this.__{name}.set({initial});\n        }}\n"
                    ));
                }
            }
            Some("ObjectLink") => {
                out.push_str(&format!("        this.__{name}.set(params.{name});\n"))
            }
            // A plain field is copied when the parent passed one
            // (`updateNormalProperty` + `createUpdateParamsWithoutIf`).
            None => out.push_str(&format!(
                "        if (params.{name} !== undefined) {{\n            this.{name} = params.{name};\n        }}\n"
            )),
            _ => {}
        }
    }
    out.push_str("    }\n");
}

/// `updateStateVars`: the reference's `setStateVarsDecorators` set — `@ObjectLink` — plus the
/// `@Prop` reset (process_component_member.js `createUpdateParams`).
pub(crate) fn emit_v1_update_state_vars(out: &mut String, comp: &ComponentInfo) {
    out.push_str(&format!(
        "    updateStateVars(params: {}_Params) {{\n",
        comp.name
    ));
    for f in comp.fields.iter().filter(|f| !f.is_static) {
        let name = &f.name;
        match f.decorator() {
            Some("Prop") => out.push_str(&format!("        this.__{name}.reset(params.{name});\n")),
            Some("ObjectLink") => {
                out.push_str(&format!("        this.__{name}.set(params.{name});\n"))
            }
            _ => {}
        }
    }
    out.push_str("    }\n");
}

/// Whether a field declares the controller a `@CustomDialog` is driven through.
///
/// The declaration is what the setter assigns to; its name is the source's, so nothing here
/// depends on a spelling (`controller` is only a convention).
pub(crate) fn is_controller_field(field: &FieldInfo) -> bool {
    field
        .type_text
        .as_deref()
        .map(str::trim)
        .is_some_and(|text| text.trim_end_matches('?').trim() == "CustomDialogController")
}

/// `createPropertyDeclaration` + `createGetAccessor` / `createSetAccessor` for one V1 field.
pub(crate) fn emit_v1_field_declaration(
    out: &mut String,
    f: &FieldInfo,
    facts: &crate::build::stage::process_component_class::FileFacts,
    next_comments: &[String],
) {
    if custom_decorator_member(f) {
        // `addPropertyMember` (`process_component_class.js`) declares `<private> __<name>;` with
        // the type `createTypeReferencePU(…)` returns for this decorator — `undefined` for a name
        // it does not know, i.e. a declaration with no type annotation at all — and
        // `processMemberVariableDecorators` leaves the member itself untouched, so `processMembers`
        // pushes the source node back after it (`isItemUpdate()` stays false).
        //
        // The leading block is printed twice, once for each declaration: the synthesized `__<name>`
        // node is the reference's `update(createPropertyDeclaration(…), source)`, which keeps the
        // source node as its `original`, so the printer emits that node's trivia ahead of it as
        // well (measured: probe-customdeco-noinit, `// PROBE_COMMENT_CUSTOM` above
        // `private __value;` and again above `@Deco.State('k')`).
        let delta = 4isize - f.comment_indent as isize;
        for comment in &f.comment {
            out.push_str(&format!(
                "    {}\n",
                crate::build::ets::comments::reindent_block_with_delta(comment, "    ", delta)
            ));
        }
        let access = format!(
            "{}{}",
            accessibility_prefix(f),
            if f.is_readonly { "readonly " } else { "" }
        );
        // The trailing comment is printed on this line as well: the synthesized declaration keeps
        // the source node as its `original`, so the printer emits its trailing trivia here too
        // (measured: probe-customdeco-trailing, `private __value; // PROBE_TRAILING` beside
        // `value: number = 0; // PROBE_TRAILING`).
        let trailing = if f.trailing_comment.is_empty() {
            String::new()
        } else {
            format!(" {}", f.trailing_comment.join(" "))
        };
        out.push_str(&format!(
            "    {access}__{}{};{trailing}\n",
            f.name,
            if f.is_optional { "?" } else { "" }
        ));
        for comment in &f.comment {
            out.push_str(&format!(
                "    {}\n",
                crate::build::ets::comments::reindent_block_with_delta(comment, "    ", delta)
            ));
        }
        let mut declaration = written_member_text(f);
        if !f.trailing_comment.is_empty() {
            // The kept node is the member's own, so its trailing comment stays on the
            // declaration's line, not on the synthesized `__<name>` line.
            let cut = declaration.rfind('\n').unwrap_or(declaration.len());
            let (body, rest) = declaration.split_at(cut);
            declaration = format!("{body} {}{rest}", f.trailing_comment.join(" "));
        }
        out.push_str(&declaration);
        return;
    }
    // The leading block goes above the declaration; a comment the source wrote after the
    // declaration on the same line stays at the end of that line
    // (`private __x; // X`, measured: `fixtures/trailing-comment`).
    for comment in &f.comment {
        // The block is re-indented to the member column: `/**` takes the member's four spaces
        // and every continuation one more (`fixtures/indent-unit`, `FIELD_BLOCK`), so a source
        // written at two spaces does not leave `/**` at four and ` * …` at three.
        let delta = 4isize - f.comment_indent as isize;
        out.push_str(&format!(
            "    {}\n",
            crate::build::ets::comments::reindent_block_with_delta(comment, "    ", delta)
        ));
    }
    let mut declaration = field_declaration_text(f, facts, next_comments);
    if !f.trailing_comment.is_empty() {
        let newline = declaration.find('\n').unwrap_or(declaration.len());
        let (line, rest) = declaration.split_at(newline);
        let trailing = f.trailing_comment.join(" ");
        declaration = format!("{line} {trailing}{rest}");
    }
    out.push_str(&declaration);
}

/// The member as the source wrote it: one decorator per line, then the declaration with its
/// accessibility, `readonly`, `?`, type and initializer.
///
/// The reference pushes the source's own node back into the class (`t = e` in `processMembers`),
/// so every one of those pieces survives verbatim instead of being regenerated as a backstore
/// (measured: probe-customdeco-adjacent, `@Plain` / `second: string = 'p';`).
fn written_member_text(f: &FieldInfo) -> String {
    let mut out = String::new();
    for decorator in &f.decorator_texts {
        out.push_str(&format!("    {decorator}\n"));
    }
    // No accessibility is invented here: the kept node prints what the source wrote, unlike the
    // backstore declaration, which defaults to `private`.
    let access = f
        .accessibility
        .as_deref()
        .map(|access| format!("{access} "))
        .unwrap_or_default();
    out.push_str(&format!(
        "    {access}{}{}{}{}",
        if f.is_readonly { "readonly " } else { "" },
        f.name,
        if f.is_optional { "?" } else { "" },
        f.type_annotation()
    ));
    if let Some(initial) = f.initial.as_deref() {
        out.push_str(&format!(" = {initial}"));
    }
    out.push_str(";\n");
    out
}

/// The declaration one member becomes. Public so the AIM printing side can be held to the same
/// bytes: `aim::backend::component` prints a backstore from the AIM node, and a test compares
/// the two outputs on the same member rather than trusting a reading of this function.
pub(crate) fn field_declaration_text(
    f: &FieldInfo,
    facts: &crate::build::stage::process_component_class::FileFacts,
    next_comments: &[String],
) -> String {
    let mut out = String::new();
    let name = &f.name;
    let ty = f.type_text.as_deref().unwrap_or("Object");
    let simple = crate::build::stage::process_component_class::is_simple_type_text(
        f.type_text.as_deref(),
        facts,
    );
    if f.is_static {
        // `isStaticProperty` (`process_component_class.js`): the declaration is pushed through
        // as written — no backstore, no accessors, and the initializer stays on the
        // declaration. "As written" includes the accessibility modifier: the reference emits
        // whatever the source wrote and adds no default of its own, unlike the non-static
        // branch below, which defaults to `private` (measured:
        // `fixtures/static-member-modifier/golden/Index.ts:30-32`, where the three static
        // declarations come out `public static …` / `private static …` / `static …`, matching
        // the source word for word).
        let access = f
            .accessibility
            .as_deref()
            .map(|access| format!("{access} "))
            .unwrap_or_default();
        out.push_str(&format!(
            "    {access}static {}{name}{}: {ty} = {init};\n",
            if f.is_readonly { "readonly " } else { "" },
            if f.is_optional { "?" } else { "" },
            init = f.initial.as_deref().unwrap_or("undefined"),
        ));
        return out;
    }
    if f.has("BuilderParam") {
        // A builder parameter is a callable the parent supplies. The reference declares it as a
        // bare `__<name>` member with no type and no initializer, and calls it bound; a `?` on
        // the declaration survives (`@BuilderParam extraBuilder?: () => void` becomes
        // `private __extraBuilder?;`).
        out.push_str(&format!(
            "    private __{name}{};\n",
            if f.is_optional { "?" } else { "" }
        ));
        return out;
    }
    let Some(decorator) = f.decorator() else {
        // An ordinary field is declared without an initializer; the constructor sets it, and
        // the declaration keeps the type, the `?` and the `readonly` the source wrote
        // (`private readonly ANGLE_0: number` stays readonly — measured: ControlDirection.ts).
        let access = accessibility_prefix(f);
        out.push_str(&format!(
            "    {access}{}{name}{}{};\n",
            if f.is_readonly { "readonly " } else { "" },
            if f.is_optional { "?" } else { "" },
            f.type_annotation()
        ));
        return out;
    };
    let class = v1_backstore_type(decorator, simple);
    // The backstore carries the source's own modifier list and gets `private` only when the
    // source wrote none: `createPropertyDeclaration` (`process_component_class.js`) re-modifies
    // the declaration with `concatenateDecoratorsAndModifiers(void 0, getModifiers(source) ||
    // [private])`, so `@State readonly st` becomes `readonly __st` and `@State public x` becomes
    // `public __x` (measured: `fixtures/readonly-member`, and clashbox
    // `entry/components/Common/Common.ts:3364` `public __providerListData` for
    // `@State public providerListData: Array<Provider>`). `accessibility_prefix` already carries
    // the accessibility half of that rule for the plain-member branch, and `readonly` follows it
    // because TypeScript only accepts the modifier in that order.
    let backstore_access = format!(
        "{}{}",
        accessibility_prefix(f),
        if f.is_readonly { "readonly " } else { "" }
    );
    // A declaration takes the next member's block inside its type argument
    // (`ObservedPropertyAbstractPU<X` + the comment + `>`) exactly when the field itself has no
    // initializer: with one, the type text is followed by the initializer's own token and the
    // comment lands elsewhere; without one the type is the last real token before the `>` the
    // reference appends. Measured across `fixtures/comment-leading` (`MAT_*`, `NEXT_*`),
    // `fixtures/configuration-page` and `fixtures/proxy-group-item`: `@Consume` without an
    // initializer and `@Prop ProxyGroupItemSelected: ProxyCardSize` carry, while
    // `@StorageProp('bottomRectHeight') bottomRectHeight: number = 0` and every `= value`
    // member does not.
    // Only a `@Consume` declaration takes the next member's block inside its type argument
    // (`ObservedPropertyAbstractPU<X` + the comment + `>`), measured on
    // `fixtures/configuration-page`: `__stackAlignContentAlignment`,
    // `__configAddPageInfos` and `__icon_emphasize` carry, `__bottomRectHeight` (a
    // `@StorageProp`) and the `@State` backstores do not.
    let type_gap = if f.initial.is_none() {
        next_member_comments_gap_in_type(next_comments)
    } else {
        String::new()
    };
    // A declaration written `?` keeps the marker on its backstore too
    // (`@Prop buttonColor?: ResourceColor` → `private __buttonColor?: …`).
    let optional = if f.is_optional { "?" } else { "" };
    if matches!(decorator, "LocalStorageLink" | "LocalStorageProp") {
        // `createLocalStroageCallExpression`: key and default live on the declaration, and
        // the call carries the declared type as its generic argument.
        if let Some(key) = f.key_literal() {
            let maker = if decorator == "LocalStorageProp" {
                "createLocalStorageProp"
            } else {
                "createLocalStorageLink"
            };
            let generic = f
                .type_text
                .as_deref()
                .map(|t| format!("<{t}>"))
                .unwrap_or_default();
            out.push_str(&format!(
                "    {backstore_access}__{name}{optional}: {class}<{ty}{type_gap}> = this.{maker}{generic}({key}, {}, \"{name}\");\n",
                f.initial.as_deref().unwrap_or("undefined")
            ));
        } else {
            out.push_str(&format!(
                "    {backstore_access}__{name}{optional}: {class}<{ty}{type_gap}>;\n"
            ));
        }
    } else {
        out.push_str(&format!(
            "    {backstore_access}__{name}{optional}: {class}<{ty}{type_gap}>;\n"
        ));
    }
    out.push_str(&format!(
        "    get {name}() {{\n        return this.__{name}.get();\n    }}\n"
    ));
    // `immutableDecorators` (`@ObjectLink`, `@BuilderParam`, `@Env`) get no setter.
    if !f.is_immutable() {
        out.push_str(&format!(
            "    set {name}(newValue: {ty}) {{\n        this.__{name}.set(newValue);\n    }}\n"
        ));
    }
    out
}

/// The type annotation a V1 backstore declares.
///
/// `process_component_class.js:609-610` (`createTypeReferencePU`) is the source, and it carries
/// an asymmetry this function reproduces rather than smooths over: a `@Link` whose declared
/// type is not simple still declares `SYNCHED_PROPERTY_SIMPLE_ONE_WAY_PU`, while
/// `updateSynchedPropertyTwoWayPU` (`process_component_member.js:740`) constructs
/// `SYNCHED_PROPERTY_OBJECT_TWO_WAY_PU` for the same field. The declaration and the
/// construction name different classes on purpose.
pub(crate) fn v1_backstore_type(decorator: &str, simple: bool) -> &'static str {
    match decorator {
        "State" | "Provide" => {
            if simple {
                pre_define::OBSERVED_PROPERTY_SIMPLE_PU
            } else {
                pre_define::OBSERVED_PROPERTY_OBJECT_PU
            }
        }
        "Link" => {
            if simple {
                pre_define::SYNCHED_PROPERTY_SIMPLE_TWO_WAY_PU
            } else {
                pre_define::SYNCHED_PROPERTY_SIMPLE_ONE_WAY_PU
            }
        }
        "Prop" => pre_define::SYNCHED_PROPERTY_SIMPLE_ONE_WAY_PU,
        "ObjectLink" => pre_define::SYNCHED_PROPERTY_NESED_OBJECT_PU,
        "Consume" | "StorageLink" | "StorageProp" | "LocalStorageLink" | "LocalStorageProp" => {
            pre_define::OBSERVED_PROPERTY_ABSTRACT_PU
        }
        _ => pre_define::OBSERVED_PROPERTY_SIMPLE_PU,
    }
}

// ---------------------------------------------------------------------------
// The member shapes, as AIM nodes (R7C member batch / task-295, ruled A).
//
// `emit_v1_field_declaration` / `emit_controller_set` spell a member's declaration, its accessors
// and the `@CustomDialog` controller setter as text; the builders below state the same facts as
// nodes. Until R7C-4 switches the expansion to `AimFile` they have no production caller and are
// held to the emitters by the in-situ gate `member_equivalence` (whole expanded file, parsed text
// arm, in-place replacement, product writer, `debug = false`). The debt is registered in
// `ROWAN-R7-MEMBER.md` (`AGENTS.md` §5.1).
//
// What a member's text carries and this construction does not is the comment layout: a leading
// block, the next member's block inside a type argument or a call's argument list, and the
// indentation of both. Comments are trivia, not runtime-critical bytes (the gate compares with
// `debug = false`), and AIM keeps them on the file's comment list rather than on a declaration.
// ---------------------------------------------------------------------------

/// The declared type position as the three AIM facts one declaration carries: the descriptor, the
/// `FieldType` code and the `AddFieldType` operand sequence, all projected from the same bytes the
/// emitter writes (S9-0, `aim::types`).
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
pub(crate) fn aim_type_position(
    text: Option<&str>,
) -> (aim::TypeFacts, aim::FieldType, Vec<aim::FieldTypeMember>) {
    match text {
        Some(text) => (
            aim::TypeFacts {
                descriptor: Some(crate::aim::types::descriptor_from_text(text)),
                references: qualified_type_roots(text),
            },
            crate::aim::types::field_type_from_text(text),
            crate::aim::types::field_type_members_from_text(text),
        ),
        None => (aim::TypeFacts::none(), aim::FieldType::none(), Vec::new()),
    }
}

/// The dotted type-reference roots of one type spelling, in source order, first occurrence kept.
///
/// The typed tree answers this with `Ty::qualified_roots` (`syntax/ast/ty.rs:260`): the binder
/// takes a lexical reference on a `nested_type_identifier` (a dotted chain) and on a `typeof`
/// chain, never on a bare identifier. From the spelling the same set is every identifier that a
/// `.` follows within its chain; a generic argument's own type is part of the same spelling, and
/// its chains are found the same way.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn qualified_type_roots(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let ident_start = |byte: u8| byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$';
    let ident_byte = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$';
    let mut roots: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if !ident_start(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && ident_byte(bytes[index]) {
            index += 1;
        }
        let root = &text[start..index];
        let mut cursor = index;
        let mut dotted = false;
        loop {
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if bytes.get(cursor) != Some(&b'.') {
                break;
            }
            let mut next = cursor + 1;
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if !bytes.get(next).copied().is_some_and(ident_start) {
                break;
            }
            dotted = true;
            cursor = next;
            while cursor < bytes.len() && ident_byte(bytes[cursor]) {
                cursor += 1;
            }
        }
        if dotted && !roots.iter().any(|seen| seen == root) {
            roots.push(root.to_string());
        }
        index = index.max(cursor);
    }
    roots
}

/// The accessibility a declaration carries, as AIM's flag: the written word, or nothing when the
/// source wrote none.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn aim_accessibility(text: Option<&str>) -> Option<aim::Accessibility> {
    match text {
        Some("public") => Some(aim::Accessibility::Public),
        Some("protected") => Some(aim::Accessibility::Protected),
        Some("private") => Some(aim::Accessibility::Private),
        _ => None,
    }
}

/// `accessibility_prefix`: the written modifier; a member written without one is `private`,
/// except a `readonly` member, which is declared with no accessibility keyword at all.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn backstore_accessibility(f: &FieldInfo) -> Option<aim::Accessibility> {
    match f.accessibility.as_deref() {
        written @ Some(_) => aim_accessibility(written),
        None if f.is_readonly => None,
        None => Some(aim::Accessibility::Private),
    }
}

/// One declaration, as the nodes a class body takes.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn aim_property(
    key: &str,
    type_text: Option<&str>,
    accessibility: Option<aim::Accessibility>,
    readonly: bool,
    optional: bool,
    init: Option<aim::Expression>,
    is_static: bool,
    decorators: Vec<aim::Decorator>,
) -> aim::ClassElement {
    let (type_facts, field_type, field_type_members) = aim_type_position(type_text);
    aim::ClassElement::Property(aim::PropertyDefinition {
        key: key.to_string(),
        computed: false,
        type_facts,
        field_type,
        field_type_members,
        init,
        is_static,
        readonly,
        accessibility,
        optional,
        definite: false,
        is_abstract: false,
        decorators,
        span: aim_span(),
    })
}

/// A parameter as a written one: the name, its type position and no other modifier.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn aim_parameter(name: &str, type_text: Option<&str>) -> aim::Parameter {
    let (type_facts, _, _) = aim_type_position(type_text);
    aim::Parameter {
        binding: aim::BindingPattern::Identifier(name.to_string()),
        type_facts,
        default: None,
        rest: false,
        optional: false,
        accessibility: None,
        readonly: false,
        is_override: false,
        span: aim_span(),
    }
}

/// `get <name>() { return this.__<name>.get(); }`.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn aim_get_accessor(name: &str) -> aim::ClassElement {
    let read = aim_call(
        aim_member(aim_member(aim_this(), &format!("__{name}")), "get"),
        Vec::new(),
    );
    aim::ClassElement::Method(aim::MethodDefinition {
        kind: aim::MethodKind::Get,
        key: name.to_string(),
        computed: false,
        params: Vec::new(),
        return_type_facts: aim::TypeFacts::none(),
        body: Some(aim_block(vec![aim::Statement::Return(
            aim::ReturnStatement {
                argument: Some(read),
                span: aim_span(),
            },
        )])),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: aim_span(),
    })
}

/// `set <name>(newValue: <T>) { this.__<name>.set(newValue); }`. The parameter type is the
/// member's declared type (the emitter writes `Object` when the member declares none).
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn aim_set_accessor(name: &str, type_text: &str) -> aim::ClassElement {
    let write = aim_call(
        aim_member(aim_member(aim_this(), &format!("__{name}")), "set"),
        vec![aim_ident("newValue")],
    );
    aim::ClassElement::Method(aim::MethodDefinition {
        kind: aim::MethodKind::Set,
        key: name.to_string(),
        computed: false,
        params: vec![aim_parameter("newValue", Some(type_text))],
        return_type_facts: aim::TypeFacts::none(),
        body: Some(aim_block(vec![aim_expr(write)])),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: aim_span(),
    })
}

/// One written decorator (`@Provide('k')`, `@Deco.State('k')`) as AIM.
///
/// The name is the callee's source spelling (`@ns.Dec(…)` keeps `ns.Dec`), the arguments are the
/// written expressions, and `is_call` records whether the parentheses were written. An argument
/// the caller cannot answer refuses the decorator — and with it the member — rather than
/// building a node with a half-list.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
pub(crate) fn aim_decorator(text: &str, expressions: Expressions<'_>) -> Option<aim::Decorator> {
    let text = text.trim();
    let spelling = text.strip_prefix('@')?.trim();
    let open = spelling.find('(');
    let (name, arguments, is_call) = match open {
        Some(open) if spelling.ends_with(')') => {
            let name = spelling[..open].trim();
            let inner = &spelling[open + 1..spelling.len() - 1];
            let mut arguments: Vec<aim::Expression> = Vec::new();
            for argument in split_arguments(inner) {
                arguments.push(expressions(argument)?);
            }
            (name, arguments, true)
        }
        Some(_) => return None,
        None => (spelling, Vec::new(), false),
    };
    if name.is_empty() {
        return None;
    }
    Some(aim::Decorator {
        name: name.to_string(),
        arguments,
        is_call,
        span: aim_span(),
    })
}

/// The top-level comma-separated argument texts of one written argument list.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn split_arguments(inner: &str) -> Vec<&str> {
    let tokens: Vec<crate::build::lex::Token<'_>> = crate::build::lex::tokenize(inner)
        .into_iter()
        .filter(|token| token.kind != crate::build::lex::Kind::Comment)
        .collect();
    let mut pieces: Vec<&str> = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for token in &tokens {
        match token.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => {
                pieces.push(inner[start..token.start].trim());
                start = token.end;
            }
            _ => {}
        }
    }
    let rest = inner[start..].trim();
    if !rest.is_empty() || !pieces.is_empty() {
        pieces.push(rest);
    } else {
        pieces.clear();
    }
    pieces.retain(|piece| !piece.is_empty());
    pieces
}

/// Every decorator the source wrote on the member, in source order.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
fn aim_decorators(f: &FieldInfo, expressions: Expressions<'_>) -> Option<Vec<aim::Decorator>> {
    let mut decorators: Vec<aim::Decorator> = Vec::with_capacity(f.decorator_texts.len());
    for text in &f.decorator_texts {
        decorators.push(aim_decorator(text, expressions)?);
    }
    Some(decorators)
}

/// `createPropertyDeclaration` + `createGetAccessor` / `createSetAccessor` for one V1 field, as
/// the class body's AIM nodes in the order the emitter writes them.
///
/// Every arm is one branch of [`emit_v1_field_declaration`]: the kept source member for a custom
/// decorator (twice: the synthesized `__<name>` plus the written member), the written declaration
/// for a `static` member, the bare `__<name>` for a `@BuilderParam`, the plain declaration, and
/// the backstore + get/set pair. `None` refuses the member when an initializer or a decorator
/// argument is outside what the caller can answer — a member is never built half-way.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
pub(crate) fn field_elements_aim(
    f: &FieldInfo,
    facts: &crate::build::stage::process_component_class::FileFacts,
    expressions: Expressions<'_>,
) -> Option<Vec<aim::ClassElement>> {
    let name = &f.name;
    let optional = f.is_optional;
    if custom_decorator_member(f) {
        // The synthesized declaration keeps only the modifiers the source wrote (V1's `private`
        // default applies to the backstore branch only); the written member follows it with its
        // own decorator run, accessibility, `readonly`, `?`, type and initializer.
        let mut out = vec![aim_property(
            &format!("__{name}"),
            None,
            backstore_accessibility(f),
            f.is_readonly,
            optional,
            None,
            false,
            Vec::new(),
        )];
        let init = match f.initial.as_deref() {
            Some(initial) => Some(expressions(initial)?),
            None => None,
        };
        out.push(aim_property(
            name,
            f.type_text.as_deref(),
            aim_accessibility(f.accessibility.as_deref()),
            f.is_readonly,
            optional,
            init,
            false,
            aim_decorators(f, expressions)?,
        ));
        return Some(out);
    }
    if f.is_static {
        // `isStaticProperty`: the declaration is pushed through as written, initializer included.
        let init = expressions(f.initial.as_deref().unwrap_or("undefined"))?;
        return Some(vec![aim_property(
            name,
            f.type_text.as_deref(),
            aim_accessibility(f.accessibility.as_deref()),
            f.is_readonly,
            optional,
            Some(init),
            true,
            Vec::new(),
        )]);
    }
    if f.has("BuilderParam") {
        // A builder parameter is declared as a bare `__<name>` member with no type and no
        // initializer; the emitter always writes `private`.
        return Some(vec![aim_property(
            &format!("__{name}"),
            None,
            Some(aim::Accessibility::Private),
            false,
            optional,
            None,
            false,
            Vec::new(),
        )]);
    }
    let Some(decorator) = f.decorator() else {
        // An ordinary field is declared without an initializer; the constructor sets it.
        return Some(vec![aim_property(
            name,
            f.type_text.as_deref(),
            backstore_accessibility(f),
            f.is_readonly,
            optional,
            None,
            false,
            Vec::new(),
        )]);
    };
    // The backstore: the class `v1_backstore_type` names, parameterised by the member's declared
    // type (`Object` when the member writes none — the same fallback the emitter uses).
    let declared_type = f.type_text.as_deref().unwrap_or("Object");
    let simple = crate::build::stage::process_component_class::is_simple_type_text(
        f.type_text.as_deref(),
        facts,
    );
    let class = v1_backstore_type(decorator, simple);
    let backstore_type = format!("{class}<{declared_type}>");
    // `@LocalStorage*` keeps the factory call and its seed on the declaration itself.
    let init = if matches!(decorator, "LocalStorageLink" | "LocalStorageProp") {
        match &f.key_value {
            Some(key) => {
                let maker = if decorator == "LocalStorageProp" {
                    "createLocalStorageProp"
                } else {
                    "createLocalStorageLink"
                };
                let seed = match f.initial.as_deref() {
                    Some(initial) => expressions(initial)?,
                    None => aim_ident("undefined"),
                };
                Some(aim_call(
                    aim_member(aim_this(), maker),
                    vec![aim_string(key), seed, aim_string(name)],
                ))
            }
            None => None,
        }
    } else {
        None
    };
    let mut out = vec![aim_property(
        &format!("__{name}"),
        Some(&backstore_type),
        backstore_accessibility(f),
        f.is_readonly,
        optional,
        init,
        false,
        Vec::new(),
    )];
    out.push(aim_get_accessor(name));
    // `immutableDecorators` get no setter.
    if !f.is_immutable() {
        out.push(aim_set_accessor(name, declared_type));
    }
    Some(out)
}

/// `createControllerSet` (`process_component_member.js:184`): the setter a `@CustomDialog` is
/// driven through, as AIM.
///
/// The reference keys on two things and nothing else: the enclosing struct is in
/// `componentCollection.customDialogs`, and the field's declared type is
/// `CustomDialogController`. A custom-decorator field gets no setter (the regular-property branch
/// is the only caller), and an ordinary `<name> = controller` member is not a controller field.
#[allow(dead_code)] // ⑦-U 过渡：R7C-4 接生产前只由 in-situ 等价门禁调用（ROWAN-R7C.md 登记）
pub(crate) fn controller_set_aim(
    comp: &ComponentInfo,
    field: &FieldInfo,
) -> Option<aim::MethodDefinition> {
    if !comp.is_dialog || !is_controller_field(field) || custom_decorator_member(field) {
        return None;
    }
    let assign = aim_expr(aim::Expression::Assignment(aim::AssignmentExpression {
        left: aim::AssignmentTarget::Expression(Box::new(aim_member(aim_this(), &field.name))),
        operator: "=".to_string(),
        right: Box::new(aim_ident(pre_define::SET_CONTROLLER_CTR)),
        span: aim_span(),
    }));
    Some(aim::MethodDefinition {
        kind: aim::MethodKind::Method,
        key: pre_define::SET_CONTROLLER_METHOD.to_string(),
        computed: false,
        params: vec![aim_parameter(
            pre_define::SET_CONTROLLER_CTR,
            Some(pre_define::SET_CONTROLLER_CTR_TYPE),
        )],
        return_type_facts: aim::TypeFacts::none(),
        body: Some(aim_block(vec![assign])),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: aim_span(),
    })
}
// ---- member-level diagnostics ------------------------------------------------
// 成员级校验的两条判据。参考侧都写在流水里，`hvolt` 只保留「判什么 / 报什么」，
// 由 `ets_checker` 的 `Checker::push` 接到诊断流上（本模块负责发射文本，不持有文件位置）。
//
// 参考文件是 `<sdk>/default/openharmony/ets/build-tools/ets-loader/lib/*.js`
// （SDK v26.0.0.38；`default` 与它逐字节相同，md5 见 REPORT）。这些 `.js` 是单行 bundle，
// 下面每个 `@N` 是该文件的字节偏移：
//
//   * `lib/component_map.js`@2990 `forbiddenUseStateType`（24 个名字）
//   * `lib/component_map.js`@2935 `ID_ATTRS = new Map`；@7168 `resetComponentMap()`
//     （`ID_ATTRS.clear()` 在这里，只由 rollup 插件的 `cleanUp()` 调用，不是每文件）
//   * `lib/process_component_member.js`@11417 `processPropertyNodeDecorator`
//     （成员装饰器循环；第一个实参 `t` = 装饰器是否 `@Watch` / `@Require`）
//     @13135 `checkDecoratorIsForbidden`、@36140 `isForbiddenUseStateType`、
//     @40629 `validateForbiddenUseStateType`（码 10905308，ERROR，锚在属性名 `e.getStart()`）
//   * `lib/process_component_build.js`@79462 `verifyComponentId`（重复 `.id()`，WARN 无码，
//     锚 `t.pos`）、@41920 `getRealNodePos`（`-1===e.pos` 时退到 `e.getStart()`）
//   * `lib/process_ui_syntax.js`@4353 `preprocessIdAttrs((transformLog.sourceFile=e).fileName)`
//     调用 / @19112 定义（每进一个文件，先把属于这个文件名的条目删掉）
//   * `lib/process_component_build.js`@62738 / @63143 `addComponentAttr(t, t.expression.name, …)`
//     的调用点：属性链由最外层调用往里走，所以同一条链上最后写的属性最先入表。
//
// 接线片段（`ets_checker.rs` 两处插入）见 `~/hvwork/member-fix/pending.patch`：改这两条校验
// 时那个文件正被 `logmsg-fix` 重写（15:29 仍在增长），按写范围只出 patch 不动手。
// -----------------------------------------------------------------------------

/// 接线（`ets_checker.rs` 两处插入）见 `~/hvwork/member-fix/pending.patch`：动手时
/// 那个文件正被 `logmsg-fix` 重写，按写范围不碰它。
#[allow(dead_code)] // 接线落地前这两条判据在 lib target 里没有读者
pub(crate) mod member_rules {
    use crate::build::compile::ets_source_map::LineIndex;

    /// `forbiddenUseStateType`（`lib/component_map.js`@2990）：24 个控制器 / 绘制对象不能作为
    /// `@State` 一类装饰器的成员类型。顺序照抄 bundle，便于与偏移对照。
    pub(crate) const FORBIDDEN_USE_STATE_TYPE: [&str; 24] = [
        "Scroller",
        "SwiperScroller",
        "VideoController",
        "WebController",
        "CustomDialogController",
        "SwiperController",
        "TabsController",
        "CalendarController",
        "AbilityController",
        "XComponentController",
        "CanvasRenderingContext2D",
        "CanvasGradient",
        "ImageBitmap",
        "ImageData",
        "Path2D",
        "RenderingContextSettings",
        "OffscreenCanvasRenderingContext2D",
        "PatternLockController",
        "TextAreaController",
        "TextInputController",
        "TextTimerController",
        "SearchController",
        "RichEditorController",
        "ArcSwiperController",
    ];

    /// `checkDecoratorIsForbidden`@13135 的第一个实参 `t`（`processPropertyNodeDecorator`@11417 里的
    /// `T = [@Watch, @Require].includes(u)`）：为真时整条检查直接短路，连类型都不看。
    fn forbidden_use_state_type_skipped(decorator: &str) -> bool {
        decorator == "@Watch" || decorator == "@Require"
    }

    /// ① `10905308` 的判定与消息（`validateForbiddenUseStateType`@40629）。
    ///
    /// `decorators` 是成员的装饰器原文，按源码顺序（`@State`、`@Watch('cb')`、`@Prop('k')` …）。
    /// `type_name` 只在声明类型是「类型引用 + 标识符」时给出（参考侧
    /// `isTypeReferenceNode(e.type) && isIdentifier(e.type.typeName)`）：`Scroller` 给
    /// `Some("Scroller")`，`Scroller | undefined` / `Array<Scroller>` / `number` 一律 `None`。
    /// 属性名取自属性名标识符的 `getText()`（普通标识符即原文）。
    ///
    /// 参考侧在装饰器循环里命中即 `return`，同一成员只报一条；`@Watch` / `@Require` 那一层跳过，
    /// 后面的装饰器照判（`@Watch('cb') @State s: Scroller` 仍报 `@State`）。
    pub(crate) fn forbidden_use_state_type_error(
        decorators: &[String],
        property_name: &str,
        type_name: Option<&str>,
    ) -> Option<(&'static str, String)> {
        let type_name = type_name?;
        if !FORBIDDEN_USE_STATE_TYPE.contains(&type_name) {
            return None;
        }
        for decorator in decorators {
            let name = super::written_decorator_name(decorator);
            if forbidden_use_state_type_skipped(name) {
                continue;
            }
            return Some((
                "10905308",
                format!(
                    "The '{name}' property '{property_name}' cannot be a '{type_name}' object."
                ),
            ));
        }
        None
    }

    /// 一次文件处理内的「id 值 → 首次出现位置」表（`ID_ATTRS`，`lib/component_map.js`@2935）。
    ///
    /// 参考侧是进程级 `Map`，每进一个文件先 `preprocessIdAttrs(sourceFile.fileName)`
    /// （`lib/process_ui_syntax.js`@4353 调用、@19112 定义）把 `path` 等于该文件名的条目删掉；
    /// `resetComponentMap()`@7168 里的 `ID_ATTRS.clear()` 只在 rollup 插件的 `cleanUp()` 里跑，
    /// 不是每文件。也就是说「逐文件」来自 `preprocessIdAttrs`（它的本意就是本文件重跑时清账），
    /// 而同一进程连着处理的另一个文件留下的条目在参考侧确实还在。
    /// `hvolt` 的文件级处理各自建一张表，于是跨文件不累积：这是本实现的边界，判据由
    /// `ids_are_checked_per_file` 与 `the_table_reports_any_other_position` 两个用例锁住。
    #[derive(Default)]
    pub(crate) struct IdAttrTable {
        seen: std::collections::HashMap<String, (String, usize, usize)>,
    }

    #[allow(dead_code)]
    impl IdAttrTable {
        pub(crate) fn new() -> Self {
            Self::default()
        }

        /// `verifyComponentId`@79462 的地图分支：第一次见到的 id 只记录；再次见到时，除非
        /// `(path, line, col)` 与记录完全一致（同一个节点被再访问一次），否则返回一条 WARN 的
        /// 消息原文——参考侧不带 `code`，`hvolt` 记作 `-`。
        pub(crate) fn record(
            &mut self,
            id: &str,
            path: &str,
            line: usize,
            column: usize,
        ) -> Option<String> {
            match self.seen.get(id) {
            Some((seen_path, seen_line, seen_column))
                if seen_path == path && *seen_line == line && *seen_column == column =>
            {
                None
            }
            Some((seen_path, seen_line, seen_column)) => Some(format!(
                "The current component id \"{id}\" is duplicate with {seen_path}:{seen_line}:{seen_column}."
            )),
            None => {
                self.seen
                    .insert(id.to_string(), (path.to_string(), line, column));
                None
            }
        }
        }
    }

    /// 一处 `.id('<字面量>')`。
    struct IdAttrSite {
        /// `.` 的字节偏移（判「同一条属性链」时用它切间隔）。
        dot: usize,
        /// 诊断锚点：参考侧是 `pos: t.pos`（`t` = id 名字标识符），而 `pos` 是前一个 token 的结束，
        /// 也就是 `.` 之后那一个字节；没有空白的 `Text().id('x')` 上它与名字起点重合。
        anchor: usize,
        /// id 名字标识符的起点：地图里记的 `line:col` 用它（`getRealNodePos`@41920 = `getStart()`）。
        name_start: usize,
        /// 字符串实参的原文（已按 JS 的 `node.text` 去引号 / 解转义）。
        id: String,
        /// 整个 `.id('x')` 的结束位置（右括号之后），用来判两次出现是否在同一条属性链上。
        end: usize,
    }

    /// ② 重复 `.id()` 的文件级判定（`verifyComponentId`@79462）。
    ///
    /// 只在参考侧会走到 `addComponentAttr` 的地方找：`struct` 的 `build()` 体，以及
    /// `@Builder` / `@LocalBuilder` / `@Extend` / `@Styles` / `@AnimatableExtend` 的函数体
    /// （这些体都会被 `processComponentBlock` 走一遍）。同一条属性链按参考侧的走法由外向内，
    /// 所以链里最后写的 `.id()` 先入表。
    ///
    /// 返回 `(锚点偏移, 消息原文)`；调用方按 `WARN` / `-` 落诊断。
    pub(crate) fn duplicate_id_violations(source: &str, path: &str) -> Vec<(usize, String)> {
        let masked = mask_comments_and_strings(source);
        // 预计算一次行起点，逐点二分查询：O(log n) 定位行、只数该行字符，与真源
        // `ets_source_map::line_column` 同一份口径（同 1-based、同字符列、同越界截断、
        // 同非字符边界回退）。`LineIndex` 的测试逐偏移断言它与 `line_column` 相等。
        let lines = LineIndex::new(source);
        let mut table = IdAttrTable::new();
        let mut out = Vec::new();
        for (start, end) in component_bodies(&masked) {
            for chain in id_attr_chains(source, &masked, start, end) {
                for site in chain.iter().rev() {
                    let position = lines.line_col(site.name_start);
                    if let Some(message) =
                        table.record(&site.id, path, position.line, position.column)
                    {
                        out.push((site.anchor, message));
                    }
                }
            }
        }
        out.sort_by_key(|(anchor, _)| *anchor);
        out
    }

    fn id_scan_ident_byte(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
    }

    /// 注释与字符串字面量的内容换成空格（长度不变），于是「长度不变、偏移不变」：
    /// 在 masked 上定位 `.id(` 不会命中注释或字符串里的文字，而读字符串的值仍回原文切片。
    fn mask_comments_and_strings(source: &str) -> Vec<u8> {
        let bytes = source.as_bytes();
        let mut out = bytes.to_vec();
        let mut index = 0usize;
        while index < bytes.len() {
            match bytes[index] {
                b'/' if bytes.get(index + 1) == Some(&b'/') => {
                    let mut cursor = index;
                    while cursor < bytes.len() && bytes[cursor] != b'\n' {
                        out[cursor] = b' ';
                        cursor += 1;
                    }
                    index = cursor;
                }
                b'/' if bytes.get(index + 1) == Some(&b'*') => {
                    out[index] = b' ';
                    if index + 1 < out.len() {
                        out[index + 1] = b' ';
                    }
                    let mut cursor = index + 2;
                    while cursor < bytes.len() {
                        if bytes[cursor] == b'*' && bytes.get(cursor + 1) == Some(&b'/') {
                            out[cursor] = b' ';
                            if cursor + 1 < out.len() {
                                out[cursor + 1] = b' ';
                            }
                            cursor += 2;
                            break;
                        }
                        out[cursor] = b' ';
                        cursor += 1;
                    }
                    index = cursor;
                }
                quote @ (b'\'' | b'"' | b'`') => {
                    let mut cursor = index + 1;
                    while cursor < bytes.len() {
                        if bytes[cursor] == b'\\' {
                            out[cursor] = b' ';
                            if cursor + 1 < out.len() {
                                out[cursor + 1] = b' ';
                            }
                            cursor += 2;
                            continue;
                        }
                        if bytes[cursor] == quote {
                            break;
                        }
                        out[cursor] = b' ';
                        cursor += 1;
                    }
                    index = cursor + 1;
                }
                _ => index += 1,
            }
        }
        out
    }

    /// `open` 处的开括号对应的闭括号（只看 masked，里面的注释和字符串已是空格）。
    fn matching_bracket(masked: &[u8], open: usize, opener: u8, closer: u8) -> Option<usize> {
        if masked.get(open) != Some(&opener) {
            return None;
        }
        let mut depth = 0usize;
        let mut cursor = open;
        while cursor < masked.len() {
            if masked[cursor] == opener {
                depth += 1;
            } else if masked[cursor] == closer {
                depth -= 1;
                if depth == 0 {
                    return Some(cursor);
                }
            }
            cursor += 1;
        }
        None
    }

    fn skip_whitespace(masked: &[u8], mut from: usize) -> usize {
        while from < masked.len() && masked[from].is_ascii_whitespace() {
            from += 1;
        }
        from
    }

    /// `struct` 体的区间。
    fn struct_body_ranges(masked: &[u8]) -> Vec<(usize, usize)> {
        let mut ranges = Vec::new();
        let mut cursor = 0usize;
        while cursor + "struct".len() <= masked.len() {
            let Some(rel) = find_bytes(&masked[cursor..], b"struct") else {
                break;
            };
            let at = cursor + rel;
            cursor = at + "struct".len();
            if at > 0 && id_scan_ident_byte(masked[at - 1]) {
                continue;
            }
            let brace = skip_whitespace(masked, cursor);
            // `struct A extends B {`：花括号前面可能还有继承子句，直接找下一个 `{`。
            let Some(brace_rel) = masked[brace..].iter().position(|byte| *byte == b'{') else {
                continue;
            };
            let open = brace + brace_rel;
            if let Some(close) = matching_bracket(masked, open, b'{', b'}') {
                ranges.push((open, close));
                cursor = close;
            }
        }
        ranges
    }

    /// `struct` 体里 `build()` 的方法体。
    fn build_method_bodies(masked: &[u8], body: (usize, usize)) -> Vec<(usize, usize)> {
        let mut ranges = Vec::new();
        let mut cursor = body.0;
        while cursor + "build".len() < body.1 {
            let Some(rel) = find_bytes(&masked[cursor..body.1], b"build") else {
                break;
            };
            let at = cursor + rel;
            cursor = at + "build".len();
            if at > 0 && (id_scan_ident_byte(masked[at - 1]) || masked[at - 1] == b'.') {
                continue;
            }
            let paren = skip_whitespace(masked, cursor);
            if masked.get(paren) != Some(&b'(') {
                continue;
            }
            let Some(close_paren) = matching_bracket(masked, paren, b'(', b')') else {
                continue;
            };
            let brace = skip_whitespace(masked, close_paren + 1);
            if masked.get(brace) != Some(&b'{') {
                continue;
            }
            let Some(close_brace) = matching_bracket(masked, brace, b'{', b'}') else {
                continue;
            };
            ranges.push((brace, close_brace));
            cursor = close_brace;
        }
        ranges
    }

    /// `@Builder` / `@LocalBuilder` / `@Extend` / `@Styles` / `@AnimatableExtend` 的函数体。
    fn decorator_body_ranges(masked: &[u8]) -> Vec<(usize, usize)> {
        const NAMES: [&str; 5] = [
            "@Builder",
            "@LocalBuilder",
            "@Extend",
            "@Styles",
            "@AnimatableExtend",
        ];
        let mut ranges = Vec::new();
        for name in NAMES {
            let mut cursor = 0usize;
            while cursor + name.len() <= masked.len() {
                let Some(rel) = find_bytes(&masked[cursor..], name.as_bytes()) else {
                    break;
                };
                let at = cursor + rel;
                cursor = at + name.len();
                // 装饰器自己的参数表先跳过（`@Extend(Text) function f() {`）。
                let mut next = skip_whitespace(masked, cursor);
                if masked.get(next) == Some(&b'(') {
                    let Some(close) = matching_bracket(masked, next, b'(', b')') else {
                        continue;
                    };
                    next = close + 1;
                }
                // 形参表。
                let Some(paren_rel) = masked[next..].iter().position(|byte| *byte == b'(') else {
                    continue;
                };
                let paren = next + paren_rel;
                let Some(close_paren) = matching_bracket(masked, paren, b'(', b')') else {
                    continue;
                };
                let brace = skip_whitespace(masked, close_paren + 1);
                if masked.get(brace) != Some(&b'{') {
                    continue;
                }
                let Some(close_brace) = matching_bracket(masked, brace, b'{', b'}') else {
                    continue;
                };
                ranges.push((brace, close_brace));
                cursor = close_brace;
            }
        }
        ranges
    }

    /// 参考侧走 `addComponentAttr` 的全部区间，去重后按起点排序（被外层包含的区间不重复扫）。
    fn component_bodies(masked: &[u8]) -> Vec<(usize, usize)> {
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for body in struct_body_ranges(masked) {
            ranges.extend(build_method_bodies(masked, body));
        }
        ranges.extend(decorator_body_ranges(masked));
        ranges.sort_unstable();
        let mut kept: Vec<(usize, usize)> = Vec::new();
        for (start, end) in ranges {
            if kept
                .iter()
                .any(|(outer, inner)| *outer <= start && end <= *inner)
            {
                continue;
            }
            kept.push((start, end));
        }
        kept
    }

    fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        if needle.is_empty() || haystack.len() < needle.len() {
            return None;
        }
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    /// `[from, to)` 内的 `.id('<字面量>')`，按源码顺序。
    fn id_attr_sites(source: &str, masked: &[u8], from: usize, to: usize) -> Vec<IdAttrSite> {
        let mut sites = Vec::new();
        let mut cursor = from;
        while cursor < to {
            let Some(rel) = masked[cursor..to].iter().position(|byte| *byte == b'.') else {
                break;
            };
            let dot = cursor + rel;
            cursor = dot + 1;
            // `..`（展开）/ 数字字面量里的点不算。
            if dot > 0 && (masked[dot - 1] == b'.' || masked[dot - 1].is_ascii_digit()) {
                continue;
            }
            let name = skip_whitespace(masked, dot + 1);
            if masked.get(name..name + 2) != Some(&b"id"[..]) {
                continue;
            }
            if masked
                .get(name + 2)
                .is_some_and(|byte| id_scan_ident_byte(*byte))
            {
                continue;
            }
            let paren = skip_whitespace(masked, name + 2);
            if masked.get(paren) != Some(&b'(') {
                continue;
            }
            let Some(close_paren) = matching_bracket(masked, paren, b'(', b')') else {
                continue;
            };
            // 第一个实参必须是字符串字面量（`isStringLiteral(e.arguments[0])`）。
            let quote = skip_whitespace(masked, paren + 1);
            let quote_byte = match masked.get(quote) {
                Some(&byte) if byte == b'\'' || byte == b'"' => byte,
                _ => continue,
            };
            let Some(close_rel) = masked[quote + 1..close_paren]
                .iter()
                .position(|byte| *byte == quote_byte)
            else {
                continue;
            };
            let close_quote = quote + 1 + close_rel;
            // 字面量之后只能是 `,`（还有别的实参）或 `)`。
            let after = skip_whitespace(masked, close_quote + 1);
            match masked.get(after) {
                Some(&b',') | Some(&b')') => {}
                _ => continue,
            }
            sites.push(IdAttrSite {
                dot,
                anchor: dot + 1,
                name_start: name,
                id: cook_string(&source[quote + 1..close_quote]),
                end: close_paren + 1,
            });
            cursor = close_paren + 1;
        }
        sites
    }

    /// 两次 `.id()` 之间是否只是同一条属性链的其它属性（`.fontSize(12)` 之类）。
    fn gap_is_attribute_chain(gap: &[u8]) -> bool {
        let mut cursor = skip_whitespace(gap, 0);
        let mut steps = 0usize;
        while cursor < gap.len() {
            if gap[cursor] != b'.' {
                return false;
            }
            cursor = skip_whitespace(gap, cursor + 1);
            let start = cursor;
            while cursor < gap.len() && id_scan_ident_byte(gap[cursor]) {
                cursor += 1;
            }
            if cursor == start {
                return false;
            }
            cursor = skip_whitespace(gap, cursor);
            if gap.get(cursor) == Some(&b'(') {
                match matching_bracket(gap, cursor, b'(', b')') {
                    Some(close) => cursor = skip_whitespace(gap, close + 1),
                    None => return false,
                }
            }
            steps += 1;
        }
        steps > 0
    }

    fn id_attr_chains(source: &str, masked: &[u8], from: usize, to: usize) -> Vec<Vec<IdAttrSite>> {
        let mut chains: Vec<Vec<IdAttrSite>> = Vec::new();
        for site in id_attr_sites(source, masked, from, to) {
            let join = match chains.last().and_then(|chain| chain.last()) {
                Some(previous) => gap_is_attribute_chain(&masked[previous.end..site.dot]),
                None => false,
            };
            if join {
                if let Some(chain) = chains.last_mut() {
                    chain.push(site);
                }
            } else {
                chains.push(vec![site]);
            }
        }
        chains
    }

    /// JS 字符串字面量的 `node.text`：去引号、按常见转义还原。
    fn cook_string(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut chars = raw.chars();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('0') => out.push('\0'),
                Some('b') => out.push('\u{8}'),
                Some('f') => out.push('\u{c}'),
                Some('v') => out.push('\u{b}'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        }
        out
    }

    #[cfg(test)]
    mod member_rule_tests {
        use super::*;

        const PATH: &str = "ets/src/main/ets/pages/Index.ets";

        fn decorators(list: &[&str]) -> Vec<String> {
            list.iter().map(|text| text.to_string()).collect()
        }

        // ---- ① forbiddenUseStateType ----

        #[test]
        fn forbidden_state_type_covers_all_twenty_four_names() {
            assert_eq!(FORBIDDEN_USE_STATE_TYPE.len(), 24);
            for name in FORBIDDEN_USE_STATE_TYPE {
                let (code, message) =
                    forbidden_use_state_type_error(&decorators(&["@State"]), "holder", Some(name))
                        .unwrap_or_else(|| panic!("{name} 该命中"));
                assert_eq!(code, "10905308");
                assert_eq!(
                    message,
                    format!("The '@State' property 'holder' cannot be a '{name}' object.")
                );
            }
        }

        #[test]
        fn forbidden_state_type_quotes_the_written_decorator_name() {
            // 消息里的装饰器是 `getText().replace(/\(.*\)$/,"")` 之后的原文（仍带 `@`）。
            let (_, message) =
                forbidden_use_state_type_error(&decorators(&["@Prop('k')"]), "p", Some("Scroller"))
                    .unwrap();
            assert_eq!(
                message,
                "The '@Prop' property 'p' cannot be a 'Scroller' object."
            );
        }

        #[test]
        fn watch_and_require_short_circuit_the_forbidden_check() {
            assert_eq!(
                forbidden_use_state_type_error(
                    &decorators(&["@Watch('cb')"]),
                    "s",
                    Some("Scroller")
                ),
                None
            );
            assert_eq!(
                forbidden_use_state_type_error(&decorators(&["@Require"]), "s", Some("Scroller")),
                None
            );
            // 短路只作用于那一层装饰器：`@Watch` 后面的 `@State` 照报。
            let (_, message) = forbidden_use_state_type_error(
                &decorators(&["@Watch('cb')", "@State"]),
                "s",
                Some("Scroller"),
            )
            .unwrap();
            assert_eq!(
                message,
                "The '@State' property 's' cannot be a 'Scroller' object."
            );
        }

        #[test]
        fn a_type_that_is_not_a_type_reference_is_not_judged() {
            // `Scroller | undefined` / `Array<Scroller>` / `number`：参考侧 `!isTypeReferenceNode`
            // 就短路，调用方对这些形状传 None。
            assert_eq!(
                forbidden_use_state_type_error(&decorators(&["@State"]), "s", None),
                None
            );
            assert_eq!(
                forbidden_use_state_type_error(&decorators(&["@State"]), "s", Some("number")),
                None
            );
            assert_eq!(
                forbidden_use_state_type_error(&decorators(&["@State"]), "s", Some("Array")),
                None
            );
        }

        #[test]
        fn a_member_without_decorators_is_not_judged() {
            assert_eq!(
                forbidden_use_state_type_error(&[], "s", Some("Scroller")),
                None
            );
        }

        #[test]
        fn the_forbidden_set_matches_the_bundle_verbatim() {
            // 24 个名字逐个对 `lib/component_map.js`@2990 的数组，顺序也照抄。
            assert_eq!(
                FORBIDDEN_USE_STATE_TYPE.as_slice(),
                &[
                    "Scroller",
                    "SwiperScroller",
                    "VideoController",
                    "WebController",
                    "CustomDialogController",
                    "SwiperController",
                    "TabsController",
                    "CalendarController",
                    "AbilityController",
                    "XComponentController",
                    "CanvasRenderingContext2D",
                    "CanvasGradient",
                    "ImageBitmap",
                    "ImageData",
                    "Path2D",
                    "RenderingContextSettings",
                    "OffscreenCanvasRenderingContext2D",
                    "PatternLockController",
                    "TextAreaController",
                    "TextInputController",
                    "TextTimerController",
                    "SearchController",
                    "RichEditorController",
                    "ArcSwiperController",
                ][..]
            );
        }

        // ---- ② 重复 `.id()` ----

        #[test]
        fn duplicate_id_reports_the_first_position() {
            let source = "struct A {\n  build() {\n    Column() {\n      Text().id('t')\n      Text().id('t')\n    }\n  }\n}\n";
            let found = duplicate_id_violations(source, PATH);
            assert_eq!(found.len(), 1);
            assert_eq!(
                found[0].1,
                format!("The current component id \"t\" is duplicate with {PATH}:4:14.")
            );
            let second = source.rfind("Text().id('t')").unwrap() + "Text().".len();
            assert_eq!(found[0].0, second);
        }

        #[test]
        fn the_same_id_reports_once_per_extra_occurrence() {
            let source = "struct A {\n  build() {\n    Column() {\n      Text().id('x')\n      Text().id('x')\n      Text().id('x')\n    }\n  }\n}\n";
            assert_eq!(duplicate_id_violations(source, PATH).len(), 2);
        }

        #[test]
        fn a_chain_is_walked_from_the_outside_in() {
            // 参考侧沿调用链由外向内（`addComponentAttr`@62738），同一条链上最后写的 `.id()` 先入表。
            let source =
            "struct A {\n  build() {\n    Column() {\n      Text().id('a').fontSize(12).id('a')\n    }\n  }\n}\n";
            let found = duplicate_id_violations(source, PATH);
            assert_eq!(found.len(), 1);
            assert_eq!(
                found[0].1,
                format!("The current component id \"a\" is duplicate with {PATH}:4:35.")
            );
            // 报的是链里靠前（先写、后访问）的那个，锚点落在它的 `id` 上。
            assert!(source[found[0].0..].starts_with("id('a')"));
        }

        #[test]
        fn a_variable_argument_is_not_an_id_attribute() {
            let source = "struct A {\n  build() {\n    Column() {\n      Text().id(name)\n      Text().id(name)\n    }\n  }\n}\n";
            assert!(duplicate_id_violations(source, PATH).is_empty());
        }

        #[test]
        fn an_id_outside_a_component_body_is_not_checked() {
            let source = "class A {\n  f() {\n    this.x.id('t')\n    this.y.id('t')\n  }\n}\n";
            assert!(duplicate_id_violations(source, PATH).is_empty());
        }

        #[test]
        fn a_comment_or_a_string_literal_does_not_count() {
            let source = "struct A {\n  build() {\n    Column() {\n      // Text().id('t')\n      Text().width(\".id('t')\").id('u')\n    }\n  }\n}\n";
            assert!(duplicate_id_violations(source, PATH).is_empty());
        }

        #[test]
        fn builder_bodies_are_scanned_too() {
            let source = "@Builder function cell() {\n  Text().id('c')\n  Text().id('c')\n}\n";
            assert_eq!(duplicate_id_violations(source, PATH).len(), 1);
        }

        #[test]
        fn ids_are_checked_per_file() {
            // 参考侧的逐文件来历是 `preprocessIdAttrs`（process_ui_syntax.js@4353）；
            // `hvolt` 的文件级处理各自建表，跨文件不累积。
            let source =
            "struct A {\n  build() {\n    Column() {\n      Text().id('shared')\n    }\n  }\n}\n";
            assert!(duplicate_id_violations(source, "a.ets").is_empty());
            assert!(duplicate_id_violations(source, "b.ets").is_empty());
        }

        #[test]
        fn the_table_reports_any_other_position() {
            let mut table = IdAttrTable::new();
            assert_eq!(table.record("t", "a.ets", 4, 14), None);
            // 同一坐标再访问一次（同一个节点重跑）不报：参考侧先比 `path`/`line`/`col` 的等值。
            assert_eq!(table.record("t", "a.ets", 4, 14), None);
            assert_eq!(
                table.record("t", "a.ets", 5, 14).as_deref(),
                Some("The current component id \"t\" is duplicate with a.ets:4:14.")
            );
            // 表本身是参照 `ID_ATTRS` 的进程级 Map：只要还是同一张表，换个 path 照样报。
            assert_eq!(
                table.record("t", "b.ets", 4, 14).as_deref(),
                Some("The current component id \"t\" is duplicate with a.ets:4:14.")
            );
        }

        #[test]
        fn the_string_value_is_cooked_the_way_node_text_is() {
            let source = "struct A {\n  build() {\n    Column() {\n      Text().id('a\\tb')\n      Text().id('a\\tb')\n    }\n  }\n}\n";
            let found = duplicate_id_violations(source, PATH);
            assert_eq!(found.len(), 1);
            assert!(found[0]
                .1
                .starts_with("The current component id \"a\tb\" is duplicate with "));
        }
    }
} // mod member_rules

#[cfg(test)]
mod member_equivalence {
    //! In-situ gate (ruled A): the member shapes this module emits are rebuilt by the direct
    //! constructors **in place of the parsed members inside the whole expanded file**, and both
    //! files go through the product writer (`ProgramLowering` + `write_program`, `debug = false`),
    //! so what is compared is the runtime-critical bytes and nothing else.
    //!
    //! In place of the parsed member means: the parsed expansion is the text arm, the rebuilt
    //! copy is the direct arm, and *only* the members this module's emitters produce are
    //! replaced — the constructor (its field assignments), `setInitiallyProvidedValue`,
    //! `updateStateVars` (their bodies are `emit_v1_field_init` / `emit_v1_initial_params` /
    //! `emit_v1_update_state_vars`), each field's declaration and accessors, and the
    //! `@CustomDialog` controller setter. Everything else stays as parsed.

    use super::*;
    use crate::aim::backend::abc::lower::ProgramLowering;
    use crate::aim::backend::abc::writer::write_program;
    use crate::build::stage::process_component_class::{
        constructor_aim, file_facts, initial_params_aim, update_state_vars_aim,
    };

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    fn abc_of(file: &aim::AimFile) -> Vec<u8> {
        let mut lowering = ProgramLowering::new();
        lowering.push(file, RECORD).expect("the AIM must lower");
        write_program(&lowering.finish().program).expect("the program must write")
    }

    fn options() -> crate::build::lower::ets_transpile::TranspileOptions<'static> {
        crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        }
    }

    /// The user's own expression text as AIM: a fragment parse of the source the field wrote,
    /// never of the generated text.
    fn user_expression(text: &str) -> Option<aim::Expression> {
        let source = format!("const __v = ({text});");
        let file = crate::build::lower::staged_text::lower(&source)?;
        let aim::Statement::Declaration(aim::Declaration::Variable(variable)) =
            file.statements.into_iter().next()?
        else {
            return None;
        };
        variable.declarations.into_iter().next()?.init
    }

    /// The identity a class member answers to: its key and the variant (methods also their kind,
    /// so a field's `get x` / `set x` never collide with a method named `x`).
    fn member_tag(member: &aim::ClassElement) -> Option<(String, &'static str)> {
        match member {
            aim::ClassElement::Property(property) => Some((property.key.clone(), "property")),
            aim::ClassElement::Method(method) => {
                let kind = match method.kind {
                    aim::MethodKind::Constructor => "constructor",
                    aim::MethodKind::Get => "get",
                    aim::MethodKind::Set => "set",
                    aim::MethodKind::Method => "method",
                };
                Some((method.key.clone(), kind))
            }
            _ => None,
        }
    }

    /// The class a component's name answers to (bare, or behind `export`).
    fn class_of<'a>(
        statements: &'a mut [aim::Statement],
        name: &str,
    ) -> Option<&'a mut aim::ClassDeclaration> {
        let index = statements.iter().position(|statement| match statement {
            aim::Statement::Declaration(aim::Declaration::Class(class)) => class.name == name,
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                matches!(
                    export.declaration.as_deref(),
                    Some(aim::Declaration::Class(class)) if class.name == name
                )
            }
            _ => false,
        })?;
        match &mut statements[index] {
            aim::Statement::Declaration(aim::Declaration::Class(class)) => Some(class),
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                match export.declaration.as_deref_mut() {
                    Some(aim::Declaration::Class(class)) => Some(class),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// One class's member replacements: the parsed members the direct constructors answer to.
    fn class_replacements(
        comp: &ComponentInfo,
        local: &crate::build::stage::process_component_class::FileFacts,
        expressions: Expressions<'_>,
        counts: &mut Counts,
    ) -> Option<std::collections::HashMap<(String, &'static str), aim::ClassElement>> {
        let mut replacements: std::collections::HashMap<(String, &'static str), aim::ClassElement> =
            std::collections::HashMap::new();
        for field in &comp.fields {
            if custom_decorator_member(field) {
                counts.custom += 1;
            }
            let elements = field_elements_aim(field, local, expressions)?;
            for element in elements {
                match member_tag(&element) {
                    Some((key, kind)) => {
                        match kind {
                            "property" => counts.declarations += 1,
                            _ => counts.accessors += 1,
                        }
                        replacements.insert((key, kind), element);
                    }
                    None => return None,
                }
            }
            counts.fields += 1;
            if let Some(setter) = controller_set_aim(comp, field) {
                counts.setters += 1;
                let element = aim::ClassElement::Method(setter);
                replacements.insert(member_tag(&element)?, element);
            }
        }
        let lifecycle = [
            aim::ClassElement::Method(constructor_aim(comp, local, expressions)),
            aim::ClassElement::Method(initial_params_aim(comp, expressions)),
            aim::ClassElement::Method(update_state_vars_aim(comp)),
        ];
        for element in lifecycle {
            counts.lifecycle += 1;
            replacements.insert(member_tag(&element)?, element);
        }
        Some(replacements)
    }

    #[derive(Default)]
    struct Counts {
        fixtures: usize,
        components: usize,
        fields: usize,
        declarations: usize,
        accessors: usize,
        setters: usize,
        lifecycle: usize,
        custom: usize,
        skipped: usize,
    }

    #[test]
    fn the_member_shapes_match_the_emitter_in_situ() {
        let mut counts = Counts::default();
        let mut compared = 0usize;
        let mut refused: Vec<String> = Vec::new();
        let mut mismatched: Vec<String> = Vec::new();
        let mut entries = std::fs::read_dir("fixtures")
            .expect("the fixtures directory")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        entries.sort();
        for dir in entries {
            let Ok(source) = std::fs::read_to_string(dir.join("input.ets")) else {
                continue;
            };
            let Ok(file) = crate::build::lower::ets_component::read_component_file(&source, &[])
            else {
                continue;
            };
            if file.components.is_empty() {
                continue;
            }
            let Ok(text) =
                crate::build::lower::ets_component::expand_component_file(&source, &options())
            else {
                counts.skipped += 1;
                continue;
            };
            let Some(arm) = crate::build::lower::staged_text::lower(&text) else {
                counts.skipped += 1;
                continue;
            };
            let local = file_facts(&source);
            let expressions = |value: &str| user_expression(value);
            let mut rebuilt = arm.clone();
            let mut refused_here = false;
            for comp in &file.components {
                let protocol = crate::build::stage::utils::protocol_for(
                    comp,
                    crate::build::stage::utils::V1_PROTOCOL,
                );
                if protocol.v2 || comp.name.is_empty() {
                    continue;
                }
                let Some(replacements) =
                    class_replacements(comp, &local, &expressions, &mut counts)
                else {
                    refused_here = true;
                    refused.push(format!("{}: {} (member)", dir.display(), comp.name));
                    continue;
                };
                let Some(class) = class_of(&mut rebuilt.statements, &comp.name) else {
                    refused_here = true;
                    refused.push(format!("{}: {} (no class)", dir.display(), comp.name));
                    continue;
                };
                let mut replaced = 0usize;
                let mut replacements = replacements;
                for member in class.members.iter_mut() {
                    let Some(tag) = member_tag(member) else {
                        continue;
                    };
                    if let Some(replacement) = replacements.remove(&tag) {
                        *member = replacement;
                        replaced += 1;
                    }
                }
                if replaced == 0 {
                    refused_here = true;
                    refused.push(format!("{}: {} (no member)", dir.display(), comp.name));
                    continue;
                }
                counts.components += 1;
            }
            counts.fixtures += 1;
            if refused_here {
                continue;
            }
            compared += 1;
            if abc_of(&arm) != abc_of(&rebuilt) {
                mismatched.push(dir.display().to_string());
            }
        }
        println!(
            "AIM-MEMBER fixtures={} components={} compared={} skipped={} fields={} declarations={} accessors={} setters={} lifecycle={} custom={} refused={refused:?} mismatched={mismatched:?}",
            counts.fixtures,
            counts.components,
            compared,
            counts.skipped,
            counts.fields,
            counts.declarations,
            counts.accessors,
            counts.setters,
            counts.lifecycle,
            counts.custom,
        );
        assert!(
            mismatched.is_empty(),
            "{} mismatched: {mismatched:?}",
            mismatched.len()
        );
        assert!(refused.is_empty(), "{} refused: {refused:?}", refused.len());
        assert!(compared >= 500, "only {compared} component files compared");
        assert!(counts.fields > 0 && counts.declarations > 0 && counts.accessors > 0);
    }

    /// The branches the corpus may not carry, held to the emitter on their own text: the
    /// declaration, both accessors and the controller setter come out byte-identical.
    #[test]
    fn the_uncommon_member_shapes_match_the_emitter() {
        let local = file_facts("class A {}\n");
        let expressions = |value: &str| user_expression(value);
        let source = "@CustomDialog\n@Component\nstruct D {\n  @State count: number = 0;\n  @BuilderParam extra?: () => void;\n  static total: number = 1;\n  readonly plain: string = 'p';\n  ctrl: CustomDialogController;\n}\n";
        let mut file = crate::build::lower::ets_component::read_component_file(source, &[])
            .expect("the source must read");
        let comp = file.components.remove(0);
        assert!(comp.is_dialog);
        let mut text = String::new();
        crate::build::stage::process_component_class::emit_class(
            &mut text,
            &comp,
            crate::build::stage::utils::V1_PROTOCOL,
            &local,
        )
        .expect("the class must emit");
        let parsed = crate::build::lower::staged_text::lower(&text).expect("emitter text lowers");
        let mut rebuilt = parsed.clone();
        let class = class_of(&mut rebuilt.statements, &comp.name).expect("the class");
        let mut replacements = std::collections::HashMap::new();
        let mut counts = Counts::default();
        replacements.extend(
            class_replacements(&comp, &local, &expressions, &mut counts).expect("no refusal"),
        );
        let mut replaced = 0usize;
        for member in class.members.iter_mut() {
            let Some(tag) = member_tag(member) else {
                continue;
            };
            if let Some(replacement) = replacements.remove(&tag) {
                *member = replacement;
                replaced += 1;
            }
        }
        assert!(replaced >= 8, "only {replaced} members replaced");
        assert_eq!(abc_of(&parsed), abc_of(&rebuilt));
        assert_eq!(counts.setters, 1, "the dialog declares a controller setter");
        assert_eq!(counts.custom, 0);
    }
}
