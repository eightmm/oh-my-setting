#!/usr/bin/env bash
set -euo pipefail

# Pure-Rust install -> doctor -> tamper repair -> update -> uninstall E2E contract.
# Runs with interpreter lookup poisoned (`exit 99`) and zero network tool downloads.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
# shellcheck source=tests/lib/smoke-env.sh
. "$ROOT/tests/lib/smoke-env.sh"

PLAN_ONLY=0
case "${1:-}" in
  "") ;;
  --plan-only) PLAN_ONLY=1 ;;
  *) echo "usage: install-lifecycle-smoke.sh [--plan-only]" >&2; exit 2 ;;
esac

TMP="$(mktemp -d "${TMPDIR:-/tmp}/oms-install-lifecycle.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT HUP INT TERM
TMP="$(cd "$TMP" && pwd -P)"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

check_install_plan_without_staging() (
  plan_dir="$TMP/plan"
  checkout="$plan_dir/checkout"
  mkdir -p "$checkout/scripts/lib" "$checkout/crates/oms" "$plan_dir/bin" "$plan_dir/home"
  cp "$ROOT/install.sh" "$checkout/install.sh"
  cp "$ROOT/scripts/lib/platform.sh" "$checkout/scripts/lib/platform.sh"
  cp "$ROOT/Cargo.toml" "$ROOT/rust-toolchain.toml" "$checkout/"
  cp "$ROOT/crates/oms/Cargo.toml" "$checkout/crates/oms/Cargo.toml"
  oms_smoke_make_repo "$checkout"
  git -C "$checkout" add .
  git -C "$checkout" commit -qm fixture
  revision="$(git -C "$checkout" rev-parse HEAD)"
  ln -s "$BASH" "$plan_dir/bin/bash"
  for blocked in cargo rustup curl wget codex claude agy; do
    cat > "$plan_dir/bin/$blocked" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "${0##*/}" >> "$OMS_PLAN_FORBIDDEN_LOG"
exit 99
EOF
    chmod +x "$plan_dir/bin/$blocked"
  done
  run_plan() {
    env -i HOME="$plan_dir/home" PATH="$plan_dir/bin:/usr/bin:/bin" \
      GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 OH_MY_SETTING_DIR="$checkout" \
      OMS_LOCK_DIR="$plan_dir/locks" OMS_NATIVE_NO_AUTO_STAGE=0 \
      OMS_PLAN_FORBIDDEN_LOG="$plan_dir/forbidden.log" \
      bash "$checkout/install.sh" --plan "$@"
  }
  status=0
  out="$(run_plan 2>&1)" || status=$?
  [ "$status" -eq 2 ] || fail "cold install plan must require explicit payload preparation: $out"
  grep -Fq -- '--plan does not build or download' <<< "$out" || fail "cold plan omitted its preparation prerequisite"
  [ ! -s "$plan_dir/forbidden.log" ] || fail "cold plan invoked Cargo, a download, or a provider"
  [ ! -e "$checkout/target" ] || fail "cold plan created a native staging/build directory"
  [ ! -e "$plan_dir/locks" ] || fail "cold plan acquired a lifecycle lock"
  [ -z "$(find "$plan_dir/home" -mindepth 1 -print)" ] || fail "cold plan wrote user state"

  # A caller can still preview an already prepared, checksum-verified payload.
  mkdir -p "$plan_dir/built"
  cat > "$plan_dir/built/oms" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[ "${OMS_NATIVE_NO_AUTO_STAGE:-0}" = 1 ] || exit 98
[ "${4:-}" = -- ] && [ "${5:-}" = install ] && [ "${6:-}" = --plan ] && [ "${7:-}" = --plan ] || exit 98
[ "$1" = --oms-dispatch ] || exit 98
shift 7
printf 'fixture install plan%s\n' "${*:+ $*}"
EOF
  chmod +x "$plan_dir/built/oms"
  oms_smoke_stage_native "$checkout/target/oms-native/$revision" "$plan_dir/built"
  out="$(run_plan 2>&1)" || fail "verified warm install plan failed: $out"
  [ "$out" = 'fixture install plan' ] || fail "warm plan did not dispatch the verified payload: $out"
  for forwarded in '--mcp-tool-profile core' '--mcp-tool-profile full' '--mcp-tool-profile=full'; do
    # shellcheck disable=SC2086
    out="$(run_plan $forwarded 2>&1)" || fail "warm plan rejected $forwarded: $out"
    [ "$out" = "fixture install plan $forwarded" ] ||
      fail "warm plan did not forward $forwarded unchanged: $out"
  done
  for bad in '--mcp-tool-profile' '--mcp-tool-profile invalid' '--mcp-tool-profile=' \
    '--mcp-tool-profile core --mcp-tool-profile full'; do
    status=0
    # shellcheck disable=SC2086
    out="$(run_plan $bad 2>&1)" || status=$?
    [ "$status" -eq 2 ] || fail "install.sh must reject $bad with exit 2 (got $status): $out"
  done
  [ ! -s "$plan_dir/forbidden.log" ] || fail "warm plan invoked Cargo, a download, or a provider"
  [ ! -e "$checkout/target/lifecycle-build" ] || fail "warm plan rebuilt the payload"
  [ ! -e "$plan_dir/locks" ] || fail "warm plan acquired a lifecycle lock"
  [ -z "$(find "$plan_dir/home" -mindepth 1 -print)" ] || fail "warm plan wrote user state"
)

# The download URL alone pins only the bootstrap, not the checkout.
check_v1_quick_start_with_v2_default() (
  fixture="$TMP/v1-default"
  source="$fixture/source"
  remote="$fixture/remote.git"
  mkdir -p "$source/scripts/lib" "$fixture/home"
  oms_smoke_make_repo "$source"
  git -C "$source" config user.name oms-test
  git -C "$source" config user.email test@example.com
  cat > "$source/scripts/lib/platform.sh" <<'EOF'
oms_bash_enter() { :; }
oms_native_route() {
  [ "$1" = strict ] && [ "$3" = install ] && [ "$OH_MY_SETTING_REF" = main ] || return 99
  printf 'reached V1 installer fixture\n'
  exit 0
}
EOF
  git -C "$source" add .
  git -C "$source" commit -qm 'V1 fixture'
  v1="$(git -C "$source" rev-parse HEAD)"
  git -C "$source" checkout -qb v2
  git -C "$source" rm -q scripts/lib/platform.sh
  git -C "$source" commit -qm 'V2 fixture'
  git clone -q --bare "$source" "$remote"
  git -C "$remote" symbolic-ref HEAD refs/heads/v2

  args=(-s -- --ref main)
  installer_url=https://raw.githubusercontent.com/eightmm/oh-my-setting/main/install.sh
  for doc in README.md README.ko.md docs/INSTALL.md docs/INSTALL.ko.md docs/wiki/Home.md; do
    grep -Fxq "curl -fsSL $installer_url | bash ${args[*]}" "$ROOT/$doc" ||
      fail "$doc must explicitly pin V1"
  done

  run_bootstrap() {
    local dest="$1"
    shift
    env -i HOME="$fixture/home" PATH="$(dirname "$BASH"):/usr/bin:/bin" \
      GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_ALLOW_PROTOCOL=file \
      OMS_LOCK_DIR="$fixture/locks" OH_MY_SETTING_DIR="$dest" \
      OH_MY_SETTING_REPO_URL="$remote" OH_MY_SETTING_AUTO_UPDATE=0 \
      "$BASH" "$@" < "$ROOT/install.sh"
  }

  status=0
  out="$(run_bootstrap "$fixture/edge" -s 2>&1)" || status=$?
  [ "$status" -eq 2 ] && grep -Fq 'native installer unavailable' <<< "$out" ||
    fail "unpinned bootstrap did not exercise the default V2 checkout: $out"

  out="$(run_bootstrap "$fixture/pinned" "${args[@]}" 2>&1)" || fail "pinned bootstrap failed: $out"
  grep -Fxq 'reached V1 installer fixture' <<< "$out" || fail "V1 payload was not selected: $out"
  [ "$(git -C "$fixture/pinned" rev-parse HEAD)" = "$v1" ] || fail "installer checkout is not V1"
)

check_v1_quick_start_with_v2_default
check_install_plan_without_staging
if [ "$PLAN_ONLY" = 1 ]; then
  echo "install-lifecycle-smoke (--plan-only): ok"
  exit 0
fi

build_dir="$(oms_smoke_native_build_dir "$ROOT")" ||
  fail "pre-built native artifacts missing in $ROOT/target/{release,debug}"

for mode in symlink copy; do
  case_dir="$TMP/mode-$mode"
  mkdir -p "$case_dir/remote" "$case_dir/checkout" "$case_dir/home/.local/bin" "$case_dir/bin" "$case_dir/locks"
  ln -sf "$BASH" "$case_dir/bin/bash"
  for tool in node uv gh ntn codex; do
    cat > "$case_dir/bin/$tool" <<'EOF'
#!/usr/bin/env bash
case "${1:-}" in
  --version|-V) echo "v99.0.0" ;;
  *) if [ -t 0 ] && [ -t 1 ]; then echo "native fixture ${0##*/}"; fi ;;
esac
exit 0
EOF
    chmod +x "$case_dir/bin/$tool"
  done

  git -C "$case_dir/checkout" init -qb main
  git -C "$case_dir/checkout" config user.name oms-test
  git -C "$case_dir/checkout" config user.email test@example.com
  tar -C "$ROOT" --exclude=.git --exclude=target --exclude=.oms -cf - . | tar -C "$case_dir/checkout" -xf -
  git -C "$case_dir/checkout" add -A
  git -C "$case_dir/checkout" commit -qm "initial v2"
  rev1="$(git -C "$case_dir/checkout" rev-parse HEAD)"

  git -C "$case_dir/remote" init -q --bare
  git -C "$case_dir/remote" symbolic-ref HEAD refs/heads/main
  git -C "$case_dir/checkout" remote add origin "$case_dir/remote"
  git -C "$case_dir/checkout" push -q origin main

  # Stage native binaries directly for rev1 (avoid slow recompilation inside test).
  oms_smoke_stage_native "$case_dir/checkout/target/oms-native/$rev1" "$build_dir" ||
    fail "failed staging native binaries for $rev1 ($mode)"

  export HOME="$case_dir/home"
  export XDG_CONFIG_HOME="$HOME/.config"
  export XDG_DATA_HOME="$HOME/.local/share"
  export XDG_STATE_HOME="$HOME/.local/state"
  export XDG_CACHE_HOME="$HOME/.cache"
  export OMS_LOCK_DIR="$case_dir/locks"
  export OMS_INSTALL_LIFECYCLE_LOCK="$case_dir/locks/install-lifecycle.lock.d"
  export OMS_NATIVE_NO_AUTO_STAGE=1
  export OH_MY_SETTING_DIR="$case_dir/checkout"
  export OH_MY_SETTING_LINK_MODE="$mode"
  unset OH_MY_SETTING_REF OMS_INSTALL_RECEIPT
  export OH_MY_SETTING_CLAUDE_HOOKS=0
  export OH_MY_SETTING_CODEX_PLUGIN=0
  export OH_MY_SETTING_AGY_PLUGIN=0
  export OH_MY_SETTING_MCP=0
  export OH_MY_SETTING_AUTO_UPDATE=0
  export OH_MY_SETTING_GENERATE_MACHINE=0
  export OH_MY_SETTING_GENERATE_SLURM=0
  export OH_MY_SETTING_CONNECT_SERVICES=0
  export OH_MY_SETTING_PRIMARY_PROVIDER=codex
  export PATH="$OMS_SMOKE_POISON_BIN:$case_dir/bin:$HOME/.local/bin:/usr/bin:/bin"

  out="$("$case_dir/checkout/install.sh" --no-auto-update 2>&1)" ||
    fail "install ($mode) failed: $out"
  [ -x "$HOME/.local/bin/oms" ] || fail "$HOME/.local/bin/oms missing ($mode)"
  if [ "$mode" = copy ]; then
    [ ! -L "$HOME/.local/bin/oms" ] || fail "copy mode created a symlinked oms"
  else
    [ -L "$HOME/.local/bin/oms" ] || fail "symlink mode did not symlink oms"
  fi
  receipt="$XDG_CONFIG_HOME/oh-my-setting/install.json"
  jq -e --arg rev "$rev1" --arg mode "$mode" \
    '.schema == 2 and .commit == $rev and .link_mode == $mode and .ref == "edge"' "$receipt" >/dev/null ||
    fail "first install should record edge ($mode): $(cat "$receipt")"

  if [ "$mode" = copy ]; then
    git -C "$case_dir/checkout" commit --allow-empty -qm "advance default branch"
    git -C "$case_dir/checkout" push -q origin main
    out="$(OH_MY_SETTING_REF=edge "$case_dir/checkout/install.sh" --ref "$rev1" --no-auto-update 2>&1)" ||
      fail "explicit ref pin failed: $out"
    jq -e --arg rev "$rev1" '.commit == $rev and .ref == $rev' "$receipt" >/dev/null ||
      fail "--ref did not override the environment"
    out="$("$case_dir/checkout/install.sh" --plan 2>&1)" ||
      fail "pinned install plan failed: $out"
    jq -e --arg rev "$rev1" '.install.ref == $rev' <<< "$out" >/dev/null ||
      fail "install plan changed the saved pin: $out"
    out="$("$case_dir/checkout/install.sh" --no-auto-update 2>&1)" ||
      fail "reinstall of the saved pin failed: $out"
    [ "$(git -C "$case_dir/checkout" rev-parse HEAD)" = "$rev1" ] ||
      fail "reinstall moved off the pinned checkout"
    jq -e --arg rev "$rev1" '.commit == $rev and .ref == $rev' "$receipt" >/dev/null ||
      fail "reinstall changed the saved pin"
    out="$(OH_MY_SETTING_REF=main "$case_dir/checkout/install.sh" --plan 2>&1)" ||
      fail "explicit environment install plan failed: $out"
    jq -e '.install.ref == "main"' <<< "$out" >/dev/null ||
      fail "install plan did not honor explicit OH_MY_SETTING_REF: $out"
    out="$("$case_dir/checkout/install.sh" --plan --mcp-tool-profile full 2>&1)" ||
      fail "install plan with --mcp-tool-profile failed: $out"
    jq -e '.mcp_tool_profile == "full"' <<< "$out" >/dev/null ||
      fail "install plan did not forward --mcp-tool-profile: $out"
  fi

  (
    cd "$case_dir/checkout"
    "$HOME/.local/bin/oms" list >/dev/null || fail "installed oms list failed ($mode)"
    out="$("$HOME/.local/bin/oms" </dev/null)" || fail "installed noninteractive oms failed ($mode)"
    [[ "$out" = 'Usage: oms '* ]] || fail "missing noninteractive help ($mode)"
    if [[ "$(uname -s)" = Linux ]] && command -v script >/dev/null && command -v timeout >/dev/null; then
      git init -qb main "$case_dir/native-project"
      out="$(cd "$case_dir/native-project" &&
        OMS_PANEL_MAIN=codex SHELL=/bin/sh timeout 15 script -qec oms /dev/null </dev/null)" ||
        fail "installed TTY launch failed ($mode): $out"
      [[ "${out//$'\r'/}" = "native fixture codex" ]] || fail "expected one native session ($mode): $out"
    fi
    out="$("$HOME/.local/bin/oms" state dashboard --help)" ||
      fail "installed grouped dashboard command failed ($mode)"
    grep -Fq 'oms state dashboard' <<< "$out" || fail "dashboard help retained an old invocation ($mode)"
    code=0
    out="$("$HOME/.local/bin/oms" dashboard --help 2>&1)" || code=$?
    [[ "$code" = 2 && "$out" = *'oms state dashboard'* ]] ||
      fail "retired dashboard spelling needs a migration diagnostic and no dispatch ($mode)"
    "$HOME/.local/bin/oms" doctor --no-model-doctor >/dev/null ||
      fail "installed oms doctor failed ($mode)"

    # Corrupt staged executable -> strict command fails; doctor --repair quarantines & recovers.
    printf 'corrupt\n' > "$case_dir/checkout/target/oms-native/$rev1/oms"
    chmod +x "$case_dir/checkout/target/oms-native/$rev1/oms"
    corrupt_rc=0
    "$HOME/.local/bin/oms" list >/dev/null 2>&1 || corrupt_rc=$?
    [ "$corrupt_rc" -eq 2 ] || fail "corrupted oms list did not fail with exit 2 (got $corrupt_rc)"
    for launcher in run doctor uninstall; do
      corrupt_rc=0
      "$HOME/.local/bin/oms" "$launcher" --help >/dev/null 2>&1 || corrupt_rc=$?
      [ "$corrupt_rc" -eq 2 ] || fail "installed oms $launcher accepted a corrupt payload ($mode, got $corrupt_rc)"
    done

    # Put a fast cargo shim on PATH only during repair so cargo builds instantly by copying build_dir.
    cat > "$case_dir/bin/cargo" <<EOF
#!/usr/bin/env bash
set -euo pipefail
[ "\$PWD" = "$case_dir/checkout" ] || exit 81
[ "\${1:-}" = build ] || exit 82
[ -f rust-toolchain.toml ] || exit 83
[ "\${CARGO_NET_OFFLINE:-}" = true ] || exit 84
[ "\${RUSTUP_TOOLCHAIN+x}" != x ] || exit 87
locked=0
for arg in "\$@"; do
  case "\$arg" in
    --offline|+*) exit 85 ;;
    --locked) locked=1 ;;
  esac
done
[ "\$locked" = 1 ] || exit 86
mkdir -p "$case_dir/checkout/target/lifecycle-build/release"
cp -f "$build_dir"/oms* "$case_dir/checkout/target/lifecycle-build/release/"
EOF
    chmod +x "$case_dir/bin/cargo"
    export RUSTUP_TOOLCHAIN=caller-toolchain
    CARGO_NET_OFFLINE=true OMS_NATIVE_NO_AUTO_STAGE=0 "$HOME/.local/bin/oms" doctor --repair --no-model-doctor >/dev/null ||
      fail "doctor --repair failed ($mode)"
    [ "$RUSTUP_TOOLCHAIN" = caller-toolchain ] || fail "repair changed the caller's toolchain ($mode)"
    "$HOME/.local/bin/oms" list >/dev/null || fail "oms list failed after repair ($mode)"
    broken_found=0
    for broken_dir in "$case_dir/checkout/target/oms-native/.broken-$rev1"-*; do
      [ -d "$broken_dir" ] && broken_found=1 && break
    done
    [ "$broken_found" -eq 1 ] ||
      fail "broken native cache entry was not quarantined ($mode)"
    rm -f "$case_dir/bin/cargo"

    "$HOME/.local/bin/oms" update --check >/dev/null || fail "oms update --check failed ($mode)"
    if [ "$mode" = copy ]; then
      # A previous symlink installation can leave a dangling link after checkout.
      # A same-name skill in another host can be entirely user-owned.
      retired=oms-panel-orchestrator
      stale="$HOME/.codex/skills/$retired"
      local_skill="$HOME/.claude/skills/$retired"
      ln -s "$case_dir/checkout/custom-skills/$retired" "$stale"
      mkdir "$local_skill"
      printf 'user-owned skill\n' > "$local_skill/SKILL.md"
      notify_config="$HOME/.codex/config.toml"
      mkdir -p "${notify_config%/*}"
      jq -Rr --arg checkout "$case_dir/checkout" \
        'split("{{checkout}}") | join($checkout | @json | .[1:-1])' \
        "$ROOT/tests/codex-legacy-notify.toml.fixture" > "$notify_config"
      rev2="$(git -C "$case_dir/remote" rev-parse main)"
      oms_smoke_stage_native "$case_dir/checkout/target/oms-native/$rev2" "$build_dir" ||
        fail "failed staging notifier migration payload ($mode)"
      OH_MY_SETTING_CODEX_PLUGIN=auto "$HOME/.local/bin/oms" update --ref main --no-tools ||
        fail "update with legacy Codex notifier failed ($mode)"
      jq -e --arg rev "$rev2" '.commit == $rev' "$receipt" >/dev/null ||
        fail "notifier migration did not reach the incoming revision ($mode)"
      [[ ! -L "$stale" && ! -e "$stale" ]] ||
        fail "update retained the previous orchestration skill ($mode)"
      grep -Fxq 'user-owned skill' "$local_skill/SKILL.md" ||
        fail "update touched a user-owned skill ($mode)"
      out="$("$HOME/.local/bin/oms" run ledger --help)" ||
        fail "updated grouped ledger command failed ($mode)"
      grep -Fq 'oms run ledger' <<< "$out" || fail "ledger help retained an old invocation ($mode)"
      native_notify="$(jq -cn --arg launcher "$HOME/.local/bin/oms" '[$launcher,"codex-turn-notify"]')"
      grep -Fqx "notify = $native_notify" "$notify_config" ||
        fail "update did not migrate the owned legacy Codex notifier ($mode)"
      cp "$notify_config" "$case_dir/migrated-codex.toml"
      OH_MY_SETTING_CODEX_PLUGIN=auto "$HOME/.local/bin/oms" update --rollback --no-tools ||
        fail "rollback after notifier migration failed ($mode)"
      jq -e --arg rev "$rev1" '.commit == $rev' "$receipt" >/dev/null ||
        fail "notifier rollback did not restore the previous revision ($mode)"
      [[ ! -L "$stale" && ! -e "$stale" ]] ||
        fail "rollback reactivated the old orchestration skill ($mode)"
      cmp -s "$case_dir/migrated-codex.toml" "$notify_config" ||
        fail "rollback changed the migrated Codex settings ($mode)"
      OMS_TERMINAL_NOTIFY=0 "$HOME/.local/bin/oms" codex-turn-notify '{}' ||
        fail "previous native revision cannot serve the stable notifier invocation ($mode)"
    fi
    "$HOME/.local/bin/oms" uninstall --yes >/dev/null || fail "oms uninstall failed ($mode)"
    if [ "$mode" = copy ]; then
      printf '%s\n' '[tui]' 'status_line = ["model", "git-branch"]' | cmp -s - "$notify_config" ||
        fail "uninstall changed user settings or kept the managed notifier ($mode)"
    fi
    [ ! -e "$HOME/.local/bin/oms" ] || fail "uninstall left ~/.local/bin/oms behind ($mode)"
  )
done

echo "install-lifecycle-smoke: ok"
