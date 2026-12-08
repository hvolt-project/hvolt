//! The `build()` body of one component, as a query.
//!
//! Three readers need the same two answers: **which struct** a component reader means (keyed by
//! the declaration offset it reports) and **which block** that struct's `build()` holds. The
//! masked reader walks the `oxc` class body for it, `typed_ui` walks the tree for it again
//! (`process_component_build::typed_ui::build_bodies_inner`), and `ets2aim::build` needs it to
//! build AIM frames. This module is the tree's answer, so a new reader calls it instead of
//! growing a fourth copy -- the landing point 裁定3 asks for (`process_component_build`'s
//! analysis on `syntax/query`, not on token scans).
//!
//! Two rules are the reference's, not this module's:
//!
//! * a struct is identified by the offset its **decorator run** starts at, not by its name: a
//!   `struct` may be unnamed (`fixtures/struct-unnamed`), and the component reader reports that
//!   offset;
//! * a struct may declare `build()` twice (`fixtures/ui-build-duplicate`,
//!   `fixtures/ui-two-build-methods`), and the class-body walk overwrites as it goes, so the
//!   **last** body is the one it answers.
//!
//! No L0 kind is matched here: the component list, the members and the block all come from the
//! facade (`query::decl::Declarations`, `Member::name`, `Member::block_body`).

use crate::syntax::ast::{BlockStatement, ItemKind, SyntaxTree};
use crate::syntax::query::decl::Declarations;

/// The `build()` block of the component whose declaration starts at `declaration_offset`.
///
/// `None` when the file declares no component there, when that struct has no `build()` method,
/// or when the method writes no block (`build(): void;` in a declaration-only struct) -- the
/// three cases a caller treats as "no build body" rather than as a refusal.
pub(crate) fn build_body(tree: &SyntaxTree, declaration_offset: usize) -> Option<BlockStatement> {
    let mut body: Option<BlockStatement> = None;
    for entry in Declarations::of(tree).entries() {
        if entry.kind() != ItemKind::Component || entry.depth() != 0 {
            continue;
        }
        let offset = entry
            .decorators()
            .next()
            .map_or_else(|| entry.item().start(), |decorator| decorator.start());
        if offset != declaration_offset {
            continue;
        }
        for member in entry.members() {
            if member.name().as_deref() != Some("build") {
                continue;
            }
            // The last one wins: the reference's class-body walk assigns as it goes.
            if let Some(block) = member.block_body() {
                body = Some(block);
            }
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offset_of(source: &str, needle: &str) -> usize {
        source.find(needle).unwrap_or_else(|| panic!("{needle:?}"))
    }

    #[test]
    fn a_component_answers_its_build_block_by_declaration_offset() {
        let source = "\
@Component
struct Probe {
  build() {
    Column() {}
  }
}
";
        let tree = SyntaxTree::parse(source).expect("parse");
        let body = build_body(&tree, offset_of(source, "@Component")).expect("a build body");
        let (start, end) = body.span();
        assert_eq!(&source[start..end], "{\n    Column() {}\n  }");
    }

    /// A struct is found by its offset, not by its name: `fixtures/struct-unnamed` declares one
    /// without a name and the component reader still reports a declaration offset.
    #[test]
    fn an_unnamed_struct_still_answers_by_offset() {
        let source = "\
@Component
struct {
  build() {
    Row() {}
  }
}
";
        let tree = SyntaxTree::parse(source).expect("parse");
        assert!(build_body(&tree, offset_of(source, "@Component")).is_some());
    }

    /// The second `build()` is the one the reference reads, the same rule `typed_ui` applies
    /// (`fixtures/ui-build-duplicate`): the class-body walk overwrites its body as it goes.
    #[test]
    fn the_last_build_block_is_the_one_answered() {
        let source = "\
@Component
struct Twice {
  build() {
    Column() {}
  }
  build() {
    Row() {}
  }
}
";
        let tree = SyntaxTree::parse(source).expect("parse");
        let body = build_body(&tree, offset_of(source, "@Component")).expect("a build body");
        let (start, end) = body.span();
        assert!(
            source[start..end].contains("Row()"),
            "{:?}",
            &source[start..end]
        );
    }

    #[test]
    fn a_struct_without_build_answers_none() {
        let source = "\
@Component
struct Quiet {
  aboutToAppear() {}
}
";
        let tree = SyntaxTree::parse(source).expect("parse");
        assert!(build_body(&tree, offset_of(source, "@Component")).is_none());
    }
}
