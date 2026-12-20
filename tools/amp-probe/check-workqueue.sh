#!/bin/sh
set -eu
panel=$1
log=$2
case "$panel" in lp5036|is31fl3246) ;; *) exit 2 ;; esac
cat "$log"
if grep -E 'Kernel panic|BUG:|WARNING:|No cache used|AMP-FAIL|LED-FAIL' "$log"; then exit 1; fi
test "$(grep -c 'amp-lab: speaker monitor failed, reset requested: -5$' "$log")" = 1
test "$(grep -c 'amp-lab: speaker monitor failed, reset requested: -121$' "$log")" = 1
test "$(grep -cx 'AMP-PASS regcache=1 drift=1 io=1 stop=1 stale=1 detach=1' "$log")" = 1
grep -qx 'reboot: Power down' "$log"
test "$(grep -cx 'LED-PASS max=255,31' "$log")" = 1
test "$(grep -cx 'LED-SYNC errors=4 retries=4 refused=5' "$log")" = 1
test "$(grep -cx 'LED-CALIB colors=3 levels=256 scales=256 limits=3' "$log")" = 1
test "$(grep -cx 'LED-BLANK attempts=16 failed=8' "$log")" = 1
test "$(grep -Fxc "LED-SYSFS chip=$panel exclusive=1 ceiling=20 retry=1 foreign=1 reopened=1" "$log")" = 1
test "$(grep -cx 'LED-MODULES count=12 writes=96 refused=4' "$log")" = 1
for width in 3 4; do
	test "$(grep -cx "LED-BUS width=$width complete" "$log")" = 1
done
for chip in lp5036 is31fl3246; do
	test "$(grep -cx "LED-RING chip=$chip modules=12 errors=36 recovered=12 foreign=1" "$log")" = 1
done
test "$(grep -cx 'INPUT-PASS clients=3 overflow=2 removed=3' "$log")" = 1
test "$(grep -cx 'INPUT-OWNER assist=1 window=1 stale=refused missing_switch=refused hidden=refused recovered=2' "$log")" = 1
test "$(grep -cx 'INPUT-TIME queued=3 assist=1 opened=1 authorized=1 lost=1 replay=0' "$log")" = 1
test "$(grep -cx 'INPUT-LOSS mute_press=2 released=2 next_read_clear=1' "$log")" = 1
test "$(grep -cx 'INPUT-MUTE key=1 held=refused revoked=1 missing_edge=blocked' "$log")" = 1
test "$(grep -cx 'INPUT-HIDDEN revoked=1 held=blocked released=blocked' "$log")" = 1
test "$(grep -cx 'INPUT-VOICE streaming=2 lost=1 recovered=1 removed=1' "$log")" = 1
test "$(grep -cx 'INPUT-EDGES short=1 lost=1 unverified=1' "$log")" = 1
test "$(grep -cx 'LIGHT-PASS settings=16 channels=2 recovered=18' "$log")" = 1
test "$(grep -cx 'LIGHT-REGISTERS gains=6 times=6 pairs=36' "$log")" = 1
test "$(grep -cx 'THERMAL-PASS invalid=728 recovered=728 hot=2' "$log")" = 1
test "$(grep -c '^INPUT-RING ' "$log")" = 1
test "$(grep -Fxc "INPUT-RING chip=$panel taps=6 repeats=9 unchanged=1 changed=2 restored=1 unrestored=1 probe_writes=0 refused=1" "$log")" = 1
awk '
/^bench-supervise:/ {
	if (!child) {
		if ($0 !~ /^bench-supervise: child [0-9]+ of supervisor [0-9]+, lifetime 75 s, then TERM, KILL after 5 s$/) exit 1
		child = $3
	} else {
		status = done == 0 ? 1 : 0
		if ($0 != "bench-supervise: child " child " reaped: exit status: " status) exit 1
		done++
		child = 0
	}
}
END { if (child || done != 4) exit 1 }
' "$log"
