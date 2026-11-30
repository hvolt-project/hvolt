#!/usr/bin/env python3
"""Offline checks for `diagnostics.py` — no fixtures, no build, no network.

Run it directly; any failure exits non-zero:

    python3 scripts/oracle/test-diagnostics.py

The bulk of the checks are the diagnostic shapes the reference build prints, each written out as
the log text it appears in. `REAL_LOG` is the whole log of a real hvigor build of
`fixtures/dts-only-module`: the compile failed (`COMPILE RESULT:FAIL {ERROR:2}`) and the parser
used to return nothing at all for it, because the one error names no file and no position:

    1 ERROR: 10311002 ArkTS: ERROR
    Error Message: Failed to resolve OhmUrl. Failed to get a resolved OhmUrl for "…lib_types.d.ts"
    imported by "…/pages/Index.ets".

The message quotes the layout the reference built in, which is machine- and run-specific
(`$TMPDIR/oracle-<fixture>-XXXXXX/layout`), so `diagnostics.py` folds that root onto `<LAYOUT>` and
keeps everything from `/layout/` on. `REAL_LOG` below is kept exactly as the reference printed it —
absolute paths and all — and the checks pin what the parser makes of it.
"""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import diagnostics  # noqa: E402  (the module under test sits beside this script)


# The unmodified log of the reference build of `fixtures/dts-only-module`, ANSI and all.
REAL_LOG = (
    '> hvigor \x1b[32mFinished :entry:clean... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@PreBuild... after 68 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@CreateModuleInfo... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@GenerateMetadata... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@ConfigureCmake... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@MergeProfile... after 2 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@CreateBuildProfile... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@PreCheckSyscap... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@GeneratePkgContextInfo... after 4 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@GeneratePkgSdkInfo... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@ProcessIntegratedHsp... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@BuildNativeWithCmake... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@MakePackInfo... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@SyscapTransform... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@ProcessProfile... after 46 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@ProcessRouterMap... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@ProcessShareConfig... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@ProcessStartupConfig... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@BuildNativeWithNinja... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@ProcessResource... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@GenerateLoaderJson... after 3 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@ProcessLibs... after 2 ms \x1b[39m\n'
    "> hvigor \x1b[33mWARN: Warning: 'app_name' conflict, first declared.\n"
    'at /Users/hongyuncong/workspace/better-harmony-app-build/work/regen-fix/tmp/oracle-dts-only-module-057kiY/layout/AppScope/resources/base/element/string.json\n'
    'but declared again.\n'
    'at /Users/hongyuncong/workspace/better-harmony-app-build/work/regen-fix/tmp/oracle-dts-only-module-057kiY/layout/entry/src/main/resources/base/element/string.json\n'
    '\x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@CompileResource... after 102 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@DoNativeStrip... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@BuildJS... after 1 ms \x1b[39m\n'
    '> hvigor \x1b[32mFinished :entry:default@CacheNativeLibs... after 3 ms \x1b[39m\n'
    '> hvigor \x1b[91mERROR: Failed :entry:default@CompileArkTS... \x1b[39m\n'
    '> hvigor \x1b[91mERROR: ArkTS Compiler Error\n'
    '\x1b[31m1 ERROR: \x1b[31m10311002 ArkTS: ERROR\n'
    'Error Message: Failed to resolve OhmUrl. Failed to get a resolved OhmUrl for "hvigor_ignore__Users_hongyuncong_workspace_better-harmony-app-build_work_regen-fix_tmp_oracle-dts-only-module-057kiY_layout_entry_src_main_ets_lib_types.d.ts" imported by "/Users/hongyuncong/workspace/better-harmony-app-build/work/regen-fix/tmp/oracle-dts-only-module-057kiY/layout/entry/src/main/ets/pages/Index.ets".\n'
    '\n'
    '* Try the following:\n'
    '  > Check whether the "undefined" module which hvigor_ignore__Users_hongyuncong_workspace_better-harmony-app-build_work_regen-fix_tmp_oracle-dts-only-module-057kiY_layout_entry_src_main_ets_lib_types.d.ts belongs to is correctly configured.\n'
    '  > Check if the corresponding file name "hvigor_ignore__Users_hongyuncong_workspace_better-harmony-app-build_work_regen-fix_tmp_oracle-dts-only-module-057kiY_layout_entry_src_main_ets_lib_types.d.ts" is correct(including case-sensitivity).\n'
    '\x1b[39m\n'
    '\x1b[39m\n'
    '\x1b[31mCOMPILE RESULT:FAIL {ERROR:2}\x1b[39m\n'
    '\n'
    '\x1b[31m* Try:\n'
    '> Run with --stacktrace option to get the stack trace.\n'
    '> Run with --debug option to get more log output.\n'
    '\x1b[39m\n'
    '> hvigor \x1b[91mERROR: BUILD FAILED in 5 s 401 ms \x1b[39m\n')

CHECKS = 0


def check(condition, what):
    global CHECKS
    CHECKS += 1
    if not condition:
        raise SystemExit(f"FAILED: {what}")


def equal(actual, expected, what):
    check(actual == expected, f"{what}\n  expected: {expected!r}\n  actual:   {actual!r}")


def main():
    # --- the shape that used to be dropped whole -------------------------------------------
    parsed = diagnostics.parse(REAL_LOG)
    equal(len(parsed), 1, "one diagnostic in the dts-only-module log")
    line = parsed[0]
    check("10311002" in line, "the code survives")
    check(line.startswith("ERROR 10311002 -:-:- "), f"unpositioned shape: {line!r}")
    check("Failed to resolve OhmUrl" in line, "the message survives")
    check('imported by' in line, "the message is not truncated at its first line")
    check("Try the following" not in line, "the advice block is not swallowed into the message")
    # The layout root is folded to `<LAYOUT>`, in both spellings the reference prints it; the
    # deterministic tail (`/layout/<module>/src/main/…`) stays, so the two sides can be compared.
    check(
        'for "hvigor_ignore__<LAYOUT>_layout_entry_src_main_ets_lib_types.d.ts" imported by' in line,
        f"the request token keeps only the layout tail: {line!r}",
    )
    check(
        'imported by "<LAYOUT>/layout/entry/src/main/ets/pages/Index.ets".' in line,
        f"the importer token keeps only the layout tail: {line!r}",
    )
    check("/Users/" not in line, "no host path survives the fold")
    check("oracle-dts-only-module-057kiY" not in line, "no run directory survives the fold")
    check("COMPILE RESULT" not in line, "the compile tally is not swallowed into the message")
    check("\x1b" not in line, "no escape sequence survives into the canonical line")
    equal(diagnostics.status(REAL_LOG), "fail", "the log's own verdict")

    # --- the shape that names the file but no position -------------------------------------
    fileonly = (
        "1 ERROR: 10905402 ArkTS: ERROR\n"
        "Error Message: The module does not exist. At File: /x/entry/src/main/ets/pages/Index.ets\n"
    )
    equal(
        diagnostics.parse(fileonly),
        ["ERROR 10905402 ets/pages/Index.ets:-:- The module does not exist."],
        "file-level entry keeps the file and spells its position `-:-`",
    )

    # --- the positioned shape, and the wrap that only ends on `At File:` -------------------
    positioned = (
        "1 ERROR: 10605008 ArkTS Compiler Error\n"
        "Error Message: This expression is not callable.\n"
        "  Type 'string' has no call signatures. "
        "At File: /x/entry/src/main/ets/pages/Index.ets:2:22\n"
    )
    equal(
        diagnostics.parse(positioned),
        ["ERROR 10605008 ets/pages/Index.ets:2:22 This expression is not callable. Type 'string' has no call signatures."],
        "a wrapped message joins up to its `At File:`",
    )

    # --- entries that carry no file at all, but do carry their own text --------------------
    marker_head = (
        "1 WARN: ArkTS:WARN: For details about ArkTS syntax errors, see FAQs\n"
    )
    equal(
        diagnostics.parse(marker_head),
        ["WARN - -:-:- For details about ArkTS syntax errors, see FAQs"],
        "the inline `ArkTS:WARN: <text>` entry",
    )
    head_text = "1 ERROR: 10311002 Configuration Error\n"
    equal(
        diagnostics.parse(head_text),
        ["ERROR 10311002 -:-:- Configuration Error"],
        "a head that carries the text itself",
    )
    # A head that carries both its own tail and an `Error Message:` line: the message line wins,
    # because such a tail is the compiler's category rather than prose.
    equal(
        diagnostics.parse("1 ERROR: 00303038 Configuration Error\nError Message: Schema validate failed.\n"),
        ["ERROR 00303038 -:-:- Schema validate failed."],
        "the `Error Message:` line wins over the head's category",
    )
    # A wrapped unpositioned message: the continuation lines are its own until the blank line.
    equal(
        diagnostics.parse(
            "1 ERROR: 10311002 ArkTS: ERROR\n"
            "Error Message: Failed to resolve OhmUrl.\n"
            "Failed to get a resolved OhmUrl for \"x.d.ts\".\n"
            "\n"
            "* Try the following:\n"
            "  > Check whether the module is configured.\n"
        ),
        ['ERROR 10311002 -:-:- Failed to resolve OhmUrl. Failed to get a resolved OhmUrl for "x.d.ts".'],
        "a wrapped unpositioned message joins its continuations and stops at the blank line",
    )
    # Two entries in a row must stay two lines, not one entry swallowing the next.
    equal(
        diagnostics.parse(
            "1 ERROR: 10311002 ArkTS: ERROR\n"
            "Error Message: first.\n"
            "2 ERROR: 10311002 ArkTS: ERROR\n"
            "Error Message: second.\n"
        ),
        ["ERROR 10311002 -:-:- first.", "ERROR 10311002 -:-:- second."],
        "a second numbered entry starts a new diagnostic",
    )

    # --- the layout root is folded by one rule, in both spellings --------------------------
    # `10311002` is the one code whose template embeds file-system paths, so it is the one place
    # the fold matters; the rule itself is checked on its own strings as well.
    slash = 'failed for "/Users/x/work/tmp/oracle-f-abc123/layout/entry/src/main/ets/lib/t.d.ts"'
    equal(
        diagnostics.fold_layout(slash),
        'failed for "<LAYOUT>/layout/entry/src/main/ets/lib/t.d.ts"',
        "the absolute layout path keeps its `/layout/` tail",
    )
    ignore = '"hvigor_ignore__Users_x_work_tmp_oracle-f-abc123_layout_entry_src_main_ets_lib_types.d.ts"'
    equal(
        diagnostics.fold_layout(ignore),
        '"hvigor_ignore__<LAYOUT>_layout_entry_src_main_ets_lib_types.d.ts"',
        "the `hvigor_ignore__` proxy name is cut at the same anchor",
    )
    equal(
        diagnostics.fold_layout(diagnostics.fold_layout(ignore)),
        diagnostics.fold_layout(ignore),
        "folding an already folded token changes nothing",
    )
    equal(
        diagnostics.fold_layout("Failed to resolve OhmUrl. At File: x"),
        "Failed to resolve OhmUrl. At File: x",
        "a message without a layout path is untouched",
    )
    # The anchor is the `layout` segment itself, wherever it sits — a project source directory of
    # that name would fold too. No fixture has one (0 of 637 golden lines carries a layout path of
    # any kind), and the alternative (matching a temp-dir shape) would be host-specific again.
    equal(
        diagnostics.fold_layout("cannot find '/x/src/app/layout/App.ets'"),
        "cannot find '<LAYOUT>/layout/App.ets'",
        "the anchor is the layout directory itself, wherever it sits",
    )

    # --- lines already in canonical form are taken verbatim --------------------------------
    canonical = "WARN - -:-:- For details about ArkTS syntax errors, see FAQs"
    equal(diagnostics.parse(canonical + "\n"), [canonical], "a canonical line is not re-normalised")
    # …and parsing a canonical set again is idempotent, which is what makes a golden file
    # comparable to a freshly parsed log.
    equal(diagnostics.parse("\n".join(parsed) + "\n"), parsed, "parse is idempotent on its own output")

    # --- the verdict is read from the build's own lines, never inferred -------------------
    equal(diagnostics.status("BUILD FAILED in 5 s\n"), "unknown", "`BUILD FAILED` alone judges nothing")
    equal(diagnostics.status("> hvigor BUILD SUCCESSFUL in 2 s 588 ms\n"), "ok", "the success line")
    equal(
        diagnostics.status("\x1b[31mCOMPILE RESULT:FAIL {ERROR:2}\x1b[39m\n"),
        "fail",
        "a coloured tally still reads",
    )

    print(f"ok: {CHECKS} checks")
    return 0


if __name__ == "__main__":
    sys.exit(main())
