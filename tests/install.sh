#!/usr/bin/env bash
# Install, use, reinstall and uninstall in a private HOME next to a fake V1.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$PWD
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
# `set -e` ignores a failing `!` and the left side of `&&`.
refute() { if "$@"; then echo "unexpected success: $*" >&2; exit 1; fi; }
unset "${!XDG_@}" "${!OMS_V2@}"
# Never the tmux sessions of whoever runs this.
export TMUX_TMPDIR=$home HOME=$home PATH="$home/.local/bin:$root/extensions/pi/node_modules/.bin:$PATH"

mkdir -p "$home/.local/bin" "$home/.local/share/oms"
echo v1 | tee "$home/.local/bin/oms" >"$home/.local/share/oms/data"
for _ in 1 2; do
    scripts/install.sh --pi --binary "${CARGO_TARGET_DIR:-$root/target}/debug/oms-v2" >/dev/null
done
oms-v2 --version | grep -q '^oms-v2 2\.'
oms-v2 agents
# The installed copy has no node_modules: Pi itself must supply the imports.
commands=$(echo '{"id":"1","type":"get_commands"}' | (cat; sleep 4) | pi --mode rpc --no-session --offline)
grep -q '"name":"oms"' <<<"$commands"
# A bare oms-v2 opens Pi, on a terminal only.
mkdir "$home/stub"
printf '#!/bin/sh\necho "opened $*"\n' >"$home/stub/pi"
chmod +x "$home/stub/pi"
mkdir -p "$home/.config/oms-v2"
echo 'tmux = false' >"$home/.config/oms-v2/config.toml"
PATH=$home/stub:$PATH script -qec oms-v2 /dev/null </dev/null | grep -q "opened -e $home/.local/share/oms-v2/pi"
refute env PATH="$home/stub:$PATH" oms-v2 </dev/null >/dev/null 2>&1

scripts/install.sh --uninstall >/dev/null
refute test -e "$home/.local/bin/oms-v2"
refute test -e "$home/.local/share/oms-v2"
refute grep -rq oms-v2 "$home/.pi/agent/settings.json"
[ -d "$home/.local/state/oms-v2/runs" ]
[ "$(cat "$home/.local/bin/oms" "$home/.local/share/oms/data")" = $'v1\nv1' ]
echo "install lifecycle ok"
