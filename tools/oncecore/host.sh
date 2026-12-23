# shellcheck shell=bash
set -euo pipefail
[[ $(pwd -P) == "$PWD" && ${PWD##*/} == oncecore.???????? ]]
[[ $1 == "$PWD"/trial.???????? && $(realpath "$1") == "$1" ]]
cd "$1"
shift
exec nice -n 19 unshare -Urmpfn --kill-child --mount-proc env -i \
    PATH=/usr/bin:/bin HOME="$PWD" TMPDIR="$PWD" tini -- bash -euc '
    mount -t tmpfs -o size=64m,nosuid,nodev tmpfs /dev/shm
    [[ $(cat /proc/1/comm) == tini && $(nice) == 19 && $(ip -o link show | wc -l) == 1 ]]
    exec setpriv --no-new-privs --bounding-set=-all --inh-caps=-all --ambient-caps=-all \
        python3.12 -IB ../src/tools/oncecore/speech.py "$@"
' bash "$@"
