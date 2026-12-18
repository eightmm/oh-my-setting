#!/bin/sh
# Stands in for systemd-run and systemctl, so that no test arms a real timer: link
# it under both names. Calls go to $HOME/calls; the timer "runs" while
# $HOME/timer.active exists, and systemd-run fails while $HOME/no-systemd does.
me=${0##*/}
echo "$me $*" >>"$HOME/calls"
case "$me $*" in
"systemctl --user is-active"*) [ -f "$HOME/timer.active" ] ;;
"systemctl --user stop"*) rm -f "$HOME/timer.active" ;;
systemd-run*)
	[ ! -f "$HOME/no-systemd" ] || { echo "Failed to connect to bus: No medium found" >&2; exit 1; }
	env >"$HOME/timer.env"
	: >"$HOME/timer.active" ;;
esac
