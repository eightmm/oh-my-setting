#!/bin/sh
# A stand-in for `gh`. The private HOME holds the answers: gh.json for what the
# checks are, gh-reviews.json for remarks, gh-pr.json for the head of a pull request
# asked by number, gh.log for a job's log; gh.fail holds an
# exit code and the words on stderr. An answer about a commit waits while
# gh.hold-COMMIT exists.
# Assemble each invocation before appending. Concurrent watches used to
# interleave partial argument lists and even lose the owner of a request.
printf 'gh %s\n' "$(printf '%s' "$*" | tr '\n' ' ')" >>"$HOME/gh-calls"
if [ -f "$HOME/gh.fail" ]; then
	read -r code words <"$HOME/gh.fail"
	echo "$words" >&2
	exit "$code"
fi
file=$HOME/gh.json
for a; do case $a in owner=other) if [ -e "$HOME/gh-other.json" ]; then file=$HOME/gh-other.json; fi ;; oid=*) oid=${a#oid=} ;; cursor=*) cursor=${a#cursor=} ;; esac done
reply=$(sed "s/@HERE@/$oid/g" "$file" 2>/dev/null)
while [ -e "$HOME/gh.hold-$oid" ]; do sleep 0.05; done
case "$*" in
*"run view"*) cat "$HOME/gh.log" ;;
*'pullRequest(number:$pr){headRefOid}'*) cat "$HOME/gh-pr.json" ;;
*'{nameWithOwner'*) printf '%s\n' "$reply" ;;
*'query Threads('*)
    test -e "$HOME/page-$cursor.json" || { echo "no such page" >&2; exit 1; }
    cat "$HOME/page-$cursor.json" ;;
*'query Conversation('*|*'query Replies('*) cat "$HOME/remarks-$cursor.json" ;;
*pullRequest\(number*) cat "$HOME/gh-reviews.json" ;;
*graphql*) printf '%s\n' "$reply" ;;
*) echo "unexpected: $*" >&2; exit 1 ;;
esac
