#!/usr/bin/env bash
# Builds and runs what is asked for; README.md says what. Reports go to out/RUN/.
set -euo pipefail
# Slurm runs a copy of this script from a directory of its own.
cd "${SLURM_SUBMIT_DIR:-$(dirname "$0")}"
PATH=$PATH:/usr/local/cuda/bin
out=out/${OMS_RUN:-here}
kept=${OMS_SCRATCH:-$PWD/cache}/oms-compute
mkdir -p "$out" build "$kept/prepared"
part=

ms() { echo $(($(date +%s%N) / 1000000)); }

# build SOURCE COMPILER WORD...: sets `program`, whose name tells all it was made from
build() {
    local key
    key=$({ cat data.h "$1"; echo "$@"; "$2" --version; } | sha256sum | cut -c1-16)
    program=build/${1%.*}-$key
    [ -x "$program" ] || { "${@:2}" "$1" -o "$program.$$" && mv "$program.$$" "$program"; }
}

# whole DIR: gives what is in `part` this name. Another run may have been first; its files
# are the same.
whole() {
    mv -T "$part" "$1" 2>/dev/null || [ -f "$1/manifest" ]
    rm -rf "$part"
}
trap 'rm -rf "$part"' EXIT

# dataset DIR VERSION COUNT: a version is a seed
dataset() {
    [ ! -f "$1/manifest" ] || return 0
    mkdir -p "$(dirname "$1")"
    part=$(mktemp -d "$1.part.XXXXXX")
    "$cpu" generate "$part/raw.f32" $((41 + $2)) "$3"
    echo "$2" >"$part/VERSION"
    printf 'seed=%s\ncount=%s\nsha256=%s\n' $((41 + $2)) "$3" \
        "$(sha256sum "$part/raw.f32" | cut -d' ' -f1)" >"$part/manifest"
    whole "$1"
}

# prepare COUNT: sets `ready`, a directory made from this dataset by this program with
# these settings, from an earlier run where there is one
prepare() {
    local set=${OMS_DATASET:-} from key
    if [ -z "$set" ]; then
        set=$kept/synthetic-1-$1
        dataset "$set" 1 "$1"
    fi
    . "$set/manifest"
    [ "$(stat -c %s "$set/raw.f32")" = $((count * 4)) ] || { echo "FAILED: $set is cut off" >&2; exit 1; }
    export DATASET=synthetic DATASET_VERSION FINGERPRINT=$sha256 SEED=$seed
    DATASET_VERSION=$(head -n 1 "$set/VERSION")
    key=$({ cat "$set/VERSION" "$set/manifest"; basename "$cpu"; echo "parts=$parts"; } | sha256sum | cut -c1-16)
    ready=$kept/prepared/$key
    from=$(ms)
    if [ -f "$ready/manifest" ]; then
        [ "$(stat -c %s "$ready/numbers.f32")" = $((count * 4)) ] || { echo "FAILED: $ready is cut off; remove it" >&2; exit 1; }
        echo "prepared numbers $key: reused"
    else
        # Whole and checked first, and only then under its name.
        part=$(mktemp -d "$kept/prepared/.part.XXXXXX")
        "$cpu" prepare "$set/raw.f32" "$part" "$parts"
        "$cpu" check "$part" "$set/raw.f32"
        { cat "$set/manifest"; echo "version=$DATASET_VERSION"; echo "program=$(basename "$cpu")"; echo "parts=$parts"; } >"$part/manifest"
        whole "$ready"
        echo "prepared numbers $key: made"
    fi
    cp "$ready/manifest" "$ready/groups.csv" "$out/"
    echo "prepare_ms = $(($(ms) - from))"
}

gpu() {
    # As `nvidia-smi` counts them, so that both mean the same one.
    export CUDA_DEVICE_ORDER=PCI_BUS_ID
    local card=${CUDA_VISIBLE_DEVICES:-0} compute w from
    # A report of an earlier run here is not one of this.
    rm -f "$out"/{vector_add,reduction,bandwidth,matmul}.json
    ask() { nvidia-smi -i "${card%%,*}" --query-gpu="$1" --format=csv,noheader; }
    compute=$(ask compute_cap) || { echo "FAILED: no GPU here" >&2; exit 1; }
    DRIVER=$(ask driver_version) BUSY=$(ask utilization.gpu | tr -d ' %')
    from=$(ms)
    # For this GPU itself: what is left to the driver to translate fails where the
    # compiler is newer than the driver.
    build gpu.cu nvcc -std=c++17 -O3 -arch="sm_${compute/./}"
    export DRIVER BUSY BUILD_MS=$(($(ms) - from))
    for w in vector_add reduction bandwidth matmul; do
        "$program" "$w" "$1" "$ready/numbers.f32" "$out/$w.json"
    done
}

build cpu.cpp g++ -std=c++17 -O3 -ffp-contract=off -Wall -Wextra -pthread
cpu=$program parts=${PARTS:-16}
case ${1:-} in
self-test) "$cpu" self-test ;;
dataset) dataset "${2:?a directory}" "${3:?a version}" "${4:-33554432}" ;;
prepare) prepare "${2:-33554432}" ;;
smoke)
    prepare 1048576
    gpu smoke
    ;;
benchmark)
    prepare 33554432
    gpu benchmark
    ;;
transfer)
    "$cpu" generate "$out/numbers.bin" 7 $((${2:-64} * 250000))
    (cd "$out" && sha256sum numbers.bin | tee SHA256SUMS)
    seq -f 'row %g' 1 1000 >"$out/table.csv"
    echo "{\"status\": \"complete\", \"metrics\": {\"mb\": ${2:-64}}}" >"$out/transfer.json"
    ;;
*) echo "usage: run.sh self-test | dataset DIR VERSION [COUNT] | prepare [COUNT] | smoke | benchmark | transfer [MB]" >&2; exit 2 ;;
esac
