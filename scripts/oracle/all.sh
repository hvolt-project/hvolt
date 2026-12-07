#!/bin/bash
# Regenerate every fixture's golden (hvigor) and actual (hvolt), then compare them.
#
# The verdict is the artifact comparison (abc level; D11-6c-2 / C5=A). A fixture whose
# reference emitted no page has no `golden.ts` and is filed under `DIAG`, as before.
#
# Usage: scripts/oracle/all.sh [fixture ...]

set -uo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

# Scratch lives inside the repository, never under /tmp: /tmp sits on the container overlay and
# 308,871 leftover hvolt-* directories from these scripts took it to 99%. Set here so every child
# process (hvolt, cargo, mktemp) inherits it. HVOLT_TMP_ROOT overrides when a caller wants its own.
: "${HVOLT_TMP_ROOT:=$ROOT/.scratch/tmp}"
mkdir -p "$HVOLT_TMP_ROOT"
export TMPDIR="$HVOLT_TMP_ROOT"

# Where the hvolt side of each comparison lands. Two oracles can run at once (concurrent agents,
# or a `verify.sh` next to a hand-run `all.sh`), and they must not share a fixture's `actual/`
# tree: one would read the other's output, or a half-written file. Each run therefore gets its own
# directory, and the comparison addresses a *view* of the fixture built inside it — the golden
# side is linked in (shared and read-only), the actual side is this run's alone.
#
# `verify.sh` passes a root it owns because it reads the same directories afterwards for the
# artifact comparison; when nobody passes one, this script makes its own and removes it on exit.
RUN_ROOT="${ORACLE_RUN_ROOT:-}"
if [ -z "$RUN_ROOT" ]; then
  RUN_ROOT="$(mktemp -d "${HVOLT_TMP_ROOT}/oracle-runs-XXXXXX")"
fi
export RUN_ROOT

# A golden is the reference implementation's output for one fixture's input, so it only has to
# be regenerated when that input changes. Rebuilding it on every run made the quick loop pay for
# thirteen DevEco builds; `--regen` forces the slow path when the reference itself moved.
REGEN=0
ARGS=()
for arg in "$@"; do
  case "$arg" in
    --regen) REGEN=1 ;;
    *) ARGS+=("$arg") ;;
  esac
done
set -- ${ARGS[@]+"${ARGS[@]}"}

# `git checkout` writes a whole fixture at once and does not preserve mtimes, so the file
# written a fraction of a millisecond later looks "newer" than the golden sitting next to it.
# Measured: on a fresh checkout of `fixtures/accessor-pair`, `input.ets` is 0.0008 s newer than
# `golden/Index.ts`, which flipped 62 fixtures to `GOLDEN FAIL` without anything having changed.
# A real edit is seconds apart, so the comparison keeps a one-second tolerance.
newer_than() {
  [ "$1" -nt "$2" ] || return 1
  local a b
  a=$(stat -c %Y "$1" 2>/dev/null || stat -f %m "$1")
  b=$(stat -c %Y "$2" 2>/dev/null || stat -f %m "$2")
  [ $((a - b)) -gt 1 ]
}

needs_golden() {
  local fixture="$1"
  [ "$REGEN" -eq 1 ] && return 0
  # 没有 project 目录的 fixture 无法构建（fixtures/rpcid 只有参考侧产出的
  # rpcid.json/rpcid.sc，fixtures/v2-index 只有 native-hello/resources.index）。
  [ -d "$fixture/project" ] || return 1
  # A fixture that declares `expect-build-failure` emits no tree: its golden set is the
  # diagnostic text, so the presence of `golden/diagnostics.txt` is what says it was harvested
  # (`fixtures/type-call-arity` carries only that file and a manifest).
  if [ -f "$fixture/expect-build-failure" ]; then
    [ -f "$fixture/golden/diagnostics.txt" ] && return 1
    return 0
  fi
  [ -f "$fixture/golden/Index.ts" ] || return 0
  newer_than "$fixture/golden.ts" "$fixture/golden/Index.ts" && return 0
  newer_than "$fixture/input.ets" "$fixture/golden/Index.ts" && return 0
  # The manifest records which artifacts this harvest produced. A golden set generated before
  # the manifest existed is incomplete (it may be missing artifacts the reference does emit),
  # so it is rebuilt once.
  [ -f "$fixture/golden/manifest.txt" ] || return 0
  # A fixture that declares extra files declares *which* files are part of its golden: a
  # declaration newer than the golden means the set may have changed.
  if [ -f "$fixture/extra-files.json" ] && newer_than "$fixture/extra-files.json" "$fixture/golden/Index.ts"; then
    return 0
  fi
  return 1
}

FIXTURES=()
if [ "$#" -gt 0 ]; then FIXTURES=("$@"); fi
if [ "${#FIXTURES[@]}" -eq 0 ]; then
  # macOS ships bash 3.2, which has no `mapfile`.
  while IFS= read -r name; do FIXTURES+=("$name"); done < <(
    find "$ROOT/fixtures" -mindepth 1 -maxdepth 1 -type d ! -name '_*' \
      -exec basename {} \; | sort
  )
fi

fail=0
# Goldens stay serial: hvigor takes a per-user cache lock, so two `run-hvigor.sh` at once
# collide. Only the fixtures whose input actually moved reach here, so this loop is usually
# empty and costs nothing.
for name in "${FIXTURES[@]}"; do
  if needs_golden "$ROOT/fixtures/$name"; then
    "$ROOT/scripts/oracle/run-hvigor.sh" "$name" > /dev/null || { echo "GOLDEN FAIL $name"; fail=1; }
  fi
done

# The fixture walkers skip directory symlinks, so the self-referential links hvigor leaves
# beside a fixture it built (`project/project`, `golden/golden`) no longer recurse into the
# judged corpus: a run reads the same 1381 files whether the links are there or not, and no
# tracked asset has to be removed for the duration of a run. `run-hvigor.sh` still sweeps its
# own harvest (untracked links removed, tracked ones restored from HEAD) -- that is the only
# place a run can rewrite a tracked link.
cleanup() {
  [ -n "${RUN_ROOT:-}" ] && [ -z "${ORACLE_RUN_ROOT:-}" ] && rm -rf "${RUN_ROOT:?}"
  return 0
}
trap cleanup EXIT

# The comparison half is what actually dominated the wall time: one `hvolt` process and one
# `node` process per fixture, mostly process startup rather than work. Each fixture stages its
# own tree under its own directory, so they run concurrently.
check_one() {
  local name="$1"
  local fixture="$ROOT/fixtures/$name"
  if [ ! -d "$fixture/project" ]; then
    echo "SKIP $name (no project)"
    return 0
  fi
  local run="$RUN_ROOT/$name"
  mkdir -p "$run"
  # `compare-artifacts.py` addresses both sides by fixed names inside one directory, and the
  # `DIAG` bucket keys on the fixture's own `golden.ts`, so the run directory is a view of the
  # fixture: golden linked (shared, never written), actual belonging to this run.
  ln -sf "$fixture/golden" "$run/golden"
  ln -sf "$fixture/golden.ts" "$run/golden.ts"
  # `compare-artifacts.py` resolves the source names in `sourceMaps.map` under
  # `<dir>/project/src`, so the project comes along by link as well; `verify.sh` compares the
  # same view once the oracle has finished.
  ln -sf "$fixture/project" "$run/project"
  if [ -f "$fixture/extra-files.json" ]; then
    ln -sf "$fixture/extra-files.json" "$run/extra-files.json"
  fi
  # `compare-artifacts.py` decides "only the diagnostics are judged" from the fixture's own
  # `expect-build-failure` marker. It reads the directory it is handed, which is this run's
  # view, so the marker has to be in it: without the link every diagnostics-only fixture was
  # judged as if it owed a full artifact set, and 253 of them reported `module.json:presence`.
  if [ -f "$fixture/expect-build-failure" ]; then
    ln -sf "$fixture/expect-build-failure" "$run/expect-build-failure"
  fi
  HVOLT_RUN_DIR="$run" "$ROOT/scripts/oracle/run-hvolt.sh" "$name" > /dev/null || {
    echo "ACTUAL FAIL $name"
    return 1
  }
  # A fixture whose reference stopped at the diagnostic has no `golden.ts`: the reference never
  # emitted a page, so there is nothing for the artifact comparison to judge beyond the
  # diagnostics bucket it is filed in.
  if [ ! -f "$fixture/golden.ts" ]; then
    printf 'DIAG %s\n' "$fixture"
    return 0
  fi
  # D11-6c-2 / C5=A: the verdict is the **artifact comparison**, not the retired text-AST
  # comparison (`compare.js`). `compare-artifacts.py` is the judgement the whole oracle has been
  # reporting beside the AST verdict since 554/0: it compares `modules.abc` through
  # `ark_disasm` (ids and metadata normalised), the resource index byte for byte, the manifests
  # field by field, and `sourceMaps.map` by its claims -- i.e. it compares the product, which is
  # what the reference's `.ts` could only stand in for. `golden/` and `fixtures/` are unchanged:
  # this is a measuring-tool change, recorded in `D11-6C2-WRITE-STOP.md`.
  local report
  if report="$(python3 "$ROOT/scripts/oracle/compare-artifacts.py" "$run" 2>&1)" \
     && printf '%s\n' "$report" | grep -q '^SAME '; then
    printf 'PASS %s\n' "$fixture"
    return 0
  fi
  printf 'FAIL %s\n' "$fixture"
  printf '%s\n' "$report" | sed "s|$run|$fixture|g" >&2
  return 1
}
export ROOT
export -f check_one
# 同 verify.sh：默认 3 并发，避免把共享机器的 CPU 打满。
jobs="${ORACLE_JOBS:-2}"
printf '%s\n' "${FIXTURES[@]}" | xargs -P "$jobs" -I{} bash -c 'check_one "$@"' _ {} || fail=1
exit $fail
