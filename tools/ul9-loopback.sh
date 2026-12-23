#!/bin/bash
set -euo pipefail
umask 077
ulimit -c 0
repo=$(cd "$(dirname "$0")/.." && pwd -P)
cache=$(cd "${CARGO_HOME:-$HOME/.cargo}/registry" && pwd -P)
[[ $EUID != 0 && $TMPDIR == /* && $(cd "$TMPDIR" && pwd -P) == "$TMPDIR" ]]
[[ $TMPDIR/ != "$repo/"* && $TMPDIR$cache != *[,:]* ]]
[[ $(df -Pm "$TMPDIR" | awk 'NR==2 {print $4}') -gt 9728 ]]
work=$(mktemp -d "$TMPDIR/ul9-loopback.XXXXXXXX")
cd "$work"
[[ $(pwd -P) == "$work" ]]
trap 'rm -rf -- "$work"' EXIT
mkdir home cargo registry regwork upper scratch empty
git -C "$repo" archive HEAD Cargo.toml Cargo.lock .cargo/config.toml agent bootctl bootctl-ubi/src \
    bootctl-ubi/Cargo.toml datastore improv-ble mic-ipc ota ota-sim peripherals speaker-dsp ultrasound-presence voice-input wake-word tools/micprobe \
    tools/ul9-{e2e,assist,session,session-test}.c tools/ul9-kmsg.h |
nice -n 19 timeout --foreground -k 5s 15m unshare -Urmpfn --kill-child --mount-proc \
    env -i PATH="$PATH" LANG=C HOME="$work/home" TMPDIR="$work" \
    RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="$work/cargo" \
    CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 \
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
    tini -- bash -euc '
        mount -t tmpfs -o size=64m,nosuid,nodev tmpfs /dev/shm
        ip link set lo up
        mount -t overlay -o "lowerdir=$PWD/empty,upperdir=$PWD/upper,workdir=$PWD/scratch,userxattr" overlay cargo
        mkdir cargo/registry
        mount -t overlay -o "lowerdir=$1,upperdir=$PWD/registry,workdir=$PWD/regwork,userxattr" overlay cargo/registry
        alsa=$(cc -print-file-name=libasound.so.2)
        [[ $alsa == /* && -f $alsa ]]
        ln -s "$alsa" libasound.so
        export LIBRARY_PATH=$PWD
        exec setpriv --no-new-privs --bounding-set=-all --inh-caps=-all --ambient-caps=-all bash "$2/tools/ul9-e2e.sh"
    ' bash "$cache" "$repo"
