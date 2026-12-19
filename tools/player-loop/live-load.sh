#!/bin/sh
set -eu
umask 077

refuse() {
    echo "live-load: $1" >&2
    exit 2
}

[ "$#" -eq 2 ] || refuse "usage: live-load.sh LOAD(0|1) RUNS(1-30)"
load=$1
runs=$2
case "$load" in 0 | 1) ;; *) refuse "load must be 0 or 1" ;; esac
case "$runs" in [1-9] | [12][0-9] | 30) ;; *) refuse "runs must be 1-30" ;; esac

marker=$(tr -s '[:space:]' '\n' </proc/cmdline | grep '^opendot\.player_loop' || :)
[ "$marker" = opendot.player_loop=1 ] || refuse "the guest marker is missing"
tr '\0' '\n' </proc/device-tree/compatible | grep -Fqx linux,dummy-virt ||
    refuse "the machine is not linux,dummy-virt"
networks=$(ls -A /sys/class/net) || refuse "cannot list the network interfaces"
[ "$networks" = lo ] || refuse "the network is not only lo"
[ -x /test-agent ] || refuse "the test executable is missing"

closed() {
    for file in /proc/asound/card0/pcm*/sub*/status; do
        [ -r "$file" ] || return 1
        state=
        read -r state <"$file" || :
        [ "$state" = closed ] || return 1
    done
}

wait_closed() {
    tries=0
    until closed; do
        [ "$tries" -lt 5 ] || return 1
        tries=$((tries + 1))
        sleep 1
    done
}

burn() {
    while kill -0 "$$" 2>/dev/null; do
        step=0
        while [ "$step" -lt 10000 ]; do
            step=$((step + 1))
        done
    done
}

closed || refuse "a PCM substream is missing or open"

limit=60
burner=
agent=
scratch=
run=0
passed=0
failed=0

cleanup() {
    code=$?
    trap '' INT TERM HUP
    trap - EXIT
    set +e
    if [ -n "$burner" ]; then
        kill -KILL "$burner" 2>/dev/null
        wait "$burner" 2>/dev/null
    fi
    if [ -n "$agent" ]; then
        kill -KILL "$agent" 2>/dev/null
        wait "$agent" 2>/dev/null
        cat "$scratch/log"
        failed=$((failed + 1))
        echo "run=$run load=$load result=interrupted"
    fi
    if ! wait_closed; then
        echo "live-load: a PCM substream is still open" >&2
        [ "$code" -ne 0 ] || code=1
    fi
    [ -z "$scratch" ] || rm -rf "$scratch"
    echo "summary load=$load requested=$runs started=$run passed=$passed failed=$failed exit=$code"
    exit "$code"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

scratch=$(mktemp -d)
if [ "$load" -eq 1 ]; then
    burn </dev/null >/dev/null 2>&1 &
    burner=$!
fi
echo "start load=$load runs=$runs cpus=$(grep -c '^processor' /proc/cpuinfo || :)"

while [ "$run" -lt "$runs" ]; do
    run=$((run + 1))
    reason=
    status=0
    elapsed=0
    /test-agent --exact encrypted_loop::encrypted_live_levels --ignored --nocapture \
        --test-threads=1 </dev/null >"$scratch/log" 2>&1 &
    agent=$!
    while kill -0 "$agent" 2>/dev/null; do
        if [ "$elapsed" -ge "$limit" ]; then
            kill -KILL "$agent" 2>/dev/null || :
            reason=$reason,timeout
            break
        fi
        sleep 1
        elapsed=$((elapsed + 1))
    done
    wait "$agent" 2>/dev/null || status=$?
    agent=
    cat "$scratch/log"
    [ "$status" -eq 0 ] || reason=$reason,status
    matched=$(grep -c '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$scratch/log" || :)
    [ "$matched" -eq 1 ] || reason=$reason,unmatched
    lag=$(sed -n 's/.*live levels verified frames=96000 .* lag=\([0-9][0-9]*\)$/\1/p' "$scratch/log")
    case "$lag" in '' | *[!0-9]*) lag=none reason=$reason,unverified ;; esac
    if [ -n "$burner" ] && ! kill -0 "$burner" 2>/dev/null; then
        reason=$reason,load
    fi
    open=0
    wait_closed || open=1
    [ "$open" -eq 0 ] || reason=$reason,open
    if [ -z "$reason" ]; then
        passed=$((passed + 1))
        result=pass
    else
        failed=$((failed + 1))
        result=fail
    fi
    reason=${reason#,}
    echo "run=$run load=$load result=$result status=$status lag_frames=$lag reason=${reason:-none}"
    [ "$open" -eq 0 ] || break
done

[ "$failed" -eq 0 ] && [ "$passed" -eq "$runs" ]
