use super::*;

// ---------------------------------------------------------------------------
// Literals and the fallback body
// ---------------------------------------------------------------------------

/// The widest `(level, slot)` pair the 4-bit `stlexvar` / `ldlexvar` encoding carries
/// (`op_imm1_4_imm2_4`).
const MAX_LEXVAR_4: u32 = 0xF;

/// The widest `(level, slot)` pair the 8-bit encoding carries (`op_imm1_8_imm2_8`); above it
/// `LexicalVar` switches to the `wide.` form (`compiler/core/pandagen.cpp:2043-2078`).
const MAX_LEXVAR_8: u32 = 0xFF;

/// `PUNCTUATOR_UNICODE_MAX`: the largest scalar value a `\u{...}` escape may name.
const MAX_CODE_POINT: u32 = 0x10_FFFF;

/// A JavaScript shift masks its count to five bits, so `1 << 33` is `1 << 1`
/// (`ecma262` `ShiftExpression`; the producer evaluates the constant the same way).
const SHIFT_COUNT_MASK: u32 = 31;

/// `U+2028` / `U+2029`: a template fragment ends its line at either of them, exactly as it
/// does at `LF` (`lexer/lexer.h:236-252`).
const LINE_SEPARATOR: char = '\u{2028}';
const PARAGRAPH_SEPARATOR: char = '\u{2029}';

/// A numeric literal's value, when it is an integer that fits `ldai`'s 32-bit immediate.
///
/// `raw` is the source spelling, so radix prefixes and digit separators have to be handled
/// here; `1.5` and `1e3` are floats and are refused (`to_digit` rejects `.` and `e`).
/// `ScriptFunction::FormalParamsLength()` (`ir/base/scriptFunction.cpp:28-40`): declared
/// parameters counted from the front, stopping at the first one that carries a default value
/// or a rest element. A destructuring parameter does not stop it.
pub(crate) fn formal_params_length(params: &[aim::Parameter]) -> usize {
    let mut length = 0;
    for parameter in params {
        if parameter.rest || parameter.default.is_some() {
            break;
        }
        length += 1;
    }
    length
}

/// `StoreLexicalVar` / `LoadLexicalVar` select their encoding by width
/// (`compiler/core/pandagen.cpp:2043-2078`): the pair of 4-bit immediates, the pair of 8-bit
/// ones, then the `wide.` form.
pub(in crate::aim::backend::abc::body) fn lexvar_encoding(
    store: bool,
    level: u32,
    slot: u32,
) -> (&'static str, &'static str) {
    match (
        store,
        level <= MAX_LEXVAR_4 && slot <= MAX_LEXVAR_4,
        level <= MAX_LEXVAR_8 && slot <= MAX_LEXVAR_8,
    ) {
        (true, true, _) => ("stlexvar", "op_imm1_4_imm2_4"),
        (false, true, _) => ("ldlexvar", "op_imm1_4_imm2_4"),
        (true, false, true) => ("stlexvar", "op_imm1_8_imm2_8"),
        (false, false, true) => ("ldlexvar", "op_imm1_8_imm2_8"),
        (true, false, false) => ("wide.stlexvar", "pref_op_imm1_16_imm2_16"),
        (false, false, false) => ("wide.ldlexvar", "pref_op_imm1_16_imm2_16"),
    }
}

// -- decorator transform helpers -------------------------------------------

/// The expression a decorator stands for.
///
/// `aim::Decorator` keeps the callee as text plus its arguments
/// (`frontend/declaration.rs:636-670`): a bare name is an identifier, a name with arguments is
/// a call, which is exactly the shape the transformer puts in the generated `let`
/// (`CreateVariableDeclarationForDecorators`, `parser/transformer/transformer.cpp:1355-1370`).
pub(in crate::aim::backend::abc::body) fn decorator_expression(
    decorator: &aim::Decorator,
) -> aim::Expression {
    let callee = identifier_expression(&decorator.name, decorator.span);
    if !decorator.is_call {
        return callee;
    }
    aim::Expression::Call(aim::CallExpression {
        callee: Box::new(callee),
        arguments: decorator
            .arguments
            .iter()
            .cloned()
            .map(aim::Argument::Expression)
            .collect(),
        optional: false,
        span: decorator.span,
    })
}

/// `CreateDecoratorTarget` (`transformer.cpp:1545-1554`): a static member's decorator receives
/// the class itself, an instance member's receives `Class.prototype`.
pub(in crate::aim::backend::abc::body) fn class_decorator_target(
    class: &aim::ClassDeclaration,
    is_static: bool,
    span: aim::AimSpan,
) -> aim::Expression {
    let reference = identifier_expression(&class.name, span);
    if is_static {
        return reference;
    }
    member_expression(reference, "prototype", span)
}

pub(in crate::aim::backend::abc::body) fn identifier_expression(
    name: &str,
    span: aim::AimSpan,
) -> aim::Expression {
    aim::Expression::Identifier(aim::Identifier {
        name: name.to_string(),
        span,
    })
}

pub(in crate::aim::backend::abc::body) fn string_expression(
    value: &str,
    span: aim::AimSpan,
) -> aim::Expression {
    aim::Expression::String(aim::StringLiteral {
        value: value.to_string(),
        span,
    })
}

pub(in crate::aim::backend::abc::body) fn member_expression(
    object: aim::Expression,
    property: &str,
    span: aim::AimSpan,
) -> aim::Expression {
    aim::Expression::StaticMember(aim::StaticMemberExpression {
        object: Box::new(object),
        property: property.to_string(),
        optional: false,
        span,
    })
}

pub(in crate::aim::backend::abc::body) fn call_expression(
    callee: aim::Expression,
    arguments: Vec<aim::Expression>,
    span: aim::AimSpan,
) -> aim::Expression {
    aim::Expression::Call(aim::CallExpression {
        callee: Box::new(callee),
        arguments: arguments
            .into_iter()
            .map(aim::Argument::Expression)
            .collect(),
        optional: false,
        span,
    })
}

pub(in crate::aim::backend::abc::body) fn logical_expression(
    left: aim::Expression,
    operator: &str,
    right: aim::Expression,
    span: aim::AimSpan,
) -> aim::Expression {
    aim::Expression::Logical(aim::LogicalExpression {
        left: Box::new(left),
        operator: operator.to_string(),
        right: Box::new(right),
        span,
    })
}

pub(in crate::aim::backend::abc::body) fn assignment_expression(
    left: aim::Expression,
    right: aim::Expression,
    span: aim::AimSpan,
) -> aim::Expression {
    aim::Expression::Assignment(aim::AssignmentExpression {
        left: aim::AssignmentTarget::Expression(Box::new(left)),
        operator: String::from("="),
        right: Box::new(right),
        span,
    })
}

/// Every variable the decorator transform puts in the module scope, in creation order, split
/// into the class aliases (a `var`, which the entry hoist stores `undefined` into) and the
/// `let` temporaries.
///
/// `CreateVariableDeclarationForDecorators` and `CreateClassAliasName` call
/// `CreateNewVariable`/`CreateUniqueName` in the transform's visit order
/// (`parser/transformer/transformer.cpp:545-552`, `:1347-1406`): the alias of a decorated class
/// first (its `DuringClass` is built before the body is visited, `:317-320`), then each
/// decorated member's decorator variables, then the class's own. `module_body` needs the whole
/// list before the first statement so the registers are numbered as the producer's
/// `FunctionRegScope` numbers them.
pub(in crate::aim::backend::abc::body) fn decorator_plan(
    statements: &[aim::Statement],
) -> (Vec<String>, Vec<String>) {
    let mut variables = Vec::new();
    let mut aliases = Vec::new();
    collect_decorator_plan(statements, &mut variables, &mut aliases);
    (variables, aliases)
}

fn collect_decorator_plan(
    statements: &[aim::Statement],
    variables: &mut Vec<String>,
    aliases: &mut Vec<String>,
) {
    for statement in statements {
        match statement {
            aim::Statement::Declaration(declaration) => {
                collect_declaration_plan(declaration, variables, aliases);
            }
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                if let Some(declaration) = &export.declaration {
                    collect_declaration_plan(declaration, variables, aliases);
                }
            }
            aim::Statement::Block(block) => {
                collect_decorator_plan(&block.statements, variables, aliases);
            }
            aim::Statement::If(statement) => {
                collect_decorator_plan(
                    std::slice::from_ref(&statement.consequent),
                    variables,
                    aliases,
                );
                if let Some(alternate) = &statement.alternate {
                    collect_decorator_plan(std::slice::from_ref(alternate), variables, aliases);
                }
            }
            aim::Statement::While(statement) => {
                collect_decorator_plan(std::slice::from_ref(&statement.body), variables, aliases);
            }
            aim::Statement::DoWhile(statement) => {
                collect_decorator_plan(std::slice::from_ref(&statement.body), variables, aliases);
            }
            aim::Statement::For(statement) => {
                collect_decorator_plan(std::slice::from_ref(&statement.body), variables, aliases);
            }
            aim::Statement::ForIn(statement) => {
                collect_decorator_plan(std::slice::from_ref(&statement.body), variables, aliases);
            }
            aim::Statement::ForOf(statement) => {
                collect_decorator_plan(std::slice::from_ref(&statement.body), variables, aliases);
            }
            aim::Statement::Labeled(statement) => {
                collect_decorator_plan(std::slice::from_ref(&statement.body), variables, aliases);
            }
            aim::Statement::Try(statement) => {
                collect_decorator_plan(&statement.block.statements, variables, aliases);
                if let Some(handler) = &statement.handler {
                    collect_decorator_plan(&handler.body.statements, variables, aliases);
                }
                if let Some(finalizer) = &statement.finalizer {
                    collect_decorator_plan(&finalizer.statements, variables, aliases);
                }
            }
            aim::Statement::Switch(statement) => {
                for case in &statement.cases {
                    collect_decorator_plan(&case.statements, variables, aliases);
                }
            }
            _ => {}
        }
    }
}

fn collect_declaration_plan(
    declaration: &aim::Declaration,
    variables: &mut Vec<String>,
    aliases: &mut Vec<String>,
) {
    let aim::Declaration::Class(class) = declaration else {
        return;
    };
    let decorated_member = class.members.iter().any(member_has_decorators);
    if class.decorators.is_empty() && !decorated_member {
        return;
    }
    // `CreateClassAliasName` runs for every decorated class before its body is visited
    // (`transformer.cpp:545-552`, called at `:317-320`).
    if !class.decorators.is_empty() {
        let name = next_decorator_name(variables);
        aliases.push(name);
    }
    for member in &class.members {
        match member {
            // `CreateVariableDeclarationForDecorators` declares one variable per decorator,
            // then `CreateMethodDecorators` one descriptor variable per decorator.
            aim::ClassElement::Method(method) => {
                for _ in &method.decorators {
                    next_decorator_name(variables);
                }
                for _ in &method.decorators {
                    next_decorator_name(variables);
                }
            }
            aim::ClassElement::Property(property) => {
                for _ in &property.decorators {
                    next_decorator_name(variables);
                }
            }
            aim::ClassElement::Accessor(accessor) => {
                for _ in &accessor.decorators {
                    next_decorator_name(variables);
                }
            }
            aim::ClassElement::StaticBlock(_) => {}
        }
    }
    for _ in &class.decorators {
        next_decorator_name(variables);
    }
}

fn next_decorator_name(variables: &mut Vec<String>) -> String {
    let name = format!("##var_{}", variables.len() + 1);
    variables.push(name.clone());
    name
}

pub(in crate::aim::backend::abc::body) fn member_has_decorators(
    member: &aim::ClassElement,
) -> bool {
    match member {
        aim::ClassElement::Method(method) => !method.decorators.is_empty(),
        aim::ClassElement::Property(property) => !property.decorators.is_empty(),
        aim::ClassElement::Accessor(accessor) => !accessor.decorators.is_empty(),
        aim::ClassElement::StaticBlock(_) => false,
    }
}

/// One module-scope binding `Hoisting::Hoist` visits at entry
/// (`compiler/base/hoisting.cpp:98-120`).
pub(in crate::aim::backend::abc::body) enum ModuleBinding {
    /// A function declaration: `definefunc` + store.
    Function {
        name: String,
        params: Vec<aim::Parameter>,
    },
    /// A `var` declaration: `ldundefined` + store.
    Var(String),
}

impl ModuleBinding {
    pub(in crate::aim::backend::abc::body) fn name(&self) -> &str {
        match self {
            ModuleBinding::Function { name, .. } => name,
            ModuleBinding::Var(name) => name,
        }
    }
}

/// Every binding the module scope hoists: the file's top-level function declarations and every
/// `var` at any depth (`var` is function-scoped, and here the function scope is the module).
///
/// A shape this walk does not enter is refused by the statement walk that follows it, so a
/// missed inner `var` cannot turn into a missing hoist: the body degrades instead.
pub(in crate::aim::backend::abc::body) fn module_hoisted(
    statements: &[aim::Statement],
) -> Result<Vec<ModuleBinding>, &'static str> {
    let mut out = Vec::new();
    collect_module_hoisted(statements, &mut out)?;
    // `namespace N { ... }` is rewritten by exactly the same transformer step as an enum
    // (`VisitTsModuleDeclaration`, `parser/transformer/transformer.cpp:2052-2066`, which calls
    // `CreateVariableDeclarationForTSEnumOrTSModule`, `:2099-2117`), so it also leaves a
    // binding behind whose kind is `var` when `Scope()->Parent() == nullptr` -- i.e. only for
    // a declaration that sits **directly** in the module body. `Hoisting::HoistVar`
    // (`compiler/base/hoisting.cpp:33-66`) then stores `undefined` into it at entry, before
    // the first source statement.
    for statement in statements {
        if let aim::Statement::Declaration(aim::Declaration::Namespace(namespace)) = statement {
            out.push(ModuleBinding::Var(namespace.name.clone()));
        }
    }
    Ok(out)
}

fn collect_module_hoisted(
    statements: &[aim::Statement],
    out: &mut Vec<ModuleBinding>,
) -> Result<(), &'static str> {
    for statement in statements {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Function(function)) => {
                if !function.is_declare {
                    out.push(ModuleBinding::Function {
                        name: function.name.clone(),
                        params: function.params.clone(),
                    });
                }
            }
            aim::Statement::Declaration(aim::Declaration::Variable(declaration)) => {
                if matches!(declaration.kind, aim::VariableKind::Var) {
                    for declarator in &declaration.declarations {
                        let aim::BindingPattern::Identifier(name) = &declarator.binding else {
                            return Err("variable-pattern");
                        };
                        out.push(ModuleBinding::Var(name.clone()));
                    }
                }
            }
            // The enum rewrite declares the binding with `var` when the declaration is at the
            // top level (`CreateVariableDeclarationForTSEnumOrTSModule`:
            // `Scope()->Parent() == nullptr ? VAR : LET`, `transformer.cpp:2113-2117`), so
            // `Hoisting::HoistVar` stores `undefined` into it before any statement runs
            // (`compiler/base/hoisting.cpp:33-66`).
            aim::Statement::Declaration(aim::Declaration::Enum(enumeration)) => {
                out.push(ModuleBinding::Var(enumeration.name.clone()));
            }
            // `export function f` / `export var x` are still FunctionDecl/VarDecl nodes, so
            // `Hoisting::Hoist` reaches them through the same `Bindings()` map -- an exported
            // declaration does not escape hoisting (`compiler/base/hoisting.cpp:66-123`).
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                match export.declaration.as_deref() {
                    Some(aim::Declaration::Function(function)) if !function.is_declare => {
                        out.push(ModuleBinding::Function {
                            name: function.name.clone(),
                            params: function.params.clone(),
                        });
                    }
                    Some(aim::Declaration::Variable(declaration)) => {
                        if matches!(declaration.kind, aim::VariableKind::Var) {
                            for declarator in &declaration.declarations {
                                let aim::BindingPattern::Identifier(name) = &declarator.binding
                                else {
                                    return Err("variable-pattern");
                                };
                                out.push(ModuleBinding::Var(name.clone()));
                            }
                        }
                    }
                    // `export enum` goes through the same rewrite as a top-level enum, and
                    // `CreateVariableDeclarationForTSEnumOrTSModule` wraps the synthesized
                    // declaration in the `ExportNamedDeclaration` the source already had
                    // (`parser/transformer/transformer.cpp:2107-2116`). The binder files the
                    // exported name as a `ModuleVariable` (`binder/scope.cpp:744-793`), so
                    // `Hoisting::HoistVar` (`compiler/base/hoisting.cpp:33-66`) writes
                    // `ldundefined` through the module variable at function entry and the
                    // declaration statement itself writes nothing.
                    Some(aim::Declaration::Enum(enumeration)) => {
                        out.push(ModuleBinding::Var(enumeration.name.clone()));
                    }
                    _ => {}
                }
            }
            aim::Statement::Block(block) => collect_module_hoisted(&block.statements, out)?,
            aim::Statement::If(statement) => {
                collect_module_hoisted(std::slice::from_ref(&*statement.consequent), out)?;
                if let Some(alternate) = statement.alternate.as_deref() {
                    collect_module_hoisted(std::slice::from_ref(alternate), out)?;
                }
            }
            aim::Statement::While(statement) => {
                collect_module_hoisted(std::slice::from_ref(&*statement.body), out)?;
            }
            aim::Statement::DoWhile(statement) => {
                collect_module_hoisted(std::slice::from_ref(&*statement.body), out)?;
            }
            aim::Statement::For(statement) => {
                if let Some(aim::ForInit::VariableDeclaration(declaration)) = &statement.init {
                    if matches!(declaration.kind, aim::VariableKind::Var) {
                        for declarator in &declaration.declarations {
                            let aim::BindingPattern::Identifier(name) = &declarator.binding else {
                                return Err("variable-pattern");
                            };
                            out.push(ModuleBinding::Var(name.clone()));
                        }
                    }
                }
                collect_module_hoisted(std::slice::from_ref(&*statement.body), out)?;
            }
            aim::Statement::ForIn(statement) => {
                collect_module_hoisted(std::slice::from_ref(&*statement.body), out)?;
            }
            aim::Statement::ForOf(statement) => {
                collect_module_hoisted(std::slice::from_ref(&*statement.body), out)?;
            }
            aim::Statement::Switch(statement) => {
                for case in &statement.cases {
                    collect_module_hoisted(&case.statements, out)?;
                }
            }
            aim::Statement::Labeled(statement) => {
                collect_module_hoisted(std::slice::from_ref(&*statement.body), out)?;
            }
            // A class declaration's body is a different scope, an expression statement holds
            // no declaration, and `try`/`with` are refused when the statement walk reaches
            // them.
            _ => {}
        }
    }
    Ok(())
}

/// The address of the AIM node a closure literal is, which is the key the record files its
/// method item under.
pub(in crate::aim::backend::abc::body) fn closure_node(
    expression: &aim::Expression,
) -> Option<usize> {
    match expression {
        aim::Expression::Function(function) => {
            Some(function as *const aim::FunctionExpression as usize)
        }
        aim::Expression::Arrow(arrow) => {
            Some(arrow as *const aim::ArrowFunctionExpression as usize)
        }
        _ => None,
    }
}

/// The declared parameters of a closure literal.
pub(in crate::aim::backend::abc::body) fn closure_params(
    expression: &aim::Expression,
) -> Option<&[aim::Parameter]> {
    match expression {
        aim::Expression::Function(function) => Some(&function.params),
        aim::Expression::Arrow(arrow) => Some(&arrow.params),
        _ => None,
    }
}

/// The **property name** a key expression contributes, per `Helpers::LiteralToPropName`
/// (`util/helpers.cpp:68-93`): an identifier keeps its name, a string literal contributes its
/// **value** (the AIM node keeps the source spelling, quotes included, so `{ "id": 1 }` must
/// enter the buffer as `string:"id"`, never with the quotes), and a number contributes its
/// decimal spelling. `ToNamedPropertyKey` (`compiler/core/pandagen.cpp:2197-2232`) and
/// `GetPropertyName` (`ir/expressions/objectExpression.cpp:455-467`) read the same value, so
/// the second-pass instruction operands use this name too.
pub(in crate::aim::backend::abc::body) fn property_name(spelling: &str) -> String {
    let bytes = spelling.as_bytes();
    if bytes.len() >= 2 {
        let quoted = (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'');
        if quoted {
            let inner = &spelling[1..spelling.len() - 1];
            // `Lexer::ScanStringUnicodePart` produced the value while parsing, and
            // `cook_template` replays that routine. A parsed AST cannot carry a spelling the
            // lexer would have rejected, so a malformed escape cannot occur here.
            if let Some(value) = cook_template(inner) {
                return value;
            }
        }
    }
    if bytes
        .first()
        .is_some_and(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.'))
    {
        if let Some(value) = parse_number(spelling) {
            if let Some(integer) = integer_of(value) {
                return integer.to_string();
            }
            return format!("{value}");
        }
    }
    spelling.to_string()
}

/// The literal a constant expression contributes to a literal buffer.
///
/// `util::Helpers::IsConstantExpr` is the producer's own test for what `CreateLiteral`
/// (`ir/expressions/objectExpression.cpp:1232-1263`) and `PandaGen::CreateArray`
/// (`compiler/core/pandagen.cpp:3474-3477`) accept; the three shapes here are the ones AIM
/// spells as literals and this file format encodes as `INTEGER` / `BOOL` / `STRING`. Every
/// other shape (a float, `null`, a template, a negative number) is refused rather than
/// encoded as a different tag than the producer's.
pub(in crate::aim::backend::abc::body) fn constant_literal(
    expression: &aim::Expression,
) -> Option<LiteralValue> {
    match expression {
        // `Helpers::IsConstantExpr` (`util/helpers.cpp:399-410`) counts the null literal, so a
        // `null` value is the value's own literal and goes into the buffer as a `NULLVALUE`
        // (`ir/expressions/objectExpression.cpp:232-238`).
        aim::Expression::Null(_) => Some(LiteralValue::Null),
        // `NumberLiteral::Tag()` (`ir/expressions/literals/numberLiteral.h`): the value is an
        // `INTEGER` when `IsInteger<int32_t>` accepts it and a `DOUBLE` otherwise, so `1.0` and
        // `1` both enter a buffer as `i32:1`, while `1.1` enters it as `f64:1.1`.
        aim::Expression::Numeric(literal) => {
            let value = parse_number(&literal.raw)?;
            match integer_of(value) {
                Some(number) => u32::try_from(number).ok().map(LiteralValue::Integer),
                None => Some(LiteralValue::Double(value.to_bits())),
            }
        }
        aim::Expression::Boolean(literal) => Some(LiteralValue::Bool(literal.value)),
        aim::Expression::String(literal) => Some(LiteralValue::Str(literal.value.clone())),
        _ => None,
    }
}

/// `IsAnonClassOrFuncExpr` (`ir/expressions/objectExpression.cpp:38-59`): a function, arrow or
/// class expression whose name is absent or empty. Only such a value can have its name set by
/// the property it is assigned to.
pub(in crate::aim::backend::abc::body) fn is_anon_class_or_func_expr(
    expression: &aim::Expression,
) -> bool {
    match expression {
        aim::Expression::Function(function) => function.name.as_deref().unwrap_or("").is_empty(),
        // `ArrowFunctionExpression` is never named.
        aim::Expression::Arrow(_) => true,
        aim::Expression::Class(class) => class.class.name.is_empty(),
        _ => false,
    }
}

/// `IsLegalNameFormat` (`ir/expressions/objectExpression.cpp:61-77`): the producer requires the
/// key to carry **both** a dot and a backslash before it lets `StoreOwnProperty` set a name,
/// which no ordinary property key does.
pub(in crate::aim::backend::abc::body) fn is_legal_name_format(key: &str) -> bool {
    key.contains('.') && key.contains('\\')
}

/// `Helpers::GetIndex` (`util/helpers.cpp:113-136`) on a property key: an all-digit name with
/// no redundant leading zero and below `INVALID_INDEX` (`util/helpers.h:209`) is an array
/// index, which `ToNamedPropertyKey` (`compiler/core/pandagen.cpp:2197-2232`) turns into an
/// integer operand instead of a name.
pub(in crate::aim::backend::abc::body) fn is_array_index(key: &str) -> bool {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return false;
    }
    let mut value: u64 = 0;
    for byte in key.bytes() {
        if !byte.is_ascii_digit() {
            return false;
        }
        value = match value
            .checked_mul(10)
            .and_then(|value| value.checked_add(u64::from(byte - b'0')))
        {
            Some(next) => next,
            None => return false,
        };
        if value >= u64::from(u32::MAX) {
            return false;
        }
    }
    true
}

/// The string a quasi contributes: the **cooked** fragment, which is what the producer hands
/// `LoadAccumulatorString`.
pub(in crate::aim::backend::abc::body) fn template_fragment(
    raw: &str,
) -> Result<String, &'static str> {
    cook_template(raw).ok_or("template-literal")
}

/// The producer's **raw** text of one template fragment, as
/// `Lexer::ScanTemplateString` (`lexer/lexer.cpp:485-556`) spells it.
///
/// `PandaGen::LoadAccumulatorString(element, element->Raw())` is what fills the raw array of a
/// tagged template's template object (`compiler/base/literals.cpp:48-49`), and the parser takes
/// that `raw_` from `ScanTemplateString` (`parser/expressionParser.cpp:855-876`). The scan
/// copies every code point verbatim except a line terminator, which becomes exactly one `LF`
/// (`lexer/lexer.cpp:502-516`; only `CR LF`, `CR` and `LF` are folded -- `U+2028`/`U+2029` fall
/// through the `default` arm and are copied as themselves), and keeps the backslash of an
/// escaped backtick, backslash or `$` in place (`:517-530`).
///
/// AIM keeps a quasi as the source spelling of the same fragment, so the one difference that
/// has to be replayed here is the line terminator.
pub(in crate::aim::backend::abc::body) fn raw_template(fragment: &str) -> String {
    let mut raw = String::with_capacity(fragment.len());
    let mut characters = fragment.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\r' => {
                characters.next_if_eq(&'\n');
                raw.push('\n');
            }
            '\n' => raw.push('\n'),
            _ => raw.push(character),
        }
    }
    raw
}

/// The producer's **cooked** text of one template fragment.
///
/// AIM keeps a quasi as its raw source spelling (the frontend stores `value.raw`, see
/// `build/lower/ets2aim/frontend/oxc_input.rs`'s `E::TemplateLiteral` arm), while
/// `PandaGen::LoadAccumulatorString` is handed `TemplateElement::Cooked()`
/// (`ir/expressions/templateLiteral.cpp:48`). That cooked string is what `Lexer::ScanString`
/// produced while the parser read the template:
///
/// * plain code points are copied verbatim (`lexer/lexer.h:296-300`);
/// * a line terminator — `CR LF`, `CR`, `LF`, `U+2028`, `U+2029` — becomes exactly one `LF`
///   (`lexer/lexer.h:232-252`);
/// * a backslash goes to `Lexer::ScanStringUnicodePart` (`lexer/lexer.cpp:566-665`), which
///   resolves the single-character escapes, `\x`/`\u` imports, line continuations, and keeps
///   any other escaped code point as itself.
///
/// This function replays those two routines. `None` means `ScanStringUnicodePart` would have
/// rejected the fragment — an octal escape, a backslash followed by a decimal digit, a
/// malformed `\x`/`\u`, or a code point that is not a Unicode scalar value — and the body
/// then degrades instead of carrying a string the producer never produced.
pub(crate) fn cook_template(fragment: &str) -> Option<String> {
    let mut cooked = String::with_capacity(fragment.len());
    let mut characters = fragment.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            // `case LEX_CHAR_CR:` folds a following LF, then falls through to the LF case
            // (`lexer/lexer.h:236-252`).
            '\r' => {
                characters.next_if_eq(&'\n');
                cooked.push('\n');
            }
            '\n' | LINE_SEPARATOR | PARAGRAPH_SEPARATOR => cooked.push('\n'),
            '\\' => cook_escape(&mut characters, &mut cooked)?,
            _ => cooked.push(character),
        }
    }
    Some(cooked)
}

/// `Lexer::ScanStringUnicodePart` (`lexer/lexer.cpp:566-665`) on one escape, backslash
/// consumed.
fn cook_escape(
    characters: &mut std::iter::Peekable<std::str::Chars<'_>>,
    cooked: &mut String,
) -> Option<()> {
    let character = characters.next()?;
    match character {
        // A line continuation contributes nothing (`:583-594`).
        '\r' => {
            characters.next_if_eq(&'\n');
        }
        '\n' | LINE_SEPARATOR | PARAGRAPH_SEPARATOR => {}
        'b' => cooked.push('\u{8}'),
        't' => cooked.push('\t'),
        'n' => cooked.push('\n'),
        'v' => cooked.push('\u{b}'),
        'f' => cooked.push('\u{c}'),
        'r' => cooked.push('\r'),
        'x' => cooked.push(char::from_u32(template_hex_escape(characters, 2)?)?),
        'u' => {
            let value = if characters.peek() == Some(&'{') {
                characters.next();
                template_code_point_escape(characters)?
            } else {
                template_hex_escape(characters, 4)?
            };
            cooked.push(char::from_u32(value)?);
        }
        // `case LEX_CHAR_0:` (`:619-634`): a bare `\0` is the NUL code point; `\0` followed
        // by a decimal digit is the strict-mode octal escape and is rejected.
        '0' if !matches!(characters.peek(), Some(next) if next.is_ascii_digit()) => {
            cooked.push('\0');
        }
        // `default:` (`:636-650`): any other escaped code point is itself; a decimal digit
        // after the backslash is the rejected octal form, and there is no other failing path.
        _ if character.is_ascii_digit() => return None,
        _ => cooked.push(character),
    }
    Some(())
}

/// `Lexer::ScanHexEscape<N>` (`lexer/lexer.cpp:116-136` area): exactly `digits` hex digits.
fn template_hex_escape(
    characters: &mut std::iter::Peekable<std::str::Chars<'_>>,
    digits: usize,
) -> Option<u32> {
    let mut value = 0_u32;
    for _ in 0..digits {
        value = value * 16 + characters.next()?.to_digit(16)?;
    }
    Some(value)
}

/// `Lexer::ScanUnicodeCodePointEscape` (`lexer/lexer.cpp:44-77`), the `\u{...}` form: hex
/// digits up to the closing brace, no digit at all meaning zero.
fn template_code_point_escape(
    characters: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Option<u32> {
    let mut value = 0_u32;
    loop {
        match characters.peek() {
            Some('}') => {
                characters.next();
                return Some(value);
            }
            Some(character) => {
                let digit = character.to_digit(16)?;
                characters.next();
                value = value.checked_mul(16)?.checked_add(digit)?;
                if value > MAX_CODE_POINT {
                    return None;
                }
            }
            None => return None,
        }
    }
}

/// The value the producer holds for a numeric literal: a `double`
/// (`ir/expressions/literals/numberLiteral.h`, `NumberLiteral(double num, util::StringView str)`).
///
/// The source spelling is what reaches here, so the three radix prefixes and the `_`
/// separators are resolved first (`lexer/lexer.cpp:262-350`); every other spelling is a
/// decimal double, which is what the producer's own lexer produced for it.
/// Split an AIM regexp literal's source spelling (`/pattern/flags`) back into the two strings
/// `RegExpLiteral::Compile` loads (`ir/expressions/literals/regExpLiteral.cpp:36-46`).
///
/// The closing delimiter is the **last** `/`, so an escaped slash (`/\//`) inside the pattern
/// cannot be mistaken for it.
pub(crate) fn regexp_parts(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix('/')?;
    let close = rest.rfind('/')?;
    Some((&rest[..close], &rest[close + 1..]))
}

pub(in crate::aim::backend::abc::body) fn parse_number(raw: &str) -> Option<f64> {
    let text = raw.trim();
    let (digits, radix) =
        if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            (rest, 16)
        } else if let Some(rest) = text.strip_prefix("0o").or_else(|| text.strip_prefix("0O")) {
            (rest, 8)
        } else if let Some(rest) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
            (rest, 2)
        } else {
            let mut plain = String::with_capacity(text.len());
            for character in text.chars() {
                if character != '_' {
                    plain.push(character);
                }
            }
            return plain.parse::<f64>().ok();
        };
    let mut value: u64 = 0;
    let mut saw_digit = false;
    for character in digits.chars() {
        if character == '_' {
            continue;
        }
        let digit = character.to_digit(radix)?;
        value = value
            .checked_mul(u64::from(radix))?
            .checked_add(u64::from(digit))?;
        saw_digit = true;
    }
    if !saw_digit {
        return None;
    }
    Some(value as f64)
}

/// `Helpers::IsInteger<int32_t>` (`util/helpers.h:255-266`): the value fits an `int32_t` and
/// survives the round trip through it, i.e. it is a whole number inside the 32-bit range.
pub(in crate::aim::backend::abc::body) fn integer_of(value: f64) -> Option<i32> {
    if !value.is_finite() || value.abs() > f64::from(i32::MAX) {
        return None;
    }
    let truncated = value as i32;
    if f64::from(truncated) == value {
        Some(truncated)
    } else {
        None
    }
}

/// Every enum member's constant value, in declaration order.
///
/// The producer compiles the **rewritten** declaration, not the source: TypeScript's emit
/// writes each member's checker constant back as a literal, which is why
/// `enum Mode { Off, On }` compiles to stores of `0` and `1` and `B = A * 2` to a store of `2`
/// (`build/lower/enum_init.rs` is the text-side twin of that rewrite). `aim::EnumMember::value`
/// is that constant when `ets2aim` filled it in; otherwise this pass derives it from the
/// initializer with the same JavaScript constant semantics.
pub(crate) fn enum_member_values(
    enumeration: &aim::EnumDeclaration,
) -> Result<Vec<aim::ConstValue>, &'static str> {
    let mut named: Vec<(String, aim::ConstValue)> = Vec::with_capacity(enumeration.members.len());
    for member in &enumeration.members {
        let value = match (&member.value, &member.init) {
            (Some(value), _) => value.clone(),
            // A member with no initializer takes the previous member's value plus one, the
            // first taking 0. A string member ends that run: TypeScript has no `"x" + 1`.
            (None, None) => match named.last() {
                None => aim::ConstValue::Number(0.0),
                Some((_, aim::ConstValue::Number(number))) => aim::ConstValue::Number(number + 1.0),
                Some((_, aim::ConstValue::String(_))) => return Err("enum-initializer"),
            },
            (None, Some(init)) => enum_constant(init, &named)?,
        };
        named.push((member.name.clone(), value));
    }
    Ok(named.into_iter().map(|(_, value)| value).collect())
}

/// One member-initializer expression as a constant, over the members declared before it.
///
/// The operator table and its JavaScript semantics are the ones `enum_init::apply` carries:
/// arithmetic on doubles, the bitwise family on 32-bit integers, and a value that is not a
/// constant (a call, a member read, a string arithmetic) refusing the body.
fn enum_constant(
    expression: &aim::Expression,
    prior: &[(String, aim::ConstValue)],
) -> Result<aim::ConstValue, &'static str> {
    use aim::Expression::*;
    match expression {
        Numeric(literal) => parse_number(&literal.raw)
            .map(aim::ConstValue::Number)
            .ok_or("enum-initializer"),
        String(literal) => Ok(aim::ConstValue::String(literal.value.clone())),
        Identifier(identifier) => prior
            .iter()
            .find(|(name, _)| *name == identifier.name)
            .map(|(_, value)| value.clone())
            .ok_or("enum-initializer"),
        Parenthesized(parenthesized) => enum_constant(&parenthesized.expression, prior),
        Unary(unary) => {
            let aim::ConstValue::Number(number) = enum_constant(&unary.argument, prior)? else {
                return Err("enum-initializer");
            };
            match unary.operator.as_str() {
                "-" => Ok(aim::ConstValue::Number(-number)),
                "+" => Ok(aim::ConstValue::Number(number)),
                // JavaScript's bitwise operators work on 32-bit integers.
                "~" => Ok(aim::ConstValue::Number(!(number as i32) as f64)),
                _ => Err("enum-initializer"),
            }
        }
        Binary(binary) => {
            let left = enum_constant(&binary.left, prior)?;
            let right = enum_constant(&binary.right, prior)?;
            enum_binary(&binary.operator, left, right)
        }
        _ => Err("enum-initializer"),
    }
}

/// One binary operation over two constants, with the JavaScript semantics the reference
/// evaluates initializers with (`enum_init::apply`).
fn enum_binary(
    operator: &str,
    left: aim::ConstValue,
    right: aim::ConstValue,
) -> Result<aim::ConstValue, &'static str> {
    let (aim::ConstValue::Number(left), aim::ConstValue::Number(right)) = (left, right) else {
        return Err("enum-initializer");
    };
    let value = match operator {
        "+" => left + right,
        "-" => left - right,
        "*" => left * right,
        "/" if right != 0.0 => left / right,
        "%" if right != 0.0 => left % right,
        "**" => left.powf(right),
        "<<" => f64::from((left as i32) << (right as u32 & SHIFT_COUNT_MASK)),
        ">>" => f64::from((left as i32) >> (right as u32 & SHIFT_COUNT_MASK)),
        ">>>" => f64::from((left as i32) as u32 >> (right as u32 & SHIFT_COUNT_MASK)),
        "&" => f64::from((left as i32) & (right as i32)),
        "|" => f64::from((left as i32) | (right as i32)),
        "^" => f64::from((left as i32) ^ (right as i32)),
        _ => return Err("enum-initializer"),
    };
    // `10 ** 400` is `Infinity`, which is not a literal this pass may write.
    if value.is_finite() {
        Ok(aim::ConstValue::Number(value))
    } else {
        Err("enum-initializer")
    }
}

fn parse_integer(raw: &str) -> Option<i32> {
    let text = raw.trim();
    let (digits, radix) =
        if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            (rest, 16)
        } else if let Some(rest) = text.strip_prefix("0o").or_else(|| text.strip_prefix("0O")) {
            (rest, 8)
        } else if let Some(rest) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
            (rest, 2)
        } else {
            (text, 10)
        };
    let mut value: i64 = 0;
    let mut saw_digit = false;
    for character in digits.chars() {
        if character == '_' {
            continue;
        }
        let digit = character.to_digit(radix)?;
        value = value
            .checked_mul(i64::from(radix))?
            .checked_add(i64::from(digit))?;
        saw_digit = true;
    }
    if !saw_digit {
        return None;
    }
    i32::try_from(value).ok()
}

/// The body a degraded method gets: the producer's `{}` body, byte for byte.
pub(in crate::aim::backend::abc::body) fn undefined_body(params: usize) -> SkeletonCode {
    undefined_body_with(params, &[])
}

/// The same placeholder, with the parameter stores its entry env implies: a body this batch
/// cannot lower still runs `CopyFunctionArguments` over its own scope
/// (`compiler/core/pandagen.cpp:296-308`), so the slots its closures read are written before
/// the statements it cannot emit.
pub(in crate::aim::backend::abc::body) fn undefined_body_with(
    params: usize,
    stores: &[Option<u32>],
) -> SkeletonCode {
    frame(params, 0)
        .and_then(|frame| {
            let mut instructions = Vec::new();
            prologue(&mut instructions, frame, stores).ok()?;
            emit(&mut instructions, "ldundefined", OP_NONE, &[]).ok()?;
            emit(&mut instructions, "returnundefined", OP_NONE, &[]).ok()?;
            Some(SkeletonCode::new(
                frame.num_vregs,
                frame.num_args,
                instructions,
            ))
        })
        .unwrap_or_else(|| SkeletonCode::new(0, 0, vec![RETURN_UNDEFINED]))
}

/// The entry stores a body's own lexical scope implies, indexed by the incoming register.
///
/// `PandaGen::CopyFunctionArguments` walks `ParamScope()->Params()`, whose order is
/// `{4funcObj, 4newTarget, this}` followed by the declared parameters
/// (`binder/binder.h:192-196`, `binder/binder.cpp:1021-1060`); a `LexicalBound()` entry is
/// stored into the function's own env with `StoreLexicalVar(node, 0, LexIdx(), targetReg++)`
/// instead of being moved into a register (`compiler/core/pandagen.cpp:296-308`).
pub(in crate::aim::backend::abc::body) fn entry_stores(
    params: &[String],
    has_this: bool,
    slots: &[lexscope::LexSlot],
) -> Vec<Option<u32>> {
    let mut stores = vec![None; FRAME_ARGS as usize + params.len()];
    let slot_of = |name: &str| {
        slots
            .iter()
            .position(|slot| slot.name == name)
            .map(|slot| slot as u32)
    };
    if has_this {
        stores[FRAME_ARGS as usize - 1] = slot_of("this");
    }
    for (index, name) in params.iter().enumerate() {
        stores[FRAME_ARGS as usize + index] = slot_of(name);
    }
    stores
}

/// One `mov v<index>, v<source>` per argument: the copy the producer puts at every function
/// entry, except for the arguments its own env holds, which are stored instead
/// (`compiler/core/pandagen.cpp:296-308`). Format follows the operands, as the producer's does.
pub(in crate::aim::backend::abc::body) fn prologue(
    out: &mut Vec<u8>,
    frame: Frame,
    stores: &[Option<u32>],
) -> Result<(), &'static str> {
    for index in 0..frame.num_args {
        let source = frame.num_vregs + index;
        if let Some(Some(slot)) = stores.get(index as usize) {
            // `StoreLexicalVar(node, 0, slot, VReg)`: `LoadAccumulator` then the store
            // (`compiler/core/pandagen.cpp:2069-2087`).
            emit(out, "lda", OP_V_8, &[u64::from(source)])?;
            let (mnemonic, format) = lexvar_encoding(true, 0, *slot);
            emit(out, mnemonic, format, &[0, u64::from(*slot)])?;
            continue;
        }
        let format = if index <= MAX_REGISTER_4 && source <= MAX_REGISTER_4 {
            OP_V1_4_V2_4
        } else {
            OP_V1_8_V2_8
        };
        emit(out, "mov", format, &[u64::from(index), u64::from(source)])?;
    }
    Ok(())
}

/// Encode one instruction chosen by `(mnemonic, format)`.
///
/// `isa`'s table has several encodings under one mnemonic (`mov` has a 4-bit and an 8-bit
/// form), and [`isa::index_of`] returns the first, so the format has to be part of the lookup.
pub(in crate::aim::backend::abc::body) fn emit(
    out: &mut Vec<u8>,
    mnemonic: &'static str,
    format: &'static str,
    operands: &[u64],
) -> Result<(), &'static str> {
    out.extend(encode_insn(mnemonic, format, operands)?);
    Ok(())
}
