#!/bin/sh
# A stand-in for Slurm's programs, by the name it is called with. ~/slurm/N holds one
# job: state, reason, GPUs, time limit, exit code, one a line. A job with a file
# N.gone is known to the accounting only. fail.squeue makes squeue say what is in it.
# A seventh line `other` makes it a job of another user; a file N_T is task T of
# array N. With N.bare the accounting names no GPU of it. An eighth line is when it
# was submitted. With scancel.later a cancel takes effect only later. `squeue -o`
# names only jobs that wait or run, as Slurm does without -t, and with `-t all` also
# those that ended, with their submit time, reason and directory. `sbatch --late` makes the
# job and `--slow` does not, and both say that the answer took too long.
# N.errors names the file of its errors when it has one of its own. With N.hidden its partition
# is hidden, so that only `squeue -a` names it. N.accrued says since when Slurm counts its wait.
# N.start says when it last started and
# N.end when it ended, or what Slurm expects of both; N.lag holds the submit time and state that
# the accounting still names, as before it has recorded a rerun.
# With `version` it is an old one, which knows neither `--me`, HetJobID nor a separator of
# fields, and prints them in columns of the width that was asked for.
cd "$HOME/slurm" || exit 1
[ "$1" != --version ] || { cat version 2>/dev/null || echo "slurm-wlm 23.11.4"; exit; }
case ${0##*/} in squeue | sinfo)
	if [ -f version ] && [ -z "$columns" ]; then
		case " $* " in *" --me "* | *HetJobID* | *"$(printf '\037')"*) echo "${0##*/}: error: Unrecognized option" >&2; exit 1 ;; esac
		columns=1 "$0" "$@" | awk -F '\037' 'NF > 1 { for (i = 1; i < NF; i++) printf "%-600s", $i; print ""; next } { print }'
		exit
	fi ;;
esac
echo "${0##*/} $*" | tr '\037\n' '~ ' | cut -c 1-300 >>calls
[ ! -f "fail.${0##*/}" ] || { cat "fail.${0##*/}"; exit 1; }
row() {
	owner= submitted=
	{ read -r state; read -r reason; read -r gpus; read -r limit; read -r code; read -r dir; read -r owner; read -r submitted; } <"$1"
	submitted=${submitted:-1797000000}
	started=$(cat "$1.start" 2>/dev/null || echo Unknown) ended=$(cat "$1.end" 2>/dev/null || echo Unknown)
	tres=cpu=2,mem=1G,node=1,billing=2,gres/gpu=$gpus,gres/gpu:a100=$gpus
}
case ${0##*/} in
sbatch)
	if [ -f capture ]; then
		printf '%s\n' "$OLDPWD" "$OMS_PROJECT_ROOT" "$OMS_ARTIFACTS" "$TMPDIR" "$OMS_DATASET" >layout
		for a; do case $a in
		--wrap=*) printf '%s\n' "${a#*=}" >payload ;;
		/*) [ ! -f "$a" ] || cp -- "$a" payload ;;
		esac done
	fi
	gpus=0 limit=UNLIMITED where= late= dir=$(cd "$OLDPWD" && pwd -P)
	for a; do case $a in --gpus=*) gpus=${a#*=} ;; --time=*) limit=${a#*=} ;; --clusters=*) where=";${a#*=}" ;; --chdir=*) dir=${a#*=} ;; --slow | --late) late=$a ;; --broken) echo "sbatch: error: no such partition" >&2; exit 1 ;; esac done
	id=$(($(ls | grep -c '^[0-9]*$') + 101))
	[ "$late" = --slow ] || printf '%s\n' PENDING JobHeldUser "$gpus" "$limit" 0:0 "$dir" "" "$(date +%s)" >$id
	[ -z "$late" ] || { echo "sbatch: error: Batch job submission failed: Socket timed out on send/recv operation" >&2; exit 1; }
	echo "a line of the login"
	echo "$id$where"
	;;
squeue)
	hidden() { [ -e "$1.hidden" ] && case " $all " in *" -a "*) false ;; esac; }
	all=$*
	# `-o '%i %T %V %r %Z'`: what lives, by its number, state, submit time, reason, directory.
	case " $* " in *" -o "*)
		for id in $(ls | grep '^[0-9_]*$'); do
			[ ! -e "$id.gone" ] && ! hidden "$id" || continue
			row "$id"
			[ "$owner" != other ] || continue
			line="$id $state $submitted ${reason:-None} $dir"
			case " $* " in *" -t all "*) echo "$line"; continue ;; esac
			case $state in PENDING | RUNNING | SUSPENDED | COMPLETING | CONFIGURING | REQUEUED) echo "$line" ;; esac
		done
		exit 0
		;;
	esac
	for id in $(ls | grep '^[0-9_]*$'); do
		[ ! -e "$id.gone" ] && ! hidden "$id" || continue
		row "$id"
		case " $* " in *" --me "* | *" -u "*) [ "$owner" != other ] || continue ;; esac
		task=${id#*_} raw=$id
		[ "$task" != "$id" ] || task=N/A
		[ "$task" = N/A ] || raw=${id%_*}0$task
		printf '%s\037' "${id%_*}" "$task" "$raw" N/A "$state" gpu 1 0 2 "$tres" N/A N/A N/A 0:05 "$limit" "$submitted" "$started" "$ended"
		case $all in *AccrueTime*) printf '%s\037' "$(cat "$id.accrued" 2>/dev/null || echo N/A)" ;; esac
		printf '%s\037' "$code" "$(cat account 2>/dev/null || echo acct)" "$reason" "$dir" "$dir/slurm-%j.out" "$(cat "$id.errors" 2>/dev/null || echo "$dir/slurm-%j.out")" "a job"
		echo
	done
	[ -e clean.queue ] || printf 'broken\nname\n'
	;;
sacct)
	case " $* " in *" -o JobID,Start,Submit,State "*)
		for id in $(echo "$5" | tr , ' '); do
			for one in $(ls | grep -e "^$id\$" -e "^${id}_[0-9]*\$"); do
				row "$one"
				[ ! -e "$one.lag" ] || { read -r submitted; read -r state; } <"$one.lag"
				echo "$one|$started|$submitted|$state"
			done
		done
		exit 0
		;;
	esac
	# Asked for a time, it also names what waits and runs.
	case " $* " in *" --starttime "* | *DerivedExitCode*) all=$(ls | grep '^[0-9_]*$') ;; *) all=$(ls | sed -n 's/\.gone$//p') ;; esac
	for id in $all; do
		row "$id"
		case " $* " in *" -u "*) [ "$owner" != other ] || continue ;; esac
		[ ! -e "$id.bare" ] || tres=cpu=2
		case "$*" in *DerivedExitCode*)
			[ ! -f "$id.delayed" ] || continue
			derived=$(cat "$id.derived" 2>/dev/null || echo 0:0)
			printf '%s\037%s by 7\037gpu\0371\0372\037%s\03700:00:05\037%s\037%s\037%s\037%s\037%s\037%s\037a job\037%s\n' "$id" "$state" "$tres" "$limit" "$submitted" "$started" "$ended" "$code" "$dir" "$derived"
			if [ -f "$id.steps" ]; then
				while read -r step status result; do
					printf '%s.%s\037%s\037gpu\0371\0372\037%s\03700:00:05\037%s\037%s\037%s\037%s\037%s\037%s\037task\037\n' "$id" "$step" "$status" "$tres" "$limit" "$submitted" "$started" "$ended" "$result" "$dir"
				done <"$id.steps"
			fi
			continue ;;
		esac
		printf '%s\037%s by 7\037gpu\0371\0372\037%s\03700:00:05\037%s\037%s\037%s\037%s\037%s\037%s\037a job\n' "$id" "$state" "$tres" "$limit" "$submitted" "$started" "$ended" "$code" "$dir"
	done
	;;
scancel) [ "$1" != -M ] || shift 2; [ -e scancel.later ] || sed -i 1s/.*/CANCELLED/ "$1" ;;
scontrol)
	[ "$1" = show ] || { sed -i 2s/.*/Priority/ "$2"; exit; }
	printf 'PartitionName=%s AllowGroups=ALL AllowAccounts=ALL AllowQos=ALL\n' gpu cpu ;;
sinfo)
	[ ! -f slow.sinfo ] || sleep "$(cat slow.sinfo)"
	printf '%s\037' gpu up mixed 2/2/0/4 64000 1000 gpu:a100:4 'gpu:a100:1(IDX:0)' 1-00:00:00 n1
	echo
	printf '%s\037' gpu up 'down*' 0/0/4/4 64000 0 gpu:a100:4 'gpu:a100:0(IDX:N/A)' 1-00:00:00 n2
	echo
	printf '%s\037' cpu up idle 0/16/0/16 128000 0 '(null)' gpu:0 7-00:00:00 n3
	echo ;;
esac
