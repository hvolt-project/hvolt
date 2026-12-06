//! The JavaScript emit half — **the `#[cfg(test)]` oracle since D11-4**; production is
//! [`crate::aim::pass::js_half`] (P5 `js_half_emit`).
//!
//! [`crate::build::ets_transform::emits_js`] answers the reference's
//! `shouldEmitJs = project.shouldEmitJs || (hasTsNoCheckOrTsIgnoreFlag(file) && !checkHasKeepTs(file))`
//! (`lib/fast_build/ets_ui/rollup-plugin-ets-typescript.js`), and that answer picks which half of
//! the reference writes the file the back end compiles:
//!
//! - **false** — the transformed tree is printed back *as TypeScript* (`printSourceFile`), the
//!   shape this pipeline reproduces everywhere: type annotations, `import type` and a non-`const`
//!   `enum` declaration all reach the back end.
//! - **true** — TypeScript emits **JavaScript** for the file (`program.emit`), and the reference
//!   stages it as `.js` (`ark_compiler/utils.writeFileContent`:
//!   `isSpecifiedExt(id, EXTNAME_JS) || (target = changeFileExtension(target, EXTNAME_JS))`).
//!
//! This module used to be that second half: a type eraser plus the one downlevel the emit performs
//! on a non-`const` `enum`, applied by spans over the text the lowering produced. D11-4 retired it
//! from the production path: the parts AIM can carry are P5's two arms (`const enum` declaration
//! dropped, non-`const` enum lowered to the object the emit builds — with P3's settled member
//! values, not a slice of the initializer text), and the parts AIM cannot carry (annotations,
//! `as`/`!` assertions, class modifiers) have no object at all, because types never reach AIM
//! (S9). What the back end reads is the AIM, so both halves of the reference produce one program.
//!
//! **Why the code stays.** It is the oracle the pass is held to: the shapes below are the
//! reference's own emit, measured by running it
//! (`…/ets-loader/node_modules/typescript/lib/typescript.js`, `program.emit`, target ES2021,
//! module ESNext) over them, and
//! `js_half::tests::the_settled_file_is_the_lowering_of_the_emitted_text` lowers this module's
//! output and requires P5's AIM to be the same tree. It is deleted when the text bridge is
//! (D11-6), not before.
//!
//! `fixtures/probe-tsnocheck-ts` is the probe that decides the record name, and its whole emitted
//! file is
//!
//! ```text
//! export const v = 7 /* E.A */;
//! ```
//!
//! from a source that carried an `import type`, an `export type` and a `const enum` (the enum
//! declaration and its uses are settled by P4/P5).
//!
//! What is *not* reproduced, on purpose: the reference re-prints the whole file (its indent unit
//! and quote style are the printer's, while this keeps the text it was given); it moves an
//! initialised class field into the constructor and injects `__classPrivateFieldGet`-style helpers
//! for `#private` members; and a `namespace`, an `import … = require(…)` or an `export =` has no
//! JavaScript spelling at all — those are reported as errors rather than written out as syntax
//! the back end cannot parse.

/// The indentation this emit writes for the statements it synthesises. TypeScript's emitter prints
/// four spaces, which is also the layout the lowering's printer uses.
#[cfg(test)]
const INDENT: &str = "    ";

/// The modifiers that exist only in TypeScript's grammar. `static`, `async`, `get` and `set` are
/// JavaScript and stay; these are erased wherever they sit in front of a declaration's key. The
/// list is also what erases `declare`/`abstract` in front of a `class`.
#[cfg(test)]
const TS_MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "readonly",
    "abstract",
    "override",
    "declare",
    // An auto-accessor (`accessor x = 1`) is a stage-3 proposal with no `es2abc` spelling: the
    // getter/setter pair is what the reference's emit synthesises, and this one keeps the field.
    "accessor",
];

/// The JavaScript half of a lowering's tail — **the oracle**, not production (D11-4).
///
/// One gate decides both of its steps, because the reference's `shouldEmitJs` decides both: a file
/// it sends through `program.emit` has no `const enum` left (the declaration goes and the uses are
/// already literals by then — [`crate::build::lower::enum_init::drop_const_enums`]) and no
/// TypeScript left either. The branch that prints the tree back keeps the text exactly as the
/// lowering wrote it. P5 (`aim::pass::js_half`) is what production runs now; this chain is what
/// `js_half::tests::the_settled_file_is_the_lowering_of_the_emitted_text` holds it to.
#[cfg(test)]
pub(crate) fn js_half(source: &str, text: &str) -> Result<String, String> {
    if !crate::build::ets_transform::emits_js(source) {
        return Ok(text.to_string());
    }
    let erased = crate::build::lower::enum_init::drop_const_enums(text);
    emit_js(&erased)
}

/// One replacement over the source text: `[start, end)` becomes `replacement`.
#[cfg(test)]
struct Edit {
    start: usize,
    end: usize,
    replacement: String,
}

/// The collector: a walk over the parsed text that records what the emit removes.
#[cfg(test)]
struct Eraser<'t> {
    text: &'t str,
    edits: Vec<Edit>,
    /// One entry per class currently being walked: whether it extends another class. A parameter
    /// property's assignment goes after `super(...)` in a derived class and at the top otherwise.
    classes: Vec<bool>,
    /// The first construct with no JavaScript spelling. Reported once, as the build's error.
    unsupported: Option<String>,
}

/// The offset after a node's decorators: a decorator's argument list can hold any expression,
/// including the words [`TS_MODIFIERS`] names, so the modifier scan starts behind the last one.
#[cfg(test)]
fn decorators_end(decorators: &[Decorator<'_>], fallback: usize) -> usize {
    decorators
        .last()
        .map(|decorator| decorator.span.end as usize)
        .unwrap_or(fallback)
}

/// Whether a statement is a bare `super(...)` call, the first thing a derived constructor writes.
#[cfg(test)]
fn is_super_call(statement: &Statement<'_>) -> bool {
    let Statement::ExpressionStatement(statement) = statement else {
        return false;
    };
    let Expression::CallExpression(call) = &statement.expression else {
        return false;
    };
    matches!(call.callee, Expression::Super(_))
}

/// Whether an initializer writes a string, which is an enum member without a reverse mapping:
/// TypeScript's emit writes `E["A"] = "a";` for it and the numeric pair otherwise.
#[cfg(test)]
fn is_string_shaped(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::StringLiteral(_) => true,
        Expression::TemplateLiteral(template) => template.expressions.is_empty(),
        _ => false,
    }
}

/// How the emit writes a member value that TypeScript computed for it.
#[cfg(test)]
fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// The property key an enum member is written under, quoted the way the emit writes it.
#[cfg(test)]
fn key_literal(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 2);
    out.push('"');
    for ch in key.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Apply the edits, dropping the ones an earlier edit already covers: a statement erased whole
/// covers every annotation inside it.
#[cfg(test)]
fn apply_edits(text: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by(|left, right| {
        left.start
            .cmp(&right.start)
            .then_with(|| right.end.cmp(&left.end))
    });
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for edit in edits {
        if edit.start < cursor {
            continue;
        }
        out.push_str(&text[cursor..edit.start]);
        out.push_str(&edit.replacement);
        cursor = edit.end;
    }
    out.push_str(&text[cursor..]);
    out
}

#[cfg(test)]
mod tests {
    use super::emit_js;

    fn emit(source: &str) -> String {
        emit_js(source).expect("emit")
    }

    /// The record-name probe: the reference's own `program.emit` over this text is the single line
    /// `export const v = 7 /* E.A */;` (measured with the SDK's `typescript.js`, target ES2021).
    /// The `const enum` is already gone by the time this pass runs, so what is left to erase is the
    /// type-only import and the type alias.
    #[test]
    fn a_type_only_import_and_a_type_alias_are_elided() {
        let source = "import type window from '@ohos:window';\nexport type W = window.Window;\nexport const v: number = 7;\n";
        assert_eq!(emit(source), "export const v = 7;\n");
    }

    /// A binding a file only names in a type position carries no value, and a mixed import keeps
    /// the bindings that do.
    #[test]
    fn a_mixed_import_keeps_its_value_bindings() {
        let source = "import { type A, b, type C } from './x';\nexport const y: A = b;\n";
        assert_eq!(
            emit(source),
            "import { b } from './x';\nexport const y = b;\n"
        );
    }

    /// A non-`const` enum becomes the object TypeScript's emit builds. An exported enum keeps the
    /// `export` the source wrote, so its declaration reads `export var E;`.
    #[test]
    fn a_non_const_enum_becomes_an_object() {
        let source =
            "enum E {\n    A = 7,\n    B = 'g',\n}\nexport enum F {\n    A = 1,\n    B = 2,\n}\n";
        let expected = concat!(
            "var E;\n(function (E) {\n    E[E[\"A\"] = 7] = \"A\";\n    E[\"B\"] = 'g';\n})(E || (E = {}));\n",
            "export var F;\n(function (F) {\n    F[F[\"A\"] = 1] = \"A\";\n    F[F[\"B\"] = 2] = \"B\";\n})(F || (F = {}));\n",
        );
        assert_eq!(emit(source), expected);
    }

    /// The assertions, the non-null marker and a call's type arguments all go; the expression they
    /// were written around stays.
    #[test]
    fn an_assertion_keeps_its_expression() {
        let source = "let h = (x as any) as number;\nlet i = <number>h;\nlet j = fn!;\nlet k = obj satisfies I;\nlet c = call<number>(1);\nlet m = new Map<string, number>([]);\n";
        assert_eq!(
            emit(source),
            "let h = (x);\nlet i = h;\nlet j = fn;\nlet k = obj;\nlet c = call(1);\nlet m = new Map([]);\n"
        );
    }

    /// A class loses its type parameters, its `implements` clause, its member modifiers and the
    /// field declarations that initialise nothing — the reference's emit writes no statement for
    /// them — while a field that does initialise something keeps it.
    #[test]
    fn a_class_loses_its_type_only_parts() {
        let source = "abstract class A<T> extends B<T> implements I, J {\n    private readonly x: number = 1;\n    y?: string;\n    static s: number;\n    abstract foo(): void;\n    bar<U>(item: U): U {\n        return item;\n    }\n}\n";
        let expected =
            "class A extends B {\n    x = 1;\n    bar(item) {\n        return item;\n    }\n}\n";
        assert_eq!(emit(source), expected);
    }

    /// A parameter property's modifier implied an assignment, and the reference's emit writes it —
    /// after `super(...)` in a derived class, at the top of the constructor otherwise.
    #[test]
    fn a_parameter_property_assigns_in_the_constructor() {
        let source = "class Base {\n    constructor(public readonly name: string, private count: number = 3) {\n        console.log(name);\n    }\n}\n";
        let expected = "class Base {\n    constructor(name, count = 3) {\n        this.name = name;\n        this.count = count;\n        console.log(name);\n    }\n}\n";
        assert_eq!(emit(source), expected);
        let derived = "class Sub extends Base {\n    constructor(private extra: string) {\n        super(extra);\n        log();\n    }\n}\n";
        let expected = "class Sub extends Base {\n    constructor(extra) {\n        super(extra);\n        this.extra = extra;\n        log();\n    }\n}\n";
        assert_eq!(emit(derived), expected);
    }

    /// An overload signature declares no code: only the implementation is left.
    #[test]
    fn an_overload_signature_is_erased() {
        let source = "function over(a: string): void;\nfunction over(a: any): void {}\n";
        assert_eq!(emit(source), "function over(a) {}\n");
    }

    /// A declared binding is a type-level statement, and `declare` on a function or a class is the
    /// same.
    #[test]
    fn a_declared_binding_is_erased() {
        let source = "declare const D: number;\ndeclare function df(a: string): void;\ndeclare class DC {\n    x: number;\n}\nexport declare const E: number;\nlet kept = 1;\n";
        assert_eq!(emit(source), "let kept = 1;\n");
    }

    /// A decorated export keeps its decorator in front of the declaration, the shape the lowering
    /// prints (`ets_output::decorators_before_export`): the emit parses it as written.
    #[test]
    fn a_decorated_export_still_parses() {
        let source = "@Observed\nexport class Items {\n    x: number = 1;\n}\n";
        assert_eq!(
            emit(source),
            "@Observed\nexport class Items {\n    x = 1;\n}\n"
        );
    }

    /// A shape with no JavaScript spelling is reported, not written out as syntax `es2abc` would
    /// refuse: the message names the construct and the line in the staged text.
    #[test]
    fn a_namespace_is_reported() {
        let error = emit_js("namespace N {\n    export const a = 1;\n}\n").expect_err("refused");
        assert!(error.contains("namespace"), "{error}");
        assert!(error.contains("line 1"), "{error}");
    }
}
