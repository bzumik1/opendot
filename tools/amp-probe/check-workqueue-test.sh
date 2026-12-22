#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
checker=$here/check-workqueue.sh
panel=$1
log=$2
case "$panel" in lp5036|is31fl3246) ;; *) exit 2 ;; esac
case "$panel" in lp5036) other=is31fl3246 ;; *) other=lp5036 ;; esac
dir=$(mktemp -d "$(dirname "$log")/controls.XXXXXX")
trap 'rm -rf "$dir"' EXIT
case_log=$dir/case
lines=$dir/lines
cases=0
failed=0

run() {
	want=$1
	name=$2
	file=$3
	as=${4:-$panel}
	cases=$((cases + 1))
	if [ "$file" != "$log" ] && cmp -s "$file" "$log"; then
		printf 'check-workqueue-test: %s: mutation changed nothing\n' "$name" >&2
		failed=$((failed + 1))
		return
	fi
	status=0
	sh "$checker" "$as" "$file" >/dev/null 2>&1 || status=$?
	if [ "$status" != "$want" ]; then
		printf 'check-workqueue-test: %s: expected status %s, got %s\n' "$name" "$want" "$status" >&2
		failed=$((failed + 1))
	fi
}

accept() { run 0 "$@"; }
reject() { run 1 "$@"; }
refuse() { run 2 "$@"; }

drop() { L=$1 awk '$0 != ENVIRON["L"]' "$log"; }
twice() { L=$1 awk '{ print } $0 == ENVIRON["L"] { print }' "$log"; }
replace() { L=$1 R=$2 awk '$0 == ENVIRON["L"] { print ENVIRON["R"]; next } { print }' "$log"; }
after() { L=$1 R=$2 awk '{ print } $0 == ENVIRON["L"] { print ENVIRON["R"] }' "$log"; }
before() { L=$1 R=$2 awk '$0 == ENVIRON["L"] { print ENVIRON["R"] } { print }' "$log"; }
move_after() { L=$1 T=$2 awk '$0 == ENVIRON["L"] { next } { print } $0 == ENVIRON["T"] { print ENVIRON["L"] }' "$log"; }
move_before() { L=$1 T=$2 awk '$0 == ENVIRON["L"] { next } $0 == ENVIRON["T"] { print ENVIRON["L"] } { print }' "$log"; }
swap() { A=$1 B=$2 awk '{ line[NR] = $0 } $0 == ENVIRON["A"] { a = NR } $0 == ENVIRON["B"] { b = NR } END { line[a] = ENVIRON["B"]; line[b] = ENVIRON["A"]; for (i = 1; i <= NR; i++) print line[i] }' "$log"; }
move_pair_after() { S=$1 R=$2 T=$3 awk '$0 == ENVIRON["S"] || $0 == ENVIRON["R"] { next } { print } $0 == ENVIRON["T"] { print ENVIRON["S"]; print ENVIRON["R"] }' "$log"; }
move_supervisor_after() { T=$1 awk 'NR == FNR { if ($0 ~ /^bench-supervise: /) block = block $0 "\n"; next } /^bench-supervise: / { next } { print } $0 == ENVIRON["T"] { printf "%s", block }' "$log" "$log"; }
move_supervisor_before() { T=$1 awk 'NR == FNR { if ($0 ~ /^bench-supervise: /) block = block $0 "\n"; next } /^bench-supervise: / { next } $0 == ENVIRON["T"] { printf "%s", block } { print }' "$log" "$log"; }

skew() {
	printf '%s\n' "$1" | awk '
	{
		head = ""
		rest = $0
		while (match(rest, /[0-9]+/)) {
			prefix = head substr(rest, 1, RSTART - 1)
			number = substr(rest, RSTART, RLENGTH)
			suffix = substr(rest, RSTART + RLENGTH)
			head = head substr(rest, 1, RSTART + RLENGTH - 1)
			rest = suffix
		}
		if (number == "")
			print $0 " 1"
		else
			print prefix (number + 1) suffix
	}'
}

grep -E '^(AMP|LED|INPUT|LIGHT|THERMAL)-|^ amp-lab: ' "$log" >"$lines"
reboot='reboot: Power down'
amp_pass=$(grep '^AMP-PASS ' "$log")
led_pass=$(grep '^LED-PASS ' "$log")
thermal_pass=$(grep '^THERMAL-PASS ' "$log")
input_pass=$(grep '^INPUT-PASS ' "$log")
drift_error=$(grep '^ amp-lab: speaker monitor failed, reset requested: -5, ' "$log")
io_error=$(grep '^ amp-lab: speaker monitor failed, reset requested: -121, ' "$log")
reset_info=$(grep '^ amp-lab: amplifier does not answer after reset$' "$log")
no_effect=$(grep '^ amp-lab: reset line has no effect, amplifier disabled over I2C$' "$log")
last_ring=$(grep '^LED-RING ' "$log" | sed -n '$p')
sysfs=$(grep '^LED-SYSFS ' "$log")
ring=$(grep '^INPUT-RING ' "$log")
input_time=$(grep '^INPUT-TIME ' "$log")
start1=$(grep '^bench-supervise: child [0-9]* of supervisor ' "$log" | sed -n 1p)
start4=$(grep '^bench-supervise: child [0-9]* of supervisor ' "$log" | sed -n 4p)
pid1=$(printf '%s\n' "$start1" | awk '{ print $3 }')
reap1=$(grep '^bench-supervise: .* reaped: ' "$log" | sed -n 1p)
reap2=$(grep '^bench-supervise: .* reaped: ' "$log" | sed -n 2p)
reap_last=$(grep '^bench-supervise: .* reaped: ' "$log" | sed -n '$p')
noise='random: unrelated kernel notice'

accept base "$log"

sed -e "/^LED-SYSFS /s/chip=$panel/chip=$other/" -e "/^INPUT-RING /s/chip=$panel/chip=$other/" "$log" >"$case_log"
accept other-panel-log "$case_log" "$other"
reject wrong-panel-argument "$case_log"
refuse unknown-panel-argument "$log" bogus

awk -v n="$noise" 'BEGIN { print n } { print; print n }' "$log" >"$case_log"
accept noise-everywhere "$case_log"
before "$reboot" 'input: unrelated device notice' >"$case_log"
accept noise-before-shutdown "$case_log"
after "$reboot" 'led_ring: unrelated notice after shutdown' >"$case_log"
accept noise-after-shutdown "$case_log"
after "$amp_pass" 'thermal thermal_zone0: unrelated notice' >"$case_log"
accept noise-lowercase-names "$case_log"
after "$reap1" 'opendot-peripherals: mute-ring: unexpected input sequence' >"$case_log"
accept noise-between-supervisor-pairs "$case_log"
swap 'LED-MODULES count=12 writes=96 refused=4' 'LED-BUS width=4 complete' >"$case_log"
accept swap-inside-group "$case_log"

n=0
while IFS= read -r line; do
	n=$((n + 1))
	tag="$n:${line%% *}"
	drop "$line" >"$case_log"
	reject "missing $tag" "$case_log"
	twice "$line" >"$case_log"
	reject "duplicate $tag" "$case_log"
	after "$line" "$(skew "$line")" >"$case_log"
	reject "contradiction-added $tag" "$case_log"
	replace "$line" "$(skew "$line")" >"$case_log"
	reject "contradiction-replaced $tag" "$case_log"
	replace "$line" "$line " >"$case_log"
	reject "trailing-space $tag" "$case_log"
	replace "$line" "x$line" >"$case_log"
	reject "prefixed $tag" "$case_log"
	replace "$line" "${line%?}" >"$case_log"
	reject "truncated $tag" "$case_log"
	replace "$line" "$(printf '%s' "$line" | tr '[:lower:]' '[:upper:]')" >"$case_log"
	reject "uppercased $tag" "$case_log"
	move_after "$line" "$reboot" >"$case_log"
	reject "after-shutdown $tag" "$case_log"
done <"$lines"

after "$amp_pass" 'AMP-PASS regcache=1 drift=1 io=1 stop=0 stale=1 detach=1' >"$case_log"
reject amp-pass-stop-contradiction "$case_log"
after "$drift_error" ' amp-lab: speaker monitor failed, reset requested: -110, raw -1 -1 -1 -1, state -1 -1 -1 -1' >"$case_log"
reject extra-monitor-error "$case_log"
replace "$drift_error" ' amp-lab: speaker monitor failed, reset requested: -110, raw 17 34 51 68, state 85 102 119 136' >"$case_log"
reject wrong-monitor-error "$case_log"
replace "$drift_error" 'amp-lab: speaker monitor failed, reset requested: -5, raw 17 34 51 68, state 85 102 119 136' >"$case_log"
reject monitor-error-without-prefix-space "$case_log"
after "$drift_error" 'max98396 amp-lab: speaker monitor failed, reset requested: -110, raw -1 -1 -1 -1, state -1 -1 -1 -1' >"$case_log"
reject monitor-error-other-prefix "$case_log"
replace "$drift_error" ' amp-lab: speaker monitor failed, reset requested: -5, raw 17 34 51 69, state 85 102 119 136' >"$case_log"
reject monitor-error-wrong-raw "$case_log"
replace "$drift_error" ' amp-lab: speaker monitor failed, reset requested: -5, raw 17 34 51 68, state 85 102 119 137' >"$case_log"
reject monitor-error-wrong-state "$case_log"
replace "$drift_error" ' amp-lab: speaker monitor failed, reset requested: -5, raw 17 34 51 68, state -1 -1 -1 -1' >"$case_log"
reject monitor-error-state-unread "$case_log"
replace "$drift_error" ' amp-lab: speaker monitor failed, reset requested: -5, raw 17 34 51 68' >"$case_log"
reject monitor-error-without-state "$case_log"
replace "$drift_error" ' amp-lab: speaker monitor failed, reset requested: -5' >"$case_log"
reject monitor-error-without-raw "$case_log"
replace "$io_error" ' amp-lab: speaker monitor failed, reset requested: -121, raw 17 -1 -1 -1, state -1 -1 -1 -1' >"$case_log"
reject monitor-error-io-partial-raw "$case_log"
replace "$reset_info" ' amp-lab: reset line has no effect, amplifier disabled over I2C' >"$case_log"
reject latch-info-replaced-by-no-effect "$case_log"
replace "$reset_info" ' amp-lab: amplifier state after reset unknown: -6' >"$case_log"
reject latch-info-replaced-by-unknown "$case_log"
replace "$no_effect" ' amp-lab: amplifier does not answer after reset' >"$case_log"
reject latch-no-effect-replaced-by-info "$case_log"
replace "$no_effect" ' amp-lab: amplifier state after reset unknown: 0' >"$case_log"
reject latch-no-effect-replaced-by-unknown "$case_log"
replace "$reset_info" 'amp-lab: amplifier does not answer after reset' >"$case_log"
reject latch-info-without-prefix-space "$case_log"
move_after "$reset_info" "$drift_error" >"$case_log"
reject latch-info-after-monitor-error "$case_log"
move_after "$no_effect" "$io_error" >"$case_log"
reject latch-no-effect-after-monitor-error "$case_log"
swap "$drift_error" "$io_error" >"$case_log"
reject monitor-errors-swapped "$case_log"
after "$drift_error" ' amp-lab: unrelated device message' >"$case_log"
reject extra-amp-lab-message "$case_log"
before "$reboot" "$(skew "$last_ring")" >"$case_log"
reject ring-recovered-before-shutdown "$case_log"
before "$reboot" "$(printf '%s\n' "$last_ring" | sed 's/recovered=12/recovered=11/')" >"$case_log"
reject ring-recovered-11-before-shutdown "$case_log"
replace "$sysfs" "$(printf '%s\n' "$sysfs" | sed "s/chip=$panel/chip=$other/")" >"$case_log"
reject sysfs-other-panel "$case_log"
replace "$ring" "$(printf '%s\n' "$ring" | sed "s/chip=$panel/chip=$other/")" >"$case_log"
reject input-ring-other-panel "$case_log"
after "$sysfs" "$(printf '%s\n' "$sysfs" | sed "s/chip=$panel/chip=$other/")" >"$case_log"
reject sysfs-both-panels "$case_log"

drop "$reboot" >"$case_log"
reject missing-shutdown "$case_log"
twice "$reboot" >"$case_log"
reject duplicate-shutdown "$case_log"
replace "$reboot" 'reboot: Restarting system' >"$case_log"
reject restart-instead-of-shutdown "$case_log"
move_before "$reboot" "$led_pass" >"$case_log"
reject shutdown-before-final-check "$case_log"
move_before "$reboot" "$thermal_pass" >"$case_log"
reject shutdown-before-thermal "$case_log"
move_before "$led_pass" "$thermal_pass" >"$case_log"
reject final-check-before-thermal "$case_log"
move_before "$amp_pass" "$reset_info" >"$case_log"
reject pass-before-monitor-errors "$case_log"
move_before "$amp_pass" "$io_error" >"$case_log"
reject pass-before-io-error "$case_log"
move_after "$input_pass" "$last_ring" >"$case_log"
reject input-after-ring "$case_log"

for message in 'Kernel panic - not syncing: lab' 'BUG: lab' 'WARNING: lab' 'No cache used' 'AMP-FAIL at line 1' 'LED-FAIL case 1'; do
	before "$reboot" "$message" >"$case_log"
	reject "failure-pattern ${message%% *}" "$case_log"
done

after "$start1" 'bench-supervise: lifetime over, TERM to child 1' >"$case_log"
reject supervisor-extra-message "$case_log"
after "$reap_last" 'bench-supervise: lifetime over, TERM to child 1' >"$case_log"
reject supervisor-extra-message-last "$case_log"
drop "$start1" >"$case_log"
reject supervisor-missing-start "$case_log"
drop "$reap_last" >"$case_log"
reject supervisor-missing-reap "$case_log"
twice "$reap2" >"$case_log"
reject supervisor-duplicate-reap "$case_log"
twice "$start1" >"$case_log"
reject supervisor-duplicate-start "$case_log"
replace "$start1" "$(printf '%s\n' "$start1" | sed 's/lifetime 75 s/lifetime 300 s/')" >"$case_log"
reject supervisor-lifetime "$case_log"
replace "$start1" "$(printf '%s\n' "$start1" | sed 's/KILL after 5 s/KILL after 9 s/')" >"$case_log"
reject supervisor-kill-grace "$case_log"
replace "$reap1" "$(printf '%s\n' "$reap1" | sed 's/status: 1/status: 0/')" >"$case_log"
reject supervisor-first-status "$case_log"
replace "$reap2" "$(printf '%s\n' "$reap2" | sed 's/status: 0/status: 1/')" >"$case_log"
reject supervisor-later-status "$case_log"
replace "$reap2" "$(printf '%s\n' "$reap2" | sed 's/child [0-9]*/child 1/')" >"$case_log"
reject supervisor-reap-pid "$case_log"
replace "$start1" "x$start1" >"$case_log"
reject supervisor-prefixed "$case_log"
after "$reap_last" 'bench-supervise: child 90 of supervisor 89, lifetime 75 s, then TERM, KILL after 5 s' >"$case_log"
reject supervisor-unreaped-extra-start "$case_log"
after "$reap_last" 'bench-supervise: child 90 of supervisor 89, lifetime 75 s, then TERM, KILL after 5 s
bench-supervise: child 90 reaped: exit status: 0' >"$case_log"
reject supervisor-fifth-pair "$case_log"
move_after "$start1" "$reboot" >"$case_log"
reject supervisor-after-shutdown "$case_log"

move_supervisor_after "$led_pass" >"$case_log"
reject supervisor-block-after-final-check "$case_log"
move_supervisor_before "$amp_pass" >"$case_log"
reject supervisor-block-before-first-pass "$case_log"
move_supervisor_before "$input_time" >"$case_log"
reject supervisor-block-before-input-time "$case_log"
move_supervisor_after "$ring" >"$case_log"
reject supervisor-block-after-input-ring "$case_log"
move_before "$start1" "$input_time" >"$case_log"
reject supervisor-first-start-before-input-time "$case_log"
move_pair_after "$start4" "$reap_last" "$ring" >"$case_log"
reject supervisor-last-pair-after-input-ring "$case_log"
move_after "$reap_last" "$ring" >"$case_log"
reject supervisor-last-reap-after-input-ring "$case_log"
sed "s/^bench-supervise: child $pid1 /bench-supervise: child 0 /" "$log" >"$case_log"
reject supervisor-child-pid-zero "$case_log"
replace "$start1" "$(printf '%s\n' "$start1" | sed 's/of supervisor [0-9]*/of supervisor 0/')" >"$case_log"
reject supervisor-parent-pid-zero "$case_log"

printf 'check-workqueue-test: panel=%s cases=%s failed=%s\n' "$panel" "$cases" "$failed"
test "$failed" = 0
