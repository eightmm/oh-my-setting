#!/usr/bin/env bash
set -euo pipefail

tool="${1:-}"
case "$tool" in skill-router|turn-guard|precompact-handoff|resume-hook|syntax-guard-hook|telemetry-hook) ;; *) exit 0 ;; esac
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

case "${OMS_NATIVE_DISPATCHED:-}:$tool:${OMS_HARNESS_CHILD:-0}" in
  1:*|*:skill-router:1|*:turn-guard:1) exit 0 ;;
esac

# Hooks fall through immediately when the installation has no staged payload.
export OMS_NATIVE_NO_AUTO_STAGE=1
# A routed call execs and never returns; a return is an unresolved route, so
# every candidate is tried before PATH `oms`. An unset HOME drops only its root.
for root in "$SOURCE_ROOT" "${OH_MY_SETTING_DIR:-}" "$PLUGIN_ROOT/../.." "${HOME:+$HOME/.oh-my-setting}"; do
  [ -n "$root" ] && [ -f "$root/scripts/lib/platform.sh" ] || continue
  # shellcheck source=scripts/lib/platform.sh
  . "$root/scripts/lib/platform.sh"
  oms_native_route hook "$root" harness-hook "$@" || true
done

if command -v oms >/dev/null 2>&1; then
  oms harness-hook "$@" || true
fi
exit 0
