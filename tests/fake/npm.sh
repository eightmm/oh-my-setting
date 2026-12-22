#!/bin/sh
# Stands in for npm as Pi calls it: `install SPEC --prefix DIR` and `uninstall NAME --prefix DIR`.
# In $HOME: npm.fail makes it fail like a missing network, for the specs it lists if any;
# npm.kill ends its whole process group once the files are there, as a closed terminal
# would (use setsid); a name or spec in npm.broken gets an extension that throws when Pi
# loads it. A spec in npm.wrong gets another version in its manifest, one in npm.bare no
# manifest; both still succeed, and loading either one creates $HOME/loaded.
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
    entry=index.ts
    if [ "$name" = pi-subagents ]; then mkdir -p "$dir/bundle"; entry=bundle/index.js; fi
    printf '{"name":"%s","version":"%s","pi":{"extensions":["./%s"]}}\n' "$name" "$version" "$entry" >"$dir/package.json"
    if grep -qxF -e "$name" -e "$spec" "$HOME/npm.broken" 2>/dev/null; then
        echo 'throw new Error("boom");' >"$dir/$entry"
    else
        echo 'export default function () {}' >"$dir/$entry"
    fi
    fault=
    if grep -qxF "$spec" "$HOME/npm.wrong" 2>/dev/null; then
        fault=wrong
        printf '{"name":"%s","version":"0.0.0","pi":{"extensions":["./index.ts"]}}\n' "$name" >"$dir/package.json"
    elif grep -qxF "$spec" "$HOME/npm.bare" 2>/dev/null; then
        fault=bare
        rm "$dir/package.json"
    fi
    if [ -n "$fault" ]; then
        printf 'import { writeFileSync } from "node:fs";\nwriteFileSync("%s", "");\nexport default function () {}\n' \
            "$HOME/loaded" >"$dir/index.ts"
    fi
    [ ! -f "$HOME/npm.kill" ] || kill -KILL 0 ;;
uninstall) rm -rf "${prefix:?}/node_modules/$spec" ;;
esac
