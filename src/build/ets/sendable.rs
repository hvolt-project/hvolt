//! `@Sendable`: moving the decorator out of the parser's way and putting it back.
//!
//! `@Sendable` is an ArkTS decorator with no TypeScript spelling, so it cannot reach the
//! parser. It is blanked before parsing and re-inserted as the `"use sendable"` directive at
//! the head of the body it decorated, which is the form the byte-code compiler reads.
//!
//! The other half `process_sendable.js` carries -- an optional member of a `@Sendable` class
//! (`name?: T` -> `name: T | undefined = undefined`) -- is settled on AIM by
//! [`crate::aim::pass::optional_members`] (D11-1). The token scanner that used to do it is
//! kept as the test oracle, and [`optional_member_edits`] is the text release of the settled
//! nodes (AIM keeps no type text, S9-3); `aim_stage` applies it merged with P3's enum edits
//! until D11-6 retires the staged text.

use crate::aim::node::{AimFile, ClassElement, Declaration, PropertyDefinition};
use crate::aim::pass::{visit_declarations, DeclarationPosition};
use crate::build::lex::{matching_delimiter, tokenize, Kind, Token};

/// Words that may stand between `@Sendable` and the declaration it decorates. The reference
/// finds the decorator by name in the declaration's modifier list — `hasDecorator` walks every
/// decorator and never looks at its position — so `@Sendable export class`, `@Sendable abstract
/// class` and `@Sendable @Observed class` all decorate a class. Recognising only the adjacent
/// keyword left the decorator blanked with no directive put back, which is a silently wrong
/// compile rather than a missing one.
const DECLARATION_MODIFIERS: [&str; 6] =
    ["export", "default", "abstract", "declare", "const", "async"];

/// The declarations the masks found, by name: the decorator is gone from the text before the
/// parser sees it, so the declaration a lowered AIM node came from can only be recognised by
/// its name.
///
/// Threaded from `ets_transpile` into `aim_stage::aim_file`, which turns each name into the
/// matching `DirectiveFlags` bit. A name here is the mask's record of a written `@Sendable` /
/// `@Concurrent` — a source-level fact, not a reading of the text.
#[derive(Clone, Debug, Default)]
pub(crate) struct SendableFacts {
    /// `@Sendable class` names (`mask_sendable`).
    pub(crate) classes: Vec<String>,
    /// `@Sendable function` names (`mask_sendable`).
    pub(crate) functions: Vec<String>,
    /// `@Concurrent function` names (`mask_concurrent`).
    pub(crate) concurrent: Vec<String>,
}

impl SendableFacts {
    /// No decorated declaration in this file: the AIM stage has nothing to add.
    pub(crate) fn is_empty(&self) -> bool {
        self.classes.is_empty() && self.functions.is_empty() && self.concurrent.is_empty()
    }
}

/// Blank every `@Sendable`, returning the decorated class and function names.
pub(crate) fn mask_sendable(source: &str) -> (String, Vec<String>, Vec<String>) {
    let tokens = tokenize(source);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut classes = Vec::new();
    let mut functions = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        if !tokens[index].is_punct('@') {
            index += 1;
            continue;
        }
        let Some(name) = tokens.get(index + 1) else {
            break;
        };
        if name.kind != Kind::Ident || name.text != "Sendable" {
            index += 2;
            continue;
        }
        edits.push((
            tokens[index].start,
            name.end,
            " ".repeat(name.end - tokens[index].start),
        ));
        // The declaration it decorates decides where the directive goes.
        let Some(keyword) = declaration_keyword(&tokens, index + 2) else {
            index += 2;
            continue;
        };
        let kind = tokens[keyword].text;
        match kind {
            "class" | "function" => {
                if let Some(declared) = tokens.get(keyword + 1) {
                    if declared.kind == Kind::Ident {
                        if kind == "class" {
                            classes.push(declared.text.to_string());
                        } else {
                            functions.push(declared.text.to_string());
                        }
                    }
                }
            }
            // `processSendableType` (`process_sendable.js`) rebuilds the alias from its name,
            // its type parameters and its type only: every modifier, `export` included, is
            // dropped, so the modifiers are blanked here.
            "type" => {
                for token in &tokens[index + 2..keyword] {
                    // A comment between the modifiers is not a modifier: blanking it would
                    // delete source text the comparison still reads.
                    if token.kind == Kind::Comment {
                        continue;
                    }
                    edits.push((token.start, token.end, " ".repeat(token.end - token.start)));
                }
            }
            _ => {}
        }
        index += 2;
    }
    (
        crate::build::ets_assemble::apply_replacements(source, &edits),
        classes,
        functions,
    )
}

/// The `class`, `function` or `type` keyword the decorator belongs to, walking forward over
/// modifiers and over any further decorators (`@Name` or `@Name(...)`).
fn declaration_keyword(tokens: &[Token<'_>], from: usize) -> Option<usize> {
    let mut index = from;
    while index < tokens.len() {
        let token = &tokens[index];
        if token.is_punct('@') {
            index += 2;
            if tokens.get(index).is_some_and(|t| t.is_punct('(')) {
                let mut depth = 0i32;
                while index < tokens.len() {
                    if tokens[index].is_punct('(') {
                        depth += 1;
                    } else if tokens[index].is_punct(')') {
                        depth -= 1;
                        if depth == 0 {
                            index += 1;
                            break;
                        }
                    }
                    index += 1;
                }
            }
            continue;
        }
        if token.kind == Kind::Ident && DECLARATION_MODIFIERS.contains(&token.text) {
            index += 1;
            continue;
        }
        return (token.kind == Kind::Ident && matches!(token.text, "class" | "function" | "type"))
            .then_some(index);
    }
    None
}

/// One text transform's edits, in `(start, end, replacement)` form, in the coordinates of the
/// text the transform ran on.
pub(crate) type TextEdits = Vec<(usize, usize, String)>;

/// The edit lists [`apply_directives_with_edits`] applied, in order: one per transform.
pub(crate) type TextStages = Vec<TextEdits>;

/// Insert `"use sendable";` at the head of every masked class and function body.
///
/// Test-only since D11-6b: production writes the prologue through
/// [`apply_directives_with_edits`], which needs the edit list as well as the text.
#[cfg(test)]
pub(crate) fn inject_sendable(source: &str, classes: &[String], functions: &[String]) -> String {
    crate::build::ets_assemble::apply_replacements(
        source,
        &inject_sendable_edits(source, classes, functions),
    )
}

/// The edits [`inject_sendable`] applies, for the caller that has to translate positions
/// across the transform (`aim_stage::print_aim_with_edits`, D11-6b's span map).
pub(crate) fn inject_sendable_edits(
    source: &str,
    classes: &[String],
    functions: &[String],
) -> Vec<(usize, usize, String)> {
    if classes.is_empty() && functions.is_empty() {
        return Vec::new();
    }
    let tokens = tokenize(source);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut index = 0usize;
    while index + 1 < tokens.len() {
        let keyword = &tokens[index];
        let name = &tokens[index + 1];
        if keyword.kind != Kind::Ident || name.kind != Kind::Ident {
            index += 1;
            continue;
        }
        let wanted = match keyword.text {
            "class" => classes,
            "function" => functions,
            _ => {
                index += 1;
                continue;
            }
        };
        if !wanted.iter().any(|candidate| candidate == name.text) {
            index += 1;
            continue;
        }
        let Some(open) = tokens.iter().skip(index + 2).find(|t| t.is_punct('{')) else {
            index += 1;
            continue;
        };
        // Only the body that belongs to this declaration, not one nested inside a signature.
        // Only the retired scanner needs the body close; the directive insertion does not.
        #[cfg(test)]
        let Some(close) = matching_delimiter(source, open.start) else {
            index += 1;
            continue;
        };
        // A class carries the directive inside a constructor the compiler generates when the
        // source declares none; a function carries it as its first statement.
        if keyword.text == "class" {
            match constructor_insertion(source, &tokens, index + 2) {
                // An existing constructor takes the directive as its first statement.
                ConstructorInsertion::InBody(at) => {
                    edits.push((at, at, " \"use sendable\";".to_string()))
                }
                // `updateSendableConstructor` (`process_sendable.js`) leaves a declaration
                // without a body alone, and `addConstructorForSendableClass` only runs when the
                // class declares no constructor at all: a bodiless one therefore carries no
                // directive. Writing it into the next member's brace — which is what "the first
                // `{` after `constructor`" finds — is a different program.
                ConstructorInsertion::DeclaredWithoutBody => {}
                ConstructorInsertion::Synthesize => {
                    // `addConstructorForSendableClass` (`process_sendable.js`): the synthesized
                    // constructor forwards to the base when the class extends one
                    // (`n = heritageClauses.some(ExtendsKeyword)`) — a subclass constructor
                    // without `super(...)` throws at run time, so the shape is not cosmetic.
                    let text = if inherits(&tokens, index) {
                        " constructor(...args) { \"use sendable\"; super(...args); }"
                    } else {
                        " constructor() { \"use sendable\"; }"
                    };
                    edits.push((open.start + 1, open.start + 1, text.to_string()));
                }
            }
            // The transform is P2's, settled on AIM and released by this module's
            // `optional_member_edits`; only the tests keep the token scanner, as the oracle
            // that release is held to.
            #[cfg(test)]
            optional_members(source, &tokens, open.start, close, &mut edits);
        } else {
            edits.push((
                open.start + 1,
                open.start + 1,
                " \"use sendable\";".to_string(),
            ));
        }
        index += 2;
    }
    edits
}

/// Where the directive goes in a class, according to the constructors the source declares.
enum ConstructorInsertion {
    /// An existing constructor body starts at this offset.
    InBody(usize),
    /// The class declares constructors but none has a body: no directive, and none synthesized.
    DeclaredWithoutBody,
    /// The class declares no constructor: one is synthesized at the head of the body.
    Synthesize,
}

/// `true` when the class's heritage clauses extend a base class. `extends` inside the type
/// parameter list (`class Box<T extends Base>`) is a constraint, not a heritage clause, so the
/// parameter list is skipped first: the reference reads `heritageClauses`, where that `extends`
/// never appears.
fn inherits(tokens: &[Token<'_>], class_index: usize) -> bool {
    let mut index = class_index + 1;
    if tokens.get(index).is_some_and(|t| t.kind == Kind::Ident) {
        index += 1;
    }
    // Type parameters, with nested generic arguments counted: `Box<T extends Map<A, B>>`.
    if tokens.get(index).is_some_and(|t| t.is_punct('<')) {
        let mut depth = 0i32;
        while index < tokens.len() {
            let token = &tokens[index];
            // `=>` in a type argument (`<T extends () => void>`) closes no argument list.
            if token.is_punct('=') && tokens.get(index + 1).is_some_and(|t| t.is_punct('>')) {
                index += 2;
                continue;
            }
            if token.is_punct('<') {
                depth += 1;
            } else if token.is_punct('>') {
                depth -= 1;
                if depth == 0 {
                    index += 1;
                    break;
                }
            }
            index += 1;
        }
    }
    while let Some(token) = tokens.get(index) {
        if token.is_punct('{') {
            return false;
        }
        if token.kind == Kind::Ident && token.text == "extends" {
            return true;
        }
        index += 1;
    }
    false
}

/// The opening brace of the class body's constructor, when it declares one.
fn constructor_insertion(source: &str, tokens: &[Token<'_>], from: usize) -> ConstructorInsertion {
    let Some(class_open) = tokens.iter().skip(from).find(|t| t.is_punct('{')) else {
        return ConstructorInsertion::Synthesize;
    };
    let Some(class_end) = matching_delimiter(source, class_open.start) else {
        return ConstructorInsertion::Synthesize;
    };
    // A constructor's body is the brace that follows its parameter list, so the parameter list
    // has to be skipped by its own delimiter: `constructor(o: Record<string, number> = {})`
    // holds a brace of its own, and taking it put the directive inside the default value.
    let mut declared = false;
    let mut depth = 0i32;
    for (index, token) in tokens.iter().enumerate() {
        if token.start < class_open.start {
            continue;
        }
        if token.start > class_end {
            break;
        }
        if token.is_punct('{') {
            depth += 1;
            continue;
        }
        if token.is_punct('}') {
            depth -= 1;
            continue;
        }
        // Members sit one level inside the class body; a nested class keeps its own.
        if depth != 1 || token.kind != Kind::Ident || token.text != "constructor" {
            continue;
        }
        let Some(open_paren) = tokens.get(index + 1) else {
            continue;
        };
        if !open_paren.is_punct('(') {
            declared = true;
            continue;
        }
        let Some(close_paren) = matching_delimiter(source, open_paren.start) else {
            declared = true;
            continue;
        };
        let Some(close_index) = token_index_at(tokens, close_paren) else {
            declared = true;
            continue;
        };
        match tokens.get(close_index + 1) {
            Some(body) if body.is_punct('{') => {
                return ConstructorInsertion::InBody(body.start + 1)
            }
            // `constructor();` is a declaration, not a body: the next constructor — an
            // overload implementation — is the one that carries the directive.
            _ => declared = true,
        }
    }
    if declared {
        ConstructorInsertion::DeclaredWithoutBody
    } else {
        ConstructorInsertion::Synthesize
    }
}

/// The index of the token that starts at `offset`.
fn token_index_at(tokens: &[Token<'_>], offset: usize) -> Option<usize> {
    tokens.iter().position(|t| t.start == offset)
}

/// The text release of P2's settled members: in a `@Sendable` class, `name?: T` becomes
/// `name: T | undefined = undefined`.
///
/// The decision is `aim::pass::optional_members`'s -- the class flag P1 settled and the member
/// list AIM carries -- and this function only writes the text the staged tree still needs,
/// because AIM keeps no type text (S9-3). Members are enumerated from their nodes and located by
/// their own span, so the renderer no longer re-scans the class body by token depth; inside the
/// span the suffix is spelled the way the reference spells it (a function type is parenthesized
/// in the union, a written `undefined` is reused, a written initializer is kept).
///
/// The output is byte-identical to the retired `optional_members` scanner over the corpus: the
/// `the_printer_rebuilds_the_directives_the_mask_took_out` gate (test builds still run the
/// scanner on its oracle side) compares the two pipelines, and the three `@Sendable` fixtures'
/// `modules.abc` are compared before and after this batch. D11-6 retires this release with the
/// staged text; until then it is the only way a node-level rewrite reaches the byte code.
///
/// The staged text is released from two AIM-driven renderers now (P2's optional members and P3's
/// enum values, `aim::pass::enum_members`); both read positions from the same `source`, so
/// `aim_stage` merges their edit lists and applies them once through [`apply_edits`].
/// Sequentially applying one list to the other's output would leave the second list pointing
/// into a text it did not measure.
pub(crate) fn optional_member_edits(
    source: &str,
    file: &mut AimFile,
) -> Vec<(usize, usize, String)> {
    let tokens = tokenize(source);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    visit_declarations(&mut file.statements, &mut |position| {
        let class = match position {
            DeclarationPosition::Declaration(Declaration::Class(class))
            | DeclarationPosition::ExportDefaultClass(class) => class,
            _ => return,
        };
        if !class.directives.sendable {
            return;
        }
        for member in &class.members {
            let ClassElement::Property(property) = member else {
                continue;
            };
            member_edits(source, &tokens, property, &mut edits);
        }
    });
    edits
}

/// The edits one optional member needs, inside its own span.
///
/// Positions come from the source -- AIM keeps no type text -- while the member and the class
/// flag come from the nodes. The `?` must sit at the member's own level and follow its key
/// (`Ident ? :`, the triple the old scanner looked for at class-body depth), so an optional
/// parameter inside a function type (`cb?: (a?: string) => void`) or a string / computed key is
/// not mistaken for one, exactly as before.
fn member_edits(
    source: &str,
    tokens: &[Token<'_>],
    property: &PropertyDefinition,
    edits: &mut Vec<(usize, usize, String)>,
) {
    // The tokens' offsets are byte positions in the source, as the span is; the node stores
    // its range as two `u32`s (`AimSpan`), the lexer as `usize`.
    let member_start = property.span.start as usize;
    let member_end = property.span.end as usize;
    let mut depth = 0i32;
    let mut question = None;
    for (index, token) in tokens.iter().enumerate() {
        if token.start < member_start {
            continue;
        }
        if token.start >= member_end {
            break;
        }
        if token.kind != Kind::Punct {
            continue;
        }
        if token.is_punct('{') || token.is_punct('(') || token.is_punct('[') {
            depth += 1;
            continue;
        }
        if token.is_punct('}') || token.is_punct(')') || token.is_punct(']') {
            depth -= 1;
            continue;
        }
        if depth == 0
            && token.is_punct('?')
            && tokens.get(index + 1).is_some_and(|next| next.is_punct(':'))
            && index > 0
            && tokens[index - 1].kind == Kind::Ident
            && tokens[index - 1].start >= member_start
        {
            question = Some(index);
            break;
        }
    }
    let Some(index) = question else {
        return;
    };
    let Some(written) = member_type(source, tokens, index + 2, member_end) else {
        return;
    };
    edits.push((tokens[index].start, tokens[index].end, String::new()));
    // A function type joins the union only in parentheses; one that is already a single
    // parenthesized group is left as written.
    if written.function && !written.parenthesized && !written.reuses_undefined() {
        edits.push((written.start, written.start, "(".to_string()));
        edits.push((written.end, written.end, ")".to_string()));
    }
    let suffix = match (written.reuses_undefined(), written.initializer) {
        (true, true) => "",
        (true, false) => " = undefined",
        (false, true) => " | undefined",
        (false, false) => " | undefined = undefined",
    };
    if !suffix.is_empty() {
        edits.push((written.end, written.end, suffix.to_string()));
    }
}

/// `transformOptionalMemberForSendable` (`process_sendable.js`): in a `@Sendable` class, a
/// property declared `name?: T` becomes `name: T | undefined = undefined`, and one that already
/// writes an initializer keeps it (`init?: string = 'i'` → `init: string | undefined = 'i'`).
///
/// The reference builds the member from the AST; here the member is edited in place: the `?` is
/// removed, ` | undefined` is written before the initializer (or before the terminator), and
/// `= undefined` is added when the source wrote none.
///
/// Two shapes need care. A type that is already a union containing `undefined` is reused as it
/// stands — the reference looks for an `UndefinedKeyword` member of the union and only builds a
/// new union when there is none — so `name?: string | undefined` must not grow a second
/// `| undefined`. A function type is a union member only in parentheses
/// (`(() => void) | undefined = undefined`), which the reference gets from the printer and this
/// text pass writes itself.
#[cfg(test)]
fn optional_members(
    source: &str,
    tokens: &[Token<'_>],
    body_open: usize,
    body_close: usize,
    edits: &mut Vec<(usize, usize, String)>,
) {
    let mut depth = 0i32;
    for (index, token) in tokens.iter().enumerate() {
        if token.start > body_close {
            break;
        }
        if token.start < body_open {
            continue;
        }
        // Every delimiter opens a scope, parentheses and brackets included: a parameter
        // (`constructor(a?: number)`) or an argument is not a class member, and treating one as
        // a member removed its `?` and wrote `| undefined` into the member's body.
        if token.kind == Kind::Punct {
            if token.is_punct('{') || token.is_punct('(') || token.is_punct('[') {
                depth += 1;
                continue;
            }
            if token.is_punct('}') || token.is_punct(')') || token.is_punct(']') {
                depth -= 1;
                continue;
            }
        }
        // Members sit one level inside the class body.
        if depth != 1 || token.kind != Kind::Ident {
            continue;
        }
        let question = tokens.get(index + 1);
        let colon = tokens.get(index + 2);
        if !question.is_some_and(|t| t.is_punct('?')) || !colon.is_some_and(|t| t.is_punct(':')) {
            continue;
        }
        let question = tokens[index + 1];
        let Some(written) = member_type(source, tokens, index + 3, body_close) else {
            continue;
        };
        edits.push((question.start, question.end, String::new()));
        // A function type joins the union only in parentheses; one that is already a single
        // parenthesized group is left as written.
        if written.function && !written.parenthesized && !written.reuses_undefined() {
            edits.push((written.start, written.start, "(".to_string()));
            edits.push((written.end, written.end, ")".to_string()));
        }
        let suffix = match (written.reuses_undefined(), written.initializer) {
            (true, true) => "",
            (true, false) => " = undefined",
            (false, true) => " | undefined",
            (false, false) => " | undefined = undefined",
        };
        if !suffix.is_empty() {
            edits.push((written.end, written.end, suffix.to_string()));
        }
    }
}

/// The type a member was declared with, as far as this text pass has to know it.
struct MemberType {
    /// Byte offset where the type starts.
    start: usize,
    /// Byte offset just past the type's last token.
    end: usize,
    /// The source writes its own initializer after the type.
    initializer: bool,
    /// The type is a union (`|` at its own level).
    union: bool,
    /// The type names `undefined` at its own level.
    undefined: bool,
    /// The type is a function type (`=>` at its own level).
    function: bool,
    /// The whole type is one parenthesized group.
    parenthesized: bool,
}

impl MemberType {
    /// The reference reuses a union that already contains `undefined`
    /// (`transformOptionalMemberForSendable`).
    fn reuses_undefined(&self) -> bool {
        self.union && self.undefined
    }
}

/// Where a member's type ends and what it consists of.
fn member_type(
    source: &str,
    tokens: &[Token<'_>],
    from: usize,
    body_close: usize,
) -> Option<MemberType> {
    let first = tokens.get(from)?;
    if first.start >= body_close {
        return None;
    }
    let mut written = MemberType {
        start: first.start,
        end: first.start,
        initializer: false,
        union: false,
        undefined: false,
        function: false,
        parenthesized: false,
    };
    let mut depth = 0i32;
    let mut previous: Option<&Token<'_>> = None;
    let mut end: Option<usize> = None;
    let mut index = from;
    while index < tokens.len() {
        let token = &tokens[index];
        if token.start >= body_close {
            // The member runs to the closing brace: the source wrote no `;`.
            end = Some(previous.map_or(token.start, |t| t.end));
            break;
        }
        if token.kind == Kind::Punct {
            if token.is_punct('=') && tokens.get(index + 1).is_some_and(|t| t.is_punct('>')) {
                // A function type. `>` here closes no generic argument list.
                if depth == 0 {
                    written.function = true;
                }
                previous = tokens.get(index + 1);
                index += 2;
                continue;
            }
            // The type ends before the separator, so the write goes at its last token.
            let at = previous.map_or(token.start, |t| t.end);
            if depth == 0 && token.is_punct(';') {
                end = Some(at);
                break;
            }
            if depth == 0 && token.is_punct('=') {
                // A lone `=` starts the initializer; `==` is not one.
                if !tokens.get(index + 1).is_some_and(|t| t.is_punct('=')) {
                    written.initializer = true;
                    end = Some(at);
                    break;
                }
            }
            if token.is_punct('{')
                || token.is_punct('(')
                || token.is_punct('[')
                || token.is_punct('<')
            {
                depth += 1;
            } else if token.is_punct('}')
                || token.is_punct(')')
                || token.is_punct(']')
                || token.is_punct('>')
            {
                depth -= 1;
            } else if depth == 0 && token.is_punct('|') {
                written.union = true;
            }
        } else if token.kind == Kind::Ident
            && token.text == "undefined"
            && depth == 0
            // `undefined[]` is an array of undefined, not a member of the union.
            && !tokens
                .get(index + 1)
                .is_some_and(|t| t.is_punct('[') || t.is_punct('.') || t.is_punct('<'))
        {
            written.undefined = true;
        }
        previous = Some(token);
        index += 1;
    }
    written.end = end?;
    // One parenthesized group around the whole type needs no second pair.
    written.parenthesized = first.is_punct('(')
        && matching_delimiter(source, first.start).map(|close| close + 1) == Some(written.end);
    Some(written)
}

/// Blank every `@Concurrent`, returning the decorated function names.
///
/// `@Concurrent` is ArkTS-only and a TypeScript parser rejects a decorator on a function
/// declaration, so it is blanked before the parse and re-inserted as the `"use concurrent"`
/// directive at the head of the body — the form `es2abc` reads to mark the function as runnable
/// by the task pool. The component lowering does this through `process_ui_syntax::mask`, but a
/// plain module never enters that path, so taking only it left every `@Concurrent` function
/// unmarked and the pool refuses it with `The function is not marked as concurrent`
/// (measured: `probeLayaOffMain` present in `ets/modules.abc`, `"use concurrent"` absent).
pub(crate) fn mask_concurrent(source: &str) -> (String, Vec<String>) {
    let tokens = tokenize(source);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut functions: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        if !tokens[index].is_punct('@') {
            index += 1;
            continue;
        }
        let Some(name) = tokens.get(index + 1) else {
            break;
        };
        if name.kind != Kind::Ident || name.text != "Concurrent" {
            index += 2;
            continue;
        }
        edits.push((
            tokens[index].start,
            name.end,
            " ".repeat(name.end - tokens[index].start),
        ));
        let mut at = index + 2;
        while at < tokens.len()
            && tokens[at].kind == Kind::Ident
            && DECLARATION_MODIFIERS.contains(&tokens[at].text)
        {
            at += 1;
        }
        if at + 1 < tokens.len() && tokens[at].text == "function" {
            let declared = &tokens[at + 1];
            if declared.kind == Kind::Ident {
                functions.push(declared.text.to_string());
            }
        }
        index = at + 1;
    }
    (apply_edits(source, edits), functions)
}

/// The edits [`inject_concurrent`] applies, for the caller that has to translate positions
/// across the transform (`aim_stage::print_aim_with_edits`, D11-6b's span map).
pub(crate) fn inject_concurrent_edits(
    source: &str,
    functions: &[String],
) -> Vec<(usize, usize, String)> {
    if functions.is_empty() {
        return Vec::new();
    }
    let tokens = tokenize(source);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut index = 0usize;
    while index + 1 < tokens.len() {
        if tokens[index].kind != Kind::Ident || tokens[index].text != "function" {
            index += 1;
            continue;
        }
        let name = &tokens[index + 1];
        if !functions.iter().any(|candidate| candidate == name.text) {
            index += 1;
            continue;
        }
        let Some(open) = tokens.iter().skip(index + 2).find(|t| t.is_punct('{')) else {
            index += 2;
            continue;
        };
        edits.push((open.end, open.end, " \"use concurrent\";".to_string()));
        index += 2;
    }
    edits
}

/// The text form of the mask facts: `"use sendable"` / `"use concurrent"` written into the
/// body that reads them, the way `es2abc` expects.
///
/// The AIM printer writes the prologue from `DirectiveFlags` on the AIM currency
/// (`build/lower/aim_stage.rs::print_file`), so this is only the path for the moments where no
/// AIM print happens: `HVOLT_AIM=off` (the overall bypass), the text currency's fallback when
/// the lowering refuses a file, and the inject-as-oracle test that holds the printer's rebuild
/// to the old spelling.
///
/// It is the old `inject_sendable` + `inject_concurrent` pair in the old order, so the oracle
/// can compare its output against the printer's byte for byte.
pub(crate) fn apply_directives(source: &str, facts: &SendableFacts) -> String {
    apply_directives_with_edits(source, facts).0
}

/// [`apply_directives`] with the edit list of each of its two transforms, in the order they
/// apply: `[sendable (input = source), concurrent (input = sendable's output)]`. The staging
/// needs them to map the AIM's lowered offsets onto the staged text (D11-6b's `SpanMap`).
pub(crate) fn apply_directives_with_edits(
    source: &str,
    facts: &SendableFacts,
) -> (String, TextStages) {
    let sendable_edits = inject_sendable_edits(source, &facts.classes, &facts.functions);
    let text = crate::build::ets_assemble::apply_replacements(source, &sendable_edits);
    let concurrent_edits = inject_concurrent_edits(&text, &facts.concurrent);
    let printed = apply_edits(&text, concurrent_edits.clone());
    (printed, vec![sendable_edits, concurrent_edits])
}

/// Applies `(start, end, text)` edits in source order.
///
/// Public to the crate because `aim_stage` applies the merged edit list of the two AIM-driven
/// renderers (P2's optional members, P3's enum values) through this one function.
pub(crate) fn apply_edits(source: &str, mut edits: Vec<(usize, usize, String)>) -> String {
    if edits.is_empty() {
        return source.to_string();
    }
    edits.sort_by_key(|(start, _, _)| *start);
    let mut out = String::with_capacity(source.len() + edits.len() * 16);
    let mut prev = 0usize;
    for (start, end, text) in edits {
        out.push_str(&source[prev..start]);
        out.push_str(&text);
        prev = end;
    }
    out.push_str(&source[prev..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decorator is blanked and the name recorded, and the directive comes back inside
    /// the body.
    #[test]
    fn a_sendable_class_gets_the_directive_inside_its_body() {
        let src = "@Sendable\nclass Box {\n  value: number = 0;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        assert!(!masked.contains("@Sendable"), "{masked}");
        assert_eq!(classes, vec!["Box".to_string()]);
        assert!(functions.is_empty());
        let restored = inject_sendable(&masked, &classes, &functions);
        assert!(
            restored.contains("constructor() { \"use sendable\"; }"),
            "a class without a constructor gets one: {restored}"
        );
    }

    /// A modifier between the decorator and the class does not lose the directive: the
    /// reference finds the decorator by name, wherever it stands in the modifier list.
    #[test]
    fn a_modifier_after_the_decorator_keeps_the_directive() {
        for src in [
            "@Sendable\nexport class Box {\n  value: number = 0;\n}\n",
            "@Sendable\nabstract class Box {\n  value: number = 0;\n}\n",
        ] {
            let (masked, classes, functions) = mask_sendable(src);
            assert_eq!(classes, vec!["Box".to_string()], "{src}");
            let restored = inject_sendable(&masked, &classes, &functions);
            assert!(
                restored.contains("constructor() { \"use sendable\"; }"),
                "{src} -> {restored}"
            );
            assert!(!restored.contains("@Sendable"), "{restored}");
        }
    }

    /// A second decorator after `@Sendable` is walked over as well.
    #[test]
    fn another_decorator_after_sendable_keeps_the_directive() {
        let src = "@Sendable\n@Observed\nclass Box {\n  value: number = 0;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        assert_eq!(classes, vec!["Box".to_string()]);
        let restored = inject_sendable(&masked, &classes, &functions);
        assert!(
            restored.contains("constructor() { \"use sendable\"; }"),
            "{restored}"
        );
    }

    /// `@Sendable` on a type alias drops every modifier, `export` included, and puts no
    /// directive anywhere (`processSendableType`).
    #[test]
    fn a_sendable_type_alias_loses_its_modifiers() {
        let src = "@Sendable\nexport type Callback = (n: number) => string;\n";
        let (masked, classes, functions) = mask_sendable(src);
        assert!(classes.is_empty() && functions.is_empty());
        let restored = inject_sendable(&masked, &classes, &functions);
        assert!(
            restored.contains("type Callback = (n: number) => string;"),
            "{restored}"
        );
        assert!(!restored.contains("export"), "{restored}");
        assert!(!restored.contains("use sendable"), "{restored}");
    }

    /// A `@Sendable` class member written `name?: T` gets `| undefined` and an initializer.
    #[test]
    fn a_sendable_optional_member_gets_undefined_and_an_initializer() {
        let src = "@Sendable\nclass Box {\n  value?: number;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(
            out.contains("value: number | undefined = undefined"),
            "{out}"
        );
    }

    /// A member that writes its own initializer keeps it.
    #[test]
    fn a_sendable_optional_member_keeps_its_initializer() {
        let src = "@Sendable\nclass Box {\n  init?: string = 'i';\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(out.contains("init: string | undefined = 'i'"), "{out}");
    }

    /// A type that already is a union containing `undefined` is reused, not extended.
    #[test]
    fn an_existing_undefined_union_is_reused() {
        let src = "@Sendable\nclass Box {\n  value?: string | undefined;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(
            out.contains("value: string | undefined = undefined"),
            "{out}"
        );
        assert!(!out.contains("undefined | undefined"), "{out}");
    }

    /// A function-typed member joins the union in parentheses.
    #[test]
    fn a_function_typed_member_is_parenthesized() {
        let src = "@Sendable\nclass Box {\n  cb?: () => void;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(
            out.contains("cb: (() => void) | undefined = undefined"),
            "{out}"
        );
    }

    /// A member without the question token is untouched.
    #[test]
    fn a_required_member_is_untouched() {
        let src = "@Sendable\nclass Box {\n  plain: boolean = false;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(out.contains("plain: boolean = false;"), "{out}");
    }

    /// A parameter's `?` is not a member's: the constructor is left as written.
    #[test]
    fn a_constructor_parameter_is_not_an_optional_member() {
        let src = "@Sendable\nclass Box {\n  a: number = 1;\n  constructor(a?: number) {\n    this.a = a ?? 1;\n  }\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(out.contains("constructor(a?: number)"), "{out}");
        assert!(out.contains("this.a = a ?? 1;"), "{out}");
        assert!(!out.contains("this.a | undefined"), "{out}");
    }

    /// A class that is not `@Sendable` keeps its optional member as written.
    #[test]
    fn an_optional_member_outside_a_sendable_class_is_untouched() {
        let src = "@Sendable\nclass Box {\n  value: number = 0;\n}\nclass Plain {\n  other?: number;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(out.contains("other?: number;"), "{out}");
    }

    /// A decorated function gets the directive as its first statement.
    #[test]
    fn a_sendable_function_gets_the_directive_first() {
        let src = "@Sendable\nfunction run() {\n  return 1;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        assert_eq!(functions, vec!["run".to_string()]);
        let restored = inject_sendable(&masked, &classes, &functions);
        assert!(
            restored.contains("function run() { \"use sendable\";"),
            "{restored}"
        );
    }

    /// The directive goes inside the constructor's body, not inside a braced default value in
    /// its parameter list.
    #[test]
    fn a_braced_default_value_does_not_take_the_directive() {
        let src = "@Sendable\nclass Box {\n  a: number = 1;\n  constructor(o: Record<string, number> = {}) {\n    this.a = 1;\n  }\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(out.contains("= {})"), "{out}");
        assert!(!out.contains("= { \"use sendable\""), "{out}");
        // The directive is written at the head of the body, on the brace's own line.
        assert!(out.contains("= {}) { \"use sendable\";"), "{out}");
    }

    /// A bodiless constructor declaration takes no directive, and none is synthesized.
    #[test]
    fn a_bodiless_constructor_takes_no_directive() {
        let src = "@Sendable\nclass Box {\n  a: number = 1;\n  constructor();\n  method(): number {\n    return this.a;\n  }\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(!out.contains("use sendable"), "{out}");
        assert!(
            out.contains("method(): number {\n    return this.a;"),
            "{out}"
        );
    }

    /// An overloaded constructor puts the directive in the implementation's body.
    #[test]
    fn an_overloaded_constructor_takes_the_directive_in_its_body() {
        let src = "@Sendable\nclass Box {\n  a: number = 1;\n  constructor();\n  constructor(a?: number) {\n    this.a = a ?? 1;\n  }\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(
            out.contains("constructor();\n  constructor(a?: number) { \"use sendable\";"),
            "{out}"
        );
    }

    /// `extends` in the type parameter list is a constraint: no `super(...args)`.
    #[test]
    fn a_type_parameter_constraint_is_not_inheritance() {
        let src =
            "@Sendable\nclass Box<T extends Base> {\n  value: T | undefined = undefined;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(out.contains("constructor() { \"use sendable\"; }"), "{out}");
        assert!(!out.contains("super(...args)"), "{out}");
    }

    /// A real base class still forwards the arguments.
    #[test]
    fn a_base_class_forwards_the_arguments() {
        let src = "@Sendable\nclass Box<T extends Base> extends Base {\n  value: number = 0;\n}\n";
        let (masked, classes, functions) = mask_sendable(src);
        let out = inject_sendable(&masked, &classes, &functions);
        assert!(
            out.contains("constructor(...args) { \"use sendable\"; super(...args); }"),
            "{out}"
        );
    }

    /// The retired scanner's answer alone: `optional_members` over the classes the mask named,
    /// with no directive insertion, so the renderer can be held to it without the oracle path
    /// masking a member the renderer missed.
    fn scanner_text(source: &str, classes: &[String]) -> String {
        let tokens = tokenize(source);
        let mut edits: Vec<(usize, usize, String)> = Vec::new();
        for class in classes {
            let mut index = 0usize;
            while index + 1 < tokens.len() {
                let keyword = &tokens[index];
                let name = &tokens[index + 1];
                if keyword.kind == Kind::Ident
                    && keyword.text == "class"
                    && name.kind == Kind::Ident
                    && name.text == class.as_str()
                {
                    let Some(open) = tokens.iter().skip(index + 2).find(|t| t.is_punct('{')) else {
                        break;
                    };
                    let Some(close) = matching_delimiter(source, open.start) else {
                        break;
                    };
                    optional_members(source, &tokens, open.start, close, &mut edits);
                    break;
                }
                index += 1;
            }
        }
        apply_edits(source, edits)
    }

    /// The renderer writes exactly what the retired scanner wrote, member for member.
    ///
    /// The shapes are the ones `transformOptionalMemberForSendable` distinguishes: no
    /// initializer, a written one, an existing `undefined` operand, a function type (which the
    /// union parenthesizes), a plain member, a constructor parameter (not a member at all), and
    /// a string key (neither implementation rewrites one). This is the shape-level oracle; the
    /// corpus-level one is `the_printer_rebuilds_the_directives_the_mask_took_out`, and the
    /// product-level one is the three fixtures' `modules.abc` compared before and after.
    #[test]
    fn the_renderer_writes_what_the_retired_scanner_wrote() {
        let sources = [
            "class Box {\n  value?: number;\n}\n",
            "class Box {\n  init?: string = 'i';\n}\n",
            "class Box {\n  value?: number | undefined;\n}\n",
            "class Box {\n  plain: boolean = false;\n}\n",
            "class Box {\n  cb?: () => void;\n}\n",
            "class Box {\n  constructor(a?: number) {}\n  value?: number;\n}\n",
            "class Box {\n  'quoted'?: number;\n  value?: number;\n}\n",
        ];
        let classes = vec!["Box".to_string()];
        let facts = SendableFacts {
            classes: classes.clone(),
            ..Default::default()
        };
        for source in sources {
            let mut nodes = crate::build::lower::aim_stage::aim_file(source, &facts)
                .expect("the default base lowers the member shapes");
            let rendered = apply_edits(source, optional_member_edits(source, &mut nodes));
            assert_eq!(rendered, scanner_text(source, &classes), "{source}");
        }
    }
}
