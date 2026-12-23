#!/bin/sh
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
tool=$root/tools/ota-cut-signal.sh
work=$(mktemp -d)
pid=
cleanup() {
	[ -z "$pid" ] || kill "$pid" 2> /dev/null || true
	rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' INT HUP TERM
checks=0

fail() {
	echo "FAIL: $*" >&2
	exit 1
}

ok() {
	checks=$((checks + 1))
	echo "ok $checks - $1"
}

record() {
	printf 'ODBR\001\000\100\000%b\000\000%b%b\003\000' "$1" "$2" "$3"
	head -c 4080 /dev/zero
}

put() {
	record "$2" "$3" "$4" > "$work/block"
	dd if="$work/block" of="$work/dev/ubi0_7" bs=4096 seek=$(($1 * 63)) conv=notrunc 2> /dev/null
}

both() {
	put 0 "$@"
	put 1 "$@"
}

fresh() {
	rm -rf "${work:?}/sys" "${work:?}/dev"
	mkdir -p "$work/sys/ubi0_3" "$work/sys/ubi0_7" "$work/dev"
	echo misc > "$work/sys/ubi0_3/name"
	echo cache > "$work/sys/ubi0_7/name"
	echo 258048 > "$work/sys/ubi0_7/usable_eb_size"
	head -c 516096 /dev/zero > "$work/dev/ubi0_7"
}

begin() {
	: > "$work/out"
	CUT_SYS=$work/sys CUT_DEV=$work/dev CUT_PAUSE=0.05 CUT_LIMIT=${1:-400} \
		sh -s < "$tool" > "$work/out" 2>&1 &
	pid=$!
}

seen() {
	tries=0
	until grep -q "^$1" "$work/out"; do
		tries=$((tries + 1))
		[ "$tries" -lt 200 ] || fail "no line '$1': $(cat "$work/out")"
		sleep 0.05
	done
}

ends() {
	status=0
	wait "$pid" || status=$?
	pid=
	[ "$status" = "$1" ] || fail "exit status $status instead of $1: $(cat "$work/out")"
}

for slot in a b; do
	fresh
	if [ "$slot" = b ]; then
		active='\000' cleared='\005' target=b
	else
		active='\001' cleared='\006' target=a
	fi
	both '\377\000' "$active" '\007'
	begin
	seen "WAIT: record 255, slot $target "
	put 0 '\000\001' "$active" "$cleared"
	sleep 0.4
	if grep -q CUT "$work/out"; then fail "a signal after one copy"; fi
	put 1 '\000\001' "$active" "$cleared"
	seen "CUT NOW: record 256, slot $target "
	both '\001\001' "$active" '\007'
	seen 'TOO LATE: record 257'
	ends 3
	[ "$(grep -c CUT "$work/out")" = 1 ] || fail "more than one signal"
	ok "slot $target: signal after both copies, and none after the end"
done

fresh
both '\007\000' '\000' '\007'
begin
seen WAIT
both '\011\000' '\000' '\007'
seen 'TOO LATE'
ends 3
if grep -q CUT "$work/out"; then fail "a signal for a finished update"; fi
ok "an update that was missed gives no signal"

fresh
both '\007\000' '\000' '\005'
begin
ends 1
grep -q 'already marked not bootable' "$work/out" || fail "wrong reason"
ok "refuses a slot that is already marked"

fresh
put 0 '\007\000' '\000' '\007'
put 1 '\010\000' '\000' '\007'
begin
ends 1
ok "refuses two different copies"

fresh
begin
ends 1
ok "refuses an empty record"

fresh
echo other > "$work/sys/ubi0_7/name"
begin
ends 1
grep -q 'no volume' "$work/out" || fail "wrong reason"
ok "refuses without a cache volume"

fresh
both '\007\000' '\000' '\007'
begin
seen WAIT
both '\010\000' '\001' '\007'
ends 1
if grep -q CUT "$work/out"; then fail "a signal after a slot switch"; fi
ok "stops when the active slot changes"

fresh
both '\007\000' '\000' '\007'
begin 3
ends 4
ok "ends without a signal at the limit"

echo "$checks checks passed"
