# The other machine's side of one connection, run by its bash. `remote.rs` puts the
# values in front: MARK DO ROOT PROJECT ID and, by what is asked, more. Whatever
# comes before the first marked line is a login message of that machine.
say() {
	local IFS=' '
	printf '\n%s %s\n' "$MARK" "$*"
}
no() {
	local IFS=' '
	say no "$*"
	exit 0
}
place() { case $1 in "~" | "~/"*) printf '%s' "$HOME${1#\~}" ;; *) printf '%s' "$1" ;; esac }
base=$(place "$ROOT")/.oms
home=$base/$PROJECT
run=$home/runs/$ID
me="${HOSTNAME:-$(hostname)} $(cat /proc/sys/kernel/random/boot_id 2>/dev/null)"

# Made by whoever comes first, the one that starts the command or the one that
# looks for it. So a start that is still on its way cannot happen after "never".
claim() {
	(umask 077 && mkdir -p "$home/runs" "$home/trees") || no "cannot write to $home"
	(umask 077 && mkdir "$run") 2>/dev/null
}

# A copy may take another run when every run that used it has ended and its output
# was read on the workstation (DONE), and no file differs from the commit or is new.
# What Git ignores, such as build caches, stays for the next run, as in any checkout, and so
# do the logs that Slurm named after those jobs: no other job writes to one.
free() {
	local words one job logs=()
	[ ! -L "$1" ] && [ "$(git -C "$1" rev-parse HEAD 2>/dev/null)" = "$COMMIT" ] && ! busy "$1" || return 1
	while IFS= read -r one; do
		job=$(cat "${one%/tree}/slurm" 2>/dev/null)
		case $job in '' | *[!0-9]*) ;; *) logs+=(":(exclude,glob)**/slurm-$job.out" ":(exclude,glob)**/slurm-${job}_[0-9]*.out") ;; esac
	done < <(users "$1")
	words=$(changes "$1" -- . "${logs[@]}" 2>&1) && [ -z "$words" ]
}
# What differs from the commit, also where the user's settings would hide new files.
# A minute at most.
changes() {
	GIT_OPTIONAL_LOCKS=0 timeout 60 git -c core.fsmonitor=false -c status.showUntrackedFiles=normal \
		-C "$1" status --porcelain --untracked-files=normal "${@:2}"
}
# The runs that name this copy or a directory in it, of every project: a run with
# --in may name one too. One that cannot be read counts as one of them.
users() {
	local phys one line
	phys=$(cd "$1" 2>/dev/null && pwd -P) || phys=$1
	for one in "$base"/*/runs/*/tree; do
		[ -e "$one" ] || continue
		# Emptied by a power loss, which ended the command too.
		[ -s "$one" ] || ! (run=${one%/tree} && [ ! -s "$run/slurm" ] && anew) || continue
		line=
		{ IFS= read -r line || [ -n "$line" ]; } 2>/dev/null <"$one" || line=$1
		case $line in "$1" | "$1"/* | "$phys" | "$phys"/*) printf '%s\n' "$one" ;; esac
	done
}
busy() {
	local one
	while IFS= read -r one; do
		one=${one%/tree}
		case " $DONE " in *" ${one##*/} "*) ;; *) return 0 ;; esac
		# What it made of another dataset may lie there, ignored by Git.
		[ -z "$SET" ] || [ ! -s "$one/set" ] || [ "$(cat "$one/set")" = "$SET" ] || return 0
		[ ! -s "$one/slurm" ] || started
		[ ! -s "$one/slurm" ] || slurmed
		reran "$one"
		[ $? = 1 ] || return 0
		[ ! -e "$one/exit" ] || continue
		# What Slurm did not take never ran.
		[ -s "$one/slurm" ] || [ ! -s "$one/refused" ] || continue
		# A job ends with no exit code there: it has ended when Slurm no longer has it.
		[ -s "$one/slurm" ] && slurmed && [ "$(how "$one")" = job ] || return 0
	done < <(users "$1")
	return 1
}
# The user's jobs that Slurm has, as `ID STATE SUBMIT REASON DIRECTORY` lines, asked once
# per connection: also those that ended a few minutes ago (MinJobAge), with the time of
# their latest submit, which the accounting may name only later. Not read, every job
# counts as one that may still run.
slurmed() {
	[ -z "$jobs_asked" ] || return 0
	jobs_asked=1
	jobs_now=$(quiet squeue --me -a -h -t all -o '%i %T %V %r %Z') && jobs_known=1
	return 0
}
# Without this number nothing there stops the job or keeps its copy.
numbered() {
	printf '%s' "$1" >"$run/slurm"
	keep
	say job "$1"
}
# After a submission whose answer never came: the job, if Slurm shows exactly one that can
# only be it. That one is on hold, as OMS submits them, in the copy OMS made for this run,
# not older than the submission and not the job of another run. Otherwise it says what
# stands against it: `none` only if no job of the user, wherever it is, may be it. Ten
# seconds and five minutes are for clocks that differ. Nothing is submitted here.
taken() {
	local one job state at reason dir phys since claimed=' ' mine= maybe=
	# What was asked before the submission does not count.
	jobs_asked= jobs_known=
	slurmed
	since=$(stat -c %Y "$run/trying" 2>/dev/null)
	[ -n "$jobs_known" ] && [ -n "$since" ] || {
		say lost
		return
	}
	phys=$(cd "$tree" 2>/dev/null && pwd -P) || phys=$tree
	for one in "$base"/*/runs/*/slurm; do
		job=
		{ read -r job; } 2>/dev/null <"$one"
		claimed+="$job "
	done
	while read -r job state at reason dir; do
		[ -n "$job" ] || continue
		# A task of an array and a part of a heterogeneous job have the number of the whole.
		job=${job%%[_+]*}
		case $claimed in *" $job "*) continue ;; esac
		[[ $job =~ ^[0-9]+$ && $at =~ ^[0-9]+$ ]] || {
			maybe=1
			continue
		}
		[ "$at" -ge $((since - 300)) ] || continue
		maybe=1
		case $dir/ in "$tree"/* | "$phys"/*) ;; *) continue ;; esac
		[ "$state $reason" = "PENDING JobHeldUser" ] && [ "$at" -ge $((since - 10)) ] || continue
		if [ "${mine:-$job}" = "$job" ]; then mine=$job; else mine=several; fi
	done < <(printf '%s\n' "$jobs_now")
	if [ -n "$mine" ] && [ "$mine" != several ] && [ -z "$IN" ]; then
		numbered "$mine"
	elif [ -n "$maybe" ]; then
		say lost many
	elif abroad; then
		say lost abroad
	elif [ $(($(date +%s) - since)) -lt 300 ]; then
		say lost early
	else
		say lost none
	fi
}
# Whether the job may be on another cluster, by its options, the setup or the first lines
# of its script. This cluster cannot say then that there is none.
abroad() {
	local one
	grep -qE -e "(^|[[:space:]\"'])(-M|--clu)|_CLUSTERS=" "$run/job" && return
	set -f
	for one in $(cat "$run/job"); do
		[ ! -f "$tree/$SUB/$one" ] || one=$tree/$SUB/$one
		[ ! -f "$one" ] || head -c 65536 "$one"
	done 2>/dev/null | grep -aqE -e '^#SBATCH[[:space:]](.*[[:space:]])?(-M|--clu)'
}
# A full disk is said before a copy is begun, not in the middle of one.
room() {
	local need free
	need=$(git -C "$1" ls-tree -r -l --full-tree "$COMMIT" 2>/dev/null | awk '$4 ~ /^[0-9]+$/ { n += $4 } END { print int(n / 1024) + 1 }')
	free=$(df -Pk "$home/trees" 2>/dev/null | awk 'NR == 2 { print $4 }')
	[[ ! $free =~ ^[0-9]+$ ]] || [ "${need:-0}" -le "$free" ] ||
		no "the disk there is full: $home/trees has $((free >> 10)) MB free, and this commit needs $(((need >> 10) + 1)) MB; \`oms cleanup\` shows what may go"
}
# What a failed copy left: its directory was not there before. Only under the lock
# is it surely not another start's copy.
unmade() {
	command -v flock >/dev/null && flock -n 9 2>/dev/null || return 0
	[ ! -e "$tree" ] || rm -rf -- "$tree"
	git -C "$1" worktree prune 2>/dev/null
}
# A start that fails after its run named its copy does not keep that copy for ever.
unused() {
	rm -f "$run/tree"
	no "$@"
}

# A placement probe must look in the very copy a start would choose, not
# another one of this commit that is in use or comes later in the search.
next_tree() {
	local at=1
	tree=$home/trees/${COMMIT:0:12}
	while { [ -e "$tree" ] || [ -L "$tree" ]; } && ! free "$tree"; do
		[ "$at" -lt 1024 ] || no "too many copies of this commit"
		at=$((at + 1))
		tree=$home/trees/${COMMIT:0:12}-$at
	done
}

# An object or a ref that a power loss emptied would refuse every push from now on. In the
# place of one none is ever empty, and one on its way there has another name.
empties() {
	emptied=$(find "$repo"/{HEAD,objects,refs} -type f -size 0 ! -name 'tmp_*' ! -name '*.lock' -print -delete 2>/dev/null)
}
# The workstation is asked to push the commit, and to come again.
need() {
	# Git before 2.36 does not know core.fsync, and lets it be.
	words=$(git init -q --bare "$repo" 2>&1 && git -C "$repo" config receive.shallowUpdate true 2>&1 &&
		git -C "$repo" config core.fsync all 2>&1) ||
		no "cannot make $repo: $words"
	# A commit that is left may lack one of them. Without its name the push brings all again.
	[ -z "$emptied" ] || git -C "$repo" for-each-ref --format='delete %(refname)' refs/oms |
		git -C "$repo" update-ref --stdin 2>/dev/null
	say need "$repo"
	exit 0
}
prepare() {
	if [ -n "$IN" ]; then
		tree=$(place "$IN")
		cd "$tree" 2>/dev/null || no "there is no directory $tree"
		# As it really is: a link to a copy of OMS names that copy.
		tree=$(pwd -P) changed=0
		rev=$(git rev-parse HEAD 2>/dev/null) || rev=-
		[ "$rev" = - ] || changed=$(GIT_OPTIONAL_LOCKS=0 git status --porcelain 2>/dev/null | wc -l)
		return
	fi
	command -v git >/dev/null || no "git is not installed there"
	repo=$home/repo.git
	(umask 077 && mkdir -p "$home/trees") && exec 9>"$home/lock" || no "cannot write to $home"
	# Two starts at once would make the same repository and the same directory. Some
	# file systems have no locks (Lustre by default); only 1 says that another has it.
	if command -v flock >/dev/null; then
		flock -w 5 9 2>/dev/null
		[ $? != 1 ] || {
			say note "waits for another start that prepares its copy"
			flock -w 900 9
			[ $? != 1 ] || no "another start is still preparing its copy"
		}
	fi
	git -C "$repo" cat-file -e "$COMMIT^{commit}" 2>/dev/null || {
		empties
		need
	}
	next_tree
	[ -e "$tree" ] || room "$repo"
	# -f: whoever deleted a copy by hand did not tell Git.
	[ -e "$tree" ] || words=$(GIT_LFS_SKIP_SMUDGE=1 git -C "$repo" worktree add -f -q --detach "$tree" "$COMMIT" 2>&1) ||
		{
			unmade "$repo"
			empties
			[ -z "$emptied" ] || need
			no "cannot make a working copy in $home/trees: $(printf '%s' "$words" | tail -n 3 | tr '\n' ' ')"
		}
	# As Slurm names the directory of a job, which passes through no link.
	tree=$(cd "$tree" && pwd -P) || no "cannot enter $tree"
	rev=$COMMIT changed=0
}

# On disk, and not only in memory: a power loss would leave these files with nothing
# in them, and a script of nothing ends well. The whole file system at once takes
# less than file by file. A disk that needs longer is left behind, as it may never
# answer. `sync` before coreutils 8.24 knows no -f.
keep() {
	# Shorter than `lost` waits for a command to begin.
	read -r -t 15 _ < <(
		exec 2>/dev/null
		sync -f "$run" || sync
		echo
	) || say note "the disk there takes long to write: a power loss there now could leave empty files"
}

# Into the directory where it runs, with all that is known about it written down.
enter() {
	local version='' wanted=${SET#*@}
	if [ -n "$SET" ]; then
		SET_PATH=$(place "$SET_PATH")
		[ -r "$SET_PATH" ] || no "$SET is not at $SET_PATH there, or cannot be read"
		version=$(version_of "$SET_PATH")
		[ -n "$version" ] || [ ! -e "$SET_PATH/VERSION" ] ||
			no "$SET_PATH/VERSION there names no version, or cannot be read"
		[ -z "$version" ] || [ "${version#v}" = "${wanted#v}" ] ||
			no "$SET_PATH there says it is version $version, not $SET"
		export OMS_DATASET=$SET_PATH OMS_DATASET_ID=$SET
		export OMS_DATASET_CHECK=unchecked
		[ -z "$version" ] || export OMS_DATASET_CHECK=checked
	fi
	prepare
	claim || no "this run was given up before it started"
	# Preserve the workstation's relative directory, even if login files change cwd.
	# No component of a copied path may lead out through a symlink.
	local rest=$SUB part
	cd -P -- "$tree" || unused "cannot enter $tree"
	while [ -n "$rest" ]; do
		part=${rest%%/*}
		case $rest in */*) rest=${rest#*/} ;; *) rest= ;; esac
		case $part in .) continue ;; '' | ..) unused "invalid project subdirectory" ;; esac
		[ ! -L "$part" ] && { [ -d "$part" ] || mkdir -- "$part"; } && cd -P -- "./$part" || unused "cannot enter $tree/$SUB"
		case $PWD in "$tree"/*) ;; *) unused "outside the project directory" ;; esac
	done
	(umask 077 && mkdir "$run/tmp") || unused "cannot make temporary directory for $ID"
	# Whoever follows it later hears that the version was compared.
	[ -z "$version" ] || : >"$run/checked"
	# The job says first that it was reached: login files can end the shell before it.
	printf '%s\n' "$me" >"$run/host" &&
		printf '%s' "$tree" >"$run/tree" &&
		printf '%s' "$SUB" >"$run/sub" &&
		printf '%s' "$SET" >"$run/set" &&
		printf '%s' "$rev $changed" >"$run/code" &&
		printf ': >%q\ncd -P -- %q && [ "$PWD" = %q ] || exit 126\nexport OMS_PROJECT_ROOT=%q OMS_ARTIFACTS=%q TMPDIR=%q TMP=%q TEMP=%q\n%s\n' \
			"$run/began" "$PWD" "$PWD" "$tree" "$tree/artifacts" "$run/tmp" "$run/tmp" "$run/tmp" "$JOB" >"$run/job" || unused "cannot write to $run"
	# Where times are whole seconds, what it writes at once would seem to be from before.
	case $(stat -c %y "$run/tree") in *.000000000*) sleep 1 ;; esac
	# Until here no cleanup can take the copy: its run says now that it uses it.
	exec 9>&-
	export OMS_RUN=$ID
	[ -z "$DATA" ] || export OMS_DATA=$(place "$DATA")
	[ -z "$SCRATCH" ] || export OMS_SCRATCH=$(place "$SCRATCH")
}

unreached="the login files of this machine ended the shell before the command; \$OMS_RUN is set when OMS asks, so they can let it pass"

start() {
	command -v setsid >/dev/null && [ -r "/proc/$$/stat" ] || no "only Linux with setsid can run commands"
	enter
	keep
	# Its own session, so it outlives this connection. It begins only if it can be found again.
	setsid bash -c 'why=$1
		read -r line <"/proc/$$/stat"
		set -- ${line##*) }
		echo "$$ ${20}" >"$0/pid" && [ -s "$0/pid" ] || exit
		bash -l "$0/job" >"$0/out" 2>&1
		code=$?
		[ -e "$0/began" ] || { echo "oms: $why" >>"$0/out"; code=126; }
		echo "$code" >"$0/exit.new"
		mv "$0/exit.new" "$0/exit"' "$run" "$unreached" </dev/null >/dev/null 2>&1 &
}

# The session of the command, which has the number of its first process, and when
# that one started: numbers are used again. Nothing else may ever get a signal.
group() {
	group='' since=''
	read -r group since 2>/dev/null <"$run/pid"
	[[ $group =~ ^[0-9]+$ && $since =~ ^[0-9]+$ ]] && [ "$group" -gt 1 ]
}
# Every process of it, also those that made a group of their own, as `timeout` does.
members() {
	local stat line
	for stat in /proc/[0-9]*/stat; do
		{ read -r line <"$stat"; } 2>/dev/null || continue
		set -- ${line##*) }
		[ "$4" = "$group" ] && [ "$1" != Z ] && stat=${stat#/proc/} && echo "${stat%/stat}"
	done
}
alive() {
	local line
	if { read -r line <"/proc/$group/stat"; } 2>/dev/null; then
		set -- ${line##*) }
		[ "${20}" = "$since" ] || return 1
		[ "$1" = Z ] || return 0
	fi
	[ -n "$(members)" ]
}
end() { kill "-$1" $(members) 2>/dev/null; }

# Nothing of it is alive and it left no exit code. On another login node of the
# same cluster nobody can tell.
elsewhere() { [ "$(cat "$run/host" 2>/dev/null)" != "$me" ]; }
# The same machine, started anew. What it had written just before a power loss is empty.
anew() {
	elsewhere || return
	[ "$(cut -d' ' -f1 "$run/host" 2>/dev/null)" != "${me%% *}" ] || return 0
	[ -e "$run/host" ] && [ ! -s "$run/host" ] &&
		[ "$(stat -c %Y "$run/host")" -lt "$(sed -n 's/^btime //p' /proc/stat)" ]
}
lost() {
	if elsewhere; then
		anew || return 1
	elif ! group; then
		[ $((SECONDS - began)) -gt 20 ] || return 1
	elif alive; then
		return 1
	fi
	# Whoever ended it may not have come to say so: it ended then, not now.
	[ ! -e "$run/stopped" ] || { echo 143 >"$run/exit" && touch -r "$run/stopped" "$run/exit"; }
	[ ! -e "$run/exit" ]
}
# When it began and ended, by this machine's clock; - for what left no trace.
times() {
	local name
	for name in began exit; do stat -c %Y "$run/$name" 2>/dev/null || echo -; done
}
report() {
	[ ! -e "$run/checked" ] || say checked
	say at "$(cat "$run/code")" "$(cut -d' ' -f1 "$run/host")" "$tree"
}

report_end() {
	[ ! -e "$run/stopped" ] || say stopped
	say ran $(times)
	say end "$(cat "$run/exit")"
}

follow() {
	began=$SECONDS
	at=$FROM
	turn=0
	while :; do
		ended=
		[ ! -e "$run/exit" ] || ended=1
		size=0
		[ ! -e "$run/out" ] || size=$(wc -c <"$run/out")
		if [ "$size" -gt "$at" ]; then
			tail -c "+$((at + 1))" "$run/out" | head -c "$((size - at))"
			at=$size
		elif [ -n "$ended" ]; then
			report_end
			return
		elif lost; then
			say lost
			return
		else
			# A word now and then: without a listener it ends this script.
			[ $((turn = (turn + 1) % 60)) != 0 ] || say still
			sleep 0.5
		fi
	done
}

# What is begun is finished also when nobody listens any more. Children get the
# signals as usual.
finish() { trap : PIPE HUP; }

refuse() {
	printf '%s' "$*" >"$run/refused"
	say refused "$*"
}

# Slurm before 20.11 knows no `--me`, and ends no field with a byte of ours. There
# functions stand for its programs: they give each field a width and cut the rows by it.
oms_old() {
	[[ $(squeue --version 2>/dev/null) =~ ([0-9]+)\.([0-9]+) ]] || return 0
	export OMS_SLURM=$((10#${BASH_REMATCH[1]}${BASH_REMATCH[2]}))
	((OMS_SLURM < 2011)) || return 0
	squeue() { oms_cut squeue "$@"; }
	sinfo() { oms_cut sinfo "$@"; }
	export -f oms_cut squeue sinfo
}
oms_cut() {
	local tool=$1 args=() wide= one
	shift
	for one; do
		case $one in
		--me) args+=(-u "$(id -un)") && continue ;;
		*:0$'\037'*)
			one=${one//:0$'\037'/:600} wide=1
			((OMS_SLURM >= 2002)) || one=${one/HetJobID/PackJobID}
			;;
		esac
		args+=("$one")
	done
	if [ -z "$wide" ]; then
		command "$tool" "${args[@]}"
		return
	fi
	command "$tool" "${args[@]}" | LC_ALL=C awk '{
		row = ""
		for (at = 1; at <= length($0); at += 600) {
			one = substr($0, at, 600)
			sub(/ +$/, "", one)
			row = row one "\037"
		}
		print row
	}'
	return "${PIPESTATUS[0]}"
}
# One answer of Slurm: rows of fields that end with the byte 0x1f, or the words of
# a program that failed. It is found as `sbatch` is, by the login files and `setup`.
# What those print, and their settings that filter or reformat, stay out.
quiet() {
	local all code
	# Every user can read a command line there, and only its owner the environment.
	all=$(set -o pipefail; OMS_RUN=$ID SETUP=$SETUP OMS_OLD=$(declare -f oms_old oms_cut) timeout 60 bash -lc 'eval "$SETUP"
		unset SETUP SLURM_CLUSTERS "${!SQUEUE_@}" "${!SACCT_@}" "${!SINFO_@}"
		export SLURM_TIME_FORMAT=%s
		printf "\036"
		case $1 in squeue | bash) eval "$OMS_OLD"; oms_old ;; esac
		if declare -F "$1" >/dev/null; then "$@"; else unset OMS_OLD; exec "$@"; fi' oms "$@" 2>&1 | head -c 4194305)
	code=$?
	case $all in
	*$'\036'*) printf '%s' "${all#*$'\036'}" ;;
	*)
		[ $code != 124 ] || unreached="the login files or \`setup\` of this machine took more than a minute"
		printf '%s' "$unreached${all:+ ($all)}"
		code=1
		;;
	esac
	return $code
}
fields() {
	local all='' name
	for name; do all+=$name:0$'\x1f',; done
	printf '%s' "${all%,}"
}
# Says how `sinfo` ended, then its rows and, after the byte 0x1d, the partitions'
# settings. A hanging `sinfo` must not take the rest along.
nodes() {
	local rows code
	rows=$(quiet bash -c 'timeout -k 1 8 bash -c "sinfo --noheader -N -O \"\$1\"" oms "$1" || exit
		printf "\035\n"
		timeout -k 1 8 scontrol show partition -o 2>/dev/null
		exit 0' oms "$(fields Partition Available StateLong CPUsState Memory AllocMem Gres GresUsed Time NodeHost)")
	code=$?
	case $rows in *$'\035'*) code=0 ;; esac
	say sinfo $code
	say nodes
	printf '%s\n' "$rows"
}
# As a command there finds it, after the login files and the setup. On a cluster also
# what the user may be charged to, on this one of all that share its accounting.
software() {
	quiet bash -c 'printf "tools\037read\n"
	for tool in git flock rsync python3 uv gcc nvcc sbatch squeue sacct; do
		path=$(command -v "$tool") || path=
		aside=
		[ -n "$path" ] || [ "$tool" != nvcc ] || [ ! -x /usr/local/cuda/bin/nvcc ] || {
			path=/usr/local/cuda/bin/nvcc
			aside=" in /usr/local/cuda/bin, not in PATH"
		}
		[ -n "$path" ] || continue
		case $tool in
		sbatch | squeue | sacct) version= ;;
		nvcc) version=$(timeout 10 "$path" --version 2>/dev/null | sed -n "s/.*release \([0-9.]*\).*/\1/p")$aside ;;
		*) version=$(timeout 10 "$tool" --version 2>/dev/null </dev/null | grep -o "[0-9][0-9]*\.[0-9][0-9.]*" | head -n 1) ;;
		esac
		printf "tool\037%s\037%s\n" "$tool" "$version"
	done
	[ -n "$2" ] && command -v sacctmgr >/dev/null || exit 0
	cluster=$(timeout 8 scontrol show config 2>/dev/null | sed -n "s/^ClusterName *= *//p")
	timeout 8 sacctmgr -n -P show assoc where user="$(id -un)" ${cluster:+cluster="$cluster"} \
		format=Account,Partition,QOS 2>/dev/null | head -n 50 |
		awk -F "|" -v s="$1" "NF == 3 { print \"account\" s \$1 s \$2 s \$3 }"' oms $'\037' "$SLURM"
	echo
}
# WHAT PATH. A file system that is gone never answers, not even a kill: it is left behind.
room_of() {
	local path state sizes= depth
	[ -n "$2" ] || return 0
	path=$(place "$2")
	IFS=$'\037' read -r -t 10 state path < <(exec 2>/dev/null
		if [ -d "$path" ]; then
			if [ -w "$path" ]; then state=writable; else state=read_only; fi
		elif [ "$1" != root ]; then
			state=missing
		else
			# Check the nearest parent without creating anything on a login node.
			for ((depth=0; depth<64; depth++)); do
				[ ! -e "$path" ] && [ ! -L "$path" ] || break
				path=$(dirname -- "$path") || exit 1
			done
			if [ -d "$path" ] && [ -w "$path" ] && [ -x "$path" ]; then state=missing
			elif [ -e "$path" ] || [ -L "$path" ]; then state=uncreatable
			else state=no_answer; fi
		fi
		printf '%s\037%s\n' "$state" "$path") || state=no_answer
	case $1:$state in *:writable | *:read_only | root:missing)
		read -r -t 10 sizes < <(exec 2>/dev/null
			df -Pk "$path" | awk 'NR == 2 { print $4 "\037" $2 }')
		;;
	esac
	fact room "$1" "$state" "${sizes:-$'\037'}"
}
# The version that a dataset names itself, in its file VERSION.
version_of() {
	timeout 10 head -c 200 "$1/VERSION" 2>/dev/null | sed -n '1{s/^ *//;s/ *$//;p;}' | tr -d '\000-\037'
}
# Each registered dataset. A file system that is gone never answers: the rest stays unsaid.
datasets() {
	local line name path version state
	while IFS= read -r -t 15 line; do printf '%s\n' "$line"; done < <(exec 2>/dev/null
		while read -r name path; do
			[ -n "$name" ] || continue
			path=$(place "$path")
			if [ -r "$path" ]; then
				version=$(version_of "$path") state=readable
				[ -n "$version" ] || [ ! -e "$path/VERSION" ] || state=nameless
				fact set "$name" "$state" "$version"
			else
				fact set "$name" missing ''
			fi
		done <<<"$SETS")
}
# With `-a` also those in a hidden partition, which otherwise look as if Slurm had lost them.
queue() {
	rows=$(quiet squeue --me -a --noheader -t all -O "$(fields ArrayJobID ArrayTaskID JobID HetJobID State \
		Partition NumNodes MaxNodes NumCPUs tres-alloc tres-per-node tres-per-job tres-per-task TimeUsed \
		TimeLimit SubmitTime StartTime EndTime AccrueTime exit_code Account Reason WorkDir StdOut StdErr Name)")
	code=$?
	say queue
	printf '%s\n' "$rows"
	[ $code = 0 ] || return $code
	# Completed allocations need their step results, even while they remain in
	# the queue. One bounded query for those and the jobs it has forgotten.
	[ -n "$JOBS" ] || return 0
	gone=$(awk -F '\037' -v ids="$JOBS" '
		$1 ~ /^[0-9]+$/ {
			listed[$1] = 1
			if ($5 == "COMPLETED") done[$1] = 1
			else if ($5 !~ /^(FAILED|TIMEOUT|OUT_OF_MEMORY|DEADLINE|REVOKED|NODE_FAIL|PREEMPTED|BOOT_FAIL|CANCELLED)$/) busy[$1] = 1
		}
		END { n=split(ids, a, " "); for (i=1;i<=n;i++) if (!listed[a[i]] || (done[a[i]] && !busy[a[i]])) printf ",%s",a[i] }' <<<"$rows")
	[ -n "$gone" ] || return 0
	if rows=$(quiet sacct -D -n -P --delimiter=$'\x1f' -j "${gone#,}" \
		-o JobID,State,Partition,NNodes,AllocCPUS,AllocTRES,Elapsed,Timelimit,Submit,Start,End,ExitCode,WorkDir,JobName,DerivedExitCode); then
		say history
	else
		# Out of reach, it cannot say that a job is forgotten. Switched off, it never will.
		case $rows in *"storage is disabled"*) return 0 ;; esac
		say blind
	fi
	printf '%s\n' "$rows"
	return 0
}

# Into `has`: the size and time of each file of `send`, by its name.
measure() {
	local at one
	has=()
	for ((at = 0; at < ${#send[@]}; at += 500)); do
		while IFS= read -r one; do
			[[ $one =~ ^([0-9]+)\ (-?[0-9]+)\ (.*)$ ]] && has[${BASH_REMATCH[3]}]="${BASH_REMATCH[1]} ${BASH_REMATCH[2]}"
		done < <(stat -L -c '%s %Y %n' -- "${send[@]:at:500}" 2>/dev/null)
	done
}

# Whether the last of the patterns that match a file lets it come. One that names a
# directory matches all below it. What the user asked for by name always comes.
wanted() {
	local pattern plain out=0
	[ -n "$MOST" ] || return 0
	for pattern in "${PATHS[@]}"; do
		plain=${pattern#\!}
		plain=${plain%/}
		while [[ $plain == ./* ]]; do plain=${plain#./}; done
		# As it matches files: any directories, or none.
		plain=${plain//\*\*\//?(*/)}
		[[ $1 == $plain || $1 == $plain/* || $1 == "${sub:+$sub/}"$plain || $1 == "${sub:+$sub/}"$plain/* ]] || continue
		out=0
		[ "${pattern:0:1}" != '!' ] || out=1
	done
	return $out
}

# Whether these hold a file that is new and that no pattern leaves out.
brings() {
	local one
	while IFS= read -r -d '' one; do
		while [[ $one == ./* ]]; do one=${one#./}; done
		while [[ $one == *//* ]]; do one=${one//\/\//\/}; done
		! wanted "$one" || return 0
	done < <(timeout 600 find -L "$@" \( -type f -o -type l \) "${since[@]}" -print0 2>/dev/null)
	return 1
}
found() {
	claim && : >"$run/never"
	[ ! -e "$run/never" ] || {
		say never
		exit 0
	}
	tree=$(cat "$run/tree" 2>/dev/null) || no "it is only just starting"
	[ -z "$tree" ] || return 0
	case $DO in follow | stop) ! anew || {
		say lost
		exit 0
	} ;;
	# `trying` is on disk before Slurm is asked.
	submitted) [ -s "$run/trying" ] || [ -s "$run/slurm" ] || ! anew || {
		refuse "it was never submitted"
		exit 0
	} ;; esac
	no "what OMS wrote about it there is empty, as after a power loss"
}

# How a run that used a copy stands: its exit code, or job (Slurm has it no more),
# refused, run, gone, elsewhere (on another computer of this cluster), or - while it
# starts. Of a job, `slurmed` must have asked Slurm before.
how() {
	local run=$1
	if [ -e "$run/exit" ]; then
		cat "$run/exit"
	elif [ -s "$run/slurm" ]; then
		# Slurm may have it again, requeued: then it is slurm-STATE. Unknown: job?.
		local id state
		id=$(cat "$run/slurm")
		# One that ended is listed for a while too: it counts as gone.
		state=$(printf '%s\n' "$jobs_now" | awk -v id="$id" \
			'$2 ~ /^(BOOT_FAIL|CANCELLED|COMPLETED|DEADLINE|FAILED|NODE_FAIL|OUT_OF_MEMORY|PREEMPTED|REVOKED|TIMEOUT)$/ { next }
			$1 == id || index($1, id "_") == 1 || index($1, id "+") == 1 { s = $2; if (s != "PENDING") exit } END { print s }')
		if [ -z "$jobs_known" ]; then
			echo 'job?'
		elif [ -n "$state" ]; then
			echo "slurm-$state"
		else
			echo job
		fi
	elif [ -s "$run/refused" ]; then
		echo refused
	elif [ ! -e "$run/pid" ] && { [ -e "$run/trying" ] || ! anew; }; then
		echo -
	elif elsewhere && ! anew; then
		echo elsewhere
	elif group && alive; then
		echo run
	else
		echo gone
	fi
}
# Why a run there keeps its copy, if it does: given how it stands and its id.
held() {
	case $1 in [0-9]* | job | refused | gone) ;; *)
		echo "a run there has not ended"
		return
		;;
	esac
	case " $DONE " in *" $2 "*) ;; *)
		echo "a run there was not read on the workstation"
		return
		;;
	esac
	[ -z "$3" ] || {
		reran "$3"
		case $? in
		0) echo "Slurm started a job there again after it was read on the workstation" ;;
		2) echo "nobody could ask the accounting whether Slurm started a job there again" ;;
		3) echo "a run there was read before OMS kept when Slurm was asked; read it again, or if its record is gone, \`oms attach $2 --forget\` lets its copy go" ;;
		esac
	}
}
# When Slurm last started each job that ended and was read on the workstation, asked
# of the accounting once. Without one, nothing ever tells.
started() {
	[ -z "$starts_asked" ] || return 0
	starts_asked=1
	local one ids=
	for one in $READ; do
		one=$(cat "$base"/*/runs/"${one%%@*}"/slurm 2>/dev/null | head -n 1)
		[[ $one =~ ^[0-9]+$ ]] && ids=$ids,$one
	done
	[ -n "$ids" ] || return 0
	if starts_now=$(quiet sacct -X -n -P -j "${ids#,}" -o JobID,Start,Submit,State); then
		starts_known=1
	else
		case $starts_now in *"storage is disabled"*) starts_known=off ;; esac
	fi
}
# Whether Slurm started the job of run $1 again after it was read on the workstation,
# as when it was requeued: then what it did since was not read. 1 for no, 2 when the
# accounting cannot say, 3 when nobody knows when what was read was asked of Slurm.
# READ names, for each run read there, when Slurm had last submitted its job then (a
# requeue submits it anew) and when Slurm was asked for what was read, both by this
# cluster's clocks, or `-`; `vouched` when the user let a read go whose time nobody
# kept. A start since then is news. The login node that is asked and the controller
# that stamps starts keep their own clocks: ten seconds to spare cover one that runs
# that far ahead. The controller names a new submit first, also of a rerun that ended
# a moment ago; until the accounting has the rerun, its latest row is the one that was
# requeued. Of a job, `slurmed` must have asked Slurm before.
reran() {
	local id=${1##*/} stamp job seen asked
	[ -s "$1/slurm" ] || return 1
	stamp=" $READ "
	case $stamp in *" $id@"*) ;; *) return 1 ;; esac
	stamp=${stamp#*" $id@"}
	stamp=${stamp%% *}
	seen=${stamp%%@*} asked=${stamp#*@}
	job=$(cat "$1/slurm")
	[[ $seen =~ ^[0-9]+$ ]] && [ -n "$jobs_known" ] && [[ $job =~ ^[0-9]+$ ]] &&
		printf '%s\n' "$jobs_now" | awk -v id="$job" -v seen="$seen" '($1 == id || index($1, id "_") == 1 || index($1, id "+") == 1) &&
			$3 ~ /^[0-9]+$/ && $3 + 0 > seen + 0 { found = 1 } END { exit !found }' && return 0
	[ "$starts_known" != off ] || return 1
	[ -n "$starts_known" ] && [[ $job =~ ^[0-9]+$ ]] || return 2
	# Requeued, and the accounting does not have the rerun yet.
	printf '%s\n' "$starts_now" | awk -F '|' -v id="$job" '$1 == id || index($1, id "_") == 1 || index($1, id "+") == 1 {
		if (!($1 in at) || $3 + 0 >= at[$1]) { at[$1] = $3 + 0; state[$1] = $4 }
	} END { for (one in state) if (state[one] ~ /^REQUEUE/) found = 1; exit !found }' && return 0
	# The latest start and submit time of any part of it.
	set -- $(printf '%s\n' "$starts_now" | awk -F '|' -v id="$job" '$1 == id || index($1, id "_") == 1 || index($1, id "+") == 1 {
		if ($2 ~ /^[0-9]+$/ && $2 + 0 > m) m = $2 + 0
		if ($3 ~ /^[0-9]+$/ && $3 + 0 > s) s = $3 + 0
	} END { print m + 0, s + 0 }')
	[[ $seen =~ ^[0-9]+$ ]] && [ "$2" != 0 ] && [ "$2" != "$seen" ] && return 0
	[ "$asked" != vouched ] || return 1
	[[ $asked =~ ^[0-9]+$ ]] || return 3
	[ "$1" != 0 ] && [ "$1" -ge $((asked - 10)) ]
}
# One copy of a project: what it is and who used it. Unless something speaks against
# it, OMS made it, no file differs from its commit or is new, and every run that used
# it has ended and was read on the workstation, it is named for removal.
copy() {
	local t=$1 name=${1##*/} own=0 head=- changed=? ignored=? size=- made=0 one state why= words phys
	phys=$(cd "$t" 2>/dev/null && pwd -P) || phys=$t
	if [ -d "$t" ] && [ ! -L "$t" ] && [[ $name =~ ^[0-9a-f]{12}(-[0-9]+)?$ ]] &&
		printf '%s\n' "$listed" | grep -qFx -e "$t" -e "$phys"; then
		own=1
		head=$(git -C "$t" rev-parse HEAD 2>/dev/null) || head=-
		made=$(stat -c %Y "$t/.git" 2>/dev/null) || made=0
		# Ignored files too: results and checkpoints often are.
		words=$(changes "$t" --ignored 2>/dev/null) && {
			changed=$(printf '%s' "$words" | grep -vc '^!! ')
			ignored=$(printf '%s' "$words" | grep -c '^!! ')
		}
		[ -z "$SIZE" ] || {
			size=$(timeout 60 du -sk -- "$t" 2>/dev/null | cut -f1)
			size=${size:-?}
		}
	fi
	say copy "$place" "$name" "$own" "$head" "$made" "$changed" "$ignored" "$size" "$t"
	[ $own = 1 ] || return 0
	while IFS= read -r one; do
		one=${one%/tree}
		[ ! -s "$one/slurm" ] || slurmed
		state=$(how "$one")
		[ ! -s "$one/slurm" ] || started
		say used "$place" "$name" "${one##*/}" "$state" "$(stat -c %Y "$one/tree" 2>/dev/null || echo 0)" "$(
			reran "$one"
			case $? in 0) echo again ;; 2) echo unknown ;; 3) echo unsure ;; esac
		)"
		why=${why:-$(held "$state" "${one##*/}" "$one")}
	done < <(users "$t")
	[ "${head:0:12}" = "${name:0:12}" ] || why="its checkout is at another commit"
	[ "$changed" = 0 ] && [ "$ignored" = 0 ] || why="files there differ from its commit or are new"
	if [ -n "$why" ]; then
		[ -z "$REMOVE" ] || say kept "$place" "$name" "$why"
	else
		going+=("$t")
	fi
}
# A copy named for removal, again and only by what is quick to learn, under the
# lock of the starts: none of them can take it meanwhile.
remove() {
	local t=$1 name=${1##*/} one why= words
	[ "$(git -C "$t" rev-parse HEAD 2>/dev/null | cut -c 1-12)" = "${name:0:12}" ] || why="its checkout is at another commit"
	while IFS= read -r one; do
		one=${one%/tree}
		[ ! -s "$one/slurm" ] || slurmed
		[ ! -s "$one/slurm" ] || started
		why=${why:-$(held "$(how "$one")" "${one##*/}" "$one")}
	done < <(users "$t")
	if [ -z "$why" ]; then
		words=$(changes "$t" --ignored 2>&1) && [ -z "$words" ] ||
			why="files there differ from its commit or are new"
	fi
	if [ -z "$why" ] && words=$(git -C "$home/repo.git" worktree remove "$t" 2>&1); then
		say removed "$place" "$name"
	else
		say kept "$place" "$name" "${why:-git: $(printf '%s' "$words" | tail -n 1)}"
	fi
}

# The login is over and this runs; what follows may take long.
say hello
case $DO in
submit)
	enter
	finish
	echo $$ >"$run/trying" && [ -s "$run/trying" ] || no "cannot write to $run"
	keep
	report
	[ ! -e "$run/refused" ] || no "this run was given up before it was submitted"
	answer=$(timeout 60 bash -l "$run/job" 2>"$run/out")
	code=$?
	# Before that byte come the login files and `setup`, which may print numbers too.
	case $code$answer in
	0*$'\036'* | 124*$'\036'*) id=${answer##*$'\036'} ;;
	*) id= ;;
	esac
	answer=${answer//$'\036'/}
	id=$(printf '%s\n' "$id" | sed -n '/^[0-9][0-9]*\(;.*\)\{0,1\}$/p' | tail -n 1)
	words=$(printf '%s\n' "$answer" | cat - "$run/out" | tail -n 5 | tr '\n' ' ')
	[ -e "$run/began" ] || {
		refuse "$unreached"
		exit 0
	}
	# In a federation every answer names the cluster, also this one.
	case $id in *\;*)
		own=$(quiet scontrol show config | sed -n 's/^ClusterName *= *//p')
		[ "${id#*;}" != "$own" ] || id=${id%%;*}
		;;
	esac
	case $id in
	*\;*)
		# Its number means nothing to the cluster that is asked about it from now on.
		quiet scancel -M "${id#*;}" "${id%%;*}" >"$run/out" && words= || words="; scancel failed: $(cat "$run/out")"
		refuse "job ${id%%;*} went to another cluster, ${id#*;}, and was cancelled there$words"
		;;
	'')
		# The controller may have taken a job although its answer came too late.
		case "$code $words" in
		124\ * | 12[89]\ * | 1[3-9][0-9]\ * | *"timed out"* | *"Zero Bytes were transmitted"* | \
			*"Message receive failure"* | *"Message send failure"* | *"Connection reset"*) taken ;;
		*) refuse "${words# }(exit code $code)" ;;
		esac
		;;
	*)
		numbered "$id"
		;;
	esac
	;;
submitted)
	found
	report
	if [ -s "$run/slurm" ]; then
		say job "$(cat "$run/slurm")"
	elif [ -s "$run/refused" ]; then
		say refused "$(cat "$run/refused")"
	elif [ ! -s "$run/trying" ] && [ -s "$run/host" ] && { anew || [ -n "$(find "$run/host" -mmin +120)" ]; }; then
		refuse "it was never submitted"
	elif ! anew && { elsewhere || [ ! -s "$run/trying" ] || kill -0 "$(cat "$run/trying")" 2>/dev/null; }; then
		no "it is only just being submitted"
	else
		SUB=$(cat "$run/sub" 2>/dev/null)
		taken
	fi
	;;
control)
	# Only a job that OMS submitted, by the number Slurm gave for it.
	found
	[ "$(cat "$run/slurm" 2>/dev/null)" = "$JOB" ] || no "that is not the job of this run"
	# The answer may be lost, and then the user hold the job, or Slurm after a restart: OMS
	# cannot tell that hold from its own. So the try is on disk before Slurm is asked, and
	# only the user makes another.
	case $HOW in *release)
		[ -z "$ALONE" ] || [ ! -e "$run/released" ] ||
			no "a release was tried before, and since then you may have put it on hold, or Slurm after a restart"
		{ : >"$run/released"; } 2>/dev/null || no "cannot write to $run"
		keep
		;;
	esac
	words=$(quiet $HOW "$JOB")
	code=$?
	# Without a last word: nobody knows whether Slurm did it.
	[ $code != 124 ] || { echo "Slurm did not answer within a minute" >&2; exit 1; }
	[ $code = 0 ] || no "$words"
	say end 0
	;;
state)
	say clock "$(date +%s)"
	for one in $RUNS; do
		run=$base/$one home=$base/${one%%/*}
		if [ -e "$run/exit" ]; then
			[ ! -e "$run/stopped" ] || say run "${one##*/}" stopped
			say run "${one##*/}" "$(cat "$run/exit")" $(times)
		elif [ -e "$run/pid" ] || anew; then
			began=$SECONDS
			if lost; then
				say run "${one##*/}" "$(cat "$run/exit" 2>/dev/null || echo lost)" $(times)
			elif ! elsewhere && group && alive; then
				say run "${one##*/}" alive $(times)
			fi
		else
			# Nobody has heard of its start for hours: from now on it cannot begin any more.
			# Where that cannot be written, nothing is said.
			case " $SETTLE " in *" $one "*) (claim >/dev/null && : >"$run/never") 2>/dev/null ;; esac
			[ ! -e "$run/never" ] || say run "${one##*/}" never
		fi
	done
	[ -z "$SLURM" ] || queue
	say end $?
	;;
mine)
	# Every job of the user, also those OMS did not submit; only read. The accounting
	# only for the last SINCE seconds.
	queue
	code=$?
	if [ $code = 0 ] && [ -n "$SINCE" ]; then
		# Slurm 19 rejects now-N. Use the cluster's clock, not the controller's.
		since=$(date -d "$SINCE seconds ago" +%FT%T) || since=now-$SINCE
		if rows=$(quiet sacct -X -n -P --delimiter=$'\x1f' -u "$(id -un)" --starttime "$since" --endtime now \
			-o JobID,State,Partition,NNodes,AllocCPUS,AllocTRES,Elapsed,Timelimit,Submit,Start,End,ExitCode,WorkDir,JobName); then
			say history
			printf '%s\n' "$rows" | tail -n 3000
		else
			case $rows in *"storage is disabled"*) say unaccounted ;; *) say blind "$(printf '%s' "$rows" | tail -n 1)" ;; esac
		fi
		[ -z "$NODES" ] || nodes
	fi
	say end $code
	;;
logs)
	# Only files named by the live queue, below this job's working directory.
	# One bad stream must not hide the other one.
	code=1
	for stream in stdout stderr; do
		file=$OUT
		[ "$stream" = stdout ] || file=$ERR
		[ -n "$file" ] || continue
		say "$stream"
		if [[ $DIR != /* || $DIR == / || $file != "$DIR"/* || ${file#"$DIR"} == *'/.'* ]]; then
			echo 'refused: not a visible file under the job directory'
		elif [ ! -e "$file" ]; then
			echo 'missing or inaccessible on this host'
		elif [ ! -f "$file" ] || [ -L "$file" ]; then
			echo 'refused: not a regular file or a link'
		elif (
			# Check and read the same open file, even if the job rotates it.
			fd=/proc/self/fd/3
			[[ -f $fd && -O $fd && $(realpath -e "$fd") == "$file" && $(stat -Lc %h "$fd") == 1 ]] || exit 1
			stat -Lc '%s bytes, modified %y' "$fd" && tail -c 32768 <&3
		) 3<"$file" 2>&1; then
			code=0
		else
			echo 'refused or unreadable: check ownership, links and read permission'
		fi
	done
	say end $code
	;;
tail)
	found
	[ -e "$FILE" ] || no "there is no $FILE"
	say file
	tail -c "$MOST" -- "$FILE" 2>&1
	say end $?
	;;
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
		report_end
		exit 0
	}
	began=$SECONDS
	if lost; then
		say lost
		exit 0
	fi
	! elsewhere || no "it runs on $(cut -d' ' -f1 "$run/host"), and this is ${me%% *}"
	group || no "it is only just starting"
	: >"$run/stopped"
	end TERM
	for _ in 1 2 3 4 5 6 7 8 9 10; do
		alive || break
		sleep 0.5
	done
	for _ in 1 2 3 4 5 6 7 8 9 10; do
		alive || break
		end KILL
		sleep 0.1
	done
	! alive || no "some of it cannot be ended: $(members | tr '\n' ' ')"
	[ -e "$run/exit" ] || echo 143 >"$run/exit"
	report_end
	;;
get)
	found
	cd "$tree" 2>/dev/null || no "$tree is gone"
	later=() along=()
	while IFS= read -r one; do
		one=${one%/tree}
		[ "$one" != "$run" ] && [ ! -e "$one/refused" ] || continue
		if [ "$one/tree" -nt "$run/tree" ]; then
			later+=("${one##*/}")
		elif [ ! -e "$one/exit" ] || [ "$one/exit" -nt "$run/tree" ]; then
			# It may not have ended when this one began. Of a copy that OMS made, `free` knew
			# that it had; of a job there is no file that says so, and the workstation knows.
			case $tree in "$(cd "$home" && pwd -P)"/trees/*) ;; *) along+=("${one##*/}") ;; esac
		fi
	done < <(users "$tree")
	later+=("${along[@]}")
	[ ${#later[@]} = 0 ] || say later "${later[@]:0:20}"
	sub=$(cat "$run/sub" 2>/dev/null)
	# Patterns, with no splitting at spaces: from where it ran, then from the top.
	IFS=
	shopt -s nullglob globstar
	roots=() since=()
	# What comes by itself, MOST bytes of it, begins with the log. Of the rest only what
	# changed since the run got its copy: the others are of the commit or an earlier run.
	if [ -n "$MOST" ]; then
		since=(-newercm "$run/tree")
		[ -s "$run/slurm" ] || LOGS=$run/out
		while read -r one; do
			if [ -f "$one" ]; then roots+=("$one"); elif [ -n "$one" ] && [ ! -e "$one" ]; then say bad absent "$one"; fi
		done < <(printf '%s\n' "$LOGS")
	fi
	for pattern in "${PATHS[@]}"; do
		[ -z "$MOST" ] || [ "${pattern:0:1}" != '!' ] || continue
		for dir in "./${sub:+$sub/}" ./; do
			case $pattern in /*) dir= ;; esac
			hits=("$dir$pattern")
			[ -e "$hits" ] || [ -L "$hits" ] || hits=("$dir"$pattern)
			[ ! -e "$hits" ] && [ ! -L "$hits" ] || break
			hits=()
		done
		if [ ${#hits[@]} = 0 ]; then
			[ -n "$MOST" ] || no "nothing there matches $pattern"
			[ -z "$STRICT" ] || say bad "$STRICT" "$pattern"
		fi
		roots+=("${hits[@]}")
		[ ${#roots[@]} -le "$FILES" ] || no "more than $FILES files there match"
		[ -z "$STRICT" ] || [ ${#hits[@]} = 0 ] ||
			brings "${hits[@]}" || say bad "$STRICT" "$pattern"
	done
	unset IFS
	# `find` would take no root for all that is here.
	[ ${#roots[@]} != 0 ] || {
		say end 0
		exit 0
	}
	# Names from the top, or whole ones, each once. After an empty one comes how `find`
	# ended and what it said.
	declare -A seen had has sent
	send=() count=0 code= words=
	while IFS= read -r -d '' one; do
		[ -n "$one" ] || {
			IFS= read -r -d '' code
			IFS= read -r -d '' words
			break
		}
		while [[ $one == ./* ]]; do one=${one#./}; done
		while [[ $one == *//* ]]; do one=${one//\/\//\/}; done
		[ -n "$one" ] && [ -z "${seen[$one]}" ] && wanted "$one" || continue
		seen[$one]=1
		if [[ $one == *[[:cntrl:]]* ]]; then
			say bad name "$(printf %q "$one")"
		elif [ ! -e "$one" ]; then
			say bad dangling "$one"
		elif [ ! -r "$one" ]; then
			say bad unreadable "$one"
		else
			send+=("$one")
		fi
		count=$((count + 1))
		[ $count -le "$FILES" ] || no "more than $FILES files there match"
	done < <(
		{ words=$(LC_ALL=C timeout 600 find -L "${roots[@]}" \( -type f -o -type l \) "${since[@]}" -print0 2>&1 >&3); } 3>&1
		printf '\0%s\0%s\0' $? "$words"
	)
	case $code in
	0 | 1) ;;
	124) no "listing the files there took more than 10 minutes" ;;
	*) no "\`find\` cannot list the files there (exit code $code)" ;;
	esac
	# What it could not enter. A link back to a directory above it hides no file.
	while IFS= read -r one; do
		case $one in '' | *"File system loop detected"*) continue ;; esac
		[[ $one =~ ^find:\ \'(\./)*(.*)\':\ [^:]*$ ]] && one=${BASH_REMATCH[2]}
		wanted "$one" || continue
		say bad unreadable "$one"
		count=$((count + 1))
		[ $count -le "$FILES" ] || no "more than $FILES files there match"
	done < <(printf '%s\n' "$words")
	[ $count != 0 ] || [ -n "$MOST" ] || no "there is no file in what matches"
	while IFS= read -r one; do
		[[ $one =~ ^([0-9]+\ -?[0-9]+\ [0-9-]+)\ (.*)$ ]] && had[${BASH_REMATCH[2]}]=${BASH_REMATCH[1]}
	done < <(printf '%s\n' "$HAVE")
	measure
	# Small evidence must not be crowded out by a log or checkpoint.
	declare -A necessary
	while IFS= read -r one; do
		[ -z "$one" ] || necessary[${sub:+$sub/}$one]=1
	done < <(printf '%s\n' "$REQUIRED")
	first=() reports=() other=()
	for one in "${send[@]}"; do
		if [ -n "$MOST" ] && [ -n "${necessary[$one]}" ]; then
			first+=("$one")
		elif [ -n "$MOST" ] && [[ $one == *.json || $one == *.err || $one == *.csv ]] && [ "${has[$one]%% *}" -le 1048576 ]; then
			reports+=("$one")
		else
			other+=("$one")
		fi
	done
	listed=("${first[@]}" "${reports[@]}" "${other[@]}") send=() offsets=() need=0 left=${MOST:-0}
	for one in "${listed[@]}"; do
		now=${has[$one]} old=${had[$one]} offset=0
		case $old in
		*" -")
			# What came whole is not sent again, whatever is there now.
			if [ "$old" = "$now -" ]; then say same "$one"; else say differs "$one"; fi
			left=$((left - ${old%% *}))
			continue
			;;
		"$now "*) offset=${old##* } ;;
		esac
		[ -n "$now" ] || {
			say bad unreadable "$one"
			continue
		}
		[ -z "$MOST" ] || [ "${now% *}" -le "$left" ] || {
			say stays "$now" "$one"
			continue
		}
		left=$((left - ${now% *}))
		send+=("$one") offsets+=("$offset") sent[$one]=$now
		need=$((need + ${now% *} - offset))
	done
	[ "$need" -le "$ROOM" ] || no "$(((need >> 20) + 1)) MB are to come, and the disk here has room for $((ROOM >> 20)) MB"
	sums=()
	for at in "${!send[@]}"; do
		one=${send[at]} offset=${offsets[at]}
		size=${sent[$one]% *}
		say file ${sent[$one]} "$offset" "$one"
		[ "$offset" -ge "$size" ] || tail -c "+$((offset + 1))" -- "$one" | head -c "$((size - offset))"
	done
	# From `/`, where no setting of a repository counts.
	at=0
	while IFS= read -r one; do
		sums[at]=$one
		at=$((at + 1))
	done < <(for one in "${send[@]}"; do
		[ "${one:0:1}" = / ] || one=$PWD/$one
		printf '%s\n' "$one"
	done | git -C / hash-object --no-filters --stdin-paths 2>/dev/null)
	measure
	for at in "${!send[@]}"; do
		one=${send[at]}
		id=${sums[at]:--}
		[ "${sent[$one]}" = "${has[$one]}" ] || id=changed
		say sum "$id" "$one"
	done
	say end 0
	;;
build_cache)
	# Only an observation. Never create, lock, reserve or fetch a copy.
	command -v git >/dev/null || no "git is not installed there"
	[ ! -L "$home" ] && [ ! -L "$home/trees" ] || no "linked copy storage"
	next_tree
	file=$tree
	IFS=/ read -r -a parts <<<"$MARKER"
	for part in "${parts[@]}"; do
		file=$file/$part
		[ ! -L "$file" ] || { say end 1; exit 0; }
	done
	if [ -f "$file" ] && [ -s "$file" ] && [ -r "$file" ] &&
		git -C "$tree" check-ignore -q -- "./$MARKER" 2>/dev/null; then
		say end 0
	else
		say end 1
	fi
	;;
storage)
	command -v git >/dev/null || no "git is not installed there"
	# A removal that has begun ends as it should, also when nobody listens any more.
	[ -z "$REMOVE" ] || finish
	for home in "$base"/*/; do
		home=${home%/} going=()
		place=${home##*/}
		[ -d "$home/trees" ] || continue
		[ -z "$WANT" ] || case $place in "$WANT"-????????) ;; *) continue ;; esac
		listed=$(git -C "$home/repo.git" worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p')
		for t in "$home"/trees/*; do
			[ ! -e "$t" ] && [ ! -L "$t" ] || copy "$t"
		done
		[ -n "$REMOVE" ] && [ ${#going[@]} != 0 ] || continue
		# The lock of the starts, only for the removal itself.
		nolock=
		if ! command -v flock >/dev/null || ! exec 8>"$home/lock"; then
			nolock="no lock can be taken there, so nothing is removed"
		else
			flock -n 8 2>/dev/null
			case $? in
			0) ;;
			1)
				say note "waits for a start of $place"
				flock -w 60 8 2>/dev/null || nolock="a start held its lock for a minute"
				;;
			*) nolock="this file system has no locks, so nothing is removed" ;;
			esac
		fi
		for t in "${going[@]}"; do
			if [ -n "$nolock" ]; then
				say kept "$place" "${t##*/}" "$nolock"
			else
				remove "$t"
			fi
		done
		exec 8>&-
	done
	say end 0
	;;
look)
	say here "${me%% *}"
	say facts
	hardware
	software
	room_of root "$base"
	room_of data "$DATA"
	room_of scratch "$SCRATCH"
	datasets
	{ graphics; reservations; } | judge
	[ -z "$SLURM" ] || nodes
	say end 0
	;;
esac
