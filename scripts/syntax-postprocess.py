#!/usr/bin/env python3
"""Normalise `rowan-peg` output to something edition 2021 accepts.

Why this exists
---------------
`rowan-peg` 0.2.10 emits its typed-AST token accessors in the edition-2024
spelling: a method whose returned iterator borrows from `&self` is declared as

    pub fn comma_tokens(&self) -> impl Iterator<Item = SyntaxToken> {
        ::rowan_peg_utils::tokens(self.syntax(), SyntaxKind::COMMA)
    }

Under edition 2021 a return-position `impl Trait` does not capture the
anonymous `&self` lifetime, so rustc rejects the hidden type with:

    error[E0700]: hidden type for `impl Iterator<Item = SyntaxToken>`
                  captures lifetime that does not appear in bounds

`+ '_` is the pre-2024 spelling of *the same* type and is accepted by both
editions, so rewriting it is behaviour-preserving whichever edition hvolt
moves to later. The 5532-line output has exactly 44 such signatures, one
pattern, no per-site judgement.

This is a post-processing step, **not** an edit
------------------------------------------------
`src/syntax/generated/grammar.rs` is never hand-modified: the committed file is
always `normalise(raw generator output)`, and `--check` re-derives it and
compares byte for byte. That is what keeps S0's reproducibility claim true —
the reproducible object is "generation + post-process", and both halves are
mechanical.

Regeneration pipeline (see `work/migrate-align/SYNTAX-S0-S1.md`):

    rowan-peg 0.2.10 typescript.abnf > raw.rs
    python3 scripts/syntax-postprocess.py raw.rs src/syntax/generated/grammar.rs
    python3 scripts/syntax-postprocess.py --check raw.rs src/syntax/generated/grammar.rs

Usage
-----
    syntax-postprocess.py <raw> <out>          write the normalised file
    syntax-postprocess.py --check <raw> <out>  exit 0 iff <out> is normalise(<raw>)
"""

import re
import sys

# Only return-position `impl Iterator<Item = T>` is rewritten. Concrete types
# such as `AstChildren<T>` (the node accessors) never need a lifetime bound.
_PATTERN = re.compile(r"-> impl Iterator<Item = ([A-Za-z_][A-Za-z0-9_]*)> \{")
_REWRITTEN = r"-> impl Iterator<Item = \1> + '_ {"


def normalise(src: str) -> tuple[str, int]:
    out, count = _PATTERN.subn(_REWRITTEN, src)
    return out, count


def main(argv: list[str]) -> int:
    args = argv[1:]
    check = bool(args) and args[0] == "--check"
    if check:
        args = args[1:]
    if len(args) != 2:
        print(__doc__.strip().splitlines()[-3:], file=sys.stderr)
        return 2

    raw_path, out_path = args
    with open(raw_path, encoding="utf-8", newline="") as fh:
        raw = fh.read()

    normalised, count = normalise(raw)
    if count == 0:
        print(
            f"{raw_path}: no `-> impl Iterator<Item = T>` return type found — "
            "either the generator changed or the input is already normalised",
            file=sys.stderr,
        )
        return 1

    if check:
        with open(out_path, encoding="utf-8", newline="") as fh:
            committed = fh.read()
        if committed != normalised:
            print(
                f"MISMATCH: {out_path} is not normalise({raw_path}); "
                f"regenerate and re-run without --check",
                file=sys.stderr,
            )
            return 1
        print(f"ok: {out_path} == normalise({raw_path}) ({count} signatures rewritten)")
        return 0

    with open(out_path, "w", encoding="utf-8", newline="") as fh:
        fh.write(normalised)
    print(f"wrote {out_path} ({count} signatures rewritten)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
