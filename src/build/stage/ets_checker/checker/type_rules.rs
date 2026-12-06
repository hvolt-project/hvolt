//! The type-node rules.
//!
//! Every method here judges a type — `any`/`unknown`, the utility types ArkTS does
//! not carry, index signatures, `typeof` queries — and reports against the type, not
//! the value holding it. `checker/dispatch.rs` forwards `visit_*` to them.
//!
//! Split out of `ets_checker.rs`; the rules themselves are unchanged.

use super::super::*;

impl Checker<'_> {
    /// `arkts-no-any-unknown`: the annotation names the type `any` or `unknown`.
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_type_annotation<'a>(
        &mut self,
        it: &TSTypeAnnotation<'a>,
    ) {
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

    /// `arkts-no-ctor-signatures-iface` (10605027): a construct signature in an interface, at the
    /// `new` (2:3 of `fixtures/arkts-iface-and-stdlib`).
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_construct_signature_declaration<'a>(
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

    pub(in crate::build::stage::ets_checker) fn r_visit_ts_type_assertion<'a>(
        &mut self,
        it: &TSTypeAssertion<'a>,
    ) {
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
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_constructor_type<'a>(
        &mut self,
        it: &TSConstructorType<'a>,
    ) {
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

    /// Five type forms ArkTS does not have, each anchored where the reference anchors it
    /// (`fixtures/arkts-type-shapes`): the indexed signature's `[` (2:3), a conditional type's
    /// check type (5:23), a mapped type's `{` (7:15), the `typeof` (12:15), and an object literal
    /// used as a type (17:16).
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_index_signature<'a>(
        &mut self,
        it: &TSIndexSignature<'a>,
    ) {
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

    pub(in crate::build::stage::ets_checker) fn r_visit_ts_conditional_type<'a>(
        &mut self,
        it: &TSConditionalType<'a>,
    ) {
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

    pub(in crate::build::stage::ets_checker) fn r_visit_ts_mapped_type<'a>(
        &mut self,
        it: &TSMappedType<'a>,
    ) {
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

    pub(in crate::build::stage::ets_checker) fn r_visit_ts_type_query<'a>(
        &mut self,
        it: &TSTypeQuery<'a>,
    ) {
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
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_type_reference<'a>(
        &mut self,
        it: &TSTypeReference<'a>,
    ) {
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

    pub(in crate::build::stage::ets_checker) fn r_visit_ts_type_literal<'a>(
        &mut self,
        it: &TSTypeLiteral<'a>,
    ) {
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
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_call_signature_declaration<'a>(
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
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_symbol_keyword(
        &mut self,
        it: &oxc_ast::ast::TSSymbolKeyword,
    ) {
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
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_module_declaration<'a>(
        &mut self,
        it: &oxc_ast::ast::TSModuleDeclaration<'a>,
    ) {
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
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_indexed_access_type<'a>(
        &mut self,
        it: &oxc_ast::ast::TSIndexedAccessType<'a>,
    ) {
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
}
