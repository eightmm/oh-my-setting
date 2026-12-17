#!/usr/bin/env bash
# Install, use, reinstall and uninstall in a private HOME next to a fake V1.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$PWD
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
unset "${!XDG_@}" "${!OMS_V2@}"
export HOME=$home PATH="$home/.local/bin:$root/extensions/pi/node_modules/.bin:$PATH"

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

scripts/install.sh --uninstall >/dev/null
[ ! -e "$home/.local/bin/oms-v2" ] && [ ! -e "$home/.local/share/oms-v2" ]
! pi list 2>/dev/null | grep -q oms-v2
[ -d "$home/.local/state/oms-v2/runs" ]
[ "$(cat "$home/.local/bin/oms" "$home/.local/share/oms/data")" = $'v1\nv1' ]
echo "install lifecycle ok"
