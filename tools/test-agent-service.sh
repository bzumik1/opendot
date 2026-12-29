#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SUPERVISE=$ROOT/buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-agent-supervise
KEYTOOL=$ROOT/tools/opendot-api-key.sh
NAMETOOL=$ROOT/tools/opendot-device-name.sh
SHELL_UNDER_TEST=${1:-sh}
MAC=02:00:00:00:00:01
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-service-test.XXXXXX")
failures=0
checks=0
supervisor=

cleanup() {
	[ -z "$supervisor" ] || kill "$supervisor" 2> /dev/null
	rm -rf "$WORK"
}
trap cleanup EXIT

check() {
	checks=$((checks + 1))
	if eval "$1"; then
		echo "ok   $2"
	else
		echo "FAIL $2"
		failures=$((failures + 1))
	fi
}

wait_for() {
	tries=0
	until eval "$1"; do
		tries=$((tries + 1))
		[ "$tries" -lt "$2" ] || return 1
		sleep 0.1
	done
}

cat > "$WORK/agent" <<'AGENT'
#!/bin/sh
echo "$*" >> "$FAKE_DIR/calls"
echo $$ >> "$FAKE_DIR/pids"
echo "fake agent pid $$" >&2
echo $$ > "$FAKE_DIR/agent.pid"
if [ -e "$FAKE_DIR/crash" ]; then
	exit 7
fi
trap 'echo terminated >> "$FAKE_DIR/calls"; exit 0' TERM
while :; do
	sleep 1
done
AGENT
chmod 755 "$WORK/agent"

start_supervisor() {
	FAKE_DIR=$WORK OPENDOT_AGENT=$WORK/agent OPENDOT_API_KEY=$WORK/api.key \
		OPENDOT_ADDRESS_SET=$WORK/address-set OPENDOT_PIDFILE=$WORK/supervise.pid OPENDOT_CHILDFILE=$WORK/supervise.child \
		"$SHELL_UNDER_TEST" "$SUPERVISE" > "$WORK/log" 2>&1 &
	supervisor=$!
}

stop_supervisor() {
	kill "$supervisor" 2> /dev/null
	wait "$supervisor" 2> /dev/null
	supervisor=
}

calls() {
	cat "$WORK/calls" 2> /dev/null
}

: > "$WORK/crash"
rm -f "$WORK/crash"
start_supervisor
sleep 1.5
check '[ ! -e "$WORK/calls" ]' "no agent before S41wifi has settled the address"
check 'grep -q "waiting for S41wifi" "$WORK/log"' "the wait is logged"
check '[ "$(cat "$WORK/supervise.pid")" = "$supervisor" ]' "the supervisor writes its PID file"
: > "$WORK/address-set"
check 'wait_for "[ -s \"$WORK/calls\" ]" 30' "the agent starts once the address is settled"
check '[ "$(calls)" = "serve --interface wlan0 --listen 127.0.0.1:6053 --name-file /etc/opendot/name" ]' "without a key: plaintext on loopback, no mDNS, the default name file"
check '! calls | grep -q -e 0.0.0.0 -e --mdns' "without a key nothing listens beyond loopback"
agent_pid=$(cat "$WORK/agent.pid")
stop_supervisor
check 'wait_for "grep -q terminated \"$WORK/calls\"" 30' "stopping the supervisor stops the agent"
check '! kill -0 "$agent_pid" 2> /dev/null' "no agent left behind"
check '[ ! -e "$WORK/supervise.pid" ]' "the PID file is removed"

export OPENDOT_NAME_FILE=$WORK/name
rm -f "$WORK/calls"
printf 'not a key\n' > "$WORK/api.key"
start_supervisor
check 'wait_for "[ -s \"$WORK/calls\" ]" 30' "the agent starts at once when the address is settled"
check '[ "$(calls)" = "serve --interface wlan0 --listen 0.0.0.0:6053 --encryption-key-file $WORK/api.key --mdns wlan0 --name-file $WORK/name" ]' "with a key file: encrypted, on the network, with mDNS and the name file"
stop_supervisor

rm -f "$WORK/calls" "$WORK/api.key"
ln -s "$WORK/nowhere" "$WORK/api.key"
start_supervisor
check 'wait_for "[ -s \"$WORK/calls\" ]" 30' "the agent starts with a dangling key link"
check 'calls | grep -q -- "--encryption-key-file"' "a dangling key link is passed to the agent, which refuses it, never plaintext on the network"
stop_supervisor
rm -f "$WORK/api.key"

rm -f "$WORK/calls"
: > "$WORK/crash"
start_supervisor
check 'wait_for "[ \$(calls | wc -l) -ge 3 ]" 60' "a crashing agent is started again"
check 'grep -Eq "status 7 after [01] s; starting again in 1 s" "$WORK/log"' "the first restart waits 1 s"
check 'grep -q "starting again in 2 s" "$WORK/log"' "the next one waits 2 s"
rm -f "$WORK/crash"
printf 'synthetic\n' > "$WORK/api.key"
check 'wait_for "calls | tail -1 | grep -q -- --encryption-key-file" 80' "a key that appears is used at the next start"
stop_supervisor

stop_within() {
	FAKE_DIR=$WORK OPENDOT_PIDFILE=$WORK/supervise.pid OPENDOT_CHILDFILE=$WORK/supervise.child \
		"$SHELL_UNDER_TEST" "$SUPERVISE" stop
	tries=0
	while kill -0 "$supervisor" 2> /dev/null; do
		tries=$((tries + 1))
		if [ "$tries" -ge 50 ]; then
			kill -9 "$supervisor" 2> /dev/null
			return 1
		fi
		sleep 0.1
	done
	wait "$supervisor" 2> /dev/null
	supervisor=
}

rm -f "$WORK/pids" "$WORK/api.key"
hung=0
exec 3>&2 2> /dev/null
for mode in running crash; do
	if [ "$mode" = crash ]; then : > "$WORK/crash"; else rm -f "$WORK/crash"; fi
	for delay in 0 0 0.001 0.002 0.005 0.01 0.02 0.03 0.05 0.1 0.2 0.4 1.2; do
		start_supervisor
		wait_for "[ -s \"$WORK/supervise.pid\" ]" 50
		sleep "$delay"
		stop_within || hung=$((hung + 1))
	done
done
exec 2>&3 3>&-
rm -f "$WORK/crash"
sleep 0.5
orphans=0
started=0
for pid in $(cat "$WORK/pids" 2> /dev/null); do
	started=$((started + 1))
	if kill -0 "$pid" 2> /dev/null; then
		orphans=$((orphans + 1))
		kill "$pid" 2> /dev/null
	fi
done
check '[ "$hung" -eq 0 ]' "26 stops as S60opendot-agent does them, at every point of the start and the backoff, end the supervisor within 5 s"
check '[ "$started" -gt 0 ] && [ "$orphans" -eq 0 ]' "no agent outlives its supervisor ($started started, $orphans left)"
check '[ ! -e "$WORK/supervise.pid" ] && [ ! -e "$WORK/supervise.child" ]' "the PID files are gone after every stop"

cat > "$WORK/satellite" <<'AGENT'
#!/bin/sh
echo "$*" >> "$FAKE_DIR/calls"
echo "$0" >> "$FAKE_DIR/progs"
printf '%s\n' "$@" > "$FAKE_DIR/argv"
echo $$ >> "$FAKE_DIR/pids"
for arg in "$@"; do
	[ "$arg" != --bad ] || exit 2
	[ "$arg" != --bad-clean ] || exit 0
done
trap 'echo terminated >> "$FAKE_DIR/calls"; exit 0' TERM
while :; do
	sleep 1
done
AGENT
cat > "$WORK/listener" <<'AGENT'
#!/usr/bin/env python3
import os
import socket
import sys
import time

args = sys.argv[1:]
port = int(args[args.index("--listen") + 1].rsplit(":", 1)[1])
with open(sys.argv[0] + ".args", "w") as handle:
    handle.write("\n".join(args) + "\n")
with open(os.path.join(os.environ["FAKE_DIR"], "pids"), "a") as handle:
    handle.write("%d\n" % os.getpid())
server = socket.socket()
server.bind(("127.0.0.1", port))
server.listen(1)
while True:
    time.sleep(1)
AGENT
chmod 755 "$WORK/satellite" "$WORK/listener"
SAT_PORT=$((20000 + $$ % 20000))
SAT_DEFAULT_ARGS="--interface wlan0"
LEDS=$WORK/leds

env_satellite() {
	exec env -u OPENDOT_AGENT FAKE_DIR="$WORK" OPENDOT_AGENT_SATELLITE="${SAT_BIN:-$WORK/satellite}" OPENDOT_API_KEY="$WORK/api.key" \
		OPENDOT_ADDRESS_SET="$WORK/address-set" OPENDOT_PIDFILE="$WORK/supervise.pid" OPENDOT_CHILDFILE="$WORK/supervise.child" \
		OPENDOT_NAME_FILE="$WORK/name" OPENDOT_SATELLITE_ARGS="$WORK/satellite.args" OPENDOT_WAKE_MODEL="$WORK/model.tflite" \
		OPENDOT_PORT="$SAT_PORT" OPENDOT_LEDS="$LEDS" \
		OPENDOT_DATA_STATE="$WORK/data-state" OPENDOT_DATA_DIR="$WORK/data" OPENDOT_STOP_MODEL="$WORK/stop.tflite" "$@"
}

start_satellite() {
	rm -f "$WORK/calls" "$WORK/progs" "$WORK/argv" "$WORK/pids"
	env_satellite "$SHELL_UNDER_TEST" "$SUPERVISE" > "$WORK/log" 2>&1 &
	supervisor=$!
	wait_for "grep -q '^serve' \"$WORK/calls\" 2> /dev/null && [ -s \"$WORK/pids\" ]" 50
}

sat_run() {
	start_satellite
	expected=$1
	got=$(calls | grep -m 1 "^serve")
	stop_supervisor
	sleep 0.3
	[ "$got" = "$expected" ]
}

SAT_BASE="serve --interface wlan0"
SAT_KEYED="$SAT_BASE --listen 0.0.0.0:$SAT_PORT --encryption-key-file $WORK/api.key --mdns wlan0 --name-file $WORK/name --voice ul9"
rm -f "$WORK/api.key" "$WORK/name" "$WORK/satellite.args" "$WORK/model.tflite"
check 'sat_run "$SAT_BASE --listen 127.0.0.1:$SAT_PORT --name-file $WORK/name"' "satellite: without a key it runs plaintext on loopback with no voice"
check 'grep -qx "$WORK/satellite" "$WORK/progs"' "satellite: the satellite binary is the one that runs when it exists and OPENDOT_AGENT is unset"
printf 'synthetic\n' > "$WORK/api.key"
check 'sat_run "$SAT_KEYED"' "satellite: with a key and no model it runs with the button only"
check 'grep -q "no readable wake word model at $WORK/model.tflite; the button only" "$WORK/log"' "satellite: the missing model is logged"
mkdir "$WORK/model.tflite"
check 'sat_run "$SAT_KEYED"' "satellite: a model that is a directory counts as missing"
rmdir "$WORK/model.tflite"
printf 'model\n' > "$WORK/model.tflite"
check 'sat_run "$SAT_KEYED --wake-word $WORK/model.tflite"' "satellite: with a key and a model it passes the wake word"
chmod 000 "$WORK/model.tflite"
if [ -r "$WORK/model.tflite" ]; then
	echo "skip satellite: the model is still readable (running as root)"
else
	check 'sat_run "$SAT_KEYED"' "satellite: an unreadable model counts as missing"
fi
chmod 644 "$WORK/model.tflite"
mkdir "$WORK/wake-word"
env_wake_dir() {
	env_satellite env -u OPENDOT_WAKE_MODEL OPENDOT_WAKE_DIR="$WORK/wake-word" "$@"
}
wake_dir_run() {
	rm -f "$WORK/calls" "$WORK/pids"
	env_wake_dir "$SHELL_UNDER_TEST" "$SUPERVISE" > "$WORK/log" 2>&1 &
	supervisor=$!
	wait_for "grep -q '^serve' \"$WORK/calls\" 2> /dev/null && [ -s \"$WORK/pids\" ]" 50
	got=$(calls | grep -m 1 "^serve")
	stop_supervisor
	sleep 0.3
	[ "$got" = "$1" ]
}
check 'wake_dir_run "$SAT_KEYED"' "satellite: an empty model directory means the button only"
printf 'model\n' > "$WORK/wake-word/okay_nabu.tflite"
check 'wake_dir_run "$SAT_KEYED --wake-word $WORK/wake-word/okay_nabu.tflite"' "satellite: the stock model is used when it is the only one"
printf 'model\n' > "$WORK/wake-word/local.tflite"
check 'wake_dir_run "$SAT_KEYED --wake-word $WORK/wake-word/local.tflite"' "satellite: a locally trained model is preferred"
printf '#!/bin/sh\nexit 0\n' > "$WORK/notexec"
chmod 644 "$WORK/notexec"
SAT_BIN=$WORK/notexec
check 'start_satellite; got=$(cat "$WORK/progs" 2> /dev/null); stop_supervisor; [ -z "$got" ]' "satellite: a satellite binary that is not executable is not used"
SAT_BIN=

printf '%s\n' '--output' '' 'alsa' '   ' '--x $(touch '"$WORK"'/pwned) "q" `id`;*' > "$WORK/satellite.args"
printf '%s' '--last' >> "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
check 'sat_run "$SAT_KEYED --wake-word $WORK/model.tflite --output alsa --x \$(touch $WORK/pwned) \"q\" \`id\`;* --last"' "satellite: the options file is passed after the others"
start_satellite
check '[ "$(tail -n 2 "$WORK/argv" | head -n 1)" = "--x \$(touch $WORK/pwned) \"q\" \`id\`;*" ] && [ "$(tail -n 1 "$WORK/argv")" = --last ]' "satellite: spaces and shell syntax stay in one argument and the last line needs no newline"
check '! grep -qx "" "$WORK/argv" && ! grep -qx "   " "$WORK/argv" && [ ! -e "$WORK/pwned" ]' "satellite: blank lines are ignored and nothing is evaluated"
check 'grep -q "adding 4 options from $WORK/satellite.args" "$WORK/log"' "satellite: the number of added options is logged"
stop_supervisor

mv "$WORK/satellite.args" "$WORK/real.args"
ln -s "$WORK/real.args" "$WORK/satellite.args"
check 'sat_run "$SAT_KEYED --wake-word $WORK/model.tflite" && grep -q "ignoring $WORK/satellite.args: it is not a plain file" "$WORK/log"' "satellite: an options file that is a symlink is refused and logged"
rm -f "$WORK/satellite.args"
ln -s "$WORK/nowhere" "$WORK/satellite.args"
check 'sat_run "$SAT_KEYED --wake-word $WORK/model.tflite" && grep -q "not a plain file" "$WORK/log"' "satellite: a dangling options link is refused"
rm -f "$WORK/satellite.args"
for mode in 620 602 660 666 664 646; do
	printf '%s\n' --output alsa > "$WORK/satellite.args"
	chmod "$mode" "$WORK/satellite.args"
	check 'sat_run "$SAT_KEYED --wake-word $WORK/model.tflite" && grep -q "writable by group or others" "$WORK/log"' "satellite: an options file with mode $mode is refused and logged"
done
for mode in 600 640 644 400; do
	printf '%s\n' --output alsa > "$WORK/satellite.args"
	chmod "$mode" "$WORK/satellite.args"
	check 'sat_run "$SAT_KEYED --wake-word $WORK/model.tflite --output alsa"' "satellite: an options file with mode $mode is accepted"
done
rm -f "$WORK/satellite.args"
mkdir "$WORK/satellite.args"
check 'sat_run "$SAT_KEYED --wake-word $WORK/model.tflite" && grep -q "not a plain file" "$WORK/log"' "satellite: a directory in place of the options file is refused"
rmdir "$WORK/satellite.args"
{ head -c 4095 /dev/zero | tr '\0' a; echo; } > "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
check '[ "$(wc -c < "$WORK/satellite.args" | tr -d " ")" = 4096 ] && sat_run "$SAT_KEYED --wake-word $WORK/model.tflite $(head -c 4095 /dev/zero | tr "\0" a)"' "satellite: an options file of exactly 4096 bytes is accepted"
{ head -c 4096 /dev/zero | tr '\0' a; echo; } > "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
check '[ "$(wc -c < "$WORK/satellite.args" | tr -d " ")" = 4097 ] && sat_run "$SAT_KEYED --wake-word $WORK/model.tflite" && grep -q "larger than 4096 bytes" "$WORK/log"' "satellite: an options file of 4097 bytes is refused and logged"
: > "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
check 'sat_run "$SAT_KEYED --wake-word $WORK/model.tflite" && ! grep -q "adding" "$WORK/log"' "satellite: an empty options file adds nothing"

printf '%s\n' --output alsa > "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
rm -f "$WORK/api.key"
check 'sat_run "$SAT_BASE --listen 127.0.0.1:$SAT_PORT --name-file $WORK/name"' "satellite: without a key the options file is not read"
printf 'synthetic\n' > "$WORK/api.key"
start_default_with_args() {
	rm -f "$WORK/calls"
	env FAKE_DIR="$WORK" OPENDOT_AGENT="$WORK/agent" OPENDOT_AGENT_SATELLITE="$WORK/satellite" OPENDOT_API_KEY="$WORK/api.key" \
		OPENDOT_ADDRESS_SET="$WORK/address-set" OPENDOT_PIDFILE="$WORK/supervise.pid" OPENDOT_CHILDFILE="$WORK/supervise.child" \
		OPENDOT_NAME_FILE="$WORK/name" OPENDOT_SATELLITE_ARGS="$WORK/satellite.args" OPENDOT_WAKE_MODEL="$WORK/model.tflite" \
		"$SHELL_UNDER_TEST" "$SUPERVISE" > "$WORK/log" 2>&1 &
	supervisor=$!
	wait_for "[ -s \"$WORK/calls\" ]" 50
}
start_default_with_args
got=$(calls | head -n 1)
stop_supervisor
check '[ "$got" = "$SAT_BASE --listen 0.0.0.0:6053 --encryption-key-file $WORK/api.key --mdns wlan0 --name-file $WORK/name" ]' "satellite: an explicit OPENDOT_AGENT overrides it and gets neither voice, model nor options"

printf '%s\n' --bad > "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
start_satellite
check 'wait_for "[ \$(calls | wc -l) -ge 4 ]" 150' "satellite: a bad option does not stop the supervisor from starting the agent again"
check '[ "$(calls | sed -n 1p | grep -c -e --bad)" = 1 ] && [ "$(calls | sed -n 2p | grep -c -e --bad)" = 1 ] && [ "$(calls | sed -n 3p | grep -c -e --bad)" = 1 ]' "satellite: three starts carry the bad option"
check '! calls | sed -n 4p | grep -q -e --bad && [ "$(calls | sed -n 4p)" = "$SAT_KEYED --wake-word $WORK/model.tflite" ]' "satellite: the fourth start runs without the options file"
check 'grep -q "failed 3 times in a row within 5 s with the options from $WORK/satellite.args; starting without them" "$WORK/log"' "satellite: dropping the options is logged"
check 'wait_for "[ -s \"$WORK/argv\" ] && kill -0 \$(tail -n 1 \"$WORK/pids\")" 20' "satellite: the agent then stays up"
stop_supervisor

printf '%s\n' --bad-clean > "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
start_satellite
check 'wait_for "[ \$(calls | wc -l) -ge 4 ]" 150' "satellite: quick clean exits are restarted"
check '[ "$(calls | grep -c -e --bad-clean)" -ge 4 ]' "satellite: quick exits with status 0 do not drop the options"
stop_supervisor

printf '%s\n' --output alsa > "$WORK/satellite.args"
chmod 600 "$WORK/satellite.args"
cat > "$WORK/satellite.crashing" <<'AGENT'
#!/bin/sh
echo "$*" >> "$FAKE_DIR/calls"
echo "$0" >> "$FAKE_DIR/progs"
exit 3
AGENT
chmod 755 "$WORK/satellite.crashing"
SAT_BIN=$WORK/satellite.crashing
start_satellite
check 'wait_for "[ \$(calls | wc -l) -ge 4 ]" 150' "satellite: an agent that fails on its own is restarted"
check '[ "$(calls | sed -n 4p)" = "$SAT_KEYED --wake-word $WORK/model.tflite" ] && [ "$(calls | sed -n 3p)" = "$SAT_KEYED --wake-word $WORK/model.tflite --output alsa" ]' "satellite: any quick failure with options counts, three in a row drop them"
stop_supervisor
SAT_BIN=
rm -f "$WORK/satellite.args"

printf 'synthetic\n' > "$WORK/api.key"
BASE="$SAT_KEYED --wake-word $WORK/model.tflite"
SAVED="--timers $WORK/data/timers.json --alarms $WORK/data/alarms.json"
args_file() {
	printf '%s\n' "$@" > "$WORK/satellite.args"
	chmod 600 "$WORK/satellite.args"
}
data_ready() {
	rm -rf "$WORK/data" "$WORK/data-state" "$WORK/real-data" "$WORK/real-state"
	mkdir "$WORK/data"
	chmod 700 "$WORK/data"
	echo persistent > "$WORK/data-state"
}
memory_only() {
	sat_run "$BASE --timers memory --alarms memory" && grep -qF -- "--timers auto: memory only, $1" "$WORK/log" && grep -qF -- "--alarms auto: memory only, $1" "$WORK/log"
}
args_file --timers auto '' --alarms auto
data_ready
check 'sat_run "$BASE $SAVED" && grep -qF -- "--timers auto: saving in $WORK/data/timers.json" "$WORK/log"' "auto: persistent data and a private directory give the two files"
printf persistent > "$WORK/data-state"
check 'sat_run "$BASE $SAVED"' "auto: the state is accepted without a newline"
rm "$WORK/data-state"
check 'memory_only "$WORK/data-state is not a plain file"' "auto: a missing data state means memory"
for state in "" "pending" "persistent: did not stop" "read-only: no space" "persistent " "persistentx"; do
	printf '%s\n' "$state" > "$WORK/data-state"
	check 'memory_only "$WORK/data-state does not say persistent"' "auto: the data state '$state' means memory"
done
printf 'persistent\n\n' > "$WORK/data-state"
check 'memory_only "$WORK/data-state does not say persistent"' "auto: a data state with a second line means memory"
data_ready
mv "$WORK/data-state" "$WORK/real-state"
ln -s "$WORK/real-state" "$WORK/data-state"
check 'memory_only "$WORK/data-state is not a plain file"' "auto: a data state that is a link means memory"
data_ready
rmdir "$WORK/data"
check 'memory_only "$WORK/data is not a directory"' "auto: a missing data directory means memory"
: > "$WORK/data"
check 'memory_only "$WORK/data is not a directory"' "auto: a file in place of the data directory means memory"
data_ready
mv "$WORK/data" "$WORK/real-data"
ln -s "$WORK/real-data" "$WORK/data"
check 'memory_only "$WORK/data is not a directory"' "auto: a data directory that is a link means memory"
for mode in 755 750 701 500 1700; do
	data_ready
	chmod "$mode" "$WORK/data"
	check 'memory_only "$WORK/data does not have"' "auto: a data directory with mode $mode means memory"
	chmod 700 "$WORK/data"
done
data_ready
mkdir "$WORK/other-id"
printf '#!/bin/sh\necho 54321\n' > "$WORK/other-id/id"
chmod 755 "$WORK/other-id/id"
saved_path=$PATH
PATH=$WORK/other-id:$PATH
check 'memory_only "$WORK/data does not have"' "auto: a data directory of another user means memory"
PATH=$saved_path

printf 'model\n' > "$WORK/stop.tflite"
args_file --local-stop auto
check 'sat_run "$BASE --local-stop $WORK/stop.tflite" && grep -qF -- "--local-stop auto: using $WORK/stop.tflite" "$WORK/log"' "auto: a readable stop model is used"
rm "$WORK/stop.tflite"
check 'sat_run "$BASE" && grep -qF -- "--local-stop auto: left out, no readable stop model at $WORK/stop.tflite" "$WORK/log" && ! grep -q adding "$WORK/log"' "auto: without a stop model both lines are left out"
mkdir "$WORK/stop.tflite"
check 'sat_run "$BASE"' "auto: a stop model that is a directory is left out"
rmdir "$WORK/stop.tflite"
printf 'model\n' > "$WORK/stop.tflite"
chmod 000 "$WORK/stop.tflite"
if [ -r "$WORK/stop.tflite" ]; then
	echo "skip auto: an unreadable stop model (running as root)"
else
	check 'sat_run "$BASE"' "auto: an unreadable stop model is left out"
fi
chmod 644 "$WORK/stop.tflite"
rm "$WORK/stop.tflite"
args_file --local-stop auto --output alsa
check 'sat_run "$BASE --output alsa"' "auto: leaving the stop option out keeps the ones after it"

data_ready
printf 'model\n' > "$WORK/stop.tflite"
args_file --timers /x/timers.json --alarms memory --local-stop /x/stop.tflite auto --timers=auto
check 'sat_run "$BASE --timers /x/timers.json --alarms memory --local-stop /x/stop.tflite auto --timers=auto" && ! grep -q "auto:" "$WORK/log"' "auto: other values and other options stay untouched"
args_file --output auto --timers
check 'sat_run "$BASE --output auto --timers"' "auto: auto after another option stays, and a last option without a value is passed on"
check '[ ! -e "$WORK/data/timers.json" ] && [ ! -e "$WORK/data/alarms.json" ]' "auto: the supervisor writes no state file"
rm -f "$WORK/satellite.args"
check 'sat_run "$BASE"' "auto: without an options file no new option is passed"

args_file --timers auto --local-stop auto --bad
start_satellite
check 'wait_for "[ \$(calls | wc -l) -ge 4 ]" 150 && [ "$(calls | sed -n 1p)" = "$BASE --timers $WORK/data/timers.json --local-stop $WORK/stop.tflite --bad" ] && [ "$(calls | sed -n 4p)" = "$BASE" ]' "auto: the resolved options are dropped after three quick failures"
stop_supervisor
rm -f "$WORK/satellite.args" "$WORK/stop.tflite"
rm -rf "$WORK/data" "$WORK/data-state"

mkdir -p "$WORK/drivers/lp50xx" "$WORK/drivers/other" "$WORK/chip" "$WORK/foreign"
ln -s "$WORK/drivers/lp50xx" "$WORK/chip/driver"
ln -s "$WORK/drivers/other" "$WORK/foreign/driver"
led() {
	mkdir -p "$LEDS/$1"
	[ -L "$LEDS/$1/device" ] || ln -s "$2" "$LEDS/$1/device"
	echo 255 > "$LEDS/$1/brightness"
	echo "0 26 26" > "$LEDS/$1/multi_intensity"
	echo "$3" > "$LEDS/$1/trigger"
}
light_ring() {
	for index in 0 1 2 3 4 5 6 7 8 9 10 11; do
		led "lp5036:ledmod_$index" "$WORK/chip" "[none] timer"
	done
}
ring_is() {
	[ "$(cat "$LEDS"/lp5036:ledmod_*/brightness | sort -u)" = "$1" ] && [ "$(cat "$LEDS"/lp5036:ledmod_*/multi_intensity | sort -u)" = "$2" ]
}
cat > "$WORK/satellite.ring" <<'AGENT'
#!/bin/sh
echo "$*" >> "$FAKE_DIR/calls"
cat "$OPENDOT_LEDS"/lp5036:ledmod_*/brightness "$OPENDOT_LEDS"/lp5036:ledmod_*/multi_intensity | sort -u | tr '\n' , >> "$FAKE_DIR/seen"
echo >> "$FAKE_DIR/seen"
for module in "$OPENDOT_LEDS"/lp5036:ledmod_*; do
	echo 255 > "$module/brightness"
	echo "0 26 26" > "$module/multi_intensity"
done
echo $$ >> "$FAKE_DIR/pids"
while :; do
	sleep 1
done
AGENT
chmod 755 "$WORK/satellite.ring"
SAT_BIN=$WORK/satellite.ring
light_ring
led other "$WORK/foreign" "[none] timer"
led triggered "$WORK/chip" "none [timer]"
led owned "$WORK/chip" "[none] timer"
flock "$LEDS/owned/brightness" sleep 600 &
owner=$!
wait_for '! flock -n "$LEDS/owned/brightness" true' 50
rm -f "$WORK/seen"
start_satellite
check '[ "$(cat "$WORK/seen")" = "0,0 0 0," ]' "ring: a ring that was left lit is dark before the agent starts"
check 'ring_is 255 "0 26 26"' "ring: the running agent lights it and the supervisor leaves it alone"
kill -9 "$(tail -n 1 "$WORK/pids")"
check 'wait_for "[ \$(wc -l < \"$WORK/seen\") -ge 2 ]" 50 && [ "$(tail -n 1 "$WORK/seen")" = "0,0 0 0," ]' "ring: after a killed agent it is dark again before the next start"
wait_for 'ring_is 255 "0 26 26"' 20
stop_supervisor
check 'ring_is 0 "0 0 0"' "ring: stopping the service leaves it dark"
for name in other triggered owned; do
	check '[ "$(cat "$LEDS/$name/brightness")" = 255 ] && [ "$(cat "$LEDS/$name/multi_intensity")" = "0 26 26" ]' "ring: the LED \"$name\" (other driver, trigger or owner) is not touched"
done
check '! grep -q "LED ring" "$WORK/log"' "ring: a ring that goes dark is not reported"
light_ring
chmod 444 "$LEDS/lp5036:ledmod_3/brightness"
if [ -w "$LEDS/lp5036:ledmod_3/brightness" ]; then
	echo "skip ring: a read-only attribute is still writable (running as root)"
else
	start_satellite
	stop_supervisor
	check 'grep -q "the LED ring did not confirm that it is dark" "$WORK/log"' "ring: a failed write is reported and the agent still starts"
fi
pkill -P "$owner" 2> /dev/null
kill "$owner" 2> /dev/null
wait "$owner" 2> /dev/null
rm -rf "$LEDS"

printf 'synthetic\n' > "$WORK/api.key"
SAT_BIN=$WORK/listener
supervise_env() {
	( env_satellite "$SHELL_UNDER_TEST" "$SUPERVISE" "$@" )
}
start_satellite
wait_for "supervise_env ready > /dev/null" 100
check 'supervise_env status && [ "$(supervise_env ready)" = encrypted ]' "satellite: status succeeds and ready reports the encrypted listener of the satellite binary"
check 'grep -qx -e --voice "$WORK/listener.args" && grep -qx -e --encryption-key-file "$WORK/listener.args"' "satellite: the listening agent got the voice and key options"
stop_supervisor
rm -f "$WORK/api.key"
start_satellite
wait_for "supervise_env ready > /dev/null" 100
check '[ "$(supervise_env ready)" = loopback ]' "satellite: ready reports the loopback listener without a key"
check '! supervise_env probe' "satellite: probe fails without a key"
agent_pid=$(tail -n 1 "$WORK/pids")
supervise_env stop
check 'wait_for "! kill -0 $agent_pid 2> /dev/null" 50 && [ ! -e "$WORK/supervise.pid" ] && [ ! -e "$WORK/supervise.child" ]' "satellite: stop ends the satellite agent and removes the PID files"
check '! supervise_env status && ! supervise_env ready' "satellite: status and ready fail after the stop"
wait "$supervisor" 2> /dev/null
supervisor=

printf 'synthetic\n' > "$WORK/api.key"
start_satellite
wait_for "supervise_env ready > /dev/null" 100
agent_pid=$(tail -n 1 "$WORK/pids")
kill -9 "$supervisor"
wait "$supervisor" 2> /dev/null
supervisor=
check 'kill -0 "$agent_pid" 2> /dev/null && ! supervise_env status' "satellite: a killed supervisor leaves its agent and no status"
( env_satellite env OPENDOT_AGENT="$WORK/agent" "$SHELL_UNDER_TEST" "$SUPERVISE" stop )
check 'wait_for "! kill -0 $agent_pid 2> /dev/null" 50 && [ ! -e "$WORK/supervise.pid" ]' "satellite: stop ends the satellite agent of an earlier supervisor even when OPENDOT_AGENT names another path"
SAT_BIN=
rm -f "$WORK/api.key" "$WORK/pwned"

key_dir=$WORK/keys
mkdir "$key_dir"
check '"$KEYTOOL" new "$MAC" "$key_dir/echo.key" > "$WORK/new.out" 2>&1' "a new key is written outside the repository"
check '! grep -q "$("$KEYTOOL" show "$key_dir/echo.key")" "$WORK/new.out"' "creating a key does not print it"
check '[ -n "$(find "$key_dir/echo.key" -perm 600)" ]' "the key file has mode 600"
check 'grep -Eq "^02:00:00:00:00:01 [A-Za-z0-9+/]{43}=$" "$key_dir/echo.key"' "the key file is the MAC and 32 bytes of base64"
check '[ "$("$KEYTOOL" show "$key_dir/echo.key" | wc -c | tr -d " ")" = 45 ]' "show prints only the key"
check '! "$KEYTOOL" new "$MAC" "$key_dir/echo.key" 2> /dev/null' "an existing key is never overwritten"
check '! "$KEYTOOL" new "$MAC" "$ROOT/agent/new.key" 2> /dev/null && [ ! -e "$ROOT/agent/new.key" ]' "a key inside the repository is refused"
check '! "$KEYTOOL" new 01:00:00:00:00:01 "$key_dir/group.key" 2> /dev/null' "a group MAC address is refused"
check '! "$KEYTOOL" new 00:00:00:00:00:00 "$key_dir/zero.key" 2> /dev/null' "the all-zero MAC address is refused"
"$KEYTOOL" new 02:00:00:00:00:02 "$key_dir/other.key" > /dev/null
check '[ "$("$KEYTOOL" show "$key_dir/echo.key")" != "$("$KEYTOOL" show "$key_dir/other.key")" ]' "two keys differ"
chmod 644 "$key_dir/other.key"
check '! "$KEYTOOL" show "$key_dir/other.key" 2> /dev/null' "a readable key file is refused"

cat > "$WORK/ssh" <<'SSH'
#!/bin/sh
shift
printf '%s' "$1" | sed "s#/sys/class/net/wlan0/address#$FAKE_DIR/address#" > "$FAKE_DIR/remote.sh"
exec sh "$FAKE_DIR/remote.sh"
SSH
chmod 755 "$WORK/ssh"
mkdir "$WORK/data"
echo 02:00:00:00:00:01 > "$WORK/address"
export FAKE_DIR=$WORK
check 'OPENDOT_SSH=$WORK/ssh "$KEYTOOL" install "$key_dir/echo.key" root@echo.invalid "$WORK/data" > /dev/null' "install writes the key to userdata"
check 'cmp -s "$key_dir/echo.key" "$WORK/data/opendot/api.key"' "the installed key is the same"
check '[ -n "$(find "$WORK/data/opendot/api.key" -perm 600)" ] && [ -n "$(find "$WORK/data/opendot" -prune -perm 700)" ]' "the installed key has mode 600 in a 700 folder"
check '! grep -q "$("$KEYTOOL" show "$key_dir/echo.key")" "$WORK/remote.sh"' "the key is not part of the remote command"
echo 02:00:00:00:00:09 > "$WORK/address"
rm -rf "$WORK/data/opendot"
check '! OPENDOT_SSH=$WORK/ssh "$KEYTOOL" install "$key_dir/echo.key" root@echo.invalid "$WORK/data" 2> /dev/null && [ ! -e "$WORK/data/opendot" ]' "a key for another device is not installed"
check '! OPENDOT_SSH=$WORK/ssh "$KEYTOOL" install "$key_dir/echo.key" root@echo.invalid "data;reboot" 2> /dev/null' "an unsafe data directory is refused"
check '! OPENDOT_SSH=$WORK/ssh "$KEYTOOL" install "$key_dir/echo.key" -oProxyCommand=true 2> /dev/null' "a host that looks like an ssh option is refused"

cat > "$WORK/ram-ssh" <<'SSH'
#!/bin/sh
shift
printf '%s' "$1" | sed -e "s#/sys/class/net/wlan0/address#$FAKE_DIR/address#" -e "s#/proc/mounts#$FAKE_DIR/mounts#" \
	-e "s#/etc/init.d/S60opendot-agent#$FAKE_DIR/S60opendot-agent#" -e "s#d=/etc/opendot#d=$FAKE_DIR/ram/etc/opendot#" > "$FAKE_DIR/remote.sh"
exec sh "$FAKE_DIR/remote.sh"
SSH
chmod 755 "$WORK/ram-ssh"
cat > "$WORK/S60opendot-agent" <<'SERVICE'
#!/bin/sh
echo "$*" >> "$FAKE_DIR/service"
[ ! -e "$FAKE_DIR/fail-$1" ]
SERVICE
chmod 755 "$WORK/S60opendot-agent"
echo 02:00:00:00:00:01 > "$WORK/address"
printf 'rootfs / rootfs rw 0 0\noverlay / overlay rw,lowerdir=/mnt/lower,upperdir=/mnt/overlay/upper,workdir=/mnt/overlay/work 0 0\ntmpfs /run tmpfs rw 0 0\n' > "$WORK/mounts"
check 'OPENDOT_SSH=$WORK/ram-ssh "$KEYTOOL" install-ram "$key_dir/echo.key" root@echo.invalid > "$WORK/ram.out" 2>&1' "install-ram puts the key into the RAM overlay"
check 'cmp -s "$key_dir/echo.key" "$WORK/ram/etc/opendot/api.key" && [ -n "$(find "$WORK/ram/etc/opendot/api.key" -perm 600)" ]' "the RAM copy is the key with mode 600"
check '[ "$(tr "\n" , < "$WORK/service")" = "restart,check encrypted," ]' "install-ram restarts the agent service and checks that it serves with the key"
check 'grep -q ^stored "$WORK/ram.out" && grep -q ^activated "$WORK/ram.out" && ! grep -q "NOT ACTIVATED" "$WORK/ram.out"' "install-ram reports the key as stored and activated"
for step in restart check; do
	rm -rf "$WORK/ram" "$WORK/service"
	: > "$WORK/fail-$step"
	OPENDOT_SSH=$WORK/ram-ssh "$KEYTOOL" install-ram "$key_dir/echo.key" root@echo.invalid > "$WORK/ram.out" 2> "$WORK/ram.err"
	status=$?
	rm -f "$WORK/fail-$step"
	check '[ "$status" -ne 0 ]' "install-ram fails when the service fails to $step ($status)"
	check 'cmp -s "$key_dir/echo.key" "$WORK/ram/etc/opendot/api.key" && grep -q ^stored "$WORK/ram.out" && ! grep -q -e ^activated -e installed "$WORK/ram.out" && grep -q "^NOT ACTIVATED" "$WORK/ram.err"' "it then says that the key is stored and not activated ($step)"
	check '! grep -q -F "$("$KEYTOOL" show "$key_dir/echo.key")" "$WORK/ram.out" "$WORK/ram.err"' "it does not print the key ($step)"
done
check '! grep -q "$("$KEYTOOL" show "$key_dir/echo.key")" "$WORK/remote.sh"' "the key is not part of the RAM install command"
rm -rf "$WORK/ram" "$WORK/service"
printf '/dev/ubiblock0_1 / squashfs ro 0 0\n' > "$WORK/mounts"
check '! OPENDOT_SSH=$WORK/ram-ssh "$KEYTOOL" install-ram "$key_dir/echo.key" root@echo.invalid 2> /dev/null && [ ! -e "$WORK/ram" ] && [ ! -e "$WORK/service" ]' "install-ram refuses a root that is not an overlay"
printf 'overlay / overlay rw,upperdir=/mnt/overlay/upper 0 0\n/dev/mtdblock9 /etc ext4 rw 0 0\n' > "$WORK/mounts"
check '! OPENDOT_SSH=$WORK/ram-ssh "$KEYTOOL" install-ram "$key_dir/echo.key" root@echo.invalid 2> /dev/null && [ ! -e "$WORK/ram" ]' "install-ram refuses an /etc on another file system"
printf 'overlay / overlay rw,lowerdir=/lower,upperdir=/persist/upper 0 0\n' > "$WORK/mounts"
check '! OPENDOT_SSH=$WORK/ram-ssh "$KEYTOOL" install-ram "$key_dir/echo.key" root@echo.invalid 2> /dev/null && [ ! -e "$WORK/ram" ]' "install-ram refuses an overlay that is not OpenDot's RAM overlay"
printf 'overlay / overlay rw,upperdir=/mnt/overlay/upper 0 0\n' > "$WORK/mounts"
echo 02:00:00:00:00:09 > "$WORK/address"
check '! OPENDOT_SSH=$WORK/ram-ssh "$KEYTOOL" install-ram "$key_dir/echo.key" root@echo.invalid 2> /dev/null && [ ! -e "$WORK/ram" ]' "install-ram refuses a key for another device"

for good in a z0 echo-dot-5 a-b 0 abcdefghijklmnopqrstuvwxyz01234; do
	check '"$NAMETOOL" check "$good" > /dev/null' "device name: $good is accepted"
done
for bad in "" -a a- A a_b "a b" abcdefghijklmnopqrstuvwxyz012345 "a.b" 'a;b' 'ä'; do
	check '! "$NAMETOOL" check "$bad" > /dev/null 2>&1' "device name: '$bad' is refused"
done
rm -rf "$WORK/data"
mkdir "$WORK/data"
check 'OPENDOT_SSH=$WORK/ssh "$NAMETOOL" install echo-dot root@echo.invalid "$WORK/data" > /dev/null' "device name: install writes the name to userdata"
check '[ "$(cat "$WORK/data/opendot/name")" = echo-dot ] && [ -n "$(find "$WORK/data/opendot/name" -perm 600)" ] && [ -n "$(find "$WORK/data/opendot" -prune -perm 700)" ]' "device name: the installed name is a mode 600 file in a 700 folder"
check '! grep -q echo-dot "$WORK/remote.sh"' "device name: the name is not part of the remote command"
check '! OPENDOT_SSH=$WORK/ssh "$NAMETOOL" install "Bad Name" root@echo.invalid "$WORK/data" 2> /dev/null' "device name: install refuses an invalid name"
check '! OPENDOT_SSH=$WORK/ssh "$NAMETOOL" install echo-dot root@echo.invalid "data;reboot" 2> /dev/null' "device name: an unsafe data directory is refused"
check '! OPENDOT_SSH=$WORK/ssh "$NAMETOOL" install echo-dot -oProxyCommand=true 2> /dev/null' "device name: a host that looks like an ssh option is refused"
rm -rf "$WORK/data/opendot"
ln -s "$WORK/elsewhere" "$WORK/data/opendot"
check '! OPENDOT_SSH=$WORK/ssh "$NAMETOOL" install echo-dot root@echo.invalid "$WORK/data" 2> /dev/null && [ ! -e "$WORK/elsewhere" ]' "device name: a linked opendot folder is refused"
rm -f "$WORK/data/opendot" "$WORK/service"
rm -rf "$WORK/ram"
check 'OPENDOT_SSH=$WORK/ram-ssh "$NAMETOOL" install-ram echo-dot root@echo.invalid > "$WORK/ram.out" 2>&1' "device name: install-ram puts the name into the RAM overlay"
check '[ "$(cat "$WORK/ram/etc/opendot/name")" = echo-dot ] && [ -n "$(find "$WORK/ram/etc/opendot/name" -perm 644)" ]' "device name: the RAM copy is the name with mode 644"
check '[ "$(tr "\n" , < "$WORK/service")" = "restart," ]' "device name: install-ram restarts the agent service"
check 'grep -q ^stored "$WORK/ram.out" && grep -q ^activated "$WORK/ram.out"' "device name: install-ram reports the name as stored and activated"
rm -rf "$WORK/ram" "$WORK/service"
: > "$WORK/fail-restart"
check '! OPENDOT_SSH=$WORK/ram-ssh "$NAMETOOL" install-ram echo-dot root@echo.invalid > "$WORK/ram.out" 2>&1 && grep -q "NOT ACTIVATED" "$WORK/ram.out"' "device name: a failed restart is reported as not activated"
rm -f "$WORK/fail-restart" "$WORK/service"
rm -rf "$WORK/ram"
printf 'rootfs / rootfs rw 0 0\n' > "$WORK/mounts"
check '! OPENDOT_SSH=$WORK/ram-ssh "$NAMETOOL" install-ram echo-dot root@echo.invalid 2> /dev/null && [ ! -e "$WORK/ram" ] && [ ! -e "$WORK/service" ]' "device name: install-ram refuses a root that is not an overlay"

echo "$checks checks, $failures failed"
[ "$failures" -eq 0 ]
