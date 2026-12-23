# shellcheck shell=bash
set -euo pipefail
umask 077
ulimit -c 0
[[ $PWD != *[,:]* && $(stat -c %a .) == 700 && $PWD == /*/oncecore.???????? && $(pwd -P) == "$PWD" ]]
[[ $(df -Pm . | awk 'END{print $4}') -gt 9728 ]]
[[ $EUID != 0 && $HOME != *[,:]* && -d $HOME/.cargo/registry ]]
mkdir home cargo registry regwork upper scratch empty build fixture
export TMPDIR=$PWD
cp -R src/. build/
nice -n 19 unshare -Urmpfn --kill-child --mount-proc env -i \
    PATH="$HOME/.rustup/toolchains/1.90.0-x86_64-unknown-linux-gnu/bin:/usr/bin:/bin" \
    HOME="$PWD/home" TMPDIR="$PWD" CARGO_HOME="$PWD/cargo" CARGO_NET_OFFLINE=true \
    CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 \
    tini -- bash -euc '
    mount -t tmpfs -o size=64m,nosuid,nodev tmpfs /dev/shm
    ip link set lo up
    mount -t overlay -o "lowerdir=$PWD/empty,upperdir=$PWD/upper,workdir=$PWD/scratch,userxattr" overlay cargo
    mkdir cargo/registry
    mount -t overlay -o "lowerdir=$1,upperdir=$PWD/registry,workdir=$PWD/regwork,userxattr" overlay cargo/registry
    [[ $(cat /proc/1/comm) == tini && $(nice) == 19 && $(ip -o link show | wc -l) == 1 ]]
    exec setpriv --no-new-privs --bounding-set=-all --inh-caps=-all --ambient-caps=-all bash build/tools/oncecore/compile.sh
' bash "$HOME/.cargo/registry"
