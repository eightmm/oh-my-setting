#!/usr/bin/env bash
# Until 2026-12-29 the files of OMS were called oms-v2. This moves them to the one name, and with
# `lasting` in the Pi extension is all that knows the old one. install.sh runs it.
#
#   rename.sh [--dry-run]   move what has the old name. What still runs (an open Pi, a worker,
#                           tmux) and the records name the old paths, so a link stays there.
#   rename.sh --clean       once all that has ended: correct the records and take the links away.
set -euo pipefail
do=
clean=0
case ${1-} in
'') ;;
--dry-run) do='echo Rename:' ;;
--clean) clean=1 ;;
*) sed -n '2,8s/^# \{0,1\}//p' "$0" >&2; exit 2 ;;
esac
xdg() { if [[ $1 = /* ]]; then echo "$1/oms"; else echo "$HOME/$2/oms"; fi; }
share=$(xdg "${XDG_DATA_HOME-}" .local/share)
state=$(xdg "${XDG_STATE_HOME-}" .local/state)
config=$(xdg "${XDG_CONFIG_HOME-}" .config)
bin=$HOME/.local/bin/oms
socket=${TMUX_TMPDIR:-/tmp}/tmux-$(id -u)/oms
exists() { [ -e "$1" ] || [ -L "$1" ]; }
old() { exists "$1-v2" && [ ! -L "$1-v2" ]; }
# Where a run was broken off between a move and its link.
for at in "$state" "$share" "$config" "$socket"; do
    if [ -L "$at-v2.link" ] && ! exists "$at-v2"; then $do mv -T "$at-v2.link" "$at-v2"; fi
done

if [ "$clean" = 1 ]; then
    links=()
    for at in "$share" "$state" "$config" "$socket"; do
        if old "$at"; then echo "$at-v2 was not moved yet; run scripts/install.sh first" >&2; exit 1; fi
        if [ -L "$at-v2" ]; then links+=("$at-v2"); fi
    done
    [ ${#links[@]} != 0 ] || { echo "nothing has the old name"; exit; }
    # A process that was there before the links may have an old path in its memory.
    since=$(stat -c %Y "${links[@]}" | sort -n | head -n 1) busy=
    for pid in $(pgrep -u "$(id -u)" -f oms); do
        # Of this HOME only: another one has another installation.
        line=$(tr '\0' ' ' 2>/dev/null <"/proc/$pid/cmdline") || continue
        if [ "$pid" = $$ ] || ! grep -qzxF "HOME=$HOME" "/proc/$pid/environ" 2>/dev/null; then continue; fi
        case ${line%% *} in
        oms | */oms) [[ $line = *oms-v2* ]] || [ "$(stat -c %Y "/proc/$pid")" -le "$since" ] || continue ;;
        *) [[ $line = *oms-v2* ]] || continue ;;
        esac
        busy+="  $pid  ${line:0:100}"$'\n'
    done
    if [ -n "$busy" ]; then
        printf 'These still use the old name; end them first (close and open each Pi again):\n%s' "$busy" >&2
        exit 1
    fi
    # Tailscale takes a socket only from root, so this one is not for a script.
    served=$(tailscale serve status 2>/dev/null | grep -F "unix:$state-v2/" || true)
    if [ -n "$served" ]; then
        printf 'Tailscale leads to the old path of the web; run this once, with the port it has now:\n  %s\n' \
            "sudo tailscale serve --bg --https=443 unix:$state/web/serve.sock" >&2
        exit 1
    fi
    # Copies of projects are not records: git keeps their paths, and corrects them itself.
    find "$state" -path "$state/worktrees" -prune -o -name '*.json' -type f -print0 |
        { xargs -0r grep -lZF "$state-v2/" || true; } | xargs -0r sed -i "s#$state-v2/#$state/#g"
    for copy in "$state"/worktrees/*/; do
        [ ! -e "$copy/.git" ] || why=$(git -C "$copy" worktree repair 2>&1) || echo "$copy: left as it is: $why" >&2
    done
    rm "${links[@]}"
    echo "OMS has one name now"
    exit
fi

# Everything is looked at before anything moves: two stores are never merged.
clash() {
    if exists "$1" && exists "$2" && ! [ "$1" -ef "$2" ]; then
        echo "both $1 and $2 exist; keep one of them before installing OMS" >&2
        exit 1
    fi
}
if old "$state"; then clash "$state" "$state-v2"; fi
for at in "$share" "$config"; do
    old "$at" || continue
    for one in "$at-v2"/* "$at-v2"/.[!.]*; do clash "$at/${one##*/}" "$one"; done
done
if old "$bin"; then clash "$bin" "$bin-v2"; fi

if [ -z "$do" ] && old "$state" && [ -x "$bin" ]; then
    # The next core that starts arms a timer with the new name.
    unit=$("$bin" schedule 2>/dev/null | grep -o 'oms-v2-schedule-[0-9a-f]\{8\}' | tail -n 1 || true)
    [ -z "$unit" ] || systemctl --user stop "$unit.timer" >/dev/null 2>&1 || true
fi
for at in "$state" "$share" "$config" "$socket"; do
    old "$at" || continue
    $do ln -sfT oms "$at-v2.link"
    if [ -L "$at" ]; then $do rm "$at"; fi
    if exists "$at" && [ ! -L "$at" ]; then
        for one in "$at-v2"/* "$at-v2"/.[!.]*; do
            exists "$one" || continue
            if [ -L "$at/${one##*/}" ]; then $do rm "$at/${one##*/}"; fi
            $do mv -T "$one" "$at/${one##*/}"
        done
        $do rmdir "$at-v2"
    else
        $do mv -T "$at-v2" "$at"
    fi
    $do mv -T "$at-v2.link" "$at-v2"
done
# A link to the current command stays until install.sh commits the update.
if old "$bin"; then $do mv "$bin-v2" "$bin"; fi
# The name of a startup unit has a hash of the old folder, which no core takes any more.
for unit in "${config%/*}"/systemd/user/oms-v2-schedule-*-restore.service; do
    name=${unit##*/}
    line="\" schedule restore ${name%-restore.service}"
    grep -qxF -e "ExecStart=\"$bin$line" -e "ExecStart=\"$bin-v2$line" "$unit" 2>/dev/null || continue
    $do rm -f "$unit" "${unit%/*}/default.target.wants/$name"
    echo "$name is of the old name; for a new one run: oms schedule startup"
done
# Pi keeps the path of the extension. The new one first, so that it never has none.
agent=${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}
settings=${agent/#"~/"/"$HOME/"}/settings.json
for _ in 1 2 3; do
    grep -q '/oms-v2/pi"' "$settings" 2>/dev/null && command -v pi >/dev/null || break
    $do pi install "$share/pi"
    $do pi remove "$share-v2/pi"
    [ -z "$do" ] || break
done
