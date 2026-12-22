#!/bin/sh
set -eu
panel=$1
log=$2
case "$panel" in lp5036|is31fl3246) ;; *) exit 2 ;; esac
cat "$log"
if grep -E 'Kernel panic|BUG:|WARNING:|No cache used|AMP-FAIL|LED-FAIL' "$log"; then exit 1; fi
awk -v panel="$panel" '
function want(rank, line) { order[line] = rank }
function reject(reason) {
	printf "check-workqueue: line %d: %s\n", NR, reason > "/dev/stderr"
	bad = 1
	exit 1
}
BEGIN {
	time_line = "INPUT-TIME queued=3 assist=1 opened=1 authorized=1 lost=1 replay=0"
	ring_line = "INPUT-RING chip=" panel " taps=6 repeats=9 unchanged=1 changed=2 restored=1 unrestored=1 probe_writes=0 refused=1"
	want(0, " amp-lab: amplifier does not answer after reset")
	want(0.1, " amp-lab: speaker monitor failed, reset requested: -5, raw 17 34 51 68, state 85 102 119 136")
	want(0.2, " amp-lab: reset line has no effect, amplifier disabled over I2C")
	want(0.3, " amp-lab: speaker monitor failed, reset requested: -121, raw -1 -1 -1 -1, state -1 -1 -1 -1")
	want(1, "AMP-PASS regcache=1 drift=1 io=1 stop=1 stale=1 detach=1")
	want(2, "LED-CALIB colors=3 levels=256 scales=256 limits=3")
	want(2, "LED-MODULES count=12 writes=96 refused=4")
	want(2, "LED-BUS width=3 complete")
	want(2, "LED-BUS width=4 complete")
	want(2, "LED-BLANK attempts=16 failed=8")
	want(2, "LED-SYNC errors=4 retries=4 refused=5")
	want(3, "INPUT-OWNER assist=1 window=1 stale=refused missing_switch=refused hidden=refused recovered=2")
	want(3, time_line)
	want(3, ring_line)
	want(3, "INPUT-EDGES short=1 lost=1 unverified=1")
	want(3, "INPUT-LOSS mute_press=2 released=2 next_read_clear=1")
	want(3, "INPUT-MUTE key=1 held=refused revoked=1 missing_edge=blocked")
	want(3, "INPUT-HIDDEN revoked=1 held=blocked released=blocked")
	want(3, "INPUT-VOICE streaming=2 lost=1 recovered=1 removed=1")
	want(3, "INPUT-PASS clients=3 overflow=2 removed=3")
	want(4, "LED-RING chip=lp5036 modules=12 errors=36 recovered=12 foreign=1")
	want(4, "LED-RING chip=is31fl3246 modules=12 errors=36 recovered=12 foreign=1")
	want(4, "LED-SYSFS chip=" panel " exclusive=1 ceiling=20 retry=1 foreign=1 reopened=1")
	want(5, "LIGHT-REGISTERS gains=6 times=6 pairs=36")
	want(5, "LIGHT-PASS settings=16 channels=2 recovered=18")
	want(6, "THERMAL-PASS invalid=728 recovered=728 hot=2")
	want(7, "LED-PASS max=255,31")
	want(8, "reboot: Power down")
}
/(AMP|LED|INPUT|LIGHT|THERMAL)-|amp-lab|speaker monitor|reboot:/ {
	if (!($0 in order)) reject("unexpected line: " $0)
	if (seen[$0]++) reject("repeated line: " $0)
	if (order[$0] < latest) reject("line out of order: " $0)
	latest = order[$0]
	if ($0 == ring_line && (child != "" || reaped != 4)) reject("supervisor pairs incomplete before INPUT-RING")
}
/bench-supervise/ {
	if ($0 !~ /^bench-supervise: /) reject("malformed supervisor line")
	if (seen["reboot: Power down"]) reject("supervisor line after shutdown")
	if (!(time_line in seen)) reject("supervisor line before INPUT-TIME")
	if (ring_line in seen) reject("supervisor line after INPUT-RING")
	if (child == "") {
		if ($0 !~ /^bench-supervise: child [1-9][0-9]* of supervisor [1-9][0-9]*, lifetime 75 s, then TERM, KILL after 5 s$/) reject("unexpected supervisor start")
		child = $3
	} else {
		status = reaped == 0 ? 1 : 0
		if ($0 != "bench-supervise: child " child " reaped: exit status: " status) reject("unexpected supervisor reap")
		reaped++
		child = ""
	}
}
END {
	if (bad) exit 1
	for (line in order) {
		if (seen[line] != 1) {
			printf "check-workqueue: missing line: %s\n", line > "/dev/stderr"
			exit 1
		}
	}
	if (child != "" || reaped != 4) {
		print "check-workqueue: supervisor pairs incomplete" > "/dev/stderr"
		exit 1
	}
}
' "$log"
