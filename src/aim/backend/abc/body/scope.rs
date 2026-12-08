use super::*;

// ---------------------------------------------------------------------------
// Scope collection
// ---------------------------------------------------------------------------

/// Every name the function scope binds, split into the two kinds that matter.
///
/// * `lexical` — the `let`/`const` declarations at the top level of the body. A function
///   body's block *is* the function scope: `CompileFunction` hands the body to
///   `CompileSourceBlock` (`compiler/core/function.cpp:47-72,250-262`) instead of
///   `BlockStatement::Compile`, so those declarations land in `FunctionScope::Bindings()`.
/// * `hoisted` — every `var` declaration at any depth: `var` is function-scoped and
///   `Hoisting::Hoist` stores `undefined` into it at entry.
pub(in crate::aim::backend::abc::body) fn collect_function_scope_locals(
    statements: &[aim::Statement],
    top_level: bool,
    lexical: &mut Vec<(String, bool)>,
    hoisted: &mut Vec<String>,
) -> Result<(), &'static str> {
    for statement in statements {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Variable(declaration)) => {
                let names = declaration_names(declaration)?;
                if matches!(declaration.kind, aim::VariableKind::Var) {
                    hoisted.extend(names);
                } else if top_level {
                    let assignable = !matches!(declaration.kind, aim::VariableKind::Const);
                    lexical.extend(names.into_iter().map(|name| (name, assignable)));
                }
            }
            aim::Statement::Declaration(aim::Declaration::Function(_)) => {
                return Err("function-declaration");
            }
            aim::Statement::Declaration(aim::Declaration::Class(_)) => {
                return Err("class-declaration");
            }
            aim::Statement::Declaration(aim::Declaration::Using(_)) => {
                return Err("using-declaration");
            }
            aim::Statement::Declaration(aim::Declaration::Enum(_)) => return Err("enum"),
            aim::Statement::Declaration(aim::Declaration::Namespace(_)) => {
                return Err("namespace");
            }
            aim::Statement::Block(block) => {
                collect_function_scope_locals(&block.statements, false, lexical, hoisted)?;
            }
            aim::Statement::If(statement) => {
                collect_function_scope_locals(
                    std::slice::from_ref(&*statement.consequent),
                    false,
                    lexical,
                    hoisted,
                )?;
                if let Some(alternate) = statement.alternate.as_deref() {
                    collect_function_scope_locals(
                        std::slice::from_ref(alternate),
                        false,
                        lexical,
                        hoisted,
                    )?;
                }
            }
            aim::Statement::While(statement) => {
                collect_function_scope_locals(
                    std::slice::from_ref(&*statement.body),
                    false,
                    lexical,
                    hoisted,
                )?;
            }
            aim::Statement::DoWhile(statement) => {
                collect_function_scope_locals(
                    std::slice::from_ref(&*statement.body),
                    false,
                    lexical,
                    hoisted,
                )?;
            }
            aim::Statement::For(statement) => {
                if let Some(aim::ForInit::VariableDeclaration(declaration)) = &statement.init {
                    if matches!(declaration.kind, aim::VariableKind::Var) {
                        hoisted.extend(declaration_names(declaration)?);
                    }
                }
                collect_function_scope_locals(
                    std::slice::from_ref(&*statement.body),
                    false,
                    lexical,
                    hoisted,
                )?;
            }
            aim::Statement::ForIn(statement) => {
                collect_for_target(&statement.left, hoisted)?;
                collect_function_scope_locals(
                    std::slice::from_ref(&*statement.body),
                    false,
                    lexical,
                    hoisted,
                )?;
            }
            aim::Statement::ForOf(statement) => {
                collect_for_target(&statement.left, hoisted)?;
                collect_function_scope_locals(
                    std::slice::from_ref(&*statement.body),
                    false,
                    lexical,
                    hoisted,
                )?;
            }
            aim::Statement::Labeled(statement) => {
                collect_function_scope_locals(
                    std::slice::from_ref(&*statement.body),
                    false,
                    lexical,
                    hoisted,
                )?;
            }
            aim::Statement::Switch(statement) => {
                for case in &statement.cases {
                    collect_function_scope_locals(&case.statements, false, lexical, hoisted)?;
                }
            }
            aim::Statement::Try(statement) => {
                collect_function_scope_locals(
                    &statement.block.statements,
                    false,
                    lexical,
                    hoisted,
                )?;
                if let Some(handler) = &statement.handler {
                    collect_function_scope_locals(
                        &handler.body.statements,
                        false,
                        lexical,
                        hoisted,
                    )?;
                }
                if let Some(finalizer) = &statement.finalizer {
                    collect_function_scope_locals(&finalizer.statements, false, lexical, hoisted)?;
                }
            }
            aim::Statement::With(statement) => {
                collect_function_scope_locals(
                    std::slice::from_ref(&*statement.body),
                    false,
                    lexical,
                    hoisted,
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// The `var` names a `for`/`for-in`/`for-of` head declares (those are function-scoped).
fn collect_for_target(
    target: &aim::ForTarget,
    hoisted: &mut Vec<String>,
) -> Result<(), &'static str> {
    match target {
        aim::ForTarget::VariableDeclaration(declaration)
            if matches!(declaration.kind, aim::VariableKind::Var) =>
        {
            hoisted.extend(declaration_names(declaration)?);
        }
        _ => {}
    }
    Ok(())
}

/// One declaration's bound names, refusing anything but plain identifiers.
fn declaration_names(declaration: &aim::VariableDeclaration) -> Result<Vec<String>, &'static str> {
    let mut names = Vec::new();
    for declarator in &declaration.declarations {
        match &declarator.binding {
            aim::BindingPattern::Identifier(name) => names.push(name.clone()),
            _ => return Err("variable-pattern"),
        }
    }
    Ok(names)
}

/// The `let`/`const` names a block declares directly, in name order.
///
/// This is what the producer's `LocalRegScope` binds when it enters the block. `var` is not
/// here: it belongs to the function scope and was handled at function entry.
pub(in crate::aim::backend::abc::body) fn lexical_locals(
    statements: &[aim::Statement],
) -> Result<Vec<(String, bool)>, &'static str> {
    let mut names = Vec::new();
    for statement in statements {
        if let aim::Statement::Declaration(aim::Declaration::Variable(declaration)) = statement {
            if matches!(declaration.kind, aim::VariableKind::Var) {
                continue;
            }
            names.extend(declaration_bindings(declaration)?);
        }
    }
    names.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(names)
}

/// One declaration's bound names with their assignability.
pub(in crate::aim::backend::abc::body) fn declaration_bindings(
    declaration: &aim::VariableDeclaration,
) -> Result<Vec<(String, bool)>, &'static str> {
    let assignable = !matches!(declaration.kind, aim::VariableKind::Const);
    Ok(declaration_names(declaration)?
        .into_iter()
        .map(|name| (name, assignable))
        .collect())
}
