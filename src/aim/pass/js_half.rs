//! P5 `js_half_emit`: the JavaScript half of a file the reference sends through `program.emit`.
//!
//! [`crate::build::ets_transform::emits_js`] answers the reference's
//! `shouldEmitJs = project.shouldEmitJs || (hasTsNoCheckOrTsIgnoreFlag(file) && !checkHasKeepTs(file))`,
//! and that answer decides which half writes the file the back end compiles: the TypeScript half
//! (the default everywhere, and the shape this pipeline reproduces), or the JavaScript half, where
//! `program.emit` produces the text and the file is named `.js` (`ets_assemble` reproduces the
//! name; [`crate::build::lower::ets_js_emit`] was the text half and is the oracle now).
//!
//! The text emit has three parts AIM can carry, and they are this pass's three arms
//! (`D11-DESIGN.md` §3.3 P5):
//!
//! 1. **A `const enum` declaration goes.** A `const enum` has no runtime object: TypeScript erases
//!    the declaration and leaves the inlined literals (P4 `settle_const_enum_uses`, which runs
//!    before this pass). P4's inlining is what makes the erasure safe — a use site no longer names
//!    the declaration.
//! 2. **A non-`const` `enum` becomes the object TypeScript's emit builds**, member by member:
//!
//!    ```text
//!    var E;
//!    (function (E) {
//!        E[E["A"] = 7] = "A";
//!        E["B"] = 'g';
//!    })(E || (E = {}));
//!    ```
//!
//!    An exported enum keeps the `export` the source wrote (`export var E;`). A member whose value
//!    is a string gets the one-directional assignment (`E["B"] = 'g'`), the numeric one gets the
//!    reverse mapping as well.
//! 3. **A statement that declares types only goes.** JavaScript has no `import type` and no
//!    `interface`/`type` declaration, so the emit elides them (`Eraser::elide_import`,
//!    `declaration_is_erasable`). AIM carries all three: `ImportDeclaration::is_type_only` and
//!    the two declaration nodes (`Declaration::Interface` / `Declaration::TypeAlias`; a `struct`
//!    the ETS front end has not modelled yet still travels as `Statement::PendingDeclaration`).
//!    Leaving them in is not harmless — the staged
//!    text is what the back end lowers, and a leftover `export type` moves the abc (`probe`: +12
//!    bytes, `D11-4-JS-HALF.md` §1.3). Annotation *syntax* is not part of this arm: it has no AIM
//!    node (S9), so there is nothing to erase, and the staged text keeps it (see the module's
//!    closing note).
//!
//! **Why this is not a text pass any more.** The member values are P3's (`EnumMember::value`, the
//! checker's `getConstantValue`), not a slice of the source's initializer text: the retired half
//! wrote `E[E["B"] = <text>]` from the text it was given, which is why `fill_enum_values` had to
//! run first for that branch (`ets_transpile`'s emits-js arm, `D11-2-ENUM-MEMBERS.md` §5.1) and
//! why an `A * 2` initializer would have reached the emitted program unfolded. Both carve-outs
//! this pass closes (D11-2's value half, D11-3's "the declaration does not enter the project
//! table") are the same fact seen from two sides: the emit's numbers are the *settled* ones.
//!
//! The emitted text itself is not reproduced: types are not in AIM to erase (S9), and the staged
//! `.js` file keeps the TypeScript spelling the lowering produced. What the back end reads is this
//! pass's AIM, so the two halves of the reference produce the same program here. The text half is
//! `ets_js_emit`'s `#[cfg(test)]` oracle and the gate below holds the pass to it.

use crate::aim::node::{
    AimFile, Argument, AssignmentExpression, AssignmentTarget, BindingPattern, Block,
    CallExpression, ComputedMemberExpression, ConstValue, Declaration, EnumDeclaration, Expression,
    ExpressionStatement, FunctionExpression, Identifier, LogicalExpression, ModuleDeclaration,
    NumericLiteral, ObjectExpression, Parameter, ParenthesizedExpression, Statement, StringLiteral,
    TypeFacts, VariableDeclaration, VariableDeclarator, VariableKind,
};
use crate::aim::pass::{enabled, PassError, PassFacts, PassReport};
use crate::aim::span::AimSpan;
use crate::build::lower::enum_init::member_literal;

/// The pass name: the `AIM-PASS` log line and the `HVOLT_PASS_JS_HALF_EMIT` switch.
pub(crate) const NAME: &str = "js_half_emit";

/// Settle the JavaScript half of `file` when the reference emits this file as JavaScript.
///
/// A file that is not in the slice (`facts.emits_js` false, or the switch off) answers
/// `edits == 0` and is untouched. A declaration the pass cannot read (a member TypeScript cannot
/// compute a value for) refuses the whole file before anything is edited, so a refusal keeps the
/// file the lowering produced.
pub(crate) fn run(file: &mut AimFile, facts: &PassFacts<'_>) -> Result<PassReport, PassError> {
    if !enabled(NAME) {
        return Ok(PassReport {
            name: NAME,
            edits: 0,
        });
    }
    // The gate, and it is the whole slice: the reference's `shouldEmitJs` decides both arms at
    // once, because the file either goes through `program.emit` or it does not.
    if !facts.emits_js {
        return Ok(PassReport {
            name: NAME,
            edits: 0,
        });
    }
    // Refusal is a whole-file answer: check every declaration before the first edit, the way
    // `PassError`'s contract requires (a half-edited file is not one of the two allowed answers).
    check(&file.statements)?;
    let mut edits = 0usize;
    settle(&mut file.statements, &mut edits);
    Ok(PassReport { name: NAME, edits })
}

/// One `enum` declaration's value reads as a statement list: the object TypeScript's emit builds.
///
/// `None` when the declaration's members have no settable value — which [`check`] has already
/// refused, so the mutation phase never sees it.
fn lowered(declaration: &EnumDeclaration) -> (VariableDeclaration, Statement) {
    let name = declaration.name.clone();
    let declared = VariableDeclaration {
        kind: VariableKind::Var,
        declarations: vec![VariableDeclarator {
            binding: BindingPattern::Identifier(name.clone()),
            // No type position: the declaration is gone and what replaces it is JavaScript.
            type_facts: TypeFacts::none(),
            init: None,
            definite: false,
            span: declaration.span,
        }],
        is_declare: false,
        span: declaration.span,
    };
    let mut members: Vec<Statement> = Vec::with_capacity(declaration.members.len());
    for member in &declaration.members {
        members.push(Statement::Expression(ExpressionStatement {
            expression: member_assignment(&name, member),
            span: member.span,
        }));
    }
    let parameter = Parameter {
        binding: BindingPattern::Identifier(name.clone()),
        type_facts: TypeFacts::none(),
        default: None,
        rest: false,
        optional: false,
        accessibility: None,
        readonly: false,
        is_override: false,
        span: declaration.span,
    };
    let function = FunctionExpression {
        name: None,
        params: vec![parameter],
        return_type_facts: TypeFacts::none(),
        body: Block {
            directives: Vec::new(),
            statements: members,
            span: declaration.span,
        },
        is_async: false,
        is_generator: false,
        span: declaration.span,
    };
    // `})(E || (E = {}));` — the callee and the fallback object are both spelled exactly as the
    // emit's own text spells them, parentheses included: the AIM this pass builds is held to the
    // AIM of that text (`the_settled_file_is_the_lowering_of_the_emitted_text`).
    let object = Expression::Object(ObjectExpression {
        properties: Vec::new(),
        span: declaration.span,
    });
    let default_object = Expression::Assignment(AssignmentExpression {
        left: AssignmentTarget::Expression(Box::new(Expression::Identifier(Identifier {
            name: name.clone(),
            span: declaration.span,
        }))),
        operator: "=".to_string(),
        right: Box::new(object),
        span: declaration.span,
    });
    let fallback = Expression::Logical(LogicalExpression {
        left: Box::new(Expression::Identifier(Identifier {
            name: name.clone(),
            span: declaration.span,
        })),
        operator: "||".to_string(),
        right: Box::new(Expression::Parenthesized(ParenthesizedExpression {
            expression: Box::new(default_object),
            span: declaration.span,
        })),
        span: declaration.span,
    });
    let call = Expression::Call(CallExpression {
        callee: Box::new(Expression::Parenthesized(ParenthesizedExpression {
            expression: Box::new(Expression::Function(function)),
            span: declaration.span,
        })),
        arguments: vec![Argument::Expression(fallback)],
        optional: false,
        span: declaration.span,
    });
    (
        declared,
        Statement::Expression(ExpressionStatement {
            expression: call,
            span: declaration.span,
        }),
    )
}

/// One member's line of the emit: `E[E["A"] = 7] = "A";` for a numeric member, `E["B"] = 'g';`
/// for a string one.
fn member_assignment(name: &str, member: &crate::aim::node::EnumMember) -> Expression {
    let key = string_literal(&member.name, member.span);
    let access = ComputedMemberExpression {
        object: Box::new(Expression::Identifier(Identifier {
            name: name.to_string(),
            span: member.span,
        })),
        expression: Box::new(key.clone()),
        optional: false,
        span: member.span,
    };
    let value = member_value(member);
    // A string member has no reverse mapping: `E["B"] = 'g';` — the value is the member's own,
    // and the key is only the property. A numeric one writes the pair: `E[E["A"] = 7] = "A";`.
    let (left, right) = match &member.value {
        Some(ConstValue::String(_)) => (access, value),
        _ => (
            ComputedMemberExpression {
                object: Box::new(Expression::Identifier(Identifier {
                    name: name.to_string(),
                    span: member.span,
                })),
                expression: Box::new(Expression::Assignment(AssignmentExpression {
                    left: AssignmentTarget::Expression(Box::new(Expression::ComputedMember(
                        access,
                    ))),
                    operator: "=".to_string(),
                    right: Box::new(value),
                    span: member.span,
                })),
                optional: false,
                span: member.span,
            },
            // The reverse mapping writes the member's own name, quoted the way the emit quotes it.
            key,
        ),
    };
    Expression::Assignment(AssignmentExpression {
        left: AssignmentTarget::Expression(Box::new(Expression::ComputedMember(left))),
        operator: "=".to_string(),
        right: Box::new(right),
        span: member.span,
    })
}

/// The value an emit member line writes: the settled constant, spelled the way the emit spells it.
fn member_value(member: &crate::aim::node::EnumMember) -> Expression {
    let span = member.span;
    match &member.value {
        // A string keeps the initializer's own node when it has one, so the AIM is the AIM the
        // same literal has in the source — and a template literal stays one.
        Some(ConstValue::String(text)) => match &member.init {
            Some(init @ Expression::String(_)) | Some(init @ Expression::Template(_)) => {
                init.clone()
            }
            _ => string_literal(text, span),
        },
        Some(ConstValue::Number(value)) => Expression::Numeric(NumericLiteral {
            raw: numeral(*value),
            span,
        }),
        // `check` refuses this shape before the mutation phase runs.
        None => Expression::Identifier(Identifier {
            name: "undefined".to_string(),
            span,
        }),
    }
}

fn string_literal(text: &str, span: AimSpan) -> Expression {
    Expression::String(StringLiteral {
        value: text.to_string(),
        span,
    })
}

/// A number the way TypeScript's emit writes a computed member value.
fn numeral(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

// ---------------------------------------------------------------------------
// The text release: the two arms written into the staged text
// ---------------------------------------------------------------------------

/// The emit's indentation for the statements it synthesises: TypeScript's printer writes four
/// spaces, which is also the layout the lowering's printer uses.
const INDENT: &str = "    ";

/// The edits that write the two arms into `source`, measured on the AIM the pass settles.
///
/// This is the bridge the staged text still needs: the back end reads the staged text, not the
/// AIM (`program_emit::lower_staged_text` re-lowers it without a pass chain), so the two arms have
/// to be in the text until D11-6 hands the back end the AIM directly. The enumeration is the
/// AIM's — the declarations the pass is about to settle — while the positions and the string
/// spellings come from `source`, the same split P2/P3/P4's renderers use.
///
/// It must be computed **before** the pass runs: arm 1 is a deletion, so afterwards the AIM no
/// longer carries the declaration it has to erase (`aim_stage::lower_with_facts` calls this first
/// and releases the list through `aim_stage::settled_text`).
pub(crate) fn edits(source: &str, file: &AimFile) -> Vec<(usize, usize, String)> {
    // The switch has to cover the release as well as the nodes: the staged text is what the back
    // end reads, so a release that still wrote the two arms while `run` did nothing would make
    // `HVOLT_PASS_JS_HALF_EMIT=off` an A/B arm that changes nothing.
    if !enabled(NAME) {
        return Vec::new();
    }
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    collect_edits(&file.statements, source, &mut edits);
    edits
}

/// Whether the JavaScript half erases this clause whole.
///
/// Two spellings say it: the statement's `import type`, and a clause whose **every** binding the
/// final code only mentions in a type (`ImportSpecifier::value_used`). The retired text half only
/// ever saw the first: `settle_system_imports` had split a mixed clause into a value statement and
/// an `import type` one before this pass ran, so a whole-statement test was the same answer. D11-6a
/// hands the first lowering over, where one clause can carry both kinds, so the specifiers decide.
///
/// A *partly* elided clause is deliberately kept whole: eliding one binding of a clause needs a
/// specifier-level text release (`ImportSpecifier::span` plus the separator) that no corpus file
/// exercises — `{ type A, B }` appears nowhere — and the two arms must agree about the text they
/// release. Recorded as a carve-out in `D11-6A-DIRECT-AIM.md`.
fn import_is_type_only(import: &crate::aim::node::ImportDeclaration) -> bool {
    import.is_type_only
        || (!import.specifiers.is_empty()
            && import
                .specifiers
                .iter()
                .all(|specifier| !specifier.value_used()))
}

fn collect_edits(statements: &[Statement], source: &str, edits: &mut Vec<(usize, usize, String)>) {
    for statement in statements {
        match statement {
            Statement::ModuleDeclaration(ModuleDeclaration::Import(import))
                if import_is_type_only(import) =>
            {
                let (start, end) =
                    erase_statement(source, import.span.start as usize, import.span.end as usize);
                edits.push((start, end, String::new()));
            }
            #[expect(deprecated)]
            Statement::PendingDeclaration(pending) => {
                let (start, end) = erase_statement(
                    source,
                    pending.span.start as usize,
                    pending.span.end as usize,
                );
                edits.push((start, end, String::new()));
            }
            // `interface I { … }` / `type A = B`: JavaScript has neither, so the emit elides the
            // declaration whole. AIM models them as real nodes now
            // (`Declaration::Interface` / `Declaration::TypeAlias`), which is why the arm reads
            // the node's own range instead of a text carrier.
            Statement::Declaration(Declaration::Interface(declaration)) => {
                let (start, end) = erase_statement(
                    source,
                    declaration.span.start as usize,
                    declaration.span.end as usize,
                );
                edits.push((start, end, String::new()));
            }
            Statement::Declaration(Declaration::TypeAlias(declaration)) => {
                let (start, end) = erase_statement(
                    source,
                    declaration.span.start as usize,
                    declaration.span.end as usize,
                );
                edits.push((start, end, String::new()));
            }
            Statement::Declaration(Declaration::Enum(declaration)) => {
                edits.push(declaration_edit(source, declaration, declaration.span));
            }
            // An exported `const enum` goes whole: an erased declaration would leave `export`
            // with nothing to export, and the export's own span is the range that covers it.
            Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
                match export.declaration.as_deref() {
                    Some(Declaration::Enum(declaration)) if declaration.is_const => {
                        let (start, end) = erase_statement(
                            source,
                            export.span.start as usize,
                            export.span.end as usize,
                        );
                        edits.push((start, end, String::new()));
                    }
                    Some(Declaration::Enum(declaration)) => {
                        edits.push(declaration_edit(source, declaration, declaration.span));
                    }
                    // `export interface I {}` / `export type A = B`: the wrapper is part of the
                    // erased statement, so the range is the export's own.
                    Some(Declaration::Interface(_) | Declaration::TypeAlias(_)) => {
                        let (start, end) = erase_statement(
                            source,
                            export.span.start as usize,
                            export.span.end as usize,
                        );
                        edits.push((start, end, String::new()));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        collect_nested(statement, source, edits);
    }
}

/// The same container statements the pass walks (`check_nested`): an `enum` declared in a nested
/// block is still an `enum` the emit has to write.
fn collect_nested(statement: &Statement, source: &str, edits: &mut Vec<(usize, usize, String)>) {
    match statement {
        Statement::Block(block) => collect_edits(&block.statements, source, edits),
        Statement::DoWhile(s) => collect_nested(&s.body, source, edits),
        Statement::ForIn(s) => collect_nested(&s.body, source, edits),
        Statement::ForOf(s) => collect_nested(&s.body, source, edits),
        Statement::For(s) => collect_nested(&s.body, source, edits),
        Statement::If(s) => {
            collect_nested(&s.consequent, source, edits);
            if let Some(alternate) = &s.alternate {
                collect_nested(alternate, source, edits);
            }
        }
        Statement::Labeled(s) => collect_nested(&s.body, source, edits),
        Statement::Switch(s) => {
            for case in &s.cases {
                collect_edits(&case.statements, source, edits);
            }
        }
        Statement::Try(s) => {
            collect_edits(&s.block.statements, source, edits);
            if let Some(handler) = &s.handler {
                collect_edits(&handler.body.statements, source, edits);
            }
            if let Some(finalizer) = &s.finalizer {
                collect_edits(&finalizer.statements, source, edits);
            }
        }
        Statement::While(s) => collect_nested(&s.body, source, edits),
        Statement::With(s) => collect_nested(&s.body, source, edits),
        Statement::Declaration(declaration) => collect_declaration(declaration, source, edits),
        Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
            if let Some(declaration) = &export.declaration {
                collect_declaration(declaration, source, edits);
            }
        }
        Statement::ModuleDeclaration(ModuleDeclaration::ExportDefault(export)) => {
            match &export.declaration {
                crate::aim::node::ExportDefaultDeclarationKind::Function(function) => {
                    if let Some(body) = &function.body {
                        collect_edits(&body.statements, source, edits);
                    }
                }
                crate::aim::node::ExportDefaultDeclarationKind::Class(class) => {
                    collect_class(class, source, edits);
                }
                crate::aim::node::ExportDefaultDeclarationKind::Expression(_) => {}
            }
        }
        _ => {}
    }
}

fn collect_declaration(
    declaration: &Declaration,
    source: &str,
    edits: &mut Vec<(usize, usize, String)>,
) {
    match declaration {
        Declaration::Function(function) => {
            if let Some(body) = &function.body {
                collect_edits(&body.statements, source, edits);
            }
        }
        Declaration::Class(class) => collect_class(class, source, edits),
        Declaration::Namespace(namespace) => collect_edits(&namespace.body, source, edits),
        _ => {}
    }
}

fn collect_class(
    class: &crate::aim::node::ClassDeclaration,
    source: &str,
    edits: &mut Vec<(usize, usize, String)>,
) {
    for member in &class.members {
        match member {
            crate::aim::node::ClassElement::Method(method) => {
                if let Some(body) = &method.body {
                    collect_edits(&body.statements, source, edits);
                }
            }
            crate::aim::node::ClassElement::StaticBlock(block) => {
                collect_edits(&block.body, source, edits);
            }
            crate::aim::node::ClassElement::Property(_)
            | crate::aim::node::ClassElement::Accessor(_) => {}
        }
    }
}

/// One declaration's edit: erased when it is a `const enum`, the emit's two statements otherwise.
fn declaration_edit(
    source: &str,
    declaration: &EnumDeclaration,
    span: AimSpan,
) -> (usize, usize, String) {
    if declaration.is_const {
        let (start, end) = erase_statement(source, span.start as usize, span.end as usize);
        (start, end, String::new())
    } else {
        let (start, end) = (span.start as usize, span.end as usize);
        (start, end, iife_text(source, declaration))
    }
}

/// The text the emit writes for an `enum` declaration, in the declaration's own place.
fn iife_text(source: &str, declaration: &EnumDeclaration) -> String {
    let name = &declaration.name;
    let mut lines = String::new();
    for member in &declaration.members {
        let key = key_literal(&member.name);
        let value = match &member.value {
            Some(value) => member_literal(value, member.init.as_ref(), source),
            // The pass refuses this shape before the text is released (`check_enum`), so the
            // rendering is never reached with a value the emit could not write.
            None => String::from("undefined"),
        };
        match &member.value {
            Some(ConstValue::String(_)) => {
                lines.push_str(&format!("{INDENT}{name}[{key}] = {value};\n"));
            }
            _ => {
                lines.push_str(&format!(
                    "{INDENT}{name}[{name}[{key}] = {value}] = {key};\n"
                ));
            }
        }
    }
    format!("var {name};\n(function ({name}) {{\n{lines}}})({name} || ({name} = {{}}));")
}

/// A member name as the emit writes it, quoted and escaped.
fn key_literal(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 2);
    out.push('"');
    for character in key.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The range one statement takes with it: the indentation in front, the line break behind, and
/// the declaration keywords (`const`, `declare`) that sit outside the span the front end reports.
fn erase_statement(source: &str, start: usize, end: usize) -> (usize, usize) {
    let mut start = start;
    loop {
        let mut word_end = start;
        while word_end > 0 && matches!(source.as_bytes()[word_end - 1], b' ' | b'\t') {
            word_end -= 1;
        }
        let mut word_start = word_end;
        while word_start > 0 && is_ident_byte(source.as_bytes()[word_start - 1]) {
            word_start -= 1;
        }
        if word_start < word_end && matches!(&source[word_start..word_end], "const" | "declare") {
            start = word_start;
        } else {
            break;
        }
    }
    while start > 0 && matches!(source.as_bytes()[start - 1], b' ' | b'\t') {
        start -= 1;
    }
    let mut end = end;
    while matches!(source.as_bytes().get(end), Some(b' ' | b'\t')) {
        end += 1;
    }
    if source[end..].starts_with("\r\n") {
        end += 2;
    } else if source[end..].starts_with('\n') {
        end += 1;
    }
    (start, end)
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

// ---------------------------------------------------------------------------
// The walk: two of its steps delete statements, which the shared visitor cannot do
// ---------------------------------------------------------------------------

/// Refuse a file whose declarations this pass cannot settle, before a single edit is made.
fn check(statements: &[Statement]) -> Result<(), PassError> {
    for statement in statements {
        match statement {
            Statement::Declaration(Declaration::Enum(declaration)) => {
                check_enum(declaration)?;
            }
            Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
                if let Some(declaration) = &export.declaration {
                    if let Declaration::Enum(declaration) = &**declaration {
                        check_enum(declaration)?;
                    }
                }
            }
            _ => {}
        }
        check_nested(statement)?;
    }
    Ok(())
}

/// A member without a value is a declaration the emit cannot write: TypeScript either computes
/// every member of an `enum` it emits or reports the file. The text half reported the file
/// (`emit_js`'s `Eraser::enumerate`); this pass refuses it the same way, and the caller keeps the
/// lowered file and says so (`AIM: js_half_emit refused (…)`).
fn check_enum(declaration: &EnumDeclaration) -> Result<(), PassError> {
    if declaration.is_const {
        // Nothing to compute: the declaration goes, and P4 has already removed its uses.
        return Ok(());
    }
    if declaration
        .members
        .iter()
        .any(|member| member.value.is_none())
    {
        return Err(PassError::NodeShape {
            reason: "an `enum` member whose value TypeScript cannot compute",
        });
    }
    Ok(())
}

/// The statement lists the shared visitor descends into (`aim::pass::visit_statements`), walked
/// here instead because a pass that **deletes** statements has to own the list it edits. The set
/// of container statements is the same one, and a statement the visitor does not enter is not
/// entered here either.
fn check_nested(statement: &Statement) -> Result<(), PassError> {
    match statement {
        Statement::Block(block) => check(&block.statements),
        Statement::DoWhile(s) => check_nested(&s.body),
        Statement::ForIn(s) => check_nested(&s.body),
        Statement::ForOf(s) => check_nested(&s.body),
        Statement::For(s) => check_nested(&s.body),
        Statement::If(s) => {
            check_nested(&s.consequent)?;
            match &s.alternate {
                Some(alternate) => check_nested(alternate),
                None => Ok(()),
            }
        }
        Statement::Labeled(s) => check_nested(&s.body),
        Statement::Switch(s) => {
            for case in &s.cases {
                check(&case.statements)?;
            }
            Ok(())
        }
        Statement::Try(s) => {
            check(&s.block.statements)?;
            if let Some(handler) = &s.handler {
                check(&handler.body.statements)?;
            }
            if let Some(finalizer) = &s.finalizer {
                check(&finalizer.statements)?;
            }
            Ok(())
        }
        Statement::While(s) => check_nested(&s.body),
        Statement::With(s) => check_nested(&s.body),
        Statement::Declaration(declaration) => check_declaration(declaration),
        Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
            match &export.declaration {
                Some(declaration) => check_declaration(declaration),
                None => Ok(()),
            }
        }
        Statement::ModuleDeclaration(ModuleDeclaration::ExportDefault(export)) => {
            match &export.declaration {
                crate::aim::node::ExportDefaultDeclarationKind::Function(function) => {
                    check_function(function)
                }
                crate::aim::node::ExportDefaultDeclarationKind::Class(class) => check_class(class),
                crate::aim::node::ExportDefaultDeclarationKind::Expression(_) => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

fn check_declaration(declaration: &Declaration) -> Result<(), PassError> {
    match declaration {
        Declaration::Function(function) => check_function(function),
        Declaration::Class(class) => check_class(class),
        Declaration::Namespace(namespace) => check(&namespace.body),
        _ => Ok(()),
    }
}

fn check_function(function: &crate::aim::node::FunctionDeclaration) -> Result<(), PassError> {
    match &function.body {
        Some(body) => check(&body.statements),
        None => Ok(()),
    }
}

fn check_class(class: &crate::aim::node::ClassDeclaration) -> Result<(), PassError> {
    for member in &class.members {
        match member {
            crate::aim::node::ClassElement::Method(method) => {
                if let Some(body) = &method.body {
                    check(&body.statements)?;
                }
            }
            crate::aim::node::ClassElement::StaticBlock(block) => {
                check(&block.body)?;
            }
            crate::aim::node::ClassElement::Property(_)
            | crate::aim::node::ClassElement::Accessor(_) => {}
        }
    }
    Ok(())
}

/// Settle every statement list: a `const enum` goes, a non-`const` one becomes the emit's two
/// statements, everything else keeps its place.
fn settle(statements: &mut Vec<Statement>, edits: &mut usize) {
    let mut out: Vec<Statement> = Vec::with_capacity(statements.len());
    for mut statement in std::mem::take(statements) {
        match settled_statement(&statement) {
            Settled::Dropped => *edits += 1,
            Settled::Lowered(declaration) => {
                let (declared, call) = lowered(declaration);
                *edits += 1;
                out.push(Statement::Declaration(Declaration::Variable(declared)));
                out.push(call);
            }
            Settled::Exported(declaration) => {
                let (declared, call) = lowered(declaration);
                *edits += 1;
                let span = declaration.span;
                out.push(Statement::ModuleDeclaration(
                    ModuleDeclaration::ExportNamed(crate::aim::node::ExportNamedDeclaration {
                        declaration: Some(Box::new(Declaration::Variable(declared))),
                        specifiers: Vec::new(),
                        source: None,
                        type_only: false,
                        span,
                    }),
                ));
                out.push(call);
            }
            Settled::Keep => {
                settle_nested(&mut statement, edits);
                out.push(statement);
            }
        }
    }
    *statements = out;
}

enum Settled<'a> {
    Dropped,
    Lowered(&'a EnumDeclaration),
    Exported(&'a EnumDeclaration),
    Keep,
}

fn settled_statement(statement: &Statement) -> Settled<'_> {
    match statement {
        // A type-only import is not a JavaScript statement. The `type` can be written on the
        // statement (`import type …`) or on each specifier (`{ type A, type B }`), and the
        // JavaScript emit elides a clause no binding of which the program runs: the judgement is
        // per specifier, not the statement's spelling (`import_is_type_only`).
        Statement::ModuleDeclaration(ModuleDeclaration::Import(import))
            if import_is_type_only(import) =>
        {
            Settled::Dropped
        }
        // `interface` / `type`: not a JavaScript statement, so the emit elides them whole.
        Statement::Declaration(Declaration::Interface(_) | Declaration::TypeAlias(_)) => {
            Settled::Dropped
        }
        // The transitional carrier for a statement AIM has no node for: also not a JavaScript
        // statement the emit keeps.
        #[expect(deprecated)]
        Statement::PendingDeclaration(_) => Settled::Dropped,
        Statement::Declaration(Declaration::Enum(declaration)) => {
            if declaration.is_const {
                Settled::Dropped
            } else {
                Settled::Lowered(declaration)
            }
        }
        // The exported spelling is the one the emit keeps: `export var E;` in front of the same
        // call. A `const enum` behind `export` goes whole — an erased declaration leaves `export`
        // with nothing to export.
        Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
            match export.declaration.as_deref() {
                Some(Declaration::Enum(declaration)) if declaration.is_const => Settled::Dropped,
                Some(Declaration::Enum(declaration)) => Settled::Exported(declaration),
                // The erased declaration would leave `export` with nothing to export.
                Some(Declaration::Interface(_) | Declaration::TypeAlias(_)) => Settled::Dropped,
                _ => Settled::Keep,
            }
        }
        _ => Settled::Keep,
    }
}

fn settle_nested(statement: &mut Statement, edits: &mut usize) {
    match statement {
        Statement::Block(block) => settle(&mut block.statements, edits),
        Statement::DoWhile(s) => settle_nested(&mut s.body, edits),
        Statement::ForIn(s) => settle_nested(&mut s.body, edits),
        Statement::ForOf(s) => settle_nested(&mut s.body, edits),
        Statement::For(s) => settle_nested(&mut s.body, edits),
        Statement::If(s) => {
            settle_nested(&mut s.consequent, edits);
            if let Some(alternate) = &mut s.alternate {
                settle_nested(alternate, edits);
            }
        }
        Statement::Labeled(s) => settle_nested(&mut s.body, edits),
        Statement::Switch(s) => {
            for case in &mut s.cases {
                settle(&mut case.statements, edits);
            }
        }
        Statement::Try(s) => {
            settle(&mut s.block.statements, edits);
            if let Some(handler) = &mut s.handler {
                settle(&mut handler.body.statements, edits);
            }
            if let Some(finalizer) = &mut s.finalizer {
                settle(&mut finalizer.statements, edits);
            }
        }
        Statement::While(s) => settle_nested(&mut s.body, edits),
        Statement::With(s) => settle_nested(&mut s.body, edits),
        Statement::Declaration(declaration) => settle_declaration(declaration, edits),
        Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
            if let Some(declaration) = &mut export.declaration {
                settle_declaration(declaration, edits);
            }
        }
        Statement::ModuleDeclaration(ModuleDeclaration::ExportDefault(export)) => {
            match &mut export.declaration {
                crate::aim::node::ExportDefaultDeclarationKind::Function(function) => {
                    if let Some(body) = &mut function.body {
                        settle(&mut body.statements, edits);
                    }
                }
                crate::aim::node::ExportDefaultDeclarationKind::Class(class) => {
                    settle_class(class, edits);
                }
                crate::aim::node::ExportDefaultDeclarationKind::Expression(_) => {}
            }
        }
        _ => {}
    }
}

fn settle_declaration(declaration: &mut Declaration, edits: &mut usize) {
    match declaration {
        Declaration::Function(function) => {
            if let Some(body) = &mut function.body {
                settle(&mut body.statements, edits);
            }
        }
        Declaration::Class(class) => settle_class(class, edits),
        Declaration::Namespace(namespace) => settle(&mut namespace.body, edits),
        _ => {}
    }
}

fn settle_class(class: &mut crate::aim::node::ClassDeclaration, edits: &mut usize) {
    for member in &mut class.members {
        match member {
            crate::aim::node::ClassElement::Method(method) => {
                if let Some(body) = &mut method.body {
                    settle(&mut body.statements, edits);
                }
            }
            crate::aim::node::ClassElement::StaticBlock(block) => {
                settle(&mut block.body, edits);
            }
            crate::aim::node::ClassElement::Property(_)
            | crate::aim::node::ClassElement::Accessor(_) => {}
        }
    }
}
