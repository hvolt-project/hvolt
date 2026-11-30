//! Printing a component: the class skeleton a source struct becomes.
//!
//! The backstore and accessor printers are exercised by their own tests but not yet by a
//! caller: assembling them into a whole class needs the lifecycle members and the `build()`
//! frames, which are printed elsewhere. Remove this allowance when `print_component` lands.
#![allow(dead_code)]
//!
//! A member's backstore declaration and its accessor are the first slice. Each piece is
//! printed from the facts `aim::StateField` carries -- the class comes from `declared_as` when
//! construction and declaration disagree, the modifier list from the source's own words with
//! V1's `private` default applied here rather than baked in at lowering.

use crate::aim::node as aim;

/// The class name for a backstore kind, spelled as the runtime declares it.
pub(crate) fn backstore_class(kind: aim::BackstoreKind) -> &'static str {
    use aim::BackstoreKind::*;
    match kind {
        ObservedPropertySimplePU => "ObservedPropertySimplePU",
        ObservedPropertyObjectPU => "ObservedPropertyObjectPU",
        ObservedPropertyAbstractPU => "ObservedPropertyAbstractPU",
        SynchedPropertySimpleOneWayPU => "SynchedPropertySimpleOneWayPU",
        SynchedPropertySimpleTwoWayPU => "SynchedPropertySimpleTwoWayPU",
        SynchedPropertyObjectOneWayPU => "SynchedPropertyObjectOneWayPU",
        SynchedPropertyObjectTwoWayPU => "SynchedPropertyObjectTwoWayPU",
        SynchedPropertyNesedObjectPU => "SynchedPropertyNesedObjectPU",
        CreateStorageLink => "createStorageLink",
        CreateStorageProp => "createStorageProp",
        CreateLocalStorageLink => "createLocalStorageLink",
        CreateLocalStorageProp => "createLocalStorageProp",
        InitializeConsume => "initializeConsume",
    }
}

/// The accessibility to print on a backstore.
///
/// V1 defaults to `private` when the source wrote none
/// (`concatenateDecoratorsAndModifiers(undefined, s || [private])`); V2 keeps exactly what the
/// source wrote. The default lives here, at print time, because lowering must not lose the
/// difference between "the source said private" and "the source said nothing".
pub(crate) fn accessibility_prefix(field: &aim::StateField) -> String {
    match field.accessibility.as_deref() {
        Some(word) => format!("{word} "),
        // A member the source wrote `readonly` and gave no accessibility keeps none: the
        // emitter's `accessibility_prefix` returns an empty string for that case, because
        // `readonly` already reads as a modifier and `private readonly` would be a claim the
        // source did not make (measured: `fixtures/readonly-member`).
        None if field.is_readonly => String::new(),
        None => "private ".to_string(),
    }
}

/// The declared type, defaulting to `Object` when the source wrote none.
pub(crate) fn type_text(field: &aim::StateField) -> &str {
    field
        .type_annotation
        .as_ref()
        .map(|annotation| annotation.raw.as_str())
        .unwrap_or("Object")
}

/// One decorated member's backstore declaration.
///
/// A `LocalStorage` backstore is a factory call carrying the key on the declaration and the
/// declared type as its generic argument (`createLocalStroageCallExpression`); every other form
/// is a bare typed field.
pub(crate) fn print_backstore(field: &aim::StateField) -> Option<String> {
    let backstore = field.backstore.as_ref()?;
    let class = backstore
        .declared_as
        .unwrap_or(backstore.kind);
    let class = backstore_class(class);
    let name = &field.name;
    let ty = type_text(field);
    let access = format!(
        "{}{}",
        accessibility_prefix(field),
        if field.is_readonly { "readonly " } else { "" }
    );
    let optional = if field.is_optional { "?" } else { "" };
    let call = match backstore.kind {
        aim::BackstoreKind::CreateLocalStorageLink | aim::BackstoreKind::CreateLocalStorageProp => {
            field.key.as_ref().map(|key| {
                let maker = backstore_class(backstore.kind);
                let generic = field
                    .type_annotation
                    .as_ref()
                    .map(|annotation| format!("<{}>", annotation.raw))
                    .unwrap_or_default();
                format!(
                    " = this.{maker}{generic}({key}, {}, \"{name}\")",
                    field.initial.as_deref().unwrap_or("undefined")
                )
            })
        }
        _ => None,
    };
    Some(match call {
        Some(call) => format!("    {access}__{name}{optional}: {class}<{ty}>{call};\n"),
        None => format!("    {access}__{name}{optional}: {class}<{ty}>;\n"),
    })
}

/// The accessor pair behind a backstore: `get` always, `set` unless the decorator is immutable.
pub(crate) fn print_accessor(field: &aim::StateField) -> Option<String> {
    let accessor = field.accessor.as_ref()?;
    let name = &field.name;
    let ty = type_text(field);
    let mut out = format!("    get {name}() {{\n        return this.__{name}.get();\n    }}\n");
    if accessor.has_setter {
        out.push_str(&format!(
            "    set {name}(newValue: {ty}) {{\n        this.__{name}.set(newValue);\n    }}\n"
        ));
    }
    Some(out)
}

/// A member with no backstore: a plain field, or a `@BuilderParam`.
///
/// `None` when the member is decorated and therefore belongs to `print_backstore` instead.
/// The `private` default applies here too -- `accessibility_prefix` is the one place that rule
/// lives, and the emitter applies it to plain members as well as backstores.
pub(crate) fn print_plain_field(field: &aim::StateField) -> Option<String> {
    if field.backstore.is_some() {
        return None;
    }
    let name = &field.name;
    // A builder parameter is a callable the parent supplies; the reference declares it as a
    // bare `__<name>` with no type and no initializer, and calls it bound.
    if field.decorators.iter().any(|d| d.name == "BuilderParam") {
        return Some(format!(
            "    private __{name}{};\n",
            if field.is_optional { "?" } else { "" }
        ));
    }
    // An ordinary field is declared without an initializer -- the constructor sets it -- and
    // keeps the type, the `?` and the `readonly` the source wrote.
    let access = accessibility_prefix(field);
    // A plain member with no declared type prints none: `type_annotation()` returns an empty
    // string rather than defaulting to `: Object`, which is a backstore rule only (measured:
    // `fixtures/func-expression`, `private tick;`).
    let ty = field
        .type_annotation
        .as_ref()
        .map(|annotation| format!(": {}", annotation.raw))
        .unwrap_or_default();
    Some(format!(
        "    {access}{}{name}{}{ty};\n",
        if field.is_readonly { "readonly " } else { "" },
        if field.is_optional { "?" } else { "" },
    ))
}

/// The whole declaration for one member: the backstore and accessor when it has one, the plain
/// form otherwise.
pub(crate) fn print_member(field: &aim::StateField) -> String {
    if let Some(backstore) = print_backstore(field) {
        let mut out = backstore;
        if let Some(accessor) = print_accessor(field) {
            out.push_str(&accessor);
        }
        return out;
    }
    print_plain_field(field).unwrap_or_default()
}

/// One frame as the emitter writes it: an `observeComponentCreation2` call whose body creates
/// the component, then the `pop` that closes it.
///
/// ```text
/// this.observeComponentCreation2((elmtId, isInitialRender) => {
///     Column.create();
/// }, Column);
/// Column.pop();
/// ```
///
/// The children go inside the creation body, before the closing brace, which is why the
/// recursion happens while that text is being built rather than after it.
fn print_frame(frame: &aim::Frame, depth: usize) -> String {
    let pad = "\t".repeat(depth);
    let view = &frame.view_class;
    let alloc = oxc_allocator::Allocator::default();
    let arguments: Vec<String> = frame
        .construct_params
        .iter()
        .map(|parameter| {
            crate::build::lower::ets_output::print_expression(
                &crate::aim::backend::expression::print_expression(&alloc, parameter),
            )
        })
        .collect();
    let mut out = format!(
        "{pad}this.observeComponentCreation2((elmtId, isInitialRender) => {{\n\
         {pad}\t{view}.create({});\n",
        arguments.join(", ")
    );
    for child in &frame.children {
        out.push_str(&print_frame(child, depth + 1));
    }
    out.push_str(&format!("{pad}}}, {view});\n{pad}{view}.pop();\n"));
    out
}

/// The `initialRender` method a V2 component renders through.
///
/// A component whose `build()` was not read has no frame; the emitter still writes the method,
/// with nothing in it.
pub(crate) fn print_initial_render(component: &aim::Component) -> String {
    let mut out = "\tinitialRender() {\n".to_string();
    if let Some(frame) = &component.build {
        out.push_str(&print_frame(frame, 2));
    }
    out.push_str("\t}\n");
    out
}

/// A complete class skeleton: the header, the lifecycle members, the fields, and the render
/// entry points.
///
/// This is the shape the emitter writes, read from its output for `PlainChildPassed`:
///
/// ```text
/// class PlainChildPassed extends ViewV2 {
/// 	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda, extraInfo) {
/// 		super(parent, elmtId, extraInfo);
/// 		this.plain = 0;
/// 		this.finalizeConstruction();
/// 	}
/// 	public resetStateVarsOnReuse(params: Object): void {}
/// 	plain: number;
/// 	initialRender() { ... }
/// 	rerender() { this.updateDirtyElements(); }
/// }
/// ```
///
/// The `initialRender` body is not written yet: it needs the build frames, which the front end
/// reads but the printer has no walker for. Everything above it is emitted.
pub(crate) fn print_component(component: &aim::Component) -> String {
    let base = match component.protocol {
        aim::ComponentProtocol::V1 => "ViewPU",
        aim::ComponentProtocol::V2 => "ViewV2",
    };
    let name = &component.name;
    let mut out = format!("class {name} extends {base} {{\n");
    out.push_str(&format!(
        "\tconstructor(parent, params, __localStorage, elmtId = -1, paramsLambda, extraInfo) {{\n\
         \t\tsuper(parent, elmtId, extraInfo);\n"
    ));
    for field in &component.fields {
        if let Some(initial) = &field.initial {
            out.push_str(&format!("\t\tthis.{} = {initial};\n", field.name));
        }
    }
    out.push_str("\t\tthis.finalizeConstruction();\n\t}\n");
    for member in &component.lifecycle {
        out.push_str(&print_lifecycle(member));
    }
    // The field declarations follow the constructor, as written.
    for field in &component.fields {
        for decorator in &field.decorators {
            out.push_str(&format!("\t@{}\n", decorator.name));
        }
        out.push_str(&format!(
            "\t{}{}{}: {};\n",
            if field.is_readonly { "readonly " } else { "" },
            field.name,
            if field.is_optional { "?" } else { "" },
            type_text(field),
        ));
    }
    out.push_str(&print_initial_render(component));
    out.push_str("\trerender() {\n\t\tthis.updateDirtyElements();\n\t}\n");
    out.push_str("}\n");
    out
}

/// A whole class skeleton: the header, and the members a V2 protocol keeps as written.
///
/// V2 changes the member rules rather than the structure: a field keeps the decorator the
/// source wrote and gets no accessibility default, so `@Local count: number;` stays as it was
/// read. The V1 printer above applies the opposite rules -- a backstore and a `private`
/// default -- which is why the protocol selects between them instead of one function guessing.
///
/// The lifecycle members, the constructor and `initialRender` are not printed here yet; this
/// is the header and the fields, which is what a comparison against the emitter's own output
/// can already hold to bytes.
pub(crate) fn print_component_header(component: &aim::Component) -> String {
    let base = match component.protocol {
        aim::ComponentProtocol::V1 => "ViewPU",
        aim::ComponentProtocol::V2 => "ViewV2",
    };
    let mut out = format!("class {} extends {base} {{\n", component.name);
    for field in &component.fields {
        for decorator in &field.decorators {
            out.push_str(&format!("\t@{}", decorator.name));
            if !decorator.arguments.is_empty() {
                // The argument is an AIM expression, so it prints through the same expression
                // printer every other node uses rather than being re-spelled here.
                let alloc = oxc_allocator::Allocator::default();
                let printed: Vec<String> = decorator
                    .arguments
                    .iter()
                    .map(|argument| {
                        crate::build::lower::ets_output::print_expression(
                            &crate::aim::backend::expression::print_expression(&alloc, argument),
                        )
                    })
                    .collect();
                out.push('(');
                out.push_str(&printed.join(", "));
                out.push(')');
            }
            out.push('\n');
        }
        out.push_str(&format!(
            "\t{}{}{}: {};\n",
            if field.is_readonly { "readonly " } else { "" },
            field.name,
            if field.is_optional { "?" } else { "" },
            type_text(field),
        ));
    }
    out.push_str("}\n");
    out
}

/// The signature each lifecycle member is emitted with.
///
/// The names and parameter lists are the emitter's, not this module's invention: every V1
/// class emits `setInitiallyProvidedValue(params: Object)`, `updateStateVars(params: Object)`,
/// `purgeVariableDependenciesOnElmtId(rmElmtId: number)` and `aboutToBeDeleted()`, and every
/// V2 class emits `resetStateVarsOnReuse(params: Object)`. A kind missing here has no
/// signature yet, which is why the printer returns `None` rather than guessing one.
fn lifecycle_signature(kind: aim::LifecycleKind) -> &'static str {
    use aim::LifecycleKind::*;
    match kind {
        SetInitiallyProvidedValue => "public setInitiallyProvidedValue(params: Object): void",
        UpdateStateVars => "public updateStateVars(params: Object)",
        PurgeVariableDependenciesOnElmtId => {
            "public purgeVariableDependenciesOnElmtId(rmElmtId: number): void"
        }
        AboutToBeDeleted => "public aboutToBeDeleted(): void",
        UpdateRecycleElmtId => "public updateRecycleElmtId(newElmtId: number): void",
        ResetStateVarsOnReuse => "public resetStateVarsOnReuse(params: Object): void",
        InitParam => "initParam()",
        ResetParam => "resetParam()",
        ResetConsumer => "resetConsumer()",
        ResetComputed => "resetComputed()",
        ResetMonitorsOnReuse => "resetMonitorsOnReuse()",
    }
}

/// One lifecycle member as a class method. An empty body prints `{}` on the same line, which is
/// what the emitter writes when the member has nothing to do.
pub(crate) fn print_lifecycle(member: &aim::LifecycleMember) -> String {
    let signature = lifecycle_signature(member.kind);
    match &member.body {
        Some(body) if !body.statements.is_empty() => {
            // `Codegen` prints a file or an expression, not a block on its own, so the body is
            // wrapped in a program with no header and printed through the same entry every
            // other output path uses.
            let alloc = oxc_allocator::Allocator::default();
            let block = crate::aim::backend::statement::print_block(&alloc, body);
            let program = oxc_ast::ast::Program {
                span: oxc_span::Span::default(),
                source_type: oxc_span::SourceType::ts(),
                source_text: "",
                comments: oxc_allocator::Vec::new_in(&alloc),
                hashbang: None,
                directives: oxc_allocator::Vec::new_in(&alloc),
                body: block.body,
                scope_id: std::cell::Cell::new(None),
            };
            let printed = crate::build::lower::ets_output::print_program(&program, "");
            let indented = printed
                .lines()
                .map(|line| format!("\t\t{line}\n"))
                .collect::<String>();
            format!("\t{signature} {{\n{indented}\t}}\n")
        }
        _ => format!("\t{signature} {{}}\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(name: &str, ty: &str, kind: aim::BackstoreKind, has_setter: bool) -> aim::StateField {
        aim::StateField {
            name: name.to_string(),
            type_annotation: Some(aim::TypeAnnotation {
                raw: ty.to_string(),
                span: oxc_span::Span::default(),
            }),
            decorators: Vec::new(),
            accessibility: None,
            is_readonly: false,
            is_optional: false,
            initial: None,
            key: None,
            backstore: Some(aim::Backstore {
                kind,
                declared_as: None,
                type_annotation: None,
                span: oxc_span::Span::default(),
            }),
            accessor: Some(aim::Accessor {
                has_setter,
                span: oxc_span::Span::default(),
            }),
            span: oxc_span::Span::default(),
        }
    }

    #[test]
    fn a_state_backstore_is_private_with_a_getter_and_a_setter() {
        let st = field("count", "number", aim::BackstoreKind::ObservedPropertySimplePU, true);
        assert_eq!(
            print_backstore(&st).expect("a backstore"),
            "    private __count: ObservedPropertySimplePU<number>;\n"
        );
        assert_eq!(
            print_accessor(&st).expect("an accessor"),
            "    get count() {\n        return this.__count.get();\n    }\n    \
             set count(newValue: number) {\n        this.__count.set(newValue);\n    }\n"
        );
    }

    #[test]
    fn an_immutable_member_has_no_setter() {
        let link = field("item", "Date", aim::BackstoreKind::SynchedPropertyNesedObjectPU, false);
        let printed = print_accessor(&link).expect("an accessor");
        assert!(!printed.contains("set item("), "{printed}");
    }

    #[test]
    fn a_declaration_that_differs_from_its_constructor_is_printed_as_declared() {
        let mut st = field("data", "Item", aim::BackstoreKind::SynchedPropertyObjectTwoWayPU, true);
        st.backstore.as_mut().expect("a backstore").declared_as =
            Some(aim::BackstoreKind::SynchedPropertySimpleOneWayPU);
        assert_eq!(
            print_backstore(&st).expect("a backstore"),
            "    private __data: SynchedPropertySimpleOneWayPU<Item>;\n"
        );
    }

    #[test]
    fn the_source_word_wins_over_the_default() {
        let mut st = field("shared", "number", aim::BackstoreKind::ObservedPropertySimplePU, true);
        st.accessibility = Some("public".to_string());
        assert_eq!(
            print_backstore(&st).expect("a backstore"),
            "    public __shared: ObservedPropertySimplePU<number>;\n"
        );
    }

    #[test]
    fn a_local_storage_member_carries_its_key_and_default() {
        let mut st = field("draft", "string", aim::BackstoreKind::CreateLocalStorageLink, true);
        st.key = Some("\"draft\"".to_string());
        st.initial = Some("\"\"".to_string());
        st.backstore.as_mut().expect("a backstore").declared_as =
            Some(aim::BackstoreKind::ObservedPropertyAbstractPU);
        assert_eq!(
            print_backstore(&st).expect("a backstore"),
            "    private __draft: ObservedPropertyAbstractPU<string> = \
             this.createLocalStorageLink<string>(\"draft\", \"\", \"draft\");\n"
        );
    }

    #[test]
    fn a_plain_member_has_no_backstore_to_print() {
        let mut st = field("plain", "number", aim::BackstoreKind::ObservedPropertySimplePU, true);
        st.backstore = None;
        st.accessor = None;
        assert!(print_backstore(&st).is_none());
        assert!(print_accessor(&st).is_none());
    }
}
