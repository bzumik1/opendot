#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
if [ "$#" -gt 1 ]; then
	echo "pass one comma-separated group list" >&2
	exit 2
fi
if [ "$#" -eq 1 ]; then
	case "$1" in
	''|,*|*,|*,,*|*[!a-z,]*) echo "invalid group list" >&2; exit 2 ;;
	esac
fi
image=${LAB_QEMU_IMAGE:-sha256:90330e94263f7f3ff9f2ebbf8d4df58430cc487bdd18fb0305890ec03692e43e}
name=${LAB_NAME:-ubilab-net-guest}
kernel=${LAB_NET_IMAGE:-$work/kernel/out/arch/arm64/boot/Image}
config=${LAB_NET_CONFIG:-$(dirname "$kernel")/../../../.config}
log=$work/${LAB_LOG:-serial-net.txt}
[ -s "$kernel" ] && [ -s "$work/${LAB_ROOT:-root-pair}/init" ]
sh "$(dirname "$0")/check-net-config.sh" "$config"
[ ! -e "$log" ] || { echo "$log exists; set LAB_LOG" >&2; exit 1; }
groups=${1:+lab.groups=$1}
case ",${1-}," in
,commitreset,) ;;
*,commitreset,*) echo "run commitreset separately" >&2; exit 2 ;;
,installreset,) ;;
*,installreset,*) echo "run installreset separately" >&2; exit 2 ;;
,weeklyreset,|,weeklywrite,) LAB_LOGLEVEL=7 ;;
*,weeklywrite,*) echo "run weeklywrite separately" >&2; exit 2 ;;
*,weeklyreset,*) echo "run weeklyreset separately" >&2; exit 2 ;;
,health,) groups="$groups opendot.health=1" ;;
*,health,*) echo "run health separately" >&2; exit 2 ;;
esac
if [ "${LAB_ROOT:-}" = root-dropbear ]; then
    [ "${1-}" = health ] || exit 2
    groups="$groups lab.dropbear=1"
fi
raw=$(mktemp "$work/.serial.XXXXXXXX")
trap 'rm -f "$raw"' EXIT
result=0
user=$(id -u):$(id -g)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then user=0:0; fi
docker run --rm --name "$name" --pull=never --network=none --cpus 1 --memory 1800m \
	--read-only --tmpfs /run:size=128m,mode=1777 --cap-drop ALL --security-opt no-new-privileges --user "$user" \
	-v "$work/${LAB_ROOT:-root-pair}:/root-ro:ro" -v "$kernel:/Image:ro" \
	-e GROUPS_ARG="$groups" -e LAB_LOGLEVEL="${LAB_LOGLEVEL:-3}" -e LIMIT="${LAB_TIMEOUT:-14400}" \
	--entrypoint nice "$image" -n 19 sh -euc '
	(cd /root-ro && find . | LC_ALL=C sort | cpio -o -H newc --quiet --reproducible -R 0:0 > /run/initrd)
	exec timeout -k 10 "$LIMIT" qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 1088M \
		-nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
		-kernel /Image -initrd /run/initrd \
		-append "console=ttyAMA0 loglevel=${LAB_LOGLEVEL:-3} panic=0 mem=256M synthnand.phys=0x60000000 OPENDOT_ORACLE=/oracle $GROUPS_ARG"
' < /dev/null >"$raw" || result=$?
tr -d '\r' <"$raw" >"$log"
tail -n 3 "$log"
[ "$result" -eq 0 ] || exit "$result"
grep -qx 'LAB PASSED' "$log"
if grep -qE 'LAB FAILED|panicked|Kernel panic' "$log"; then
	exit 1
fi
if [ "${1-}" = commitreset ]; then
    sh "$(dirname "$0")/check-commit-reset.sh" "$log"
fi
if [ "${1-}" = installreset ]; then
    sh "$(dirname "$0")/check-install-reset.sh" "$log"
fi
if [ "${1-}" = weeklywrite ]; then
    sh "$(dirname "$0")/check-weekly-write.sh" "$log"
fi
if [ "${1-}" = weeklyreset ]; then
    sh "$(dirname "$0")/check-weekly-reset.sh" "$log"
fi
if [ "${1-}" = health ]; then
    grep -qx 'LAB Cannoli observer refused QEMU before listening' "$log"
    [ "$(grep -c 'LAB controller observation=' "$log")" -eq 10 ] || exit 1
    [ "$(grep -c 'LAB controller observation=other-slot current_seq=2 extra_writes=0$' "$log")" -eq 4 ] || exit 1
    [ "$(grep -c 'LAB controller observation=undecided current_seq=null extra_writes=0$' "$log")" -eq 4 ] || exit 1
    [ "$(grep -c 'LAB controller observation=committed current_seq=3 extra_writes=0$' "$log")" -eq 2 ] || exit 1
    grep -qx 'LAB health ok trials=12 recoveries=5' "$log"
    [ "$(grep -c '^LAB trial ' "$log")" -eq 12 ] || exit 1
    [ "$(grep -c 'LAB recovery read_errors=4 extra_writes=0 copies=2,3$' "$log")" -eq 4 ] || { echo "incomplete trial read fault checks" >&2; exit 1; }
    [ "$(grep -c '^LAB recovery reason=' "$log")" -eq 5 ] || exit 1
    [ "$(grep -c 'LAB controller ecc ' "$log")" -eq 4 ] || exit 1
    [ "$(grep -Ec 'LAB nand record_changes=0 scrubs=2 other_data_pages=[1-9][0-9]* detached=yes$' "$log")" -eq 2 ] || exit 1
    [ "$(grep -c 'LAB controller cannoli ' "$log")" -eq 2 ] || exit 1
    [ "$(grep -c '^LAB controller reach ' "$log")" -eq 2 ] || exit 1
    transport=pipe
    if [ "${LAB_ROOT:-}" = root-dropbear ]; then transport=dropbear; fi
    for slot in a b; do
        result="LAB controller reach slot=$slot transport=$transport stale=refused signed=yes lost=withheld retry=confirmed latched=yes missing=refused precommit_writes=0"
        [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        result="LAB controller slot-check slot=$slot signed=yes damaged=refused writable=refused writes=0"
        [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        result="LAB controller cannoli slot=$slot writable=refused signed=yes changed=refused writes=0"
        [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        result="LAB controller persistent slot=$slot short=tolerated header=tolerated writable=refused restarted=26174 limit=16 writes=0"
        [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        result="LAB controller enrollment slot=$slot pin=verified short=refused long=refused mismatch=refused regular=refused writes=0"
        [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        result="LAB controller stdio slot=$slot signed=2 invalid=refused writable=refused writes=0"
        [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        if [ "${LAB_ROOT:-}" = root-dropbear ]; then
            result="LAB controller dropbear slot=$slot signed=3 wrong_host=refused recovered=yes slot_checks=2 streamed=2 wrong_pair=refused writes=0"
            [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        fi
        for copy in 0 1; do
            result="LAB controller ecc slot=$slot copy=$copy unreadable=refused corrected=relocated records=unchanged"
            [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || { echo "missing or repeated ECC check for $slot copy $copy" >&2; exit 1; }
        done
        for reason in fallback both-failing no-record; do
            seq=3
            if [ "$reason" = no-record ]; then
                [ "$slot" = a ] || continue
                seq=1
            fi
            result="LAB recovery reason=$reason slot=$slot read_errors=4 stalled_writes=0 retry_writes=2 cold=$slot seq=$seq"
            [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || { echo "missing or repeated $reason for $slot" >&2; exit 1; }
        done
        for scenario in split unsettled; do
            result="LAB trial scenario=$scenario writer=killed copies=2,3 early_settlement=refused watchdog_slot=$slot"
            [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || { echo "missing or repeated $scenario for $slot" >&2; exit 1; }
        done
        watchdog=b
        [ "$slot" = b ] && watchdog=a
        result="LAB trial unconfirmed slot=$slot agent=ok signed=yes commit=refused last_feed=295 expired=300 late=refused writes=0 watchdog_slot=$watchdog"
        [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || { echo "missing or repeated unconfirmed for $slot" >&2; exit 1; }
        result="LAB trial stalled_writes=0 last_feed=895 expired=yes watchdog_slot=$watchdog"
        [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        for scenario in trial lost; do
            result="LAB trial stalled_writes=0 retry_writes=2 settled=yes last_feed=930 watchdog_slot=$slot scenario=$scenario"
            [ "$(grep -Fxc "$result" "$log")" -eq 1 ] || exit 1
        done
    done
fi
if [ "$#" -eq 1 ]; then
	awk -v groups="$1" '
		BEGIN { n = split(groups, requested, ",") }
		$1 == "LAB" && $3 == "ok" { seen[$2]++ }
		END {
			for (i = 1; i <= n; i++) {
				group = requested[i]
				if (seen[group] != 1) {
					print "missing or repeated result for " group > "/dev/stderr"
					exit 1
				}
				delete seen[group]
			}
		}' "$log"
fi
