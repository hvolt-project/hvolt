// process stage: `process_struct_componentV2.js` — the `@ComponentV2` member shape.
//
// `StructInfo` (`process_struct_componentV2.js`, the module's export) classifies one struct's
// decorators: `isComponentV2`, `paramDecoratorMap` (`@Param`), `eventDecoratorMap` (`@Event`),
// `localDecoratorSet` (`@Local`), `providerDecoratorSet` (`@Provider`),
// `consumerDecoratorSet` (`@Consumer`), `builderParamDecoratorSet` (`@BuilderParam`). Every
// later stage reads that classification instead of re-reading the source, and
// `process_custom_component.js:546` picks the base class from it
// (`isComponentV2 ? STRUCT_PARENT : BASE_COMPONENT_NAME_PU`).
//
// The runtime method names a V2 class calls are in `constant_define.js`: `STRUCT_PARENT`
// (`ViewV2`), `INIT_PARAM` (`initParam`), `RESET_PARAM` (`resetParam`), `RESET_CONSUMER`
// (`resetConsumer`), `RESET_MONITORS_ON_REUSE` (`resetMonitorsOnReuse`). Because the base class
// does the observation, a V2 member keeps its decorators and gets no `__` backstore and no
// accessor: `resetStateVarsOnReuse` is the whole reuse hook, and `updateStateVars` exists only
// when the struct declares `@Param`.

use crate::build::stage::pre_define;
use crate::build::stage::process_component_class::{FileFacts};
use crate::build::stage::utils::{ComponentInfo, FieldInfo};

pub(crate) const STRUCT_PARENT: &str = "ViewV2";
pub(crate) const INIT_PARAM: &str = "initParam";
pub(crate) const RESET_PARAM: &str = "resetParam";
pub(crate) const RESET_CONSUMER: &str = "resetConsumer";
pub(crate) const RESET_MONITORS_ON_REUSE: &str = "resetMonitorsOnReuse";
pub(crate) const RESET_COMPUTED: &str = "resetComputed";






/// The parameter list of a function type written `(…) => …`, verbatim.
///
/// `getDefaultValueForEvent` reads `e.type.parameters` and only for a `FunctionTypeNode`, so a
/// named type alias (`OnChange`) or a union contributes nothing.
fn function_type_parameters(type_text: Option<&str>) -> Option<String> {
    let text = type_text?.trim();
    if !text.starts_with('(') {
        return None;
    }
    let close = crate::build::lex::matching_delimiter(text, 0)?;
    let rest = text[close + 1..].trim_start();
    if !rest.starts_with("=>") {
        return None;
    }
    Some(text[1..close].trim().to_string())
}

/// Where the `@Computed` getter for `name` stands in the source.
///
/// The getter is one of the struct's method texts; `method_offsets` gives it the same coordinate
/// the fields carry, so both kinds of reset statement sort against one another.
fn computed_getter_offset(comp: &ComponentInfo, name: &str) -> Option<usize> {
    for (index, text) in comp.methods.iter().enumerate() {
        if !is_getter_for(text, name) {
            continue;
        }
        if let Some(offset) = comp.method_offsets.get(index) {
            return Some(*offset);
        }
    }
    None
}

/// Whether this method text declares `get <name>(`, past any decorators and modifiers.
fn is_getter_for(text: &str, name: &str) -> bool {
    let tokens = crate::build::lex::tokenize(text);
    let mut index = 0usize;
    while index + 2 < tokens.len() {
        let token = &tokens[index];
        if token.is_punct('@') {
            index += 2;
            continue;
        }
        if token.kind == crate::build::lex::Kind::Ident
            && matches!(
                token.text,
                "private" | "public" | "protected" | "static" | "async"
            )
        {
            index += 1;
            continue;
        }
        break;
    }
    let is_get = tokens
        .get(index)
        .is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "get");
    let is_name = tokens
        .get(index + 1)
        .is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == name);
    let opens = tokens.get(index + 2).is_some_and(|t| t.is_punct('('));
    is_get && is_name && opens
}



#[cfg(test)]
mod tests {
    use super::{is_getter_for};



    /// The `@Computed` getter is located in the method list, past decorators and modifiers, so
    /// its `resetComputed` sorts at the getter's own source offset.
    #[test]
    fn a_getter_is_recognised_by_name() {
        assert!(is_getter_for(
            "@Computed\n  get doubled(): number {\n    return 1;\n  }",
            "doubled"
        ));
        assert!(is_getter_for(
            "private get total(): number { return 1; }",
            "total"
        ));
        assert!(!is_getter_for(
            "get doubled(): number { return 1; }",
            "other"
        ));
        assert!(!is_getter_for("helper(): number { return 1; }", "doubled"));
    }
}

// ============================================================================
// R7C rebuild (2026-12-07): the V2 AIM direct construction the L0 checkout lost.
// Shapes mirror the text emitters above statement for statement; the AIM-EXPAND
// gate judges the result at abc bytes.
// ============================================================================

use crate::aim::node as aim;
use crate::build::stage::process_component_class::{
    aim_assign, aim_binary, aim_block, aim_call, aim_expr, aim_ident, aim_if, aim_member,
    aim_method, aim_param, aim_param_typed, aim_span, aim_string, aim_this, aim_undefined,
    Expressions,
};

fn v2_super() -> aim::Expression {
    aim::Expression::Super(aim::Super { span: aim_span() })
}

fn v2_conditional(
    test: aim::Expression,
    consequent: aim::Expression,
    alternate: aim::Expression,
) -> aim::Expression {
    aim::Expression::Conditional(aim::ConditionalExpression {
        test: Box::new(test),
        consequent: Box::new(consequent),
        alternate: Box::new(alternate),
        span: aim_span(),
    })
}

fn v2_arrow(params: Vec<aim::Parameter>, body: aim::ArrowBody) -> aim::Expression {
    aim::Expression::Arrow(aim::ArrowFunctionExpression {
        params,
        return_type_facts: aim::TypeFacts::none(),
        body,
        is_async: false,
        span: aim_span(),
    })
}

fn v2_empty_arrow() -> aim::Expression {
    v2_arrow(Vec::new(), aim::ArrowBody::Block(aim_block(Vec::new())))
}

/// The V2 class shell (`emit_v2_class`'s head): `ViewV2` heritage, the `@ReusableV2`
/// decorator when the index carries it, members filled by the caller.
pub(crate) fn v2_class_aim(comp: &ComponentInfo) -> aim::ClassDeclaration {
    let mut decorators = Vec::new();
    if crate::build::compile::component_index::meta_of(&comp.name)
        .is_some_and(|meta| meta.is_reusable_v2)
    {
        decorators.push(aim::Decorator {
            name: "__ReusableV2_Inner_Decorator__".to_string(),
            arguments: Vec::new(),
            is_call: false,
            span: aim_span(),
        });
    }
    aim::ClassDeclaration {
        name: comp.name.clone(),
        extends: Some(aim_ident(STRUCT_PARENT)),
        type_facts: aim::TypeFacts::none(),
        members: Vec::new(),
        decorators,
        is_abstract: false,
        is_declare: false,
        directives: aim::DirectiveFlags::default(),
        span: aim_span(),
    }
}

/// One V2 field's constructor statements (`emit_v2_field_init`), as nodes.
fn v2_field_init_aim(f: &FieldInfo, expressions: Expressions<'_>) -> Vec<aim::Statement> {
    if f.is_static || f.has("Env") {
        return Vec::new();
    }
    let name = &f.name;
    let init_text = f.initial.as_deref().unwrap_or("undefined");
    let in_params = || aim_binary(aim_string(name), "in", aim_ident("params"));
    let params_name = || aim_member(aim_ident("params"), name);
    let this_name = || aim_member(aim_this(), name);
    if f.has("BuilderParam") {
        if let Some(init) = expressions(init_text) {
            return vec![aim_assign(
                this_name(),
                v2_conditional(in_params(), params_name(), init),
            )];
        }
    } else if f.has("Param") {
        if let Some(init) = expressions(init_text) {
            let test = aim_logical_params(in_params());
            return vec![aim_expr(aim_call(
                aim_member(aim_this(), INIT_PARAM),
                vec![aim_string(name), v2_conditional(test, params_name(), init)],
            ))];
        }
    } else if f.has("Event") {
        let default = match f.initial.as_deref() {
            Some(text) => expressions(text),
            None => Some(v2_empty_arrow()),
        };
        if let Some(default) = default {
            return vec![aim_assign(
                this_name(),
                v2_conditional(in_params(), params_name(), default),
            )];
        }
    } else if let Some(init) = expressions(init_text) {
        return vec![aim_assign(this_name(), init)];
    }
    Vec::new()
}

/// `(params && "<name>" in params)` — the guard the `@Param` init reads.
fn aim_logical_params(in_params: aim::Expression) -> aim::Expression {
    aim::Expression::Logical(aim::LogicalExpression {
        left: Box::new(aim_ident("params")),
        operator: "&&".to_string(),
        right: Box::new(in_params),
        span: aim_span(),
    })
}

/// The V2 constructor (`emit_v2_class`'s constructor block), as nodes.
pub(crate) fn v2_constructor_aim(
    comp: &ComponentInfo,
    expressions: Expressions<'_>,
) -> aim::MethodDefinition {
    let mut body = vec![aim_expr(aim_call(
        v2_super(),
        vec![
            aim_ident("parent"),
            aim_ident("elmtId"),
            aim_ident("extraInfo"),
        ],
    ))];
    for f in &comp.fields {
        body.extend(v2_field_init_aim(f, expressions));
    }
    body.push(aim_expr(aim_call(
        aim_member(aim_this(), pre_define::FINALIZE_CONSTRUCTION),
        Vec::new(),
    )));
    let mut method = aim_method(
        "constructor",
        vec![
            aim_param("parent"),
            aim_param("params"),
            aim_param("__localStorage"),
            {
                let mut parameter = aim_param("elmtId");
                parameter.default = Some(aim::Expression::Unary(aim::UnaryExpression {
                    operator: "-".to_string(),
                    argument: Box::new(crate::build::stage::process_component_class::aim_numeric(
                        "1",
                    )),
                    span: aim_span(),
                }));
                parameter
            },
            aim_param("paramsLambda"),
            aim_param("extraInfo"),
        ],
        body,
    );
    method.kind = aim::MethodKind::Constructor;
    method
}

/// The parameter list of a written `(name: type, …)` list, as parameters.
fn v2_typed_param_list(list: &str) -> Vec<aim::Parameter> {
    list.split(',')
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .map(|piece| match piece.split_once(':') {
            Some((name, ty)) => aim_param_typed(name.trim(), ty.trim()),
            None => aim_param(piece),
        })
        .collect()
}

/// `getDefaultValueForEvent(info, true)` (`event_reset_default`), as nodes: an empty
/// arrow whose parameter list is the declared function type's own.
fn event_reset_default_aim(type_text: Option<&str>) -> aim::Expression {
    let params = match function_type_parameters(type_text) {
        Some(parameters) if !parameters.is_empty() => v2_typed_param_list(&parameters),
        _ => Vec::new(),
    };
    v2_arrow(params, aim::ArrowBody::Block(aim_block(Vec::new())))
}

/// One field's line in `resetStateVarsOnReuse` (`v2_reset_statement`), as nodes.
fn v2_reset_statement_aim(
    f: &FieldInfo,
    expressions: Expressions<'_>,
) -> Option<(usize, aim::Statement)> {
    if f.is_static || f.has("Env") {
        return None;
    }
    let name = &f.name;
    let init_text = f.initial.as_deref().unwrap_or("undefined");
    let in_params = || aim_binary(aim_string(name), "in", aim_ident("params"));
    let params_name = || aim_member(aim_ident("params"), name);
    let this_name = || aim_member(aim_this(), name);
    let statement = if f.has("BuilderParam") {
        let init = expressions(init_text)?;
        aim_assign(
            this_name(),
            v2_conditional(in_params(), params_name(), init),
        )
    } else if f.has("Param") {
        let init = expressions(init_text)?;
        let test = aim_logical_params(in_params());
        aim_expr(aim_call(
            aim_member(aim_this(), RESET_PARAM),
            vec![aim_string(name), v2_conditional(test, params_name(), init)],
        ))
    } else if f.has("Event") {
        let default = match f.initial.as_deref() {
            Some(text) => expressions(text)?,
            None => event_reset_default_aim(f.type_text.as_deref()),
        };
        aim_assign(
            this_name(),
            v2_conditional(in_params(), params_name(), default),
        )
    } else if f.has("Consumer") {
        let init = expressions(init_text)?;
        aim_expr(aim_call(
            aim_member(aim_this(), RESET_CONSUMER),
            vec![aim_string(name), init],
        ))
    } else if !f.decorators.is_empty() {
        let init = expressions(init_text)?;
        aim_assign(this_name(), init)
    } else {
        return None;
    };
    Some((f.offset, statement))
}

/// `resetStateVarsOnReuse` (`emit_v2_reset_state_vars`), as nodes: the per-field
/// statements and the `@Computed` resets sort at their source offsets, the monitor
/// reset stays last.
pub(crate) fn v2_reset_state_vars_aim(
    comp: &ComponentInfo,
    expressions: Expressions<'_>,
) -> aim::MethodDefinition {
    let mut statements: Vec<(usize, aim::Statement)> = Vec::new();
    for f in &comp.fields {
        if let Some(pair) = v2_reset_statement_aim(f, expressions) {
            statements.push(pair);
        }
    }
    for name in &comp.computed {
        let offset = computed_getter_offset(comp, name).unwrap_or(usize::MAX);
        statements.push((
            offset,
            aim_expr(aim_call(
                aim_member(aim_this(), RESET_COMPUTED),
                vec![aim_string(name)],
            )),
        ));
    }
    statements.sort_by_key(|(offset, _)| *offset);
    let mut body: Vec<aim::Statement> = statements.into_iter().map(|(_, s)| s).collect();
    if comp.has_monitor {
        body.push(aim_expr(aim_call(
            aim_member(aim_this(), RESET_MONITORS_ON_REUSE),
            Vec::new(),
        )));
    }
    let mut method = aim_method(
        "resetStateVarsOnReuse",
        vec![aim_param_typed("params", "Object")],
        body,
    );
    method.accessibility = Some(aim::Accessibility::Public);
    method.return_type_facts =
        crate::build::stage::process_component_member::aim_type_position(Some("void")).0;
    method
}

fn v2_accessibility(text: &str) -> Option<aim::Accessibility> {
    match text {
        "public" => Some(aim::Accessibility::Public),
        "protected" => Some(aim::Accessibility::Protected),
        "private" => Some(aim::Accessibility::Private),
        _ => None,
    }
}

/// One V2 field declaration (`emit_v2_field_declaration`), as nodes: decorators stay
/// (except `@BuilderParam`), `@Param` without `@Once` reads `readonly`, a static member
/// keeps its initializer on the declaration.
pub(crate) fn v2_field_declaration_aim(
    f: &FieldInfo,
    expressions: Expressions<'_>,
) -> aim::ClassElement {
    let (type_facts, field_type, field_type_members) =
        crate::build::stage::process_component_member::aim_type_position(f.type_text.as_deref());
    if f.is_static {
        let init = expressions(f.initial.as_deref().unwrap_or("undefined"));
        return aim::ClassElement::Property(aim::PropertyDefinition {
            key: f.name.clone(),
            computed: false,
            type_facts,
            field_type,
            field_type_members,
            init,
            is_static: true,
            readonly: f.is_readonly,
            accessibility: f.accessibility.as_deref().and_then(v2_accessibility),
            optional: f.is_optional,
            definite: false,
            is_abstract: false,
            decorators: Vec::new(),
            span: aim_span(),
        });
    }
    let readonly = f.is_readonly || (f.has("Param") && !f.has("Once"));
    let decorators = f
        .decorator_texts
        .iter()
        .filter(|text| !text.contains("BuilderParam"))
        .filter_map(|text| {
            crate::build::stage::process_component_member::aim_decorator(text, expressions)
        })
        .collect();
    aim::ClassElement::Property(aim::PropertyDefinition {
        key: f.name.clone(),
        computed: false,
        type_facts,
        field_type,
        field_type_members,
        init: None,
        is_static: false,
        readonly,
        accessibility: f.accessibility.as_deref().and_then(v2_accessibility),
        optional: f.is_optional,
        definite: false,
        is_abstract: false,
        decorators,
        span: aim_span(),
    })
}

/// `updateStateVars` (`emit_v2_update_state_vars`, `@Param` structs only), as nodes.
pub(crate) fn v2_update_state_vars_aim(comp: &ComponentInfo) -> Option<aim::MethodDefinition> {
    let params: Vec<&FieldInfo> = comp.fields.iter().filter(|f| f.has("Param")).collect();
    if params.is_empty() {
        return None;
    }
    let mut body = vec![aim_if(
        aim_binary(aim_ident("params"), "===", aim_undefined()),
        vec![aim::Statement::Return(aim::ReturnStatement {
            argument: None,
            span: aim_span(),
        })],
    )];
    for f in params {
        body.push(aim_if(
            aim_binary(aim_string(&f.name), "in", aim_ident("params")),
            vec![aim_expr(aim_call(
                aim_member(aim_this(), "updateParam"),
                vec![
                    aim_string(&f.name),
                    aim_member(aim_ident("params"), &f.name),
                ],
            ))],
        ));
    }
    let mut method = aim_method("updateStateVars", vec![aim_param("params")], body);
    method.accessibility = Some(aim::Accessibility::Public);
    Some(method)
}
