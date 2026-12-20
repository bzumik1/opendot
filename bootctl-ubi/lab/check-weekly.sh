#!/bin/sh
set -eu
usage() {
	echo "usage: check-weekly.sh [--ul9-ring] LOG" >&2
	exit 2
}
slot_blocks=88
case $# in
1) log=$1 ;;
2)
	[ "$1" = --ul9-ring ] || usage
	slot_blocks=90
	log=$2
	;;
*) usage ;;
esac
case $log in
-*) usage ;;
esac
if [ ! -f "$log" ] || [ ! -r "$log" ]; then
	echo "check-weekly.sh: cannot read $log" >&2
	exit 2
fi
total_blocks=$((slot_blocks * 2))
if grep -E 'LAB FAILED|Kernel panic|panicked|BUG:|Oops:|WARNING:' "$log"; then exit 1; fi
sed -nE '
    /^LAB scrub: /s/ in [0-9]+ ms$//
    /^LAB (scrub|clock) ok /s/ seconds=[0-9]+$//
    /^LAB (scrub:|scrub ok|clock ok|physical power cuts|PASSED)|^reboot: Power down/p
' "$log" | diff -u /dev/fd/3 - 3<<EXPECTED
LAB scrub: slot a runs, $slot_blocks FIT blocks moved
LAB scrub: slot b runs, $slot_blocks FIT blocks moved
LAB scrub ok passes=2 fit_blocks_moved=$total_blocks flips=20 below_threshold=2 uncorrectable=2 retries=2 resumed=2 busy_both_ways=2 refused_before_attempt=6 child_kills=2 digest_errors=2 refused_clocks=8 reboot_due=2 reboot_skips=8 reboot_checkpoints=2 reboot_jumps=2 reboot_trials_refused=2 damaged_checkpoints_refused=8 approval_refusals=24 approval_changes=2 node_refusals=8 node_changes=2 equal_fit_errors=2
LAB clock ok slots=2 verified_pairs=4 jumps=2 disconnects=2 invalid=2 stale=1 reboot_checkpoints=1 reboot_jumps=1 agent_scans=6 agent_list_refusals=6 agent_read_errors=2 agent_retry_skips=2 agent_retries=2 service_scans=2 service_skips=4 service_stops=4 ubifs_remounts=2 missing_mount_refusals=2 readonly_refusals=2
LAB physical power cuts: 0
LAB PASSED
reboot: Power down
EXPECTED
