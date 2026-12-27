#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OVERLAY=$ROOT/buildroot/board/cannoli/rootfs-overlay
INIT=$OVERLAY/etc/init.d/S60opendot-agent
SUPERVISE=$OVERLAY/usr/sbin/opendot-agent-supervise
SHELL_UNDER_TEST=${1:-sh}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-init-test.XXXXXX")
failures=0
checks=0

cleanup() {
	for file in "$WORK"/pids "$WORK"/run/*.pid "$WORK"/*.other; do
		[ ! -f "$file" ] || xargs kill -9 < "$file" 2> /dev/null
	done
	rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

check() {
	checks=$((checks + 1))
	if eval "$1"; then
		echo "ok   $2"
	else
		echo "FAIL $2"
		failures=$((failures + 1))
	fi
}

sed -e 's#^SUPERVISE=.*#SUPERVISE=/bin/false#' -e '/^running()/,/^}/d' "$INIT" > "$WORK/stuck"
sed -i '2a running() { return 0; }' "$WORK/stuck"
for action in stop restart reload; do
	OPENDOT_LOCKFILE="$WORK/stuck.lock" "$SHELL_UNDER_TEST" "$WORK/stuck" "$action" > "$WORK/out" 2>&1
	status=$?
	check '[ "$status" -eq 1 ]' "$action reports a supervisor that does not stop ($status)"
	check '! grep -q -e OK -e already "$WORK/out"' "$action says nothing of success after the failed stop"
done

mkdir "$WORK/run" "$WORK/bin"
cat > "$WORK/agent" <<'AGENT'
#!/bin/sh
echo $$ >> "$FAKE_DIR/pids"
trap 'echo term >> "$FAKE_DIR/terms"; [ -e "$FAKE_DIR/stubborn" ] || exit 0' TERM
while :; do
	sleep 0.1
done
AGENT
printf '#!/bin/sh\nexec cat >> "%s/log"\n' "$WORK" > "$WORK/bin/logger"
chmod 755 "$WORK/agent" "$WORK/bin/logger"
: > "$WORK/address-set"
: > "$WORK/log"
export FAKE_DIR="$WORK" OPENDOT_AGENT="$WORK/agent" OPENDOT_API_KEY="$WORK/api.key" OPENDOT_ADDRESS_SET="$WORK/address-set"
export OPENDOT_PIDFILE="$WORK/run/agent.pid" OPENDOT_CHILDFILE="$WORK/run/agent.child" OPENDOT_LOCKFILE="$WORK/run/agent.lock"
export OPENDOT_SUPERVISE="$SUPERVISE"
PATH=$WORK/bin:$PATH

service() {
	"$SHELL_UNDER_TEST" "$INIT" "$@" > "$WORK/out" 2>&1
}

wait_for() {
	tries=0
	until eval "$1"; do
		tries=$((tries + 1))
		[ "$tries" -lt "$2" ] || return 1
		sleep 0.1
	done
}

living() {
	count=0
	for pid in $(sort -u "$WORK/pids" 2> /dev/null); do
		! grep -Fq "$WORK/agent" "/proc/$pid/cmdline" 2> /dev/null || count=$((count + 1))
	done
	echo "$count"
}

supervisors() {
	count=0
	for process in /proc/[0-9]*; do
		[ "$(tr '\0' '\n' < "$process/cmdline" 2> /dev/null | tail -n 1)" = "$SUPERVISE" ] || continue
		count=$((count + 1))
	done 2> /dev/null
	echo "$count"
}

fresh() {
	service stop
	rm -f "$WORK/pids" "$WORK/terms" "$WORK/stubborn"
}

check 'service start && service start && grep -q "already running" "$WORK/out"' "a second start finds the service running"
check 'wait_for "[ \"\$(living)\" = 1 ]" 30' "one agent runs"
check 'service restart && wait_for "[ \"\$(wc -l < \"$WORK/pids\")\" -eq 2 ] && [ \"\$(living)\" = 1 ]" 30' "restart replaces the agent"
check 'service reload && wait_for "[ \"\$(wc -l < \"$WORK/pids\")\" -eq 3 ] && [ \"\$(living)\" = 1 ]" 30' "reload replaces the agent"
check 'service stop && [ "$(living)" = 0 ] && service stop' "stop ends it, and a second stop succeeds"
check '[ -z "$(ls "$WORK/run" | grep -v lock)" ]' "no PID file is left"

fresh
failed=0
jobs=
for job in 1 2 3 4 5 6 7 8; do
	"$SHELL_UNDER_TEST" "$INIT" start > "$WORK/start.$job" 2>&1 &
	jobs="$jobs $!"
done
for job in $jobs; do
	wait "$job" || failed=$((failed + 1))
done
sleep 1
check '[ "$failed" -eq 0 ] && [ "$(cat "$WORK"/start.* | grep -c "OK")" -eq 1 ]' "of 8 starts at once one starts it and 7 find it running"
check '[ "$(sort -u "$WORK/pids" | wc -l)" -eq 1 ] && [ "$(living)" = 1 ] && [ "$(supervisors)" = 1 ]' "8 starts at once run one supervisor and one agent"

failed=0
jobs=
for job in 1 2 3 4; do
	"$SHELL_UNDER_TEST" "$INIT" restart > /dev/null 2>&1 &
	jobs="$jobs $!"
done
for job in $jobs; do
	wait "$job" || failed=$((failed + 1))
done
sleep 1
check '[ "$failed" -eq 0 ] && [ "$(living)" = 1 ]' "4 restarts at once all succeed and leave one agent"
check 'service stop && [ "$(living)" = 0 ]' "one stop then ends everything"

fresh
service start
wait_for '[ "$(living)" = 1 ]' 30
check '! "$SUPERVISE" > "$WORK/out" 2>&1 && grep -q "already running" "$WORK/out" && [ "$(living)" = 1 ]' "a second supervisor started by hand refuses"
check '! "$SUPERVISE" strat 2> /dev/null && [ "$(living)" = 1 ]' "the supervisor refuses an unknown argument"

fresh
: > "$WORK/stubborn"
service start
wait_for '[ "$(living)" = 1 ]' 30
before=$(cat "$WORK/run/agent.pid")
for action in stop restart reload; do
	began=$(cut -d. -f1 /proc/uptime)
	service "$action"
	status=$?
	took=$(($(cut -d. -f1 /proc/uptime) - began))
	check '[ "$status" -eq 1 ] && grep -q FAIL "$WORK/out" && ! grep -q -e OK -e Starting "$WORK/out"' "$action fails when the agent ignores TERM, after $took s"
	check '[ "$took" -ge 4 ] && [ "$took" -le 12 ]' "$action gives up in bounded time"
done
service start
status=$?
check '[ "$status" -eq 1 ] && grep -q "still stopping" "$WORK/out"' "start does not call a service that is stopping running"
check '[ "$(cat "$WORK/run/agent.pid")" = "$before" ] && [ "$(supervisors)" = 1 ] && [ "$(living)" = 1 ]' "the failed stops start no second agent"
rm -f "$WORK/stubborn"
check 'service restart && wait_for "[ \"\$(living)\" = 1 ]" 30 && [ "$(cat "$WORK/run/agent.pid")" != "$before" ]' "once the agent can end, restart replaces it"

fresh
sleep 300 &
other=$!
echo "$other" > "$WORK/sleep.other"
for stale in "$other" 999999999 "not a number" "-1" "" 0; do
	echo "$stale" > "$WORK/run/agent.pid"
	echo "$stale" > "$WORK/run/agent.child"
	check 'service stop && kill -0 "$other"' "stop with the stale PID '$stale' succeeds and signals no other process"
	echo "$stale" > "$WORK/run/agent.pid"
	echo "$stale" > "$WORK/run/agent.child"
	check 'service start && wait_for "[ \"\$(living)\" = 1 ]" 30 && kill -0 "$other" && [ "$(cat "$WORK/run/agent.pid")" != "$stale" ]' "start over the stale PID '$stale' works"
	fresh
done

service start
wait_for '[ "$(living)" = 1 ]' 30
echo "$other" > "$WORK/run/agent.child"
check 'service stop && kill -0 "$other" && [ "$(living)" = 0 ]' "a stale child file beside a live supervisor signals no other process"
kill "$other" 2> /dev/null
wait "$other" 2> /dev/null

for action in stop start restart; do
	fresh
	service start
	wait_for '[ "$(living)" = 1 ]' 30
	old=$(tail -n 1 "$WORK/pids")
	kill -9 "$(cat "$WORK/run/agent.pid")"
	sleep 0.3
	check '[ "$(living)" = 1 ]' "a killed supervisor leaves its agent ($action)"
	check 'service "$action" && wait_for "! grep -Fq \"$WORK/agent\" /proc/$old/cmdline 2> /dev/null" 60' "$action ends the agent of a killed supervisor"
	[ "$action" = stop ] || check 'wait_for "[ \"\$(living)\" = 1 ]" 30 && [ "$(tail -n 1 "$WORK/pids")" != "$old" ]' "$action then runs a new agent"
done

fresh
: > "$WORK/stubborn"
service start
wait_for '[ "$(living)" = 1 ]' 30
kill -9 "$(cat "$WORK/run/agent.pid")"
sleep 0.3
service start
status=$?
check '[ "$status" -eq 1 ] && [ "$(living)" = 1 ]' "start fails while the agent of a killed supervisor does not end"
rm -f "$WORK/stubborn"

fresh
OPENDOT_SUPERVISE=$WORK/missing service start
status=$?
check '[ "$status" -eq 1 ] && grep -q FAIL "$WORK/out"' "start fails when the supervisor cannot run"

mkdir "$WORK/sleepbin"
printf '#!/bin/sh\necho "$*" >> "$FAKE_DIR/sleeps"\n' > "$WORK/sleepbin/sleep"
printf '#!/bin/sh\necho "$*" >> "$FAKE_DIR/supervise.calls"\n' > "$WORK/supervise-log"
chmod 755 "$WORK/sleepbin/sleep" "$WORK/supervise-log"
: > "$WORK/sleeps"
: > "$WORK/supervise.calls"
exec 8> "$WORK/contended.lock"
check 'flock -n 8' "the harness holds the lock"
OPENDOT_SUPERVISE=$WORK/supervise-log OPENDOT_LOCKFILE=$WORK/contended.lock PATH=$WORK/sleepbin:$PATH timeout -k 2 20 "$SHELL_UNDER_TEST" "$INIT" stop > "$WORK/out" 2>&1
status=$?
exec 8>&-
check '[ "$status" -lt 124 ]' "stop on a held lock ends in bounded time"
check '[ "$status" -eq 1 ] && [ "$(cat "$WORK/out")" = "opendot-agent: another start or stop holds $WORK/contended.lock" ]' "stop on a held lock fails with the lock diagnostic ($status)"
check '[ "$(wc -l < "$WORK/sleeps")" -eq 299 ] && [ "$(sort -u "$WORK/sleeps")" = 0.1 ]' "stop on a held lock waits 299 times 0.1 s"
check '[ ! -s "$WORK/supervise.calls" ]' "stop on a held lock does not call the supervisor"
OPENDOT_SUPERVISE=$WORK/supervise-log OPENDOT_LOCKFILE=$WORK/contended.lock "$SHELL_UNDER_TEST" "$INIT" stop > "$WORK/out" 2>&1
status=$?
check '[ "$status" -eq 0 ] && [ "$(cat "$WORK/out")" = "Stopping opendot-agent: OK" ]' "stop succeeds once the lock is released"
check '[ "$(cat "$WORK/supervise.calls")" = stop ]' "the released stop calls the supervisor once"

cat > "$WORK/satellite" <<'AGENT'
#!/bin/sh
echo $$ >> "$FAKE_DIR/pids"
echo "$*" >> "$FAKE_DIR/satellite.calls"
trap 'echo term >> "$FAKE_DIR/terms"; exit 0' TERM
while :; do
	sleep 0.1
done
AGENT
chmod 755 "$WORK/satellite"
unset OPENDOT_AGENT
export OPENDOT_AGENT_SATELLITE="$WORK/satellite" OPENDOT_NAME_FILE="$WORK/name"
living_satellite() {
	count=0
	for pid in $(sort -u "$WORK/pids" 2> /dev/null); do
		! grep -Fq "$WORK/satellite" "/proc/$pid/cmdline" 2> /dev/null || count=$((count + 1))
	done
	echo "$count"
}

fresh
rm -f "$WORK/satellite.calls" "$WORK/api.key"
check 'service start && wait_for "[ \"\$(living_satellite)\" = 1 ]" 30 && [ "$(supervisors)" = 1 ]' "satellite: start runs the satellite binary under one supervisor"
check '[ "$(head -n 1 "$WORK/satellite.calls")" = "serve --interface wlan0 --listen 127.0.0.1:6053 --name-file $WORK/name" ]' "satellite: without a key it gets loopback and the name file"
check 'service restart && wait_for "[ \"\$(wc -l < \"$WORK/pids\")\" -eq 2 ] && [ \"\$(living_satellite)\" = 1 ]" 30' "satellite: restart replaces the satellite agent"
check 'service stop && [ "$(living_satellite)" = 0 ] && [ "$(supervisors)" = 0 ] && [ -z "$(ls "$WORK/run" | grep -v lock)" ]' "satellite: stop ends it and leaves no PID file"
fresh
rm -f "$WORK/satellite.calls"
printf 'synthetic\n' > "$WORK/api.key"
service start
wait_for '[ "$(living_satellite)" = 1 ]' 30
check 'grep -q -e "--voice ul9" "$WORK/satellite.calls" && grep -q -e "--name-file $WORK/name" "$WORK/satellite.calls"' "satellite: with a key it gets the voice and the name file"
old=$(tail -n 1 "$WORK/pids")
kill -9 "$(cat "$WORK/run/agent.pid")"
sleep 0.3
check '[ "$(living_satellite)" = 1 ]' "satellite: a killed supervisor leaves its satellite agent"
check 'service stop && wait_for "! grep -Fq \"$WORK/satellite\" /proc/$old/cmdline 2> /dev/null" 60' "satellite: stop ends the satellite agent of a killed supervisor"
check 'service start && wait_for "[ \"\$(living_satellite)\" = 1 ]" 30 && service restart && wait_for "[ \"\$(living_satellite)\" = 1 ] && [ \"\$(tail -n 1 \"$WORK/pids\")\" != \"$old\" ]" 30' "satellite: start and restart work again afterwards"
printf '%s\n' --timers auto --local-stop auto > "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
mkdir -m 700 "$WORK/data"
export OPENDOT_SATELLITE_ARGS="$WORK/satellite.args" OPENDOT_DATA_STATE="$WORK/data-state" OPENDOT_DATA_DIR="$WORK/data" OPENDOT_STOP_MODEL="$WORK/stop.tflite"
resolved() {
	wait_for "tail -n 1 \"$WORK/satellite.calls\" 2> /dev/null | grep -q -- \"$1\"" 30
}
service stop
rm -f "$WORK/satellite.calls"
check 'service start && resolved " --timers memory\$"' "auto: the start before the data is ready uses memory and no stop model"
echo persistent > "$WORK/data-state"
printf 'synthetic\n' > "$WORK/stop.tflite"
check 'service restart && resolved " --timers $WORK/data/timers.json --local-stop $WORK/stop.tflite\$"' "auto: a restart resolves the options again"
echo "read-only: test" > "$WORK/data-state"
check 'kill "$(tail -n 1 "$WORK/pids")" && resolved " --timers memory --local-stop $WORK/stop.tflite\$"' "auto: every start of the agent resolves them again"
service stop
unset OPENDOT_SATELLITE_ARGS OPENDOT_DATA_STATE OPENDOT_DATA_DIR OPENDOT_STOP_MODEL
rm -f "$WORK/api.key"

fresh
check '[ "$(living)" = 0 ] && [ "$(supervisors)" = 0 ]' "no agent and no supervisor is left"

echo "$checks checks, $failures failed"
[ "$failures" -eq 0 ]
