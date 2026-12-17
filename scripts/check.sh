#!/usr/bin/env bash
# The whole gate. CI and the pre-push hook run exactly this; it calls no model.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
# A hook exports these, and they would point test repositories at this one.
unset "${!GIT_@}"

bash -n scripts/*.sh
sh -n tests/fake/provider.sh
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
