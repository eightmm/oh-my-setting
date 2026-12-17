# The other machine's side of one connection, run by its bash. `remote.rs` puts the
# values in front: MARK DO ROOT PROJECT ID and, by what is asked, more. Whatever
# comes before the first marked line is a login message of that machine.
say() { printf '\n%s %s\n' "$MARK" "$*"; }
no() {
	say no "$*"
	exit 0
}
place() { case $1 in "~" | "~/"*) printf '%s' "$HOME${1#\~}" ;; *) printf '%s' "$1" ;; esac }
base=$(place "$ROOT")/.oms-v2
home=$base/$PROJECT
run=$home/runs/$ID
me="$(hostname) $(cat /proc/sys/kernel/random/boot_id 2>/dev/null)"

# Made by whoever comes first, the one that starts the command or the one that
# looks for it. So a start that is still on its way cannot happen after "never".
claim() {
	(umask 077 && mkdir -p "$home/runs" "$home/trees") || no "cannot write to $home"
	(umask 077 && mkdir "$run") 2>/dev/null
}
clean() {
	[ "$(git -C "$1" rev-parse HEAD 2>/dev/null)" = "$COMMIT" ] &&
		[ -z "$(git -C "$1" status --porcelain --untracked-files=no 2>&1)" ]
}

prepare() {
	if [ -n "$IN" ]; then
		tree=$(place "$IN")
		cd "$tree" 2>/dev/null || no "there is no directory $tree"
		tree=$PWD changed=0
		rev=$(git rev-parse HEAD 2>/dev/null) || rev=-
		[ "$rev" = - ] || changed=$(git status --porcelain 2>/dev/null | wc -l)
		return
	fi
	command -v git >/dev/null || no "git is not installed there"
	repo=$home/repo.git
	if ! git -C "$repo" cat-file -e "$COMMIT^{commit}" 2>/dev/null; then
		(umask 077 && mkdir -p "$home") && git init -q --bare "$repo" || no "cannot write to $home"
		say need "$repo"
		exit 0
	fi
	(umask 077 && mkdir -p "$home/trees") || no "cannot write to $home"
	# Two starts at once would make the same directory.
	exec 9>"$home/lock"
	flock -w 120 9 2>/dev/null
	at=1
	tree=$home/trees/${COMMIT:0:12}
	while [ -e "$tree" ] && ! clean "$tree"; do
		at=$((at + 1))
		tree=$home/trees/${COMMIT:0:12}-$at
	done
	[ -e "$tree" ] || git -C "$repo" worktree add -q --detach "$tree" "$COMMIT" >&2 ||
		no "cannot make a working copy in $home/trees"
	exec 9>&-
	rev=$COMMIT changed=0
}

start() {
	prepare
	claim || no "this run was given up before it started"
	printf '%s\n' "$me" >"$run/host"
	printf '%s' "$tree" >"$run/tree"
	printf '%s' "$rev $changed" >"$run/code"
	printf '%s\n' "$JOB" >"$run/job"
	mkdir -p "$tree/$SUB" && cd "$tree/$SUB" || no "cannot enter $tree/$SUB"
	export OMS_RUN=$ID
	[ -z "$DATA" ] || export OMS_DATA=$(place "$DATA")
	[ -z "$SCRATCH" ] || export OMS_SCRATCH=$(place "$SCRATCH")
	# Its own session, so it outlives this connection.
	setsid bash -c 'echo $$ >"$0/pid"
		bash -l "$0/job" >"$0/out" 2>&1
		echo $? >"$0/exit.new"
		mv "$0/exit.new" "$0/exit"' "$run" </dev/null >/dev/null 2>&1 &
}

# The process group of the command; nothing else may ever get a signal.
group() {
	group=$(cat "$run/pid" 2>/dev/null)
	[[ $group =~ ^[0-9]+$ ]] && [ "$group" -gt 1 ]
}

# Nothing of it is alive and it left no exit code. On another login node of the
# same cluster nobody can tell.
elsewhere() { [ "$(cat "$run/host" 2>/dev/null)" != "$me" ]; }
lost() {
	if elsewhere; then
		# The same machine, started anew.
		[ "$(cut -d' ' -f1 "$run/host" 2>/dev/null)" = "${me%% *}" ] || return 1
	elif ! group; then
		[ $((SECONDS - began)) -gt 20 ] || return 1
	elif kill -0 -- "-$group" 2>/dev/null; then
		return 1
	fi
	# Whoever ended it may not have come to say so.
	[ ! -e "$run/stopped" ] || echo 143 >"$run/exit"
	[ ! -e "$run/exit" ]
}
report() { say at "$(cat "$run/code")" "$(cut -d' ' -f1 "$run/host")" "$tree"; }

follow() {
	began=$SECONDS
	at=$FROM
	while :; do
		ended=
		[ ! -e "$run/exit" ] || ended=1
		size=0
		[ ! -e "$run/out" ] || size=$(wc -c <"$run/out")
		if [ "$size" -gt "$at" ]; then
			tail -c "+$((at + 1))" "$run/out" | head -c "$((size - at))"
			at=$size
		elif [ -n "$ended" ]; then
			say end "$(cat "$run/exit")"
			return
		elif lost; then
			say lost
			return
		else
			sleep 0.5
		fi
	done
}

found() {
	claim && : >"$run/never"
	[ ! -e "$run/never" ] || {
		say never
		exit 0
	}
	tree=$(cat "$run/tree" 2>/dev/null) || no "it is only just starting"
}

case $DO in
run)
	start
	report
	follow
	;;
follow)
	found
	report
	follow
	;;
stop)
	found
	[ ! -e "$run/exit" ] || {
		say end "$(cat "$run/exit")"
		exit 0
	}
	! elsewhere || no "it runs on $(cut -d' ' -f1 "$run/host"), and this is ${me%% *}"
	group || no "it is only just starting"
	: >"$run/stopped"
	kill -TERM -- "-$group" 2>/dev/null
	for _ in 1 2 3 4 5 6 7 8 9 10; do
		kill -0 -- "-$group" 2>/dev/null || break
		sleep 0.5
	done
	kill -KILL -- "-$group" 2>/dev/null
	[ -e "$run/exit" ] || echo 143 >"$run/exit"
	say end "$(cat "$run/exit")"
	;;
get)
	found
	cd "$tree" || no "$tree is gone"
	# Patterns, with no splitting at spaces.
	IFS=
	shopt -s nullglob globstar
	files=()
	for pattern in "${PATHS[@]}"; do files+=($pattern); done
	unset IFS
	kept=()
	for file in "${files[@]}"; do [ ! -e "$file" ] || kept+=("$file"); done
	[ ${#kept[@]} -gt 0 ] || no "nothing there matches"
	size=$(du -cbL -- "${kept[@]}" 2>/dev/null | tail -n 1 | cut -f1)
	[ "${size:-0}" -le "$MOST" ] || no "that is $((size >> 20)) MB, and $((MOST >> 20)) MB is the most"
	say files
	tar -chf - -- "${kept[@]}"
	say end $?
	;;
look)
	mkdir -p "$base" 2>/dev/null && [ -w "$base" ] && room=$(df -Pk "$base" | awk 'NR == 2 { print $4 }')
	tools=
	for tool in git flock sbatch squeue sacct nvidia-smi; do
		! command -v "$tool" >/dev/null || tools="$tools $tool"
	done
	say here "${me%% *}" "${room:--}" "$tools"
	;;
esac
