#!/bin/sh
# A stand-in for `ssh`: the "other machine" is the directory $HOME/far, with bash
# and git of this one. far.fail holds what `ssh` would say when it gets nowhere;
# far.cut, a number of bytes after which the connection breaks, once, and how many
# connections are whole before that. A host with a
# directory far-HOST is that one instead, with far-HOST.fail, and far-HOST.slow
# for seconds before it answers. `ssh -G HOST` connects nowhere: the host's address
# is what far.config says, or its name.
if [ "$1" = -G ]; then
	printf 'user me\nhostname %s\nport 2222\n' "$(cat "$HOME/far.config" 2>/dev/null || echo "$3")"
	exit
fi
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
there=far
[ ! -d "$HOME/far-$1" ] || there=far-$1
if [ -s "$HOME/$there.fail" ] && [ "$there" != far ]; then
	cat "$HOME/$there.fail" >&2
	exit 255
fi
[ ! -s "$HOME/$there.slow" ] || sleep "$(cat "$HOME/$there.slow")"
shift
home=$HOME
export HOME="$home/$there" PATH="$home/$there/bin:$PATH"
mkdir -p "$HOME"
cd "$HOME" || exit 255
whole=0
[ ! -f "$home/far.cut" ] || read -r bytes whole <"$home/far.cut"
if [ "${whole:-0}" -gt 0 ]; then
	echo "$bytes $((whole - 1))" >"$home/far.cut"
elif [ -f "$home/far.cut" ]; then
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
