//! Value shapes the fixture corpus has no example of, as inline sources.
//!
//! The corpus census shows `0b`, `0o`, exponent notation, `_` separators and bigint have zero
//! occurrences in the 1381 files. A criterion that only ever ran on the corpus therefore has
//! no reading on them; these give it one without touching the corpus.

/// Sources for the shapes `fixtures/` does not contain, with the shape each one adds.
///
/// The corpus census (printed by [`gate_values_are_faithful`]) shows `0b`, `0o`, exponent
/// notation, `_` separators and bigint have **zero** occurrences in the 1381 files. A
/// criterion that only ever ran on the corpus therefore has no reading on them — this list
/// gives it one without touching the corpus.
pub(super) const SHAPE_SOURCES: &[(&str, &str)] = &[
    (
        "numeric spellings",
        r"
            const a = 0b1010_1010;
            const b = 0o777;
            const c = 0x1F;
            const d = 1e3;
            const e = 1.5E-7;
            const f = 1_000_000;
            const g = 0xFFn;
            const h = 12345678901234567890n;
            const i = .5e1;
        ",
    ),
    (
        "string escapes",
        r#"
            const a = "tab\there";
            const b = "quote\"inside";
            const c = "back\\slash";
            const d = "unicode\u0041\u{1F600}";
            const e = "hex\x41";
            const f = 'single\'quote';
        "#,
    ),
    (
        "template literals",
        r#"
            const a = `line\nnext`;
            const b = `a${1 + 2}b${"c"}`;
            const c = tag`raw\npart${x}`;
        "#,
    ),
    (
        "regular expressions",
        r"
            const a = /ab+c/gi;
            const b = /[/\]]/u;
            const c = /a{1,2}?/;
        ",
    ),
    (
        "unary operators",
        r"
            let x = 0;
            x = -x;
            x = +x;
            x = ~x;
            x = !x;
            delete x;
            typeof x;
            void x;
        ",
    ),
    (
        "binary operators",
        r"
            let x = 1;
            x = x + 1 - 2 * 3 / 4 % 5;
            x = x ** 2;
            x = x << 1 >> 2 >>> 3;
            x = x & 1 | 2 ^ 3;
            x = x in {} ? 1 : 0;
            x = x instanceof Object ? 1 : 0;
            x = x < 1 && x > 2 || x <= 3 && x >= 4;
            x = x == 1 === 2 != 3 !== 4;
            x = null ?? (x as any);
        ",
    ),
    (
        "member chains",
        r"
            const a = o.a.b.c;
            const b = o[k][k2];
            const c = o?.a?.b;
            const d = o?.[k]?.();
            const e = new Map<string, number>();
            const f = (() => 1)();
        ",
    ),
];
