#!/bin/sh
set -eu
unset CDPATH
here=$(cd -- "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
trap 'exit 130' INT TERM
root=$scratch/root
pcm=$root/proc/asound/card0
mkdir -p "$root/proc/device-tree" "$root/sys/class/net/lo" "$pcm/pcm0p/sub0" "$pcm/pcm1c/sub0" "$scratch/tmp"
sed -e "s#/proc/#$root/proc/#g" -e "s#/sys/class#$root/sys/class#g" \
    -e "s#/test-agent#$root/test-agent#g" -e 's/^limit=60$/limit=2/' \
    "$here/live-load.sh" >"$scratch/live-load.sh"

cat >"$root/test-agent" <<'STUB'
#!/bin/sh
root=${0%/*}
echo run >>"$root/calls"
[ "$*" = "--exact encrypted_loop::encrypted_live_levels --ignored --nocapture --test-threads=1" ] || exit 99
echo "$$" >>"$root/agents"
sleep 0.1
for stat in /proc/[0-9]*/stat; do
    read -r pid name state parent rest 2>/dev/null <"$stat" || continue
    [ "$parent" = "$PPID" ] && [ "$pid" != "$$" ] && [ "$name" != "(sleep)" ] && echo "$pid" >>"$root/burners"
done
status=$root/proc/asound/card0/pcm1c/sub0/status
passing() {
    echo "running 1 test"
    echo "test encrypted_loop::encrypted_live_levels ... live levels verified frames=96000 hw=1 app=2 ack_hw=3 ack_app=4 silence=5 resume=6 lag=7200"
    echo ok
    echo
    echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out"
}
read -r mode <"$root/mode"
case "$mode" in
    pass) passing ;;
    second) passing; [ "$(wc -l <"$root/calls")" -ne 2 ] || exit 101 ;;
    zero) echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out" ;;
    silent) echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out" ;;
    fault) echo "playback XRUN" >&2; exit 101 ;;
    open) echo "state: RUNNING" >"$status"; passing ;;
    late) echo "state: RUNNING" >"$status"; (sleep 2; echo closed >"$status") >/dev/null 2>&1 & passing ;;
    unload) kill -KILL "$(tail -n 1 "$root/burners")"; passing ;;
    hang) exec sleep 100 ;;
    HUP | INT | TERM | KILL) echo partial; kill -"$mode" "$PPID"; exec sleep 100 ;;
esac
STUB
chmod 700 "$root/test-agent"

die() {
    echo "FAIL $label: $1" >&2
    cat "$scratch/out" >&2
    exit 1
}

reset() {
    printf 'quiet opendot.player_loop=1\n' >"$root/proc/cmdline"
    printf 'vendor,board\0linux,dummy-virt\0' >"$root/proc/device-tree/compatible"
    echo 'processor : 0' >"$root/proc/cpuinfo"
    echo closed >"$pcm/pcm0p/sub0/status"
    echo closed >"$pcm/pcm1c/sub0/status"
    for file in calls agents burners; do : >"$root/$file"; done
    echo pass >"$root/mode"
}

check() {
    label=$1 expected=$2 calls=$3
    shift 3
    code=0
    TMPDIR="$scratch/tmp" "${TEST_SHELL:-sh}" "$scratch/live-load.sh" "$@" >"$scratch/out" 2>&1 || code=$?
    [ "$code" -eq "$expected" ] || die "exit $code, expected $expected"
    [ "$(wc -l <"$root/calls")" -eq "$calls" ] || die "wrong number of runs"
}

has() {
    grep -q -- "$1" "$scratch/out" || die "missing $1"
}

gone() {
    for pid in $(sort -u "$root/$1"); do
        tries=0
        while kill -0 "$pid" 2>/dev/null; do
            [ "$tries" -lt 5 ] || die "$1 process survived"
            tries=$((tries + 1))
            sleep 1
        done
    done
}

tidy() {
    gone burners
    gone agents
    [ -z "$(ls -A "$scratch/tmp")" ] || die "scratch files remain"
}

mode() {
    reset
    echo "$1" >"$root/mode"
}

reset
check arguments 2 0
for value in 0 31 -1 01 1x ''; do check "runs $value" 2 0 0 "$value"; done
for value in 2 -1 '' x; do check "load $value" 2 0 "$value" 1; done
for line in quiet opendot.player_loop=0 opendot.player_loop=10 xopendot.player_loop=1 \
    'opendot.player_loop=1 opendot.player_loop=1' 'opendot.player_loop=1 opendot.player_loop_x'; do
    reset
    echo "$line" >"$root/proc/cmdline"
    check "marker $line" 2 0 1 1
done
for value in linux,dummy-virt2 xlinux,dummy-virt linux-dummy-virt; do
    reset
    printf '%s\0' "$value" >"$root/proc/device-tree/compatible"
    check "machine $value" 2 0 1 1
done
reset
rm "$root/proc/device-tree/compatible"
check "machine missing" 2 0 1 1
reset
mkdir "$root/sys/class/net/eth0"
check "extra network" 2 0 1 1
rmdir "$root/sys/class/net/lo"
check "wrong network" 2 0 1 1
rmdir "$root/sys/class/net/eth0"
check "no network" 2 0 1 1
mkdir "$root/sys/class/net/lo"
reset
echo 'state: RUNNING' >"$pcm/pcm0p/sub0/status"
check "busy PCM" 2 0 1 1
tidy

mode pass
check idle 0 2 0 2
has '^summary load=0 requested=2 started=2 passed=2 failed=0 exit=0$'
[ ! -s "$root/burners" ] || die "unexpected load"
tidy
mode pass
check loaded 0 2 1 2
has '^run=2 load=1 result=pass status=0 lag_frames=7200 reason=none$'
[ "$(sort -u "$root/burners" | wc -l)" -eq 1 ] || die "expected one load process"
tidy
mode pass
check maximum 0 30 0 30
mode second
check "one failure" 1 3 0 3
has 'passed=2 failed=1 exit=1$'
mode zero
check "zero tests" 1 2 0 2
has 'reason=unmatched,unverified$'
has 'passed=0 failed=2 exit=1$'
mode silent
check "no measurement" 1 1 0 1
has 'reason=unverified$'
mode fault
check fault 1 1 1 1
has '^playback XRUN$'
has 'status=101 .*reason=status,unmatched,unverified$'
tidy
mode late
check "late close" 0 1 0 1
mode open
check "open PCM" 1 1 1 3
has 'reason=open$'
has 'requested=3 started=1 passed=0 failed=1 exit=1$'
tidy
mode unload
check "lost load" 1 1 1 1
has 'reason=load$'
mode hang
check hang 1 1 1 1
has 'status=137 .*reason=timeout,status,unmatched,unverified$'
tidy
for pair in HUP:129 INT:130 TERM:143; do
    mode "${pair%:*}"
    check "signal ${pair%:*}" "${pair#*:}" 1 1 3
    has '^partial$'
    has '^run=1 load=1 result=interrupted$'
    has "passed=0 failed=1 exit=${pair#*:}\$"
    [ -s "$root/burners" ] || die "load was not observed"
    tidy
done
mode KILL
check "signal KILL" 137 1 1 3
[ -s "$root/burners" ] || die "load was not observed"
gone burners
kill -KILL "$(cat "$root/agents")"
echo "live-load tests passed"
