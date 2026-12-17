#!/bin/sh
# A stand-in for `gh`. The private HOME holds the answers: gh.json for what the
# checks are, gh-reviews.json for remarks, gh.log for a job's log; gh.fail holds an
# exit code and the words on stderr.
{ printf 'gh'; for a; do printf ' %s' "$a" | tr '\n' ' '; done; echo; } >>"$HOME/gh-calls"
if [ -f "$HOME/gh.fail" ]; then
	read -r code words <"$HOME/gh.fail"
	echo "$words" >&2
	exit "$code"
fi
for a; do case $a in oid=*) oid=${a#oid=} ;; esac done
case "$*" in
*"run view"*) cat "$HOME/gh.log" ;;
*pullRequest\(number*) cat "$HOME/gh-reviews.json" ;;
*graphql*) sed "s/@HERE@/$oid/g" "$HOME/gh.json" ;;
*) echo "unexpected: $*" >&2; exit 1 ;;
esac
