#!/bin/sh
set -eu
lab=$(cd "$(dirname "$0")" && pwd)
check="$lab/check-weekly.sh"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
scrub_fields="flips=20 below_threshold=2 uncorrectable=2 retries=2 resumed=2 busy_both_ways=2 refused_before_attempt=6 child_kills=2 digest_errors=2 refused_clocks=8 reboot_due=2 reboot_skips=8 reboot_checkpoints=2 reboot_jumps=2 reboot_trials_refused=2 damaged_checkpoints_refused=8 approval_refusals=24 approval_changes=2 node_refusals=8 node_changes=2 equal_fit_errors=2"
clock_fields="slots=2 verified_pairs=4 jumps=2 disconnects=2 invalid=2 stale=1 reboot_checkpoints=1 reboot_jumps=1 agent_scans=6 agent_list_refusals=6 agent_read_errors=2 agent_retry_skips=2 agent_retries=2 service_scans=2 service_skips=4 service_stops=4 ubifs_remounts=2 missing_mount_refusals=2 readonly_refusals=2"
report() {
	printf '%s\n' \
		"[    0.000000] Booting Linux on physical CPU 0x0" \
		"LAB scrub: slot a runs, $1 FIT blocks moved in 12000 ms" \
		"[    9.512345] ubi0: background thread started" \
		"LAB scrub: slot b runs, $1 FIT blocks moved in 12001 ms" \
		"LAB scrub ok passes=2 fit_blocks_moved=$2 $scrub_fields" \
		"LAB clock ok $clock_fields" \
		"LAB physical power cuts: 0" \
		"LAB PASSED" \
		"reboot: Power down"
}
status_is() {
	want=$1
	name=$2
	shift 2
	got=0
	sh "$check" "$@" > "$dir/out" 2>&1 < /dev/null || got=$?
	if [ "$got" -ne "$want" ]; then
		echo "$name: expected status $want, got $got" >&2
		exit 1
	fi
	if [ "$want" -eq 0 ] && [ -s "$dir/out" ]; then
		echo "$name: accepted with output" >&2
		exit 1
	fi
}
verdict() {
	if [ -n "$flag" ]; then
		status_is "$1" "$profile: $2" "$flag" "$3"
	else
		status_is "$1" "$profile: $2" "$3"
	fi
}
refused() {
	verdict 1 "$1" "$dir/case"
}
edit() {
	sed "$1" "$dir/good" > "$dir/case"
	refused "$2"
}

counts_for() {
	profile=$1
	flag=$2
	blocks=$3
	other=$4
	total=$((blocks * 2))
	report "$blocks" "$total" > "$dir/good"
	verdict 0 "accepted" "$dir/good"

	for count in $((blocks - 1)) $((blocks + 1)) $((blocks - 2)) 0 "" "0$blocks" "+$blocks" "$blocks.0" x "$other" $((blocks * 10)) "$total"; do
		edit "s/^\(LAB scrub: slot a runs, \)[0-9]* FIT/\1$count FIT/" "slot a count '$count'"
		edit "s/^\(LAB scrub: slot b runs, \)[0-9]* FIT/\1$count FIT/" "slot b count '$count'"
	done
	for count in $((total - 1)) $((total + 1)) $((total - 2)) 0 "" "0$total" "+$total" "$total.0" x "$blocks" $((other * 2)) $((total * 10)) $((blocks * 3)); do
		edit "s/ fit_blocks_moved=[0-9]* / fit_blocks_moved=$count /" "total count '$count'"
	done
	report "$other" "$total" > "$dir/case"
	refused "other slot counts with this total"
	report "$blocks" $((other * 2)) > "$dir/case"
	refused "this slot counts with the other total"
	report "$other" $((other * 2)) > "$dir/case"
	refused "the other profile"

	for pattern in '^LAB scrub: slot a' '^LAB scrub: slot b' '^LAB scrub ok' '^LAB clock ok' '^LAB physical power cuts' '^LAB PASSED' '^reboot: Power down'; do
		grep -v -e "$pattern" "$dir/good" > "$dir/case"
		refused "without $pattern"
		{ cat "$dir/good"; grep -e "$pattern" "$dir/good"; } > "$dir/case"
		refused "repeated $pattern"
		if [ "$pattern" != '^LAB scrub: slot a' ]; then
			{ grep -e "$pattern" "$dir/good"; grep -v -e "$pattern" "$dir/good"; } > "$dir/case"
			refused "moved first $pattern"
		fi
		if [ "$pattern" != '^reboot: Power down' ]; then
			{ grep -v -e "$pattern" "$dir/good"; grep -e "$pattern" "$dir/good"; } > "$dir/case"
			refused "moved last $pattern"
		fi
	done

	edit 's/^LAB scrub: slot a/LAB scrub: slot c/' "unknown slot"
	edit 's/slot b runs/slot a runs/' "slot a twice"
	edit 's/ in [0-9]* ms$/ in x ms/' "malformed duration"
	edit 's/^\(LAB scrub: slot a runs, [0-9]* FIT blocks moved\) in [0-9]* ms$/\1 in 5 s/' "other duration unit"
	edit 's/ passes=2 / passes=1 /' "scrub passes"
	edit 's/ flips=20 / flips=19 /' "scrub flips"
	edit 's/ uncorrectable=2 / /' "scrub field removed"
	edit 's/ equal_fit_errors=2$//' "scrub last field removed"
	edit 's/ equal_fit_errors=2$/ equal_fit_errors=1/' "scrub last field changed"
	edit 's/ equal_fit_errors=2$/ equal_fit_errors=2 extra=0/' "scrub field added"
	edit 's/ slots=2 / slots=3 /' "clock slots"
	edit 's/ stale=1 / /' "clock field removed"
	edit 's/ readonly_refusals=2$/ readonly_refusals=3/' "clock last field changed"
	edit 's/ readonly_refusals=2$/ readonly_refusals=2 extra=0/' "clock field added"
	edit 's/^LAB PASSED$/LAB PASSED extra/' "passed with a suffix"
	edit 's/^LAB PASSED$/LAB PASSEDX/' "passed prefix only"
	edit 's/^reboot: Power down$/reboot: Power do/' "truncated shutdown"
	edit 's/^reboot: Power down$/reboot: Restarting system/' "restart instead of power down"

	for cuts in 1 12 200 00 -0 +0 0.0 x "" " 0"; do
		edit "s/^LAB physical power cuts: 0\$/LAB physical power cuts: $cuts/" "power cuts '$cuts'"
	done
	edit 's/^LAB physical power cuts: 0$/LAB physical power cuts: 0 extra/' "power cuts with a suffix"
	edit 's/^LAB physical power cuts: 0$/LAB physical power cuts 0/' "power cuts without a colon"
	edit 's/^LAB physical power cuts: 0$/LAB physical power cut: 0/' "singular power cut"
	awk '/^LAB physical power cuts/ { print; print "LAB physical power cuts: 0"; next } { print }' "$dir/good" > "$dir/case"
	refused "power cuts twice"
	awk '/^LAB physical power cuts/ { print; print "LAB physical power cuts: 1"; next } { print }' "$dir/good" > "$dir/case"
	refused "power cuts twice with a nonzero second"
	awk '/^LAB clock ok /{ c = $0; next } /^LAB physical power cuts/{ p = $0; next } /^LAB PASSED$/{ print p; print c; print; next } { print }' "$dir/good" > "$dir/case"
	refused "power cuts before the clock summary"
	awk '/^LAB clock ok /{ c = $0; next } /^LAB physical power cuts/{ p = $0; next } /^LAB PASSED$/{ print c; print; print p; next } { print }' "$dir/good" > "$dir/case"
	refused "power cuts after the verdict"
	awk '/^LAB scrub ok /{ print "LAB physical power cuts: 0" } /^LAB physical power cuts/{ next } { print }' "$dir/good" > "$dir/case"
	refused "power cuts before the scrub summary"

	for suffix in " in 5 ms" " seconds=5" " in 5 ms seconds=5"; do
		edit "s/^LAB PASSED\$/LAB PASSED$suffix/" "passed with suffix '$suffix'"
		edit "s/^reboot: Power down\$/reboot: Power down$suffix/" "power down with suffix '$suffix'"
	done
	edit 's/^\(LAB scrub ok .*\)$/\1 in 5 ms/' "scrub summary with a duration"
	edit 's/^\(LAB clock ok .*\)$/\1 in 5 ms/' "clock summary with a duration"
	edit 's/^\(LAB scrub: slot a runs.*\)$/\1 seconds=5/' "slot a line with seconds"
	edit 's/^\(LAB scrub: slot b runs.*\)$/\1 seconds=5/' "slot b line with seconds"
	edit 's/^\(LAB scrub ok .*\)$/\1 seconds=x/' "scrub summary with malformed seconds"
	edit 's/^\(LAB clock ok .*\)$/\1 seconds=x/' "clock summary with malformed seconds"
	edit 's/^\(LAB scrub ok .*\)$/\1 seconds=5 seconds=5/' "scrub summary with seconds twice"
	edit 's/^\(LAB clock ok .*\)$/\1 seconds=5 seconds=5/' "clock summary with seconds twice"
	edit 's/^\(LAB scrub ok .*\)$/\1 seconds=5 in 5 ms/' "scrub summary with seconds then a duration"
	sed -e 's/^\(LAB scrub ok .*\)$/\1 seconds=5/' "$dir/good" > "$dir/case"
	verdict 0 "scrub summary with seconds" "$dir/case"
	sed -e 's/^\(LAB clock ok .*\)$/\1 seconds=5/' "$dir/good" > "$dir/case"
	verdict 0 "clock summary with seconds" "$dir/case"
	sed -e 's/^\(LAB scrub ok .*\)$/\1 seconds=5/' -e 's/^\(LAB clock ok .*\)$/\1 seconds=6/' "$dir/good" > "$dir/case"
	verdict 0 "both summaries with seconds" "$dir/case"

	while IFS= read -r failure; do
		{ cat "$dir/good"; printf '%s\n' "$failure"; } > "$dir/case"
		refused "after the report: $failure"
		{ printf '%s\n' "$failure"; cat "$dir/good"; } > "$dir/case"
		refused "before the report: $failure"
		grep -v -e '^LAB PASSED$' "$dir/good" > "$dir/case"
		printf '%s\n' "$failure" >> "$dir/case"
		refused "instead of the verdict: $failure"
	done <<'FAILURES'
LAB FAILED: scrub: slot a did not move every block
Kernel panic - not syncing: VFS: Unable to mount root fs on unknown-block(0,0)
thread 'main' panicked at src/lib.rs:1:1:
BUG: unable to handle kernel NULL pointer dereference at 0000000000000008
[   10.123456] BUG: scheduling while atomic: swapper/0/1/0x00000002
Oops: 0000 [#1] SMP
[   10.123456] Internal error: Oops: 0000000096000005 [#1] SMP
WARNING: CPU: 0 PID: 1 at fs/ubifs/io.c:100 ubifs_wbuf_write_nolock+0x10/0x20
[   10.123456] WARNING: CPU: 0 PID: 1 at kernel/workqueue.c:1 worker_thread+0x0/0x10
FAILURES

	: > "$dir/case"
	refused "empty log"
	head -c 1024 /dev/zero > "$dir/case"
	refused "binary log"
	printf '%s\n' "[    0.000000] Booting Linux on physical CPU 0x0" "reboot: Power down" > "$dir/case"
	refused "log without a report"
	lines=$(($(wc -l < "$dir/good")))
	n=0
	while [ "$n" -lt "$lines" ]; do
		head -n "$n" "$dir/good" > "$dir/case"
		refused "log cut after $n lines"
		n=$((n + 1))
	done
	status_is 2 "$profile: missing log" ${flag:+"$flag"} "$dir/absent"
	status_is 2 "$profile: directory as log" ${flag:+"$flag"} "$dir"
	status_is 2 "$profile: empty log name" ${flag:+"$flag"} ""
}

counts_for default "" 88 90
counts_for ul9 --ul9-ring 90 88

report 88 176 > "$dir/default"
report 90 180 > "$dir/ul9"
status_is 0 "default log, default profile" "$dir/default"
status_is 0 "ul9 log, ul9 profile" --ul9-ring "$dir/ul9"
status_is 1 "ul9 log, default profile" "$dir/ul9"
status_is 1 "default log, ul9 profile" --ul9-ring "$dir/default"

status_is 2 "no arguments"
status_is 2 "flag only" --ul9-ring
status_is 2 "flag after the log" "$dir/ul9" --ul9-ring
status_is 2 "log twice" "$dir/default" "$dir/default"
status_is 2 "flag twice" --ul9-ring --ul9-ring "$dir/ul9"
status_is 2 "flag and two logs" --ul9-ring "$dir/ul9" "$dir/ul9"
status_is 2 "abbreviated flag" --ul9 "$dir/ul9"
status_is 2 "flag with a value" --ul9-ring=1 "$dir/ul9"
status_is 2 "flag with an empty value" --ul9-ring= "$dir/ul9"
status_is 2 "single dash flag" -ul9-ring "$dir/ul9"
status_is 2 "upper case flag" --UL9-RING "$dir/ul9"
status_is 2 "end of options" -- "$dir/default"
status_is 2 "count as the first argument" 90 "$dir/ul9"
status_is 2 "count as an option" --blocks=90 "$dir/ul9"
status_is 2 "count option with a value" --blocks 90 "$dir/ul9"
status_is 2 "count after the flag" --ul9-ring 90 "$dir/ul9"
status_is 2 "block option" --fit-blocks=45 "$dir/ul9"
status_is 2 "empty first argument" "" "$dir/default"
status_is 2 "empty log after the flag" --ul9-ring ""
status_is 2 "flag as the log" --ul9-ring --ul9-ring
status_is 2 "unknown option before the log" -x "$dir/default"

cp "$dir/default" "$dir/-dashed"
(
	cd "$dir"
	status_is 2 "log named like an option" -dashed
	status_is 0 "relative log" ./-dashed
)

echo "check-weekly.sh: all cases behave"
