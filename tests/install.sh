#!/usr/bin/env bash
# Install, use, reinstall and uninstall in a private HOME beside a command of another.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$PWD
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
# `set -e` ignores a failing `!` and the left side of `&&`.
refute() { if "$@"; then echo "unexpected success: $*" >&2; exit 1; fi; }
unset "${!XDG_@}" "${!OMS_@}" "${!PI_@}" CODEX_HOME CLAUDE_CONFIG_DIR
# Never the tmux sessions of whoever runs this.
export TMUX_TMPDIR=$home HOME=$home PATH="$home/.local/bin:$root/extensions/pi/node_modules/.bin:$PATH"

mkdir -p "$home/.local/bin" "$home/.local/share/oms"
echo other | tee "$home/.local/bin/oms" >"$home/.local/share/oms/data"
binary=${CARGO_TARGET_DIR:-$root/target}/debug/oms
refute scripts/install.sh --binary "$binary" >/dev/null 2>&1
refute scripts/install.sh --uninstall >/dev/null 2>&1
[ "$(cat "$home/.local/bin/oms")" = other ]
rm "$home/.local/bin/oms"
out=$(PATH=/usr/bin:/bin scripts/install.sh --pi --binary "$binary" 2>&1) && exit 1
grep -q -- '--pi needs pi on PATH' <<<"$out"
refute test -e "$home/.local/bin/oms"
out=$(scripts/install.sh --dry-run --pi --binary "$binary")
grep -Fq "Create $home/.local/bin/oms" <<<"$out"
refute test -e "$home/.local/bin/oms"
refute test -e "$home/.pi/agent/settings.json"
for _ in 1 2; do
    scripts/install.sh --pi --binary "$binary" >/dev/null
done
oms --version | grep -q '^oms 2\.'
[ "$(ls "$home/.local/bin")" = oms ]
# Both halves say which commit they came from.
revision=$(git rev-parse --short=12 HEAD) # and "+dirty" with uncommitted changes
grep -qxE "$revision(\+dirty)?" "$home/.local/share/oms/pi/revision"
oms --version | grep -qE "\($revision(\+dirty)?\)$"
oms agents
# The installed copy has no node_modules: Pi itself must supply the imports.
commands=$(echo '{"id":"1","type":"get_commands"}' | (cat; sleep 4) | pi --mode rpc --no-session --offline)
grep -q '"name":"oms"' <<<"$commands"
# A bare oms opens Pi, on a terminal only.
mkdir "$home/stub"
printf '#!/bin/sh\necho "opened $*" | tee -a "%s"\n' "$home/calls" >"$home/stub/pi"
chmod +x "$home/stub/pi"
mkdir -p "$home/.config/oms"
echo 'tmux = false' >"$home/.config/oms/config.toml"
PATH=$home/stub:$PATH script -qec oms /dev/null </dev/null | grep -q "opened -e $home/.local/share/oms/pi"
refute env PATH="$home/stub:$PATH" oms </dev/null >/dev/null 2>&1

# A failed upgrade restores the old extension and command.
mkdir "$home/refuse"
printf '#!/bin/sh\nexit 6\n' >"$home/refuse/pi"
chmod +x "$home/refuse/pi"
echo old >"$home/.local/share/oms/pi/marker"
printf 'old\0' >>"$home/.local/bin/oms"
# Older releases also installed a relative link. Keep it until Pi accepts the update.
ln -s oms "$home/.local/bin/oms-v2"
grep -Fxq "Rename: rm $home/.local/bin/oms-v2" <<<"$(scripts/install.sh --dry-run --pi --binary "$binary")"
refute env PATH="$home/refuse:$PATH" scripts/install.sh --pi --binary "$binary" >/dev/null 2>&1
[ "$(readlink "$home/.local/bin/oms-v2")" = oms ]
test -f "$home/.local/share/oms/pi/marker"
test "$(stat -c %s "$home/.local/bin/oms")" -eq "$(( $(stat -c %s "$binary") + 4 ))"
# Registration may fail after somebody changed the new files. Never roll
# back over that change; keep the previous version available for recovery.
(
    export HOME=$home/racing
    mkdir -p "$HOME/bin"
    scripts/install.sh --binary "$binary" >/dev/null
    echo old >"$HOME/.local/share/oms/pi/marker"
    printf 'old\0' >>"$HOME/.local/bin/oms"
    cat >"$HOME/bin/pi" <<'PI'
#!/bin/sh
set -eu
printf 'user edit\n' >"$2/src/oms.ts"
rm "$HOME/.local/bin/oms"
ln -s elsewhere "$HOME/.local/bin/oms"
exit 6
PI
    chmod +x "$HOME/bin/pi"
    rc=0
    out=$(PATH=$HOME/bin:$PATH scripts/install.sh --pi --binary "$binary" 2>&1) || rc=$?
    [ "$rc" = 6 ]
    grep -qx 'user edit' "$HOME/.local/share/oms/pi/src/oms.ts"
    [ "$(readlink "$HOME/.local/bin/oms")" = elsewhere ]
    grep -qx old "$HOME"/.local/share/oms/pi.*.old/marker
    [ "$(stat -c %s "$HOME"/.local/bin/oms.*/previous)" -eq "$(( $(stat -c %s "$binary") + 4 ))" ]
    grep -Fq 'changed during registration' <<<"$out"
)
scripts/install.sh --binary "$binary" >/dev/null
refute test -e "$home/.local/share/oms/pi/marker"
refute test -L "$home/.local/bin/oms-v2"
# An independently replaced link is not the one present at admission, even
# when it still points to the same binary. An unchanged alias goes on uninstall.
(
    export HOME=$home/alias
    scripts/install.sh --binary "$binary" >/dev/null
    ln -s oms "$HOME/.local/bin/oms-v2"
    mkdir "$HOME/tools"
    printf '#!/bin/sh\nln -sfT ./oms "$HOME/.local/bin/oms-v2"\n' >"$HOME/tools/pi"
    chmod +x "$HOME/tools/pi"
    PATH=$HOME/tools:$PATH scripts/install.sh --pi --binary "$binary" >/dev/null
    [ "$(readlink "$HOME/.local/bin/oms-v2")" = ./oms ]
    grep -Fxq "Rename: rm $HOME/.local/bin/oms-v2" <<<"$(scripts/install.sh --dry-run --uninstall)"
    scripts/install.sh --uninstall >/dev/null
    refute test -L "$HOME/.local/bin/oms-v2"
    # A link to a different program is never ours, even under the old name.
    ln -s "$HOME/tools/pi" "$HOME/.local/bin/oms-v2"
    scripts/install.sh --binary "$binary" >/dev/null
    refute grep -Fq 'Rename: rm ' <<<"$(scripts/install.sh --dry-run --uninstall)"
    scripts/install.sh --uninstall >/dev/null
    [ "$(readlink "$HOME/.local/bin/oms-v2")" = "$HOME/tools/pi" ]
)
# A CLI without a status line gets one, which goes with OMS.
(
    export HOME=$home/lines
    mkdir -p "$HOME/.claude"
    printf '{\n  "mine": 1\n}\n' >"$HOME/.claude/settings.json"
    before=$(cat "$HOME/.claude/settings.json")
    grep -q 'agy get a status line where' < <(scripts/install.sh --dry-run)
    out=$(scripts/install.sh --dry-run --binary "$binary")
    grep -q 'status line would be set' <<<"$out"
    grep -q 'promptSuggestionEnabled=false would be set' <<<"$out"
    [ "$(cat "$HOME/.claude/settings.json")" = "$before" ]
    scripts/install.sh --binary "$binary" >/dev/null
    grep -Fq "\"$HOME/.local/bin/oms statusline\"" "$HOME/.claude/settings.json"
    grep -Fq '"promptSuggestionEnabled": false' "$HOME/.claude/settings.json"
    grep -q 'status line already set' < <(scripts/install.sh --dry-run --binary "$binary")
    scripts/install.sh --uninstall >/dev/null
    [ "$(cat "$HOME/.claude/settings.json")" = "$before" ]
)
# `oms web` is built on request and kept by an update; a given build without it is told.
(
    export HOME=$home/web CARGO_TARGET_DIR=$home/web/target
    mkdir -p "$HOME/bin" "$HOME/.local/bin"
    cat >"$HOME/bin/cargo" <<'CARGO'
#!/bin/sh
echo "cargo $*" >>"$HOME/calls"
mkdir -p "$CARGO_TARGET_DIR/release"
cp "$binary" "$CARGO_TARGET_DIR/release/oms"
CARGO
    chmod +x "$HOME/bin/cargo"
    export binary PATH=$HOME/bin:$PATH
    with=$HOME/.local/bin/oms
    printf '#!/bin/sh\necho "$*" >>"$HOME/asked"\nexit 0\n\0oms build 1 1\0' >"$with"
    chmod +x "$with"
    refute scripts/install.sh --web --binary "$binary" >/dev/null 2>&1
    grep -q 'this build does not' < <(scripts/install.sh --dry-run --binary "$binary")
    grep -q 'Keep `oms web`' < <(scripts/install.sh --dry-run)
    refute grep -q 'Keep `oms web`' < <(scripts/install.sh --dry-run --web)
    refute test -e "$HOME/calls"
    cp "$with" "$HOME/with"
    # The first keeps it. The stand-in then builds one without it, which stays so.
    scripts/install.sh >/dev/null
    grep -q -- '-p oms-cli --features web$' "$HOME/calls"
    scripts/install.sh >/dev/null
    grep -q -- '-p oms-cli$' "$HOME/calls"
    cp "$HOME/with" "$with"
    scripts/install.sh --uninstall >/dev/null
    grep -qx 'web stop' "$HOME/asked"
)
# Packages, with a stand-in npm: the user's own stay untouched, ours are recorded.
ln -s "$root/tests/fake/npm.sh" "$home/.local/bin/npm"
settings=$home/.pi/agent/settings.json owned=$home/.local/state/oms/packages
# By its path: a node wrapper may put the real npm first on Pi's PATH.
node -e 'const f=process.argv[1],j=require(f);j.npmCommand=[process.argv[2]];require("fs").writeFileSync(f,JSON.stringify(j))' "$settings" "$home/.local/bin/npm"
installs() { grep -c '^npm install' "$home/calls" || true; }
pi install npm:mine@1.0.0 >/dev/null
pi install npm:pi-mobile@0.3.0 >/dev/null
node -e 'const f=process.argv[1],j=require(f);j.keep="me";require("fs").writeFileSync(f,JSON.stringify(j))' "$settings"
# Packages alone do not replace the CLI or retire its old name.
ln -s oms "$home/.local/bin/oms-v2"
out=$(scripts/install.sh --dry-run --with lsp --with mobile --with charts)
refute grep -Fxq "Rename: rm $home/.local/bin/oms-v2" <<<"$out"
grep -q 'absent -> npm:@ian-pascoe/pi-lsp' <<<"$out"
grep -q 'lsp: 10 tools.*schema characters' <<<"$out"
grep -q 'charts: Unicode charts; no tools' <<<"$out"
refute grep -q 'starts tailscale serve' <<<"$out" # already owned by the user
grep -q 'mobile:.*yours.*cost unknown.*not stopped' <<<"$out"
grep -q 'charts:.*0 schema characters' <<<"$out"
refute test -e "$owned"
out=$(scripts/install.sh --with lsp --with mobile)
[ "$(readlink "$home/.local/bin/oms-v2")" = oms ]
rm "$home/.local/bin/oms-v2"
grep -q '^lsp: installed npm:@ian-pascoe/pi-lsp@0.15.6$' <<<"$out"
grep -q '^mobile: npm:pi-mobile@0.3.0 is yours; left alone$' <<<"$out"
[ "$(cat "$owned")" = npm:@ian-pascoe/pi-lsp@0.15.6 ]
grep -q '"keep": "me"' "$settings"
n=$(installs)
out=$(scripts/install.sh --dry-run --with lsp --with mobile)
grep -q 'lsp: registered by OMS' <<<"$out"
grep -q 'mobile:.*yours.*cost unknown' <<<"$out"
grep -q '^lsp: already installed' < <(scripts/install.sh --with lsp)
[ "$(installs)" = "$n" ]
grep -q 'not installed by this script' < <(scripts/install.sh --without mobile)
grep -q pi-mobile@0.3.0 "$settings"
# The user's entry is found however Pi would read it, and wherever Pi looks.
for theirs in 'npm: pi-mobile@0.3.0' npm:pi-mobile@https://example.invalid/a.tgz npm:pi-mobile; do
    mkdir -p "$home/else"
    echo "{\"packages\":[{\"source\":\"$theirs\",\"skills\":[]}]}" >"$home/else/settings.json"
    cp "$home/else/settings.json" "$home/before"
    # shellcheck disable=SC2088 # The installer, not the shell, expands Pi's tilde.
    grep -qxF "mobile: $theirs is yours; left alone" < <(PI_CODING_AGENT_DIR='~/else' scripts/install.sh --with mobile)
    cmp "$home/else/settings.json" "$home/before"
done
# One package that Pi cannot load goes again; the other stays; the exit code tells.
pi remove npm:pi-mobile >/dev/null
scripts/install.sh --without lsp >/dev/null
echo @ian-pascoe/pi-lsp >"$home/npm.broken"
out=$(scripts/install.sh --with lsp --with mobile) && exit 1
grep -q '^lsp: not installed: .*boom' <<<"$out"
refute grep -q pi-lsp "$settings"
[ "$(cat "$owned")" = npm:pi-mobile@0.4.0 ]
[ -z "$(pi --help --offline 2>&1 >/dev/null | grep 'Failed to load')" ]
rm "$home/npm.broken"
scripts/install.sh --with lsp >/dev/null
# No network: the failure is named and settings.json stays as it was.
touch "$home/npm.fail"
pi remove npm:pi-mobile >/dev/null
cp "$settings" "$home/before"
out=$(scripts/install.sh --with mobile) && exit 1
grep -q '^mobile: not installed: ' <<<"$out"
grep -q 'network request failed' <<<"$out"
cmp "$settings" "$home/before"
refute grep -q pi-mobile "$owned"
rm "$home/npm.fail"
# npm succeeds and settings name the pin, but the files are not that version.
mobile=$home/.pi/agent/npm/node_modules/pi-mobile
for fault in wrong bare; do
    echo pi-mobile@0.4.0 >"$home/npm.$fault"
    out=$(scripts/install.sh --with mobile) && exit 1
    grep -qx 'mobile: not installed: installed files are not version 0.4.0' <<<"$out"
    cmp "$settings" "$home/before"
    refute grep -q pi-mobile "$owned"
    refute test -e "$mobile"
    pi install npm:pi-mobile@0.3.0 >/dev/null
    echo npm:pi-mobile@0.3.0 >>"$owned"
    out=$(scripts/install.sh --with mobile) && exit 1
    grep -qx 'mobile: not installed, npm:pi-mobile@0.3.0 stays: installed files are not version 0.4.0' <<<"$out"
    grep -q '"version":"0.3.0"' "$mobile/package.json"
    grep -qx npm:pi-mobile@0.3.0 "$owned"
    refute test -e "$home/loaded"
    # A successful rollback command can also leave the wrong files behind.
    echo pi-mobile@0.3.0 >>"$home/npm.$fault"
    out=$(scripts/install.sh --with mobile) && exit 1
    grep -q '^mobile: not installed: ' <<<"$out"
    refute test -e "$mobile"
    refute grep -q pi-mobile "$owned"
    refute test -e "$home/loaded"
    cmp "$settings" "$home/before"
    rm "$home/npm.$fault"
done
# Settings that cannot be written: nothing is downloaded or deleted.
n=$(installs)
chmod 444 "$settings"
out=$(scripts/install.sh --with mobile --without lsp) && exit 1
[ "$(grep -c 'settings.json is read-only; left alone' <<<"$out")" = 2 ]
[ "$(installs)" = "$n" ]
chmod 644 "$settings"
# An older pin of ours is upgraded; a run that stopped in the middle is still ours.
pi install npm:pi-mobile@0.3.0 >/dev/null
echo npm:pi-mobile@0.3.0 >>"$owned"
echo pi-mobile@0.4.0 >"$home/npm.broken"
out=$(scripts/install.sh --with mobile) && exit 1
grep -q '^mobile: not installed, npm:pi-mobile@0.3.0 stays: .*boom' <<<"$out"
grep -qx npm:pi-mobile@0.3.0 "$owned"
# The old one cannot be had again either: Pi must still start.
echo pi-mobile@0.3.0 >"$home/npm.fail"
out=$(scripts/install.sh --with mobile) && exit 1
grep -q '^mobile: not installed: .*boom' <<<"$out"
refute grep -q pi-mobile "$settings" "$owned"
rm "$home/npm.broken" "$home/npm.fail"
pi install npm:pi-mobile@0.3.0 >/dev/null
echo npm:pi-mobile@0.3.0 >>"$owned"
grep -q '^mobile: upgraded from npm:pi-mobile@0.3.0 to npm:pi-mobile@0.4.0$' < <(scripts/install.sh --with mobile)
out=$(scripts/install.sh --dry-run --without mobile)
grep -q 'Removal does not stop that service' <<<"$out"
out=$(scripts/install.sh --without mobile)
grep -q 'Removal does not stop that service' <<<"$out"
touch "$home/npm.kill"
refute setsid scripts/install.sh --with mobile >/dev/null 2>&1
rm "$home/npm.kill"
grep -q '^mobile: removed npm:pi-mobile' < <(scripts/install.sh --without mobile)
refute test -e "$home/.pi/agent/npm/node_modules/pi-mobile"
refute grep -q pi-mobile "$owned"
# What the user changed is not ours to remove.
scripts/install.sh --with mobile >/dev/null
sed -i 's/pi-lsp@0.15.6/pi-lsp@0.15.5/' "$settings"
grep -q 'npm:@ian-pascoe/pi-lsp@0.15.5 is yours; left alone' < <(scripts/install.sh --without lsp)
sed -i 's/pi-lsp@0.15.5/pi-lsp@0.15.6/' "$settings"
grep -q '^lsp: removed' < <(scripts/install.sh --without lsp)
refute grep -q pi-lsp "$settings"
# charts comes only when asked for, and a version the user chose stays theirs.
refute grep -q pi-unicode-charts "$settings"
grep -q '^charts: installed npm:@howaboua/pi-unicode-charts@0.1.7$' < <(scripts/install.sh --with charts)
n=$(installs)
grep -q '^charts: already installed' < <(scripts/install.sh --with charts)
[ "$(installs)" = "$n" ]
grep -q '^charts: removed' < <(scripts/install.sh --without charts)
refute grep -q pi-unicode-charts "$settings" "$owned"
pi install npm:@howaboua/pi-unicode-charts@0.1.6 >/dev/null
grep -q 'pi-unicode-charts@0.1.6 is yours; left alone' < <(scripts/install.sh --with charts)
grep -q '^charts: not installed by this script' < <(scripts/install.sh --without charts)
# mcp, web and subagents are not offered (docs/extensions.md). Such a name refuses the whole command:
# the options beside it do nothing, no file changes, and neither Pi nor npm is called.
files() { find "$home" -printf '%P %i %C@\n' | sort; } # a written file, "calls" too, has a new ctime
refused() { # ANSWER OPTION...
    local answer=$1 said status=0
    shift
    said=$(PATH=$home/stub:$PATH scripts/install.sh "$@" 2>&1) || status=$?
    [[ "$status $said" = "2 $answer"* ]] || { echo "install.sh $*: exit $status: $said" >&2; exit 1; }
}
before=$(files)
for name in mcp web subagents nonsense; do
    for flag in --with --without; do
        refused "unknown package: $name" --with lsp "$flag" "$name" --without mobile
        refused "unknown package: $name" --pi --binary "$binary" "$flag" "$name"
        refused "unknown package: $name" --uninstall "$flag" "$name"
        refused "unknown package: $name" "$flag" "$name"
    done
done
refused usage: --uninstall --without mobile
diff <(echo "$before") <(files)
mkdir "$home/systemd"
ln -s "$root/tests/fake/systemd.sh" "$home/systemd/systemctl"
ln -s "$root/tests/fake/systemd.sh" "$home/systemd/systemd-run"
: >"$home/timer.active"
unit=$(PATH=$home/systemd:$PATH oms schedule | sed -n 's/.*"unit": "\(oms-schedule-[0-9a-f]\{8\}\)".*/\1/p' | tail -n 1)
[ -n "$unit" ]
PATH=$home/systemd:$PATH scripts/install.sh --uninstall >/dev/null
refute test -e "$home/timer.active"
grep -qx "systemctl --user stop $unit.timer" "$home/calls"
grep -q 'npm:mine@1.0.0' "$settings"
grep -q 'pi-unicode-charts@0.1.6' "$settings"
refute grep -q pi-mobile "$settings"
refute test -e "$owned"

scripts/install.sh --uninstall >/dev/null
# The Pi profile of an option that is gone goes with OMS if this script made it.
profile=$home/.local/share/oms/subagents
mkdir -p "$profile"
echo mine >"$profile/keep"
scripts/install.sh --uninstall >/dev/null
[ "$(<"$profile/keep")" = mine ]
echo oms >"$profile/.oms-profile"
scripts/install.sh --uninstall >/dev/null
refute test -e "$profile"
refute test -e "$home/.local/bin/oms"
refute test -e "$home/.local/share/oms/pi"
refute grep -q '/oms/pi' "$settings"
[ -d "$home/.local/state/oms/runs" ]
[ "$(cat "$home/.local/share/oms/data")" = other ]

# A package listed twice, by us and by the user. Pi replaces the first entry of a name and
# removes them all, so it is not asked: both stay, in either order, with filters or without.
twice=$home/twice
(
    settings=$twice/.pi/agent/settings.json owned=$twice/.local/state/oms/packages
    old=npm:pi-mobile@0.3.0 new=npm:pi-mobile@0.4.0
    run() { HOME=$twice scripts/install.sh "$@"; }
    list() { printf '{"npmCommand":["%s"],"packages":[%s]}\n' "$home/.local/bin/npm" "$1" >"$settings"; }
    listed() { node -p 'JSON.stringify(require(process.argv[1]).packages)' "$settings"; }
    state() { cat "$settings" "$owned" "$twice/calls"; }
    kept() { # OPTION...
        local theirs both before said status
        for theirs in "\"$old\"" "{\"source\":\"$old\",\"skills\":[]}" "{\"source\":\"$new\",\"skills\":[]}"; do
            for both in "\"$new\",$theirs" "$theirs,\"$new\""; do
                list "$both"
                echo "$new" >"$owned"
                before=$(state) status=0
                said=$(run "$@") || status=$?
                [[ "$status $said" = "1 "*": more than one entry in $settings and one may be yours; left alone;"* ]] ||
                    { echo "install.sh $* with $both: exit $status: $said" >&2; exit 1; }
                diff <(echo "$before") <(state)
            done
        done
    }
    mkdir -p "$twice/.pi/agent"
    list ''
    run --binary "$binary" --with mobile >/dev/null
    kept --with mobile
    kept --without mobile
    # Two entries of the user's own leave no doubt.
    list "\"$old\",{\"source\":\"npm:pi-mobile\",\"skills\":[]}"
    before=$(state)
    run --with mobile --without mobile >/dev/null
    diff <(echo "$before") <(state)
    kept --uninstall
    refute test -e "$twice/.local/bin/oms"
    # An upgrade interrupted before or after Pi's part leaves one entry and both pins on record:
    # it goes on, and the entry keeps its filters.
    for had in "$old" "$new"; do
        list "{\"source\":\"$had\",\"skills\":[]}"
        printf '%s\n' "$old" "$new" >"$owned"
        run --binary "$binary" --with mobile >/dev/null
        [ "$(listed)" = "[{\"source\":\"$new\",\"skills\":[]}]" ]
    done
    run --uninstall >/dev/null
    [ "$(listed)" = '[]' ]
    refute test -e "$owned"
)

# An installation of the old name gets the one name, also where links joined both. What runs
# meanwhile keeps its paths until `rename.sh --clean`, which waits for it.
move() (
    export HOME=$home/$1 TMUX_TMPDIR=$home/$1
    bin=$HOME/.local/bin share=$HOME/.local/share state=$HOME/.local/state cfg=$HOME/.config
    PATH=$bin:$root/extensions/pi/node_modules/.bin:$(dirname "$(command -v node)"):/usr/bin:/bin
    mkdir -p "$bin" "$share/oms-v2/pi" "$state/oms-v2/runs/r1" "$cfg/oms-v2" "$cfg/oms"
    cp "$binary" "$bin/oms-v2"
    cp -R extensions/pi/src extensions/pi/package.json "$share/oms-v2/pi/"
    sed -i 's/"oms-pi"/"oms-v2-pi"/' "$share/oms-v2/pi/package.json"
    echo old >"$share/oms-v2/pi/revision"
    echo other >"$cfg/oms/other"
    echo 'tmux = false' >"$cfg/oms-v2/config.toml"
    echo notes >"$cfg/oms-v2/clusters.md"
    if [ "$1" = linked ]; then
        mv "$bin/oms-v2" "$bin/oms"
        mkdir "$share/oms"
        ln -s oms "$bin/oms-v2"
        ln -s oms-v2 "$state/oms"
        ln -s "$share/oms-v2/pi" "$share/oms/pi"
        ln -s "$cfg/oms-v2/config.toml" "$cfg/oms/config.toml"
        echo "{\"log\":\"$state/oms-v2/runs/r1/log\"}" >"$state/oms-v2/runs/r1/run.json"
    else
        # Two stores are never merged, and nothing moves.
        mkdir "$state/oms"
        refute scripts/install.sh --binary "$binary" >/dev/null 2>&1
        refute test -e "$bin/oms"
        test ! -L "$cfg/oms-v2"
        rmdir "$state/oms"
    fi
    pi install "$share/oms-v2/pi" >/dev/null
    # The startup unit of the old core, and one that somebody else wrote.
    units=$cfg/systemd/user old=oms-v2-schedule-0123abcd-restore.service other=oms-v2-schedule-other-restore.service
    mkdir -p "$units/default.target.wants"
    echo "ExecStart=\"$bin/oms\" schedule restore ${old%-restore.service}" >"$units/$old"
    echo 'ExecStart="/else/oms" schedule restore oms-v2-schedule-other' >"$units/$other"
    ln -s "$units/$old" "$units/default.target.wants/$old"
    # A copy of a project that is gone.
    mkdir -p "$state/oms-v2/worktrees/gone"
    echo "gitdir: $HOME/gone/.git/worktrees/gone" >"$state/oms-v2/worktrees/gone/.git"
    tmux -L oms-v2 new-session -ds here "exec 3>>'$state/oms-v2/runs/r1/log'; sleep 60; echo"
    before=$(find "$HOME" | sort)
    grep -q "^Rename: mv" <<<"$(scripts/install.sh --dry-run --binary "$binary")"
    [ "$(find "$HOME" | sort)" = "$before" ]
    # Killed right after a folder went, by either way: the next run goes on from there.
    mkdir "$HOME/cut"
    for one in mv rmdir; do
        printf '#!/bin/sh\n/bin/%s "$@" && kill -9 $PPID\n' "$one" >"$HOME/cut/$one"
        chmod +x "$HOME/cut/$one"
        refute env PATH="$HOME/cut:$PATH" scripts/install.sh --binary "$binary" >/dev/null 2>&1
        rm "$HOME/cut/$one"
    done
    rmdir "$HOME/cut"
    out=$(scripts/install.sh --binary "$binary")
    grep -q "^$old .*oms schedule startup" <<<"$out"
    [ "$(ls "$units")" = $'default.target.wants\n'"$other" ] && [ -z "$(ls "$units/default.target.wants")" ]
    rm "$units/$other"
    scripts/install.sh --binary "$binary" >/dev/null
    for at in "$state/oms" "$share/oms" "$cfg/oms"; do
        [ -d "$at" ] && [ ! -L "$at" ] && [ "$(readlink "$at-v2")" = oms ]
    done
    [ "$(cat "$cfg/oms/config.toml" "$cfg/oms/clusters.md" "$cfg/oms/other")" = $'tmux = false\nnotes\nother' ]
    [ "$(ls "$bin")" = oms ]
    node -e 'const p = require(process.argv[1]).packages; if (p.length !== 1 || !p[0].endsWith("/oms/pi")) process.exit(1)' "$HOME/.pi/agent/settings.json"
    # The open session is found by its new name, and what it writes still arrives.
    [ "$(tmux -L oms list-sessions -F '#{session_name}')" = here ]
    [ "$(tmux -L oms-v2 list-sessions -F '#{session_name}')" = here ]
    out=$(refute scripts/rename.sh --clean 2>&1)
    grep -q "tmux -L oms-v2" <<<"$out"
    tmux -L oms kill-server
    # The link stays while Tailscale leads through it.
    mkdir "$HOME/fake"
    printf '#!/bin/sh\necho "|-- / proxy unix:%s-v2/web/serve.sock"\n' "$state/oms" >"$HOME/fake/tailscale"
    chmod +x "$HOME/fake/tailscale"
    until out=$(refute env PATH="$HOME/fake:$PATH" scripts/rename.sh --clean 2>&1) && grep -q "^  sudo tailscale serve .*$state/oms/web/serve.sock" <<<"$out"; do sleep 0.1; done
    [ -L "$state/oms-v2" ]
    rm -r "$HOME/fake"
    for _ in {1..100}; do out=$(scripts/rename.sh --clean 2>&1) && break || sleep 0.1; done
    grep -q "worktrees/gone/: left as it is: fatal: " <<<"$out"
    [ "$1" = former ] || [ "$(cat "$state/oms/runs/r1/run.json")" = "{\"log\":\"$state/oms/runs/r1/log\"}" ]
    refute grep -r oms-v2 "$HOME/.pi/agent/settings.json" "$state" "$cfg"
    [ -z "$(find "$HOME" -name '*oms-v2*')" ]
    scripts/rename.sh --clean | grep -q 'nothing has the old name'
)
move linked
move former

# Concurrent user edits to settings.json during a failed package install/upgrade
# must never be overwritten by rollback or claimed as OMS-owned.
concurrent=$home/concurrent
(
    export HOME=$concurrent TMUX_TMPDIR=$concurrent
    bin=$concurrent/.local/bin fake=$concurrent/fakebin
    settings=$concurrent/.pi/agent/settings.json owned=$concurrent/.local/state/oms/packages
    mkdir -p "$bin" "$fake" "$concurrent/.pi/agent" "$concurrent/.local/state/oms"
    cp "$binary" "$bin/oms"
    cat >"$fake/pi" <<'EOF'
#!/bin/sh
echo "pi $*" >>"$HOME/calls"
if [ "$1" = install ] && [ "$2" = "npm:pi-mobile@0.4.0" ] && [ -f "$HOME/concurrent.json" ]; then
    cp "$HOME/concurrent.json" "$HOME/.pi/agent/settings.json"
    echo "npm error network request failed" >&2
    exit 1
fi
exit 0
EOF
    chmod +x "$fake/pi"
    PATH=$fake:$bin:$(dirname "$(command -v node)"):/usr/bin:/bin
    user_edit='{"packages":["npm:pi-mobile@0.2.0"],"keep":"user"}'
    # 1. Fresh install fails while the user concurrently adds their own version.
    echo '{"packages":[]}' >"$settings"
    printf '%s\n' "$user_edit" >"$concurrent/concurrent.json"
    out=$(scripts/install.sh --with mobile) && exit 1
    grep -q '^mobile: not installed (settings\.json changed concurrently; left alone): ' <<<"$out"
    [ "$(cat "$settings")" = "$user_edit" ]
    refute test -e "$owned"
    refute grep -q '^pi remove' "$concurrent/calls"
    grep -q '^mobile: not installed by this script; left alone$' < <(scripts/install.sh --without mobile)
    [ "$(cat "$settings")" = "$user_edit" ]
    # 2. Upgrade fails while the user concurrently edits settings.json to their own version.
    rm -f "$concurrent/calls"
    echo '{"packages":["npm:pi-mobile@0.3.0"]}' >"$settings"
    echo 'npm:pi-mobile@0.3.0' >"$owned"
    out=$(scripts/install.sh --with mobile) && exit 1
    grep -q '^mobile: not installed (settings\.json changed concurrently; left alone): ' <<<"$out"
    [ "$(cat "$settings")" = "$user_edit" ]
    refute test -e "$owned"
    refute grep -q '^pi install npm:pi-mobile@0\.3\.0' "$concurrent/calls"
    refute grep -q '^pi remove' "$concurrent/calls"
    # 3. Install fails while settings.json concurrently becomes invalid JSON.
    rm -f "$concurrent/calls"
    echo '{"packages":[]}' >"$settings"
    echo '{broken' >"$concurrent/concurrent.json"
    out=$(scripts/install.sh --with mobile) && exit 1
    grep -q '^mobile: not installed (settings\.json is not valid JSON; left alone): ' <<<"$out"
    [ "$(cat "$settings")" = '{broken' ]
    grep -qx 'npm:pi-mobile@0.4.0' "$owned"
    refute grep -q '^pi remove' "$concurrent/calls"
)
echo "install lifecycle ok"
