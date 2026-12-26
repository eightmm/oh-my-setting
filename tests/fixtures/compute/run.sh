#!/usr/bin/env bash
# Builds and runs what is asked for; README.md says what. Reports go to out/RUN/.
set -euo pipefail
# Slurm runs a copy of this script from a directory of its own.
cd "${SLURM_SUBMIT_DIR:-$(dirname "$0")}"
PATH=$PATH:/usr/local/cuda/bin
out=out/${OMS_RUN:-here}
kept=${OMS_SCRATCH:-$PWD/cache}/oms-compute
mkdir -p "$out"
# Even compilation or dataset setup may fail before gpu() runs.
case ${1:-} in
smoke | benchmark) rm -f "$out"/{vector_add,reduction,bandwidth,matmul}.json ;;
transfer) rm -f "$out/transfer.json" ;;
esac
mkdir -p build "$kept/prepared"
part=

ms() { echo $(($(date +%s%N) / 1000000)); }

# build SOURCE COMPILER WORD...: sets `program`, whose name tells all it was made from
build() {
    local key
    key=$({ cat data.h "$1"; echo "$@"; "$2" --version; } | sha256sum | cut -d' ' -f1)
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

# Never evaluate text from a shared dataset as shell code.
digest() { sha256sum <"$1" | cut -d' ' -f1; }
failed() { echo "FAILED: $*" >&2; exit 1; }

# Include both products. Compare the complete manifest, so a renamed cache
# entry cannot stand in for another program or input.
manifest() {
    local numbers groups
    numbers=$(digest "$1/numbers.f32")
    groups=$(digest "$1/groups.csv")
    printf '%s\nnumbers_sha256=%s\ngroups_sha256=%s\n' "$inputs" "$numbers" "$groups"
}

# prepare COUNT: an explicitly named dataset supplies its own count.
prepare() {
    local set=${OMS_DATASET:-} from key inputs seed count hash state
    if [ -z "$set" ]; then
        set=$kept/synthetic-1-$1
        dataset "$set" 1 "$1"
    fi
    # The producer writes exactly these three fields.
    {
        read -r seed && read -r count && read -r hash
    } <"$set/manifest" || failed "incomplete manifest in $set"
    [[ $seed =~ ^seed=[0-9]{1,18}$ && $count =~ ^count=[1-9][0-9]{0,9}$ && $hash =~ ^sha256=[0-9a-f]{64}$ ]] ||
        failed "invalid manifest in $set"
    SEED=${seed#*=} count=${count#*=} FINGERPRINT=${hash#*=}
    read -r DATASET_VERSION <"$set/VERSION" || failed "missing version in $set"
    [[ $DATASET_VERSION =~ ^[0-9]{1,18}$ ]] || failed "invalid version in $set"
    export DATASET=synthetic DATASET_VERSION FINGERPRINT SEED
    [ "$(stat -c %s "$set/raw.f32")" = $((count * 4)) ] &&
        [ "$(digest "$set/raw.f32")" = "$FINGERPRINT" ] || failed "raw data changed in $set"
    inputs=$(printf 'seed=%s\ncount=%s\nsha256=%s\nversion=%s\nprogram=%s\nparts=%s' \
        "$SEED" "$count" "$FINGERPRINT" "$DATASET_VERSION" "${cpu##*/}" "$parts")
    key=$(printf '%s\n' "$inputs" | sha256sum | cut -d' ' -f1)
    ready=$kept/prepared/$key
    from=$(ms)
    if [ -f "$ready/manifest" ]; then
        state=reused
    else
        part=$(mktemp -d "$kept/prepared/.part.XXXXXX")
        "$cpu" prepare "$set/raw.f32" "$part" "$parts"
        "$cpu" check "$part" "$set/raw.f32"
        [ "$(digest "$set/raw.f32")" = "$FINGERPRINT" ] || failed "raw data changed during preparation"
        manifest "$part" >"$part/manifest"
        whole "$ready"
        state=made
    fi
    # Also check the winner of a race to publish.
    manifest "$ready" | cmp -s - "$ready/manifest" || failed "prepared files changed in $ready"
    echo "prepared numbers $key: $state"
    cp "$ready/manifest" "$ready/groups.csv" "$out/"
    echo "prepare_ms = $(($(ms) - from))"
}

gpu() {
    # As `nvidia-smi` counts them, so that both mean the same one.
    export CUDA_DEVICE_ORDER=PCI_BUS_ID
    local card=${CUDA_VISIBLE_DEVICES:-0} compute w from
    ask() { nvidia-smi -i "${card%%,*}" --query-gpu="$1" --format=csv,noheader; }
    compute=$(ask compute_cap) || { echo "FAILED: no GPU here" >&2; exit 1; }
    DRIVER=$(ask driver_version) BUSY=$(ask utilization.gpu | tr -d ' %')
    from=$(ms)
    # For this GPU itself: what is left to the driver to translate fails where the
    # compiler is newer than the driver.
    build gpu.cu nvcc -std=c++17 -O3 -arch="sm_${compute/./}"
    export DRIVER BUSY BUILD_MS=$(($(ms) - from))
    part=$(mktemp -d "$out/.part.XXXXXX")
    for w in vector_add reduction bandwidth matmul; do
        "$program" "$w" "$1" "$ready/numbers.f32" "$part/$w.json"
    done
    mv "$part"/*.json "$out/"
}

build cpu.cpp g++ -std=c++17 -O3 -ffp-contract=off -Wall -Wextra -pthread
cpu=$program parts=${PARTS:-16}
case ${1:-} in
self-test) "$cpu" self-test ;;
dataset) dataset "${2:?a directory}" "${3:?a version}" "${4:-33554432}" ;;
prepare) prepare "${2:-33554432}" ;;
smoke | benchmark)
    [ "$1" = smoke ] && n=1048576 || n=33554432
    prepare "$n"
    gpu "$1"
    ;;
transfer)
    "$cpu" generate "$out/numbers.bin" 7 $((${2:-64} * 250000))
    (cd "$out" && sha256sum numbers.bin | tee SHA256SUMS)
    seq -f 'row %g' 1 1000 >"$out/table.csv"
    echo "{\"status\": \"complete\", \"metrics\": {\"mb\": ${2:-64}}}" >"$out/transfer.json"
    ;;
*) echo "usage: run.sh self-test | dataset DIR VERSION [COUNT] | prepare [COUNT] | smoke | benchmark | transfer [MB]" >&2; exit 2 ;;
esac
