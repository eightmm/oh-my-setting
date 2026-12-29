#!/usr/bin/env bash
# Upgrade in place without replacing an unrelated command or moving live stores.
set -euo pipefail

impact() { # measured request deltas and caveats in docs/extensions.md
    case $1 in
    charts) echo 'charts: Unicode charts; no tools, +0 schema characters, short UI prompt (+71 sample tokens); no service.' ;;
    lsp) echo 'lsp: 10 tools, +7304 schema characters (+1746 sample tokens including instructions); no server until configured.' ;;
    mobile) echo 'mobile: no added tools, schema characters or prompt tokens in the sample. One-user machines only. /remote persists and starts tailscale serve unless tailscale is false in ~/.pi/agent/pi-mobile/config.json. Removal does not stop that service.' ;;
    esac
}

usage() {
    cat <<'TEXT'
usage: scripts/install.sh [--dry-run] [--pi] [--web | --binary FILE] [--with NAME]... [--without NAME]...
       scripts/install.sh [--dry-run] --uninstall

  --dry-run      show planned changes without building, registering or writing
  --pi           also register the extension in Pi (`pi install`)
  --web          compile it with `oms web`, for a browser (docs/web.md); an
                 update of an oms that has it keeps it
  --binary FILE  install this build instead of compiling one
  --with NAME    also install a tested Pi package (needs pi and node); repeat for more
  --without NAME remove a package that this script installed
  --uninstall    remove the command and the extension, and the packages this
                 script installed; settings and run records stay, and their
                 paths are printed

Alone, --with and --without only handle packages of an installed oms; with
--pi or --binary they run after the installation. A package you installed
yourself, in any version, is never replaced or removed. Packages, each pinned:
Sample counts are for one Pi request, not billing. See docs/extensions.md.
TEXT
    impact charts
    impact lsp
    impact mobile
}

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
bin=$HOME/.local/bin/oms
alias_bin=$bin-v2
xdg() { if [[ $1 = /* ]]; then echo "$1/oms"; else echo "$HOME/$2/oms"; fi; }
share=$(xdg "${XDG_DATA_HOME-}" .local/share)
state=$(xdg "${XDG_STATE_HOME-}" .local/state)
config=$(xdg "${XDG_CONFIG_HOME-}" .config)
agent=${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}
agent=${agent/#"~/"/"$HOME/"} # as Pi does
ops=()
register=0 uninstall=0 preview=0 web=0 built=
pin() { # the tested packages: one line each
    case $1 in
    lsp) echo npm:@ian-pascoe/pi-lsp@0.15.6 ;;
    mobile) echo npm:pi-mobile@0.4.0 ;;
    charts) echo npm:@howaboua/pi-unicode-charts@0.1.7 ;;
    *) return 1 ;;
    esac
}
while [ $# -gt 0 ]; do
    case $1 in
    --dry-run) preview=1 ;;
    --pi) register=1 ;;
    --web) web=1 ;;
    --uninstall) uninstall=1 ;;
    --binary) built=${2:?--binary needs a file}; shift ;;
    --with | --without)
        pin "${2:?$1 needs a name}" >/dev/null || { echo "unknown package: $2" >&2; usage >&2; exit 2; }
        ops+=("${1#--}:$2"); shift ;;
    -h | --help) usage; exit ;;
    *) usage >&2; exit 2 ;;
    esac
    shift
done
[ "$uninstall" = 0 ] || [ ${#ops[@]} = 0 ] || { usage >&2; exit 2; }
[ "$web" = 0 ] || [ -z "$built" ] || { usage >&2; exit 2; }
[ "$register$uninstall" != 10 ] || command -v pi >/dev/null || { echo "--pi needs pi on PATH; omit --pi for CLI-only use" >&2; exit 1; }

exists() { [ -e "$1" ] || [ -L "$1" ]; }
conflict() { echo "not replacing $1; resolve the conflict before installing OMS" >&2; exit 1; }
# The core embeds this NUL-delimited record for doctor. Never execute a file
# discovered in PATH or the install location to find out who owns it.
core() { [ -f "$1" ] && [ ! -L "$1" ] && LC_ALL=C grep -azEq '^oms-v2 build [^ ]+ [^ ]+$' "$1"; }
if exists "$bin" && ! core "$bin"; then conflict "$bin"; fi
if exists "$alias_bin" && [ "$(readlink "$alias_bin" || :)" != oms ] && ! core "$alias_bin"; then conflict "$alias_bin"; fi
pi_dir=$share/pi
if exists "$share-v2/pi"; then pi_dir=$share-v2/pi; fi
if exists "$pi_dir"; then
    [ ! -L "$pi_dir" ] && [ -f "$pi_dir/revision" ] && [ -f "$pi_dir/src/oms.ts" ] &&
        grep -Eq '"name"[[:space:]]*:[[:space:]]*"oms(-v2)?-pi"' "$pi_dir/package.json" || conflict "$pi_dir"
fi
# Old absolute paths remain valid, including worktree metadata, systemd unit
# hashes and Pi's relative package entry. Refuse a split store before writing.
check_pair() {
    if exists "$2"; then
        [ -e "$2" ] || conflict "$2"
        if exists "$1" && ! [ "$1" -ef "$2" ]; then conflict "$1 and $2"; fi
    fi
}
check_pair "$share/pi" "$share-v2/pi"
check_pair "$state" "$state-v2"
check_pair "$config/config.toml" "$config-v2/config.toml"
owned=$state/packages # one line per source string this script added to Pi
if [ -d "$state-v2" ]; then owned=$state-v2/packages; fi
failed=0
# Source strings in settings.json that name npm package $1 in any version, read
# as Pi reads them. Exit 3 when the file is not valid JSON.
listed() {
    node -e '
const [file, name] = process.argv.slice(1);
let json = {};
try { json = JSON.parse(require("fs").readFileSync(file, "utf8")); }
catch (e) { if (e.code !== "ENOENT") process.exit(3); }
for (const p of json.packages ?? []) {
    const src = typeof p === "string" ? p : p?.source;
    if (typeof src === "string" && src.startsWith("npm:") && src.slice(4).trim().match(/^@?[^@]+/)?.[0] === name) console.log(src);
}' "$agent/settings.json" "${1#npm:}"
}
broken() { pi --help --offline 2>&1 >/dev/null </dev/null | grep 'Failed to load extension' || true; }
quiet() { NPM_CONFIG_IGNORE_SCRIPTS=true pi "$@" >/dev/null 2>&1 </dev/null || true; }
record() { # the sources of npm:NAME that are ours, none to forget it: record npm:NAME [LINES]
    local keep new
    mkdir -p "${owned%/*}"
    keep=$(grep -vF -- "$1@" "$owned" 2>/dev/null || true)
    new=$(mktemp "$owned.XXXXXXXX")
    { [ -z "$keep" ] || echo "$keep"; [ -z "${2-}" ] || echo "$2"; } >"$new"
    if [ -s "$new" ]; then mv "$new" "$owned"; else rm -f "$new" "$owned"; fi
}
# Whether the files of a source's package are there, in its version.
versioned() { # npm:NAME@VERSION
    local name=${1%@*}
    node -e 'const fs = require("fs"), file = process.argv[1];
        const p = JSON.parse(fs.readFileSync(file, "utf8"));
        if (p.name !== process.argv[2] || p.version !== process.argv[3]) process.exit(1)' \
        "$agent/npm/node_modules/${name#npm:}/package.json" "${name#npm:}" "${1##*@}" 2>/dev/null
}
# Read back a failed package operation before each rollback step. Pi acts by
# name, so even an extra entry for that name must stop the rollback.
rollback_entry() {
    now=$(listed "$name") || {
        echo "$label: not installed (settings.json is not valid JSON; left alone): $why"; return 1
    }
    case $now in
        "" | "$src" | "$have") return 0 ;;
    esac
    record "$name"
    echo "$label: not installed (settings.json changed concurrently; left alone): $why"; return 1
}
# Settings say what exists; $owned says what is ours.
package() { # with|without SOURCE LABEL
    local act=$1 src=$2 label=$3 name=${2%@*} have mine before log why now
    mine=$(grep -F -- "$name@" "$owned" 2>/dev/null || true)
    have=$(listed "$name") || { echo "$label: settings.json is not valid JSON; left alone"; failed=1; return; }
    if [ "$act" = without ] && [ -z "$mine" ]; then echo "$label: not installed by this script; left alone"; return; fi
    if [ -n "$have" ] && ! grep -qxF -- "$have" <<<"$mine"; then
        if [ "$preview" = 1 ]; then
            echo "$label: yours; left alone. Actual cost unknown. Services not checked, not stopped."
            if [ "$have" = "$src" ]; then impact "$label"; fi
        else
            echo "$label: $have is yours; left alone"
        fi
        return
    fi
    # One line of ours satisfies grep, but Pi replaces the first entry of a name and removes them all.
    if [[ $have = *$'\n'* ]]; then
        echo "$label: more than one entry in $agent/settings.json" \
            "and one may be yours; left alone; keep one and try again"
        failed=1; return
    fi
    if [ "$preview" = 1 ]; then
        local target=absent
        if [ -n "$have" ]; then echo "$label: registered by OMS"; fi
        if [ "$act" = with ]; then target=$src; fi
        printf '%s (%s) %s -> %s\n' "$agent/settings.json" "$label" "${have:-absent}" "$target"
        if [ "$act" = with ]; then impact "$label"; fi
        if [ "$act" = without ] && [ "$name" = npm:pi-mobile ]; then impact mobile; fi
        return
    fi
    if [ "$act" = with ] && [ "$have" = "$src" ]; then
        if ! versioned "$src" ||
            grep -qF -- "/${name#npm:}/" <<<"$(broken)"; then
            echo "$label: damaged installation ($src); remove with --without $label before reinstalling"
            failed=1; return
        fi
        echo "$label: already installed ($src)"; return
    fi
    if [ -e "$agent/settings.json" ] && [ ! -w "$agent/settings.json" ]; then
        echo "$label: settings.json is read-only; left alone"; failed=1; return
    fi
    if [ "$act" = without ]; then
        quiet remove "$name" --no-approve
        now=$(listed "$name") || { echo "$label: settings.json is not valid JSON; left alone"; failed=1; return; }
        if [ -n "$now" ]; then echo "$label: could not remove $have"; failed=1; return; fi
        record "$name"; echo "$label: removed ${have:-$name}"
        if [ "$name" = npm:pi-mobile ]; then impact mobile; fi
        return
    fi
    before=$(broken)
    # Ours from here on, so an interrupted run can be repeated or taken back.
    record "$name" "${have:+$have$'\n'}$src"
    log=$(NPM_CONFIG_IGNORE_SCRIPTS=true pi install "$src" --no-approve 2>&1 </dev/null) || true
    if [ "$(listed "$name")" = "$src" ]; then
        if versioned "$src"; then
            why=$(comm -13 <(sort <<<"$before") <(sort <<<"$(broken)"))
            why=${why%%$'\n'*}
        else
            why="installed files are not version ${src##*@}"
        fi
    else
        why=$(grep -m 3 '^npm error' <<<"$log" || tail -n 1 <<<"$log")
        why=${why:-pi install failed}
    fi
    if [ -n "$why" ]; then # back to what was there
        failed=1
        rollback_entry || return 0
        if [ -n "$have" ]; then
            quiet install "$have" --no-approve
            rollback_entry || return 0
        fi
        # Nothing to go back to, or it is gone: a Pi that starts comes first.
        # Without --no-approve Pi can load the rejected extension for project trust.
        case $now in
            "" | "$src") quiet remove "$name" --no-approve ;;
            "$have") versioned "$have" || quiet remove "$name" --no-approve ;;
        esac
        rollback_entry || return 0
        record "$name" "$now"
        echo "$label: not installed${now:+, $now stays}: $why"; return
    fi
    record "$name" "$src"
    if [ -n "$have" ]; then echo "$label: upgraded from $have to $src"; else echo "$label: installed $src"; fi
}
packages() { # runs the --with and --without of the command line
    local op
    command -v pi >/dev/null && command -v node >/dev/null || { echo "packages need pi and node on PATH" >&2; exit 1; }
    for op in "$@"; do
        package "${op%%:*}" "$(pin "${op#*:}")" "${op#*:}"
    done
}

if [ "$uninstall" = 1 ]; then
    if [ -s "$owned" ]; then
        if command -v pi >/dev/null && command -v node >/dev/null; then
            while read -r name; do package without "$name@" "$name"; done < <(sed 's/@[^@]*$//' "$owned" | sort -u)
        else
            echo "kept the Pi packages this script installed (no pi or node on PATH): $owned"
        fi
    fi
    if [ "$preview" = 1 ]; then
        printf 'Remove if installed %s\n' "$bin" "$alias_bin" "$pi_dir"
        echo "$agent/settings.json would drop the OMS extension if Pi is available"
        echo "Stop the OMS user timer and \`oms web\` if present. Keep $config and $state"
        exit "$failed"
    fi
    if [ -d "$pi_dir" ] && command -v pi >/dev/null; then
        pi remove "$pi_dir" >/dev/null 2>&1 || true
    fi
    oms_bin=$bin
    [ -x "$oms_bin" ] || oms_bin=$alias_bin
    if [ -x "$oms_bin" ] && command -v systemctl >/dev/null; then
        unit=$("$oms_bin" schedule 2>/dev/null | sed -n 's/^[[:space:]]*"unit":[[:space:]]*"\(oms-v2-schedule-[0-9a-f]\{8\}\)".*/\1/p' | tail -n 1 || true)
        [ -z "$unit" ] || systemctl --user stop "$unit.timer" >/dev/null 2>&1 || true
    fi
    if [ -x "$oms_bin" ]; then "$oms_bin" web stop >/dev/null 2>&1 || true; fi
    rm -f "$bin" "$alias_bin"
    if [ "$(readlink "$share/pi" || :)" = "$share-v2/pi" ]; then rm "$share/pi"; fi
    if [ -d "$pi_dir" ]; then
        old=$(mktemp -d "$pi_dir.XXXXXXXX")
        trap 'rm -rf "$old"' EXIT
        mv -T "$pi_dir" "$old/pi"
        rm -rf "$old"
    fi
    # An option that is gone kept a Pi profile there, with a mark of this script.
    old=$share/subagents
    if [ -f "$old/.oms-profile" ] && [ ! -L "$old" ]; then rm -rf "$old"; fi
    rmdir "$share" "$share-v2" 2>/dev/null || true
    echo "Removed OMS. Kept, if present:"
    echo "  $config"
    echo "  $state"
    exit "$failed"
fi

if [ ${#ops[@]} -gt 0 ] && [ "$register$web" = 00 ] && [ -z "$built" ]; then
    [ -x "$bin" ] || { echo "oms is not installed; run scripts/install.sh --pi first" >&2; exit 1; }
    packages "${ops[@]}"
    exit "$failed"
fi
# Only a build with it knows the command. The file is ours by its record above.
if [ "$web" = 0 ] && [ -x "$bin" ] && "$bin" web --help >/dev/null 2>&1; then
    if [ -z "$built" ]; then
        web=1
        echo "Keep \`oms web\`, which the installed oms has"
    elif ! { core "$built" && "$built" web --help; } >/dev/null 2>&1; then
        echo "The installed oms has \`oms web\` and this build does not"
    fi
fi
if [ "$preview" = 1 ]; then
    [ -z "$built" ] || core "$built" || { echo "not an OMS build: $built" >&2; exit 1; }
    for dest in "$bin" "$alias_bin" "$pi_dir"; do
        if exists "$dest"; then echo "Update $dest"; else echo "Create $dest"; fi
    done
    echo "Keep configuration contents in $config/config.toml"
    if [ -f "$config-v2/config.toml" ] && ! exists "$config/config.toml"; then
        echo "Link $config/config.toml -> $config-v2/config.toml"
    fi
    if [ -d "$state-v2" ] && ! exists "$state"; then echo "Link $state -> $state-v2"; fi
    if [ "$pi_dir" != "$share/pi" ] && ! exists "$share/pi"; then echo "Link $share/pi -> $pi_dir"; fi
    if [ "$register" = 1 ]; then echo "$agent/settings.json would register $pi_dir through Pi"; fi
    [ ${#ops[@]} = 0 ] || packages "${ops[@]}"
    exit "$failed"
fi
if [ -z "$built" ]; then
    features=()
    if [ "$web" = 1 ]; then features=(--features web); fi
    cargo build --release --locked --manifest-path "$root/Cargo.toml" -p oms-cli ${features[@]+"${features[@]}"}
    built=${CARGO_TARGET_DIR:-$root/target}/release/oms
fi
core "$built" || { echo "not an OMS build: $built" >&2; exit 1; }
mkdir -p "$(dirname "$bin")" "$share"
if [ -d "$state-v2" ] && ! exists "$state"; then ln -sT oms-v2 "$state"; fi
if [ -f "$config-v2/config.toml" ] && ! exists "$config/config.toml"; then
    if exists "$config"; then ln -sT "$config-v2/config.toml" "$config/config.toml"
    else ln -sT oms-v2 "$config"; fi
fi
if [ "$pi_dir" != "$share/pi" ] && ! exists "$share/pi"; then ln -sT "$pi_dir" "$share/pi"; fi
# Stage on each destination filesystem; don't follow a pre-existing .new link.
stage=$(mktemp -d "$bin.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle=$(mktemp -d "$pi_dir.XXXXXXXX")
if exists "$bundle.old"; then rmdir "$bundle"; conflict "$bundle.old"; fi
trap 'rm -rf "$stage" "$bundle"' EXIT
install -m 755 "$built" "$stage/oms"
ln -s oms "$stage/oms-v2"
cp -R "$root/extensions/pi/package.json" "$root/extensions/pi/src" "$bundle/"
# The commit of these files, which `oms doctor` and the extension compare with the core's.
revision=unknown # also for a copy of the sources inside another repository
if [ "$(git -C "$root" rev-parse --show-toplevel 2>/dev/null)" = "$root" ]; then
    revision=$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null) || revision=unknown
    changed=$(git -C "$root" status --porcelain -- extensions/pi/package.json extensions/pi/src 2>/dev/null) || changed=
    [ -z "$changed" ] || revision=$revision+dirty
fi
echo "$revision" >"$bundle/revision"
# Preserve both old command names before replacing either. Pi owns settings.json.
# Never snapshot its contents or overwrite a concurrent change to those settings.
if exists "$bin"; then cp -a "$bin" "$stage/previous"; fi
if exists "$alias_bin"; then cp -a "$alias_bin" "$stage/alias"; fi
# Pi runs outside this script. Compare identities and change times of the
# commands and staged extension, never following links or reading settings.
registration_files() {
    LC_ALL=C find "$bin" "$alias_bin" "$pi_dir" -maxdepth 2 -printf '%D:%i:%C@:%s:%p\0' | sha256sum
}
registered_files=
rollback() {
    local rc=$? current
    trap - EXIT
    set +e
    if [ -n "$registered_files" ] && { ! current=$(registration_files) || [ "$current" != "$registered_files" ]; }; then
        echo "OMS files changed during registration. Left them alone; check pi list." >&2
        echo "Recovery directory: $stage" >&2
        if exists "$bundle.old"; then echo "Previous extension kept at $bundle.old" >&2; fi
        exit "$rc"
    fi
    echo "Installation failed. Restoring OMS files. Check registration with pi list." >&2
    if exists "$bundle.old"; then
        if ! exists "$bundle"; then mv -T "$pi_dir" "$bundle"; fi
        mv -T "$bundle.old" "$pi_dir" || { echo "Previous extension kept at $bundle.old" >&2; exit "$rc"; }
    elif ! exists "$bundle"; then
        mv -T "$pi_dir" "$bundle"
    fi
    for dest in "$bin" "$alias_bin"; do
        backup=$stage/previous
        if [ "$dest" = "$alias_bin" ]; then backup=$stage/alias; fi
        if exists "$backup"; then
            mv -fT "$backup" "$dest" || { echo "Previous command kept at $backup" >&2; exit "$rc"; }
        else
            rm -f "$dest"
        fi
    done
    rm -rf "$stage" "$bundle"
    exit "$rc"
}
trap rollback EXIT
mv -fT "$stage/oms" "$bin"
mv -fT "$stage/oms-v2" "$alias_bin"
if exists "$pi_dir"; then mv -T "$pi_dir" "$bundle.old"; fi
mv -T "$bundle" "$pi_dir"
if [ "$register" = 1 ]; then
    registered_files=$(registration_files)
    pi install "$pi_dir"
fi
trap 'rm -rf "$stage" "$bundle.old"' EXIT
echo "Installed $("$bin" --version) to $bin"
if [ "$register" != 1 ]; then echo "To use it in Pi: pi install $pi_dir"; fi
[ ${#ops[@]} = 0 ] || packages "${ops[@]}"
exit "$failed"
