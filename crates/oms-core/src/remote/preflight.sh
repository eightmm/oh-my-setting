# Runs in a child shell in the working directory of the command or batch script.
set -o pipefail
fail() {
	printf 'OMS preflight on %s: %s\n' "${HOSTNAME:-node}" "$*" >&2
	exit 78
}
regular() {
	[ -f "$1" ] && [ -r "$1" ] || fail "provide readable file $1"
	local prefix
	prefix=$(head -c 42 -- "$1" | tr -d '\000') || fail "cannot read $1"
	case $prefix in 'version https://git-lfs.github.com/spec/v1'*) fail "fetch the Git LFS content of $1" ;; esac
}
space() {
	local available
	[ -d "$1" ] && [ -w "$1" ] && [ -x "$1" ] || fail "provide writable directory $1"
	available=$(df -Pk -- "$1" | awk 'NR==2 {print $4}')
	[ "${available:-0}" -ge "$(($2 * 1024))" ] || fail "need $2 MiB free on $1"
}
if [ -n "$1" ]; then
	[ "$OMS_DATASET_ID" = "$1" ] && [ -r "$OMS_DATASET" ] && [ -n "$OMS_DATASET_CHECK" ] ||
		fail "make $1 accessible and export OMS dataset variables"
	if [ -e "$OMS_DATASET/VERSION" ] || [ "$OMS_DATASET_CHECK" = checked ]; then
		version=$(head -c 200 "$OMS_DATASET/VERSION" | sed -n '1{s/^ *//;s/ *$//;p;}' | tr -d '\000-\037')
		wanted=${1#*@}
		[ -n "$version" ] && [ "${version#v}" = "${wanted#v}" ] || fail "check VERSION for $1"
	fi
fi
selected=$1
shift
model= gpus= vram=
for spec; do
	value=${spec#*=}
	case ${spec%%=*} in
	program) command -v -- "$value" >/dev/null || fail "load or install $value" ;;
	file) regular "$value" ;;
	dataset) [ -n "$selected" ] || fail "select a dataset with --data"
		root=$(realpath -e -- "$OMS_DATASET") || fail "cannot resolve dataset $selected"
		file=$(realpath -e -- "$root/$value") || fail "provide readable file $OMS_DATASET/$value"
		[[ $file == "${root%/}/"* ]] || fail "file $value is outside dataset $selected"
		regular "$file" ;;
	dir) [ -d "$value" ] && [ -n "$(find -- "$value" -mindepth 1 -print -quit)" ] ||
		fail "populate $value (check submodules)" ;;
	scratch_mb) space "${OMS_SCRATCH:-${TMPDIR:-/tmp}}" "$value" ;;
	results_mb) space . "$value" ;;
	gpu) model=$value ;;
	gpus) gpus=$value ;;
	vram_mb) vram=$value ;;
	*) fail "unknown requirement" ;;
	esac
done
[ -n "$model$gpus$vram" ] || exit 0
[ -n "${CUDA_VISIBLE_DEVICES-available}" ] || fail "request a CUDA device"
[ -z "$SLURM_JOB_ID" ] || [ -n "$CUDA_VISIBLE_DEVICES$SLURM_JOB_GPUS" ] || fail "request a Slurm GPU allocation"
# Use the runtime's view of devices and free memory, not nvidia-smi's host view.
python3 -I - "${gpus:-1}" "$model" "${vram:-0}" <<'PY' || fail "check CUDA allocation, Python 3, driver and runtime"
import ctypes as c
from ctypes.util import find_library
import os
import re
import sys

def check(call, *args):
    code = call(*args)
    if code:
        sys.exit(f"{call.__name__} returned CUDA error {code}")

def cuda_runtime():
    # Runtime-only installations can ship just a versioned shared object.
    paths = os.environ.get("LD_LIBRARY_PATH", "").split(":", 32)
    if len(paths) > 32:
        sys.exit("too many library paths to select a CUDA runtime")
    for path in paths:
        library = os.path.join(path, "libcudart.so")
        if os.path.isabs(path) and os.path.isfile(library):
            return c.CDLL(library)
    found = set()
    for path in paths:
        if not os.path.isabs(path):
            continue
        try:
            with os.scandir(path) as entries:
                for i, entry in enumerate(entries):
                    if i >= 4096:
                        sys.exit("too many library files to select a CUDA runtime")
                    if re.fullmatch(r"libcudart\.so\.[0-9]+(?:\.[0-9]+)*", entry.name):
                        found.add(os.path.realpath(entry.path))
        except FileNotFoundError:
            continue
    if len(found) > 1:
        sys.exit("multiple CUDA runtimes, select one in LD_LIBRARY_PATH")
    return c.CDLL(next(iter(found), None) or find_library("cudart") or "libcudart.so")

driver = c.CDLL("libcuda.so.1")
runtime = cuda_runtime()
check(driver.cuInit, 0)
count = c.c_int()
check(runtime.cudaGetDeviceCount, c.byref(count))
need, model, mb = sys.argv[1:]
if count.value < int(need):
    sys.exit(f"need {need} CUDA devices, found {count.value}")

# Match whole adjacent words, as cluster::is_kind does during placement.
# Spaces and punctuation in an alias are optional, not its leading letters.
def matches(card, kind):
    card = card.lower().replace("rtx", "rtx ").replace("gtx", "gtx ")
    words = re.findall(r"[^\W_]+", card)
    key = "".join(c for c in kind.lower() if c.isalnum())
    for i in range(len(words)):
        value = ""
        for word in words[i:]:
            value += word
            if value == key:
                return True
            if not key.startswith(value):
                break
    return False

for index in range(int(need)):
    check(runtime.cudaSetDevice, index)
    label = c.create_string_buffer(256)
    check(driver.cuDeviceGetName, label, 256, index)
    free, total = c.c_size_t(), c.c_size_t()
    check(runtime.cudaMemGetInfo, c.byref(free), c.byref(total))
    gpu = label.value.decode(errors="replace")
    if model and not matches(gpu, model):
        sys.exit(f"device {index} is {gpu}, need {model}")
    if free.value < int(mb) * (1 << 20):
        sys.exit(f"device {index} has {free.value >> 20} MiB free, need {mb}")
PY
