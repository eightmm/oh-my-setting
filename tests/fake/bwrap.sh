#!/bin/sh
# Stands in for a bwrap that cannot start, as where user namespaces are refused.
echo "bwrap: setting up uid map: Permission denied" >&2
exit 1
