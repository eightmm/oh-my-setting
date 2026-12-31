#!/usr/bin/env bash
# The whole gate. CI runs exactly this; it calls no model.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
# A hook exports these, and they would point test repositories at this one.
unset "${!GIT_@}"

# Use a short private /tmp backed by this checkout. Never run the gate in a copy.
if [[ ${1-} != --inside ]]; then
    exec python3 -I scripts/scratch.py --in-place bash scripts/check.sh --inside
fi
[[ ${TMPDIR-} == /tmp && /tmp -ef ${OMS_CHECK_TEMP:-/dev/null} && $OMS_CHECK_TEMP == "$PWD"/target/check-* ]] || exit 1
plain=$OMS_CHECK_TEMP/plain
unset OMS_CHECK_TEMP

want=v$(<.node-version) have=$(node --version || true)
if [ "$have" != "$want" ]; then
    echo "check: Node $want is required, found ${have:-none} ($(command -v node || true))" >&2
    exit 1
fi

bash -n scripts/*.sh tests/*.sh
python3 -I tests/scratch.py
python3 -I tests/soak.py
python3 -I tests/price.py
sh -n tests/fake/provider.sh
sh -n tests/fake/bwrap.sh
sh -n tests/fake/gh.sh
sh -n tests/fake/ssh.sh
sh -n tests/fake/slurm.sh
bash -n crates/oms-core/src/remote.sh
bash -n crates/oms-core/src/remote/hardware.sh
bash -n crates/oms-core/src/remote/preflight.sh
bash -n crates/oms-core/src/remote/reserve.sh
bash -n crates/oms-core/src/remote/submit.sh
sh -n tests/fake/npm.sh
sh -n tests/fake/systemd.sh
tests/compute.sh
cargo fmt --check
# The optional part first: what follows needs the plain build in target/debug.
cargo clippy -p oms-cli --features web --all-targets --locked -- -D warnings
cargo test -p oms-cli --features web --locked web
node --test tests/web.mjs tests/structure.mjs
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

# Another build can replace debug/oms during the Pi suite. Keep this gate's
# plain binary for both Pi and the install checks, in the gate's own scratch.
built=$CARGO_TARGET_DIR/debug/oms
mkdir -p "$plain/debug"
ln "$built" "$plain/debug/oms"
if "$plain/debug/oms" web --help >/dev/null 2>&1; then
    echo 'check: expected the plain CLI, but a web build replaced it' >&2
    exit 1
fi
if [[ ${OMS_TEST_BIN:-$built} == "$built" ]]; then export OMS_TEST_BIN=$plain/debug/oms; fi

cd extensions/pi
[ -d node_modules ] || npm ci --ignore-scripts --no-audit --no-fund
npm run --silent typecheck
npm test --silent
CARGO_TARGET_DIR=$plain ../../tests/install.sh
