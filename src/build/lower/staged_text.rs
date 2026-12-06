//! staged text -> AIM: the one place a build's staged `.ts`/`.js` text becomes AIM.
//!
//! `ets_assemble::assemble_packages` writes its staged tree for exactly two readers: the
//! in-tree writer in [`crate::build::lower::program_emit`], and nothing else. A file the
//! staging lowered itself hands its nodes over (`program_emit::DirectFile`); the rest -- a
//! dependency's package tree, the synthesized modules -- reach the writer as text, and this
//! module is the only production place that parses that text.
//!
//! ## Two bases
//!
//! The production base is `crate::syntax`'s typed tree, driven through `ets2aim`'s shared
//! lowering -- the same pair `aim_stage::lower_typed` reads `.ets` with, and the base the
//! double-input gate holds to `oxc` over the whole `.ts` corpus (`ets2aim::frontend::tests`:
//! `SKIPPED_BOTH` = 0 and every file lowers whole on both bases). **No `oxc` parser runs here in
//! a default build**: that is X5's prerequisite, because the retired parser may not keep a
//! production call site.
//!
//! A build without the `syntax` feature cannot compile the typed tree, so that configuration --
//! the retired mask arm the oracle keeps as its baseline (`run-hvolt.sh` arm `mask`) -- keeps
//! the pre-P6.1 `oxc` pair. It has the same shape `aim_stage` uses for its two bases, and it
//! goes away with the configuration itself (X5).

use crate::aim::node as aim;

/// Parse one staged text and lower it into AIM; `None` when the text does not parse, which is
/// the same answer the build gives a file the compiler cannot read.
///
/// The typed base refuses a file whole, not statement by statement: a file whose grammar needed
/// error recovery, or one holding a statement the shared lowering does not cover, answers `None`
/// (the same whole-file refusal `ets2aim::lower_file_typed` applies). The caller treats that as
/// a file that does not compile, never as a silently shortened file.
#[cfg(feature = "syntax")]
pub(crate) fn lower(text: &str) -> Option<aim::AimFile> {
    let tree = crate::syntax::ast::SyntaxTree::parse(text).ok()?;
    if !tree.errors().is_empty() {
        return None;
    }
    let input = crate::build::lower::ets2aim::frontend::typed_input::TypedInput::new(&tree);
    crate::build::lower::ets2aim::frontend::lower_program(&input, text)
}

/// The `syntax`-off arm: `oxc_parser` recognises the syntax and `aim::frontend` builds the nodes,
/// the pair production used before P6.1. It keeps the retired mask arm runnable until X5 deletes
/// the dependency (and the configuration) together.
#[cfg(not(feature = "syntax"))]
pub(crate) fn lower(text: &str) -> Option<aim::AimFile> {
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    let alloc = Allocator::default();
    let parsed = Parser::new(&alloc, text, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return None;
    }
    let ctx = crate::build::lower::ets2aim::frontend::legacy::LowerCtx::new(text);
    Some(crate::build::lower::ets2aim::frontend::legacy::lower_program(&ctx, &parsed.program))
}
