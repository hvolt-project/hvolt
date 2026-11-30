//! aim2abc: the seam between AIM and the byte-code compiler.
//!
//! `aim2es` prints one file back to TypeScript; `abc_compile` drives `es2abc`. This module is
//! what connects them, and it exists so that turning an intermediate file into the compiler's
//! input has one definition. A caller hands over AIM plus the text it was lowered from, and
//! gets back the path the compiler will read and the record name the device will address the
//! module by.
//!
//! It does not spawn the compiler. `aim2abc` is an adapter, not a second compiler: `es2abc`
//! stays the only thing that emits byte code, and `abc_compile` stays the only thing that
//! drives it.

use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;

use crate::aim::node as aim;

/// What the compiler reads, and what the device will call it.
//
// `ets_assemble` still writes its own file: `transpile` returns text, so there is no AIM file
// left to hand over by the time the write happens. Wiring this in needs `transpile` to return
// the AIM file too; until then only the test below constructs it.
#[allow(dead_code)]
pub(crate) struct Emitted {
    /// Where the file was written, under the caller's `ts_root`.
    pub path: PathBuf,
    /// The addressable name: `<module>.<source root>.<path>`, extension dropped.
    pub record: String,
    /// Bytes written.
    pub bytes: usize,
}

/// Print `file` under `ts_root` at `rel`, and report the record the device will use.
///
/// `source_text` is the text the file was lowered from. The printer reads comments from it, so
/// handing the original over keeps them; `rel` must be the path `ts_root`-relative form the
/// record name is derived from, which is what `abc_compile::record_name_from_ts` expects.
#[allow(dead_code)]
pub(crate) fn print_file(
    file: &aim::AimFile,
    source_text: &str,
    ts_root: &Path,
    rel: &Path,
    entry_module: &str,
) -> Result<Emitted, String> {
    // A component cannot be printed yet: `print_program` walks `statements`, and a class
    // skeleton is not one. Saying so is the point -- silently dropping the components would
    // make a build produce a file that is missing its page roots.
    if !file.components.is_empty() {
        return Err(format!(
            "printing a component is not implemented yet ({} component(s))",
            file.components.len()
        ));
    }
    let alloc = Allocator::default();
    let program = crate::aim::backend::print_program(&alloc, file);
    let text = crate::build::lower::ets_output::print_program(&program, source_text);

    let path = ts_root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    std::fs::write(&path, &text).map_err(|error| format!("write {}: {error}", path.display()))?;

    let record =
        crate::build::compile::abc_compile::record_name_from_ts(ts_root, &path, entry_module);
    Ok(Emitted {
        path,
        record,
        bytes: text.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    fn lowered(source: &str) -> aim::AimFile {
        let alloc = Allocator::default();
        let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let ctx = crate::aim::frontend::LowerCtx::new(source);
        crate::aim::frontend::lower_program(&ctx, &parsed.program)
    }

    /// Text that has already been through the string rewrites is stable under AIM.
    ///
    /// `ets_assemble` runs several text passes *after* the AIM round-trip — dynamic package
    /// imports, dialog builders, re-rooted entry requests, `$r(...)` resource ids — and then
    /// writes the result. Those passes produce shapes a plain `.ets` source does not have, so
    /// this checks that handing such a file to AIM a second time changes nothing.
    ///
    /// The property is idempotence, not identity: a first pass re-normalises layout (a
    /// one-line arrow body becomes indented), which is formatting, not loss. What must hold is
    /// that a second pass returns exactly what the first one produced — otherwise wiring
    /// `aim2abc` into the write point would keep rewriting compiler input.
    #[test]
    fn rewritten_shapes_are_stable_under_aim() {
        let cases = [
            // A `$r('app.…')` id after `ets_resources::rewrite` replaced the call.
            "export const icon = 125830995;\n",
            // A re-rooted entry request: absolute, not relative.
            "import { helper } from './src/main/ets/lib/helper';\nexport const x = helper();\n",
            // The named-route footer `transpile` emits for an entry page.
            "registerNamedRoute(() => new Index(undefined, {}), '', {\n\tbundleName: 'com.example',\n\tmoduleName: 'src',\n\tpagePath: 'pages/Index'\n});\n",
            // A dialog builder the rewrite pass inlines.
            "export const open = () => { CustomDialogController.show(); };\n",
        ];
        for source in cases {
            let alloc = Allocator::default();
            let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
            assert!(
                parsed.errors.is_empty(),
                "`{source}` parses: {:?}",
                parsed.errors
            );
            let ctx = crate::aim::frontend::LowerCtx::new(source);
            let file = crate::aim::frontend::lower_program(&ctx, &parsed.program);
            let out_alloc = Allocator::default();
            let printed = crate::aim::backend::print_program(&out_alloc, &file);
            let once = crate::build::lower::ets_output::print_program(&printed, source);

            let second = Parser::new(&alloc, &once, SourceType::ts()).parse();
            assert!(
                second.errors.is_empty(),
                "`{once}` re-parses: {:?}",
                second.errors
            );
            let ctx2 = crate::aim::frontend::LowerCtx::new(&once);
            let file2 = crate::aim::frontend::lower_program(&ctx2, &second.program);
            let printed2 = crate::aim::backend::print_program(&out_alloc, &file2);
            let twice = crate::build::lower::ets_output::print_program(&printed2, &once);
            assert_eq!(twice, once, "`{source}` is not stable under a second pass");
        }
    }

    /// The file lands where the compiler looks, and the record names the module it belongs to.
    #[test]
    fn a_file_is_written_at_its_relative_path_and_named_as_a_record() {
        let dir = std::env::temp_dir().join(format!("hvolt-aim2abc-print-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let source = "export const answer: number = 42;\n";
        let file = lowered(source);
        let emitted = print_file(
            &file,
            source,
            &dir,
            Path::new("src/main/ets/pages/Probe.ts"),
            "src",
        )
        .expect("print");

        assert!(emitted.path.exists(), "{}", emitted.path.display());
        assert_eq!(emitted.bytes, source.len());
        assert_eq!(
            std::fs::read_to_string(&emitted.path).expect("read back"),
            source
        );
        assert!(
            emitted.record.starts_with("src/"),
            "record keeps the module name: {}",
            emitted.record
        );
        assert!(
            emitted.record.ends_with("Probe"),
            "record drops the extension: {}",
            emitted.record
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
