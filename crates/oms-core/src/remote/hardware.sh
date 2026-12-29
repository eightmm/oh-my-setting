# One line of what this machine has, its words apart by \037.
fact() {
	local IFS=$'\037'
	printf '%s\n' "$*"
}
hardware() {
	local cpu
	cpu=$(LC_ALL=C lscpu 2>/dev/null | sed -n 's/^Model name: *//p' | head -n 1)
	fact system "$(. /etc/os-release 2>/dev/null && printf '%s' "$PRETTY_NAME")"
	fact arch "$(uname -m)"
	fact cpu "${cpu:-$(sed -n 's/^model name[^:]*: *//p' /proc/cpuinfo 2>/dev/null | head -n 1)}"
	fact cores "$(LC_ALL=C lscpu -p=CORE,SOCKET 2>/dev/null | grep -v '^#' | sort -u | wc -l)"
	fact threads "$(getconf _NPROCESSORS_ONLN 2>/dev/null)"
	fact usable "$(env -u OMP_NUM_THREADS -u OMP_THREAD_LIMIT nproc 2>/dev/null)"
	fact load "$(cut -d ' ' -f 1 /proc/loadavg 2>/dev/null)"
	awk '/^MemTotal:/ { print "memory\037" $2 } /^MemAvailable:/ { print "available\037" $2 }' /proc/meminfo 2>/dev/null
	limits 2>/dev/null
}
# What a container or this login may use of it, by its own control group and each above
# it: CPU time in a period, and memory in bytes with what is used and what of that is cache.
limits() {
	local group path top most
	while IFS=: read -r _ group path; do
		case ,$group, in
		,,) top=/sys/fs/cgroup ;;
		*,memory,* | *,cpu,*) top=/sys/fs/cgroup/$group ;;
		*) continue ;;
		esac
		while :; do
			most=$top$path
			if [ -f "$most/cpu.max" ]; then
				fact quota $(cat "$most/cpu.max")
			elif [ -f "$most/cpu.cfs_quota_us" ]; then
				fact quota $(cat "$most/cpu.cfs_quota_us" "$most/cpu.cfs_period_us")
			fi
			if [ -f "$most/memory.max" ]; then
				fact limit $(cat "$most/memory.max" "$most/memory.current"; sed -n 's/^inactive_file //p' "$most/memory.stat")
			elif [ -f "$most/memory.limit_in_bytes" ]; then
				fact limit $(cat "$most/memory.limit_in_bytes" "$most/memory.usage_in_bytes"; sed -n 's/^total_inactive_file //p' "$most/memory.stat")
			fi
			case $path in '' | /) break ;; esac
			path=${path%/*}
		done
	done </proc/self/cgroup
}
# Into `rows` and `code`: what `nvidia-smi` says. A dead card holds it where no kill
# reaches it: it is left behind, and all calls together have until `enough`.
smi() {
	local line left
	rows= code=124
	while left=$((enough - SECONDS)) && [ $left -gt 0 ] && IFS= read -r -t $left line; do
		case $line in $'\036'*) code=${line#?} && break ;; esac
		rows+=$line$'\n'
	done < <(exec 2>/dev/null
		# There in WSL, and in no PATH.
		PATH=$PATH:/usr/lib/wsl/lib
		nvidia-smi "$@" 2>&1
		printf '\036%s\n' $?)
}
# It may be there and not work, and says why on its output.
graphics() {
	local rows code one kind enough=$((SECONDS + 15))
	smi --format=csv,noheader,nounits \
		--query-gpu=uuid,name,memory.total,memory.used,utilization.gpu,driver_version,memory.free
	case $code:$rows in
	0:?*)
		fact gpus works ''
		while IFS= read -r one; do fact gpu "$one"; done < <(printf '%s' "$rows" | head -n 64)
		smi --query-compute-apps=gpu_uuid,pid,used_memory --format=csv,noheader,nounits
		if [ $code = 0 ]; then
			fact programs read
			while IFS= read -r one; do fact program "$one"; done < <(printf '%s' "$rows" | sort -u | head -n 1024)
		fi
		# An old driver does not know the word, so it is asked apart.
		smi --query-gpu=uuid,mig.mode.current --format=csv,noheader
		while IFS= read -r one; do
			case $one in *', Enabled') fact divided "${one%%,*}" ;; esac
		done < <(printf '%s' "$rows" | head -n 64)
		smi
		fact cuda "$(printf '%s' "$rows" | sed -n 's/.*CUDA [UMD ]*Version: *\([0-9.]*\).*/\1/p' | head -n 1)"
		return
		;;
	*'No devices were found'*) fact gpus none '' && return ;;
	124:*) fact gpus fails 'no answer in 15 s' && return ;;
	127:*) ;;
	*) fact gpus fails "${rows%%$'\n'*}" && return ;;
	esac
	for one in /sys/bus/pci/devices/*; do
		read -r kind 2>/dev/null <"$one/vendor" && [ "$kind" = 0x10de ] || continue
		read -r kind 2>/dev/null <"$one/class"
		case $kind in 0x03*) fact gpus no_tool '' && return ;; esac
	done
	# In WSL and on small boards a GPU is on no such bus.
	for one in /dev/dxg /dev/nvidiactl /dev/nvhost-gpu; do
		[ ! -e $one ] || { fact gpus unknown '' && return; }
	done
	if [ -d /sys/bus/pci/devices ]; then fact gpus none ''; else fact gpus unknown ''; fi
}
