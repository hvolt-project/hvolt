//! The one and only `impl Visit for Checker`.
//!
//! `oxc_ast_visit::Visit` walks the tree through its default methods, so every
//! `visit_*` override has to sit in a single impl block — a trait admits one impl per
//! type. The rules themselves live in the family files as inherent `r_visit_*` methods;
//! each method here forwards to its body and does nothing else.

use super::super::*;

#[cfg(not(feature = "typed-checker"))]
impl<'a> Visit<'a> for Checker<'_> {
    fn visit_binary_expression(&mut self, it: &oxc_ast::ast::BinaryExpression<'a>) {
        self.r_visit_binary_expression(it);
    }

    fn visit_throw_statement(&mut self, it: &oxc_ast::ast::ThrowStatement<'a>) {
        self.r_visit_throw_statement(it);
    }

    fn visit_for_in_statement(&mut self, it: &oxc_ast::ast::ForInStatement<'a>) {
        self.r_visit_for_in_statement(it);
    }

    fn visit_computed_member_expression(
        &mut self,
        it: &oxc_ast::ast::ComputedMemberExpression<'a>,
    ) {
        self.r_visit_computed_member_expression(it);
    }

    fn visit_ts_type_annotation(&mut self, it: &TSTypeAnnotation<'a>) {
        self.r_visit_ts_type_annotation(it);
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        self.r_visit_import_declaration(it);
    }

    fn visit_ts_construct_signature_declaration(
        &mut self,
        it: &TSConstructSignatureDeclaration<'a>,
    ) {
        self.r_visit_ts_construct_signature_declaration(it);
    }

    fn visit_arrow_function_expression(&mut self, it: &oxc_ast::ast::ArrowFunctionExpression<'a>) {
        self.r_visit_arrow_function_expression(it);
    }

    fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
        self.r_visit_formal_parameter(it);
    }

    fn visit_ts_type_assertion(&mut self, it: &TSTypeAssertion<'a>) {
        self.r_visit_ts_type_assertion(it);
    }

    fn visit_ts_constructor_type(&mut self, it: &TSConstructorType<'a>) {
        self.r_visit_ts_constructor_type(it);
    }

    fn visit_ts_enum_declaration(&mut self, it: &TSEnumDeclaration<'a>) {
        self.r_visit_ts_enum_declaration(it);
    }

    fn visit_call_expression(&mut self, it: &oxc_ast::ast::CallExpression<'a>) {
        self.r_visit_call_expression(it);
    }

    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        self.r_visit_new_expression(it);
    }

    fn visit_ts_index_signature(&mut self, it: &TSIndexSignature<'a>) {
        self.r_visit_ts_index_signature(it);
    }

    fn visit_ts_conditional_type(&mut self, it: &TSConditionalType<'a>) {
        self.r_visit_ts_conditional_type(it);
    }

    fn visit_ts_mapped_type(&mut self, it: &TSMappedType<'a>) {
        self.r_visit_ts_mapped_type(it);
    }

    fn visit_ts_type_query(&mut self, it: &TSTypeQuery<'a>) {
        self.r_visit_ts_type_query(it);
    }

    fn visit_ts_type_reference(&mut self, it: &TSTypeReference<'a>) {
        self.r_visit_ts_type_reference(it);
    }

    fn visit_ts_type_literal(&mut self, it: &TSTypeLiteral<'a>) {
        self.r_visit_ts_type_literal(it);
    }

    fn visit_ts_call_signature_declaration(
        &mut self,
        it: &oxc_ast::ast::TSCallSignatureDeclaration<'a>,
    ) {
        self.r_visit_ts_call_signature_declaration(it);
    }

    fn visit_ts_symbol_keyword(&mut self, it: &oxc_ast::ast::TSSymbolKeyword) {
        self.r_visit_ts_symbol_keyword(it);
    }

    fn visit_ts_module_declaration(&mut self, it: &oxc_ast::ast::TSModuleDeclaration<'a>) {
        self.r_visit_ts_module_declaration(it);
    }

    fn visit_ts_indexed_access_type(&mut self, it: &oxc_ast::ast::TSIndexedAccessType<'a>) {
        self.r_visit_ts_indexed_access_type(it);
    }

    fn visit_ts_as_expression(&mut self, it: &oxc_ast::ast::TSAsExpression<'a>) {
        self.r_visit_ts_as_expression(it);
    }

    fn visit_private_field_expression(&mut self, it: &oxc_ast::ast::PrivateFieldExpression<'a>) {
        self.r_visit_private_field_expression(it);
    }

    fn visit_static_member_expression(&mut self, it: &oxc_ast::ast::StaticMemberExpression<'a>) {
        self.r_visit_static_member_expression(it);
    }

    fn visit_assignment_expression(&mut self, it: &oxc_ast::ast::AssignmentExpression<'a>) {
        self.r_visit_assignment_expression(it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        self.r_visit_variable_declarator(it);
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        self.r_visit_return_statement(it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        self.r_visit_object_expression(it);
    }

    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        self.r_visit_method_definition(it);
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: oxc_syntax::scope::ScopeFlags) {
        self.r_visit_function(it, flags);
    }

    fn visit_unary_expression(&mut self, it: &oxc_ast::ast::UnaryExpression<'a>) {
        self.r_visit_unary_expression(it);
    }

    fn visit_identifier_reference(&mut self, it: &oxc_ast::ast::IdentifierReference<'a>) {
        self.r_visit_identifier_reference(it);
    }

    fn visit_catch_clause(&mut self, it: &CatchClause<'a>) {
        self.r_visit_catch_clause(it);
    }

    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        self.r_visit_variable_declaration(it);
    }

    fn visit_class(&mut self, class: &Class<'a>) {
        self.r_visit_class(class);
    }

    fn visit_expression(&mut self, it: &Expression<'a>) {
        self.r_visit_expression(it);
    }

    fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
        self.r_visit_property_definition(it);
    }
}

/// `--features syntax`: the rules are dispatched through the typed runner
/// ([`crate::build::stage::ets_checker::checker::typed_walk::run`]), not through the `oxc` walk.
/// The forwards below stay only as the fallback for a source whose typed tree does not answer
/// (`run` returned `false`); with the tree available they are never entered.
///
/// CMIG-3 (2026-12-06, task-263): this impl is **test-only**. The production entry
/// (`checker::entry_typed::check`) calls `typed_walk::run` directly and answers a refusal
/// with `text_only_diagnostics`, so the `oxc` fallback below is a reference-arm path, not a
/// production one. The default production build is typed-only and has no `Visit` impl.
#[cfg(all(feature = "typed-checker", test))]
impl<'a> Visit<'a> for Checker<'_> {
    fn visit_program(&mut self, it: &Program<'a>) {
        let source = self.source;
        let view = self.view;
        if crate::build::stage::ets_checker::checker::typed_walk::run(self, source, view) {
            return;
        }
        self.legacy_walk = true;
        oxc_ast_visit::walk::walk_program(self, it);
        self.legacy_walk = false;
    }

    fn visit_binary_expression(&mut self, it: &oxc_ast::ast::BinaryExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_binary_expression(it);
    }

    fn visit_throw_statement(&mut self, it: &oxc_ast::ast::ThrowStatement<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_throw_statement(it);
    }

    fn visit_for_in_statement(&mut self, it: &oxc_ast::ast::ForInStatement<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_for_in_statement(it);
    }

    fn visit_computed_member_expression(
        &mut self,
        it: &oxc_ast::ast::ComputedMemberExpression<'a>,
    ) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_computed_member_expression(it);
    }

    fn visit_ts_type_annotation(&mut self, it: &TSTypeAnnotation<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_type_annotation(it);
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_import_declaration(it);
    }

    fn visit_ts_construct_signature_declaration(
        &mut self,
        it: &TSConstructSignatureDeclaration<'a>,
    ) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_construct_signature_declaration(it);
    }

    fn visit_arrow_function_expression(&mut self, it: &oxc_ast::ast::ArrowFunctionExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_arrow_function_expression(it);
    }

    fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_formal_parameter(it);
    }

    fn visit_ts_type_assertion(&mut self, it: &TSTypeAssertion<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_type_assertion(it);
    }

    fn visit_ts_constructor_type(&mut self, it: &TSConstructorType<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_constructor_type(it);
    }

    fn visit_ts_enum_declaration(&mut self, it: &TSEnumDeclaration<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_enum_declaration(it);
    }

    fn visit_call_expression(&mut self, it: &oxc_ast::ast::CallExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_call_expression(it);
    }

    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_new_expression(it);
    }

    fn visit_ts_index_signature(&mut self, it: &TSIndexSignature<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_index_signature(it);
    }

    fn visit_ts_conditional_type(&mut self, it: &TSConditionalType<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_conditional_type(it);
    }

    fn visit_ts_mapped_type(&mut self, it: &TSMappedType<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_mapped_type(it);
    }

    fn visit_ts_type_query(&mut self, it: &TSTypeQuery<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_type_query(it);
    }

    fn visit_ts_type_reference(&mut self, it: &TSTypeReference<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_type_reference(it);
    }

    fn visit_ts_type_literal(&mut self, it: &TSTypeLiteral<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_type_literal(it);
    }

    fn visit_ts_call_signature_declaration(
        &mut self,
        it: &oxc_ast::ast::TSCallSignatureDeclaration<'a>,
    ) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_call_signature_declaration(it);
    }

    fn visit_ts_symbol_keyword(&mut self, it: &oxc_ast::ast::TSSymbolKeyword) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_symbol_keyword(it);
    }

    fn visit_ts_module_declaration(&mut self, it: &oxc_ast::ast::TSModuleDeclaration<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_module_declaration(it);
    }

    fn visit_ts_indexed_access_type(&mut self, it: &oxc_ast::ast::TSIndexedAccessType<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_indexed_access_type(it);
    }

    fn visit_ts_as_expression(&mut self, it: &oxc_ast::ast::TSAsExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_ts_as_expression(it);
    }

    fn visit_private_field_expression(&mut self, it: &oxc_ast::ast::PrivateFieldExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_private_field_expression(it);
    }

    fn visit_static_member_expression(&mut self, it: &oxc_ast::ast::StaticMemberExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_static_member_expression(it);
    }

    fn visit_assignment_expression(&mut self, it: &oxc_ast::ast::AssignmentExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_assignment_expression(it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_variable_declarator(it);
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_return_statement(it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_object_expression(it);
    }

    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_method_definition(it);
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: oxc_syntax::scope::ScopeFlags) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_function(it, flags);
    }

    fn visit_unary_expression(&mut self, it: &oxc_ast::ast::UnaryExpression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_unary_expression(it);
    }

    fn visit_identifier_reference(&mut self, it: &oxc_ast::ast::IdentifierReference<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_identifier_reference(it);
    }

    fn visit_catch_clause(&mut self, it: &CatchClause<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_catch_clause(it);
    }

    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_variable_declaration(it);
    }

    fn visit_class(&mut self, class: &Class<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_class(class);
    }

    fn visit_expression(&mut self, it: &Expression<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_expression(it);
    }

    fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
        if !self.legacy_walk {
            return;
        }
        self.r_visit_property_definition(it);
    }
}
