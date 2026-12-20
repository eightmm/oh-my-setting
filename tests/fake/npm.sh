#!/bin/sh
# Stands in for npm as Pi calls it: `install SPEC --prefix DIR` and `uninstall NAME --prefix DIR`.
# In $HOME: npm.fail makes it fail like a missing network, for the specs it lists if any;
# npm.kill ends its whole process group once the files are there, as a closed terminal
# would (use setsid); a name or spec in npm.broken gets an extension that throws when Pi
# loads it.
echo "npm $*" >>"$HOME/calls"
cmd=$1 spec=$2
shift 2
while [ $# -gt 0 ]; do
    [ "$1" = --prefix ] && prefix=$2
    shift
done
case $cmd in
install)
    if [ -f "$HOME/npm.fail" ] && { [ ! -s "$HOME/npm.fail" ] || grep -qxF "$spec" "$HOME/npm.fail"; }; then
        echo "npm error network request failed" >&2
        exit 1
    fi
    name=${spec%@*} version=${spec##*@}
    dir=$prefix/node_modules/$name
    mkdir -p "$dir"
    printf '{"name":"%s","version":"%s","pi":{"extensions":["./index.ts"]}}\n' "$name" "$version" >"$dir/package.json"
    if grep -qxF -e "$name" -e "$spec" "$HOME/npm.broken" 2>/dev/null; then
        echo 'throw new Error("boom");' >"$dir/index.ts"
    else
        echo 'export default function () {}' >"$dir/index.ts"
    fi
    [ ! -f "$HOME/npm.kill" ] || kill -KILL 0 ;;
uninstall) rm -rf "${prefix:?}/node_modules/$spec" ;;
esac
