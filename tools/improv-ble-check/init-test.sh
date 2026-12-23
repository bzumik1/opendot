#!/bin/sh
set -eu
init=/repo/buildroot/package/opendot-improv-ble/S43opendot-improv-ble
t=/t
mkdir -p "$t/bin" "$t/chosen"
cp /stub "$t/bin/opendot-improv-ble"
chmod 0755 "$t/bin/opendot-improv-ble"
sed -e "s|^exe=.*|exe=$t/bin/opendot-improv-ble|" \
	-e "s|^dir=.*|dir=$t/run|" \
	-e "s|^chosen=.*|chosen=$t/chosen|" \
	-e "s|^state=.*|state=$t/data-state|" \
	-e "s|^data_init=.*|data_init=$t/S42opendot-data|" "$init" > "$t/S43"
test "$(grep -c "^exe=$t/bin/opendot-improv-ble\$\|^dir=$t/run\$\|^chosen=$t/chosen\$\|^state=$t/data-state\$\|^data_init=$t/S42opendot-data\$" "$t/S43")" = 5
export STUB_DIR=$t/run STUB_LOG=$t/calls
total=0
failed=0

prop() {
	printf '%b' "$2" > "$t/chosen/opendot,$1"
}

good() {
	rm -f "$t/chosen"/*
	prop boot-reason 'normal\000'
	prop trial '\000\000\000\000'
	prop slot 'a\000'
	rm -f "$t/S42opendot-data" "$t/data-state"
}

run() {
	busybox ash "$t/S43" "$@"
}

reset() {
	run stop > /dev/null 2>&1 || true
	rm -rf "${t:?}/run"
	: > "$t/calls"
	good
}

not_holding_lock() {
	for f in "/proc/$1"/fd/*; do
		[ "$(readlink "$f")" != "$t/run/lock" ] || return 1
	done
}

gone() {
	! alive "$1"
}

alive() {
	[ -d "/proc/$1" ] && [ "$(readlink "/proc/$1/exe" 2> /dev/null)" != "" ]
}

rc_of() {
	rc=0
	"$@" > /dev/null 2>&1 || rc=$?
}

verdict() {
	total=$((total + 1))
	if [ "$2" = ok ]; then
		echo "ok $total $1"
	else
		failed=$((failed + 1))
		echo "FAIL $total $1: $3"
	fi
}

expect_rc() {
	name=$1
	want=$2
	shift 2
	rc_of "$@"
	if [ "$rc" = "$want" ]; then verdict "$name" ok; else verdict "$name" bad "rc $rc want $want"; fi
}

expect_true() {
	name=$1
	shift
	if "$@"; then verdict "$name" ok; else verdict "$name" bad "condition false"; fi
}

no_calls() {
	[ ! -s "$t/calls" ]
}

calls_are() {
	[ "$(cat "$t/calls")" = "$1" ]
}

count_managed() {
	[ "$(grep -c '^--managed$' "$t/calls")" = "$1" ]
}

pidfile() {
	cat "$t/run/pid"
}

no_start_case() {
	label=$1
	reset
	"$2"
	expect_rc "$label start returns 0" 0 run start
	expect_true "$label runs nothing" no_calls
	expect_rc "$label status is not ready" 1 run status
	expect_true "$label leaves no pid file" test ! -e "$t/run/pid"
}

reason_recovery() { prop boot-reason 'recovery\000'; }
reason_empty() { prop boot-reason '\000'; }
reason_missing() { rm "$t/chosen/opendot,boot-reason"; }
trial_one() { prop trial '\000\000\000\0001'; }
trial_high() { prop trial '\0200\000\000\000'; }
trial_short() { prop trial '\000\000\000'; }
trial_missing() { rm "$t/chosen/opendot,trial"; }
slot_missing() { rm "$t/chosen/opendot,slot"; }
slot_c() { prop slot 'c\000'; }
slot_nonul() { prop slot 'a'; }
data_state() {
	: > "$t/S42opendot-data"
	printf '%b' "$1" > "$t/data-state"
}
data_pending() { : > "$t/S42opendot-data"; }
data_unavailable() { data_state 'unavailable: ubi0 is read-only\n'; }
data_read_only() { data_state 'read-only: stopped\n'; }
data_did_not_stop() { data_state 'persistent: did not stop\n'; }

no_start_case "boot reason recovery" reason_recovery
no_start_case "boot reason empty" reason_empty
no_start_case "boot reason missing" reason_missing
no_start_case "trial one" trial_one
no_start_case "trial high bit" trial_high
no_start_case "trial short" trial_short
no_start_case "trial missing" trial_missing
no_start_case "slot missing" slot_missing
no_start_case "slot c" slot_c
no_start_case "slot without terminator" slot_nonul
no_start_case "userdata still being mounted" data_pending
no_start_case "userdata unavailable" data_unavailable
no_start_case "userdata read-only" data_read_only
no_start_case "userdata that did not stop" data_did_not_stop

reset
data_state 'persistent\n'
expect_rc "persistent userdata start returns 0" 0 run start
expect_rc "persistent userdata status" 0 run status

reset
export STUB_STORE_FAIL=1
expect_rc "failing store check start returns 0" 0 run start
unset STUB_STORE_FAIL
expect_true "failing store check only checked" calls_are "--check-store"
expect_rc "failing store check status not ready" 1 run status
expect_true "failing store check leaves no pid file" test ! -e "$t/run/pid"

reset
expect_rc "start returns 0" 0 run start
expect_rc "status after start" 0 run status
first=$(pidfile)
expect_true "start ran check then managed" calls_are "--check-store
--managed"
expect_true "ready file names the pid" test "$(cat "$t/run/ready")" = "$first"
expect_true "child cmdline is exe --managed" test "$(tr '\000' ' ' < "/proc/$first/cmdline")" = "$t/bin/opendot-improv-ble --managed "
expect_true "child does not hold the lock" not_holding_lock "$first"
expect_rc "duplicate start returns 0" 0 run start
expect_true "duplicate start did not launch" count_managed 1
expect_true "duplicate start keeps the pid" test "$(pidfile)" = "$first"
expect_rc "restart returns 0" 0 run restart
second=$(pidfile)
expect_true "restart gives a new pid" test "$second" != "$first"
expect_true "old process is gone" gone "$first"
expect_true "restart launched again" count_managed 2
expect_rc "status after restart" 0 run status
expect_rc "stop returns 0" 0 run stop
expect_rc "status after stop" 1 run status
expect_true "stop removes pid and ready" test ! -e "$t/run/pid" -a ! -e "$t/run/ready"
expect_true "stopped process is gone" gone "$second"
expect_rc "stop when stopped returns 0" 0 run stop
expect_rc "status when stopped" 1 run status
expect_rc "start after stop" 0 run start
expect_rc "status after second start" 0 run status
expect_rc "unknown command" 2 run frobnicate
expect_rc "no command" 2 run

reset
sleep 300 &
foreign=$!
mkdir -p "$t/run"
echo "$foreign" > "$t/run/pid"
expect_rc "foreign pid status" 1 run status
expect_rc "foreign pid stop returns 0" 0 run stop
expect_true "foreign process survives stop" kill -0 "$foreign"
echo "$foreign" > "$t/run/pid"
echo "$foreign" > "$t/run/ready"
expect_rc "foreign pid with ready file status" 1 run status
expect_rc "foreign pid start returns 0" 0 run start
expect_rc "foreign pid start becomes ready" 0 run status
expect_true "foreign pid replaced" test "$(pidfile)" != "$foreign"
expect_true "foreign process survives start" kill -0 "$foreign"
expect_rc "stop after foreign pid" 0 run stop
kill "$foreign"
wait "$foreign" 2> /dev/null || true

reset
mkdir -p "$t/run"
"$t/bin/opendot-improv-ble" --idle &
idle=$!
echo "$idle" > "$t/run/pid"
echo "$idle" > "$t/run/ready"
expect_rc "same exe other arguments status" 1 run status
: > "$t/run/stop"
wait "$idle" || true

reset
mkdir -p "$t/run"
echo "12abc" > "$t/run/pid"
expect_rc "garbage pid status" 1 run status
echo "" > "$t/run/pid"
expect_rc "empty pid status" 1 run status
echo "../self" > "$t/run/pid"
expect_rc "path pid status" 1 run status
expect_rc "garbage pid start" 0 run start
expect_rc "garbage pid replaced" 0 run status

reset
export STUB_EARLY_EXIT=1
before=$(date +%s)
expect_rc "early death start fails" 1 run start
after=$(date +%s)
unset STUB_EARLY_EXIT
echo "early death took $((after - before)) s"
expect_rc "early death status" 1 run status
expect_true "early death leaves no pid file" test ! -e "$t/run/pid"

reset
export STUB_NOT_READY=1
expect_rc "service that never gets ready fails the start" 1 run start
unset STUB_NOT_READY
expect_true "service that never gets ready was launched" count_managed 1
expect_true "service that never gets ready leaves no pid file" test ! -e "$t/run/pid"
expect_rc "start after a service that never got ready" 0 run start

reset
export STUB_IGNORE_STOP=1
expect_rc "stubborn service starts" 0 run start
unset STUB_IGNORE_STOP
stubborn=$(pidfile)
expect_rc "stop reports a stubborn service" 1 run stop
expect_true "stubborn service keeps running" alive "$stubborn"
expect_true "stubborn service keeps the pid file" test "$(pidfile)" = "$stubborn"
expect_rc "stubborn service is not ready" 1 run status
expect_rc "restart does not add a second service" 1 run restart
expect_true "stubborn service stays the only one" count_managed 1
kill "$stubborn"
sleep 1
expect_rc "stop after the stubborn service ended" 0 run stop
expect_rc "start after the stubborn service ended" 0 run start

reset
mkdir -p "$t/run"
flock "$t/run/lock" sleep 3 &
holder=$!
sleep 1
expect_rc "held lock refuses start" 1 run start
expect_true "held lock runs nothing" no_calls
wait "$holder" || true

reset
run stop > /dev/null 2>&1 || true
echo "cases $total failed $failed"
[ "$failed" = 0 ]
