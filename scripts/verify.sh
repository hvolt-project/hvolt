#!/bin/bash
# One gate for the whole tree: format, lint, tests, then the oracle.
#
# The oracle compares hvolt's output against the reference implementation's, so it is the only
# evidence that matters; a project that merely builds proves nothing.
#
# Usage: scripts/verify.sh [--regen]   (--regen rebuilds every golden with hvigor)

set -uo pipefail

# 这台机器是多人共享的 32 核：编译与测试线程都压到 3，避免把 CPU 打满。
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-2}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# Scratch lives inside the repository, never under /tmp: /tmp sits on the container overlay and
# 308,871 leftover hvolt-* directories from these scripts took it to 99%. Set here so every child
# process (hvolt, cargo, mktemp) inherits it. HVOLT_TMP_ROOT overrides when a caller wants its own.
: "${HVOLT_TMP_ROOT:=$ROOT/.scratch/tmp}"
mkdir -p "$HVOLT_TMP_ROOT"
export TMPDIR="$HVOLT_TMP_ROOT"
# 仓库内的 `.cargo-home` 只有在解析得开时才用于离线构建；它可能只下载了部分
# crate（实测：`fluent-uri v0.4.1` 缺失时 clippy 报成一条编译错误）。用离线
# `cargo metadata` 判它能不能用，不能就用调用者自己的 `~/.cargo`。
if CARGO_HOME="$ROOT/.cargo-home" cargo metadata --offline --format-version 1 >/dev/null 2>&1; then
  export CARGO_HOME="$ROOT/.cargo-home"
else
  export CARGO_HOME="$HOME/.cargo"
fi
cd "$ROOT"

# The container ships its toolchain under `/opt/software/<name>/bin` (`software.env` names the
# same tools at `/srv/software`, the host-side mount). The oracle verdict is
# `compare-artifacts.py` (python3, D11-6c-2 / C5=A); the retired `compare.js` was the only stage
# that needed `node`.
if [ -d /opt/software ]; then
  for dir in /opt/software/*/bin; do
    [ -d "$dir" ] && PATH="$PATH:$dir"
  done
  export PATH
fi

fail=0
say() { printf '%-22s %s\n' "$1" "$2"; }

if cargo fmt --check >/dev/null 2>&1; then say "fmt" "ok"; else say "fmt" "FAIL"; fail=1; fi
lint="$(cargo clippy --offline --all-targets -- -D warnings 2>&1 | grep -cE '^error')"
if [ "$lint" = "0" ]; then say "clippy" "ok"; else say "clippy" "$lint errors"; fail=1; fi
# `cargo test` prints one summary per target; the last one is the doc-tests target, which
# usually runs nothing, so taking the last line reported "0 passed; 0 failed" while the unit
# tests had run. Sum every summary instead.
tests="$(cargo test --offline 2>&1 | grep -oE '[0-9]+ passed; [0-9]+ failed' \
  | awk '{passed += $1; failed += $3} END {printf "%d passed; %d failed", passed, failed}')"
case "$tests" in
  *"0 failed") say "tests" "$tests" ;;
  *) say "tests" "$tests"; fail=1 ;;
esac

# 下面 oracle 段与再下面的 artifacts 段都只是**执行** `target/debug/hvolt`，谁也没有重建它。
# 所以这个门禁判的是磁盘上碰巧存在的那个二进制——上一个 `cargo build` 留下的。实测
# 2026-11-27：`target/debug/hvolt` 的 mtime 从 16:29:02 跳到 16:38:50，而 tree 在 16:21→16:28
# 之间零写入；同一棵树的三次门禁报出 783 / 793 / 840 tests，互不相容，原因就是各读了一个
# 不同的二进制。以过期可执行文件为证据的门禁，判的不是当前树。
#
# `--offline` 与 test/clippy 段一致：网络不属于这道门禁。clippy 只产出元数据（不做 codegen），
# 所以这一编译不是零成本；但依赖已被 test/clippy 编过，只有本 crate 的二进制要重新 codegen，
# 比整棵树冷编小一个量级。实测这个证明：`src/build/stage/ets_checker.rs` 写于 16:50:53，
# 同一分钟 16:51:04 就出现了新的 `target/debug/hvolt`。
build_log="$(mktemp "${HVOLT_TMP_ROOT}/verify-build.XXXXXX")"
built=1
if cargo build --offline > "$build_log" 2>&1; then
  say "build" "ok"
else
  say "build" "FAIL"
  tail -20 "$build_log"
  fail=1
  built=0
fi
rm -f "$build_log"
# 编不出来的树没有 hvolt 侧可比：每个 fixture 都会变成 `ACTUAL FAIL`，artifacts 段会给每个
# fixture 记一条差异，读起来像比较器有缺陷。给一行说清楚发生了什么。
if [ "$built" = "0" ]; then
  say "oracle" "skipped (target/debug/hvolt does not build)"
  say "artifacts" "skipped (target/debug/hvolt does not build)"
  exit $fail
fi
# 二进制路径以本脚本下面的实际使用为准：`run-hvolt.sh` 用 `target/debug/hvolt`，所以这里是
# debug profile 的 `cargo build`（不带 `--release`）。

oracle_args=()
[ "${1:-}" = "--regen" ] && oracle_args+=(--regen)
# A per-run log: a fixed name is shared by every concurrent verify, so two runs overwrite each
# other and the counts come out as half a suite (seen once: 44 passed while all.sh was 86).
# The template must end in its Xs — `mktemp` only substitutes a *trailing* run of them (BSD and
# GNU agree). With a `.log` suffix it created the literal name instead, so a second concurrent
# run died on `File exists`, left `oracle_log` empty, and this script went on to print
# `oracle  passed,  failed` with both counts blank.
oracle_log="$(mktemp "${HVOLT_TMP_ROOT}/verify-oracle.XXXXXX")"
# `all.sh` puts each fixture's hvolt side in a per-run directory, so two oracles cannot read each
# other's `actual/` tree. This script owns that root because the artifact pass below looks at the
# same directories once the oracle has finished.
ORACLE_RUN_ROOT="$(mktemp -d "${HVOLT_TMP_ROOT}/verify-runs-XXXXXX")"
export ORACLE_RUN_ROOT
# `compare-artifacts.py` is what decides a fixture (abc level since D11-6c-2); it needs no
# `node`. Every fixture still produces either a `PASS`/`FAIL` line or one of the buckets below.
bash scripts/oracle/all.sh "${oracle_args[@]+${oracle_args[@]}}" > "$oracle_log" 2>&1
passed="$(grep -c '^PASS' "$oracle_log")"
failed="$(grep -c '^FAIL' "$oracle_log")"
# A fixture whose golden is missing is rebuilt by hvigor before it is compared. That step can
# only run where `hvigorw` exists; anywhere else it prints `GOLDEN FAIL` and the fixture is
# never judged — counting only `^FAIL` reported those as green (`139 GOLDEN FAIL` next to
# `0 failed`).
unbuilt="$(grep -c '^GOLDEN FAIL' "$oracle_log")"
# `ACTUAL FAIL` is a fixture whose hvolt side produced nothing to compare. It was never
# counted, so a build failure in the compiler under test looked like a clean run.
noactual="$(grep -c '^ACTUAL FAIL' "$oracle_log")"
say "oracle" "$passed passed, $failed failed, $unbuilt not compared, $noactual without actual"
if [ "$failed" != "0" ] || [ "$unbuilt" != "0" ] || [ "$noactual" != "0" ]; then
  grep -E '^(FAIL|GOLDEN FAIL|ACTUAL FAIL)' "$oracle_log" | head -8
  fail=1
fi
rm -f "$oracle_log"

# The artifact comparison is the same judgement the oracle verdict uses (abc level since
# D11-6c-2), run over every fixture that has a project rather than only the page-producing 171.
# It exits non-zero on any
# difference, which is what decides the count.
#
# One `python3` process per fixture dominated this stage, so the checks run concurrently and
# report one line each; the counts are then folded here.
artifact_one() {
  local dir="$1"
  if python3 "$ROOT/scripts/oracle/compare-artifacts.py" "$dir" >/dev/null 2>&1; then
    echo same
  else
    echo different
  fi
}
export ROOT
export -f artifact_one
artifact_dirs=()
# The directories the oracle actually wrote: each one is a view of a fixture (golden linked,
# actual belonging to that run), which is where `compare-artifacts.py` expects to look.
for dir in "$ORACLE_RUN_ROOT"/*/; do
  name="$(basename "$dir")"
  case "$name" in _*|project) continue ;; esac
  # A fixture that stops at the diagnostic never emits a tree, so `modules.abc` alone would
  # skip it: 258 of the 466 fixtures are `expect-build-failure` and carry only
  # `golden/diagnostics.txt`. Judging only the ones with artifacts left 55% of the fixtures
  # uncompared while the counts still read `0 not compared`.
  [ -f "$dir/golden/modules.abc" ] || [ -f "$dir/golden/diagnostics.txt" ] || continue
  artifact_dirs+=("$dir")
done
# 并发上限固定 3：这台机器是多人共享的 32 核，默认按 nproc 会把 CPU 打满
# （实测一分钟 load 冲到 14.95）。需要更多时显式给 VERIFY_JOBS。
artifact_jobs="${VERIFY_JOBS:-2}"
same=0
different=0
if [ "${#artifact_dirs[@]}" -gt 0 ]; then
  while IFS= read -r verdict; do
    case "$verdict" in
      same) same=$((same + 1)) ;;
      different) different=$((different + 1)) ;;
    esac
  done < <(printf '%s\n' "${artifact_dirs[@]}" | xargs -P "$artifact_jobs" -I{} bash -c 'artifact_one "$@"' _ {})
fi
say "artifacts" "$same same, $different differing"

rm -rf "${ORACLE_RUN_ROOT:?}"

exit $fail
