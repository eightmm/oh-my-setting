# Keep the original #SBATCH directives, argument vector, script name and cwd.
# Slurm copies the temporary script into its spool before sbatch returns.
oms_submit() (
	local guard=$1 i arg script temp skip=
	shift
	local args=("$@")
	for i in "${!args[@]}"; do
		if [ -n "$skip" ]; then skip=; continue; fi
		arg=${args[i]}
		case $arg in
		--wrap=*) [ "$((i+1))" -eq "$#" ] || { echo "put --wrap last" >&2; return 2; }
			args[i]="--wrap=$guard
${arg#*=}"; break ;;
		--wrap) [ "$((i+2))" -eq "$#" ] || { echo "put --wrap last" >&2; return 2; }
			args[i+1]="$guard
${args[i+1]}"; break ;;
		--*=* | --parsable | --hold | --requeue | --no-requeue | --exclusive | --overcommit | --) continue ;;
		-t | -N | -n | -p | -J | -c | -o | -e | -A | --time | --partition | --nodes | --ntasks | --gpus | --gres) skip=1; continue ;;
		-*) echo "use --option=value with OMS preflight" >&2; return 2 ;;
		*)
			[ -f "$arg" ] || { echo "cannot find batch script $arg" >&2; return 2; }
			script=$arg
			head -c 256 -- "$script" | head -n1 | grep -Eq '^#![[:space:]]*[^ ]*(/| )(ba)?sh([[:space:]]|$)' || {
				echo 'OMS preflight requires a sh/bash script or --wrap and --option=value' >&2
				return 2
			}
			local size
			size=$(stat -Lc %s -- "$script") || return 2
			[ "$size" -le 1048576 ] || {
				echo 'OMS preflight accepts batch scripts up to 1 MiB' >&2
				return 2
			}
			temp=$(mktemp -d) || return 2
			trap 'rm -f -- "$temp/${script##*/}"; rmdir -- "$temp"' EXIT
			args[i]="$temp/${script##*/}"
			OMS_GUARD=$guard awk '
				!inserted && !/^[[:space:]]*(#|$)/ { print ENVIRON["OMS_GUARD"]; inserted=1 }
				{ print }
				END { if (!inserted) {
					print "OMS preflight: batch script contains no commands" > "/dev/stderr"
					exit 2
				} }' <"$script" >"${args[i]}" || return 2
			break ;;
		esac
	done
	if [ -z "$script" ] && [[ $arg != --wrap && $arg != --wrap=* ]]; then
		echo "OMS preflight needs a batch script or --wrap" >&2
		return 2
	fi
	sbatch "${args[@]}"
)
