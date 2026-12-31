#!/usr/bin/env bash
# The compute fixture (tests/fixtures/compute): its references, its cache and what it
# does without a GPU. With one, and with nvcc in PATH, its kernels run too.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")/fixtures/compute" && pwd)
command -v g++ >/dev/null || { echo "compute: SKIP, no g++ here"; exit 0; }
# Standalone runs need the same project boundary as scripts/check.sh.
target=$(cd "$here/../../.." && pwd -P)/target
[[ ! -L $target ]] || { echo 'compute: target must not be a symlink' >&2; exit 1; }
mkdir -p "$target"
tmp=$(mktemp -d "$target/compute.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
export TMPDIR=$tmp TMP=$tmp TEMP=$tmp CUDA_CACHE_PATH=$tmp/cuda-cache
cp "$here"/{data.h,cpu.cpp,gpu.cu,run.sh} "$tmp"
cd "$tmp"
unset OMS_DATASET SLURM_SUBMIT_DIR
export OMS_SCRATCH=$tmp/scratch OMS_RUN=t
fail() { echo "compute: FAILED: $*" >&2; exit 1; }
says() { # WORDS COMMAND...
    "${@:2}" >said 2>&1 && grep -q -- "$1" said || { cat said >&2; fail "${*:2}: no '$1'"; }
}

# A CPU-only stand-in for driver and runtime libraries. A runtime-only install
# has no unversioned soname. Test the exact probe that is sent to the node.
probe=$here/../../../crates/oms-core/src/remote/preflight.sh
mkdir libs
g++ -shared -fPIC -x c++ - -o libs/libcuda.so.1 <<'CPP'
#include <cstdlib>
#include <cstdio>
extern "C" {
int cuInit(int) { return 0; }
int cudaGetDeviceCount(int *n) { *n = 1; return 0; }
int cudaSetDevice(int) { return 0; }
int cuDeviceGetName(char *name, int n, int) {
    auto model = std::getenv("OMS_TEST_CARD");
    std::snprintf(name, n, "%s", model ? model : "NVIDIA A1000"); return 0;
}
int cudaMemGetInfo(size_t *free, size_t *total) { *free = *total = 512 << 20; return 0; }
}
CPP
ln -s libcuda.so.1 libs/libcudart.so.123
check_gpu() { CUDA_VISIBLE_DEVICES=0 LD_LIBRARY_PATH="$tmp/libs" bash "$probe" '' "$@"; }
check_gpu gpus=1 gpu=A1000 vram_mb=256
# The node must accept the same aliases as the placement comparison.
while IFS=$'\t' read -r card kind expected; do
    if OMS_TEST_CARD="$card" check_gpu "gpu=$kind" 2>/dev/null; then got=yes; else got=no; fi
    [ "$got" = "$expected" ] || fail "$card as $kind: expected $expected, got $got"
done <"$here/../gpu-kinds.tsv"
# So must the choice of a GPU without Slurm, which goes by the name in `nvidia-smi`.
choose() ( # ARGUMENTS OF judge; its facts on standard input, words apart by ~
    unset CUDA_VISIBLE_DEVICES
    . "$here/../../../crates/oms-core/src/remote/reserve.sh"
    tr '~' '\037' | judge "$@" | tr '\037' '~'
)
while IFS=$'\t' read -r card kind expected; do
    kind=$(printf '%s' "$kind" | tr 'A-Z' 'a-z' | tr -cd 'a-z0-9')
    case $(printf 'gpus~works~\ngpu~G1, %s, 100, 0, 0, 1, 100\n' "$card" | choose 1-1 1 all "$kind") in
    'take G1') got=yes ;; *) got=no ;;
    esac
    [ "$got" = "$expected" ] || fail "judge: $card as $kind: expected $expected, got $got"
done <"$here/../gpu-kinds.tsv"
# What is left of a card, and whether it is free: a program on it, display memory only,
# memory without a program (a container hides it), divided, unreadable, an old answer.
judged=$(choose <<'FACTS' | sed -n 's/^left~//p' | tr '\n' ' '
gpus~works~
gpu~G1, A, 40960, 1000, 7, 550.1, 39000
gpu~G2, A, 40960, 1024, 0, 550.1, 39900
gpu~G3, A, 40960, 1025, 0, 550.1, 39899
gpu~G4, A, 40960, 1000, 0, 550.1, 39900
gpu~G5, A, [N/A], [N/A], 0, 550.1, [N/A]
gpu~G6, A, 40960, 0, 0, 550.1
programs~read
program~G1, 5, 900
divided~G4
FACTS
)
[ "$judged" = 'G1~39000~0 G2~39900~1 G3~39899~ G4~~ G5~~ G6~~1 ' ] || fail "judge: $judged"
# Without a list of programs nobody can tell what is free.
judged=$(echo 'gpu~G1, A, 40960, 0, 0, 550.1, 40000' | choose | sed -n 's/^left~//p')
[ "$judged" = 'G1~40000~' ] || fail "judge without programs: $judged"
# Asking for less memory cannot pass a queued reservation. Keep the file key
# and the GPU selection separate from the explanation shown to the user.
for mb in all 1000; do
    judged=$(choose 3-3 1 "$mb" - <<'FACTS'
gpus~works~
gpu~G1, A, 40000, 0, 0, 1, 40000
claim~1-1~holds~a~1~all~-~0~0~G1
claim~2-2~waits~b~1~all~-~0~0~-
FACTS
)
    [ "$judged" = 'wait - 2-2 b (queued)' ] || fail "queue ($mb): $judged"
done
! check_gpu gpus=2 2>/dev/null || fail "accepted too few devices"
! check_gpu vram_mb=1024 2>/dev/null || fail "accepted too little memory"
cp libs/libcuda.so.1 libs/libcudart.so.456
! check_gpu gpu=A1000 2>/dev/null || fail "selected one of several runtimes"

./run.sh self-test
says ': made' ./run.sh prepare 100000
sha256sum --quiet -c <<S || fail "other numbers than on other computers"
51316613e621efc34846517225b35ecca87fe7e8c6756ddaa1daea25a79b44d1  $(echo scratch/oms-compute/synthetic-1-100000/raw.f32)
12c4f5b347ea546610abb4d6a4b929fa7fcab384a14bab73e1682d691c88df06  $(echo scratch/oms-compute/prepared/*/numbers.f32)
be3d740e7c8e6ea5bbc53545fa64d5d92a997ad9e62b97243d05c5fefd459aa7  out/t/groups.csv
S
says ': reused' ./run.sh prepare 100000
entry=$OMS_SCRATCH/oms-compute/prepared/$(sed -n 's/^prepared numbers \(.*\): .*/\1/p' said)
for f in "$entry/numbers.f32" "$entry/groups.csv" "$entry/manifest" "$OMS_SCRATCH/oms-compute/synthetic-1-100000/raw.f32"; do
    cp -p "$f" saved
    truncate -s 0 "$f"
    truncate -s "$(stat -c %s saved)" "$f"
    touch -r saved "$f"
    [ "$(stat -c '%s %y' saved)" = "$(stat -c '%s %y' "$f")" ] || fail "changed size or mtime"
    if [[ $f == */numbers.f32 ]]; then [ "$(stat -c %s "$f")" = 400000 ] || fail "unexpected input size"; fi
    ! ./run.sh prepare 100000 >said 2>&1 || fail "reused changed $f"
    mv saved "$f"
done
OMS_RUN=first ./run.sh prepare 100001 >first &
pid=$!
OMS_RUN=second ./run.sh prepare 100001 >second
wait "$pid"
cmp out/first/manifest out/second/manifest || fail "a race published inconsistent products"
says ': reused' ./run.sh prepare 100001
says ': made' env PARTS=8 ./run.sh prepare 100000
./run.sh dataset "$tmp/one" 1 100000
./run.sh dataset "$tmp/two" 2 100000
says ': made' env OMS_DATASET="$tmp/two" ./run.sh prepare
grep -q '^version=2$' out/t/manifest || fail "the report names another version"
says ': reused' env OMS_DATASET="$tmp/one" ./run.sh prepare
echo '// changed' >>cpu.cpp
says ': made' env OMS_DATASET="$tmp/one" ./run.sh prepare

says 'numbers.bin' ./run.sh transfer 1
(cd out/t && sha256sum --quiet -c SHA256SUMS && [ "$(wc -l <table.csv)" = 1000 ] && [ -s transfer.json ]) ||
    fail "files to fetch"

# What fails or is cut off is never an entry.
kept=$(ls "$OMS_SCRATCH/oms-compute/prepared")
sed -i 's/raw\[i\] - low/raw[i] - low + 1/' cpu.cpp
! env OMS_DATASET="$tmp/one" ./run.sh prepare 2>/dev/null || fail "wrong numbers were accepted"
cp "$here/cpu.cpp" cpu.cpp
says ': reused' env OMS_DATASET="$tmp/one" ./run.sh prepare
truncate -s -4 "$OMS_SCRATCH/oms-compute/prepared/$(sed -n 's/^prepared numbers \(.*\): .*/\1/p' said)/numbers.f32"
! env OMS_DATASET="$tmp/one" ./run.sh prepare 2>/dev/null || fail "cut-off numbers were reused"
truncate -s -4 two/raw.f32
! env OMS_DATASET="$tmp/two" ./run.sh prepare 2>/dev/null || fail "a cut-off dataset was accepted"
[ "$kept" = "$(ls -A "$OMS_SCRATCH/oms-compute/prepared")" ] || fail "a failed run left an entry"

# Without a GPU there is no result, and nothing else takes its place.
mkdir bin
printf '#!/bin/sh\nexit 9\n' >bin/nvidia-smi
chmod +x bin/nvidia-smi
touch out/t/matmul.json
mv cpu.cpp original.cpp
! ./run.sh smoke >/dev/null 2>&1 || fail "no source"
[ ! -e out/t/matmul.json ] || fail "an earlier report survived a failed build"
mv original.cpp cpu.cpp
touch out/t/matmul.json
! PATH=$tmp/bin:$PATH ./run.sh smoke >/dev/null 2>&1 || fail "it passed without a GPU"
[ ! -e out/t/matmul.json ] || fail "a report without a GPU, or an earlier one"
if command -v nvcc >/dev/null && nvidia-smi -L >/dev/null 2>&1; then
    says 'matmul_gflops = ' ./run.sh smoke
    for report in out/t/{vector_add,reduction,bandwidth,matmul}.json; do
        grep -q '"backend": "cuda"' "$report" && grep -q '"validated": true' "$report" || fail "invalid $report"
    done
    echo "compute: ok, on the GPU too"
else
    echo "compute: ok; SKIP the kernels, no GPU with nvcc here"
fi
