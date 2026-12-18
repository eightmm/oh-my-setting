#!/bin/sh
# Stands in for bwrap: runs the command after `--` with no boundary at all.
# A file `bwrap.broken` in $HOME makes it fail as without user namespaces.
[ ! -f "$HOME/bwrap.broken" ] || { echo "bwrap: setting up uid map: Permission denied" >&2; exit 1; }
while [ $# -gt 0 ] && [ "$1" != -- ]; do shift; done
shift
exec "$@"
