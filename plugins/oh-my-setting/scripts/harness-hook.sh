#!/usr/bin/env bash
set -euo pipefail

tool="${1:-}"
case "$tool" in skill-router|turn-guard|precompact-handoff|resume-hook|main-write-guard-hook|syntax-guard-hook|telemetry-hook) ;; *) exit 0 ;; esac
# Only the Codex plugin dispatches here; Codex SessionStart carries no turn_id.
export OMS_HOOK_AGENT="${OMS_HOOK_AGENT:-codex}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# The plugin root is where this script ships; an inherited CLAUDE_PLUGIN_ROOT
# names another plugin and must not redirect source-root discovery.
PLUGIN_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
SOURCE_ROOT=""
if [ -f "$PLUGIN_ROOT/.oh-my-setting-source-root" ]; then
  IFS= read -r SOURCE_ROOT < "$PLUGIN_ROOT/.oh-my-setting-source-root" || SOURCE_ROOT=""
fi

# Native-first before the payload is read: an OMS checkout owns the command
# (scripts/lib/platform.sh); hooks without a scripts/<tool>.sh launcher
# (main-write-guard-hook) route the same way. A harness child's
# skill-router/turn-guard stays a no-op. OMS_NATIVE_DISPATCHED cannot prove
# re-entry of this invocation, so the write guard is never skipped on it; the
# worker exemption is the Rust guard's.
case "${OMS_NATIVE_DISPATCHED:-}:$tool:${OMS_HARNESS_CHILD:-0}" in
  *:main-write-guard-hook:*) ;;
  1:*|*:skill-router:1|*:turn-guard:1) exit 0 ;;
esac

# A hook never builds a payload: Codex kills it at its timeout, which skips the
# guard, so an unstaged root (and PATH `oms`) must fall through at once.
export OMS_NATIVE_NO_AUTO_STAGE=1
# A routed call execs and never returns; a return is an unresolved route, so
# every candidate is tried before PATH `oms`. An unset HOME drops only its root.
for root in "$SOURCE_ROOT" "${OH_MY_SETTING_DIR:-}" "$PLUGIN_ROOT/../.." "${HOME:+$HOME/.oh-my-setting}"; do
  [ -n "$root" ] && [ -f "$root/scripts/lib/platform.sh" ] || continue
  # shellcheck source=scripts/lib/platform.sh
  . "$root/scripts/lib/platform.sh"
  oms_native_route hook "$root" harness-hook "$@" || true
done

# Native harness-hook always exits 0 (a refusal is a stdout decision), so a
# non-zero status here is a missing route.
if command -v oms >/dev/null 2>&1 && oms harness-hook "$@"; then
  exit 0
fi

# No guard was reached. Codex reads exit 2 as a refusal of every edit, so a
# worker or non-panel session is allowed; an active Main is refused instead of
# editing unchecked.
if [ "$tool" = main-write-guard-hook ] &&
   [ -n "${OMS_PANEL_MAIN_ATTEMPT:-}" ] &&
   [ "${OMS_PANEL_DISPATCH:-}" != 1 ] &&
   [ "${OMS_HARNESS_CHILD:-}" != 1 ] &&
   { [ -z "${OMS_HARNESS_DELEGATE_DEPTH:-}" ] || [ "${OMS_HARNESS_DELEGATE_DEPTH:-}" = 0 ]; }; then
  case "${OMS_MAIN_WRITE_GUARD:-}" in
    0|false|FALSE|no|NO|off|OFF) ;;
    *)
      printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"main write guard: the OMS native guard is unreachable (no staged payload under any OMS checkout and no working oms on PATH), so this Main apply_patch is refused rather than allowed unchecked. Run oms doctor --repair, assign the change with oms panel --dispatch ROLE --access write, or start the panel with OMS_MAIN_WRITE_GUARD=0."}}'
      ;;
  esac
fi
exit 0
