#!/bin/sh
export PATH=/bin:/sbin:/usr/bin:/usr/sbin
set -eu
[ "$$" = 1 ] || exit 2
mount -t devtmpfs none /dev
mount -t proc none /proc
mount -t sysfs none /sys
mount -t tmpfs none /tmp
mount -t tmpfs -o mode=0755 none /run
exec >/dev/console 2>&1
marker=$(tr -s '[:space:]' '\n' </proc/cmdline | grep '^opendot\.health' || :)
[ "$marker" = opendot.health=1 ] || exit 2
tr '\0' '\n' </proc/device-tree/compatible | grep -Fxq linux,dummy-virt || exit 2
set -- /sys/class/net/*
[ "$#" = 1 ] && [ "$1" = /sys/class/net/lo ] || exit 2
[ -x /test-device ] && [ ! -e /etc/opendot/api.key ] || exit 2
ubi=0
if tr -s '[:space:]' '\n' </proc/cmdline | grep -Fxq lab.groups=health; then
    [ -e /proc/synthnand ] || exit 2
    ubi=1
fi
trap 'echo LAB-FAIL; poweroff -f' EXIT
if [ "$ubi" = 1 ]; then
    for observer in /observe /observe-cannoli; do
        if "$observer" /run/absent-seed --listen-loopback 26174 >/tmp/board-port 2>/tmp/board-refusal; then exit 1; fi
        [ ! -s /tmp/board-port ]
        grep -Fq 'usage: opendot-boot-observe' /tmp/board-refusal
        for mode in bounded continuous; do
            set -- --cannoli-read-only /run/absent-seed
            if [ "$mode" = continuous ]; then set -- "$@" --listen-loopback 26174; fi
            if "$observer" "$@" >/tmp/board-port 2>/tmp/board-refusal; then exit 1; fi
            [ ! -s /tmp/board-port ]
            if [ "$observer" = /observe ]; then
                grep -Fq 'usage: opendot-boot-observe' /tmp/board-refusal
            else
                grep -Fq 'Unclear("/proc/device-tree/compatible")' /tmp/board-refusal
            fi
        done
    done
    set --
    echo "LAB Cannoli observer refused QEMU before listening"
fi
/bin/busybox ifconfig lo up
mount -t tmpfs none /sys/class/net
mkdir /sys/class/net/wlan0 /run/wifi
ln -s /tmp/board/proc/1/root/run/opendot /run/opendot
export OPENDOT_ORACLE=/oracle
mac=$(printf '%02x:%02x:%02x:%02x:%02x:%02x' 2 0 0 0 0 1)
echo "$mac" >/sys/class/net/wlan0/address
: >/run/wifi/address-set
mount -t tmpfs none /sys/firmware/devicetree/base/chosen
cd /proc/device-tree/chosen
printf 'a\000' >opendot,slot
printf 'trial\000' >opendot,boot-reason
printf '\000\000\000\001' >opendot,trial
printf '\000\000\000\000' >opendot,fail-count
printf '\000\000\000\002' >opendot,record-seq
printf '%032d' 1 >opendot,fit-sha256
cd /
id=$(cat /proc/sys/kernel/random/boot_id)
printf 'format 1\nboot-id %s\nslot a\nslot-policy uboot\nbytes 4096\nsha256 1%063d\n' "$id" 1 >/etc/opendot/running-system
trials=0
recoveries=0
check() {
    echo "LAB case $1"
    case "$2" in
        fallback|both-failing|no-record) test_name=recovery::manual ;;
        ecc) test_name=observation_ecc ;;
        cannoli) test_name=read_only_observer ;;
        split|unsettled) test_name=interrupted_trial ;;
        *) test_name=health::local_agent_health ;;
    esac
    OPENDOT_EXPECT="$2" /test-device --ignored --exact "$test_name" --nocapture > /tmp/test 2>&1 || { cat /tmp/test;exit 1; }
    grep -E 'LAB (health|trial|recovery|controller)' /tmp/test
    grep -q '1 passed' /tmp/test
    if [ "$ubi" = 1 ]; then
        case "$2" in
            ecc)
                grep -E "LAB nand record_changes=0 scrubs=2 other_data_pages=[1-9][0-9]* detached=yes$" /tmp/test
                return 0 ;;
            unconfirmed|expired) changes=0 ;;
            unsettled) changes=1 ;;
            trial|lost|split|fallback|both-failing|no-record) changes=2 ;;
            *) return 0 ;;
        esac
        grep -E "LAB nand changes=$changes other_data_pages=[1-9][0-9]* detached=yes$" /tmp/test
        case "$2" in
            fallback|both-failing|no-record) recoveries=$((recoveries + 1)) ;;
            *) trials=$((trials + 1)) ;;
        esac
    fi
}
s=/usr/sbin/opendot-agent-supervise
b=/etc/init.d/S99opendot-boot
key=/etc/opendot/api.key
newkey() {
    (umask 077; printf '%s %s\n' "$mac" "$(head -c 32 /dev/urandom|base64)" >"$key")
}
start() {
    "$s" >/tmp/server 2>&1 &
    pid=$!
    for _ in $(seq 1 60); do
        if "$s" ready; then return; fi
        sleep 0.1
    done
    tail -8 /tmp/server
    exit 1
}
check early boot
"$b" start
check missing agent
start
check plaintext agent
"$s" stop
wait "$pid"
newkey
start
opendot-agent check
"$s" probe
check serving ok
cp "$key" /tmp/key
newkey
check changed-key agent
cp /tmp/key "$key"
check restored ok
agent=$(cat /run/opendot-agent.child)
pause_check() {
    rm -f /run/pause-agent /run/paused /run/resume-agent /run/resumed
    (
        while [ ! -e /run/pause-agent ]; do sleep 0.02; done
        kill -STOP "$agent"
        while ! grep -q '^State:.*T ' "/proc/$agent/status"; do sleep 0.02; done
        : >/run/paused
        while [ ! -e /run/resume-agent ]; do sleep 0.02; done
        kill -CONT "$agent"
        : >/run/resumed
    ) &
    pauser=$!
    check "$1" "$2"
    wait "$pauser"
}
if [ "$ubi" = 1 ] && tr -s '[:space:]' '\n' </proc/cmdline | grep -Fxq lab.ha=1; then
    export OPENDOT_HA=1
    { head -c 31 /dev/zero; printf '\001'; } >/proc/device-tree/chosen/opendot,fit-sha256
fi
select_slot() {
    printf '%s\000' "$slot" >/proc/device-tree/chosen/opendot,slot
    printf 'format 1\nboot-id %s\nslot %s\nslot-policy uboot\nbytes 4096\nsha256 1%063d\n' "$id" "$slot" 1 >/etc/opendot/running-system
}
for slot in a b; do
    select_slot
    if [ "${OPENDOT_HA:-}" = 1 ]; then
        check "bridge-$slot-cannoli" cannoli
        check "bridge-$slot-split" split
        continue
    fi
    if [ "$ubi" = 1 ]; then
        check "writer-$slot-split" split
        check "writer-$slot-unsettled" unsettled
        chosen=/proc/device-tree/chosen
        printf '\000\000\000\000' >"$chosen/opendot,trial"
        for reason in fallback both-failing no-record; do
            case "$reason" in
                fallback) printf '\000\000\000\003' >"$chosen/opendot,fail-count" ;;
                both-failing) printf '\000\000\000\007' >"$chosen/opendot,fail-count" ;;
                no-record)
                    [ "$slot" = a ] || continue
                    printf '\000\000\000\000' >"$chosen/opendot,fail-count"
                    printf '\000\000\000\000' >"$chosen/opendot,record-seq"
                    ;;
            esac
            printf '%s\000' "$reason" >"$chosen/opendot,boot-reason"
            pause_check "recover-$slot-$reason" "$reason"
        done
        printf 'trial\000' >"$chosen/opendot,boot-reason"
        printf '\000\000\000\001' >"$chosen/opendot,trial"
        printf '\000\000\000\000' >"$chosen/opendot,fail-count"
        printf '\000\000\000\002' >"$chosen/opendot,record-seq"
    fi
    check "missing-reach-$slot" unconfirmed
    for scenario in expired trial lost; do
        pause_check "mid-commit-$slot-$scenario" "$scenario"
    done
done
if [ "$ubi" = 1 ] && [ "${OPENDOT_HA:-}" != 1 ]; then
    for slot in a b; do
        select_slot
        check "observer-$slot-cannoli" cannoli
        check "observer-$slot-ecc" ecc
    done
fi
kill -STOP "$agent"
"$s" ready
check stopped agent
kill -CONT "$agent"
check resumed ok
echo '11111111-1111-1111-1111-111111111111' >/run/opendot-boot-completed
check wrong-boot boot
"$b" start
check current-boot ok
"$b" stop
check shutdown boot
"$s" stop
wait "$pid"
if [ "$ubi" = 1 ]; then
    if [ "${OPENDOT_HA:-}" = 1 ]; then
        [ "$trials" -eq 2 ]
        echo "LAB bridge ok trials=$trials"
    else
        [ "$trials" -eq 12 ]
        [ "$recoveries" -eq 5 ]
        echo "LAB health ok trials=$trials recoveries=$recoveries"
    fi
    echo 'LAB PASSED'
else
    echo LAB-PASS
fi
trap - EXIT
poweroff -f
