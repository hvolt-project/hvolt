#!/usr/bin/env python3
"""Turn one build log into the fixture's diagnostic set, in one canonical form.

Both sides of the oracle print diagnostics in their own shape: the reference writes them as
ANSI-coloured blocks inside the hvigor log (`1 ERROR: 10605008 ArkTS Compiler Error` followed by
`Error Message: ... At File: <abs path>:<line>:<col>`), hvolt prints its own lines. Comparing the
raw text would compare two printers. What is compared instead is one line per diagnostic:

    <severity> <code> <file>:<line>:<col> <message>

`severity` is `ERROR` or `WARN`; `code` is the numeric hvigor code or `-` when the message carries
none; `file` is the path relative to the module's `src/main` when it can be recognised, else the
basename; `line`/`col` are `-` when the diagnostic names no position. A diagnostic that names no
file at all is spelled `-:-:-`; hvolt prints its own unpositioned entries the same way, so
"nowhere" is one string on both sides and a diagnostic is never dropped for want of a location.
The set is sorted, so the order the compiler happened to report in is not part of the judgement.

The layout root is folded onto `<LAYOUT>`: one code (`10311002`) embeds file-system paths in its
message body, and those paths start at the directory the reference built its layout in
(`$TMPDIR/oracle-<fixture>-XXXXXX/layout`), which differs per host, per run and per temp directory.
Everything from `/layout/` on is determined by the project, so it is kept.

Usage:
    diagnostics.py <log file>             # `-` reads stdin, for several logs read as one build
    diagnostics.py --status <log file>    # `fail` / `ok` / `unknown`, from the build's own lines
"""

import re
import sys

# CSI sequences: colour is presentation, not content.
ANSI = re.compile(r"\x1b\[[0-9;]*m")
# `1 ERROR: 10605008 ArkTS Compiler Error` / `2 WARN: 10905301 ...`
HEAD = re.compile(r"^\s*(\d+)\s+(ERROR|WARN):\s*(\d{3,})?\s*(.*)$")
# `Error Message: <message> At File: <path>:<line>:<col>`
BODY = re.compile(r"^\s*Error Message:\s*(.*?)\s*(?:At File:\s*(.*):(\d+):(\d+))?\s*$")
# `Error Message: <message> At File: <path>` — a diagnostic the compiler reports against the whole
# file, with no line or column (`10905231`, `10905402`).
BODY_FILEONLY = re.compile(r"^\s*Error Message:\s*(.*?)\s*At File:\s*(\S+)\s*$")
# `At File: <path>:<line>:<col>` at the end of a message — the positioned shape.
POSITIONED_AT = re.compile(r"At File:\s*\S+:\d+:\d+\s*$")
# `2 ERROR: ArkTS:ERROR File: <path>:<line>:<col>` — the shape that carries the position in the
# head and the code on its own `ERROR Code:` line.
HEAD_POSITIONED = re.compile(r"^\s*\d+\s+(ERROR|WARN):\s*ArkTS:(?:ERROR|WARN)\s+File:\s*(.*):(\d+):(\d+)\s*$")
CODE_LINE = re.compile(r"^\s*ERROR Code:\s*(\d{3,})")
# `ArkTS:WARN: <message>` / `ArkTS:ERROR: <message>` — the shape without a code or a position.
ARKTS = re.compile(r"^\s*ArkTS:(ERROR|WARN):\s*(.+)$")
# A line that is already in this file's own form, as hvolt prints it. Taken verbatim: it is the
# canonical shape, so parsing it again would only risk normalising a path twice.
CANONICAL = re.compile(r"^(ERROR|WARN) (?:\d{3,}|-) \S+:(?:\d+|-):(?:\d+|-) .+$")
RESULT = re.compile(r"COMPILE RESULT:(OK|FAIL)\s*\{ERROR:(\d+)(?:\s*WARN:(\d+))?\}")
# A build that succeeds prints **no** `COMPILE RESULT:` line: that tally belongs to the ArkTS
# compiler and is written only when the compile fails. The build's own completion line is then
# the only evidence that the compile passed (measured on 97 harvested reference logs: 97 carry
# `BUILD SUCCESSFUL`, none carries `COMPILE RESULT:OK`).
SUCCESS = re.compile(r"BUILD SUCCESSFUL")
# `Error Message: <message>` with nothing else on the line — the shape a numbered entry takes
# when the compiler names no file at all (`10311002`'s `Failed to resolve OhmUrl`). Kept apart
# from `BODY` because `BODY` is only matched on a window that already carries `At File:`.
BODY_PLAIN = re.compile(r"^\s*Error Message:\s*(.*)$")
# A head whose tail is only the compiler's own category, not a message: the text is on the
# `Error Message:` line below (`1 ERROR: 10311002 ArkTS: ERROR`).
HEAD_MARKER = re.compile(r"^ArkTS\s*(?::\s*(?:ERROR|WARN))?\s*(?:Compiler\s+Error)?$")
# Where an unpositioned message ends. A diagnostic that names no position carries no `At File:`
# to stop at, so the reference's own separators have to be it: the blank line after every
# diagnostic, its advice block (`* Try the following:`, `> Check …`), and the next entry or the
# compile tally. Without a boundary the eight-line window swallowed the advice and the
# `COMPILE RESULT:` line into the message (measured on `fixtures/dts-only-module`).
MESSAGE_END = re.compile(
    r"^\s*(?:\*\s|>|COMPILE RESULT:|BUILD (?:SUCCESSFUL|FAILED)|ArkTS:(?:ERROR|WARN)|\d+\s+(?:ERROR|WARN):)"
)
# The layout root, in the two spellings the reference prints it.
#
# `10311002` is the one code whose template interleaves file-system paths
# (`Failed to get a resolved OhmUrl for "<request>" imported by "<importer>".`,
# `ark_utils.js`: three `printError` call sites with the same sentence), and both tokens are
# derived from the absolute layout directory (`run-hvigor.sh`: `$TMPDIR/oracle-<name>-XXXXXX/layout`,
# `scripts/oracle/emit-layout.py` writes the tree under it):
#
#   "/Users/x/work/tmp/oracle-a1b2c3/layout/entry/src/main/ets/pages/Index.ets"
#       → "<LAYOUT>/layout/entry/src/main/ets/pages/Index.ets"
#   "hvigor_ignore__Users_x_work_tmp_oracle-a1b2c3_layout_entry_src_main_ets_lib_types.d.ts"
#       → "hvigor_ignore__<LAYOUT>_layout_entry_src_main_ets_lib_types.d.ts"
#
# The second is the first with `/` replaced by `_`, prefixed `hvigor_ignore_`; the anchor is the
# layout directory's own name (`layout`), so both are cut at the same place. The rest of the
# reference's diagnostics never carries a layout path (552 golden files, 637 lines: zero absolute
# paths, `hvigor_ignore_` zero), so folding cannot quietly rewrite an unrelated message.
LAYOUT_IGNORE = re.compile(r"hvigor_ignore_[^\s\"']*?_layout_")
LAYOUT_PATH = re.compile(r"[^\s\"'<>]+?/layout/")
# What each folded spelling reads as. Kept beside the patterns so the two cannot drift.
HVIGOR_IGNORE_PLACEHOLDER = "hvigor_ignore__<LAYOUT>_layout_"
LAYOUT_SLASH_PLACEHOLDER = "<LAYOUT>/layout/"


def strip_ansi(text):
    return ANSI.sub("", text)


def fold_layout(text):
    """`<LAYOUT>` in place of the layout root; everything from `/layout/` on is kept.

    The two spellings are folded by one rule: the absolute path, and the `hvigor_ignore__…` proxy
    name the reference builds from that same path. Idempotent — a folded token is matched again
    but replaced by itself, because `<` and `>` are not path characters and `<LAYOUT>` therefore
    anchors nothing.
    """
    if not text:
        return text
    folded = LAYOUT_IGNORE.sub(HVIGOR_IGNORE_PLACEHOLDER, text)
    return LAYOUT_PATH.sub(LAYOUT_SLASH_PLACEHOLDER, folded)


def relative_path(path):
    """`/…/entry/src/main/ets/pages/Index.ets` → `ets/pages/Index.ets`."""
    if not path:
        return "-"
    normalised = path.replace("\\", "/")
    marker = "/src/main/"
    if marker in normalised:
        return normalised.split(marker, 1)[1]
    return normalised.rsplit("/", 1)[-1]


def unpositioned_message(lines, index, head_text):
    """The message of a numbered entry that names neither a position nor a file.

    Two real shapes reach here, both from a compile that stopped before it could point at a
    file — the reference prints the code, the severity and then plain prose:

        `1 ERROR: 10311002 ArkTS: ERROR`   →  the text is the next `Error Message:` line
        `1 ERROR: 10311002 <text>`         →  the text is the head's own tail

    The `Error Message:` line wins when both are present, because a head that carries the
    compiler's category (`ArkTS: ERROR`) carries no message. A message may wrap, so the
    continuation lines below it join it, the same way the positioned shape joins the lines up to
    its `At File:`. `MESSAGE_END` is the boundary: the reference closes every diagnostic with a
    blank line and then its own advice, and neither is part of the message.

    The window is the eight lines the positioned shape reads as well, so both shapes see the
    same amount of log.
    """
    head_words = head_text.strip()
    if HEAD_MARKER.match(head_words):
        head_words = ""
    texts = []
    for follow in lines[index + 1 : index + 9]:
        stripped = follow.strip()
        if not stripped or MESSAGE_END.match(follow):
            break
        if HEAD.match(follow) or CANONICAL.match(stripped) or RESULT.search(follow):
            break
        listed = BODY_PLAIN.match(follow)
        if listed:
            if texts:
                # A second `Error Message:` is the next entry's, not this one's continuation.
                break
            texts.append(listed.group(1))
            continue
        if not texts and head_words:
            # Bare text with a head that already carries words: this line is not its message.
            break
        texts.append(stripped)
    return " ".join(" ".join(texts).split()) or head_words


def parse(text):
    lines = strip_ansi(text).splitlines()
    seen = set()
    for index, line in enumerate(lines):
        if CANONICAL.match(line.strip()):
            seen.add(line.strip())
            continue
        positioned = HEAD_POSITIONED.match(line)
        if positioned:
            severity = positioned.group(1)
            where = relative_path(positioned.group(2))
            line_no, column = positioned.group(3), positioned.group(4)
            code = "-"
            message = ""
            for follow in lines[index + 1 : index + 5]:
                code_match = CODE_LINE.match(follow)
                if code_match:
                    code = code_match.group(1)
                    continue
                body = BODY.match(follow)
                if body:
                    message = " ".join(body.group(1).split())
                    break
                # The linter's own shape puts the text on a bare line under the position:
                #   `1 WARN: ArkTS:WARN File: <path>:9:3`
                #   ` Definite assignment assertions are not supported (arkts-no-…)`
                if follow.strip() and not follow.strip().startswith(">"):
                    message = " ".join(follow.split())
                    break
            seen.add(f"{severity} {code} {where}:{line_no}:{column} {message}".strip())
            continue
        head = HEAD.match(line)
        if head:
            code = head.group(3) or "-"
            severity = head.group(2)
            # The message is on the following `Error Message:` line; a head with nothing after it
            # is the section title (`ERROR: ArkTS Compiler Error`), not a diagnostic.
            # A message can wrap: `This expression is not callable.` continues on the next line
            # with the type, and only the last line carries `At File:`. Joining the lines up to
            # that one keeps the full text; taking one line truncated it (measured on
            # `fixtures/member-collision`).
            joined = ""
            for follow in lines[index + 1 : index + 9]:
                joined = f"{joined} {follow}".strip()
                if "At File:" in joined:
                    break
            # `BODY`'s `At File:` group is optional, so it also matches a message that ends in an
            # `At File:` without a position; the two shapes are told apart by the position itself.
            positioned = POSITIONED_AT.search(joined) if joined else None
            body = BODY.match(joined) if positioned else None
            fileonly = None if positioned else (BODY_FILEONLY.match(joined) if joined else None)
            inline = None
            if not body:
                # A numbered entry with no position and no `Error Message:` line still counts:
                # the reference prints `1 WARN: ArkTS:WARN: For details about ArkTS syntax
                # errors, see FAQs` and its own tally line counts it (`{ERROR:3 WARN:1}`).
                inline = ARKTS.match(head.group(4))
                if inline:
                    message = " ".join(inline.group(2).split())
                    seen.add(f"{inline.group(1)} - -:-:- {message}")
            if not body and not fileonly and not inline:
                # A numbered entry that names no position and no file: the compile stopped
                # before it could point at one — `1 ERROR: 10311002 ArkTS: ERROR` followed by
                # `Error Message: Failed to resolve OhmUrl …`, with no `At File:` anywhere.
                # All three shapes above require a position or an `At File:`, so this one used
                # to be dropped entirely and its fixture's golden set came out empty — an empty
                # golden set compares equal to an empty one, so the failure could never be
                # judged. The file placeholder is `-`, the same `-:-:-` hvolt prints for an
                # entry with no position, so both sides spell "nowhere" identically.
                message = unpositioned_message(lines, index, head.group(4))
                if message:
                    seen.add(f"{severity} {code} -:-:- {message}")
            if fileonly:
                # No position at all: the reference names only the file.
                message = " ".join(fileonly.group(1).split())
                where = relative_path(fileonly.group(2))
                # `file:-:-` — the same two-field shape hvolt prints for a file-level entry.
                seen.add(f"{severity} {code} {where}:-:-  {message}".replace("  ", " "))
            if body:
                message = " ".join(body.group(1).split())
                where = relative_path(body.group(2))
                line_no = body.group(3) or "-"
                column = body.group(4) or "-"
                seen.add(f"{severity} {code} {where}:{line_no}:{column} {message}")
            continue
        arkts = ARKTS.match(line)
        if arkts:
            message = " ".join(arkts.group(2).split())
            seen.add(f"{arkts.group(1)} - -:-:- {message}")
    # Folded at the end, over the whole set: a message body may quote the layout (`10311002`),
    # and one rule for every line keeps the parsed set in step with what hvolt prints — hvolt
    # prints the placeholder itself, so its canonical line is already folded and folds to itself.
    return sorted(fold_layout(line) for line in seen)


def status(text):
    """`fail` / `ok` / `unknown` — what the build itself said about its own outcome.

    `fail` is the compiler's own tally line (`COMPILE RESULT:FAIL {ERROR:n}`), never inferred
    from the diagnostics: a tree can print ERROR lines and still build.

    `ok` is the build's completion line, because a successful build prints no `COMPILE RESULT:`
    at all.

    `unknown` is not a third verdict: it means the log carries neither line, and nothing may be
    judged from it. `BUILD FAILED` alone is exactly such a log — packaging can fail after a
    compile that succeeded (`ORACLE_NO_JAVA_HOME=1`), so it does not say the compile failed.
    """
    plain = strip_ansi(text)
    found = RESULT.search(plain)
    if found:
        return "fail" if found.group(1) == "FAIL" else "ok"
    if SUCCESS.search(plain):
        return "ok"
    return "unknown"


def main(argv):
    if len(argv) < 2:
        print(__doc__.strip().splitlines()[-1], file=sys.stderr)
        return 2
    if argv[1] == "--status":
        text = open(argv[2], encoding="utf-8", errors="replace").read()
        print(status(text))
        return 0
    if argv[1] == "-":
        text = sys.stdin.read()
    else:
        text = open(argv[1], encoding="utf-8", errors="replace").read()
    for line in parse(text):
        print(line)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))