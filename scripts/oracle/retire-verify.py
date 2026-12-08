#!/usr/bin/env python3
"""Whole-file reconciliation of the in-tree `aim2abc` writer against the reference abc.

The reading itself is a temporary Rust entry (`mod retire_verify` appended to
`src/aim/backend/abc/lower/tests.rs`): it lowers every fixture that has `project/src`
through the same staging the codegen reading uses (`lower/tests.rs:project_sources`,
`secondary_text`, `harness_kits`, `prune_unreached`), writes one whole `modules.abc` per
fixture under `<out>/abc/`, and emits one JSON line per fixture to `<out>/report.jsonl`
with the whole-file and per-section comparisons. This script adds what the Rust side
cannot do cheaply: it hashes both files, cross-checks the report's `identical` flag
against the bytes, and folds the rows into the batch's reading lines.

Whole-identical criterion (GOAL.md §3 design ruling ②, 2026-12-04 user grill-me): the
retirement verdict is the **runtime-critical, debug-exempt** reading. The Rust entry projects
each abc to canonical runtime-critical content bytes — record name (addressing), instructions
(Code region), structure (class layout / method table / record loading) and SOURCE_LANG — and
exempts the debug carriers in full: the class SOURCE_FILE tag 0x07, the method DEBUG_INFO tag
0x05, the LNPS region (num_lnps/lnp_idx_off + LineNumberProgram bytes) and local-variable debug
names. `RETIRE WHOLE` reports that runtime-critical identical count; `RETIRE RAW` keeps the
pre-exemption whole-file md5 reading. The bc version header is reported separately
(`RETIRE VERSION diff`, `strict_identical` = runtime ∧ version): per the task-211 user ruling it
is runtime-critical and **non-exemptible**, but its alignment fix lives in task-211 (config.rs
target_api), so this gauge surfaces it as its own residual and never silently folds it into the
four-item runtime verdict. This is a measurement-criterion change only; it does not alter the
aim2abc product bytes.

Usage:
    scripts/oracle/retire-verify.py --run          # build/run the entry, then reconcile
    scripts/oracle/retire-verify.py               # reconcile the last run under --out

The Rust entry is kept next to this script as `retire-verify-entry.rs`. For `--run` this
script appends it to `src/aim/backend/abc/lower/tests.rs`, runs the entry, and restores
that file to the exact bytes it had (md5 checked, then touched so cargo rebuilds without
the entry). It refuses to append if `tests.rs` is not at its closing md5. It never writes
under `fixtures/` and never uses `/tmp`.

Since task-278 (6c-2) the build writes no staged tree beside a fixture, and since D11-6c-1b it
feeds the writer AIM instead of staged text, so the gauge runs the **product's own build** on a
private copy of each fixture (`<HVOLT_BIN> build`) and compares the whole `modules.abc` it writes
with the harvested reference. The reference set is the 205 fixtures that carry both
`actual/modules.abc` and a harvested staged page `actual/<stem>.ts` (that twin's text is not an
input; it only marks the set). The binary identity (md5 + `hvolt::syntax::` count) is printed with
the reading and recorded in the summary.
"""

import argparse
import collections
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys

CLOSING_TESTS_MD5 = "e41108e380b77a2faa5c2065fba46371"
ENTRY_NAME = "retire-verify-entry.rs"

CATEGORIES = (
    "debug-lnps",
    "version",
    "foreign-class",
    "method-flags",
    "field-table",
    "body",
    "module-record",
    "record-name",
)

# Runtime-critical (debug-exempt) attribution categories — GOAL.md §3 ruling ②.
RCATEGORIES = (
    "record-name",
    "class-region",
    "entity-table",
    "class-layout",
    "field-table",
    "method-table",
    "body",
    "SOURCE_LANG",
    "header-counts",
    "structure",
    "projection-fail",
    "version-pending",
)


def method_srclang_mismatch(row):
    """True when the class or method SOURCE_LANG distribution differs across the two files."""
    return (
        row.get("srclang_class_mismatch_count", 0)
        or row.get("srclang_method_ours", {}) != row.get("srclang_method_ref", {})
        or row.get("srclang_class_ours", {}) != row.get("srclang_class_ref", {})
    )


def runtime_categories(row, parts):
    """Map the projection's differing segment labels to runtime-critical residual categories.

    version is undecided: it is reported as its own pending category and never folded into the
    runtime-critical identical verdict. SOURCE_LANG is runtime-critical (module language)."""
    cats = set()
    for p in parts:
        if p.startswith("projection-error"):
            cats.add("projection-fail")
        elif p == "header":
            cats.add("header-counts")
        elif p == "class-index":
            cats.add("record-name")
        elif p == "class-region-index":
            cats.add("class-region")
        elif p == "entity-id-table":
            cats.add("entity-table")
        elif p.startswith("segment-count") or p.startswith("label:"):
            cats.add("record-name")
        elif p.startswith("class:"):
            if p.endswith(":layout"):
                cats.add("class-layout")
            elif p.endswith(":fields"):
                cats.add("field-table")
            elif ":method:" in p and p.endswith(":table"):
                cats.add("method-table")
            elif ":method:" in p and p.endswith(":code"):
                cats.add("body")
            else:
                cats.add("structure")
        else:
            cats.add("structure")
    if method_srclang_mismatch(row):
        cats.add("SOURCE_LANG")
    if not row.get("version_equal", True):
        cats.add("version-pending")
    return cats


def md5(path):
    digest = hashlib.md5()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def target_dir(repo):
    """The cargo target directory this environment selects (`CARGO_TARGET_DIR` aware)."""
    value = os.environ.get("CARGO_TARGET_DIR")
    if not value:
        return repo / "target"
    path = pathlib.Path(value)
    return path if path.is_absolute() else repo / path


def binary_path(repo, explicit):
    """The product binary the gauge builds every fixture with (absolute: the entry chdirs)."""
    if not explicit:
        return (target_dir(repo) / "debug" / "hvolt").resolve()
    path = pathlib.Path(explicit)
    return path if path.is_absolute() else (repo / path).resolve()


def binary_identity(binary):
    """The reading's arm identity: md5 + the typed front end's symbol count (AGENTS.md)."""
    if not binary.is_file():
        return f"missing {binary}"
    symbols = "?"
    try:
        listing = subprocess.run(
            ["nm", "-C", str(binary)], capture_output=True, text=True).stdout
        symbols = sum(1 for line in listing.splitlines() if "hvolt::syntax::" in line)
    except OSError:
        pass
    return f"md5={md5(binary)} hvolt::syntax::={symbols} path={binary}"


def run_entry(repo, out, binary, fixtures):
    """Append the Rust entry to tests.rs, run it, then restore tests.rs byte for byte."""
    tests = repo / "src" / "aim" / "backend" / "abc" / "lower" / "tests.rs"
    entry = pathlib.Path(__file__).resolve().parent / ENTRY_NAME
    if md5(tests) != CLOSING_TESTS_MD5:
        sys.stderr.write(
            f"{tests} is not at its closing md5 {CLOSING_TESTS_MD5}; refusing to append the entry\n")
        return False
    if not entry.is_file():
        sys.stderr.write(f"the Rust entry is missing: {entry}\n")
        return False
    out.mkdir(parents=True, exist_ok=True)
    for part in ("tmp", "logs", "before"):
        (out / part).mkdir(exist_ok=True)
    # The gauge runs the product's own build: make sure the binary is this tree's build.
    built = subprocess.run(["cargo", "build", "--offline"], cwd=repo)
    if built.returncode != 0:
        sys.stderr.write("cargo build failed; the gauge builds every fixture with that binary\n")
        return False
    if not binary.is_file():
        sys.stderr.write(f"no binary at {binary} after cargo build\n")
        return False
    print(f"RETIRE BINARY {binary_identity(binary)}")
    backup = out / "before" / "tests.rs"
    shutil.copy2(tests, backup)
    env = dict(os.environ)
    env["HVOLT_RETIRE_OUT"] = str(out)
    env["HVOLT_BIN"] = str(binary)
    env["HVOLT_RETIRE_FIXTURES"] = str(fixtures)
    env.setdefault("HVOLT_RETIRE_JOBS", "2")
    env["TMPDIR"] = str(out / "tmp")
    command = [
        "cargo",
        "test",
        "--offline",
        "--lib",
        "retire_verify",
        "--",
        "--nocapture",
    ]
    try:
        with open(tests, "a") as handle:
            handle.write(entry.read_text())
        with open(out / "logs" / "run.log", "w") as log:
            completed = subprocess.run(
                command, cwd=repo, env=env, stdout=log, stderr=subprocess.STDOUT)
        ran = completed.returncode == 0
    finally:
        shutil.copy2(backup, tests)
        os.utime(tests, None)
        restored = md5(tests) == CLOSING_TESTS_MD5
    if not restored:
        sys.stderr.write(f"restoring {tests} failed; investigate before continuing\n")
        return False
    if not ran:
        sys.stderr.write(f"the verification entry failed; see {out / 'logs' / 'run.log'}\n")
        return False
    for line in (out / "logs" / "run.log").read_text(errors="replace").splitlines():
        if line.startswith("RETIRE "):
            print(line)
    return True


def categories(row):
    """The set of observed difference categories for one fixture with a reference."""
    found = set()
    header = row.get("header_diff", [])
    # `file_size`, `num_classes`, `index_section_off`, `lnp_idx_off` are consequences of the
    # debug and foreign-class gaps below, not a separate header defect, so only the two
    # primary fields are read here.
    if any(item.startswith("num_lnps") for item in header):
        found.add("debug-lnps")
    if any(item.startswith("version") for item in header):
        found.add("version")
    if row.get("class_only_ref", 0) or not row.get("class_index_equal", True):
        found.add("foreign-class")
    common = row.get("class_common", 0)
    if common and row.get("method_tables_equal", 0) < common:
        found.add("method-flags")
    if common and row.get("field_tables_equal", 0) < common:
        found.add("field-table")
    if row.get("bodies_differ") or row.get("bodies_only_ours") or row.get("bodies_only_ref"):
        found.add("body")
    records = row.get("record_common", 0)
    if records:
        if row.get("scope_names_equal", 0) < records:
            found.add("module-record")
        for key in ("requests", "regular", "namespace", "local_exports",
                    "indirect_exports", "star_exports"):
            if row.get("module_sections", {}).get(key, 0) < records:
                found.add("module-record")
        if row.get("record_fields_equal", 0) < records:
            found.add("module-record")
        if row.get("record_flags_equal", 0) < records:
            found.add("module-record")
    if row.get("class_only_ours") or row.get("record_only_ours") or row.get("record_only_ref"):
        found.add("record-name")
    return found


def reconcile(args):
    repo = pathlib.Path(args.repo_root).resolve()
    out = pathlib.Path(args.out).resolve()
    binary = binary_path(repo, args.bin)
    if args.run and not run_entry(repo, out, binary, pathlib.Path(args.fixtures).resolve()):
        return 1
    print(f"RETIRE BINARY {binary_identity(binary)}")
    report = out / "report.jsonl"
    if not report.is_file():
        sys.stderr.write(f"no report at {report}; pass --run to produce one\n")
        return 1
    rows = [json.loads(line) for line in report.read_text().splitlines() if line.strip()]
    fixtures = pathlib.Path(args.fixtures).resolve()

    produced = len(rows)
    parse_ok = sum(1 for row in rows if row.get("parse_ok"))
    invariant_ok = sum(1 for row in rows if row.get("inv_ok"))
    invariant_checks = sum(int(row.get("inv_total", 0)) for row in rows)
    no_reference = [row["fixture"] for row in rows if row["mode"] != "ref"]
    rows_with_reference = [row for row in rows if row["mode"] == "ref"]

    identical = 0
    differing = 0
    ours_bytes = 0
    ref_bytes = 0
    hash_mismatch = []
    for row in rows_with_reference:
        name = row["fixture"]
        ours = out / "abc" / f"{name}.abc"
        reference = fixtures / name / "actual" / "modules.abc"
        if not ours.is_file() or not reference.is_file():
            hash_mismatch.append((name, "missing"))
            continue
        ours_bytes += ours.stat().st_size
        ref_bytes += reference.stat().st_size
        same_hash = md5(ours) == md5(reference)
        if same_hash != bool(row.get("identical")):
            hash_mismatch.append((name, f"report {row.get('identical')} vs md5 {same_hash}"))
        if same_hash:
            identical += 1
        else:
            differing += 1

    # Runtime-critical (debug-exempt) whole-identical criterion — GOAL.md §3 ruling ②.
    # The Rust entry projects each file to canonical runtime-critical content bytes, exempting
    # the SOURCE_FILE tag, DEBUG_INFO tag, LNPS region and local-variable debug names; this
    # folds those per-fixture verdicts into the batch reading and attributes the residue.
    rt_identical = 0
    rt_differing = 0
    rt_projection_fail = 0
    rt_strict = 0
    rt_version_pending = []
    rt_version_diff = []
    rt_missing = []
    rcategory_rows = collections.Counter()
    rextras = collections.defaultdict(list)
    srclang_stale = []
    srclang_class_level = []
    srclang_method_level = []
    rt_details = {}
    for row in rows_with_reference:
        name = row["fixture"]
        if "runtime_identical" not in row:
            rt_missing.append(name)
            continue
        if row.get("runtime_error"):
            rt_projection_fail += 1
        identical_rt = bool(row.get("runtime_identical"))
        version_equal = bool(row.get("version_equal", True))
        if not version_equal:
            rt_version_diff.append(name)
        if identical_rt:
            rt_identical += 1
            if not version_equal:
                rt_version_pending.append(name)
        else:
            rt_differing += 1
        if row.get("strict_identical"):
            rt_strict += 1
        parts = row.get("runtime_diff_parts", [])
        cats = runtime_categories(row, parts)
        for category in cats:
            rcategory_rows[category] += 1
        if cats:
            rextras[frozenset(cats)].append(name)
        if method_srclang_mismatch(row):
            srclang_stale.append(name)
            if row.get("srclang_class_mismatch_count", 0) or row.get("srclang_class_ours", {}) != row.get("srclang_class_ref", {}):
                srclang_class_level.append(name)
            else:
                srclang_method_level.append(name)
        rt_details[name] = {
            "runtime_identical": identical_rt,
            "version_equal": version_equal,
            "version_ours": row.get("version_ours"),
            "version_ref": row.get("version_ref"),
            "strict_identical": bool(row.get("strict_identical")),
            "runtime_diff_parts": parts,
            "runtime_categories": sorted(cats),
            "runtime_error": row.get("runtime_error"),
            "unreferenced_entities_ours": row.get("unreferenced_entities_ours", 0),
            "unreferenced_entities_ref": row.get("unreferenced_entities_ref", 0),
            "debug_exempt_ours": row.get("debug_exempt_ours", {}),
            "debug_exempt_ref": row.get("debug_exempt_ref", {}),
        }

    category_rows = collections.Counter()
    extra_partition = collections.Counter()
    global_categories = {"debug-lnps", "foreign-class", "method-flags"}
    clean = []
    extras = collections.defaultdict(list)
    for row in rows_with_reference:
        found = categories(row)
        for category in found:
            category_rows[category] += 1
        extra = frozenset(found - global_categories)
        if extra:
            extras[extra].append(row["fixture"])
        else:
            clean.append(row["fixture"])
        extra_partition[extra] += 1

    body_same = sum(int(row.get("bodies_same", 0)) for row in rows_with_reference)
    body_differ = sum(int(row.get("bodies_differ", 0)) for row in rows_with_reference)
    body_only_ours = sum(int(row.get("bodies_only_ours", 0)) for row in rows_with_reference)
    body_only_ref = sum(int(row.get("bodies_only_ref", 0)) for row in rows_with_reference)
    classes_ours = sum(int(row.get("classes_ours", 0)) for row in rows_with_reference)
    classes_ref = sum(int(row.get("classes_ref", 0)) for row in rows_with_reference)
    class_common = sum(int(row.get("class_common", 0)) for row in rows_with_reference)
    class_only_ref = sum(int(row.get("class_only_ref", 0)) for row in rows_with_reference)
    records_common = sum(int(row.get("record_common", 0)) for row in rows_with_reference)
    sections = {
        key: sum(int(row.get("module_sections", {}).get(key, 0)) for row in rows_with_reference)
        for key in ("requests", "regular", "namespace", "local_exports",
                    "indirect_exports", "star_exports")
    }
    scope_equal = sum(int(row.get("scope_names_equal", 0)) for row in rows_with_reference)
    method_tables_equal = sum(int(row.get("method_tables_equal", 0)) for row in rows_with_reference)
    field_tables_equal = sum(int(row.get("field_tables_equal", 0)) for row in rows_with_reference)
    method_region_equal = sum(1 for row in rows_with_reference if row.get("method_region_index_equal"))
    la_index_equal = sum(1 for row in rows_with_reference if row.get("la_index_equal"))
    buckets = collections.Counter()
    for row in rows_with_reference:
        for key, count in row.get("diff_buckets", {}).items():
            buckets[key] += count

    exemptions = []
    for row in rows_with_reference:
        extra = frozenset(categories(row) - global_categories)
        if not extra or not extra <= {"module-record", "version"}:
            continue
        # The accepted ② residue is exactly one page record whose `regular` section names
        # `default` where the reference names the imported symbol; every other module-record
        # section, field table and scope must be equal.
        common = row.get("record_common", 0)
        row_sections = row.get("module_sections", {})
        failing = {key for key in ("requests", "regular", "namespace", "local_exports",
                                   "indirect_exports", "star_exports")
                   if row_sections.get(key, 0) < common}
        if failing == {"regular"} and row.get("scope_names_equal", 0) == common \
                and row.get("record_fields_equal", 0) == common:
            exemptions.append(row["fixture"])

    summary = {
        "binary": binary_identity(binary),
        "fixtures": {
            "produced": produced,
            "with_reference": len(rows_with_reference),
            "without_reference": len(no_reference),
        },
        "self_decode": {
            "parse_ok": parse_ok,
            "parse_fail": produced - parse_ok,
            "invariant_ok": invariant_ok,
            "invariant_total_checks": invariant_checks,
        },
        "whole_file": {
            "identical": identical,
            "differing": differing,
            "ours_bytes": ours_bytes,
            "reference_bytes": ref_bytes,
            "md5_cross_check_failures": hash_mismatch,
        },
        "runtime_critical": {
            "criterion": "debug-exempt runtime-critical four items (record name/instructions/structure/SOURCE_LANG); bc version header reported separately — runtime-critical NON-exemptible per task-211 user ruling, alignment fix in task-211 (config.rs), not folded into the four-item verdict",
            "identical": rt_identical,
            "differing": rt_differing,
            "projection_fail": rt_projection_fail,
            "strict_identical": rt_strict,
            "version_diff": rt_version_diff,
            "version_pending": rt_version_pending,
            "missing_fields": rt_missing,
            "categories": dict(rcategory_rows),
            "srclang_stale": srclang_stale,
            "srclang_class_level": srclang_class_level,
            "srclang_method_level": srclang_method_level,
            "extras": {",".join(sorted(key)): names for key, names in rextras.items()},
            "per_fixture": rt_details,
        },
        "categories": dict(category_rows),
        "details": {
            "classes_ours": classes_ours,
            "classes_reference": classes_ref,
            "class_common": class_common,
            "class_only_reference": class_only_ref,
            "method_tables_equal": method_tables_equal,
            "field_tables_equal": field_tables_equal,
            "method_region_index_equal": method_region_equal,
            "literalarray_index_equal": la_index_equal,
            "bodies": {
                "same": body_same,
                "differing": body_differ,
                "only_ours": body_only_ours,
                "only_reference": body_only_ref,
            },
            "records": {
                "common": records_common,
                "scope_names_equal": scope_equal,
                "sections": sections,
            },
            "byte_runs": dict(buckets),
            "no_extra_difference": len(clean),
        },
        "extras": {",".join(sorted(key)): names for key, names in extras.items()},
        "exemptions": exemptions,
    }
    if args.summary:
        pathlib.Path(args.summary).write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n")

    print(f"RETIRE RECONCILE produced={produced} with_reference={len(rows_with_reference)} "
          f"without_reference={len(no_reference)}")
    print(f"RETIRE SELF parse_ok={parse_ok}/{produced} invariant_ok={invariant_ok}/{produced} "
          f"checks={invariant_checks}")
    print(f"RETIRE WHOLE identical={rt_identical} differing={rt_differing} "
          f"projection_fail={rt_projection_fail} version_pending={len(rt_version_pending)} "
          f"strict_identical={rt_strict} (runtime-critical, debug-exempt, ref={len(rows_with_reference)})")
    print(f"RETIRE RAW identical={identical} differing={differing} "
          f"ours_bytes={ours_bytes} reference_bytes={ref_bytes} md5_mismatches={len(hash_mismatch)}")
    print("RETIRE RCATEGORY " + " ".join(f"{key}={rcategory_rows.get(key, 0)}" for key in RCATEGORIES))
    print(f"RETIRE VERSION diff={rt_version_diff} (bc version header runtime-critical NON-exemptible per task-211 user ruling; alignment fix in task-211 config.rs, reported separately not folded into four-item verdict)")
    print(f"RETIRE SRCLANG mismatch={srclang_stale} class_level={srclang_class_level} method_level={srclang_method_level}")
    print("RETIRE SRCLANG note: class_level=ResourceTable language stale (refresh-resolvable); method_level=aim2abc method over-generation residual (abc/ model, NOT stale reference, refresh does not resolve)")
    if rt_missing:
        print(f"RETIRE RUNTIME missing_fields={len(rt_missing)} (old report or ref parse fail)")
    print("RETIRE CATEGORY " + " ".join(f"{key}={category_rows.get(key, 0)}" for key in CATEGORIES))
    print(f"RETIRE DETAIL classes {classes_ours}/{classes_ref} common={class_common} "
          f"reference_only={class_only_ref} method_tables_equal={method_tables_equal} "
          f"field_tables_equal={field_tables_equal}")
    print(f"RETIRE DETAIL bodies same={body_same} differing={body_differ} "
          f"only_ours={body_only_ours} only_reference={body_only_ref}")
    print(f"RETIRE DETAIL records common={records_common} scope_equal={scope_equal} "
          + " ".join(f"{key}={value}" for key, value in sections.items()))
    print(f"RETIRE DETAIL no_extra={len(clean)} extra_sets={dict(extra_partition)}")
    print(f"RETIRE EXEMPT {exemptions}")
    if hash_mismatch:
        sys.stderr.write(f"md5 cross-check failures: {hash_mismatch}\n")
        return 2
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-root", default=str(pathlib.Path(__file__).resolve().parents[2]))
    parser.add_argument("--fixtures", default=None,
                        help="fixtures directory (default: <repo-root>/fixtures)")
    parser.add_argument("--out", default=None,
                        help="run directory (default: <repo-root>/.scratch/es2abc-retire-verify/out)")
    parser.add_argument("--summary", default=None, help="write the summary JSON here")
    parser.add_argument("--bin", default=None,
                        help="product binary the gauge builds every fixture with "
                             "(default: $CARGO_TARGET_DIR/debug/hvolt, else <repo>/target/debug/hvolt)")
    parser.add_argument("--run", action="store_true", help="run the Rust entry first")
    args = parser.parse_args()
    repo = pathlib.Path(args.repo_root).resolve()
    if args.fixtures is None:
        args.fixtures = str(repo / "fixtures")
    if args.out is None:
        args.out = str(repo / ".scratch" / "es2abc-retire-verify" / "out")
    if args.summary is None:
        args.summary = str(pathlib.Path(args.out) / "summary.json")
    return reconcile(args)


if __name__ == "__main__":
    sys.exit(main())
