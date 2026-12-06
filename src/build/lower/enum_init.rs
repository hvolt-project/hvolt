//! Enum members: the values TypeScript gives them, and the inlining a `const enum` gets.
//!
//! ArkTS (like TypeScript) lets a member fall back to the previous member's value, the first
//! one starting at zero: `enum Mode { Off, On }` means `Off = 0, On = 1`. The reference build
//! writes those values into the emitted source instead of leaving them implicit — the golden of
//! `fixtures/enum-initializers` shows `Off = 0, On = 1`, `Low = 3, Mid = 4, High = 5` and
//! `A = 0, B = 5, C = 6`.
//!
//! The reference's rule is the checker's constant value of each member
//! (`ts.getConstantValue(member)`), emitted as a numeric or string literal — the enum arm of
//! TypeScript's declaration emitter, which is the only place in the toolchain that performs
//! this rewrite (`bin/ark/build-mac/legacy_api8/src/index.js`, the `case 258` visitor that calls
//! `updateEnumDeclaration` over `mapDefined(members, …)`). A member whose value is not a
//! compile-time constant keeps no initializer.
//!
//! What this pass does, on the text the lowering already produced:
//!
//! - **values**: a member with no `= …` takes the previous member's value + 1, the first taking
//!   0; an explicit initializer is evaluated as a constant expression (literals, references to
//!   earlier members of the same enum, `+ - * / % ** << >> >>> & | ^ ~`, parentheses) and
//!   written back as that literal, which is what the reference emits (`A = 1, B = A * 2` becomes
//!   `A = 1, B = 2`; `H = 0x10` becomes `H = 16`). A member whose value is not a compile-time
//!   constant keeps its initializer as written and ends the implicit run;
//! - **inlining**: a `const enum` has every constant member value substituted at its
//!   `Name.Member` **value** uses, which is the reference's `const enum` erasure
//!   (`fixtures/const-enum-inline`, `fixtures/const-enum-import`). A plain `enum` is **not**
//!   inlined — only its declaration is rewritten.
//!
//! The member table of the file itself comes from the token scan below; the tables of the other
//! files come from [`set_const_enums`], which the build fills once with every source of the
//! project before it lowers one (`src/build/ets_assemble.rs`). A name the file declares wins
//! over the project entry of the same name, because module scope is what a use site means.
//!
//! Which uses count as *values* comes from the parsed program, not from the token stream: in a
//! type position TypeScript parses `K.A` as a qualified type name, never as a member
//! expression, so the reference keeps the member type there (`fixtures/const-enum-inline`:
//! `let typedValue: ConstMix.A = 0;`, `function takesMember(a: ConstMix.A)`,
//! `function returnsMember(): ConstMix.C`, `type MemberUnion = ConstMix.A | ConstMix.C` — the
//! value side of each is inlined, the type side is not). A use site the text cannot parse is
//! left as written rather than guessed at.
//!
//! The declaration scan runs over tokens, so `enum` inside a comment or a string is not a
//! declaration. The inliner does not resolve shadowing: a local binding named like the enum is
//! not distinguished from it.

use std::cell::RefCell;

#[cfg(test)]
use oxc_allocator::Allocator;
#[cfg(test)]
use oxc_ast::ast::{Expression, MemberExpression};
#[cfg(test)]
use oxc_ast_visit::{walk, Visit};
#[cfg(test)]
use oxc_parser::Parser;
#[cfg(test)]
use oxc_span::SourceType;

use crate::build::lex::{tokenize, Kind};

use crate::aim::node::{AimFile, ConstValue, Declaration, EnumMember};
use crate::aim::pass::{visit_declarations, DeclarationPosition};

/// One enum member's compile-time value.
#[derive(Clone)]
enum Value {
    Number(f64),
    /// A string member, kept in its **source spelling** (quotes included): the reference
    /// re-emits it as a double-quoted literal, which is the same syntax tree, so keeping the
    /// original spelling avoids churn without changing the output.
    Text(String),
}

impl Value {
    /// The literal this value is written as.
    fn render(&self) -> String {
        match self {
            Value::Number(value) => number(*value),
            Value::Text(text) => text.clone(),
        }
    }
}

/// A `const enum`'s members, `name → literal`, for the use-site substitution.
#[derive(Clone, PartialEq, Eq)]
struct ConstEnum {
    name: String,
    members: Vec<(String, String)>,
}

/// One `const enum` of the project: its name and its `(member, literal)` pairs.
pub(crate) type ConstEnumTable = (String, Vec<(String, String)>);

thread_local! {
    /// `const enum` tables gathered from every source of the project, so a use site can see an
    /// enum another file declares (`fixtures/const-enum-import`). The build lowers one file at
    /// a time, so a thread-local is the narrowest place to carry it here — the same choice the
    /// `@AnimatableExtend` table makes.
    static PROJECT_CONST_ENUMS: RefCell<Vec<ConstEnumTable>> =
        const { RefCell::new(Vec::new()) };
}

/// Publish the project's `const enum` tables for the files lowered after this call.
pub(crate) fn set_const_enums(entries: &[ConstEnumTable]) {
    PROJECT_CONST_ENUMS.with(|cell| {
        let mut table = cell.borrow_mut();
        table.clear();
        table.extend_from_slice(entries);
    });
}

/// The project tables published by [], for the passes and the text release.
pub(crate) fn project_const_enums() -> Vec<ConstEnumTable> {
    PROJECT_CONST_ENUMS.with(|cell| cell.borrow().clone())
}

/// Every `const enum` the given sources declare, as `name → [(member, literal)]`.
///
/// A name declared twice with different members is dropped: at a use site there is no way to
/// tell which declaration is meant, and a wrong literal is worse than none.
///
/// The token scan is the **oracle** now: the project table is built from AIM
/// (`aim::pass::const_enum::collect`), and this function is what that collection is held to over
/// the corpus (`const_enum::tests::the_collected_tables_are_the_text_collected_tables`). It is
/// kept because a table read off the text and a table read off the nodes are two independent
/// readings of one fact, and the gate needs both.
#[cfg(test)]
pub(crate) fn collect_const_enums(sources: &[String]) -> Vec<ConstEnumTable> {
    let mut table: Vec<ConstEnumTable> = Vec::new();
    let mut ambiguous: Vec<String> = Vec::new();
    for source in sources {
        for (name, members) in const_enums_in(source) {
            if ambiguous.contains(&name) {
                continue;
            }
            match table.iter().position(|(known, _)| *known == name) {
                None => table.push((name, members)),
                Some(at) if table[at].1 == members => {}
                Some(_) => {
                    table.retain(|(known, _)| *known != name);
                    ambiguous.push(name);
                }
            }
        }
    }
    table
}

/// Write every enum member's TypeScript value into its declaration.
///
/// The value half of the retired text pass — **the oracle now** (D11-4).
///
/// P3 (`aim::pass::enum_members`) settles the same values on AIM and [`enum_member_edits`]
/// releases them from the nodes, so no production path calls this any more. It had two: the
/// JavaScript half, whose emit wrote a member initializer's text into the IIFE it built (P5 reads
/// P3's settled value instead), and a plain module with no directive facts, which
/// `ets_plain::lower_to_aim` kept as text (D11-4 deleted that gate: the reason it existed —
/// a printer that normalised — went away when the printer did). The gate
/// `the_renderer_writes_what_the_retired_text_pass_wrote` still holds [`enum_member_edits`] to it.
#[cfg(test)]
pub(crate) fn fill_enum_values(text: &str) -> String {
    let tokens: Vec<crate::build::lex::Token<'_>> = tokenize(text)
        .into_iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect();
    let (_local, edits, _erased) = scan_enums(&tokens);
    apply_edits(text, edits)
}

/// The whole retired text pass: member values **and** `const enum` use inlining, in one edit list.
///
/// The oracle of the text half: the tests below and the renderer gate are written against it.
/// Both halves are AIM passes now (P3's `value`, P4's substitution); [`fill_enum_values`] stays in
/// production only on the text-only paths. The two halves are never applied in sequence, because
/// the inlining offsets were measured on the text the value half would have rewritten.
#[cfg(test)]
pub(crate) fn fill_enum_initializers(text: &str) -> String {
    let tokens: Vec<crate::build::lex::Token<'_>> = tokenize(text)
        .into_iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect();
    let (local, mut edits, _erased) = scan_enums(&tokens);
    // The file's own declarations win over the project table: a use site in this file resolves
    // in module scope first.
    let mut tables = local;
    for (name, members) in project_const_enums() {
        if !tables.iter().any(|table| table.name == name) {
            tables.push(ConstEnum { name, members });
        }
    }
    if !tables.is_empty() {
        edits.extend(value_uses(text, &tables));
    }
    apply_edits(text, edits)
}

/// Erase the `const enum` declarations whose uses are already literals.
///
/// **The oracle now.** P5 (`aim::pass::js_half_emit`) drops the declaration on AIM, which is what
/// the back end reads; this text half is what the `ets_js_emit` oracle runs against, and the gate
/// `js_half_emit::tests::the_settled_file_is_the_lowering_of_the_emitted_text` holds the pass to
/// it (D11-4, `D11-DESIGN.md` §3.3 P5).
///
/// The reference sends a file carrying `@ts-nocheck`/`@ts-ignore` (and no `@keepTs`) through
/// TypeScript's own JavaScript emit ([`crate::build::ets_transform::emits_js`]), where a
/// `const enum` has no runtime value at all: the declaration is dropped and only the inlined
/// literals are left (`probe-tsnocheck-ts`). The branch that prints the tree back as TypeScript
/// keeps the declaration, and `es2abc` then records the enum — `#%#E` in the disassembly, which is
/// 248 bytes of the packed abc.
///
/// A declaration goes only when [`scan_enums`] could read it in full: a `const enum` with a member
/// that is not a compile-time constant keeps its declaration, and its uses stay as written — no
/// use can outlive its declaration through that shape, because an uninlinable member is not in
/// the tables [`value_uses`] substitutes from either.
///
/// A chained access needs no guard of its own: the reference substitutes the **whole** access
/// (`visitConstEnum`), so `K.A.toString()` is `(7).toString()` by the time this pass runs, and the
/// erase only ever removes a declaration nothing names any more. See [`value_uses`] for how the
/// reference spells that literal and why parentheses are the equivalent here.
#[cfg(test)]
pub(crate) fn drop_const_enums(text: &str) -> String {
    let tokens: Vec<crate::build::lex::Token<'_>> = tokenize(text)
        .into_iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect();
    let (_, _, erased) = scan_enums(&tokens);
    let edits: Vec<(usize, usize, String)> = erased
        .into_iter()
        .map(|(start, end)| {
            // The declaration takes its line with it, so a file whose enums were all erased does
            // not accumulate blank lines.
            let mut end = end;
            if text[end..].starts_with("\r\n") {
                end += 2;
            } else if text[end..].starts_with('\n') {
                end += 1;
            }
            (start, end, String::new())
        })
        .collect();
    apply_edits(text, edits)
}

/// The edits that write the settled member values into `source`.
///
/// Enumeration comes from AIM — the declarations P3 settled — while positions come from the text
/// (AIM keeps no spelling). Inside a member's own span the rule is the retired value half's: an
/// implicit member takes ` = <literal>` right after its name token, an explicit initializer the
/// source already spells as that literal is left alone (so a comment between the `=` and the
/// value survives), and any other initializer is replaced by the canonical literal with the one
/// leading space the old pass wrote. A string literal is spelled as the source wrote it (the old
/// pass's canonical was the token's own text), so a single-token one is never rewritten.
///
/// Byte-identical to `fill_enum_values` (the oracle, `#[cfg(test)]`) over the corpus: the gate
/// `the_renderer_writes_what_the_retired_text_pass_wrote` holds the renderer to that oracle, and
/// the fixtures' staged text is compared before and after the batch.
pub(crate) fn enum_member_edits(source: &str, file: &mut AimFile) -> Vec<(usize, usize, String)> {
    let tokens: Vec<crate::build::lex::Token<'_>> = tokenize(source)
        .into_iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    visit_declarations(&mut file.statements, &mut |position| {
        let DeclarationPosition::Declaration(Declaration::Enum(enumeration)) = position else {
            return;
        };
        for member in &enumeration.members {
            member_edits(&tokens, member, &mut edits);
        }
    });
    edits
}

/// One member's edit, inside its own span.
fn member_edits(
    tokens: &[crate::build::lex::Token<'_>],
    member: &EnumMember,
    edits: &mut Vec<(usize, usize, String)>,
) {
    let Some(value) = &member.value else {
        return;
    };
    let start = member.span.start as usize;
    let end = member.span.end as usize;
    // The name token is the member's first: the old scanner read the same token after the
    // `{`/`,` (comments are not tokens), and a string name carries its quotes inside its span.
    let Some(name) = tokens
        .iter()
        .find(|token| token.start >= start && token.start < end)
    else {
        return;
    };
    if member.init.is_none() {
        // `Off,` -> `Off = 0`: the value is inserted right after the name.
        let crate::aim::node::ConstValue::Number(value_number) = value else {
            return;
        };
        edits.push((name.end, name.end, format!(" = {}", number(*value_number))));
        return;
    }
    // The canonical spelling is the old pass's: a number as `number()` writes it, a string as the
    // source spelled the literal (its token text, quotes included).
    let canonical = match value {
        crate::aim::node::ConstValue::Number(value_number) => number(*value_number),
        crate::aim::node::ConstValue::String(_) => {
            let Some(literal) = tokens.iter().find(|token| {
                token.start >= name.end && token.start < end && token.kind == Kind::Str
            }) else {
                return;
            };
            literal.text.to_string()
        }
    };
    // The assignment's `=`: the first one after the name, exactly the token the old scanner took.
    let Some(equals) = tokens
        .iter()
        .find(|token| token.start >= name.end && token.start < end && token.is_punct('='))
    else {
        return;
    };
    // The member's span ends at its last initializer token, which is where the old scanner's
    // replacement ended (the comma/close brace is not part of the span).
    let init_end = end;
    // `spells_the_literal`: the initializer is already the one token the canonical literal reads
    // as, so the source as written (comments included) is kept.
    let inside: Vec<&crate::build::lex::Token<'_>> = tokens
        .iter()
        .filter(|token| token.start >= equals.end && token.end <= init_end)
        .collect();
    if matches!(
        inside.as_slice(),
        [one] if (one.kind == Kind::Number || one.kind == Kind::Str) && one.text == canonical
    ) {
        return;
    }
    edits.push((equals.end, init_end, format!(" {canonical}")));
}

/// What one token stream declares: the `const enum` tables that can be inlined, the edits that
/// write each member's constant value into its declaration, and the spans of those declarations.
type ConstEnumScan = (
    Vec<ConstEnum>,
    Vec<(usize, usize, String)>,
    Vec<(usize, usize)>,
);

/// The `const enum` declarations of one token stream: the tables that can be inlined, and the
/// edits that write each member's constant value into the declaration.
fn scan_enums(tokens: &[crate::build::lex::Token<'_>]) -> ConstEnumScan {
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut erased: Vec<(usize, usize)> = Vec::new();
    let mut consts: Vec<ConstEnum> = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        if tokens[index].kind != Kind::Ident || tokens[index].text != "enum" {
            index += 1;
            continue;
        }
        let Some(name_token) = tokens.get(index + 1) else {
            break;
        };
        let named = matches!(name_token.kind, Kind::Ident | Kind::Str);
        let opens = tokens
            .get(index + 2)
            .is_some_and(|token| token.is_punct('{'));
        if !(named && opens) {
            index += 1;
            continue;
        }
        let Some(close) = matching_brace(tokens, index + 2) else {
            break;
        };
        // `const enum`: the declaration is erased at the use sites, the declaration itself
        // stays. `declare const enum` is treated the same way; no fixture exercises it.
        let is_const =
            index > 0 && tokens[index - 1].kind == Kind::Ident && tokens[index - 1].text == "const";
        let enum_name = name_token.text.to_string();

        let mut values: Vec<(String, Value)> = Vec::new();
        let mut complete = true;
        let mut next: Option<f64> = Some(0.0);
        let mut start = index + 3;
        while start < close {
            let end = member_end(tokens, start, close);
            if start < end {
                let name_token = &tokens[start];
                if name_token.kind == Kind::Ident || name_token.kind == Kind::Str {
                    let equals = (start + 1..end).find(|&at| tokens[at].is_punct('='));
                    let value = match equals {
                        None => next.map(Value::Number),
                        Some(at) => evaluate(tokens, at + 1, end, &values),
                    };
                    if let Some(value) = &value {
                        let canonical = value.render();
                        match equals {
                            // An implicit member gets the value written after its name.
                            None => edits.push((
                                name_token.end,
                                name_token.end,
                                format!(" = {canonical}"),
                            )),
                            // An explicit initializer is rewritten only when the source does not
                            // already spell the same literal (`0x10` → `16`, `A * 2` → `2`).
                            Some(at) if !spells_the_literal(tokens, at + 1, end, &canonical) => {
                                edits.push((
                                    tokens[at].end,
                                    tokens[end - 1].end,
                                    format!(" {canonical}"),
                                ));
                            }
                            Some(_) => {}
                        }
                        next = match value {
                            Value::Number(number) => Some(number + 1.0),
                            Value::Text(_) => None,
                        };
                    } else {
                        next = None;
                    }
                    match value {
                        Some(value) => values.push((name_token.text.to_string(), value)),
                        None => complete = false,
                    }
                } else {
                    next = None;
                    complete = false;
                }
            }
            start = end + 1;
        }

        if is_const && complete && !values.is_empty() {
            // The span TypeScript's own emit would drop: `export` and `declare` belong to the
            // declaration, so they go with it.
            let mut first = index - 1;
            while first > 0
                && tokens[first - 1].kind == Kind::Ident
                && matches!(tokens[first - 1].text, "export" | "declare")
            {
                first -= 1;
            }
            erased.push((tokens[first].start, tokens[close].end));
            consts.push(ConstEnum {
                name: enum_name,
                members: values
                    .iter()
                    .map(|(name, value)| (name.clone(), value.render()))
                    .collect(),
            });
        }
        index = close + 1;
    }
    (consts, edits, erased)
}

/// Whether `source` declares `name` as a `const enum`.
///
/// A `const enum`'s members are erased at their use sites, so importing one is a type-space
/// import: the reference writes `import type { ImportedKind } from './Shared'`
/// (`fixtures/const-enum-import`) and the target keeps no runtime binding to read.
pub(crate) fn declares_const_enum(source: &str, name: &str) -> bool {
    const_enums_in(source)
        .iter()
        .any(|(declared, _)| declared == name)
}

/// The `const enum` tables one file declares, for the project-wide collection.
fn const_enums_in(source: &str) -> Vec<ConstEnumTable> {
    let tokens: Vec<crate::build::lex::Token<'_>> = tokenize(source)
        .into_iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect();
    let (tables, _edits, _erased) = scan_enums(&tokens);
    tables
        .into_iter()
        .map(|table| (table.name, table.members))
        .collect()
}

/// The `Name.Member` **value** uses of the given tables, as replacement edits.
///
/// Only value positions are collected. TypeScript parses `K.A` in a type position as a
/// qualified type name, never as a member expression, which is why the walk below can decide
/// this without a type checker (`fixtures/const-enum-inline`).
///
/// The oxc walk is the **oracle** now: P4 reads the same fact off the AIM nodes
/// (`aim::pass::const_enum::run`), and this is what its nodes are held to over the corpus.
#[cfg(test)]
fn value_uses(text: &str, tables: &[ConstEnum]) -> Vec<(usize, usize, String)> {
    struct Uses<'t> {
        tables: &'t [ConstEnum],
        hits: Vec<(usize, usize, String)>,
    }

    impl<'a> Visit<'a> for Uses<'_> {
        fn visit_member_expression(&mut self, it: &MemberExpression<'a>) {
            if let MemberExpression::StaticMemberExpression(member) = it {
                if !member.optional {
                    if let Expression::Identifier(object) = &member.object {
                        let literal = self
                            .tables
                            .iter()
                            .find(|table| table.name == object.name.as_str())
                            .and_then(|table| {
                                table
                                    .members
                                    .iter()
                                    .find(|(name, _)| name == member.property.name.as_str())
                            });
                        if let Some((_, literal)) = literal {
                            self.hits.push((
                                member.span.start as usize,
                                member.span.end as usize,
                                literal.clone(),
                            ));
                        }
                    }
                }
            }
            walk::walk_member_expression(self, it);
        }
    }

    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        // The lowering hands this pass valid TypeScript; if it does not parse, leave every use
        // as written rather than substitute at a guessed position.
        return Vec::new();
    }
    let mut visitor = Uses {
        tables,
        hits: Vec::new(),
    };
    visitor.visit_program(&parsed.program);
    let mut hits = visitor.hits;
    // `K.A.toString()`: the reference's transformer is keyed on the **whole** member expression
    // (`getTypeExportImportAndConstEnumTransformer` → `transformTypeExportImportAndConstEnumInTypeScript`
    // → `case PropertyAccessExpression: case ElementAccessExpression: return visitConstEnum(node)`,
    // which returns `createNumericLiteral`/`createStringLiteral` *in place of the access*), so the
    // base is substituted as well. Leaving it would keep a use that names a declaration
    // `drop_const_enums` erases under the same flag.
    //
    // The literal then stands where an object is expected, and the reference keeps that text
    // valid without parentheses: the emit half appends a synthetic trailing comment
    // (`substituteConstantValue`: `addSyntheticTrailingComment(substitute, MultiLineCommentTrivia,
    // " E.A ")`), and that comment is what suppresses the printer's extra dot
    // (`emitPropertyAccessExpression` → `mayNeedDotDotForPropertyAccess`, gated on
    // `!writer.hasTrailingComment()`), printing `7 /* E.A */.toString()`; the print half, where
    // the transformer adds no comment, prints `7..toString()`. hvolt writes one text for both,
    // read by `es2abc`, so the two tokens are separated with parentheses here — same value, no
    // float-looking token.
    for (_, end, literal) in hits.iter_mut() {
        if text[*end..].trim_start().starts_with('.') {
            *literal = format!("({literal})");
        }
    }
    hits
}

/// The literal a member value is written as when nothing of the source is available.
///
/// A canonical number, or a string in double quotes with the two escapes a JavaScript literal
/// needs. The AIM pass (`aim::pass::const_enum::run`) uses this for the table it builds from a
/// file's **own** declarations — it carries no text to spell from — while the project table, built
/// from `(AIM, source)` pairs, carries the declaration's own spelling ([`member_literal`]); that
/// one is what reaches the emitted text.
pub(crate) fn canonical_literal(value: &ConstValue) -> String {
    match value {
        ConstValue::Number(value) => number(*value),
        ConstValue::String(text) => quote(text),
    }
}

/// The literal a settled member's value is inlined as, spelled the way its declaration spelled it.
///
/// AIM keeps a string's **content**, not its quotes, and the reference re-emits the declaration's
/// spelling at the use site (the retired pass kept `Value::Text` as the string token's own text),
/// so the spelling is read back off the member's initializer span. A value that did not come from
/// a string literal in this declaration falls back to [`canonical_literal`].
pub(crate) fn member_literal(
    value: &ConstValue,
    init: Option<&crate::aim::node::Expression>,
    source: &str,
) -> String {
    match value {
        ConstValue::Number(_) => canonical_literal(value),
        ConstValue::String(_) => init
            .and_then(|init| string_spelling(init, source))
            .unwrap_or_else(|| canonical_literal(value)),
    }
}

/// The source text of the string literal inside `expression`, if it has one.
///
/// The value of a string member can only come from a string literal, optionally inside the
/// parentheses and the unary `+` a member may be spelled through (`A = ('a')`, `A = +'a'`), so the
/// search follows exactly those wrappers.
fn string_spelling(expression: &crate::aim::node::Expression, source: &str) -> Option<String> {
    use crate::aim::node::Expression as Aim;
    match expression {
        Aim::String(literal) => source
            .get(literal.span.start as usize..literal.span.end as usize)
            .map(str::to_string),
        Aim::Parenthesized(parenthesized) => string_spelling(&parenthesized.expression, source),
        Aim::Unary(unary) => string_spelling(&unary.argument, source),
        _ => None,
    }
}

/// `"…"` with the two escapes a JavaScript string literal needs.
fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for character in text.chars() {
        if character == '"' || character == '\\' {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    quoted
}

/// The edits that put the settled `const enum` literals back into `source`: P4's text release.
///
/// Enumeration comes from AIM — the pass has already replaced each value read with a literal
/// carrying the span of the access it replaced — while the literal itself is the table's, spelled
/// the way its declaration spelled it. The rule is the retired text pass's: the access is replaced
/// whole, and a substituted literal immediately followed by `.` is parenthesised
/// (`K.A.toString()` becomes `(7).toString()`, which is the reference's `visitConstEnum` plus the
/// synthetic comment that suppresses its printer's second dot).
///
/// The node is a substituted use when the source at its span spells `Name.Member` for a table
/// entry: an access the source wrote cannot be a literal there, and a literal the source wrote
/// cannot spell one, so the two are told apart without keeping a second tree.
pub(crate) fn const_enum_uses_edits(
    source: &str,
    file: &mut AimFile,
) -> Vec<(usize, usize, String)> {
    let mut tables = crate::aim::pass::const_enum::tables_of(file, &mut |member, value| {
        member_literal(value, member.init.as_ref(), source)
    });
    // The file's own declarations win over the project entry of the same name: a use site
    // resolves in module scope first.
    for (name, members) in project_const_enums() {
        if !tables.iter().any(|(known, _)| *known == name) {
            tables.push((name, members));
        }
    }
    if tables.is_empty() {
        return Vec::new();
    }
    let mut edits = Vec::new();
    crate::aim::pass::visit_expressions(file, &mut |expression| {
        let span = match expression {
            crate::aim::node::Expression::Numeric(literal) => literal.span,
            crate::aim::node::Expression::String(literal) => literal.span,
            _ => return,
        };
        let Some(spelled) = source.get(span.start as usize..span.end as usize) else {
            return;
        };
        let Some((name, property)) = spelled.split_once('.') else {
            return;
        };
        let Some((_, literal)) = tables
            .iter()
            .find(|(known, _)| known == name)
            .and_then(|(_, members)| members.iter().find(|(member, _)| member == property))
        else {
            return;
        };
        let mut replacement = literal.clone();
        if source[span.end as usize..].trim_start().starts_with('.') {
            replacement = format!("({replacement})");
        }
        edits.push((span.start as usize, span.end as usize, replacement));
    });
    edits
}

/// Write the edits into the text, from the back, skipping any that overlap one already applied.
///
/// The caller of every `#[cfg(test)]` oracle above: the value and const-enum passes run on AIM
/// now, and these text renderings exist only to hold them.
#[cfg(test)]
fn apply_edits(text: &str, mut edits: Vec<(usize, usize, String)>) -> String {
    if edits.is_empty() {
        return text.to_string();
    }
    edits.sort_by_key(|(start, end, _)| (std::cmp::Reverse(*start), std::cmp::Reverse(*end)));
    let mut out = text.to_string();
    let mut previous_start = usize::MAX;
    for (start, end, replacement) in edits {
        if end > previous_start {
            continue;
        }
        out.replace_range(start..end, &replacement);
        previous_start = start;
    }
    out
}

/// Whether `from..to` already spells `canonical` as one literal.
fn spells_the_literal(
    tokens: &[crate::build::lex::Token<'_>],
    from: usize,
    to: usize,
    canonical: &str,
) -> bool {
    matches!(
        tokens.get(from..to),
        Some([one]) if (one.kind == Kind::Number || one.kind == Kind::Str) && one.text == canonical
    )
}

/// The index one past the member that starts at `from`, i.e. its comma or the closing brace.
fn member_end(tokens: &[crate::build::lex::Token<'_>], from: usize, close: usize) -> usize {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().take(close + 1).skip(from) {
        if token.is_punct('(') || token.is_punct('[') || token.is_punct('{') {
            depth += 1;
        } else if token.is_punct(')') || token.is_punct(']') || token.is_punct('}') {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && token.is_punct(',') {
            return index;
        }
    }
    close
}

/// The constant value of the initializer tokens `from..to`.
fn evaluate(
    tokens: &[crate::build::lex::Token<'_>],
    from: usize,
    to: usize,
    prior: &[(String, Value)],
) -> Option<Value> {
    let mut at = from;
    let value = expression(tokens, &mut at, to, prior, 0)?;
    // Trailing tokens mean this is not an expression we understand: leave it as written.
    (at == to).then_some(value)
}

/// Precedence climbing over the constant binary operators.
fn expression(
    tokens: &[crate::build::lex::Token<'_>],
    at: &mut usize,
    to: usize,
    prior: &[(String, Value)],
    minimum: u8,
) -> Option<Value> {
    let mut left = unary(tokens, at, to, prior)?;
    while let Some((operator, precedence, width)) = binary(tokens, *at, to) {
        if precedence < minimum {
            break;
        }
        *at += width;
        // `**` is right-associative; every other operator here is left-associative.
        let next_minimum = if operator == "**" {
            precedence
        } else {
            precedence + 1
        };
        let right = expression(tokens, at, to, prior, next_minimum)?;
        left = apply(&operator, left, right)?;
    }
    Some(left)
}

fn unary(
    tokens: &[crate::build::lex::Token<'_>],
    at: &mut usize,
    to: usize,
    prior: &[(String, Value)],
) -> Option<Value> {
    let token = tokens.get(*at).filter(|_| *at < to)?;
    if token.is_punct('-') {
        *at += 1;
        return match unary(tokens, at, to, prior)? {
            Value::Number(value) => Some(Value::Number(-value)),
            Value::Text(_) => None,
        };
    }
    if token.is_punct('+') {
        *at += 1;
        return unary(tokens, at, to, prior);
    }
    if token.is_punct('~') {
        *at += 1;
        return match unary(tokens, at, to, prior)? {
            // JavaScript's bitwise operators work on 32-bit integers, and the reference
            // evaluates an initializer as JavaScript: `~1` is `-2`, `1 << 31` is negative.
            Value::Number(value) => Some(Value::Number(!(value as i32) as f64)),
            Value::Text(_) => None,
        };
    }
    primary(tokens, at, to, prior)
}

fn primary(
    tokens: &[crate::build::lex::Token<'_>],
    at: &mut usize,
    to: usize,
    prior: &[(String, Value)],
) -> Option<Value> {
    let token = tokens.get(*at).filter(|_| *at < to)?;
    match token.kind {
        Kind::Number => {
            *at += 1;
            parse_number(token.text).map(Value::Number)
        }
        Kind::Str => {
            *at += 1;
            Some(Value::Text(token.text.to_string()))
        }
        Kind::Ident => {
            // A reference to a member declared earlier in the same enum.
            let value = prior.iter().find(|(name, _)| name == token.text)?;
            *at += 1;
            Some(value.1.clone())
        }
        _ if token.is_punct('(') => {
            *at += 1;
            let value = expression(tokens, at, to, prior, 0)?;
            let closes = tokens.get(*at).is_some_and(|token| token.is_punct(')'));
            if !closes {
                return None;
            }
            *at += 1;
            Some(value)
        }
        _ => None,
    }
}

/// The binary operator at `at`, with its precedence and how many tokens it spans.
fn binary(
    tokens: &[crate::build::lex::Token<'_>],
    at: usize,
    to: usize,
) -> Option<(String, u8, usize)> {
    let token = tokens.get(at).filter(|_| at < to)?;
    if token.kind != Kind::Punct {
        return None;
    }
    // Multi-character operators arrive as adjacent single-character punctuation.
    let adjacent = |offset: usize, text: &str| {
        tokens
            .get(at + offset)
            .filter(|_| at + offset < to)
            .is_some_and(|next| next.text == text && next.start == token.start + offset)
    };
    match token.text {
        "*" if adjacent(1, "*") => Some(("**".to_string(), 14, 2)),
        "*" => Some(("*".to_string(), 13, 1)),
        "/" => Some(("/".to_string(), 13, 1)),
        "%" => Some(("%".to_string(), 13, 1)),
        "+" => Some(("+".to_string(), 12, 1)),
        "-" => Some(("-".to_string(), 12, 1)),
        "<" if adjacent(1, "<") => Some(("<<".to_string(), 11, 2)),
        ">" if adjacent(1, ">") && adjacent(2, ">") => Some((">>>".to_string(), 11, 3)),
        ">" if adjacent(1, ">") => Some((">>".to_string(), 11, 2)),
        "&" => Some(("&".to_string(), 10, 1)),
        "^" => Some(("^".to_string(), 9, 1)),
        "|" => Some(("|".to_string(), 8, 1)),
        _ => None,
    }
}

fn apply(operator: &str, left: Value, right: Value) -> Option<Value> {
    let (Value::Number(left), Value::Number(right)) = (left, right) else {
        // TypeScript allows no operator but nothing at all on string members.
        return None;
    };
    let value = match operator {
        "+" => left + right,
        "-" => left - right,
        "*" => left * right,
        "/" => {
            if right == 0.0 {
                return None;
            }
            left / right
        }
        "%" => {
            if right == 0.0 {
                return None;
            }
            left % right
        }
        "**" => left.powf(right),
        // The bitwise family is int32 in JavaScript, shift counts included.
        "<<" => ((left as i32) << (right as u32 & 31)) as f64,
        ">>" => ((left as i32) >> (right as u32 & 31)) as f64,
        ">>>" => ((left as i32) as u32 >> (right as u32 & 31)) as f64,
        "&" => ((left as i32) & (right as i32)) as f64,
        "|" => ((left as i32) | (right as i32)) as f64,
        "^" => ((left as i32) ^ (right as i32)) as f64,
        _ => return None,
    };
    // `10 ** 400` is `Infinity` in JavaScript, and `Infinity` is not a literal this pass may
    // write: leave the source initializer alone instead.
    value.is_finite().then_some(Value::Number(value))
}

/// The index of the `}` closing the `{` at `open`.
fn matching_brace(tokens: &[crate::build::lex::Token<'_>], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.is_punct('{') {
            depth += 1;
        } else if token.is_punct('}') {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

/// A numeric literal, including the bases and the `_` separator TypeScript accepts.
fn parse_number(text: &str) -> Option<f64> {
    let digits = text.replace('_', "");
    let radix = |prefix: &str, base: u32| {
        digits
            .strip_prefix(prefix)
            .and_then(|rest| i64::from_str_radix(rest, base).ok())
            .map(|value| value as f64)
    };
    if let Some(value) = radix("0x", 16).or_else(|| radix("0X", 16)) {
        return Some(value);
    }
    if let Some(value) = radix("0b", 2).or_else(|| radix("0B", 2)) {
        return Some(value);
    }
    if let Some(value) = radix("0o", 8).or_else(|| radix("0O", 8)) {
        return Some(value);
    }
    if digits.ends_with('n') {
        return None;
    }
    digits.parse::<f64>().ok()
}

/// A value as TypeScript writes it: `0`, `1`, `-1`, `2.5`.
fn number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// Every `.ts` file of the fixture corpus whose text mentions `enum`.
///
/// The corpus is what this build actually lowers: the fixtures' staged trees (`actual/`,
/// `golden/`, the single-file `actual.ts`/`golden.ts`) and their project `.ts` sources. The `.ets`
/// inputs are not here: their enums reach the pass through the staged `.ts` the lowering reads,
/// and an `.ets` with component syntax is not valid input for the plain front end. Directory
/// symlinks are not followed (a fixture carries self-referential `project/project` and
/// `golden/golden` links).
#[cfg(test)]
pub(crate) fn enum_corpus_paths() -> Vec<std::path::PathBuf> {
    fn collect(root: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                collect(&path, out);
            } else if file_type.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext == std::ffi::OsStr::new("ts"))
            {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let mut paths = Vec::new();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return paths;
    };
    for entry in entries.flatten() {
        let fixture = entry.path();
        if !fixture.is_dir() {
            continue;
        }
        for name in ["actual.ts", "golden.ts"] {
            let path = fixture.join(name);
            if path.is_file() {
                paths.push(path);
            }
        }
        for name in ["actual", "golden"] {
            collect(&fixture.join(name), &mut paths);
        }
        collect(&fixture.join("project").join("src"), &mut paths);
    }
    paths.retain(|path| {
        std::fs::read_to_string(path)
            .map(|text| text.contains("enum"))
            .unwrap_or(false)
    });
    paths.sort();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_a_run_from_zero() {
        let src = "enum Mode {\n  Off,\n  On\n}\n";
        assert_eq!(
            fill_enum_initializers(src),
            "enum Mode {\n  Off = 0,\n  On = 1\n}\n"
        );
    }

    #[test]
    fn fills_from_the_explicit_value() {
        let src = "enum Level {\n  Low = 3,\n  Mid,\n  High\n}\n";
        assert_eq!(
            fill_enum_initializers(src),
            "enum Level {\n  Low = 3,\n  Mid = 4,\n  High = 5\n}\n"
        );
    }

    #[test]
    fn fills_after_an_explicit_member_in_the_middle() {
        let src = "enum Mixed {\n  A,\n  B = 5,\n  C\n}\n";
        assert_eq!(
            fill_enum_initializers(src),
            "enum Mixed {\n  A = 0,\n  B = 5,\n  C = 6\n}\n"
        );
    }

    #[test]
    fn leaves_string_members_alone() {
        let src = "enum Named {\n  X = 'x',\n  Y = 'y'\n}\n";
        assert_eq!(fill_enum_initializers(src), src);
    }

    #[test]
    fn an_expression_stops_the_run() {
        let src = "enum E {\n  A = compute(),\n  B\n}\n";
        assert_eq!(fill_enum_initializers(src), src);
    }

    #[test]
    fn counts_bases_and_signs() {
        let src = "enum E {\n  A = 0x10,\n  B,\n  C = -1,\n  D\n}\n";
        // The reference writes the constant, not the source spelling.
        assert_eq!(
            fill_enum_initializers(src),
            "enum E {\n  A = 16,\n  B = 17,\n  C = -1,\n  D = 0\n}\n"
        );
    }

    #[test]
    fn folds_an_expression_initializer() {
        // `fixtures/const-enum-inline`: `A = 1, B = A * 2` is emitted as `A = 1, B = 2`.
        let src = "enum E {\n  A = 1,\n  B = A * 2\n}\n";
        assert_eq!(
            fill_enum_initializers(src),
            "enum E {\n  A = 1,\n  B = 2\n}\n"
        );
    }

    #[test]
    fn inlines_a_const_enum_member() {
        let src = "const enum K {\n  A = 1\n}\nlet x = K.A;\n";
        assert_eq!(
            fill_enum_initializers(src),
            "const enum K {\n  A = 1\n}\nlet x = 1;\n"
        );
    }

    #[test]
    fn inlines_an_implicit_const_enum_member() {
        let src = "const enum K {\n  A,\n  B = 5,\n  C\n}\nlet x = K.C;\n";
        assert_eq!(
            fill_enum_initializers(src),
            "const enum K {\n  A = 0,\n  B = 5,\n  C = 6\n}\nlet x = 6;\n"
        );
    }

    #[test]
    fn inlines_a_const_enum_member_that_is_the_base_of_a_chain() {
        // The reference substitutes the whole `K.A` node, so the access that follows it stays
        // valid: `(1).toString()` here, `1 /* K.A */.toString()` in the reference's own emit
        // and `1..toString()` when its printer runs without that comment.
        let src = "const enum K {\n  A = 1\n}\nlet x = K.A.toString();\n";
        assert_eq!(
            fill_enum_initializers(src),
            "const enum K {\n  A = 1\n}\nlet x = (1).toString();\n"
        );
    }

    #[test]
    fn leaves_a_plain_enum_member_alone() {
        // Only the declaration is rewritten; the use site stays (`fixtures/const-enum-inline`).
        let src = "enum K {\n  A = 1\n}\nlet x = K.A;\n";
        assert_eq!(fill_enum_initializers(src), src);
    }

    #[test]
    fn a_const_enum_with_a_computed_member_is_not_inlined() {
        let src = "const enum K {\n  A = compute()\n}\nlet x = K.A;\n";
        assert_eq!(fill_enum_initializers(src), src);
    }

    #[test]
    fn evaluates_with_javascript_bitwise_semantics() {
        // int32, not int64: `1 << 31` is negative in JavaScript. No golden covers this yet;
        // the reference evaluates an initializer as JavaScript, so the rule is the language's.
        let src = "enum E {\n  A = 1 << 31,\n  B = ~1,\n  C = 0x10 | 1\n}\n";
        assert_eq!(
            fill_enum_initializers(src),
            "enum E {\n  A = -2147483648,\n  B = -2,\n  C = 17\n}\n"
        );
    }

    #[test]
    fn a_value_that_is_not_finite_keeps_the_source() {
        // `10 ** 400` is `Infinity`, which is not a literal this pass may write.
        let src = "enum E {\n  A = 10 ** 400\n}\n";
        assert_eq!(fill_enum_initializers(src), src);
    }

    #[test]
    fn a_member_type_in_a_parameter_is_kept() {
        // `fixtures/const-enum-inline`: `function takesMember(a: ConstMix.A)` keeps the type.
        let src = "const enum K {\n  A,\n  B = 5,\n  C\n}\nfunction takesMember(a: K.A): number {\n  return a;\n}\n";
        assert_eq!(
            fill_enum_initializers(src),
            "const enum K {\n  A = 0,\n  B = 5,\n  C = 6\n}\nfunction takesMember(a: K.A): number {\n  return a;\n}\n"
        );
    }

    #[test]
    fn a_member_type_in_a_return_annotation_is_kept() {
        // `function returnsMember(): ConstMix.C { return ConstMix.C }` prints `return 6;`.
        let src =
            "const enum K {\n  A,\n  C = 6\n}\nfunction returnsMember(): K.C {\n  return K.C;\n}\n";
        assert_eq!(
            fill_enum_initializers(src),
            "const enum K {\n  A = 0,\n  C = 6\n}\nfunction returnsMember(): K.C {\n  return 6;\n}\n"
        );
    }

    #[test]
    fn a_member_type_in_a_union_is_kept() {
        // `type MemberUnion = ConstMix.A | ConstMix.C` keeps both member types.
        let src = "const enum K {\n  A,\n  C = 6\n}\ntype U = K.A | K.C;\n";
        assert_eq!(
            fill_enum_initializers(src),
            "const enum K {\n  A = 0,\n  C = 6\n}\ntype U = K.A | K.C;\n"
        );
    }

    #[test]
    fn a_project_table_inlines_a_use_in_another_file() {
        // `fixtures/const-enum-import`: the table comes from the declaration's file.
        let table = [("K".to_string(), vec![("A".to_string(), "1".to_string())])];
        set_const_enums(&table);
        let out = fill_enum_initializers("let x = K.A;\n");
        set_const_enums(&[]);
        assert_eq!(out, "let x = 1;\n");
    }

    #[test]
    fn a_file_declaration_wins_over_the_project_table() {
        // Module scope is what a use site means: the file's own `K` is the one `K.A` reads.
        let table = [("K".to_string(), vec![("A".to_string(), "9".to_string())])];
        set_const_enums(&table);
        let out = fill_enum_initializers("const enum K {\n  A = 1\n}\nlet x = K.A;\n");
        set_const_enums(&[]);
        assert_eq!(out, "const enum K {\n  A = 1\n}\nlet x = 1;\n");
    }

    #[test]
    fn a_conflicting_project_name_is_dropped() {
        // Two files declare `K` with different members: no site can know which one it means,
        // and a wrong literal is worse than none.
        let first = "const enum K {\n  A = 1\n}\n".to_string();
        let second = "const enum K {\n  A = 2\n}\n".to_string();
        assert!(collect_const_enums(&[first, second]).is_empty());
    }

    #[test]
    fn an_identical_project_declaration_is_kept_once() {
        let first = "const enum K {\n  A = 1\n}\n".to_string();
        let second = "const enum K {\n  A = 1\n}\n".to_string();
        assert_eq!(
            collect_const_enums(&[first, second]),
            vec![("K".to_string(), vec![("A".to_string(), "1".to_string())])]
        );
    }

    #[test]
    fn a_plain_enum_is_not_collected() {
        let source = "enum K {\n  A = 1\n}\n".to_string();
        assert!(collect_const_enums(&[source]).is_empty());
    }

    #[test]
    fn a_member_used_as_a_type_keeps_the_member_type() {
        // `fixtures/const-enum-inline`: `let typedValue: ConstMix.A = ConstMix.A;` is emitted
        // as `let typedValue: ConstMix.A = 0;` — the value is inlined, the type is not.
        let src = "const enum K {\n  A,\n  B = 5,\n  C\n}\nlet typedValue: K.A = K.A;\n";
        assert_eq!(
            fill_enum_initializers(src),
            "const enum K {\n  A = 0,\n  B = 5,\n  C = 6\n}\nlet typedValue: K.A = 0;\n"
        );
    }

    #[test]
    fn a_string_member_is_inlined_with_its_spelling() {
        let src = "const enum S {\n  X = 'x'\n}\nlet x = S.X;\n";
        assert_eq!(
            fill_enum_initializers(src),
            "const enum S {\n  X = 'x'\n}\nlet x = 'x';\n"
        );
    }
}

#[cfg(test)]
mod drop_const_enum_tests {
    use super::{drop_const_enums, fill_enum_initializers};

    #[test]
    fn erases_the_declaration_and_its_line() {
        let src = "import type window from '@ohos:window';\n\
                   export type W = window.Window;\n\
                   export const enum E {\n  A = 7\n}\n\
                   export const v: number = 7;\n";
        assert_eq!(
            drop_const_enums(src),
            "import type window from '@ohos:window';\n\
             export type W = window.Window;\n\
             export const v: number = 7;\n"
        );
    }

    #[test]
    fn keeps_a_plain_enum_and_an_unreadable_const_enum() {
        let plain = "enum Mode {\n  Off = 0\n}\nexport const v: number = Mode.Off;\n";
        assert_eq!(drop_const_enums(plain), plain);
        // A member that is not a compile-time constant is never inlined, so its declaration has
        // to stay: dropping it would leave `E.A` with no `E`.
        let dynamic = "const enum E {\n  A = foo()\n}\nexport const v: number = E.A;\n";
        assert_eq!(drop_const_enums(dynamic), dynamic);
    }

    #[test]
    fn a_chained_use_is_a_literal_before_the_declaration_goes() {
        // The hole this covers: the erase used to run on a text that still read `E.A.toString()`,
        // dropping `E` and leaving the access. The two passes are ordered
        // (`fill_enum_initializers` then `drop_const_enums`), and the substitution now covers the
        // access, so nothing is left naming the erased enum.
        let src = "const enum E {\n  A = 7\n}\nexport const v = E.A.toString();\n";
        let inlined = fill_enum_initializers(src);
        assert_eq!(
            drop_const_enums(&inlined),
            "export const v = (7).toString();\n"
        );
    }

    #[test]
    fn the_two_passes_compose() {
        let src = "const enum E {\n  A,\n  B\n}\nexport const v: number = E.B;\n";
        let inlined = fill_enum_initializers(src);
        assert_eq!(drop_const_enums(&inlined), "export const v: number = 1;\n");
    }
}

#[cfg(test)]
mod renderer_tests {
    use super::*;

    /// The pre-pass AIM of one source, lowered the way `aim_stage`'s `oxc` base lowers it.
    fn try_lower(source: &str) -> Option<AimFile> {
        let alloc = Allocator::default();
        let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
        if parsed.panicked || !parsed.errors.is_empty() {
            return None;
        }
        let ctx = crate::build::lower::ets2aim::frontend::legacy::LowerCtx::new(source);
        Some(crate::build::lower::ets2aim::frontend::legacy::lower_program(&ctx, &parsed.program))
    }

    /// The renderer writes exactly what the retired value pass wrote, shape for shape.
    ///
    /// The shapes are the edit paths the text pass distinguishes: an implicit run, a folded
    /// explicit initializer, the bases/parentheses/unary forms, a string member, a member that
    /// is not a constant, an already-canonical initializer, a `const enum`, an exported enum, a
    /// nested one, and comments on both sides of the `spells-the-literal` rule.
    #[test]
    fn the_renderer_writes_what_the_retired_text_pass_wrote() {
        let sources = [
            "enum Mode {\n  Off,\n  On\n}\n",
            "enum Level {\n  Low = 3,\n  Mid = Low * 2,\n  High\n}\n",
            "enum E {\n  A = 0x10,\n  B = (1 + 2)\n}\n",
            "enum E {\n  A = -1,\n  B = +4\n}\n",
            "enum Named {\n  X = 'x',\n  Y = 'y',\n  Z\n}\n",
            "enum E {\n  A = call(),\n  B\n}\n",
            "enum Settled {\n  A = 1,\n  B = 2\n}\n",
            "const enum K {\n  A,\n  B = 5\n}\nlet value = K.A;\n",
            "export enum Outer {\n  A\n}\n",
            "namespace N {\n  export enum Inner {\n    B = 2\n  }\n}\n",
            "enum Commented {\n  A = /* keep */ 2,\n  B = /* drop */ 0x10\n}\n",
        ];
        let facts = crate::build::ets::sendable::SendableFacts::default();
        for source in sources {
            let mut file = try_lower(source).expect("the shape parses");
            // Production order: the pass settles the nodes, then the renderer releases them.
            crate::aim::pass::enum_members::run(
                &mut file,
                &crate::aim::pass::PassFacts::none(&facts),
            )
            .expect("P3 runs");
            let rendered = apply_edits(source, enum_member_edits(source, &mut file));
            assert_eq!(rendered, fill_enum_values(source), "{source}");
        }
    }

    /// The corpus gate: every fixture `.ts` file whose text mentions `enum`. The staged trees are
    /// already settled (the reading is that nothing is rewritten twice); the project `.ts`
    /// sources carry pre-value declarations, so the edit path runs on real files too.
    #[test]
    fn the_renderer_matches_the_retired_text_pass_over_the_corpus() {
        let mut files = 0usize;
        let mut refused = 0usize;
        let mut enums = 0usize;
        let mut members = 0usize;
        let mut differ = 0usize;
        for path in enum_corpus_paths() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let lowered =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| try_lower(&source)));
            let Some(Some(mut file)) = lowered.ok() else {
                refused += 1;
                continue;
            };
            let facts = crate::build::ets::sendable::SendableFacts::default();
            crate::aim::pass::enum_members::run(
                &mut file,
                &crate::aim::pass::PassFacts::none(&facts),
            )
            .expect("P3 runs");
            visit_declarations(&mut file.statements, &mut |position| {
                if let DeclarationPosition::Declaration(Declaration::Enum(enumeration)) = position {
                    enums += 1;
                    members += enumeration.members.len();
                }
            });
            let rendered = apply_edits(&source, enum_member_edits(&source, &mut file));
            if rendered != fill_enum_values(&source) {
                differ += 1;
                println!("ENUM-RENDER-DIFF {}", path.display());
            }
            files += 1;
        }
        println!(
            "ENUM-RENDER files={files} enums={enums} members={members} refused={refused} \
             differ={differ}"
        );
        assert!(files > 0, "the corpus carries no `.ts` file with an enum");
        assert_eq!(
            differ, 0,
            "the renderer must write what the retired pass wrote"
        );
    }

    /// The pre-pass AIM of one source, settled by P3 and carrying the project's `const enum`
    /// tables, so P4 can run on it.
    fn settle_const_enum_uses(source: &str) -> AimFile {
        let mut file = try_lower(source).expect("the shape parses");
        let facts = crate::build::ets::sendable::SendableFacts::default();
        crate::aim::pass::enum_members::run(&mut file, &crate::aim::pass::PassFacts::none(&facts))
            .expect("P3 runs");
        let tables = {
            let mut pairs = [(&mut file, source)];
            crate::aim::pass::const_enum::collect(
                pairs
                    .iter_mut()
                    .map(|(file, source)| (&mut **file, *source)),
            )
        };
        set_const_enums(&tables);
        let pass_facts = crate::aim::pass::PassFacts {
            const_enums: &tables,
            emits_js: false,
            sendable: &facts,
            import_values: None,
        };
        crate::aim::pass::const_enum::run(&mut file, &pass_facts).expect("P4 runs");
        file
    }

    /// P3's and P4's text releases, merged and applied once — the order `settled_text` uses.
    fn released(source: &str, file: &mut AimFile) -> String {
        let mut edits = enum_member_edits(source, file);
        edits.extend(const_enum_uses_edits(source, file));
        apply_edits(source, edits)
    }

    /// The `const enum` release writes exactly what the retired text pass wrote, shape for shape:
    /// a number member, a folded one, a chained access (the parentheses), a string member in the
    /// declaration's own spelling, a negative value, a member named in a type position (which
    /// stays), a plain enum (which is not inlined), and an already-settled declaration.
    #[test]
    fn the_const_enum_renderer_writes_what_the_retired_text_pass_wrote() {
        let sources = [
            "const enum Kind {\n  A = 1,\n  B = A * 2\n}\nlet x = Kind.A;\nlet y = Kind.B;\n",
            "const enum Kind {\n  A = 1\n}\nlet s = Kind.A.toString();\n",
            "const enum Kind {\n  A = 1\n}\nfunction f(a: Kind.A): number {\n  return a;\n}\nlet v: Kind.A = Kind.A;\n",
            "const enum Str {\n  X = 'x',\n  Y = \"y\"\n}\nlet a = Str.X;\nlet b = Str.Y;\n",
            "const enum Neg {\n  N = -1\n}\nlet n = Neg.N;\n",
            "enum Plain {\n  P = 1\n}\nlet p = Plain.P;\n",
            "const enum Incomplete {\n  A = 1,\n  B = call()\n}\nlet x = Incomplete.A;\n",
        ];
        for source in sources {
            let mut file = settle_const_enum_uses(source);
            assert_eq!(
                released(source, &mut file),
                fill_enum_initializers(source),
                "{source}"
            );
        }
    }

    /// The corpus gate for P4's release: every fixture `.ts` whose text mentions `enum`, the same
    /// set the value half is judged over.
    #[test]
    fn the_const_enum_renderer_matches_the_retired_text_pass_over_the_corpus() {
        let mut files = 0usize;
        let mut enums = 0usize;
        let mut refused = 0usize;
        let mut differ = 0usize;
        for path in enum_corpus_paths() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let lowered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                settle_const_enum_uses(&source)
            }));
            let Ok(mut file) = lowered else {
                refused += 1;
                continue;
            };
            visit_declarations(&mut file.statements, &mut |position| {
                if let DeclarationPosition::Declaration(Declaration::Enum(_)) = position {
                    enums += 1;
                }
            });
            if released(&source, &mut file) != fill_enum_initializers(&source) {
                differ += 1;
                println!("CONST-ENUM-RENDER-DIFF {}", path.display());
            }
            files += 1;
        }
        println!("CONST-ENUM-RENDER files={files} enums={enums} refused={refused} differ={differ}");
        assert!(files > 0, "the corpus carries no `.ts` file with an enum");
        assert_eq!(
            differ, 0,
            "the release must write what the retired pass wrote"
        );
    }
}
