#!/bin/sh
# A stand-in for `ssh`: the "other machine" is the directory $HOME/far, with bash
# and git of this one. far.fail holds what `ssh` would say when it gets nowhere;
# far.cut, a number of bytes after which the connection breaks, once. far.fail.HOST
# holds it for that host only.
printf 'ssh %s\n' "$*" | cut -c 1-400 >>"$HOME/ssh-calls"
if [ -s "$HOME/far.fail" ]; then
	cat "$HOME/far.fail" >&2
	exit 255
fi
while [ $# -gt 0 ]; do
	case $1 in
	--) shift; break ;;
	-o) shift 2 ;;
	-*) shift ;;
	*) break ;;
	esac
done
if [ -s "$HOME/far.fail.$1" ]; then
	cat "$HOME/far.fail.$1" >&2
	exit 255
fi
shift
home=$HOME
export HOME="$home/far" PATH="$home/far/bin:$PATH"
mkdir -p "$HOME"
cd "$HOME" || exit 255
if [ -f "$home/far.cut" ]; then
	bytes=$(cat "$home/far.cut")
	rm "$home/far.cut"
	sh -c "$*" | head -c "$bytes"
	sleep 0.5
	echo "client_loop: send disconnect: Broken pipe" >&2
	exit 255
fi
# A login file there that reads its input.
[ ! -f "$home/far.eats" ] || head -c "$(cat "$home/far.eats")" >/dev/null
case $* in git-receive-pack*) ;; *) echo "Welcome to far" ;; esac
exec sh -c "$*"
