#!/bin/bash
# Build one fixture with hvolt and harvest the artifacts it produces.
#
# The same hvolt project the oracle layout was generated from is built here, so both sides
# describe one project; only the produced artifacts are compared.
#
# Usage: scripts/oracle/run-hvolt.sh <fixture-name>

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
NAME="${1:?usage: run-hvolt.sh <fixture-name>}"
FIXTURE="$ROOT/fixtures/$NAME"
PROJECT="$FIXTURE/project"
[ -d "$PROJECT" ] || { echo "no project for $NAME; run new-fixture.sh" >&2; exit 2; }
HVOLT="$ROOT/target/debug/hvolt"

# Where this run's outputs land. Running this script by hand still writes beside the fixture, as
# it always has. `all.sh` points this at a per-run directory instead, so that two oracles
# building the same fixture at the same time can never write, or read, one `actual.ts` between
# them: every comparison reads exactly what its own run produced.
RUN_DIR="${HVOLT_RUN_DIR:-$FIXTURE}"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/hvolt-$NAME-XXXXXX")"
rsync -a "$PROJECT/" "$WORK/project/"
# `build/` is this build's output directory, not an input. A fixture that carries one from an
# earlier run also carries `build/hvolt-out/res/ids_map/id_defined.json`, and that preset pins
# every resource id to the old allocation: `fixtures/resource-audit` then compiles `$r(…)` to
# 0x01000003 while restool numbers it 0x01000006.
rm -rf "$WORK/project/build"
# hvolt stages its emitted `.ts` tree under `std::env::temp_dir()` as `hvolt-ets-<pid>`. Point
# TMPDIR at this run's own directory: the pid is not unique across concurrent builds, and
# picking a staging tree out of the shared temp dir by name order reads another fixture's
# sources (measured 2026-11-06: component-v2 was built from lazy-forms' tree).
mkdir -p "$WORK/tmp"
cd "$WORK/project"
# Only artifacts this run writes count as its output: the project directory carries whatever
# `build/` the fixture was committed with, and a build that fails before packaging must not be
# reported as having produced it (`fixtures/import-unresolved-rollup`: the reference writes no
# package, and its golden lists only `diagnostics.txt`).
BUILD_STAMP="$WORK/build-stamp"
: > "$BUILD_STAMP"
# hvolt's exit code *is* the verdict this side contributes: the comparison asks whether this
# build should have failed, and the only thing that knows is the build itself. Recorded from the
# exit status rather than from the log, so it cannot be re-derived differently later (a signal
# or a panic still counts as a build that failed, `128+n` included).
HVOLT_VERDICT=ok
TMPDIR="$WORK/tmp" HVOLT_KEEP_TS=1 "$HVOLT" build > "$WORK/hvolt.log" 2>&1 || HVOLT_VERDICT=fail
if [ "$HVOLT_VERDICT" = "fail" ]; then
  # A fixture that declares `expect-build-failure` is expected to stop here; the diagnostics it
  # printed are the artifact under test, so the run continues to the harvest below.
  if [ -f "$FIXTURE/expect-build-failure" ]; then
    echo "hvolt failed for $NAME — expected (expect-build-failure)" >&2
  else
    echo "hvolt failed for $NAME; log: $WORK/hvolt.log" >&2
    tail -20 "$WORK/hvolt.log" >&2
    exit 1
  fi
fi

mkdir -p "$RUN_DIR/actual"
# Every run records which artifacts it produced. The comparison only looks at the files in this
# list, so a file left behind by an earlier build cannot be compared as if it were current —
# and nothing has to be deleted to achieve that.
MANIFEST="$RUN_DIR/actual/manifest.txt"
: > "$MANIFEST"
stage() {
  [ -f "$1" ] || return 0
  # A file older than this build was left by a previous one and is not this run's output.
  [ "$1" -nt "$BUILD_STAMP" ] || return 0
  cp "$1" "$RUN_DIR/actual/$2"
  echo "$2" >> "$MANIFEST"
}
OUT="$WORK/project/build/hvolt-out"
for artifact in module.json pack.info pkgContextInfo.json resources.index; do
  stage "$OUT/$artifact" "$artifact"
done
# The entry package owns `hvolt-out/ets/modules.abc`. A multi-package project also writes
# one abc per member under `hvolt-out/<member>/ets/`, and `find | head -1` picked a
# member package instead of the entry one (measured on `fixtures/three-package-shared`:
# 1712 bytes of shared2 against the entry package's 8580).
ABC="$OUT/ets/modules.abc"
[ -f "$ABC" ] || ABC="$(find "$WORK/project/build" -name 'modules.abc' | head -1)"
[ -n "$ABC" ] && stage "$ABC" modules.abc
# The intent manifest lives in the module's profile resources, not at the output root.
PROFILE_JSON="$(find "$OUT" -path "*base/profile/insight_intent.json" -type f 2>/dev/null | head -1)"
[ -n "$PROFILE_JSON" ] && stage "$PROFILE_JSON" insight_intent.json
# A source map is a build artifact, not part of `modules.abc`: stage it when hvolt emits one so
# the comparison has something to judge. An absent map is recorded as absent — `stage` only
# writes the manifest entry for a file that exists.
#
# 一个多包工程**每个包各写一份** map，而且每份写两处（`write_source_maps`：紧挨该包的
# `modules.abc`，以及该包的 `outputs/default/mapping/`）。这里原来用
# `find … -name sourceMaps.map | head -1` 取，`head -1` 就是 readdir 顺序，于是同一棵树在
# 不同文件系统上判不同结果——实测 `fixtures/three-package-shared`，同树同二进制：ext4（$HOME）
# 先返回 `shared/ets/sourceMaps.map`，overlayfs（/tmp）先返回 entry 包的
# `outputs/default/mapping/sourceMaps.map`。当日读数在 `546/5`、`549/3`、`550/1`、`550/2`、
# `551/0`、`552/0` 之间跳，就是这么来的。
#
# golden 只可能是 entry 包的那份：`run-hvigor.sh` 取的正是第一个模块的
# `build/default/outputs/default/mapping/sourceMaps.map`。所以这里**按路径**取 entry 包
# （`hvolt-out` 根就是首个产包模块的输出目录，它同时拥有 `hvolt-out/ets/modules.abc`），
# 绝不按枚举顺序；取到后还按包名对账，选错包就报错退 3，而不是让比较器把它读成 `differing`。
SOURCE_MAP=""
for candidate in \
  "$OUT/outputs/default/mapping/sourceMaps.map" \
  "$OUT/ets/sourceMaps.map"; do
  if [ -f "$candidate" ] && [ "$candidate" -nt "$BUILD_STAMP" ]; then
    SOURCE_MAP="$candidate"
    break
  fi
done
# entry 模块的名字在输出根的 module manifest 里（entry 包就是输出根本身）。
ENTRY_MODULE="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["module"]["name"])' \
  "$OUT/module.json" 2>/dev/null || true)"
if [ -n "$SOURCE_MAP" ] && [ -n "$ENTRY_MODULE" ]; then
  map_packages="$(python3 -c '
import json, sys
document = json.load(open(sys.argv[1]))
print(",".join(sorted({
    entry.get("entry-package-info", "").split("|")[0]
    for entry in document.values()
    if isinstance(entry, dict)
})))' "$SOURCE_MAP" 2>/dev/null || true)"
  if [ -n "$map_packages" ] && [ "$map_packages" != "$ENTRY_MODULE" ]; then
    echo "sourceMaps.map: $SOURCE_MAP describes package(s) '$map_packages', not the entry module '$ENTRY_MODULE'" >&2
    exit 3
  fi
fi
# entry 包下没有、别的包下有：这是**选择**失败，不是产物缺失。说清楚，而不是什么都不 stage
# （那会被比较器读成"hvolt 没产出 map"）。
if [ -z "$SOURCE_MAP" ]; then
  stray="$(find "$WORK/project/build" -name 'sourceMaps.map' -newer "$BUILD_STAMP" -type f 2>/dev/null | sort | tr '\n' ' ')"
  if [ -n "$stray" ]; then
    echo "no sourceMaps.map for the entry package (${OUT#"$WORK"/}); written elsewhere: $stray" >&2
    exit 3
  fi
fi
[ -n "$SOURCE_MAP" ] && stage "$SOURCE_MAP" sourceMaps.map
# The same canonical form the golden side uses. An empty file is a claim ("no diagnostics"), not
# an absence, so it is always written and always listed.
python3 "$ROOT/scripts/oracle/diagnostics.py" "$WORK/hvolt.log" > "$RUN_DIR/actual/diagnostics.txt"
echo "diagnostics.txt" >> "$MANIFEST"
# The verdict, as a manifest artifact like `diagnostics.txt`: always written, always listed, so a
# missing one means this run never reached a verdict — not that it passed.
printf '%s\n' "$HVOLT_VERDICT" > "$RUN_DIR/actual/verdict.txt"
echo "verdict.txt" >> "$MANIFEST"
STAGED="$(find "$WORK/tmp" -maxdepth 1 -name 'hvolt-ets-*' -type d 2>/dev/null | sort | head -1)"
if [ -n "$STAGED" ]; then
  TS="$(find "$STAGED" -name 'Index.ts' -path '*pages*' | sort | head -1)"
  if [ -n "$TS" ]; then
    stage "$TS" Index.ts
    # The AST comparison reads this one beside `actual/`, not inside it.
    cp "$TS" "$RUN_DIR/actual.ts"
  fi
  # The files beyond the page the fixture declares (`extra-files.json`), harvested the same
  # way the golden side harvests them so the two trees line up by relative path.
  while IFS= read -r rel; do
    [ -n "$rel" ] || continue
    extra="$(find "$STAGED" -path "*/$rel" -type f 2>/dev/null | head -1)"
    if [ -n "$extra" ]; then
      mkdir -p "$RUN_DIR/actual/$(dirname "$rel")"
      cp "$extra" "$RUN_DIR/actual/$rel"
    fi
  done < <(bash "$ROOT/scripts/oracle/extra-files.sh" "$FIXTURE")
fi
echo "actual: $(ls "$RUN_DIR/actual" | tr '\n' ' ')"
