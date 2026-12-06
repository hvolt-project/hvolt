//! The import-side rules: `check_system_request` (what an `@ohos.*` / `@system.*`
//! request asks the SDK for) and `visit_import_declaration` (placement, duplicate
//! names, the requests it delegates).
//!
//! Split out of `ets_checker.rs`; the rules themselves are unchanged.

use super::super::*;

impl Checker<'_> {
    pub(in crate::build::stage::ets_checker) fn check_system_request(
        &mut self,
        it: &ImportDeclaration<'_>,
    ) {
        let request = it.source.value.as_str();
        // `@hms.*` is the same shape of module, declared under the SDK's `hms/ets/api`
        // (`fixtures/hms-missing-symbol` measures the same wording there).
        if !(request.starts_with("@ohos.")
            || request.starts_with("@system.")
            || request.starts_with("@hms.")
            // `@kit.*` 的成员是聚合导入，仍要登记本地名，让 `typeof util` 的成员判定生效
            // （`fixtures/system-module-named-import` 的 4:19、5:22）。
            || request.starts_with("@kit."))
        {
            return;
        }
        // `@kit.*` 不在这里判定：KIT_TABLE 只装了带 `@kit.*.json` 配置的 kit，SDK 里真实存在
        // 但没有配置文件的 kit（`@kit.ShareKit`）会被它判成不存在，`fixtures/configuration-page`
        // 因此多出 10505001。要判就得看 `ets/kits/@kit.<Name>.d.ts` 是否存在，那是文件系统，
        // 不属于这个纯文本 pass。
        if !request.starts_with("@kit.") && system_module_declared(request) == Some(false) {
            self.push(
                "ERROR",
                "10505001",
                it.source.span.start as usize,
                format!("Cannot find module '{request}' or its corresponding type declarations."),
            );
            return;
        }
        // `process_system_module.js`: a named import the module's declaration does not have is
        // reported at the name, with the reference's own wording (`fixtures/ohos-missing-symbol`).
        if let Some(specifiers) = &it.specifiers {
            for specifier in specifiers.iter() {
                // 默认导入的系统模块：记住本地名，属性访问时按模块声明的名字判定。
                if let ImportDeclarationSpecifier::ImportDefaultSpecifier(default) = specifier {
                    let local = default.local.name.to_string();
                    if system_module_declared(request) == Some(true) {
                        self.default_system_imports
                            .insert(local, request.to_string());
                    }
                    continue;
                }
                let ImportDeclarationSpecifier::ImportSpecifier(specifier) = specifier else {
                    continue;
                };
                let imported = specifier.imported.name().as_str();
                let lookup =
                    kit_member_module(request, imported).unwrap_or_else(|| request.to_string());
                if system_module_has_symbol(&lookup, imported) != Some(false) {
                    // 具名导入的系统模块（`import { util } from "@kit.ArkTS"`）同样要记住本地名，
                    // 属性访问时按该模块声明的名字判定
                    // （`fixtures/system-module-named-import` 的 4:19、5:22）。
                    //
                    // 但首字母大写的是类、枚举或接口，不是命名空间：`AppStorageV2.connect`、
                    // `KeyCode.KEYCODE_ESCAPE` 读的是类型成员，参考侧不按「模块没有这个导出」判
                    // （`fixtures/kit-arkui-state`、`fixtures/declare-enum-value` 金标里都没有诊断）。
                    let local_name = specifier.local.name.to_string();
                    let is_namespace = local_name
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_lowercase());
                    let resolved = lookup.clone();
                    if is_namespace && system_module_declared(&resolved) == Some(true) {
                        self.default_system_imports.insert(local_name, resolved);
                    }
                    continue;
                }
                // `@kit.*` 的缺成员由 `visit_import_declaration` 的 kit 表分支报
                // （不带这条建议，`fixtures/system-module-named-import` 只有那一条）。
                if !request.starts_with("@kit.") {
                    self.push(
                        "ERROR",
                        "10505001",
                        specifier.span.start as usize,
                        format!(
                            "Module '\"{request}\"' has no exported member '{imported}'. Did you mean to use 'import {imported} from \"{request}\"' instead?"
                        ),
                    );
                }
            }
        }
    }

    /// The two Kit-import diagnostics the reference reports (`process_kit_import.js`).
    ///
    /// A Kit is the SDK's public namespace, so an import that names a symbol the Kit does not
    /// export is a compile error rather than something the runtime discovers: the reference
    /// prints `ETS2BUNDLE_EXTERNAL_IMPORT_NAME_NOT_EXPORTED_FROM_KIT` and the console code
    /// `10505001`, at the symbol. A side-effect-only import is the other error
    /// (`..._EMPTY_IMPORT_NOT_ALLOWED_WITH_KIT`, code `10311008`), reported at the statement.
    ///
    /// The Kit's symbol table is the one the build already loaded from the SDK
    /// (`load_kit_configs`); when it is not loaded nothing is claimed, because "not in a table I
    /// do not have" is not a diagnostic.
    pub(in crate::build::stage::ets_checker) fn r_visit_import_declaration<'a>(
        &mut self,
        it: &ImportDeclaration<'a>,
    ) {
        let request = it.source.value.as_str();
        if request.starts_with("@kit.") {
            let empty: &[ImportDeclarationSpecifier<'a>] = &[];
            let specifiers = match &it.specifiers {
                Some(list) => list.as_slice(),
                None => empty,
            };
            if specifiers.is_empty() {
                self.push(
                    "ERROR",
                    "10311008",
                    it.span.start as usize,
                    format!(
                        "Can not use empty import(side-effect import) statement with Kit \
                         '{request}'."
                    ),
                );
            } else if let Some(table) = crate::build::stage::process_import::kit_table(request) {
                for specifier in specifiers {
                    let ImportDeclarationSpecifier::ImportSpecifier(named) = specifier else {
                        continue;
                    };
                    let name = match &named.imported {
                        ModuleExportName::IdentifierName(identifier) => {
                            identifier.name.as_str().to_string()
                        }
                        ModuleExportName::StringLiteral(literal) => {
                            literal.value.as_str().to_string()
                        }
                        // `import { a as "b" }` names a string export on the left and a local on
                        // the right; the imported name is what the Kit must export.
                        ModuleExportName::IdentifierReference(identifier) => {
                            identifier.name.as_str().to_string()
                        }
                    };
                    if table.contains_key(&name) {
                        continue;
                    }
                    self.push(
                        "ERROR",
                        "10505001",
                        named.span.start as usize,
                        format!("Module '\"{request}\"' has no exported member '{name}'."),
                    );
                }
            }
        }
        self.check_system_request(it);
        oxc_ast_visit::walk::walk_import_declaration(self, it);
    }
}
