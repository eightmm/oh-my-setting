#!/bin/sh
# Stands in for npm as Pi calls it: `install SPEC --prefix DIR` and `uninstall NAME --prefix DIR`.
# $HOME/npm.fail makes it fail like a missing network; names listed in $HOME/npm.broken
# get an extension that throws when Pi loads it.
echo "npm $*" >>"$HOME/calls"
cmd=$1 spec=$2
shift 2
while [ $# -gt 0 ]; do
    [ "$1" = --prefix ] && prefix=$2
    shift
done
case $cmd in
install)
    [ ! -f "$HOME/npm.fail" ] || { echo "npm error network request failed" >&2; exit 1; }
    name=${spec%@*} version=${spec##*@}
    dir=$prefix/node_modules/$name
    mkdir -p "$dir"
    printf '{"name":"%s","version":"%s","pi":{"extensions":["./index.ts"]}}\n' "$name" "$version" >"$dir/package.json"
    if grep -qxF "$name" "$HOME/npm.broken" 2>/dev/null; then
        echo 'throw new Error("boom");' >"$dir/index.ts"
    else
        echo 'export default function () {}' >"$dir/index.ts"
    fi ;;
uninstall) rm -rf "${prefix:?}/node_modules/$spec" ;;
esac
