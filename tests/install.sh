#!/usr/bin/env bash
# Install, use, reinstall and uninstall in a private HOME next to a fake V1.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$PWD
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
# `set -e` ignores a failing `!` and the left side of `&&`.
refute() { if "$@"; then echo "unexpected success: $*" >&2; exit 1; fi; }
unset "${!XDG_@}" "${!OMS_@}" "${!PI_@}"
# Never the tmux sessions of whoever runs this.
export TMUX_TMPDIR=$home HOME=$home PATH="$home/.local/bin:$root/extensions/pi/node_modules/.bin:$PATH"

mkdir -p "$home/.local/bin" "$home/.local/share/oms"
echo v1 | tee "$home/.local/bin/oms" >"$home/.local/share/oms/data"
binary=${CARGO_TARGET_DIR:-$root/target}/debug/oms
refute scripts/install.sh --binary "$binary" >/dev/null 2>&1
refute scripts/install.sh --uninstall >/dev/null 2>&1
[ "$(cat "$home/.local/bin/oms")" = v1 ]
rm "$home/.local/bin/oms"
out=$(PATH=/usr/bin:/bin scripts/install.sh --pi --binary "$binary" 2>&1) && exit 1
grep -q -- '--pi needs pi on PATH' <<<"$out"
refute test -e "$home/.local/bin/oms"
for _ in 1 2; do
    scripts/install.sh --pi --binary "$binary" >/dev/null
done
oms --version | grep -q '^oms 2\.'
[ "$(oms --version)" = "$(oms-v2 --version)" ]
[ "$home/.local/bin/oms-v2" -ef "$home/.local/bin/oms" ]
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

# Packages, with a stand-in npm: the user's own stay untouched, ours are recorded.
ln -s "$root/tests/fake/npm.sh" "$home/.local/bin/npm"
settings=$home/.pi/agent/settings.json owned=$home/.local/state/oms/packages
# By its path: a node wrapper may put the real npm first on Pi's PATH.
node -e 'const f=process.argv[1],j=require(f);j.npmCommand=[process.argv[2]];require("fs").writeFileSync(f,JSON.stringify(j))' "$settings" "$home/.local/bin/npm"
installs() { grep -c '^npm install' "$home/calls" || true; }
pi install npm:mine@1.0.0 >/dev/null
pi install npm:pi-mobile@0.3.0 >/dev/null
node -e 'const f=process.argv[1],j=require(f);j.keep="me";require("fs").writeFileSync(f,JSON.stringify(j))' "$settings"
out=$(scripts/install.sh --with lsp --with mobile)
grep -q '^lsp: installed npm:@ian-pascoe/pi-lsp@0.15.6$' <<<"$out"
grep -q '^mobile: npm:pi-mobile@0.3.0 is yours; left alone$' <<<"$out"
[ "$(cat "$owned")" = npm:@ian-pascoe/pi-lsp@0.15.6 ]
grep -q '"keep": "me"' "$settings"
n=$(installs)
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
# No second tool surface in the main session, even with two user pins there.
profile=$home/.local/share/oms/subagents
mkdir "$profile"
refute scripts/install.sh --with subagents >/dev/null 2>&1
echo oms >"$profile/.oms-profile"
printf '{"npmCommand":["%s"]}\n' "$home/.local/bin/npm" >"$profile/settings.json"
pi install npm:pi-subagents@0.1.0 >/dev/null
node -e 'const f=process.argv[1],j=require(f);j.packages.push({source:"npm:pi-subagents@0.91.0",skills:[]});require("fs").writeFileSync(f,JSON.stringify(j))' "$settings"
cp "$settings" "$home/before"
echo pi-subagents >"$home/npm.broken"
refute scripts/install.sh --with subagents >/dev/null
refute grep -q pi-subagents "$profile/settings.json"
rm "$home/npm.broken"
scripts/install.sh --with subagents >/dev/null
n=$(installs)
scripts/install.sh --with subagents >/dev/null
[ "$(installs)" = "$n" ]
grep -qxF npm:pi-subagents@0.91.0 "$profile/packages"
refute grep -q pi-subagents "$owned"
# Pi finished an upgrade but the final ownership record was not written.
record=$profile/packages
printf '%s\n' npm:pi-subagents@0.90.0 npm:pi-subagents@0.91.0 >"$record"
scripts/install.sh --with subagents >/dev/null
[ "$(<"$record")" = npm:pi-subagents@0.91.0 ]
[ "$(installs)" = "$n" ]
mv "$record" "$home/pin"
ln -s "$home/pin" "$record"
refute scripts/install.sh --with subagents >/dev/null 2>&1
[ -L "$record" ] && [ "$(<"$home/pin")" = npm:pi-subagents@0.91.0 ] || exit 1
rm "$record"
cp "$home/pin" "$record"
echo npm:mine@1.0.0 >>"$record"
refute scripts/install.sh --with subagents >/dev/null 2>&1
grep -qxF npm:mine@1.0.0 "$record"
mv "$home/pin" "$record"
echo 'throw new Error("broken again")' >"$profile/npm/node_modules/pi-subagents/bundle/index.js"
refute scripts/install.sh --with subagents >/dev/null
scripts/install.sh --without subagents >/dev/null
refute test -e "$profile/npm/node_modules/pi-subagents"
cmp "$settings" "$home/before"
pi remove npm:pi-subagents >/dev/null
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
scripts/install.sh --without mobile >/dev/null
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
# mcp and web are not offered (docs/extensions.md). Such a name refuses the whole command:
# the options beside it do nothing, no file changes, and neither Pi nor npm is called.
files() { find "$home" -printf '%P %i %C@\n' | sort; } # a written file, "calls" too, has a new ctime
refused() { # ANSWER OPTION...
    local answer=$1 said status=0
    shift
    said=$(PATH=$home/stub:$PATH scripts/install.sh "$@" 2>&1) || status=$?
    [[ "$status $said" = "2 $answer"* ]] || { echo "install.sh $*: exit $status: $said" >&2; exit 1; }
}
before=$(files)
for name in mcp web nonsense; do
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
unit=$(PATH=$home/systemd:$PATH oms schedule | sed -n 's/.*"unit": "\(oms-v2-schedule-[0-9a-f]\{8\}\)".*/\1/p' | tail -n 1)
[ -n "$unit" ]
PATH=$home/systemd:$PATH scripts/install.sh --uninstall >/dev/null
refute test -e "$home/timer.active"
grep -qx "systemctl --user stop $unit.timer" "$home/calls"
grep -q 'npm:mine@1.0.0' "$settings"
grep -q 'pi-unicode-charts@0.1.6' "$settings"
refute grep -q pi-mobile "$settings"
refute test -e "$owned"

scripts/install.sh --uninstall >/dev/null
refute test -L "$home/.local/bin/oms-v2"
refute test -e "$home/.local/bin/oms"
refute test -e "$home/.local/share/oms/pi"
refute grep -q '/oms/pi' "$settings"
[ -d "$home/.local/state/oms/runs" ]
[ "$(cat "$home/.local/share/oms/data")" = v1 ]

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
    # The private profile has settings and a record of its own; an entry added there stays too.
    profile=$twice/.local/share/oms/subagents
    settings=$profile/settings.json owned=$profile/packages
    old=npm:pi-subagents@0.90.0 new=npm:pi-subagents@0.91.0
    mkdir -p "$profile"
    echo oms >"$profile/.oms-profile"
    list ''
    run --binary "$binary" --with subagents >/dev/null
    kept --with subagents
    kept --without subagents
)

# Upgrade with a pre-rename Pi registration and unrelated V1 config files.
move=$home/upgrade
(
    export HOME=$move TMUX_TMPDIR=$move
    bin=$move/.local/bin share=$move/.local/share state=$move/.local/state cfg=$move/.config
    PATH=$bin:$root/extensions/pi/node_modules/.bin:$(dirname "$(command -v node)"):/usr/bin:/bin
    mkdir -p "$bin" "$share/oms-v2/pi" "$state/oms-v2/runs" "$cfg/oms-v2" "$cfg/oms"
    cp "$binary" "$bin/oms-v2"
    cp -R extensions/pi/src extensions/pi/package.json "$share/oms-v2/pi/"
    sed -i 's/"oms-pi"/"oms-v2-pi"/' "$share/oms-v2/pi/package.json"
    echo old >"$share/oms-v2/pi/revision"
    echo keep >"$state/oms-v2/runs/marker"
    echo other >"$cfg/oms/other"
    echo 'tmux = false' >"$cfg/oms-v2/config.toml"
    pi install "$share/oms-v2/pi" >/dev/null
    # A second store must neither shadow approvals nor be merged automatically.
    mkdir "$state/oms"
    refute scripts/install.sh --binary "$binary" >/dev/null 2>&1
    refute "$binary" agents >/dev/null 2>&1
    refute test -e "$bin/oms"
    rmdir "$state/oms"
    for _ in 1 2; do scripts/install.sh --pi --binary "$binary" >/dev/null; done
    [ "$state/oms" -ef "$state/oms-v2" ]
    [ "$cfg/oms/config.toml" -ef "$cfg/oms-v2/config.toml" ]
    [ "$share/oms/pi" -ef "$share/oms-v2/pi" ]
    node -e 'if (require(process.argv[1]).packages.length !== 1) process.exit(1)' "$move/.pi/agent/settings.json"
    PATH=$home/stub:$PATH script -qec oms-v2 /dev/null </dev/null | grep -q "opened -e $share/oms-v2/pi"
    scripts/install.sh --uninstall >/dev/null
    refute test -L "$share/oms/pi"
    refute test -e "$share/oms-v2/pi"
    refute grep -q '/oms-v2/pi' "$move/.pi/agent/settings.json"
    grep -qx keep "$state/oms/runs/marker"
    grep -qx other "$cfg/oms/other"
    grep -qx 'tmux = false' "$cfg/oms/config.toml"
)
echo "install lifecycle ok"
