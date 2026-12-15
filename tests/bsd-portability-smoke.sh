#!/usr/bin/env bash
set -euo pipefail

# Tools whose behavior depends on the userland, exercised end to end.
#
# These lived as inline steps in a macOS CI job, which is gone. They cover
# the one class of breakage a Linux-only gate cannot see: sed, awk, date, sort,
# and stat differ between GNU and BSD, and every script below leans on them.
# The focused suite runs this on the host userland (GNU in Linux CI); only a
# run on a BSD/macOS host exercises the BSD difference.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
# shellcheck source=tests/lib/smoke-env.sh
. "$ROOT/tests/lib/smoke-env.sh"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/oms-bsd.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT HUP INT TERM
# Normalize away the "//" a trailing-slash TMPDIR leaves in the template.
TMP="$(cd "$TMP" && pwd -P)"

export GIT_CONFIG_GLOBAL=/dev/null
export GIT_CONFIG_SYSTEM=/dev/null
export GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=t
export GIT_AUTHOR_EMAIL=t@example.com
export GIT_COMMITTER_NAME=t
export GIT_COMMITTER_EMAIL=t@example.com

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

test_template_applies_and_passes_project_doctor() {
  local project="$TMP/template/project"

  "$ROOT/scripts/oms" project apply general "$project" >/dev/null ||
    fail "oms project apply should succeed"
  "$ROOT/scripts/oms" project doctor "$project" >/dev/null ||
    fail "oms project doctor should accept a freshly applied template"
}

test_job_digest_extracts_the_failure() {
  local dir="$TMP/digest"

  mkdir -p "$dir"
  printf 'step 1 loss: 0.5\nTraceback (most recent call last):\n  File "t.py", line 1\nRuntimeError: CUDA out of memory\n' \
    > "$dir/run.log"
  "$ROOT/scripts/oms" run digest "$dir/run.log" > "$dir/digest.md"
  grep -Fq 'CUDA out of memory' "$dir/digest.md" ||
    fail "oms run digest lost the error line"
  grep -Fq '## Last traceback' "$dir/digest.md" ||
    fail "oms run digest lost the traceback section"
}

test_run_ledger_lists_a_recorded_command() {
  local project="$TMP/ledger/project"

  mkdir -p "$project/docs"
  printf '{"ts":"2026-06-12T00:00:00Z","exit":0,"duration_s":1,"git_sha":"abc1234","dirty":0,"cmd":["echo","ok"]}\n' \
    > "$project/docs/EXPERIMENTS.jsonl"
  (cd "$project" && "$ROOT/scripts/oms" run ledger list 1) > "$project/list.txt"
  grep -Fq 'echo ok' "$project/list.txt" ||
    fail "oms run ledger did not render the recorded command"
}

test_run_tools_survive_a_bsd_userland() {
  local project="$TMP/run-tools/p"
  local id

  mkdir -p "$project"
  (
    cd "$project"
    git init -b main -q .
    echo base > f
    git add f
    git commit -qm init

    export OMS_RUNS_DIR="$project/.oms/runs"
    export OMS_RUN_INDEX="$project/.oms/runs/spine.jsonl"
    id="$("$ROOT/scripts/oms" run new)"
    unset OMS_RUN_ID
    capsule="$("$ROOT/scripts/oms" run capsule run --config f --output ckpt.pt --ledger "$project/log.jsonl" \
      --program-url https://www.gnu.org/software/bash/ --program-version "$BASH_VERSION" \
      -- "$BASH" -c 'cp f ckpt.pt && echo trained && date "+later %s" > .oms/runs/CURRENT')"
    grep -Fq "$id" "$project/log.jsonl" || fail "capsule companion followed CURRENT after capture"
    grep -Fq "$id" "$OMS_RUNS_DIR/$capsule/capsule.json" || fail "capsule lost the launch run"
    export OMS_RUN_ID="$id"
    "$ROOT/scripts/oms" run show "$id" | grep -F run-capsule > /dev/null ||
      { echo "FAIL: run spine lost the capsule step" >&2; exit 1; }
    "$ROOT/scripts/oms" run capsule whence ckpt.pt >/dev/null
    local graph marker
    graph="$("$ROOT/scripts/oms" run capsule show "$capsule" --ro-crate)"
    for marker in '"alternateName": "ckpt.pt"' '"alternateName": "f"' "$(git rev-parse HEAD)" \
        'https://www.gnu.org/software/bash/' "$BASH_VERSION" 'wfrun/process/0.6' 'CompletedActionStatus' '"name": "exit status"'; do
      [[ "$graph" == *"$marker"* ]] || fail "capsule RO-Crate missing $marker"
    done
    "$ROOT/scripts/oms" run capsule verify "$capsule" >/dev/null || fail "fresh capture failed verification"
    echo changed >> "$OMS_RUNS_DIR/$capsule/output.log"
    if "$ROOT/scripts/oms" run capsule verify "$capsule" >/dev/null; then
      fail "capsule missed changed log evidence"
    fi
    graph="$("$ROOT/scripts/oms" run capsule show "$capsule" --ro-crate)"
    [[ "$graph" != *CompletedActionStatus* && "$graph" != *wfrun/process* && "$graph" != *output.log* ]] ||
      fail "stale log projected as a complete run"
    capsule="$("$ROOT/scripts/oms" run capsule run --output missing --no-ledger -- true)"
    graph="$("$ROOT/scripts/oms" run capsule show "$capsule" --ro-crate)"
    [[ "$graph" != *CompletedActionStatus* && "$graph" != *wfrun/process* ]] ||
      fail "missing result projected as a complete run"

    printf 'a\nb\nc\n' > train.txt
    printf 'd\na\n' > val.txt
    OMS_MANIFEST_DIR="$project/.oms/manifests" "$ROOT/scripts/oms" run manifest \
      create --name ds --split train=train.txt --split val=val.txt >/dev/null
    if OMS_MANIFEST_DIR="$project/.oms/manifests" \
       "$ROOT/scripts/oms" run manifest leakage --name ds >/dev/null 2>&1; then
      echo "FAIL: overlapping splits must be reported as leakage" >&2
      exit 1
    fi

    OMS_EXPERIMENT_BOARD="$project/.oms/experiments.jsonl" \
      "$ROOT/scripts/oms" run board claim --id e --hypothesis h >/dev/null
    "$ROOT/scripts/oms" run validate --dir "$project/.oms" >/dev/null
  ) || fail "run-tools fixture failed"
}

test_template_applies_and_passes_project_doctor
test_job_digest_extracts_the_failure
test_run_ledger_lists_a_recorded_command
test_run_tools_survive_a_bsd_userland

echo "bsd-portability: ok"
