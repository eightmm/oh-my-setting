#!/usr/bin/env bash
# Installs V2 beside V1: its own command, its own directories, nothing shared.
set -euo pipefail

usage() {
    cat <<'TEXT'
usage: scripts/install.sh [--pi] [--binary FILE]
       scripts/install.sh --uninstall

  --pi           also register the extension in Pi (`pi install`)
  --binary FILE  install this build instead of compiling one
  --uninstall    remove the command and the extension; settings and run
                 records stay, and their paths are printed
TEXT
}

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
bin=$HOME/.local/bin/oms-v2
share=${XDG_DATA_HOME:-$HOME/.local/share}/oms-v2
register=0 uninstall=0 built=
while [ $# -gt 0 ]; do
    case $1 in
    --pi) register=1 ;;
    --uninstall) uninstall=1 ;;
    --binary) built=${2:?--binary needs a file}; shift ;;
    -h | --help) usage; exit ;;
    *) usage >&2; exit 2 ;;
    esac
    shift
done

if [ "$uninstall" = 1 ]; then
    if [ -d "$share/pi" ] && command -v pi >/dev/null; then
        pi remove "$share/pi" >/dev/null 2>&1 || true
    fi
    rm -f "$bin"
    rm -rf "$share/pi"
    rmdir "$share" 2>/dev/null || true
    echo "Removed oms-v2. Kept, if present:"
    echo "  ${XDG_CONFIG_HOME:-$HOME/.config}/oms-v2"
    echo "  ${XDG_STATE_HOME:-$HOME/.local/state}/oms-v2"
    exit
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
rm -rf "$share/pi"
mv "$share/pi.new" "$share/pi"
echo "Installed $("$bin" --version) to $bin"
if [ "$register" = 1 ]; then
    pi install "$share/pi"
else
    echo "To use it in Pi: pi install $share/pi"
fi
