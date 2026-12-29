#!/usr/bin/env bash
# The whole gate. CI and the pre-push hook run exactly this; it calls no model.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
# A hook exports these, and they would point test repositories at this one.
unset "${!GIT_@}"

want=v$(<.node-version) have=$(node --version || true)
if [ "$have" != "$want" ]; then
    echo "check: Node $want is required, found ${have:-none} ($(command -v node || true))" >&2
    exit 1
fi

bash -n scripts/*.sh tests/*.sh
python3 -I tests/scratch.py
python3 -I tests/soak.py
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
node --test tests/web.mjs
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

cd extensions/pi
[ -d node_modules ] || npm ci --ignore-scripts --no-audit --no-fund
npm run --silent typecheck
npm test --silent
../../tests/install.sh
