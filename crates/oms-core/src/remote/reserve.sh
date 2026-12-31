# What runs of this user hold on this machine: GPUs, processors and memory that they asked
# for. A reservation is a file that the run itself keeps locked: its shell opened it, all
# that the run starts inherits it, and the kernel lets it go with the last of them. So no
# clock and no other process decides when it ends. Comes after hardware.sh.
unreserved() {
	printf 'OMS reservation on %s: %s\n' "${HOSTNAME:-this machine}" "$*" >&2
	exit 78
}
# One place for all of OMS on this machine, whoever starts the run and whatever its login
# files set. The kernel's own number keeps machines apart that share a home.
place_of() { printf '%s' "$HOME/.local/state/oms-reserved/$(cat /proc/sys/kernel/random/boot_id)"; }
# The reservations that something still holds, and which processes show that they are of
# one: its first shell, by the open file, and all that carry its name. Python closes what
# its children would inherit and leaves their environment, a daemon may do the opposite.
reservations() {
	local spot one line marks open idle=
	spot=$(place_of)
	# The locks before the names: a run whose shell ends in between still shows its name.
	# Only 0 says that nobody has it open and locked.
	for one in "$spot"/*-*; do
		[ -f "$one" ] && flock -s -n "$one" true 2>/dev/null && idle+=" ${one##*/} "
	done
	marks=$(grep -zsoHaE '^OMS_RESERVED=[0-9]+-[0-9]+$' /proc/[0-9]*/environ 2>/dev/null | tr '\0' '\n' |
		sed -n 's|^/proc/\([0-9]*\)/environ:OMS_RESERVED=|mark\o037\1\o037|p')
	for one in "$spot"/*-*; do
		[ -f "$one" ] || continue
		if [[ $idle == *" ${one##*/} "* && $marks$'\n' != *$'\037'"${one##*/}"$'\n'* ]]; then
			# One this young may be about to be locked.
			[ -z "${1-}" ] || [ -z "$(find "$one" -mmin +1 2>/dev/null)" ] || rm -f -- "$one"
			continue
		fi
		line=
		IFS= read -r line 2>/dev/null <"$one"
		[ -n "$line" ] || continue
		fact claim "${one##*/}" $line
		for open in "/proc/${one##*-}/fd/"*; do
			[ "$open" -ef "$one" ] && fact mark "${one##*-}" "${one##*/}" && break
		done
	done
	[ -z "$marks" ] || printf '%s\n' "$marks"
	# A program that names itself anew loses its environment: then its parents tell.
	grep -s '^PPid:' /proc/[0-9]*/status | sed -n 's|^/proc/\([0-9]*\)/status:PPid:[^0-9]*|parent\o037\1\o037|p'
}
# Reads those facts and the ones of hardware.sh. Without `count`, `cpus` and `ram` it passes
# the latter on and adds, for each GPU, the memory that a run may still reserve on it and
# whether it is free: 1, 0 or, where nobody can tell, nothing. With them it says `take GPUS`,
# `wait GPUS NAMES RUNS` or `no WHY`, GPUS being `none` where none was asked for and, for one
# that waits for them, `-` and those that its environment leaves it.
judge() {
	LC_ALL=C awk -F '\037' -v me="${1-}" -v count="${2:-0}" -v mb="${3-}" -v kind="${4-}" -v cpus="${5:-0}" \
		-v ram="${6:-0}" '
	function number(v) { return v ~ /^[0-9]+$/ }
	# As cluster::is_kind and preflight.sh match a name: whole adjacent words.
	function of_kind(card, kind,   words, n, i, j, made) {
		if (kind == "" || kind == "-") return 1
		card = tolower(card); gsub(/rtx/, "rtx ", card); gsub(/gtx/, "gtx ", card)
		n = split(card, words, /[^a-z0-9]+/)
		for (i = 1; i <= n; i++) {
			made = ""
			for (j = i; j <= n; j++) {
				made = made words[j]
				if (made == kind && words[i] != "") return 1
			}
		}
		return 0
	}
	# The reservation that a process is of: its own mark, or the one of its nearest parent.
	function holder(p,   n) {
		for (n = 0; n < 64 && p + 0 > 1; n++) { if (p in owner) return owner[p]; p = parent[p] }
		return ""
	}
	# In a container the list can come back empty: memory in use without a program says nothing.
	function is_free(id) {
		if (divided[id]) return ""
		if (claims[id] || foreign[id] || id in first) return 0
		return listed && number(used[id]) && used[id] <= 1024 ? 1 : ""
	}
	# Whether it fits now, and whether it would without the other reservations. Whoever
	# does not say how much it needs may use all that is left, so nobody else gets any.
	function need(mb) { return mb == "all" ? 1 : mb + 0 }
	function fits(id, mb) { return left[id] != "" && left[id] >= need(mb) && (mb != "all" || !claims[id]) }
	function could(id, mb, kind, among) {
		return left[id] != "" && of_kind(name[id], kind) && spare[id] + ours[id] >= need(mb) &&
			(among == "" || index("," among ",", "," id ","))
	}
	# What the environment leaves of them, by UUID or by the place in the list.
	function allowed(c,   v, n, i) {
		if (preset == "") return 1
		n = split(preset, v, ",")
		for (i = 1; i <= n; i++) if (v[i] == ids[c] || number(v[i]) && v[i] + 1 == c) return 1
		return 0
	}
	function blame(name) {
		if (name in blamed) return
		blamed[name] = 1
		names = names (names == "" ? "" : ",") name
		runs = runs (runs == "" ? "" : ", ") run[name] (name in queued ? " (queued)" : "")
	}
	function whose(id,   i, n, text) {
		for (i = 1; i <= programs && n < 8; i++) if (at[i] == id && !mine[i]) text = text (n++ ? ", " : " (pid ") pid[i]
		return text (foreign[id] > n ? ", ..." : "") ")"
	}
	function state(id,   text) {
		text = id " (" name[id] ")"
		if (divided[id]) return text " is divided into smaller ones (MIG)"
		if (left[id] == "") return text " does not say how much of its memory is free"
		return text ": " left[id] " of " total[id] " MB can be reserved" \
			(foreign[id] ? ", used by programs that hold no reservation" whose(id) : "")
	}
	!count && !cpus && !ram && $1 !~ /^(claim|mark|parent)$/ { print }
	$1 == "gpus" { gpus = $2; why = $3 }
	$1 == "gpu" {
		n = split($2, v, / *, */)
		if (n >= 6) { id = v[1]; ids[++cards] = id; name[id] = v[2]; total[id] = v[3]; used[id] = v[4]; spare[id] = v[7] }
	}
	$1 == "programs" { listed = 1 }
	$1 == "program" { split($2, v, / *, */); at[++programs] = v[1]; pid[programs] = v[2]; takes[programs] = v[3] }
	$1 == "divided" { divided[$2] = 1 }
	$1 == "parent" { parent[$2] = $3 }
	$1 == "mark" { owner[$2] = $3 }
	# Of those that wait only the ones before me. One that has its GPUs, or needs none, and
	# lacks the rest counts as if it held all of it; one that waits for a GPU keeps no more
	# than the GPUs that it could use, which can take long.
	$1 == "claim" && $2 != me && NF == 10 && ($3 == "holds" || me == "" || $2 < me) {
		order[++all] = $2; run[$2] = $4; n_of[$2] = $5; mb_of[$2] = $6; kind_of[$2] = $7
		if ($10 ~ /^-/) queued[$2] = substr($10, 2); else { cpus_of[$2] = $8; ram_of[$2] = $9; cards_of[$2] = "," $10 "," }
	}
	$1 == "usable" && number($2) { if (threads == "" || $2 < threads) threads = $2 }
	$1 == "quota" && number($2) && number($3) && $3 > 0 {
		v[1] = int(($2 + $3 - 1) / $3); if (threads == "" || v[1] < threads) threads = v[1]
	}
	$1 == "available" && number($2) { v[1] = int($2 / 1024); if (memory == "" || v[1] < memory) memory = v[1] }
	$1 == "limit" && number($2) && number($3) && number($4) {
		v[1] = int(($2 - $3 + $4) / 1048576); if (memory == "" || v[1] < memory) memory = v[1]
	}
	END {
		for (i = 1; i <= programs; i++) {
			who = holder(pid[i])
			if (who in cards_of && index(cards_of[who], "," at[i] ",")) {
				mine[i] = 1
				if (number(takes[i])) { own[at[i], who] += takes[i]; ours[at[i]] += takes[i] }
			} else foreign[at[i]]++
		}
		for (c = 1; c <= cards; c++) {
			id = ids[c]
			left[id] = number(spare[id]) && !divided[id] ? spare[id] + 0 : ""
			for (i = 1; i <= all; i++) {
				who = order[i]
				if (!(who in cards_of) || !index(cards_of[who], "," id ",")) continue
				claims[id]++; last[id] = who
				if (left[id] == "") continue
				rest = mb_of[who] == "all" ? left[id] : mb_of[who] - own[id, who]
				if (rest > 0) left[id] -= rest
				if (left[id] < 0) left[id] = 0
			}
		}
		for (i = 1; i <= all; i++) if ((who = order[i]) in queued && n_of[who])
			for (c = 1; c <= cards; c++) if (could(ids[c], mb_of[who], kind_of[who], queued[who])) first[ids[c]] = who
		if (!count && !cpus && !ram) {
			for (c = 1; c <= cards; c++) print "left\037" ids[c] "\037" (ids[c] in first ? 0 : left[ids[c]]) "\037" is_free(ids[c])
			exit
		}
		given = "none"
		if (count) {
			if (gpus != "works") {
				if (gpus == "none") print "no no NVIDIA GPU here"
				else if (gpus == "no_tool") print "no there is an NVIDIA GPU and no nvidia-smi, so nobody can tell what is free"
				else print "no nobody can tell what is free: nvidia-smi: " (why == "" ? "no clear answer" : why)
				exit
			}
			if ("CUDA_VISIBLE_DEVICES" in ENVIRON) {
				preset = ENVIRON["CUDA_VISIBLE_DEVICES"]
				# Which card a number means is certain only with one, or in the order of the bus.
				if (preset !~ /^(GPU-[0-9a-zA-Z-]+|[0-9]+)(,(GPU-[0-9a-zA-Z-]+|[0-9]+))*$/ ||
					preset ~ /(^|,)[0-9]/ && cards > 1 && ENVIRON["CUDA_DEVICE_ORDER"] != "PCI_BUS_ID") {
					print "no CUDA_VISIBLE_DEVICES is \"" preset "\" already; unset it, or name whole UUIDs as nvidia-smi -L shows them"
					exit
				}
			}
			for (c = 1; c <= cards; c++) {
				id = ids[c]
				if (!allowed(c)) continue
				if (preset != "") among = among (among == "" ? "" : ",") id
				if (!of_kind(name[id], kind)) continue
				named++; told = told "; " state(id)
				if (!could(id, mb, kind)) continue
				possible++
				if (id in first) { ahead++; blame(first[id]); continue }
				if (fits(id, mb)) now[++free] = id; else blame(last[id])
			}
			if (possible < count) {
				print "no no room for " count " GPU(s)" (mb == "all" ? "" : " with " mb " MB") \
					(named ? told : "; there is none that it may use")
				exit
			}
			given = "-" among
			if (free >= count) {
				names = ""; runs = ""; split("", blamed); given = ""
				for (k = 1; k <= count; k++) {
					best = 0
					for (i = 1; i <= free; i++) if (now[i] != "" && (!best || left[now[i]] > left[now[best]])) best = i
					given = given (given == "" ? "" : ",") now[best]; now[best] = ""
				}
			} else if (mb == "all" && possible - ahead >= count) hint = "; vram_mb=N shares a GPU"
		}
		lack = given ~ /^-/
		if (cpus) {
			if (threads == "") { print "no nobody can tell how many processors this login may use"; exit }
			if (cpus + 0 > threads) { print "no " cpus " processors, and this login may use " threads; exit }
			busy = cpus
			for (who in cpus_of) busy += cpus_of[who]
			if (busy > threads) { lack = 1; for (i = 1; i <= all; i++) if (cpus_of[order[i]]) blame(order[i]) }
		}
		if (ram) {
			if (memory == "") { print "no nobody can tell how much memory is free"; exit }
			for (p in parent) if ((who = holder(p)) in ram_of) {
				file = "/proc/" p "/smaps_rollup"
				while ((getline line < file) > 0) if (line ~ /^Pss:/) { split(line, v, / +/); resident[who] += v[2] / 1024 }
				close(file)
			}
			whole = memory; rest = memory
			for (who in ram_of) if (ram_of[who]) { whole += resident[who]; if (ram_of[who] > resident[who]) rest -= ram_of[who] - resident[who] }
			if (ram + 0 > whole) { printf "no %d MB memory, and %d MB is free without what OMS runs hold\n", ram, whole; exit }
			if (rest < ram + 0) { lack = 1; for (i = 1; i <= all; i++) if (ram_of[order[i]]) blame(order[i]) }
		}
		if (lack) print "wait " given " " names " " runs hint
		else print "take " given
	}'
}
# A new name in the place, in the order of arrival.
reserve_file() {
	local spot
	spot=$(place_of)
	(umask 077 && mkdir -p "$spot") 2>/dev/null || unreserved "cannot write to $spot"
	# Those of earlier starts of this machine. In a shared home some are of others, so not sooner.
	find "${spot%/*}" -mindepth 1 -maxdepth 1 -type d ! -path "$spot" -mtime +365 -exec rm -rf -- {} + 2>/dev/null
	printf '%s' "$spot/$(date +%s%N)-$$"
}
# Ends a wait of `reserve` that took a day, or that would start a shell that was killed.
still_waits() {
	kill -0 $$ 2>/dev/null || exit 78
	[ $SECONDS -lt $until ] || unreserved "waited a day for ${why:-room}"
}
# FILE and its open descriptor, then KEY=VALUE. Prints the GPUs it got. It waits only for
# what other reservations hold, a day at most; for anything else nobody knows an end.
reserve() {
	local file=$1 fd=$2 one answer needs cards why= told= turn= until=$((SECONDS + 86400))
	local count= mb=all kind=- cpus=0 ram=0
	local run=${OMS_RUN-}
	shift 2
	# A word of its line, by which others know what they wait for.
	case $run in '' | *[!A-Za-z0-9_-]*) run=pid$$ ;; esac
	[ -z "${OMS_RESERVED-}" ] || unreserved "this command runs within a reservation already; ask for all of it at once"
	[ -z "${SLURM_JOB_ID-}" ] || unreserved "Slurm gave this job what it has"
	for one; do
		case $one in
		gpus=*) count=${one#*=} ;;
		vram_mb=*) mb=${one#*=} count=${count:-1} ;;
		gpu=*) kind=$(printf '%s' "${one#*=}" | tr 'A-Z' 'a-z' | tr -cd 'a-z0-9') count=${count:-1} ;;
		cpus=*) cpus=${one#*=} ;;
		ram_mb=*) ram=${one#*=} ;;
		esac
	done
	needs="${count:-0} $mb $kind $cpus $ram"
	command -v flock >/dev/null || unreserved "flock is not installed"
	flock -w 5 "$fd" 2>/dev/null || unreserved "no lock can be taken in ${file%/*}"
	# One that stood still for a minute before this may have lost its file to another start.
	[ "$file" -ef "/proc/self/fd/$fd" ] || unreserved "$file is gone; start it again"
	exec 8>"${file%/*}/lock" || unreserved "cannot write to ${file%/*}"
	while :; do
		until flock -w 60 8 2>/dev/null; do
			[ -n "$told" ] || unreserved "others have been looking at this machine for a minute"
			still_waits
			sleep 1
		done
		answer=$({
			[ $cpus$ram = 00 ] || hardware
			[ -z "$count" ] || graphics
			reservations 1
		} 8>&- {fd}>&- | judge "${file##*/}" "$count" "$mb" "$kind" "$cpus" "$ram")
		case $answer in
		'take '*)
			cards=${answer#take }
			printf '%s\n' "holds $run $needs $cards" >"$file" ||
				unreserved "cannot write to $file"
			[ "$cards" = none ] || printf '%s' "$cards"
			exit 0
			;;
		'wait '*) read -r _ cards turn why <<<"$answer" && one="$needs $cards" ;;
		# A place in the queue is not lost to a reading that fails or a program that came.
		# Until the next look it keeps from others no more than a GPU that it could use, and
		# nothing if it could not start even without them.
		*)
			[ -n "$answer" ] || answer='no nobody can tell what is free'
			[ -n "$told" ] || unreserved "${answer#no }"
			one="$needs -"
			[[ $answer = 'no nobody '* ]] || one="0 all - 0 0 none"
			;;
		esac
		printf '%s\n' "waits $run $one" >"$file" || unreserved "cannot write to $file"
		flock -u 8
		[ -n "$told" ] || printf 'OMS reservation on %s: waits for %s\n' "${HOSTNAME:-this machine}" "${why:-room}" >&2
		told=1
		still_waits
		# Until the first of them ends; a look every ten seconds sees the rest.
		one=$SECONDS
		[ ! -e "${file%/*}/${turn%%,*}" ] || flock -s -w 10 "${file%/*}/${turn%%,*}" true 2>/dev/null
		# At once if there was nothing to wait on, as where only a mark is left.
		if [ $((SECONDS - one)) -gt 0 ]; then sleep 0.2; else sleep 3; fi
	done
}
