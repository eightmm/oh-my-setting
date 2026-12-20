#!/usr/bin/env bash
# Installs V2 beside V1: its own command, its own directories, nothing shared.
set -euo pipefail

usage() {
    cat <<'TEXT'
usage: scripts/install.sh [--pi] [--binary FILE] [--with NAME]... [--without NAME]...
       scripts/install.sh --uninstall

  --pi           also register the extension in Pi (`pi install`)
  --binary FILE  install this build instead of compiling one
  --with NAME    also install a tested Pi package (needs pi and node); repeat for more
  --without NAME remove a package that this script installed
  --uninstall    remove the command and the extension, and the packages this
                 script installed; settings and run records stay, and their
                 paths are printed

Alone, --with and --without only handle packages of an installed oms-v2; with
--pi or --binary they run after the installation. A package you installed
yourself, in any version, is never replaced or removed. Packages, each pinned:
  lsp     language servers (starts none until `lsp` is set in Pi's settings;
          adds about 7,000 characters of tool descriptions to every session)
  mobile  Pi on the phone, for a machine with one user. Off until /remote, which
          stays on for every later session and starts `tailscale serve` unless
          `tailscale` is false in ~/.pi/agent/pi-mobile/config.json; removing
          the package does not end that serve
TEXT
}

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
bin=$HOME/.local/bin/oms-v2
share=${XDG_DATA_HOME:-$HOME/.local/share}/oms-v2
state=${XDG_STATE_HOME:-$HOME/.local/state}/oms-v2
agent=${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}
agent=${agent/#"~/"/"$HOME/"} # as Pi does
owned=$state/packages # one line per source string this script added to Pi
ops=()
register=0 uninstall=0 built=
pin() { # the tested packages: one line each
    case $1 in
    lsp) echo npm:@ian-pascoe/pi-lsp@0.15.6 ;;
    mobile) echo npm:pi-mobile@0.4.0 ;;
    *) return 1 ;;
    esac
}
while [ $# -gt 0 ]; do
    case $1 in
    --pi) register=1 ;;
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
    local keep
    mkdir -p "$state"
    keep=$(grep -vF -- "$1@" "$owned" 2>/dev/null || true)
    { [ -z "$keep" ] || echo "$keep"; [ -z "${2-}" ] || echo "$2"; } >"$owned.new"
    if [ -s "$owned.new" ]; then mv "$owned.new" "$owned"; else rm -f "$owned.new" "$owned"; fi
}
# Settings say what exists; $owned says what is ours.
package() { # with|without SOURCE LABEL
    local act=$1 src=$2 label=$3 name=${2%@*} have mine before log why
    mine=$(grep -F -- "$name@" "$owned" 2>/dev/null || true)
    have=$(listed "$name") || { echo "$label: settings.json is not valid JSON; left alone"; failed=1; return; }
    if [ "$act" = without ] && [ -z "$mine" ]; then echo "$label: not installed by this script; left alone"; return; fi
    if [ -n "$have" ] && ! grep -qxF -- "$have" <<<"$mine"; then echo "$label: $have is yours; left alone"; return; fi
    if [ "$act" = with ] && [ "$have" = "$src" ]; then echo "$label: already installed ($src)"; return; fi
    if [ -e "$agent/settings.json" ] && [ ! -w "$agent/settings.json" ]; then
        echo "$label: settings.json is read-only; left alone"; failed=1; return
    fi
    if [ "$act" = without ]; then
        quiet remove "$name"
        if [ -n "$(listed "$name")" ]; then echo "$label: could not remove $have"; failed=1; return; fi
        record "$name"; echo "$label: removed ${have:-$name}"; return
    fi
    before=$(broken)
    # Ours from here on, so an interrupted run can be repeated or taken back.
    record "$name" "${have:+$have$'\n'}$src"
    log=$(NPM_CONFIG_IGNORE_SCRIPTS=true pi install "$src" --no-approve 2>&1 </dev/null) || true
    if [ "$(listed "$name")" = "$src" ]; then
        why=$(comm -13 <(sort <<<"$before") <(sort <<<"$(broken)"))
        why=${why%%$'\n'*}
    else
        why=$(grep -m 3 '^npm error' <<<"$log" || tail -n 1 <<<"$log")
        why=${why:-pi install failed}
    fi
    if [ -n "$why" ]; then # back to what was there
        [ -z "$have" ] || quiet install "$have" --no-approve
        # Nothing to go back to, or it is gone: a Pi that starts comes first.
        case $(listed "$name") in "" | "$src") quiet remove "$name" ;; esac
        have=$(listed "$name") || true
        record "$name" "$have"
        echo "$label: not installed${have:+, $have stays}: $why"; failed=1; return
    fi
    record "$name" "$src"
    if [ -n "$have" ]; then echo "$label: upgraded from $have to $src"; else echo "$label: installed $src"; fi
}
packages() { # runs the --with and --without of the command line
    local op
    command -v pi >/dev/null && command -v node >/dev/null || { echo "packages need pi and node on PATH" >&2; exit 1; }
    for op in "$@"; do package "${op%%:*}" "$(pin "${op#*:}")" "${op#*:}"; done
}

if [ "$uninstall" = 1 ]; then
    if [ -s "$owned" ]; then
        if command -v pi >/dev/null && command -v node >/dev/null; then
            while read -r name; do package without "$name@" "$name"; done < <(sed 's/@[^@]*$//' "$owned" | sort -u)
        else
            echo "kept the Pi packages this script installed (no pi or node on PATH): $owned"
        fi
    fi
    if [ -d "$share/pi" ] && command -v pi >/dev/null; then
        pi remove "$share/pi" >/dev/null 2>&1 || true
    fi
    rm -f "$bin"
    rm -rf "$share/pi"
    rmdir "$share" 2>/dev/null || true
    echo "Removed oms-v2. Kept, if present:"
    echo "  ${XDG_CONFIG_HOME:-$HOME/.config}/oms-v2"
    echo "  ${XDG_STATE_HOME:-$HOME/.local/state}/oms-v2"
    exit "$failed"
fi

if [ ${#ops[@]} -gt 0 ] && [ "$register" = 0 ] && [ -z "$built" ]; then
    [ -x "$bin" ] || { echo "oms-v2 is not installed; run scripts/install.sh --pi first" >&2; exit 1; }
    packages "${ops[@]}"
    exit "$failed"
fi
if [ -z "$built" ]; then
    cargo build --release --locked --manifest-path "$root/Cargo.toml" -p oms-cli
    built=${CARGO_TARGET_DIR:-$root/target}/release/oms-v2
fi
mkdir -p "$(dirname "$bin")" "$share"
# Renames, so a running session keeps the files it already opened.
install -m 755 "$built" "$bin.new"
mv -f "$bin.new" "$bin"
rm -rf "$share/pi.new"
mkdir "$share/pi.new"
cp -R "$root/extensions/pi/package.json" "$root/extensions/pi/src" "$share/pi.new/"
# The commit of these files, which `oms-v2 doctor` and the extension compare with the core's.
revision=unknown # also for a copy of the sources inside another repository
if [ "$(git -C "$root" rev-parse --show-toplevel 2>/dev/null)" = "$root" ]; then
    revision=$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null) || revision=unknown
    changed=$(git -C "$root" status --porcelain -- extensions/pi/package.json extensions/pi/src 2>/dev/null) || changed=
    [ -z "$changed" ] || revision=$revision+dirty
fi
echo "$revision" >"$share/pi.new/revision"
rm -rf "$share/pi"
mv "$share/pi.new" "$share/pi"
echo "Installed $("$bin" --version) to $bin"
if [ "$register" = 1 ]; then
    pi install "$share/pi"
else
    echo "To use it in Pi: pi install $share/pi"
fi
[ ${#ops[@]} = 0 ] || packages "${ops[@]}"
exit "$failed"
