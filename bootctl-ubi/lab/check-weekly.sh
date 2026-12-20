#!/bin/sh
set -eu
log=${1:?pass the clock,scrub serial log for the full-size CI fixtures}
if grep -E 'LAB FAILED|Kernel panic|panicked' "$log"; then exit 1; fi
sed -nE '/^LAB (scrub:|scrub ok|clock ok|PASSED)|^reboot: Power down/ {
    s/ in [0-9]+ ms$//
    s/ seconds=[0-9]+$//
    p
}' "$log" | diff -u /dev/fd/3 - 3<<'EXPECTED'
LAB scrub: slot a runs, 88 FIT blocks moved
LAB scrub: slot b runs, 88 FIT blocks moved
LAB scrub ok passes=2 fit_blocks_moved=176 flips=20 below_threshold=2 uncorrectable=2 retries=2 resumed=2 busy_both_ways=2 refused_before_attempt=6 child_kills=2 digest_errors=2 refused_clocks=8 reboot_due=2 reboot_skips=8 reboot_checkpoints=2 reboot_jumps=2 reboot_trials_refused=2 damaged_checkpoints_refused=8 approval_refusals=24 approval_changes=2 node_refusals=8 node_changes=2 equal_fit_errors=2
LAB clock ok slots=2 verified_pairs=4 jumps=2 disconnects=2 invalid=2 stale=1 reboot_checkpoints=1 reboot_jumps=1 agent_scans=6 agent_list_refusals=6 agent_read_errors=2 agent_retry_skips=2 agent_retries=2 service_scans=2 service_skips=4 service_stops=4 ubifs_remounts=2 missing_mount_refusals=2 readonly_refusals=2
LAB PASSED
reboot: Power down
EXPECTED
